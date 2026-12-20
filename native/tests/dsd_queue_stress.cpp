/* Stress test for dsd_queue.h meant to be built with a sanitizer, which the
 * Rust test of the same queue cannot be.
 *
 *   MSVC : cl /nologo /std:c++17 /EHsc /O1 /Zi /fsanitize=address /I native
 *             native\tests\dsd_queue_stress.cpp
 *   clang: clang++ -std=c++17 -O1 -g -fsanitize=thread -I native
 *             native/tests/dsd_queue_stress.cpp -o dsd_queue_stress
 *
 * A feeder thread appends and cuts; a reader thread checks every byte. With
 * the block pool off, every block the feeder frees really goes back to the
 * heap, so a read of a freed block is reported by the sanitizer.
 *
 * Exit code 0 = passed.
 */
#include "dsd_queue.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <thread>
#include <utility>
#include <vector>

static void pair_at(uint32_t gen, uint64_t index, uint8_t* l, uint8_t* r) {
  uint64_t x = (static_cast<uint64_t>(gen) << 40) ^ index ^ 0x9E3779B97F4A7C15ull;
  x ^= x >> 30;
  x *= 0xBF58476D1CE4E5B9ull;
  x ^= x >> 27;
  x *= 0x94D049BB133111EBull;
  x ^= x >> 31;
  *l = static_cast<uint8_t>(x);
  *r = static_cast<uint8_t>(x >> 8);
}

struct Lcg {
  uint64_t s;
  uint64_t next() {
    s = s * 6364136223846793005ull + 1442695040888963407ull;
    return s >> 33;
  }
  uint64_t below(uint64_t n) { return next() % n; }
};

static std::atomic<bool> g_failed{false};

static void fail(const char* what, unsigned long long a = 0, unsigned long long b = 0) {
  std::fprintf(stderr, "FAIL: %s (%llu, %llu)\n", what, a, b);
  g_failed.store(true);
}

static bool run(size_t block_pairs, size_t pool_blocks, uint64_t total_pairs, uint64_t seed) {
  hifi::DsdQueue q(block_pairs, pool_blocks);
  if (!q.ok()) {
    fail("allocation");
    return false;
  }
  std::atomic<uint32_t> announced{0};
  std::atomic<bool> done{false};
  uint32_t last_gen = 0;
  uint64_t last_len = 0;
  size_t peak_blocks = 0;
  const size_t max_ahead = (std::max)(block_pairs * 40, static_cast<size_t>(4096));

  std::thread feeder([&] {
    Lcg rng{seed};
    uint32_t gen = 0;
    uint64_t index = 0;
    uint64_t sent = 0;
    std::vector<uint8_t> buf;
    while (sent < total_pairs && !g_failed.load()) {
      const auto waiting = std::chrono::steady_clock::now();
      while (q.ahead() > max_ahead && !g_failed.load()) {
        if (std::chrono::steady_clock::now() - waiting > std::chrono::seconds(30)) {
          fail("queued audio is not being read", q.ahead());
        }
        std::this_thread::yield();
      }
      const size_t n = 1 + static_cast<size_t>(rng.below(block_pairs * 3));
      const bool cut = rng.below(40) == 0;
      if (cut) {
        ++gen;
        index = 0;
        announced.store(gen);
      }
      buf.resize(n * 2);
      for (size_t i = 0; i < n; ++i) {
        pair_at(gen, index + i, &buf[i * 2], &buf[i * 2 + 1]);
      }
      const bool ok = cut ? q.cut_and_append(buf.data(), n) : q.append(buf.data(), n);
      if (!ok) {
        fail("out of memory");
      }
      index += n;
      sent += n;
      peak_blocks = (std::max)(peak_blocks, q.live_blocks());
    }
    last_gen = gen;
    last_len = index;
    done.store(true);
  });

  std::vector<std::pair<uint32_t, uint64_t>> candidates{{0u, 0ull}};
  uint64_t total = 0;
  std::thread reader([&] {
    Lcg rng{seed ^ 0xABCDEF01ull};
    std::vector<uint8_t> l(block_pairs * 2 + 64), r(block_pairs * 2 + 64);
    int dry_after_done = 0;
    while (!g_failed.load()) {
      const size_t want = 1 + static_cast<size_t>(rng.below(l.size() - 1));
      const bool finished = done.load();
      const uint32_t newest = announced.load();
      /* Mostly consuming reads; now and then a peek, which must not move. */
      if (rng.below(16) == 0) {
        q.read(l.data(), r.data(), want, false);
      }
      const size_t got = q.read(l.data(), r.data(), want, true);
      if (got == 0) {
        if (finished && ++dry_after_done > 2) {
          break;
        }
        std::this_thread::yield();
        continue;
      }
      const uint32_t late = (std::max)(announced.load(), newest);
      uint32_t lowest = candidates[0].first;
      for (const auto& c : candidates) {
        lowest = (std::min)(lowest, c.first);
      }
      for (uint32_t gen = lowest + 1; gen <= late; ++gen) {
        const std::pair<uint32_t, uint64_t> fresh{gen, 0ull};
        if (std::find(candidates.begin(), candidates.end(), fresh) == candidates.end()) {
          candidates.push_back(fresh);
        }
      }
      for (size_t i = 0; i < got; ++i) {
        size_t kept = 0;
        for (size_t c = 0; c < candidates.size(); ++c) {
          uint8_t el, er;
          pair_at(candidates[c].first, candidates[c].second, &el, &er);
          if (el == l[i] && er == r[i]) {
            candidates[kept] = {candidates[c].first, candidates[c].second + 1};
            ++kept;
          }
        }
        candidates.resize(kept);
        if (kept == 0) {
          fail("a byte fits no stream", total + i, got);
          return;
        }
      }
      total += got;
    }
  });

  feeder.join();
  reader.join();
  if (g_failed.load()) {
    return false;
  }
  const std::pair<uint32_t, uint64_t> want{last_gen, last_len};
  if (std::find(candidates.begin(), candidates.end(), want) == candidates.end()) {
    fail("the last stream was not read to its end", last_gen, last_len);
  }
  if (q.ahead() != 0 || !q.drained()) {
    fail("not drained at the end", q.ahead());
  }
  q.reclaim();
  if (q.live_blocks() > pool_blocks + 2) {
    fail("blocks left allocated", q.live_blocks());
  }
  const size_t bound = (max_ahead / block_pairs + 8) * 3 + pool_blocks;
  if (peak_blocks > bound) {
    fail("too many blocks alive at once", peak_blocks, bound);
  }
  std::printf("ok  block=%zu pool=%zu pairs=%llu cuts=%u peak_blocks=%zu gaps=%u\n", block_pairs,
              pool_blocks, static_cast<unsigned long long>(total), last_gen, peak_blocks, q.gaps());
  return !g_failed.load();
}

int main(int argc, char** argv) {
  const uint64_t scale = argc > 1 ? std::strtoull(argv[1], nullptr, 10) : 1;
  bool ok = true;
  for (uint64_t seed = 1; seed <= 3 && ok; ++seed) {
    ok = ok && run(7, 0, 1000000 * scale, seed);
    ok = ok && run(7, 3, 1000000 * scale, seed + 100);
    ok = ok && run(61, 0, 2000000 * scale, seed + 200);
    ok = ok && run(4096, 2, 20000000 * scale, seed + 300);
  }
  std::printf(ok ? "PASSED\n" : "FAILED\n");
  return ok ? 0 : 1;
}
