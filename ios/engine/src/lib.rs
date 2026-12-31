//! CHIFI iPhone player engine.

mod cue;
mod decode;
mod dsp;
mod ffi;
pub(crate) mod library;
pub mod lyrics;
mod output;
mod player;
mod rate;
mod smb;
mod source;
mod wavpack;

pub use player::{decode_local_preview, Player};
pub use rate::{needs_downsample, requested_rate, OutputRequest, RatePolicy, USB_MAX_RATE};

pub fn render_for_test(out: &mut [f32], shared: &player::Shared) {
    player::fill(out, shared);
}

/// Host-side probe helpers. The iPhone app talks to the C ABI instead.
pub mod smb_probe {
    pub use crate::smb::NasConfig;
}
