/* ASIO native 1-bit DSD host (Steinberg ASIO SDK 2.3).
 *
 * Wire format from Rust: MSB-first bytes, interleaved L,R,L,R.
 *   ASIOSTDSDInt8MSB1 — copy bytes
 *   ASIOSTDSDInt8LSB1 — reverse each byte
 *   ASIOSTDSDInt8NER8 — expand each MSB-first bit to a 0/1 byte
 *
 * Does not call ASIOInit until hifi_asio_dsd_open / probe. The default
 * player build links the stub instead of this file.
 */
// Windows headers define min/max macros which break std::min/std::max under MSVC.
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include "asio_dsd_shim.h"
#include "dsd_queue.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstddef>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <new>
#include <string>
#include <vector>

#if defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

/* asiosys.h selects the IEEE-754 sample-rate typedef. Include it before asio.h. */
#include "asiosys.h"
#include "asio.h"

#if defined(HIFI_HAS_LOAD_ASIO_DRIVER)
#include "asiodrivers.h"
extern AsioDrivers* asioDrivers;
extern bool loadAsioDriver(char* name);
#endif

static std::mutex g_mu;
static std::string g_err;
static char g_err_pub[512];

static void set_err(const char* m) {
  std::lock_guard<std::mutex> lock(g_mu);
  g_err = m ? m : "";
}

static void set_errf(const char* prefix, long code) {
  char buf[256];
  std::snprintf(buf, sizeof(buf), "%s (%ld)", prefix, code);
  set_err(buf);
}

static bool future_ok(ASIOError e) { return e == ASE_SUCCESS || e == ASE_OK; }

static bool is_dsd_type(long t) {
  return t == ASIOSTDSDInt8LSB1 || t == ASIOSTDSDInt8MSB1 || t == ASIOSTDSDInt8NER8;
}

static uint8_t reverse_bits(uint8_t b) {
  b = static_cast<uint8_t>((b & 0xF0) >> 4 | (b & 0x0F) << 4);
  b = static_cast<uint8_t>((b & 0xCC) >> 2 | (b & 0x33) << 2);
  b = static_cast<uint8_t>((b & 0xAA) >> 1 | (b & 0x55) << 1);
  return b;
}

/* DSD mute is an alternating 01010101-style pattern. 0x69 is the usual MSB byte. */
static const uint8_t kSilenceMsb = 0x69;

struct Session {
  /// Audio waiting for the driver. The callback reads it without a lock.
  hifi::DsdQueue queue;
  /// Serialises the feeding side (submit, cut, freeing played blocks). The
  /// driver callback never takes it.
  std::mutex feed_mu;
  /// Set while one thread is filling driver buffers, so a second caller
  /// (a driver that calls back early, or re-enters) writes silence instead
  /// of reading the queue at the same time.
  std::atomic_flag filling = ATOMIC_FLAG_INIT;
  std::atomic<bool> paused{false};
  /// Last level per channel, written by the callback.
  std::atomic<float> lvl[2];
  /// Envelope state per channel. Callback only.
  float demod_y[2] = {0.0f, 0.0f};
  /// NER8 only: the packed bytes of one driver buffer before they are
  /// expanded to one byte per bit. Sized when the buffers are created.
  std::vector<uint8_t> packed[2];
  uint32_t dsd_rate = 0;
  int channels = 2;
  bool started = false;
  bool buffers_ready = false;
  bool post_output = false;
  long buffer_samples = 0;
  long buffer_bytes = 0;
  long sample_type = 0;
  int num_outputs = 0;
  /// Driver name/CLSID used to open this session, so a reset can reload it.
  char driver_hint[128] = {};
  ASIOBufferInfo infos[2]{};

  Session() {
    lvl[0].store(0.0f, std::memory_order_relaxed);
    lvl[1].store(0.0f, std::memory_order_relaxed);
  }
};

static std::atomic<Session*> g_session{nullptr};
static ASIOCallbacks g_callbacks{};
static bool g_driver_up = false;
/// Set from the driver callback when it asks the host to rebuild buffers.
static std::atomic<bool> g_reset_requested{false};
/// Longest the audio callback took to fill one buffer, in microseconds. The
/// callback no longer waits for anything, so this is copy time plus whatever
/// the scheduler took away from it.
static std::atomic<long> g_max_callback_us{0};
/// Silence gaps inside queued audio in sessions that are already closed.
static std::atomic<long> g_gaps_closed{0};

static void note_max(std::atomic<long>& target, long us) {
  long prev = target.load(std::memory_order_relaxed);
  while (us > prev && !target.compare_exchange_weak(prev, us)) {
  }
}

// Portable SWAR popcount (MinGW has __builtin_popcount, MSVC does not).
static inline int popcount8(uint8_t v) {
  unsigned x = static_cast<unsigned>(v);
  x = x - ((x >> 1) & 0x55555555u);
  x = (x & 0x33333333u) + ((x >> 2) & 0x33333333u);
  x = (x + (x >> 4)) & 0x0F0F0F0Fu;
  return static_cast<int>((x * 0x01010101u) >> 24);
}

/// NER8 carries one bit per byte, most significant bit of the source first.
static void expand_ner8(const uint8_t* packed, size_t packed_bytes, uint8_t* dest, size_t nbytes) {
  for (size_t i = 0; i < nbytes; ++i) {
    const size_t src_i = i / 8;
    const uint8_t b = src_i < packed_bytes ? packed[src_i] : kSilenceMsb;
    dest[i] = static_cast<uint8_t>((b >> (7 - (i & 7))) & 1);
  }
}

/// DSD silence for a whole driver buffer of this session's sample type.
static void fill_silence(Session* s, uint8_t* dest, size_t nbytes) {
  if (s->sample_type == ASIOSTDSDInt8NER8) {
    expand_ner8(nullptr, 0, dest, nbytes);
  } else {
    std::memset(dest, kSilenceMsb, nbytes);
  }
}

/// Final pass over one channel of a driver buffer that already holds `got`
/// MSB-first bytes: pad with silence, reverse for LSB drivers, and demodulate
/// the bytes as they are played. A one-pole low-pass over the ±1 bit stream
/// gives the audible envelope at the read position, so the UI meter follows the
/// music instead of the 12 s read-ahead.
static void finish_channel(Session* s, int ch, uint8_t* dest, size_t got, size_t nbytes,
                           bool lsb) {
  if (got < nbytes) {
    std::memset(dest + got, kSilenceMsb, nbytes - got);
  }
  float y = s->demod_y[ch];
  float peak = 0.0f;
  for (size_t i = 0; i < nbytes; ++i) {
    uint8_t b = dest[i];
    if (lsb) {
      b = reverse_bits(b);
      dest[i] = b;
    }
    const float avg = (static_cast<float>(popcount8(b)) * 2.0f - 8.0f) * 0.125f;
    y += 0.05f * (avg - y);
    const float a = std::abs(y);
    if (a > peak) {
      peak = a;
    }
  }
  s->demod_y[ch] = y;
  const float scaled = (peak * 2.2f) > 1.0f ? 1.0f : (peak * 2.2f);
  const float held = s->lvl[ch].load(std::memory_order_relaxed) * 0.85f;
  s->lvl[ch].store(scaled > held ? scaled : held, std::memory_order_relaxed);
}

/// Fill one half of the driver's double buffer. Runs in the driver callback:
/// no lock, no allocation, no system call.
static void write_outputs(Session* s, long index, bool consume) {
  if (!s || index < 0 || index > 1 || s->buffer_bytes <= 0 || !is_dsd_type(s->sample_type)) {
    return;
  }
  const auto began = std::chrono::steady_clock::now();
  const size_t nbytes = static_cast<size_t>(s->buffer_bytes);
  const int outs = s->num_outputs < 2 ? s->num_outputs : 2;
  uint8_t* dest[2] = {nullptr, nullptr};
  for (int ch = 0; ch < outs; ++ch) {
    dest[ch] = static_cast<uint8_t*>(s->infos[ch].buffers[index]);
  }
  if (s->filling.test_and_set(std::memory_order_acquire)) {
    for (int ch = 0; ch < outs; ++ch) {
      if (dest[ch]) {
        fill_silence(s, dest[ch], nbytes);
      }
    }
    return;
  }
  if (s->paused.load(std::memory_order_acquire)) {
    /* Output DSD silence without reading the queue, so the position freezes
     * and resume continues exactly where pause happened. */
    for (int ch = 0; ch < outs; ++ch) {
      if (dest[ch]) {
        fill_silence(s, dest[ch], nbytes);
      }
      s->lvl[ch].store(0.0f, std::memory_order_relaxed);
    }
  } else if (s->sample_type == ASIOSTDSDInt8NER8) {
    const size_t want = (std::min)(nbytes / 8, s->packed[0].size());
    const size_t got = s->queue.read(s->packed[0].data(), s->packed[1].data(), want, consume);
    for (int ch = 0; ch < outs; ++ch) {
      if (dest[ch]) {
        expand_ner8(s->packed[ch].data(), got, dest[ch], nbytes);
      }
    }
  } else {
    const bool lsb = s->sample_type == ASIOSTDSDInt8LSB1;
    const size_t got = s->queue.read(dest[0], dest[1], nbytes, consume);
    for (int ch = 0; ch < outs; ++ch) {
      if (dest[ch]) {
        finish_channel(s, ch, dest[ch], got, nbytes, lsb);
      }
    }
  }
  s->filling.clear(std::memory_order_release);
  note_max(g_max_callback_us,
           static_cast<long>(std::chrono::duration_cast<std::chrono::microseconds>(
                                 std::chrono::steady_clock::now() - began)
                                 .count()));
}

/// Size the NER8 staging buffers for the current driver buffer. Called while
/// the stream is stopped.
static bool size_packed(Session* s) {
  try {
    const size_t n = s->sample_type == ASIOSTDSDInt8NER8
                         ? static_cast<size_t>(s->buffer_bytes) / 8 + 1
                         : 0;
    s->packed[0].assign(n, kSilenceMsb);
    s->packed[1].assign(n, kSilenceMsb);
    return true;
  } catch (const std::bad_alloc&) {
    return false;
  }
}

extern "C" void hifi_asio_buffer_switch(long index, ASIOBool) {
  Session* s = g_session.load(std::memory_order_acquire);
  if (!s) {
    return;
  }
  write_outputs(s, index, true);
  if (s->post_output) {
    ASIOOutputReady();
  }
}

extern "C" ASIOTime* hifi_asio_buffer_switch_time(ASIOTime* timeInfo, long index, ASIOBool processNow) {
  hifi_asio_buffer_switch(index, processNow);
  return timeInfo;
}

extern "C" void hifi_asio_sample_rate_changed(ASIOSampleRate) {}

extern "C" long hifi_asio_message(long selector, long value, void*, double*) {
  switch (selector) {
    case kAsioSelectorSupported:
      if (value == kAsioResetRequest || value == kAsioEngineVersion || value == kAsioResyncRequest ||
          value == kAsioLatenciesChanged || value == kAsioSupportsTimeInfo) {
        return 1;
      }
      return 0;
    case kAsioResetRequest:
      /* Driver wants the host to rebuild buffers. Do it from the engine
       * thread; tearing down inside the callback would deadlock. */
      g_reset_requested.store(true, std::memory_order_release);
      return 1;
    case kAsioResyncRequest:
    case kAsioLatenciesChanged:
      return 1;
    case kAsioEngineVersion:
      return 2;
    case kAsioSupportsTimeInfo:
      return 1;
    case kAsioSupportsTimeCode:
      return 0;
    default:
      return 0;
  }
}

static long pick_buffer_size(long min_size, long max_size, long preferred, long granularity) {
  if (min_size <= 0 || max_size < min_size) {
    return -1;
  }
  auto ok = [&](long n) {
    return n >= min_size && n <= max_size && n % 8 == 0;
  };
  if (ok(preferred)) {
    return preferred;
  }
  if (granularity == 0) {
    return ok(min_size) ? min_size : -1;
  }
  if (granularity < 0) {
    for (long n = min_size; n <= max_size && n > 0; n *= 2) {
      if (ok(n)) {
        return n;
      }
      if (n > max_size / 2) {
        break;
      }
    }
    return -1;
  }
  for (long n = preferred > 0 ? preferred : min_size; n <= max_size; n += granularity) {
    if (ok(n)) {
      return n;
    }
  }
  for (long n = preferred; n >= min_size; n -= granularity) {
    if (ok(n)) {
      return n;
    }
  }
  return -1;
}

#if defined(_WIN32)
static bool resolve_clsid_name(const char* clsid, char* out, size_t out_n) {
  const char* keys[] = {"SOFTWARE\\ASIO", "SOFTWARE\\WOW6432Node\\ASIO"};
  for (const char* key : keys) {
    HKEY hk = nullptr;
    if (RegOpenKeyExA(HKEY_LOCAL_MACHINE, key, 0, KEY_READ, &hk) != ERROR_SUCCESS) {
      continue;
    }
    char name[128];
    DWORD index = 0;
    while (RegEnumKeyA(hk, index++, name, sizeof(name)) == ERROR_SUCCESS) {
      HKEY sub = nullptr;
      if (RegOpenKeyExA(hk, name, 0, KEY_READ, &sub) != ERROR_SUCCESS) {
        continue;
      }
      char val[80];
      DWORD sz = sizeof(val);
      DWORD typ = 0;
      const LONG q = RegQueryValueExA(sub, "CLSID", nullptr, &typ, reinterpret_cast<LPBYTE>(val), &sz);
      RegCloseKey(sub);
      if (q == ERROR_SUCCESS && _stricmp(val, clsid) == 0) {
        std::strncpy(out, name, out_n - 1);
        out[out_n - 1] = '\0';
        RegCloseKey(hk);
        return true;
      }
    }
    RegCloseKey(hk);
  }
  return false;
}
#endif

static int ensure_driver(const char* hint) {
#if !defined(HIFI_HAS_LOAD_ASIO_DRIVER)
  (void)hint;
  set_err("ASIO driver loader not linked");
  return -2;
#else
  if (!hint || !hint[0]) {
    set_err("no ASIO driver name");
    return -1;
  }
  char chosen[128];
  std::memset(chosen, 0, sizeof(chosen));
  if (hint[0] == '{') {
#if defined(_WIN32)
    if (!resolve_clsid_name(hint, chosen, sizeof(chosen))) {
      set_err("ASIO CLSID not found in registry");
      return -1;
    }
#else
    set_err("ASIO CLSID lookup is Windows-only");
    return -1;
#endif
  } else {
    std::strncpy(chosen, hint, sizeof(chosen) - 1);
  }
  if (!asioDrivers) {
    asioDrivers = new AsioDrivers();
  }
  char storage[32][32];
  char* ptrs[32];
  std::memset(storage, 0, sizeof(storage));
  for (int i = 0; i < 32; ++i) {
    ptrs[i] = storage[i];
  }
  const long n = asioDrivers->getDriverNames(ptrs, 32);
  char load_name[128];
  std::strncpy(load_name, chosen, sizeof(load_name) - 1);
  load_name[sizeof(load_name) - 1] = '\0';
  for (long i = 0; i < n; ++i) {
    if (_stricmp(ptrs[i], chosen) == 0) {
      std::strncpy(load_name, ptrs[i], sizeof(load_name) - 1);
      load_name[sizeof(load_name) - 1] = '\0';
      break;
    }
  }
  if (!loadAsioDriver(load_name)) {
    set_err("loadAsioDriver failed（设备可能未连接，或仍被 WASAPI/DoP 独占）");
    return -1;
  }
  return 0;
#endif
}

static void driver_down() {
  if (g_driver_up) {
    ASIOExit();
    g_driver_up = false;
  }
}

static void fail_session(Session* s, const char* msg) {
  set_err(msg);
  if (s && s->buffers_ready) {
    ASIODisposeBuffers();
    s->buffers_ready = false;
  }
  g_session.store(nullptr, std::memory_order_release);
  driver_down();
  delete s;
}

extern "C" int hifi_asio_dsd_available(void) { return 1; }

extern "C" const char* hifi_asio_dsd_last_error(void) {
  std::lock_guard<std::mutex> lock(g_mu);
  std::snprintf(g_err_pub, sizeof(g_err_pub), "%s", g_err.c_str());
  return g_err_pub;
}

extern "C" int hifi_asio_dsd_probe(const char* clsid_utf8) {
  if (ensure_driver(clsid_utf8) != 0) {
    return -1;
  }
  ASIODriverInfo info;
  std::memset(&info, 0, sizeof(info));
  info.asioVersion = 2;
#if defined(_WIN32)
  info.sysRef = reinterpret_cast<void*>(GetForegroundWindow());
#endif
  const ASIOError probe_rc = ASIOInit(&info);
  if (probe_rc != ASE_OK) {
    if (probe_rc == ASE_NotPresent) {
      set_err("ASIOInit failed: 设备未连接或不可用 (ASE_NotPresent)");
    } else {
      set_errf("ASIOInit failed during probe", static_cast<long>(probe_rc));
    }
#if defined(HIFI_HAS_LOAD_ASIO_DRIVER)
    if (asioDrivers) {
      asioDrivers->removeCurrentDriver();
    }
#endif
    return -1;
  }
  g_driver_up = true;
  ASIOIoFormat fmt;
  std::memset(&fmt, 0, sizeof(fmt));
  fmt.FormatType = kASIODSDFormat;
  const ASIOError e = ASIOFuture(kAsioCanDoIoFormat, &fmt);
  const bool yes = future_ok(e) && fmt.FormatType == kASIODSDFormat;
  driver_down();
  if (!yes) {
    set_err("driver cannot do ASIO DSD io format");
    return 0;
  }
  return 1;
}

extern "C" int hifi_asio_dsd_open(const char* clsid_utf8, uint32_t dsd_rate, int channels,
                                  size_t reserve_per_channel, void** out_handle) {
  if (!out_handle) {
    set_err("null out_handle");
    return -1;
  }
  *out_handle = nullptr;
  if (channels < 1 || channels > 2) {
    set_err("channels must be 1 or 2");
    return -1;
  }
  if (dsd_rate == 0) {
    set_err("bad DSD rate");
    return -1;
  }
  if (g_session.load(std::memory_order_acquire)) {
    set_err("ASIO session already open");
    return -1;
  }
  if (ensure_driver(clsid_utf8) != 0) {
    return -1;
  }
  ASIODriverInfo info;
  std::memset(&info, 0, sizeof(info));
  info.asioVersion = 2;
#if defined(_WIN32)
  info.sysRef = reinterpret_cast<void*>(GetForegroundWindow());
#endif
  const ASIOError init_rc = ASIOInit(&info);
  if (init_rc != ASE_OK) {
    if (init_rc == ASE_NotPresent) {
      set_err("ASIOInit failed: 设备未连接或不可用 (ASE_NotPresent)");
    } else if (info.errorMessage[0]) {
      set_errf(info.errorMessage, static_cast<long>(init_rc));
    } else {
      set_errf("ASIOInit failed", static_cast<long>(init_rc));
    }
#if defined(HIFI_HAS_LOAD_ASIO_DRIVER)
    /* Init failed: the driver is not started. Drop the loaded DLL so the
     * next open is not stuck inside a second ASIOInit. */
    if (asioDrivers) {
      asioDrivers->removeCurrentDriver();
    }
#endif
    return -1;
  }
  g_driver_up = true;

  ASIOIoFormat fmt;
  std::memset(&fmt, 0, sizeof(fmt));
  fmt.FormatType = kASIODSDFormat;
  const ASIOError fmt_rc = ASIOFuture(kAsioSetIoFormat, &fmt);
  if (!future_ok(fmt_rc) || fmt.FormatType != kASIODSDFormat) {
    set_err("ASIOFuture(kAsioSetIoFormat DSD) failed");
    driver_down();
    return -1;
  }

  const ASIOSampleRate rate = static_cast<ASIOSampleRate>(dsd_rate);
  if (ASIOCanSampleRate(rate) != ASE_OK || ASIOSetSampleRate(rate) != ASE_OK) {
    ASIOSampleRate cur = 0;
    ASIOGetSampleRate(&cur);
    if (cur + 1.0 < rate || cur - 1.0 > rate) {
      set_err("driver rejected DSD sample rate");
      driver_down();
      return -1;
    }
  }

  long ins = 0;
  long outs = 0;
  if (ASIOGetChannels(&ins, &outs) != ASE_OK || outs < 1) {
    set_err("ASIOGetChannels failed");
    driver_down();
    return -1;
  }
  long min_size = 0, max_size = 0, preferred = 0, granularity = 0;
  if (ASIOGetBufferSize(&min_size, &max_size, &preferred, &granularity) != ASE_OK) {
    set_err("ASIOGetBufferSize failed");
    driver_down();
    return -1;
  }
  const long bsize = pick_buffer_size(min_size, max_size, preferred, granularity);
  if (bsize <= 0) {
    set_err("no DSD-aligned ASIO buffer size");
    driver_down();
    return -1;
  }

  Session* s = nullptr;
  try {
    s = new Session();
  } catch (const std::bad_alloc&) {
    set_err("out of memory");
    driver_down();
    return -1;
  }
  if (!s->queue.ok()) {
    set_err("out of memory");
    driver_down();
    delete s;
    return -1;
  }
  s->dsd_rate = dsd_rate;
  s->channels = channels;
  if (clsid_utf8) {
    std::strncpy(s->driver_hint, clsid_utf8, sizeof(s->driver_hint) - 1);
  }
  g_max_callback_us.store(0, std::memory_order_relaxed);
  g_gaps_closed.store(0, std::memory_order_relaxed);
  /* The queue grows block by block and never moves queued bytes, so there is
   * nothing to reserve up front. */
  (void)reserve_per_channel;
  s->buffer_samples = bsize;
  s->num_outputs = outs > 2 ? 2 : static_cast<int>(outs);
  for (int i = 0; i < s->num_outputs; ++i) {
    s->infos[i].isInput = ASIOFalse;
    s->infos[i].channelNum = i;
    s->infos[i].buffers[0] = s->infos[i].buffers[1] = nullptr;
  }
  g_callbacks.bufferSwitch = &hifi_asio_buffer_switch;
  g_callbacks.bufferSwitchTimeInfo = &hifi_asio_buffer_switch_time;
  g_callbacks.sampleRateDidChange = &hifi_asio_sample_rate_changed;
  g_callbacks.asioMessage = &hifi_asio_message;
  g_session.store(s, std::memory_order_release);

  const ASIOError created = ASIOCreateBuffers(s->infos, s->num_outputs, bsize, &g_callbacks);
  if (created != ASE_OK) {
    set_errf("ASIOCreateBuffers failed", created);
    g_session.store(nullptr, std::memory_order_release);
    driver_down();
    delete s;
    return -1;
  }
  s->buffers_ready = true;

  ASIOChannelInfo ci;
  std::memset(&ci, 0, sizeof(ci));
  ci.channel = s->infos[0].channelNum;
  ci.isInput = ASIOFalse;
  if (ASIOGetChannelInfo(&ci) != ASE_OK || !is_dsd_type(ci.type)) {
    fail_session(s, "driver did not switch to a DSD sample type");
    return -1;
  }
  s->sample_type = ci.type;
  if (ci.type == ASIOSTDSDInt8NER8) {
    s->buffer_bytes = bsize;
  } else {
    s->buffer_bytes = bsize / 8;
  }
  if (s->buffer_bytes <= 0) {
    fail_session(s, "DSD buffer byte size is zero");
    return -1;
  }
  if (!size_packed(s)) {
    fail_session(s, "out of memory");
    return -1;
  }
  if (ASIOOutputReady() == ASE_OK) {
    s->post_output = true;
  }
  write_outputs(s, 0, false);
  write_outputs(s, 1, false);
  *out_handle = s;
  set_err("");
  return 0;
}

extern "C" int hifi_asio_dsd_submit(void* handle, const uint8_t* bytes, size_t nbytes) {
  if (!handle || !bytes || nbytes < 2) {
    set_err("bad submit args");
    return -1;
  }
  auto* s = static_cast<Session*>(handle);
  std::lock_guard<std::mutex> lock(s->feed_mu);
  if (!s->queue.append(bytes, nbytes / 2)) {
    set_err("out of memory for DSD buffer");
    return -1;
  }
  return 0;
}

extern "C" int hifi_asio_dsd_cut_and_append(void* handle, const uint8_t* bytes, size_t nbytes) {
  if (!handle || !bytes || nbytes < 2) {
    set_err("bad cut args");
    return -1;
  }
  auto* s = static_cast<Session*>(handle);
  std::lock_guard<std::mutex> lock(s->feed_mu);
  if (!s->queue.cut_and_append(bytes, nbytes / 2)) {
    set_err("out of memory for DSD cut");
    return -1;
  }
  set_err("");
  return 0;
}

/// Give back the blocks the driver has already played. The engine polls
/// `drained`/`ahead` several times a second, which is often enough; when the
/// feeder is in the middle of an append it frees them itself.
static void free_played(Session* s) {
  std::unique_lock<std::mutex> lock(s->feed_mu, std::try_to_lock);
  if (lock.owns_lock()) {
    s->queue.reclaim();
  }
}

extern "C" int hifi_asio_dsd_drained(void* handle) {
  if (!handle) {
    return 0;
  }
  auto* s = static_cast<Session*>(handle);
  free_played(s);
  return s->queue.drained() ? 1 : 0;
}

extern "C" size_t hifi_asio_dsd_ahead(void* handle) {
  if (!handle) {
    return 0;
  }
  auto* s = static_cast<Session*>(handle);
  free_played(s);
  return s->queue.ahead();
}

extern "C" int hifi_asio_dsd_start(void* handle) {
  if (!handle) {
    set_err("null handle");
    return -1;
  }
  auto* s = static_cast<Session*>(handle);
  if (!s->buffers_ready) {
    set_err("ASIO buffers were not created");
    return -1;
  }
  write_outputs(s, 1, true);
  const ASIOError e = ASIOStart();
  if (e != ASE_OK) {
    set_errf("ASIOStart failed", e);
    return -1;
  }
  s->started = true;
  return 0;
}

extern "C" int hifi_asio_dsd_reset_pending(void*) {
  return g_reset_requested.load(std::memory_order_acquire) ? 1 : 0;
}

/* Re-apply the DSD format and create buffers on an already-initialised driver. */
static int arm_buffers(Session* s) {
  for (int i = 0; i < s->num_outputs; ++i) {
    s->infos[i].buffers[0] = nullptr;
    s->infos[i].buffers[1] = nullptr;
  }
  ASIOIoFormat fmt;
  std::memset(&fmt, 0, sizeof(fmt));
  fmt.FormatType = kASIODSDFormat;
  if (!future_ok(ASIOFuture(kAsioSetIoFormat, &fmt))) {
    set_err("ASIOFuture(kAsioSetIoFormat DSD) failed on reset");
    return -1;
  }
  const ASIOSampleRate rate = static_cast<ASIOSampleRate>(s->dsd_rate);
  (void)ASIOSetSampleRate(rate);
  const ASIOError created =
      ASIOCreateBuffers(s->infos, s->num_outputs, s->buffer_samples, &g_callbacks);
  if (created != ASE_OK) {
    set_errf("ASIOCreateBuffers failed on reset", created);
    return -1;
  }
  s->buffers_ready = true;
  ASIOChannelInfo ci;
  std::memset(&ci, 0, sizeof(ci));
  ci.channel = s->infos[0].channelNum;
  ci.isInput = ASIOFalse;
  if (ASIOGetChannelInfo(&ci) == ASE_OK && is_dsd_type(ci.type)) {
    s->sample_type = ci.type;
    s->buffer_bytes = (ci.type == ASIOSTDSDInt8NER8) ? s->buffer_samples
                                                     : s->buffer_samples / 8;
  }
  if (!size_packed(s)) {
    set_err("out of memory on reset");
    return -1;
  }
  s->post_output = (ASIOOutputReady() == ASE_OK);
  return 0;
}

/* Heavier fallback: drop the driver and load it again, keeping the queued audio
 * in this session so playback can continue after the reset. */
static int reopen_driver(Session* s) {
  if (s->buffers_ready) {
    ASIODisposeBuffers();
    s->buffers_ready = false;
  }
  driver_down();
  if (ensure_driver(s->driver_hint) != 0) {
    return -1;
  }
  ASIODriverInfo info;
  std::memset(&info, 0, sizeof(info));
  info.asioVersion = 2;
#if defined(_WIN32)
  info.sysRef = reinterpret_cast<void*>(GetForegroundWindow());
#endif
  if (ASIOInit(&info) != ASE_OK) {
    set_err(info.errorMessage[0] ? info.errorMessage : "ASIOInit failed on reset");
    return -1;
  }
  g_driver_up = true;
  return arm_buffers(s);
}

extern "C" int hifi_asio_dsd_recover(void* handle) {
  if (!handle) {
    return -1;
  }
  auto* s = static_cast<Session*>(handle);
  g_reset_requested.store(false, std::memory_order_release);
  if (s->started) {
    ASIOStop();
    s->started = false;
  }
  if (s->buffers_ready) {
    ASIODisposeBuffers();
    s->buffers_ready = false;
  }
  /* First try to rebuild in place; if the driver rejects that (the -994 seen
   * after some resets), reload the driver and rebuild from scratch. */
  if (arm_buffers(s) != 0) {
    if (reopen_driver(s) != 0) {
      return -1;
    }
  }
  /* The new driver buffers hold whatever the driver left in them, and all
   * zeros is loud noise in DSD. Start from silence; the queued audio follows
   * from the first callback. */
  for (int ch = 0; ch < s->num_outputs && ch < 2; ++ch) {
    for (int half = 0; half < 2; ++half) {
      if (auto* dest = static_cast<uint8_t*>(s->infos[ch].buffers[half])) {
        fill_silence(s, dest, static_cast<size_t>(s->buffer_bytes));
      }
    }
  }
  const ASIOError started = ASIOStart();
  if (started != ASE_OK) {
    set_errf("ASIOStart failed on reset", started);
    return -1;
  }
  s->started = true;
  set_err("");
  return 0;
}

extern "C" int hifi_asio_dsd_set_paused(void* handle, int paused) {
  if (!handle) {
    return -1;
  }
  auto* s = static_cast<Session*>(handle);
  s->paused.store(paused != 0, std::memory_order_release);
  if (paused != 0) {
    s->lvl[0].store(0.0f, std::memory_order_relaxed);
    s->lvl[1].store(0.0f, std::memory_order_relaxed);
  }
  return 0;
}

extern "C" int hifi_asio_dsd_meter(void* handle, float* l, float* r) {
  if (!handle || !l || !r) {
    return -1;
  }
  auto* s = static_cast<Session*>(handle);
  *l = s->lvl[0].load(std::memory_order_relaxed);
  *r = s->lvl[1].load(std::memory_order_relaxed);
  return 0;
}

extern "C" long hifi_asio_dsd_max_callback_us(void) {
  return g_max_callback_us.load(std::memory_order_relaxed);
}

extern "C" long hifi_asio_dsd_gaps(void) {
  long n = g_gaps_closed.load(std::memory_order_relaxed);
  if (Session* s = g_session.load(std::memory_order_acquire)) {
    n += static_cast<long>(s->queue.gaps());
  }
  return n;
}

extern "C" void hifi_asio_dsd_close(void* handle) {
  if (!handle) {
    return;
  }
  auto* s = static_cast<Session*>(handle);
  /* Stop the callback path before touching buffers: clear the published
   * pointer first so an in-flight bufferSwitch bails out immediately. */
  g_session.store(nullptr, std::memory_order_release);
  if (s->started) {
    ASIOStop();
    s->started = false;
  }
  if (s->buffers_ready) {
    ASIODisposeBuffers();
    s->buffers_ready = false;
  }
  driver_down();
  g_gaps_closed.fetch_add(static_cast<long>(s->queue.gaps()), std::memory_order_relaxed);
  delete s;
}

