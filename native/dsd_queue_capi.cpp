/* C entry points for hifi::DsdQueue, so the Rust tests can drive the queue
 * that the ASIO callback reads. Built into every variant of the native
 * library; only test code refers to them, so a release link drops them. */
#include "dsd_queue.h"

extern "C" {

void* hifi_dsd_queue_new(size_t block_pairs, size_t pool_blocks) {
  auto* q = new (std::nothrow) hifi::DsdQueue(block_pairs, pool_blocks);
  if (q && !q->ok()) {
    delete q;
    return nullptr;
  }
  return q;
}

void hifi_dsd_queue_free(void* q) { delete static_cast<hifi::DsdQueue*>(q); }

int hifi_dsd_queue_append(void* q, const uint8_t* interleaved, size_t pairs) {
  return static_cast<hifi::DsdQueue*>(q)->append(interleaved, pairs) ? 0 : -1;
}

int hifi_dsd_queue_cut(void* q, const uint8_t* interleaved, size_t pairs) {
  return static_cast<hifi::DsdQueue*>(q)->cut_and_append(interleaved, pairs) ? 0 : -1;
}

void hifi_dsd_queue_reclaim(void* q) { static_cast<hifi::DsdQueue*>(q)->reclaim(); }

size_t hifi_dsd_queue_read(void* q, uint8_t* left, uint8_t* right, size_t n, int consume) {
  return static_cast<hifi::DsdQueue*>(q)->read(left, right, n, consume != 0);
}

size_t hifi_dsd_queue_ahead(void* q) { return static_cast<hifi::DsdQueue*>(q)->ahead(); }

int hifi_dsd_queue_drained(void* q) {
  return static_cast<hifi::DsdQueue*>(q)->drained() ? 1 : 0;
}

uint32_t hifi_dsd_queue_gaps(void* q) { return static_cast<hifi::DsdQueue*>(q)->gaps(); }

size_t hifi_dsd_queue_live_blocks(void* q) {
  return static_cast<hifi::DsdQueue*>(q)->live_blocks();
}

}  // extern "C"
