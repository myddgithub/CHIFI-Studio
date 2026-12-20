/* End-to-end test of asio_dsd_shim.cpp without a DAC.
 *
 * This file stands in for the Steinberg host library and for a driver: it
 * implements the ASIO host calls the shim uses, and a "driver" thread calls the
 * shim's bufferSwitch at the real buffer rate and keeps every byte it is
 * given. The test then checks that what the driver received is exactly what
 * was submitted: nothing lost, repeated or out of order, cuts taking effect,
 * pause holding the position. It also times every callback, because a late
 * callback is what the listener hears as noise.
 *
 * Needs the ASIO SDK headers (CPAL_ASIO_DIR). Build and run with
 * native\tests\run-native-tests.ps1.
 *
 * Usage: shim_fake_driver [msb|lsb|ner8] [seconds]
 */
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <thread>
#include <vector>

#include "asiosys.h"
#include "asio.h"
#include "asiodrivers.h"

#include "asio_dsd_shim.h"

/* ------------------------------------------------------------------ */
/* Fake host library + driver                                          */
/* ------------------------------------------------------------------ */

namespace {

const long kBufferSamples = 16384;  // 2048 DSD bytes; 5.8 ms at DSD64
const uint32_t kDsdRate = 2822400;

struct FakeDriver {
  long sample_type = ASIOSTDSDInt8MSB1;
  bool dsd_format = false;
  ASIOCallbacks* callbacks = nullptr;
  size_t buffer_bytes = 0;  // bytes per half buffer on the wire
  std::vector<uint8_t> buffers[2][2];  // [channel][half]
  std::thread thread;
  std::atomic<bool> running{false};
  /* Everything the "DAC" played, per channel, as it was on the wire. */
  std::vector<uint8_t> played[2];
  /* Callback durations in microseconds. */
  std::vector<uint32_t> callback_us;
  int starts = 0;
};

FakeDriver g_drv;

double now_us() {
  static LARGE_INTEGER freq = [] {
    LARGE_INTEGER f;
    QueryPerformanceFrequency(&f);
    return f;
  }();
  LARGE_INTEGER t;
  QueryPerformanceCounter(&t);
  return static_cast<double>(t.QuadPart) * 1e6 / static_cast<double>(freq.QuadPart);
}

void keep(int half) {
  for (int ch = 0; ch < 2; ++ch) {
    const auto& b = g_drv.buffers[ch][half];
    g_drv.played[ch].insert(g_drv.played[ch].end(), b.begin(), b.end());
  }
}

void driver_loop() {
  SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
  const double period_us = 1e6 * static_cast<double>(kBufferSamples) / kDsdRate;
  /* The host fills half 1 before ASIOStart; a driver plays it first. */
  keep(1);
  double due = now_us() + period_us;
  long half = 0;
  while (g_drv.running.load(std::memory_order_acquire)) {
    const double t0 = now_us();
    g_drv.callbacks->bufferSwitch(half, ASIOTrue);
    const double t1 = now_us();
    g_drv.callback_us.push_back(static_cast<uint32_t>(t1 - t0));
    keep(half);
    half ^= 1;
    /* Sleep most of the period, then spin to the deadline. */
    for (;;) {
      const double left = due - now_us();
      if (left <= 0) {
        break;
      }
      if (left > 2500) {
        Sleep(1);
      } else {
        YieldProcessor();
      }
    }
    due += period_us;
    if (due < now_us() - period_us * 4) {
      due = now_us() + period_us;  // fell far behind; do not burst to catch up
    }
  }
}

}  // namespace

AsioDrivers* asioDrivers = nullptr;

AsioDriverList::AsioDriverList() : lpdrvlist(nullptr), numdrv(0) {}
AsioDriverList::~AsioDriverList() {}
AsioDrivers::AsioDrivers() : connID(0), curIndex(-1) {}
AsioDrivers::~AsioDrivers() {}
long AsioDrivers::getDriverNames(char** names, long maxDrivers) {
  if (maxDrivers < 1) {
    return 0;
  }
  std::strcpy(names[0], "Fake DSD");
  return 1;
}
void AsioDrivers::removeCurrentDriver() {}
bool loadAsioDriver(char*) { return true; }

ASIOError ASIOInit(ASIODriverInfo* info) {
  info->asioVersion = 2;
  info->driverVersion = 1;
  std::strcpy(info->name, "Fake DSD");
  info->errorMessage[0] = '\0';
  g_drv.dsd_format = false;
  return ASE_OK;
}
ASIOError ASIOExit(void) { return ASE_OK; }
ASIOError ASIOFuture(long selector, void* params) {
  auto* fmt = static_cast<ASIOIoFormat*>(params);
  if (selector == kAsioSetIoFormat) {
    g_drv.dsd_format = fmt->FormatType == kASIODSDFormat;
    return ASE_SUCCESS;
  }
  if (selector == kAsioCanDoIoFormat) {
    return ASE_SUCCESS;
  }
  return ASE_InvalidParameter;
}
ASIOError ASIOCanSampleRate(ASIOSampleRate) { return ASE_OK; }
ASIOError ASIOSetSampleRate(ASIOSampleRate) { return ASE_OK; }
ASIOError ASIOGetSampleRate(ASIOSampleRate* rate) {
  *rate = kDsdRate;
  return ASE_OK;
}
ASIOError ASIOGetChannels(long* ins, long* outs) {
  *ins = 0;
  *outs = 2;
  return ASE_OK;
}
ASIOError ASIOGetBufferSize(long* min_size, long* max_size, long* preferred, long* granularity) {
  *min_size = *max_size = *preferred = kBufferSamples;
  *granularity = 0;
  return ASE_OK;
}
ASIOError ASIOCreateBuffers(ASIOBufferInfo* infos, long channels, long buffer_size,
                            ASIOCallbacks* callbacks) {
  if (channels != 2 || buffer_size != kBufferSamples || !g_drv.dsd_format) {
    return ASE_InvalidMode;
  }
  g_drv.callbacks = callbacks;
  g_drv.buffer_bytes = g_drv.sample_type == ASIOSTDSDInt8NER8
                           ? static_cast<size_t>(buffer_size)
                           : static_cast<size_t>(buffer_size) / 8;
  for (int ch = 0; ch < 2; ++ch) {
    for (int half = 0; half < 2; ++half) {
      /* 0xEE is no valid output: a buffer the host forgot to fill is visible. */
      g_drv.buffers[ch][half].assign(g_drv.buffer_bytes, 0xEE);
      infos[ch].buffers[half] = g_drv.buffers[ch][half].data();
    }
  }
  return ASE_OK;
}
ASIOError ASIODisposeBuffers(void) { return ASE_OK; }
ASIOError ASIOGetChannelInfo(ASIOChannelInfo* info) {
  info->type = g_drv.sample_type;
  info->isActive = ASIOTrue;
  info->channelGroup = 0;
  std::strcpy(info->name, "Out");
  return ASE_OK;
}
ASIOError ASIOOutputReady(void) { return ASE_OK; }
ASIOError ASIOStart(void) {
  ++g_drv.starts;
  g_drv.running.store(true, std::memory_order_release);
  g_drv.thread = std::thread(driver_loop);
  return ASE_OK;
}
ASIOError ASIOStop(void) {
  g_drv.running.store(false, std::memory_order_release);
  if (g_drv.thread.joinable()) {
    g_drv.thread.join();
  }
  return ASE_OK;
}

/* ------------------------------------------------------------------ */
/* Test                                                                */
/* ------------------------------------------------------------------ */

namespace {

int g_failures = 0;

void fail(const char* what, unsigned long long a = 0, unsigned long long b = 0) {
  std::fprintf(stderr, "FAIL: %s (%llu, %llu)\n", what, a, b);
  ++g_failures;
}

uint8_t reverse_bits(uint8_t b) {
  b = static_cast<uint8_t>((b & 0xF0) >> 4 | (b & 0x0F) << 4);
  b = static_cast<uint8_t>((b & 0xCC) >> 2 | (b & 0x33) << 2);
  b = static_cast<uint8_t>((b & 0xAA) >> 1 | (b & 0x55) << 1);
  return b;
}

/* DSD silence is 0x69; an LSB driver is sent it reversed or not depending on
 * the path, so 0x96 is silence too. Test audio never contains either. */
bool is_silence(uint8_t b) { return b == 0x69 || b == 0x96; }

void pair_at(uint32_t gen, uint64_t index, uint8_t* l, uint8_t* r) {
  uint64_t x = (static_cast<uint64_t>(gen) << 40) ^ index ^ 0x9E3779B97F4A7C15ull;
  x ^= x >> 30;
  x *= 0xBF58476D1CE4E5B9ull;
  x ^= x >> 27;
  x *= 0x94D049BB133111EBull;
  x ^= x >> 31;
  *l = static_cast<uint8_t>(x);
  *r = static_cast<uint8_t>(x >> 8);
  if (is_silence(*l)) {
    *l = 0x5A;
  }
  if (is_silence(*r)) {
    *r = 0xA5;
  }
}

std::vector<uint8_t> make_audio(uint32_t gen, uint64_t from, size_t pairs) {
  std::vector<uint8_t> out(pairs * 2);
  for (size_t i = 0; i < pairs; ++i) {
    pair_at(gen, from + i, &out[i * 2], &out[i * 2 + 1]);
  }
  return out;
}

/* What the DAC was sent, back as MSB-first bytes with the silence removed. */
std::vector<uint8_t> audio_only(const std::vector<uint8_t>& wire, long type, size_t* silence) {
  std::vector<uint8_t> msb;
  if (type == ASIOSTDSDInt8NER8) {
    msb.reserve(wire.size() / 8);
    for (size_t i = 0; i + 8 <= wire.size(); i += 8) {
      uint8_t b = 0;
      for (int bit = 0; bit < 8; ++bit) {
        if (wire[i + bit] > 1) {
          fail("NER8 byte is not 0 or 1", i + bit, wire[i + bit]);
          return {};
        }
        b = static_cast<uint8_t>((b << 1) | wire[i + bit]);
      }
      msb.push_back(b);
    }
  } else if (type == ASIOSTDSDInt8LSB1) {
    msb.reserve(wire.size());
    for (uint8_t b : wire) {
      msb.push_back(reverse_bits(b));
    }
  } else {
    msb = wire;
  }
  std::vector<uint8_t> out;
  out.reserve(msb.size());
  for (uint8_t b : msb) {
    if (is_silence(b)) {
      ++*silence;
    } else {
      out.push_back(b);
    }
  }
  return out;
}

struct Plan {
  /* Pairs submitted in each cut generation, in order. */
  std::vector<uint64_t> gen_len;
};

void check_played(const Plan& plan, long type) {
  size_t silence[2] = {0, 0};
  const std::vector<uint8_t> l = audio_only(g_drv.played[0], type, &silence[0]);
  const std::vector<uint8_t> r = audio_only(g_drv.played[1], type, &silence[1]);
  if (g_failures) {
    return;
  }
  if (l.size() != r.size()) {
    fail("channels carry different amounts of audio", l.size(), r.size());
    return;
  }
  if (silence[0] != silence[1]) {
    fail("channels carry different amounts of silence", silence[0], silence[1]);
  }
  uint32_t gen = 0;
  uint64_t index = 0;
  const uint32_t last = static_cast<uint32_t>(plan.gen_len.size() - 1);
  for (size_t i = 0; i < l.size(); ++i) {
    uint8_t el, er;
    pair_at(gen, index, &el, &er);
    if (el == l[i] && er == r[i] && index < plan.gen_len[gen]) {
      ++index;
      continue;
    }
    /* Not the next byte of this stream: it must be the first byte after a cut. */
    bool switched = false;
    for (uint32_t g = gen + 1; g <= last; ++g) {
      pair_at(g, 0, &el, &er);
      if (el == l[i] && er == r[i]) {
        gen = g;
        index = 1;
        switched = true;
        break;
      }
    }
    if (!switched) {
      fail("played audio is not what was submitted", i, gen);
      return;
    }
  }
  if (gen != last || index != plan.gen_len[last]) {
    fail("the last stream was not played to its end", gen, index);
  }
  std::printf("  played %.1f s of audio and %.1f s of silence; %zu cut generations\n",
              static_cast<double>(l.size()) / (kDsdRate / 8.0),
              static_cast<double>(silence[0]) / (kDsdRate / 8.0), plan.gen_len.size());
}

void report_callbacks() {
  std::vector<uint32_t> v = g_drv.callback_us;
  if (v.empty()) {
    fail("the driver never called back");
    return;
  }
  std::sort(v.begin(), v.end());
  const auto at = [&](double q) { return v[static_cast<size_t>(q * (v.size() - 1))]; };
  size_t over_1ms = 0;
  for (uint32_t us : v) {
    if (us > 1000) {
      ++over_1ms;
    }
  }
  std::printf(
      "  callbacks %zu: median %u us, p99 %u us, p99.9 %u us, max %u us, over 1 ms: %zu\n",
      v.size(), at(0.5), at(0.99), at(0.999), v.back(), over_1ms);
}

struct Lcg {
  uint64_t s;
  uint64_t next() {
    s = s * 6364136223846793005ull + 1442695040888963407ull;
    return s >> 33;
  }
  uint64_t below(uint64_t n) { return next() % n; }
};

bool submit(void* h, Plan& plan, uint32_t gen, size_t pairs, bool cut) {
  if (cut) {
    plan.gen_len.push_back(0);
  }
  const std::vector<uint8_t> bytes = make_audio(gen, plan.gen_len[gen], pairs);
  const int rc = cut ? hifi_asio_dsd_cut_and_append(h, bytes.data(), bytes.size())
                     : hifi_asio_dsd_submit(h, bytes.data(), bytes.size());
  if (rc != 0) {
    fail(hifi_asio_dsd_last_error());
    return false;
  }
  plan.gen_len[gen] += pairs;
  return true;
}

void wait_ms(int ms) { std::this_thread::sleep_for(std::chrono::milliseconds(ms)); }

int run(long type, const char* name, double seconds) {
  g_failures = 0;
  g_drv.sample_type = type;
  g_drv.played[0].clear();
  g_drv.played[1].clear();
  g_drv.callback_us.clear();
  g_drv.starts = 0;
  std::printf("%s, %.0f s\n", name, seconds);

  void* h = nullptr;
  if (hifi_asio_dsd_open("Fake DSD", kDsdRate, 2, 0, &h) != 0 || !h) {
    fail(hifi_asio_dsd_last_error());
    return 1;
  }
  const size_t per_sec = kDsdRate / 8;  // pairs per second
  Plan plan;
  plan.gen_len.push_back(0);
  uint32_t gen = 0;
  Lcg rng{static_cast<uint64_t>(type) * 7919 + 17};

  /* Like the engine: a couple of seconds queued, then start. */
  submit(h, plan, gen, per_sec * 2, false);
  if (hifi_asio_dsd_start(h) != 0) {
    fail(hifi_asio_dsd_last_error());
    hifi_asio_dsd_close(h);
    return 1;
  }

  const auto begin = std::chrono::steady_clock::now();
  const auto elapsed = [&] {
    return std::chrono::duration<double>(std::chrono::steady_clock::now() - begin).count();
  };
  double next_cut = 3.0;
  double next_pause = 4.5;
  double next_reset = 7.0;
  /* DSF tracks arrive whole; an SACD track arrives in chunks as it is read. */
  bool whole_tracks = false;
  double next_big = 1e9;
  while (elapsed() < seconds && !g_failures) {
    const double t = elapsed();
    if (t >= next_cut) {
      next_cut += 3.0;
      ++gen;
      whole_tracks = !whole_tracks;
      if (whole_tracks) {
        /* A skip to another DSF track: the whole track in one call. */
        submit(h, plan, gen, per_sec * (20 + rng.below(40)), true);
        next_big = t + 1.5;
      } else {
        /* A seek inside an SACD track: two seconds, then chunks. */
        submit(h, plan, gen, per_sec * 2, true);
        next_big = 1e9;
      }
      continue;
    }
    if (t >= next_pause) {
      next_pause += 5.0;
      hifi_asio_dsd_set_paused(h, 1);
      wait_ms(60);  // let a buffer that was already being filled go out
      const size_t held = hifi_asio_dsd_ahead(h);
      wait_ms(300);
      if (hifi_asio_dsd_ahead(h) != held) {
        fail("the position moved while paused", held, hifi_asio_dsd_ahead(h));
      }
      float ml = 1.0f, mr = 1.0f;
      hifi_asio_dsd_meter(h, &ml, &mr);
      if (ml != 0.0f || mr != 0.0f) {
        fail("meter is not zero while paused");
      }
      hifi_asio_dsd_set_paused(h, 0);
      continue;
    }
    if (t >= next_reset) {
      /* The driver asks for a reset (device unplugged and back): buffers are
       * rebuilt and the queued audio must carry on where it was. */
      next_reset += 1e9;
      if (hifi_asio_dsd_recover(h) != 0) {
        fail(hifi_asio_dsd_last_error());
      }
      if (g_drv.starts != 2) {
        fail("recover did not restart the driver", g_drv.starts);
      }
      continue;
    }
    if (t >= next_big) {
      /* The next DSF track appended behind the current one (gapless). */
      next_big = 1e9;
      submit(h, plan, gen, per_sec * (30 + rng.below(60)), false);
      continue;
    }
    /* SACD reader: chunks, paced to about 12 s of read-ahead. */
    if (!whole_tracks && hifi_asio_dsd_ahead(h) < per_sec * 12) {
      submit(h, plan, gen, 32 * 1024 + rng.below(700 * 1024), false);
    } else {
      wait_ms(2);
    }
    float ml = 0.0f, mr = 0.0f;
    if (hifi_asio_dsd_meter(h, &ml, &mr) != 0 || ml < 0.0f || ml > 1.0f || mr < 0.0f ||
        mr > 1.0f) {
      fail("meter out of range");
    }
  }

  /* End on a short track and let it play out, so the end is checked too. */
  ++gen;
  submit(h, plan, gen, per_sec / 2 + 12345, true);
  const auto drain_begin = std::chrono::steady_clock::now();
  while (!hifi_asio_dsd_drained(h)) {
    if (std::chrono::steady_clock::now() - drain_begin > std::chrono::seconds(10)) {
      fail("queue did not drain", hifi_asio_dsd_ahead(h));
      break;
    }
    wait_ms(5);
  }
  wait_ms(50);  // the driver still has the last buffer
  hifi_asio_dsd_close(h);

  check_played(plan, type);
  report_callbacks();
  std::printf(g_failures ? "  FAILED\n" : "  ok\n");
  return g_failures ? 1 : 0;
}

}  // namespace

int main(int argc, char** argv) {
  const char* which = argc > 1 ? argv[1] : "all";
  const double seconds = argc > 2 ? std::atof(argv[2]) : 12.0;
  timeBeginPeriod(1);
  int rc = 0;
  if (!std::strcmp(which, "msb") || !std::strcmp(which, "all")) {
    rc |= run(ASIOSTDSDInt8MSB1, "MSB-first DSD", seconds);
  }
  if (!std::strcmp(which, "lsb") || !std::strcmp(which, "all")) {
    rc |= run(ASIOSTDSDInt8LSB1, "LSB-first DSD", seconds);
  }
  if (!std::strcmp(which, "ner8") || !std::strcmp(which, "all")) {
    rc |= run(ASIOSTDSDInt8NER8, "NER8 DSD (one bit per byte)", seconds);
  }
  timeEndPeriod(1);
  std::printf(rc ? "FAILED\n" : "PASSED\n");
  return rc;
}
