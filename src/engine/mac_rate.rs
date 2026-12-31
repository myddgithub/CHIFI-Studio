//! Output sample-rate choice for a USB DAC. No Core Audio calls — unit-tested
//! without opening a device. The desktop Mac path caps playback at 384 kHz.

/// USB-C DAC / headphone-amp dongles in this product are limited to 384 kHz.
pub const MAC_DAC_MAX_HZ: u32 = 384_000;

/// Rates shown in the Mac max-rate menu, lowest first.
pub const MAC_RATE_CHOICES: &[u32] = &[
    44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000,
];

/// DSD on Mac is converted to 88.2 kHz PCM before the output stage.
pub const MAC_DSD_PCM_HZ: u32 = 88_200;

/// Keep a saved or requested cap inside 44.1–384 kHz. 0 means the product max.
pub fn clamp_max_rate(max_hz: u32) -> u32 {
    if max_hz == 0 {
        MAC_DAC_MAX_HZ
    } else {
        max_hz.clamp(44_100, MAC_DAC_MAX_HZ)
    }
}

/// Expand Core Audio nominal-rate ranges into discrete integer rates.
/// A range such as 44100–48000 contributes both ends when they differ.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn expand_rate_ranges(ranges: &[(f64, f64)]) -> Vec<u32> {
    let mut out = Vec::new();
    for &(lo, hi) in ranges {
        let a = lo.round() as u32;
        let b = hi.round() as u32;
        if a > 0 {
            out.push(a);
        }
        if b > 0 && b != a {
            out.push(b);
        }
        for &choice in MAC_RATE_CHOICES {
            if choice >= a && choice <= b.max(a) {
                out.push(choice);
            }
        }
    }
    out.retain(|r| super::exclusive_plan::plausible_pcm_rate(*r));
    out.sort_unstable();
    out.dedup();
    out
}

/// Rate the decoder should produce, and that the device should be asked to open.
///
/// `native_hz` is the file rate, or [`MAC_DSD_PCM_HZ`] for DSD converted to PCM.
/// `0` means unknown: keep `device_default_hz`.
/// The result never exceeds `max_hz` or [`MAC_DAC_MAX_HZ`] when the device
/// lists any rate at or below the cap. If the device's lowest listed rate is
/// already above the cap, the smallest listed rate is returned instead: asking
/// for an unsupported rate would make cpal reject it and fall back to an
/// uncapped default. The opened-rate UI then shows the rate that really ran.
pub fn choose_output_rate(
    native_hz: u32,
    max_hz: u32,
    supported: &[u32],
    device_default_hz: u32,
) -> u32 {
    let cap = clamp_max_rate(max_hz);
    let fallback = if device_default_hz == 0 {
        48_000
    } else {
        device_default_hz.min(cap)
    };
    let want = if native_hz == 0 {
        fallback
    } else {
        native_hz.min(cap)
    };
    if supported.is_empty() {
        return want.max(1);
    }
    let allowed: Vec<u32> = supported
        .iter()
        .copied()
        .filter(|r| *r > 0 && *r <= cap)
        .collect();
    if allowed.is_empty() {
        return supported
            .iter()
            .copied()
            .filter(|r| *r > 0)
            .min()
            .unwrap_or(want)
            .max(1);
    }
    if allowed.contains(&want) {
        return want;
    }
    // DSD (and PCM at the same DSD-converted 88.2 kHz rate) has no exact
    // match on many USB-C DACs. Falling back to 48 kHz throws away most of
    // that bandwidth; use the highest supported rate within the cap instead
    // (e.g. 176.4, 192 or 384 kHz depending on the device and cap).
    if native_hz == MAC_DSD_PCM_HZ {
        if let Some(rate) = allowed.iter().copied().max() {
            return rate;
        }
    }
    if let Some(rate) = allowed.iter().copied().filter(|r| *r <= want).max() {
        return rate;
    }
    allowed.iter().copied().min().unwrap_or(want)
}

/// True when the Mac path should close and reopen so the device can follow a
/// new source rate. `opened_request` and `want_request` are the rates asked of
/// the device, not the rate it accepted. A fallback open must not reopen every
/// later track that asks for the same rate. Windows exclusive reopens on its
/// own path.
pub fn mac_needs_rate_reopen(
    follow: bool,
    open: bool,
    opened_request: u32,
    want_request: u32,
) -> bool {
    follow && open && want_request > 0 && opened_request != want_request
}

/// Direct output is bit-perfect only when the exclusive stream is open at the
/// file's own rate. A cap or a device fallback resamples, so DSP stays on.
pub fn mac_direct_ok(exclusive: bool, is_dsd: bool, native_hz: u32, opened_hz: u32) -> bool {
    exclusive && !is_dsd && native_hz > 0 && opened_hz == native_hz
}

/// Whether PCM direct output may bypass DSP for the track now playing.
///
/// `requested` is the user's direct-out setting. A 1-bit session (`dsd_direct`)
/// is not this PCM path. `decoded_hz` is the rate the buffered samples were
/// decoded for; it must match the rate now open, or a failed redecode could
/// bypass DSP on audio meant for another rate. When `require_native_rate` is
/// true, the stream must also have opened at the file's own rate; a cap or a
/// device fallback resamples. Windows exclusive keeps the previous rule and
/// passes `require_native_rate` as false.
pub fn direct_output_applied(
    requested: bool,
    exclusive: bool,
    dsd_direct: bool,
    is_dsd: bool,
    native_hz: u32,
    opened_hz: u32,
    decoded_hz: u32,
    require_native_rate: bool,
) -> bool {
    if !requested || !exclusive || dsd_direct || is_dsd {
        return false;
    }
    if decoded_hz == 0 || opened_hz == 0 || decoded_hz != opened_hz {
        return false;
    }
    if require_native_rate {
        mac_direct_ok(exclusive, is_dsd, native_hz, opened_hz)
    } else {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAC: &[u32] = &[
        44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000,
    ];

    #[test]
    fn follows_file_rate_up_to_384k() {
        assert_eq!(choose_output_rate(44_100, 384_000, DAC, 48_000), 44_100);
        assert_eq!(choose_output_rate(96_000, 384_000, DAC, 48_000), 96_000);
        assert_eq!(choose_output_rate(192_000, 384_000, DAC, 48_000), 192_000);
        assert_eq!(choose_output_rate(352_800, 384_000, DAC, 48_000), 352_800);
        assert_eq!(choose_output_rate(384_000, 384_000, DAC, 48_000), 384_000);
    }

    #[test]
    fn caps_and_downsamples_above_384k() {
        assert_eq!(choose_output_rate(384_000, 192_000, DAC, 48_000), 192_000);
        assert_eq!(choose_output_rate(768_000, 384_000, DAC, 48_000), 384_000);
        assert_eq!(choose_output_rate(384_000, 96_000, DAC, 48_000), 96_000);
    }

    #[test]
    fn respects_a_lower_user_cap() {
        assert_eq!(choose_output_rate(192_000, 48_000, DAC, 48_000), 48_000);
        assert_eq!(choose_output_rate(96_000, 48_000, DAC, 44_100), 48_000);
    }

    #[test]
    fn cap_below_device_minimum_uses_the_listed_minimum_not_an_unlisted_rate() {
        // A 48 kHz-only device cannot honor a 44.1 kHz cap. Return 48 kHz,
        // which it can actually open, instead of inventing 44.1 kHz.
        assert_eq!(
            choose_output_rate(96_000, 44_100, &[48_000], 48_000),
            48_000
        );
        assert_eq!(
            choose_output_rate(192_000, 44_100, &[96_000], 96_000),
            96_000
        );
    }

    #[test]
    fn falls_back_to_the_highest_supported_rate_not_above_the_file() {
        let limited = [44_100, 48_000];
        assert_eq!(
            choose_output_rate(96_000, 192_000, &limited, 48_000),
            48_000
        );
        assert_eq!(
            choose_output_rate(44_100, 192_000, &limited, 48_000),
            44_100
        );
    }

    #[test]
    fn unknown_native_keeps_the_device_default_under_the_cap() {
        assert_eq!(choose_output_rate(0, 192_000, DAC, 48_000), 48_000);
        assert_eq!(choose_output_rate(0, 44_100, DAC, 48_000), 44_100);
    }

    #[test]
    fn dsd_pcm_rate_is_followed_when_the_dac_lists_it() {
        assert_eq!(
            choose_output_rate(MAC_DSD_PCM_HZ, 192_000, DAC, 48_000),
            88_200
        );
    }

    #[test]
    fn dsd_falls_back_to_the_highest_rate_within_the_cap() {
        // The CX31993-style dongle lists 44.1/48/96/192/384 kHz but no 88.2.
        let usb_dongle = [44_100, 48_000, 96_000, 192_000, 384_000];
        assert_eq!(
            choose_output_rate(MAC_DSD_PCM_HZ, 192_000, &usb_dongle, 48_000),
            192_000
        );
        assert_eq!(
            choose_output_rate(MAC_DSD_PCM_HZ, 384_000, &usb_dongle, 48_000),
            384_000
        );
        assert_eq!(
            choose_output_rate(MAC_DSD_PCM_HZ, 96_000, &usb_dongle, 48_000),
            96_000
        );
        assert_eq!(
            choose_output_rate(MAC_DSD_PCM_HZ, 192_000, &[44_100, 48_000], 48_000),
            48_000
        );
    }

    #[test]
    fn clamp_treats_zero_as_384k_and_never_exceeds_it() {
        assert_eq!(clamp_max_rate(0), 384_000);
        assert_eq!(clamp_max_rate(768_000), 384_000);
        assert_eq!(clamp_max_rate(384_000), 384_000);
        assert_eq!(clamp_max_rate(96_000), 96_000);
        assert_eq!(clamp_max_rate(8_000), 44_100);
    }

    #[test]
    fn expand_ranges_includes_common_dac_rates() {
        let rates = expand_rate_ranges(&[(44_100.0, 44_100.0), (48_000.0, 384_000.0)]);
        assert!(rates.contains(&44_100));
        assert!(rates.contains(&48_000));
        assert!(rates.contains(&96_000));
        assert!(rates.contains(&192_000));
        assert!(rates.contains(&352_800));
        assert!(rates.contains(&384_000));
    }

    #[test]
    fn reopen_only_when_following_and_the_request_changed() {
        assert!(mac_needs_rate_reopen(true, true, 48_000, 96_000));
        assert!(!mac_needs_rate_reopen(true, true, 96_000, 96_000));
        assert!(!mac_needs_rate_reopen(false, true, 48_000, 96_000));
        assert!(!mac_needs_rate_reopen(true, false, 48_000, 96_000));
        // The device fell back to 48 kHz, but the next track asks for the same
        // 96 kHz request, so the open stream stays.
        assert!(!mac_needs_rate_reopen(true, true, 96_000, 96_000));
    }

    #[test]
    fn direct_requires_exclusive_at_the_file_rate() {
        assert!(mac_direct_ok(true, false, 96_000, 96_000));
        assert!(!mac_direct_ok(true, false, 96_000, 48_000));
        assert!(!mac_direct_ok(true, false, 192_000, 96_000));
        assert!(!mac_direct_ok(true, true, 88_200, 88_200));
        assert!(!mac_direct_ok(false, false, 96_000, 96_000));
    }

    #[test]
    fn direct_follows_the_track_and_the_opened_rate() {
        // Exclusive PCM at the file rate may bypass DSP.
        assert!(direct_output_applied(
            true, true, false, false, 96_000, 96_000, 96_000, true
        ));
        // A retarget that caps or falls back leaves the file resampled.
        assert!(!direct_output_applied(
            true, true, false, false, 96_000, 48_000, 48_000, true
        ));
        assert!(!direct_output_applied(
            true, true, false, false, 192_000, 96_000, 96_000, true
        ));
        // Primed reuse of a same-request open must drop direct for DSD
        // converted to PCM, even when the previous track was bit-perfect.
        assert!(!direct_output_applied(
            true, true, false, true, 88_200, 88_200, 88_200, true
        ));
        assert!(!direct_output_applied(
            true, true, true, false, 96_000, 96_000, 96_000, true
        ));
        assert!(!direct_output_applied(
            false, true, false, false, 96_000, 96_000, 96_000, true
        ));
        assert!(!direct_output_applied(
            true, false, false, false, 96_000, 96_000, 96_000, true
        ));
        // A failed redecode leaves samples from the previous rate. Direct stays
        // off even when the newly opened rate matches the file.
        assert!(!direct_output_applied(
            true, true, false, false, 96_000, 96_000, 48_000, true
        ));
        assert!(!direct_output_applied(
            true, true, false, false, 96_000, 96_000, 0, true
        ));
        // A failed gapless redecode must clear the previous track rate. If that
        // stale rate still equals the open rate, a later refresh would treat
        // the leftover buffer as bit-perfect for the next file.
        assert!(direct_output_applied(
            true, true, false, false, 96_000, 96_000, 96_000, true
        ));
        assert!(!direct_output_applied(
            true, true, false, false, 96_000, 96_000, 0, true
        ));
        // Windows exclusive still applies without re-checking the file rate,
        // but the buffered samples must still match the open rate.
        assert!(direct_output_applied(
            true, true, false, false, 96_000, 48_000, 48_000, false
        ));
        assert!(!direct_output_applied(
            true, true, false, false, 96_000, 48_000, 96_000, false
        ));
        // Same gapless failure on Windows exclusive: the previous track rate
        // can equal the open rate even when the next file does not. Clearing
        // the decoded rate is what keeps a later refresh from turning direct on.
        assert!(direct_output_applied(
            true, true, false, false, 96_000, 48_000, 48_000, false
        ));
        assert!(!direct_output_applied(
            true, true, false, false, 96_000, 48_000, 0, false
        ));
        assert!(!direct_output_applied(
            true, true, false, true, 88_200, 88_200, 88_200, false
        ));
    }
}
