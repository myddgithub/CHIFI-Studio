/* C ABI for HiFi Player ASIO native 1-bit DSD.
 * Implemented in asio_dsd_shim.cpp when Steinberg ASIO SDK is present
 * (build.rs sets HIFI_ASIO_NATIVE_SDK). Otherwise a stub is linked.
 */
#pragma once

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Return 1 if this build was compiled against the ASIO SDK with native DSD support. */
int hifi_asio_dsd_available(void);

/* Probe whether a driver claims DSD. `name_or_clsid` is the driver name
 * (what loadAsioDriver compares) or a "{CLSID}". NULL is an error.
 * Returns 1 = yes, 0 = no, negative = error. Calls ASIOInit. */
int hifi_asio_dsd_probe(const char *name_or_clsid);

/* Open a native DSD output session.
 * dsd_rate: 2822400 (DSD64), 5644800 (DSD128), …
 * channels: 1 or 2
 * reserve_per_channel: ignored. The queue grows in fixed blocks and the
 *   driver callback never allocates. Kept so the ABI does not change.
 * Returns 0 on success and writes opaque handle to *out_handle.
 * Creates ASIO buffers. Does not start streaming. */
int hifi_asio_dsd_open(
    const char *name_or_clsid,
    uint32_t dsd_rate,
    int channels,
    size_t reserve_per_channel,
    void **out_handle);

/* Queue interleaved MSB-first bytes: L,R,L,R (one byte = 8 samples).
 * Before start, or append after start. Returns 0 on success. */
int hifi_asio_dsd_submit(void *handle, const uint8_t *bytes, size_t nbytes);

/* Drop audio the DAC has not played yet and continue with these bytes from
 * the next driver buffer on. Does not stop ASIO. One hardware buffer already
 * given to the driver may still be the previous track. Returns 0 on success. */
int hifi_asio_dsd_cut_and_append(void *handle, const uint8_t *bytes, size_t nbytes);

/* Start ASIO streaming. */
int hifi_asio_dsd_start(void *handle);

/* 1 when the read cursor has reached the end of both channel buffers.
 * 0 when audio is still queued, or the handle is null. */
int hifi_asio_dsd_drained(void *handle);

/* Per-channel bytes the DAC has not read yet. 0 if drained or null. */
size_t hifi_asio_dsd_ahead(void *handle);

/* 1 when the driver asked the host to rebuild buffers (kAsioResetRequest).
 * Poll from a non-realtime thread and then call hifi_asio_dsd_recover. */
int hifi_asio_dsd_reset_pending(void *handle);

/* Stop, dispose and recreate the buffers, then start again. Call from the
 * engine thread, never from the driver callback. 0 on success. */
int hifi_asio_dsd_recover(void *handle);

/* Output DSD silence without consuming buffered audio; the read position
 * freezes and resume continues from the same byte. 0 on success. */
int hifi_asio_dsd_set_paused(void *handle, int paused);

/* Envelope at the read cursor (0.0–1.0 per channel), updated by the callback. */
int hifi_asio_dsd_meter(void *handle, float *l, float *r);

/* Longest the driver callback took to fill one buffer since the session
 * opened, in µs. The callback takes no lock, so a large value means the
 * thread was descheduled. */
long hifi_asio_dsd_max_callback_us(void);

/* Times since the session opened that the driver ran out of queued audio and
 * more arrived afterwards without a cut: each is a stretch of silence inside
 * the music. Running dry at the end of a track is not counted until the next
 * track is appended behind it. */
long hifi_asio_dsd_gaps(void);

/* Stop and destroy. Safe on NULL. */
void hifi_asio_dsd_close(void *handle);

/* Last error message (static buffer, UTF-8). */
const char *hifi_asio_dsd_last_error(void);

#ifdef __cplusplus
}
#endif
