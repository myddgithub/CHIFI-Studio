//! Output sample-rate choice for the iPhone player.
//!
//! iOS shares one session rate with the system mixer. The app can ask for a
//! preferred rate, then has to play at whatever `AVAudioSession.sampleRate`
//! actually becomes. USB-C DAC / headphone-amp dongles are the only route
//! where asking for the file rate (up to 384 kHz) is useful. Speaker,
//! Bluetooth and the built-in jack stay on the session rate.

pub const USB_MAX_RATE: u32 = 384_000;
pub const MIN_RATE: u32 = 8_000;
pub const FALLBACK_RATE: u32 = 48_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RatePolicy {
    /// Ask for the file PCM rate, limited by `max_rate` and 384 kHz.
    FollowSource,
    /// Ask for `fixed_rate`, limited by `max_rate` and 384 kHz.
    Fixed,
}

#[derive(Clone, Copy, Debug)]
pub struct OutputRequest {
    pub usb_audio: bool,
    pub source_pcm_rate: u32,
    pub session_rate: u32,
    pub policy: RatePolicy,
    pub fixed_rate: u32,
    pub max_rate: u32,
}

pub fn clamp_cap(max_rate: u32) -> u32 {
    if max_rate == 0 {
        USB_MAX_RATE
    } else {
        max_rate.clamp(MIN_RATE, USB_MAX_RATE)
    }
}

pub fn clamp_fixed(rate: u32, max_rate: u32) -> u32 {
    let cap = clamp_cap(max_rate);
    let rate = if rate == 0 { FALLBACK_RATE } else { rate };
    rate.clamp(MIN_RATE, cap)
}

/// Rate the app should request from the iOS session.
///
/// The decoder later resamples to the rate the session actually opened, so a
/// 384 kHz file with a 192 kHz cap is downsampled even if the dongle could go
/// higher. Rates above 384 kHz are never requested.
pub fn requested_rate(req: OutputRequest) -> u32 {
    let session = if req.session_rate == 0 {
        FALLBACK_RATE
    } else {
        req.session_rate
    };
    if !req.usb_audio {
        return session;
    }
    let cap = clamp_cap(req.max_rate);
    match req.policy {
        RatePolicy::FollowSource => {
            if req.source_pcm_rate == 0 {
                session.min(cap).max(MIN_RATE)
            } else {
                req.source_pcm_rate.min(cap).min(USB_MAX_RATE).max(MIN_RATE)
            }
        }
        RatePolicy::Fixed => clamp_fixed(req.fixed_rate, cap),
    }
}

/// True when the decoder must resample because the opened output is below the
/// file PCM rate (or the DSD conversion rate).
pub fn needs_downsample(source_pcm_rate: u32, output_rate: u32) -> bool {
    source_pcm_rate > 0 && output_rate > 0 && source_pcm_rate > output_rate
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb_follow(source: u32, max_rate: u32) -> u32 {
        requested_rate(OutputRequest {
            usb_audio: true,
            source_pcm_rate: source,
            session_rate: 48_000,
            policy: RatePolicy::FollowSource,
            fixed_rate: 48_000,
            max_rate,
        })
    }

    #[test]
    fn speaker_and_bluetooth_keep_the_session_rate() {
        let rate = requested_rate(OutputRequest {
            usb_audio: false,
            source_pcm_rate: 192_000,
            session_rate: 48_000,
            policy: RatePolicy::FollowSource,
            fixed_rate: 96_000,
            max_rate: 192_000,
        });
        assert_eq!(rate, 48_000);
    }

    #[test]
    fn usb_follow_source_stops_at_384k() {
        assert_eq!(usb_follow(96_000, 384_000), 96_000);
        assert_eq!(usb_follow(192_000, 192_000), 192_000);
        assert_eq!(usb_follow(352_800, 384_000), 352_800);
        assert_eq!(usb_follow(384_000, 384_000), 384_000);
        assert_eq!(usb_follow(768_000, 384_000), 384_000);
        assert_eq!(usb_follow(176_400, 192_000), 176_400);
    }

    #[test]
    fn usb_cap_downsamples_above_the_limit() {
        assert_eq!(usb_follow(192_000, 96_000), 96_000);
        assert_eq!(usb_follow(88_200, 48_000), 48_000);
        assert!(needs_downsample(192_000, 96_000));
        assert!(!needs_downsample(96_000, 96_000));
    }

    #[test]
    fn usb_fixed_rate_respects_the_cap() {
        let rate = requested_rate(OutputRequest {
            usb_audio: true,
            source_pcm_rate: 44_100,
            session_rate: 48_000,
            policy: RatePolicy::Fixed,
            fixed_rate: 192_000,
            max_rate: 96_000,
        });
        assert_eq!(rate, 96_000);
    }

    #[test]
    fn cap_never_exceeds_384k() {
        assert_eq!(clamp_cap(768_000), 384_000);
        assert_eq!(clamp_cap(0), 384_000);
        assert_eq!(clamp_fixed(384_000, 192_000), 192_000);
    }

    #[test]
    fn follow_without_a_track_keeps_the_capped_session_rate() {
        assert_eq!(usb_follow(0, 192_000), 48_000);
        assert_eq!(usb_follow(0, 44_100), 44_100);
    }

    #[test]
    fn dsd_follow_uses_converted_pcm_rate() {
        // DSD64 is converted to 88.2 kHz PCM before playback.
        assert_eq!(usb_follow(88_200, 192_000), 88_200);
    }
}
