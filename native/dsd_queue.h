/* Stereo DSD byte queue between the feeder thread and the ASIO driver callback.
 *
 * The driver callback must never wait: a late buffer on a DSD DAC is a loud
 * click or a burst of noise. The queue this replaces was a pair of
 * std::deque<uint8_t> behind a mutex, so the callback queued up behind every
 * append, and an append could hold the mutex for tens of milliseconds while
 * the deque allocated.
 *
 * Here the callback takes no lock, makes no system call and never allocates or
 * frees. It copies bytes and stores a few atomics.
 *
 * Layout: a singly linked chain of fixed-size blocks. Each block holds the
 * same number of bytes for the left and the right channel.
 *
 *   producer  writes into the tail block, then publishes the new length; links
 *             a new block once the tail is full; frees blocks the consumer has
 *             left behind.
 *   consumer  reads up to the published length and follows `next` when a block
 *             is used up. It tells the producer which block it is in.
 *
 * A cut (seek, skip) replaces the whole chain: the producer builds a new chain
 * and posts its first block; the consumer switches to it at its next read. The
 * old chain is freed only after the consumer has reported the switch.
 *
 * Threads: exactly one consumer at a time. Producer calls (append, cut,
 * reclaim, and the destructor) must not overlap each other; the caller
 * serialises them. ahead(), drained(), gaps() and live_blocks() may be called
 * from any thread.
 */
#pragma once

#include <atomic>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <new>

namespace hifi {

class DsdQueue {
 public:
  /* `block_pairs`: bytes per channel in one block. `pool_blocks`: how many
   * used blocks to keep for reuse instead of returning them to the heap. */
  explicit DsdQueue(size_t block_pairs = 64 * 1024, size_t pool_blocks = 32)
      : cap_(block_pairs ? block_pairs : 1), pool_max_(pool_blocks) {
    Block* first = alloc_block(0);
    head_ = tail_ = first;
    rd_ = first;
    rd_pub_.store(first, std::memory_order_release);
  }

  ~DsdQueue() {
    /* A posted cut that was never taken is the current chain, so it is freed
     * through head_. */
    free_chain(head_);
    while (retired_) {
      Block* chain = retired_;
      retired_ = chain->retired_next;
      free_chain(chain);
    }
    while (pool_) {
      Block* b = pool_;
      pool_ = b->next.load(std::memory_order_relaxed);
      destroy_block(b);
    }
  }

  DsdQueue(const DsdQueue&) = delete;
  DsdQueue& operator=(const DsdQueue&) = delete;

  /* False when the first block could not be allocated. */
  bool ok() const { return head_ != nullptr; }

  /* ---------------- producer ---------------- */

  /* Queue `pairs` stereo bytes from interleaved L,R,L,R input. False when out
   * of memory; the pairs copied before that stay queued. */
  bool append(const uint8_t* interleaved, size_t pairs) {
    if (!ok()) {
      return false;
    }
    reclaim();
    return append_more(interleaved, pairs);
  }

  /* Drop everything the consumer has not read yet and continue with these
   * bytes. The consumer switches at its next read. False when out of memory;
   * the queue is then unchanged, or cut with only part of the new data. */
  bool cut_and_append(const uint8_t* interleaved, size_t pairs) {
    if (!ok()) {
      return false;
    }
    reclaim();
    const uint32_t seq = (seq_ + 1) & kSeqMask;
    Block* first = alloc_block(seq);
    if (!first) {
      return false;
    }
    const size_t n = pairs < cap_ ? pairs : cap_;
    split(interleaved, n, first->ch[0], first->ch[1]);
    first->len.store(n, std::memory_order_relaxed);

    Block* old_head = head_;
    head_ = tail_ = first;
    tail_len_ = n;
    seq_ = seq;
    written_ = n;
    any_written_.store(n > 0, std::memory_order_release);
    pstate_.store(pack(seq, n), std::memory_order_release);

    Block* unseen = cut_head_.exchange(first, std::memory_order_acq_rel);
    if (unseen) {
      /* The previous cut was never taken: its chain (which is `old_head`) has
       * no reader and can go now. */
      free_chain(old_head);
    } else {
      /* The consumer may still be inside the old chain. */
      old_head->retired_next = retired_;
      retired_ = old_head;
    }
    return append_more(interleaved + n * 2, pairs - n);
  }

  /* Free the blocks the consumer has finished with. Cheap; call it from the
   * producer side whenever convenient. */
  void reclaim() {
    if (!ok()) {
      return;
    }
    const uint64_t c = cstate_.load(std::memory_order_acquire);
    if (seq_of(c) != seq_) {
      return;  // consumer has not switched to the current chain yet
    }
    /* It has, so nothing reads the retired chains any more. */
    while (retired_) {
      Block* chain = retired_;
      retired_ = chain->retired_next;
      free_chain(chain);
    }
    /* `rd_pub_` was stored before the matching `cstate_`, so it points into
     * the current chain, at or after `head_`. */
    Block* reading = rd_pub_.load(std::memory_order_acquire);
    while (head_ != reading) {
      Block* next = head_->next.load(std::memory_order_relaxed);
      if (!next) {
        break;  // cannot happen; never free the block we would stand on
      }
      release_block(head_);
      head_ = next;
    }
  }

  /* ---------------- any thread ---------------- */

  /* Bytes per channel queued and not read yet. */
  size_t ahead() const {
    /* Consumer first: the producer count read afterwards can only be larger. */
    const uint64_t c = cstate_.load(std::memory_order_acquire);
    const uint64_t p = pstate_.load(std::memory_order_acquire);
    if (seq_of(c) != seq_of(p)) {
      return static_cast<size_t>(count_of(p));  // nothing of this chain read
    }
    return static_cast<size_t>((count_of(p) - count_of(c)) & kCountMask);
  }

  /* True once audio was queued since the last cut and all of it was read. */
  bool drained() const {
    return any_written_.load(std::memory_order_acquire) && ahead() == 0;
  }

  /* Times the consumer ran dry in the middle of queued audio and more arrived
   * later: each one is a stretch of silence the listener heard. */
  uint32_t gaps() const { return gaps_.load(std::memory_order_relaxed); }

  /* Blocks currently allocated, pooled ones included. */
  size_t live_blocks() const { return live_.load(std::memory_order_relaxed); }

  size_t block_pairs() const { return cap_; }

  /* ---------------- consumer ---------------- */

  /* Copy up to `n` bytes per channel into `left` and `right` (either may be
   * null). Returns how many were available; the caller fills the rest with
   * silence. With `consume` false the read position does not move.
   * Wait-free: no lock, no allocation, no system call. */
  size_t read(uint8_t* left, uint8_t* right, size_t n, bool consume) {
    if (!rd_) {
      return 0;
    }
    if (cut_head_.load(std::memory_order_acquire)) {
      if (Block* c = cut_head_.exchange(nullptr, std::memory_order_acq_rel)) {
        rd_ = c;
        rd_off_ = 0;
        consumed_ = 0;
        cseq_ = c->seq;
        played_ = false;
        starved_ = false;
        /* Order matters: the producer trusts `rd_pub_` only after it has seen
         * the new sequence in `cstate_`. */
        rd_pub_.store(c, std::memory_order_release);
        cstate_.store(pack(cseq_, 0), std::memory_order_release);
      }
    }
    Block* b = rd_;
    size_t off = rd_off_;
    size_t done = 0;
    while (done < n) {
      const size_t len = b->len.load(std::memory_order_acquire);
      if (off < len) {
        size_t k = len - off;
        if (k > n - done) {
          k = n - done;
        }
        if (left) {
          std::memcpy(left + done, b->ch[0] + off, k);
        }
        if (right) {
          std::memcpy(right + done, b->ch[1] + off, k);
        }
        off += k;
        done += k;
        continue;
      }
      if (off < cap_) {
        break;  // the tail block has no more data yet
      }
      Block* next = b->next.load(std::memory_order_acquire);
      if (!next) {
        break;
      }
      b = next;
      off = 0;
      if (consume) {
        /* From here on the previous block is not touched again, so the
         * producer may free it. */
        rd_pub_.store(b, std::memory_order_release);
      }
    }
    if (consume) {
      rd_ = b;
      rd_off_ = off;
      if (done > 0) {
        consumed_ = (consumed_ + done) & kCountMask;
        cstate_.store(pack(cseq_, consumed_), std::memory_order_release);
        if (starved_) {
          gaps_.fetch_add(1, std::memory_order_relaxed);
          starved_ = false;
        }
        played_ = true;
      }
      if (done < n && played_) {
        starved_ = true;
      }
    }
    return done;
  }

 private:
  struct Block {
    std::atomic<Block*> next{nullptr};
    /* Bytes per channel the producer has published in this block. */
    std::atomic<size_t> len{0};
    /* Which cut this chain belongs to. Written before the block is shared. */
    uint32_t seq = 0;
    /* Producer only: links the first blocks of retired chains. */
    Block* retired_next = nullptr;
    uint8_t* ch[2] = {nullptr, nullptr};
  };

  /* Sequence in the top 24 bits, byte count in the low 40. Both wrap; only
   * equality of sequences and differences of counts are ever used, so the
   * wrap is harmless. */
  static constexpr uint64_t kCountMask = (uint64_t{1} << 40) - 1;
  static constexpr uint32_t kSeqMask = (uint32_t{1} << 24) - 1;

  static uint64_t pack(uint32_t seq, uint64_t count) {
    return (static_cast<uint64_t>(seq & kSeqMask) << 40) | (count & kCountMask);
  }
  static uint32_t seq_of(uint64_t v) { return static_cast<uint32_t>(v >> 40); }
  static uint64_t count_of(uint64_t v) { return v & kCountMask; }

  static void split(const uint8_t* interleaved, size_t pairs, uint8_t* left, uint8_t* right) {
    for (size_t i = 0; i < pairs; ++i) {
      left[i] = interleaved[i * 2];
      right[i] = interleaved[i * 2 + 1];
    }
  }

  bool append_more(const uint8_t* interleaved, size_t pairs) {
    while (pairs > 0) {
      if (tail_len_ == cap_) {
        Block* nb = alloc_block(seq_);
        if (!nb) {
          return false;
        }
        const size_t n = pairs < cap_ ? pairs : cap_;
        split(interleaved, n, nb->ch[0], nb->ch[1]);
        nb->len.store(n, std::memory_order_relaxed);
        /* Publishing `next` also publishes the block's contents. */
        tail_->next.store(nb, std::memory_order_release);
        tail_ = nb;
        tail_len_ = n;
        note_written(n);
        interleaved += n * 2;
        pairs -= n;
        continue;
      }
      size_t n = cap_ - tail_len_;
      if (n > pairs) {
        n = pairs;
      }
      split(interleaved, n, tail_->ch[0] + tail_len_, tail_->ch[1] + tail_len_);
      tail_len_ += n;
      tail_->len.store(tail_len_, std::memory_order_release);
      note_written(n);
      interleaved += n * 2;
      pairs -= n;
    }
    return true;
  }

  void note_written(size_t n) {
    written_ = (written_ + n) & kCountMask;
    pstate_.store(pack(seq_, written_), std::memory_order_release);
    any_written_.store(true, std::memory_order_release);
  }

  Block* alloc_block(uint32_t seq) {
    Block* b = pool_;
    if (b) {
      pool_ = b->next.load(std::memory_order_relaxed);
      --pool_count_;
    } else {
      void* mem = ::operator new(sizeof(Block) + cap_ * 2, std::nothrow);
      if (!mem) {
        return nullptr;
      }
      b = new (mem) Block();
      b->ch[0] = static_cast<uint8_t*>(mem) + sizeof(Block);
      b->ch[1] = b->ch[0] + cap_;
      live_.fetch_add(1, std::memory_order_relaxed);
    }
    b->next.store(nullptr, std::memory_order_relaxed);
    b->len.store(0, std::memory_order_relaxed);
    b->seq = seq;
    b->retired_next = nullptr;
    return b;
  }

  void release_block(Block* b) {
    if (pool_count_ < pool_max_) {
      b->next.store(pool_, std::memory_order_relaxed);
      pool_ = b;
      ++pool_count_;
    } else {
      destroy_block(b);
    }
  }

  void destroy_block(Block* b) {
    b->~Block();
    ::operator delete(static_cast<void*>(b));
    live_.fetch_sub(1, std::memory_order_relaxed);
  }

  void free_chain(Block* b) {
    while (b) {
      Block* next = b->next.load(std::memory_order_relaxed);
      release_block(b);
      b = next;
    }
  }

  const size_t cap_;
  const size_t pool_max_;

  /* Producer only. */
  Block* head_ = nullptr;  // oldest block of the current chain not yet freed
  Block* tail_ = nullptr;
  size_t tail_len_ = 0;
  uint32_t seq_ = 0;
  uint64_t written_ = 0;
  Block* retired_ = nullptr;
  Block* pool_ = nullptr;
  size_t pool_count_ = 0;

  /* Consumer only. */
  Block* rd_ = nullptr;
  size_t rd_off_ = 0;
  uint64_t consumed_ = 0;
  uint32_t cseq_ = 0;
  bool played_ = false;
  bool starved_ = false;

  /* Shared. */
  std::atomic<Block*> cut_head_{nullptr};  // producer posts, consumer takes
  std::atomic<Block*> rd_pub_{nullptr};    // the block the consumer is in
  std::atomic<uint64_t> cstate_{0};        // consumer: sequence + bytes read
  std::atomic<uint64_t> pstate_{0};        // producer: sequence + bytes written
  std::atomic<bool> any_written_{false};
  std::atomic<uint32_t> gaps_{0};
  std::atomic<size_t> live_{0};
};

}  // namespace hifi
