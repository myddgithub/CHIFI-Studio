use anyhow::Result;
use crossbeam_channel::{unbounded, Receiver, Sender};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::decoder;
use super::dsd_out::{self, DopShared, DsdOutputMode};
use super::dsp::DspSettings;
use super::output::SharedBuffer;
use super::output_worker::{OpenedInfo, OutputWorker};
use super::pitch::{self, PitchContour, PitchParams};
use super::spectrogram::{self, SpecGram};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlaybackMode {
    #[default]
    Sequential,
    Shuffle,
    RepeatAll,
    RepeatOne,
}

#[derive(Clone, Debug)]
pub enum EngineCommand {
    LoadAndPlay(PathBuf),
    PrimeNext(PathBuf),
    /// Forget a primed gapless buffer without stopping the current track.
    DropPrime,
    /// Render-endpoint name. `None` or empty follows the OS default.
    SetOutputDevice(Option<String>),
    /// Endpoint list or OS default changed. `baseline` only publishes the list.
    OutputEndpoints {
        names: Vec<String>,
        default_name: Option<String>,
        baseline: bool,
    },
    Pause,
    Resume,
    Stop,
    Seek(f64),
    /// Tape-style playback speed (0.25..=3.0). Affects PCM shared path.
    SetRate(f32),
    /// Transpose by semitones without changing tempo. Clamped to -12..=12.
    SetPitchShift(i32),
    SetDsp(DspSettings),
    /// Pitch-extraction settings (window, voicing threshold, search range).
    SetPitch(PitchParams),
    /// Seconds shown in the live waveform / spectrogram / pitch / staff page.
    SetViewSecs(f64),
    /// Visible time window. `start` is `None` while the window follows the playhead page.
    SetView {
        start: Option<f64>,
        secs: f64,
    },
    SetMode(PlaybackMode),
    SetDsdMode(DsdOutputMode),
    /// PCM prefers WASAPI exclusive on the selected device. Ignored while DoP / ASIO is playing.
    SetPreferExclusive(bool),
    /// Bit-perfect direct output: exclusive at the file rate and no DSP.
    SetDirect(bool),
    /// macOS: follow the file sample rate, capped by `SetMaxOutputRate`.
    SetFollowSourceRate(bool),
    /// macOS: highest output rate. Values above 384 kHz are stored as 384 kHz.
    SetMaxOutputRate(u32),
    /// `None` plays on this PC. A target is used on the next `LoadAndPlay`.
    SetCast(Option<crate::cast::CastTarget>),
    Shutdown,
}

/// One column of a stereo waveform overview: L/R min/max of a time bucket, in [-1, 1].
#[derive(Clone, Copy, Debug, Default)]
pub struct WaveBin {
    pub l_min: f32,
    pub l_max: f32,
    pub r_min: f32,
    pub r_max: f32,
}

fn wave_bins_from_points(pts: &[super::asio_dsd::WavePoint]) -> Vec<WaveBin> {
    pts.iter()
        .map(|p| WaveBin {
            l_min: -p.l,
            l_max: p.l,
            r_min: -p.r,
            r_max: p.r,
        })
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct PlayerSnapshot {
    pub playing: bool,
    pub path: Option<PathBuf>,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub sample_rate: u32,
    pub device_name: String,
    /// Last open used the OS default because the saved name was missing.
    pub output_fell_back: bool,
    /// Bumps when the render-endpoint list is refreshed. UI copies `endpoint_names`.
    pub endpoint_gen: u64,
    pub endpoint_names: Vec<String>,
    /// A newly appeared Bluetooth speaker. UI remembers the name; the engine already switched.
    pub adopt_gen: u64,
    pub adopt_name: String,
    pub exclusive: bool,
    /// True while playing DoP / DSD bit-perfect path (DSP bypassed).
    pub dsd_direct: bool,
    pub finished: bool,
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
    /// Current tape-style playback rate (1.0 = normal).
    pub playback_rate: f32,
    /// Current transpose in semitones. 0 = original pitch.
    pub pitch_semitones: i32,
    pub mode: PlaybackMode,
    pub status: String,
    pub error: Option<String>,
    /// Full-track stereo waveform overview for the UI (not a live meter).
    pub waveform: Vec<WaveBin>,
    /// Full-track spectrogram overview (time × frequency).
    pub spectrogram: SpecGram,
    /// Full-track melody / vocal-ish F0 contour (Hz).
    pub pitch: PitchContour,
    /// Live multi-second stereo envelope around the playhead (L/R min/max bins).
    pub live_wave: Vec<WaveBin>,
    /// Live-window spectrogram (same time span as `live_wave`).
    pub live_spectrogram: SpecGram,
    /// Live-window pitch contour (same time span as `live_wave`).
    pub live_pitch: PitchContour,
    /// Live 2D spectrum analyzer bars (log-frequency magnitudes, ~playhead).
    pub live_spectrum: Vec<f32>,
    /// Start of the live window in seconds (for seek mapping).
    pub live_window_start: f64,
    /// Length of the live window in seconds.
    pub live_window_secs: f64,
    /// True when a gapless next track is already decoded and ready to swap in.
    pub gapless_armed: bool,
    /// Monotonic engine-loop counter — UI can detect a dead/stuck engine.
    pub engine_tick: u64,
    /// Last command the engine actually began handling.
    pub last_cmd: String,
}

pub struct PlaybackEngine {
    cmd_tx: Sender<EngineCommand>,
    snap: Arc<Mutex<PlayerSnapshot>>,
}

impl PlaybackEngine {
    pub fn start() -> Result<Self> {
        let (cmd_tx, cmd_rx) = unbounded();
        let snap = Arc::new(Mutex::new(PlayerSnapshot {
            status: "starting…".into(),
            playback_rate: 1.0,
            ..Default::default()
        }));
        let watch_tx = cmd_tx.clone();
        let _ = thread::Builder::new()
            .name("hifi-hotplug".into())
            .spawn(move || watch_output_endpoints(watch_tx));
        let snap_t = snap.clone();
        thread::Builder::new()
            .name("hifi-engine".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    engine_loop(cmd_rx, snap_t.clone())
                }));
                if let Err(payload) = result {
                    let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                        (*s).to_string()
                    } else if let Some(s) = payload.downcast_ref::<String>() {
                        s.clone()
                    } else {
                        "unknown panic".into()
                    };
                    elog(&format!("engine panic: {msg}"));
                    let mut s = snap_t.lock();
                    s.error = Some(format!("引擎线程崩溃: {msg}"));
                    s.status = "engine crashed".into();
                }
            })?;
        Ok(Self { cmd_tx, snap })
    }

    pub fn send(&self, cmd: EngineCommand) {
        // Surface queueing immediately so the UI cannot stay on idle "engine ready"
        // while the engine is dead or stuck.
        if let EngineCommand::LoadAndPlay(ref path) = cmd {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let mut s = self.snap.lock();
            s.error = None;
            s.finished = false;
            s.status = format!("queued play: {name}");
            s.last_cmd = format!("queue LoadAndPlay {name}");
        }
        if let Err(e) = self.cmd_tx.send(cmd) {
            let mut s = self.snap.lock();
            s.error = Some(format!("引擎已停止，无法发送命令: {e}"));
            s.status = "engine dead".into();
        }
    }

    pub fn snapshot(&self) -> PlayerSnapshot {
        self.snap.lock().clone()
    }
}

fn elog(msg: &str) {
    crate::engine::log_line(msg);
}

fn publish_open(
    info: &OpenedInfo,
    buffer: &Arc<Mutex<SharedBuffer>>,
    snap: &Arc<Mutex<PlayerSnapshot>>,
    pcm_sr: &mut u32,
    output_open: &mut bool,
    preferred: Option<&str>,
) {
    *pcm_sr = info.sample_rate;
    *output_open = true;
    buffer.lock().stream_ok.store(true, Ordering::SeqCst);
    let mut s = snap.lock();
    s.sample_rate = info.sample_rate;
    s.device_name = info.device_name.clone();
    s.output_fell_back = info.fell_back;
    s.exclusive = info.exclusive;
    s.error = None;
    if info.fell_back {
        let wanted = preferred.unwrap_or("").trim();
        s.status = format!(
            "未找到「{wanted}」，改用 {} · {} Hz · {}",
            info.device_name, info.sample_rate, info.backend
        );
    } else {
        s.status = format!(
            "{} · {} Hz · {}",
            info.device_name, info.sample_rate, info.backend
        );
    }
    elog(&format!(
        "output open ok sr={} dev={} {}{}",
        info.sample_rate,
        info.device_name,
        info.backend,
        if info.fell_back { " fallback" } else { "" }
    ));
}

fn mac_native_rate(path: Option<&std::path::Path>, is_dsd: bool) -> u32 {
    if is_dsd {
        super::mac_rate::MAC_DSD_PCM_HZ
    } else {
        path.map(file_pcm_rate).unwrap_or(0)
    }
}

fn mac_requested_rate(follow: bool, max_hz: u32, native: u32) -> u32 {
    if !follow {
        return 0;
    }
    if native == 0 {
        return 0;
    }
    native.min(super::mac_rate::clamp_max_rate(max_hz))
}

fn direct_decision(
    path: Option<&std::path::Path>,
    direct_out: bool,
    exclusive: bool,
    dsd_direct: bool,
    decoded_sr: u32,
    opened_sr: u32,
) -> bool {
    let Some(path) = path else {
        return false;
    };
    let is_dsd = super::dsd::is_dsd_file(path) || super::dsd::parse_sacd_path(path).is_some();
    let native = if cfg!(target_os = "macos") {
        mac_native_rate(Some(path), is_dsd)
    } else if is_dsd {
        0
    } else {
        file_pcm_rate(path)
    };
    super::mac_rate::direct_output_applied(
        direct_out,
        exclusive,
        dsd_direct,
        is_dsd,
        native,
        opened_sr,
        decoded_sr,
        cfg!(target_os = "macos"),
    )
}

fn store_direct(
    buffer: &Arc<Mutex<SharedBuffer>>,
    path: Option<&std::path::Path>,
    direct_out: bool,
    exclusive: bool,
    dsd_direct: bool,
    decoded_sr: u32,
    opened_sr: u32,
) {
    buffer.lock().direct = direct_decision(
        path, direct_out, exclusive, dsd_direct, decoded_sr, opened_sr,
    );
}

fn reopen_shared(
    worker: &OutputWorker,
    buffer: &Arc<Mutex<SharedBuffer>>,
    snap: &Arc<Mutex<PlayerSnapshot>>,
    pcm_sr: &mut u32,
    output_open: &mut bool,
    preferred: Option<&str>,
    requested_rate: u32,
    hog: bool,
) -> bool {
    *output_open = false;
    buffer.lock().stream_ok.store(false, Ordering::SeqCst);
    snap.lock().status = "正在打开音频设备…".into();
    let opened = if requested_rate == 0 && !hog {
        worker.open_timeout(
            buffer.clone(),
            preferred.map(str::to_string),
            Duration::from_secs(8),
        )
    } else {
        worker.open_timeout_ex(
            buffer.clone(),
            preferred.map(str::to_string),
            requested_rate,
            hog,
            Duration::from_secs(8),
        )
    };
    match opened {
        Ok(info) => {
            publish_open(&info, buffer, snap, pcm_sr, output_open, preferred);
            // Shared output is never bit-perfect. Hog mode on Mac can be.
            if !info.exclusive {
                buffer.lock().direct = false;
            }
            true
        }
        Err(e) => {
            buffer.lock().stream_ok.store(false, Ordering::SeqCst);
            let mut s = snap.lock();
            s.error = Some(format!("音频设备打开失败: {e}"));
            s.status = "output error".into();
            s.device_name = "—".into();
            s.output_fell_back = false;
            s.sample_rate = 0;
            false
        }
    }
}

fn file_pcm_rate(path: &std::path::Path) -> u32 {
    decoder::probe_info(path)
        .map(|info| info.sample_rate)
        .filter(|sr| super::exclusive_plan::plausible_pcm_rate(*sr))
        .unwrap_or(0)
}

fn one_line(err: &str) -> String {
    let flat = err.replace('\n', " ");
    flat.chars().take(160).collect()
}

/// `Ok(None)` opened exclusive or plain shared.
/// `Ok(Some(reason))` exclusive was declined and shared is open.
/// `Err(())` nothing is open.
fn open_for_pcm(
    worker: &OutputWorker,
    buffer: &Arc<Mutex<SharedBuffer>>,
    snap: &Arc<Mutex<PlayerSnapshot>>,
    pcm_sr: &mut u32,
    output_open: &mut bool,
    pcm_exclusive: &mut bool,
    preferred: Option<&str>,
    prefer_exclusive: bool,
    native_rate: u32,
    follow_source_rate: bool,
    max_output_rate: u32,
    mac_open_request: &mut u32,
) -> Result<Option<String>, ()> {
    *pcm_exclusive = false;
    #[cfg(windows)]
    let bluetooth = super::wasapi::render_target_is_bluetooth(preferred);
    #[cfg(not(windows))]
    let bluetooth = false;
    if prefer_exclusive && bluetooth {
        elog("bluetooth shared, skip exclusive");
    }
    #[cfg(windows)]
    if prefer_exclusive && !bluetooth {
        snap.lock().status = "正在尝试 WASAPI 独占…".into();
        match worker.open_exclusive_timeout(
            buffer.clone(),
            preferred.map(str::to_string),
            native_rate,
            Duration::from_secs(8),
        ) {
            Ok(info) => {
                publish_open(&info, buffer, snap, pcm_sr, output_open, preferred);
                *pcm_exclusive = true;
                *mac_open_request = 0;
                return Ok(None);
            }
            Err(e) => {
                let reason = one_line(&e);
                elog(&format!("exclusive pcm declined: {reason}"));
                if !reopen_shared(
                    worker,
                    buffer,
                    snap,
                    pcm_sr,
                    output_open,
                    preferred,
                    0,
                    false,
                ) {
                    return Err(());
                }
                *pcm_exclusive = false;
                *mac_open_request = 0;
                if reason.contains("蓝牙音箱保持共享模式") {
                    return Ok(None);
                }
                let mut s = snap.lock();
                s.exclusive = false;
                s.status = format!("独占未打开（{reason}），改用共享 · {}", s.status);
                return Ok(Some(reason));
            }
        }
    }
    let requested = if cfg!(target_os = "macos") {
        let requested = mac_requested_rate(follow_source_rate, max_output_rate, native_rate);
        if requested > 0 {
            requested
        } else {
            // Follow off, or the source rate is unknown: keep the device's
            // current nominal rate, but never bypass the user/product cap.
            let cap = super::mac_rate::clamp_max_rate(max_output_rate);
            let current = super::output::current_mac_rate(preferred);
            (if current > 0 { current } else { 48_000 }).min(cap)
        }
    } else {
        0
    };
    let effective_request = if cfg!(target_os = "macos") && requested > 0 {
        super::output::effective_mac_rate(preferred, requested, max_output_rate)
    } else {
        requested
    };
    let hog = cfg!(target_os = "macos") && prefer_exclusive && !bluetooth;
    if hog {
        snap.lock().status = "正在尝试 Core Audio 独占…".into();
    }
    if reopen_shared(
        worker,
        buffer,
        snap,
        pcm_sr,
        output_open,
        preferred,
        effective_request,
        hog,
    ) {
        *pcm_exclusive = snap.lock().exclusive;
        *mac_open_request = effective_request;
        if hog && !*pcm_exclusive {
            let mut s = snap.lock();
            s.status = format!("独占未打开，改用共享 · {}", s.status);
            return Ok(Some("hog declined".into()));
        }
        Ok(None)
    } else {
        Err(())
    }
}

fn pcm_play_status(
    pcm_exclusive: bool,
    prefer_exclusive: bool,
    sr: u32,
    fallback: Option<&str>,
) -> String {
    if pcm_exclusive {
        if cfg!(target_os = "macos") {
            format!("播放中 · CoreAudio Exclusive · {sr} Hz")
        } else {
            format!("播放中 · WASAPI Exclusive · {sr} Hz")
        }
    } else if let Some(reason) = fallback {
        format!("播放中 · 独占未打开（{reason}），改用共享 · {sr} Hz")
    } else if prefer_exclusive {
        format!("播放中 · 共享模式 · {sr} Hz")
    } else if cfg!(target_os = "macos") {
        format!("playing · {sr} Hz")
    } else {
        "playing".into()
    }
}

fn name_eq(a: Option<&str>, b: Option<&str>) -> bool {
    match (
        a.map(str::trim).filter(|s| !s.is_empty()),
        b.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        (None, None) => true,
        _ => false,
    }
}

fn watch_output_endpoints(tx: Sender<EngineCommand>) {
    let mut prev_names: Vec<String> = Vec::new();
    let mut prev_default: Option<String> = None;
    let mut primed = false;
    loop {
        thread::sleep(Duration::from_secs(1));
        let names = super::output::list_output_devices();
        if names.is_empty() {
            continue;
        }
        let default_name = super::output::default_output_name();
        if primed
            && prev_names == names
            && name_eq(prev_default.as_deref(), default_name.as_deref())
        {
            continue;
        }
        let baseline = !primed;
        primed = true;
        prev_names = names.clone();
        prev_default = default_name.clone();
        if tx
            .send(EngineCommand::OutputEndpoints {
                names,
                default_name,
                baseline,
            })
            .is_err()
        {
            break;
        }
    }
}

/// A track whose first samples are already decoded. `stream` continues after that head.
struct ReadyTrack {
    path: PathBuf,
    samples: Vec<f32>,
    sample_rate: u32,
    duration_secs: f64,
    stream: Option<decoder::PcmStream>,
}

type PrimeWait = Option<(PathBuf, Receiver<Result<ReadyTrack, String>>)>;

const PCM_HEAD_SECS: f64 = 1.5;
const PCM_AHEAD_SECS: f64 = 8.0;
const PAGE_SECS: f64 = 4.0;
const VIEW_SECS_MIN: f64 = 0.5;
const VIEW_SECS_MAX: f64 = 3600.0;

/// Reopen the shared stream on `preferred` and keep the current PCM position.
/// Volume and EQ stay on the buffer. A sample-rate change redecodes that position.
fn retarget_output(
    worker: &OutputWorker,
    buffer: &Arc<Mutex<SharedBuffer>>,
    snap: &Arc<Mutex<PlayerSnapshot>>,
    pcm_sr: &mut u32,
    target_sr: &mut u32,
    output_open: &mut bool,
    shared_needs_reopen: &mut bool,
    preferred: Option<&str>,
    current_path: &Option<PathBuf>,
    duration: &mut f64,
    primed_next: &mut Option<ReadyTrack>,
    prime_rx: &mut PrimeWait,
    current_decode: &mut Option<decoder::PcmStream>,
    stall_ticks: &mut u32,
    stall_cursor: &mut usize,
    force_playing: bool,
    prefer_exclusive: bool,
    pcm_exclusive: &mut bool,
    follow_source_rate: bool,
    max_output_rate: u32,
    mac_open_request: &mut u32,
    direct_out: bool,
    dsd_direct: bool,
    decoded_sr: &mut u32,
) {
    // The buffer may have been decoded for a rate that differs from the
    // stream's nominal rate after a failed/repeated retarget. Use the actual
    // decoded rate for both the position and the redecode decision.
    let old_sr = if *decoded_sr > 0 {
        *decoded_sr
    } else {
        *pcm_sr
    };
    let (pos, was_playing) = {
        let b = buffer.lock();
        let pos = if old_sr == 0 {
            0.0
        } else {
            ((b.base_frames + b.cursor / 2) as f64) / old_sr as f64
        };
        (pos, (b.playing && !b.finished) || force_playing)
    };
    let old_device = snap.lock().device_name.clone();
    buffer.lock().playing = false;
    // Let the still-running old stream feed silence for a few device periods
    // before the hardware nominal rate changes. Without this, samples already
    // queued in the DAC/CoreAudio pipeline can be rendered at the new rate and
    // produce a short pitch-shifted burst.
    thread::sleep(Duration::from_millis(150));
    let native = current_path
        .as_ref()
        .map(|p| {
            let dsd = super::dsd::is_dsd_file(p) || super::dsd::parse_sacd_path(p).is_some();
            if cfg!(target_os = "macos") {
                mac_native_rate(Some(p), dsd)
            } else {
                file_pcm_rate(p)
            }
        })
        .unwrap_or(0);
    let fallback = match open_for_pcm(
        worker,
        buffer,
        snap,
        pcm_sr,
        output_open,
        pcm_exclusive,
        preferred,
        prefer_exclusive,
        native,
        follow_source_rate,
        max_output_rate,
        mac_open_request,
    ) {
        Ok(reason) => reason,
        Err(()) => {
            *shared_needs_reopen = true;
            buffer.lock().direct = false;
            return;
        }
    };
    *shared_needs_reopen = false;
    *stall_ticks = 0;
    *stall_cursor = usize::MAX;
    let new_device = snap.lock().device_name.clone();
    let device_changed = !old_device.eq_ignore_ascii_case(&new_device);
    let paused_for_output_change =
        cfg!(target_os = "macos") && was_playing && (*pcm_sr != old_sr || device_changed);
    if *pcm_sr != old_sr {
        *primed_next = None;
        *prime_rx = None;
        *current_decode = None;
        if let Some(path) = current_path.clone() {
            snap.lock().status = "正在按新设备采样率重解码…".into();
            match decoder::decode_file(&path, *pcm_sr) {
                Ok(decoded) => {
                    elog(&format!(
                        "retarget redecoded sr={} frames={} pos={:.2}",
                        *pcm_sr,
                        decoded.samples.len() / 2,
                        pos
                    ));
                    *duration = decoded.duration_secs;
                    *decoded_sr = *pcm_sr;
                    store_direct(
                        buffer,
                        Some(path.as_path()),
                        direct_out,
                        *pcm_exclusive,
                        dsd_direct,
                        *decoded_sr,
                        *pcm_sr,
                    );
                    let frame = (pos.max(0.0) * *pcm_sr as f64) as usize;
                    let dev = snap.lock().device_name.clone();
                    let resume_playing = was_playing && !paused_for_output_change;
                    {
                        let mut b = buffer.lock();
                        b.samples = decoded.samples;
                        b.base_frames = 0;
                        b.input_done = true;
                        let max_c = b.samples.len().saturating_sub(2);
                        b.cursor = (frame * 2).min(max_c);
                        b.finished = false;
                        b.playing = resume_playing;
                        b.rate_frac = 0.0;
                        b.reset_fx();
                    }
                    let mut s = snap.lock();
                    s.duration_secs = *duration;
                    s.sample_rate = *pcm_sr;
                    s.playing = resume_playing;
                    s.finished = false;
                    s.position_secs = pos;
                    let dev_now = dev;
                    let base = match preferred.map(str::trim).filter(|w| !w.is_empty()) {
                        Some(w) if !dev_now.eq_ignore_ascii_case(w) => {
                            format!("未找到「{w}」，改用 {dev_now} · {} Hz", *pcm_sr)
                        }
                        _ => format!("{dev_now} · {} Hz", *pcm_sr),
                    };
                    let mut status = if *pcm_exclusive {
                        if cfg!(target_os = "macos") {
                            format!("{base} · CoreAudio Exclusive")
                        } else {
                            format!("{base} · WASAPI Exclusive")
                        }
                    } else if let Some(reason) = fallback.as_deref() {
                        format!("独占未打开（{reason}），改用共享 · {base}")
                    } else {
                        base
                    };
                    if paused_for_output_change {
                        status.push_str(if *pcm_sr != old_sr {
                            " · 采样率已切换，点播放继续"
                        } else {
                            " · 输出设备已切换，点播放继续"
                        });
                    }
                    s.status = status;
                }
                Err(e) => {
                    elog(&format!("redecode after device switch: {e:#}"));
                    // Old samples stay in the buffer. They were not decoded
                    // for the rate now open, so direct must stay off.
                    buffer.lock().direct = false;
                    let mut s = snap.lock();
                    s.error = Some(format!("{e:#}"));
                    s.playing = false;
                    s.status = "decode error".into();
                }
            }
        } else {
            buffer.lock().direct = false;
        }
    } else {
        store_direct(
            buffer,
            current_path.as_deref(),
            direct_out,
            *pcm_exclusive,
            dsd_direct,
            *decoded_sr,
            *pcm_sr,
        );
        if paused_for_output_change {
            let mut s = snap.lock();
            s.playing = false;
            s.status = format!("{new_device} · {} Hz · 输出设备已切换，点播放继续", *pcm_sr);
        } else if was_playing {
            buffer.lock().playing = true;
        }
    }
    *target_sr = *pcm_sr;
}

/// DoP stays exclusive until `pump_dop` sees the flag and calls `IAudioClient::Stop`.
/// Clearing the flag alone leaves Sony ASIOInit blocked on the next play.
/// Wait for the thread, but not forever: a Stop() wedged in WASAPI must not
/// freeze the engine command loop.
fn stop_dop_thread(running: &AtomicBool, join: &mut Option<thread::JoinHandle<()>>) {
    running.store(false, Ordering::SeqCst);
    let Some(handle) = join.take() else {
        return;
    };
    // Two seconds, not 500 ms: if this detaches while the IAudioClient is still
    // exclusive, the next ASIOInit fails because the Sony driver cannot open a
    // device that WASAPI still holds. Waiting a bit longer is far cheaper than a
    // failed ASIO start (which drops the track to DoP).
    let deadline = Instant::now() + Duration::from_millis(2000);
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            elog("dop thread join timeout (detached)");
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let _ = handle.join();
}

struct EngineLoop {
    snap: Arc<Mutex<PlayerSnapshot>>,
    buffer: Arc<Mutex<SharedBuffer>>,
    output_worker: OutputWorker,
    output_open: bool,
    pcm_sr: u32,
    preferred_output: Option<String>,
    prefer_exclusive: bool,
    follow_source_rate: bool,
    max_output_rate: u32,
    /// Rate last asked of the Mac device. Compared with the next request so a
    /// fallback open is reused instead of reopened for every track.
    mac_open_request: u32,
    /// Rate the samples now in the buffer were decoded for. Direct stays off
    /// when this does not match the rate the stream actually opened.
    decoded_sr: u32,
    direct_out: bool,
    pcm_exclusive: bool,
    last_default_name: Option<String>,
    seen_endpoints: Vec<String>,
    lost_while_playing: bool,
    target_sr: u32,
    shared_needs_reopen: bool,
    stall_cursor: usize,
    stall_ticks: u32,
    mode: PlaybackMode,
    dsd_mode: DsdOutputMode,
    current_path: Option<PathBuf>,
    pitch_params: PitchParams,
    view_secs: f64,
    view_start: Option<f64>,
    duration: f64,
    dsd_direct: bool,
    dop_fault_logged: bool,
    primed_next: Option<ReadyTrack>,
    dop_buf: Arc<Mutex<DopShared>>,
    dop_running: Arc<AtomicBool>,
    dop_join: Option<thread::JoinHandle<()>>,
    native_dsd: Option<super::asio_dsd::NativeDsdSession>,
    asio_closed_logged: bool,
    wave_path: Option<PathBuf>,
    wave_stop: Arc<AtomicBool>,
    wave_saved: bool,
    cast_target: Option<crate::cast::CastTarget>,
    casting: Option<crate::cast::CastSession>,
    asio_driver_cache: Option<Vec<dsd_out::AsioDriverInfo>>,
    current_decode: Option<decoder::PcmStream>,
    prime_wait: Option<PathBuf>,
    seek_need: Option<usize>,
    auto_start: bool,
    page_shown: Option<(u64, usize)>,
    page_complete: bool,
    live_spectrum_cache: Vec<f32>,
    live_spec_tick: u32,
    tick: u64,
    prime_rx: PrimeWait,
}

impl EngineLoop {
    /// Recompute `direct` from the track and the rate the stream actually opened.
    /// Call after every open, retarget, primed reuse, and gapless swap.
    fn refresh_direct(&self) {
        self.refresh_direct_for(self.current_path.as_deref());
    }

    fn refresh_direct_for(&self, path: Option<&std::path::Path>) {
        store_direct(
            &self.buffer,
            path,
            self.direct_out,
            self.pcm_exclusive,
            self.dsd_direct,
            self.decoded_sr,
            self.pcm_sr,
        );
    }

    fn new(snap: Arc<Mutex<PlayerSnapshot>>) -> Self {
        elog("engine_loop enter");
        let buffer = Arc::new(Mutex::new(SharedBuffer::new(48000.0)));
        let output_worker = OutputWorker::start();
        // Do NOT open WASAPI/cpal on this thread — sticky DAC/ASIO open can block forever.
        // A dedicated output thread owns the stream; this loop stays responsive.
        {
            let mut s = snap.lock();
            s.status = "engine ready · click a track to open audio".into();
            s.device_name = "(not open)".into();
            s.last_cmd = "ready".into();
        }
        elog("engine ready");

        let output_open = false;
        let pcm_sr: u32 = 48000;
        // Saved render-endpoint name. `None` follows the OS default on each open.
        let preferred_output: Option<String> = None;
        let prefer_exclusive = false;
        let follow_source_rate = true;
        let max_output_rate = super::mac_rate::MAC_DAC_MAX_HZ;
        let mac_open_request = 0;
        let decoded_sr = 0;
        let direct_out = false;
        let pcm_exclusive = false;
        let last_default_name: Option<String> = None;
        let seen_endpoints: Vec<String> = Vec::new();
        // Stream died while audible. Hotplug may resume onto another endpoint.
        let lost_while_playing = false;
        let target_sr = pcm_sr;
        let shared_needs_reopen = false;
        // Detect silent "playing" when HDMI/DP dies without a cpal error callback.
        let stall_cursor: usize = usize::MAX;
        let stall_ticks: u32 = 0;
        let mode = PlaybackMode::Sequential;
        let dsd_mode = DsdOutputMode::Pcm;
        let current_path: Option<PathBuf> = None;
        let pitch_params = PitchParams::default();
        let view_secs = PAGE_SECS;
        let view_start: Option<f64> = None;
        let duration = 0.0f64;
        let dsd_direct = false;
        let dop_fault_logged = false;
        let primed_next: Option<ReadyTrack> = None;
        let dop_buf = Arc::new(Mutex::new(DopShared::default()));
        let dop_running = Arc::new(AtomicBool::new(false));
        let dop_join: Option<thread::JoinHandle<()>> = None;
        let native_dsd: Option<super::asio_dsd::NativeDsdSession> = None;
        let asio_closed_logged = false;
        // Last track whose DSD waveform was requested, so it is built once.
        let wave_path: Option<PathBuf> = None;
        let wave_stop = Arc::new(AtomicBool::new(false));
        let wave_saved = false;
        let cast_target: Option<crate::cast::CastTarget> = None;
        let casting: Option<crate::cast::CastSession> = None;
        let asio_driver_cache: Option<Vec<dsd_out::AsioDriverInfo>> = None;
        let current_decode: Option<decoder::PcmStream> = None;
        let prime_wait: Option<PathBuf> = None;
        let seek_need: Option<usize> = None;
        let auto_start = false;
        let page_shown: Option<(u64, usize)> = None;
        let page_complete = false;
        let live_spectrum_cache: Vec<f32> = Vec::new();
        let live_spec_tick: u32 = 0;
        let tick: u64 = 0;
        // Background DSD/PCM prime — keeps the engine loop free for meters while next track converts.
        let prime_rx: PrimeWait = None;

        Self {
            snap,
            buffer,
            output_worker,
            output_open,
            pcm_sr,
            preferred_output,
            prefer_exclusive,
            follow_source_rate,
            max_output_rate,
            mac_open_request,
            decoded_sr,
            direct_out,
            pcm_exclusive,
            last_default_name,
            seen_endpoints,
            lost_while_playing,
            target_sr,
            shared_needs_reopen,
            stall_cursor,
            stall_ticks,
            mode,
            dsd_mode,
            current_path,
            pitch_params,
            view_secs,
            view_start,
            duration,
            dsd_direct,
            dop_fault_logged,
            primed_next,
            dop_buf,
            dop_running,
            dop_join,
            native_dsd,
            asio_closed_logged,
            wave_path,
            wave_stop,
            wave_saved,
            cast_target,
            casting,
            asio_driver_cache,
            current_decode,
            prime_wait,
            seek_need,
            auto_start,
            page_shown,
            page_complete,
            live_spectrum_cache,
            live_spec_tick,
            tick,
            prime_rx,
        }
    }

    fn run(mut self, rx: Receiver<EngineCommand>) {
        loop {
            let Some(cmds) = self.recv_cmds(&rx) else {
                return;
            };
            self.refresh_waveform();
            if !self.handle_cmds(cmds) {
                return;
            }
            self.tick();
        }
    }

    fn recv_cmds(&mut self, rx: &Receiver<EngineCommand>) -> Option<Vec<EngineCommand>> {
        // Block briefly so we are not a pure spin loop, but wake as soon as a cmd arrives.
        let mut cmds: Vec<EngineCommand> = Vec::new();
        match rx.recv_timeout(Duration::from_millis(16)) {
            Ok(cmd) => cmds.push(cmd),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                elog("cmd channel disconnected");
                stop_dop_thread(&self.dop_running, &mut self.dop_join);
                self.output_worker.shutdown();
                return None;
            }
        }
        while let Ok(cmd) = rx.try_recv() {
            cmds.push(cmd);
        }

        Some(cmds)
    }

    fn refresh_waveform(&mut self) {
        // DSD waveform for whatever is loaded now. Doing it here (rather than
        // inside LoadAndPlay) also covers gapless / primed swaps, which change
        // `current_path` without another LoadAndPlay.
        if let Some(p) = self.current_path.clone() {
            let dsd = super::dsd::is_dsd_file(&p) || super::dsd::parse_sacd_path(&p).is_some();
            if dsd && self.wave_path.as_ref() != Some(&p) {
                self.wave_stop.store(true, Ordering::SeqCst);
                self.wave_stop = Arc::new(AtomicBool::new(false));
                self.wave_path = Some(p.clone());
                self.wave_saved = false;
                self.snap.lock().waveform.clear();
                if let Some(pts) = super::asio_dsd::load_wave_cache(&p, 512) {
                    self.snap.lock().waveform = wave_bins_from_points(&pts);
                    self.wave_saved = true;
                    elog("waveform cache hit");
                } else if self.native_dsd.as_ref().is_some_and(|s| s.alive()) {
                    // ASIO already has the only reader. The waveform is copied
                    // from those decoded frames on each tick.
                    elog("waveform from ASIO playback frames");
                } else {
                    let wave_file = p;
                    let wave_snap = self.snap.clone();
                    let stop = self.wave_stop.clone();
                    std::thread::spawn(move || {
                        let started = Instant::now();
                        super::asio_dsd::waveform_progressive(
                            &wave_file,
                            512,
                            &stop,
                            &mut |pts: &[super::asio_dsd::WavePoint]| {
                                if stop.load(Ordering::SeqCst) {
                                    return;
                                }
                                let mut s = wave_snap.lock();
                                s.waveform = wave_bins_from_points(pts);
                            },
                        );
                        if !stop.load(Ordering::SeqCst) {
                            elog(&format!(
                                "waveform scan {} in {:.1}s",
                                wave_file
                                    .file_name()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_default(),
                                started.elapsed().as_secs_f64()
                            ));
                        }
                    });
                }
            }
        }
    }

    fn handle_cmds(&mut self, cmds: Vec<EngineCommand>) -> bool {
        for cmd in cmds {
            // No Resume→LoadAndPlay rewrite: after a PCM fallback (Bluetooth, or
            // DoP unavailable) a resume must continue at the cursor, not reload
            // the track from the beginning. Real DoP/ASIO sessions are flagged
            // by `dsd_direct` and resume through their own branch below.
            let cmd_label = match &cmd {
                EngineCommand::LoadAndPlay(p) => format!(
                    "LoadAndPlay {}",
                    p.file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default()
                ),
                EngineCommand::PrimeNext(_) => "PrimeNext".into(),
                EngineCommand::DropPrime => "DropPrime".into(),
                EngineCommand::Pause => "Pause".into(),
                EngineCommand::Resume => "Resume".into(),
                EngineCommand::Stop => "Stop".into(),
                EngineCommand::Seek(_) => "Seek".into(),
                EngineCommand::SetRate(r) => format!("SetRate {r:.2}"),
                EngineCommand::SetPitchShift(n) => format!("SetPitchShift {n}"),
                EngineCommand::SetDsp(_) => "SetDsp".into(),
                EngineCommand::SetPitch(_) => "SetPitch".into(),
                EngineCommand::SetViewSecs(secs) => format!("SetViewSecs {secs:.2}"),
                EngineCommand::SetView { start, secs } => match start {
                    Some(start) => format!("SetView {start:.2}+{secs:.2}"),
                    None => format!("SetView follow {secs:.2}"),
                },
                EngineCommand::SetMode(_) => "SetMode".into(),
                EngineCommand::SetDsdMode(_) => "SetDsdMode".into(),
                EngineCommand::SetPreferExclusive(on) => format!("SetPreferExclusive {on}"),
                EngineCommand::SetDirect(on) => format!("SetDirect {on}"),
                EngineCommand::SetFollowSourceRate(on) => format!("SetFollowSourceRate {on}"),
                EngineCommand::SetMaxOutputRate(hz) => format!("SetMaxOutputRate {hz}"),
                EngineCommand::SetCast(target) => format!(
                    "SetCast {}",
                    target.as_ref().map(|t| t.label()).unwrap_or("local")
                ),
                EngineCommand::SetOutputDevice(name) => format!(
                    "SetOutputDevice {}",
                    name.as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("(default)")
                ),
                EngineCommand::OutputEndpoints { baseline, .. } => {
                    if *baseline {
                        "OutputEndpoints baseline".into()
                    } else {
                        "OutputEndpoints".into()
                    }
                }
                EngineCommand::Shutdown => "Shutdown".into(),
            };
            elog(&format!("recv {cmd_label}"));
            self.snap.lock().last_cmd = cmd_label;

            match cmd {
                EngineCommand::Shutdown => {
                    stop_dop_thread(&self.dop_running, &mut self.dop_join);
                    drop(self.casting.take());
                    self.output_worker.shutdown();
                    elog("shutdown");
                    self.snap.lock().status = "engine stopped".into();
                    return false;
                }
                EngineCommand::SetCast(target) => {
                    self.cast_target = target;
                    if self.casting.is_some() {
                        self.casting = None;
                        self.snap.lock().status = "已停止推送，下一首按新目标播放".into();
                    } else {
                        self.snap.lock().status = match self.cast_target.as_ref() {
                            Some(t) => format!("下次播放推送到 {}", t.label()),
                            None => "下次播放使用本机".into(),
                        };
                    }
                }
                EngineCommand::SetMode(m) => {
                    self.mode = m;
                    if matches!(m, PlaybackMode::Shuffle) {
                        self.primed_next = None;
                        self.prime_rx = None;
                        self.prime_wait = None;
                    }
                }
                EngineCommand::SetDsdMode(m) => {
                    if self.dsd_direct || self.dop_running.load(Ordering::SeqCst) {
                        self.shared_needs_reopen = true;
                    }
                    self.dsd_mode = m;
                }
                EngineCommand::SetOutputDevice(name) => {
                    let name = name.and_then(|s| {
                        let t = s.trim().to_string();
                        if t.is_empty() {
                            None
                        } else {
                            Some(t)
                        }
                    });
                    self.preferred_output = name;
                    elog(&format!(
                        "output prefer {}",
                        self.preferred_output.as_deref().unwrap_or("(default)")
                    ));
                    if self.dsd_direct {
                        self.snap.lock().status = "输出设备已记下，下一首 PCM 生效".into();
                        continue;
                    }
                    // Stay closed until the first play so startup does not grab a DAC.
                    if !self.output_open && self.current_path.is_none() {
                        self.snap.lock().status = match self.preferred_output.as_deref() {
                            Some(n) => format!("下次播放使用 {n}"),
                            None => "下次播放使用系统默认设备".into(),
                        };
                        continue;
                    }
                    self.lost_while_playing = false;
                    retarget_output(
                        &self.output_worker,
                        &self.buffer,
                        &self.snap,
                        &mut self.pcm_sr,
                        &mut self.target_sr,
                        &mut self.output_open,
                        &mut self.shared_needs_reopen,
                        self.preferred_output.as_deref(),
                        &self.current_path,
                        &mut self.duration,
                        &mut self.primed_next,
                        &mut self.prime_rx,
                        &mut self.current_decode,
                        &mut self.stall_ticks,
                        &mut self.stall_cursor,
                        false,
                        self.prefer_exclusive,
                        &mut self.pcm_exclusive,
                        self.follow_source_rate,
                        self.max_output_rate,
                        &mut self.mac_open_request,
                        self.direct_out,
                        self.dsd_direct,
                        &mut self.decoded_sr,
                    );
                }
                EngineCommand::SetPreferExclusive(on) => {
                    self.prefer_exclusive = on;
                    elog(&format!("prefer exclusive {on}"));
                    if self.dsd_direct {
                        self.snap.lock().status = "独占偏好已记下，下一首 PCM 生效".into();
                        continue;
                    }
                    if !self.output_open && self.current_path.is_none() {
                        if on {
                            self.snap.lock().status = if cfg!(target_os = "macos") {
                                "下次播放优先 Core Audio 独占".into()
                            } else {
                                "下次播放优先 WASAPI 独占".into()
                            };
                        }
                        continue;
                    }
                    self.lost_while_playing = false;
                    retarget_output(
                        &self.output_worker,
                        &self.buffer,
                        &self.snap,
                        &mut self.pcm_sr,
                        &mut self.target_sr,
                        &mut self.output_open,
                        &mut self.shared_needs_reopen,
                        self.preferred_output.as_deref(),
                        &self.current_path,
                        &mut self.duration,
                        &mut self.primed_next,
                        &mut self.prime_rx,
                        &mut self.current_decode,
                        &mut self.stall_ticks,
                        &mut self.stall_cursor,
                        false,
                        self.prefer_exclusive,
                        &mut self.pcm_exclusive,
                        self.follow_source_rate,
                        self.max_output_rate,
                        &mut self.mac_open_request,
                        self.direct_out,
                        self.dsd_direct,
                        &mut self.decoded_sr,
                    );
                }
                EngineCommand::SetFollowSourceRate(on) => {
                    self.follow_source_rate = on;
                    elog(&format!("follow source rate {on}"));
                    if self.dsd_direct {
                        self.snap.lock().status = "采样率跟随已记下，下一首生效".into();
                        continue;
                    }
                    if !self.output_open && self.current_path.is_none() {
                        continue;
                    }
                    self.lost_while_playing = false;
                    retarget_output(
                        &self.output_worker,
                        &self.buffer,
                        &self.snap,
                        &mut self.pcm_sr,
                        &mut self.target_sr,
                        &mut self.output_open,
                        &mut self.shared_needs_reopen,
                        self.preferred_output.as_deref(),
                        &self.current_path,
                        &mut self.duration,
                        &mut self.primed_next,
                        &mut self.prime_rx,
                        &mut self.current_decode,
                        &mut self.stall_ticks,
                        &mut self.stall_cursor,
                        false,
                        self.prefer_exclusive,
                        &mut self.pcm_exclusive,
                        self.follow_source_rate,
                        self.max_output_rate,
                        &mut self.mac_open_request,
                        self.direct_out,
                        self.dsd_direct,
                        &mut self.decoded_sr,
                    );
                }
                EngineCommand::SetMaxOutputRate(hz) => {
                    self.max_output_rate = super::mac_rate::clamp_max_rate(hz);
                    elog(&format!("max output rate {}", self.max_output_rate));
                    if self.dsd_direct {
                        self.snap.lock().status = "最高采样率已记下，下一首生效".into();
                        continue;
                    }
                    if !self.output_open && self.current_path.is_none() {
                        continue;
                    }
                    self.lost_while_playing = false;
                    retarget_output(
                        &self.output_worker,
                        &self.buffer,
                        &self.snap,
                        &mut self.pcm_sr,
                        &mut self.target_sr,
                        &mut self.output_open,
                        &mut self.shared_needs_reopen,
                        self.preferred_output.as_deref(),
                        &self.current_path,
                        &mut self.duration,
                        &mut self.primed_next,
                        &mut self.prime_rx,
                        &mut self.current_decode,
                        &mut self.stall_ticks,
                        &mut self.stall_cursor,
                        false,
                        self.prefer_exclusive,
                        &mut self.pcm_exclusive,
                        self.follow_source_rate,
                        self.max_output_rate,
                        &mut self.mac_open_request,
                        self.direct_out,
                        self.dsd_direct,
                        &mut self.decoded_sr,
                    );
                }
                EngineCommand::SetDirect(on) => {
                    self.direct_out = on;
                    self.refresh_direct();
                    let applied = self.buffer.lock().direct;
                    elog(&format!("direct {on} applied={applied}"));
                    let mut s = self.snap.lock();
                    s.status = if on && !applied {
                        "直出需要独占输出（且非 DSD），当前按普通处理".into()
                    } else if on {
                        "直出（bit-perfect）已启用：EQ/音量/限幅已旁路".into()
                    } else {
                        "已退出直出".into()
                    };
                }
                EngineCommand::OutputEndpoints {
                    names,
                    default_name,
                    baseline,
                } => {
                    self.on_output_endpoints(names, default_name, baseline);
                }
                EngineCommand::SetDsp(settings) => {
                    self.buffer.lock().dsp.set_settings(settings);
                }
                EngineCommand::SetPitch(p) => {
                    self.pitch_params = p;
                    // Force the current page to be rebuilt with the new
                    // window / threshold / range instead of waiting for the
                    // next page boundary.
                    self.page_shown = None;
                    self.page_complete = false;
                }
                EngineCommand::SetViewSecs(secs) => {
                    self.view_secs = secs.clamp(VIEW_SECS_MIN, VIEW_SECS_MAX);
                    self.page_shown = None;
                    self.page_complete = false;
                }
                EngineCommand::SetView { start, secs } => {
                    self.view_secs = secs.clamp(VIEW_SECS_MIN, VIEW_SECS_MAX);
                    self.view_start = start.map(|value| value.max(0.0));
                    self.page_shown = None;
                    self.page_complete = false;
                }
                EngineCommand::DropPrime => {
                    self.primed_next = None;
                    self.prime_rx = None;
                    self.prime_wait = None;
                    if let Some(sess) = self.native_dsd.as_mut() {
                        sess.drop_prime();
                    }
                }
                EngineCommand::PrimeNext(path) => {
                    // Held until the current track is far enough ahead, then only the
                    // next track's first seconds are decoded (DSD still converts fully).
                    let already = self.primed_next.as_ref().is_some_and(|p| p.path == path)
                        || self.prime_rx.as_ref().is_some_and(|(p, _)| p == &path)
                        || self.prime_wait.as_ref().is_some_and(|p| p == &path);
                    if let Some(sess) = self.native_dsd.as_mut() {
                        if sess.alive() {
                            sess.request_prime(&path);
                            continue;
                        }
                    }
                    if already || self.dsd_direct {
                        if self.dsd_direct {
                            self.primed_next = None;
                            self.prime_rx = None;
                            self.prime_wait = None;
                        }
                        continue;
                    }
                    self.primed_next = None;
                    self.prime_rx = None;
                    self.prime_wait = Some(path);
                }
                EngineCommand::Pause => {
                    self.lost_while_playing = false;
                    self.auto_start = false;
                    if let Some(sess) = self.casting.as_mut() {
                        if let Err(e) = sess.pause() {
                            self.snap.lock().status = format!("渲染器暂停失败：{e:#}");
                        } else {
                            let mut s = self.snap.lock();
                            s.playing = false;
                            s.status = format!("已暂停 · {}", sess.label());
                        }
                        continue;
                    }
                    self.buffer.lock().playing = false;
                    self.dop_buf.lock().playing = false;
                    if let Some(sess) = self.native_dsd.as_mut() {
                        sess.pause();
                    }
                }
                EngineCommand::Resume => self.resume(),
                EngineCommand::Stop => {
                    self.lost_while_playing = false;
                    self.auto_start = false;
                    self.current_decode = None;
                    self.prime_wait = None;
                    self.seek_need = None;
                    self.primed_next = None;
                    self.native_dsd = None;
                    self.asio_closed_logged = false;
                    self.casting = None;
                    stop_dop_thread(&self.dop_running, &mut self.dop_join);
                    self.dsd_direct = false;
                    if self.pcm_exclusive {
                        self.output_worker.close_timeout(Duration::from_secs(2));
                        self.pcm_exclusive = false;
                        self.output_open = false;
                        self.snap.lock().exclusive = false;
                    }
                    let mut b = self.buffer.lock();
                    b.playing = false;
                    b.cursor = 0;
                    b.finished = false;
                    b.rate_frac = 0.0;
                    b.reset_fx();
                    let mut d = self.dop_buf.lock();
                    d.playing = false;
                    d.cursor = 0;
                    d.finished = false;
                    {
                        let mut s = self.snap.lock();
                        s.playing = false;
                        s.finished = false;
                        s.position_secs = 0.0;
                        s.status = "stopped".into();
                    }
                }
                EngineCommand::SetRate(rate) => {
                    let rate = rate.clamp(0.25, 3.0);
                    let mut b = self.buffer.lock();
                    b.playback_rate = rate;
                    b.rate_frac = 0.0;
                    b.stretch.set_rate(rate);
                    self.snap.lock().playback_rate = rate;
                }
                EngineCommand::SetPitchShift(semitones) => {
                    let semitones = semitones.clamp(-12, 12);
                    self.buffer.lock().set_pitch_semitones(semitones);
                    self.snap.lock().pitch_semitones = semitones;
                }
                EngineCommand::Seek(secs) => self.seek_to(secs),
                EngineCommand::LoadAndPlay(path) => self.load_and_play(path),
            }
        }

        true
    }

    fn tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
        self.snap.lock().engine_tick = self.tick;

        // Shared WASAPI stream died (monitor sleep / cable yank) — clear the lying
        // "playing" flag and force a reopen on the next Resume / LoadAndPlay.
        // Also treat a frozen cursor (~1.5s with playing=true) as death: some drivers
        // drop the sink without firing cpal's DeviceNotAvailable callback.
        if !self.dsd_direct && self.output_open {
            let (ok, playing_buf, cursor_now, finished_buf, empty) = {
                let b = self.buffer.lock();
                (
                    b.stream_ok.load(Ordering::SeqCst),
                    b.playing,
                    b.cursor,
                    b.finished,
                    b.samples.is_empty(),
                )
            };
            let waiting_decode = {
                let b = self.buffer.lock();
                b.playing && !b.input_done && b.cursor + 1 >= b.samples.len()
            };
            let stalled = if waiting_decode {
                self.stall_cursor = cursor_now;
                self.stall_ticks = 0;
                false
            } else if playing_buf && !finished_buf && !empty {
                if cursor_now == self.stall_cursor {
                    self.stall_ticks = self.stall_ticks.saturating_add(1);
                } else {
                    self.stall_cursor = cursor_now;
                    self.stall_ticks = 0;
                }
                // ~16ms/tick → 90 ≈ 1.5s of silence while "playing"
                self.stall_ticks >= 90
            } else {
                self.stall_cursor = cursor_now;
                self.stall_ticks = 0;
                false
            };
            if !ok || stalled {
                if playing_buf {
                    self.lost_while_playing = true;
                }
                if self.pcm_exclusive {
                    self.output_worker.close_timeout(Duration::from_secs(2));
                    self.pcm_exclusive = false;
                    self.snap.lock().exclusive = false;
                }
                self.output_open = false;
                self.shared_needs_reopen = true;
                self.stall_ticks = 0;
                {
                    let mut b = self.buffer.lock();
                    b.playing = false;
                    b.stream_ok.store(false, Ordering::SeqCst);
                }
                {
                    let mut s = self.snap.lock();
                    s.playing = false;
                    s.error = Some(
                        "输出设备已断开（常见于显示器休眠关闭 HDMI/DP 音频）— 点播放即可重连"
                            .into(),
                    );
                    s.status = "音频设备已断开".into();
                }
                elog(if stalled {
                    "shared stream stalled — await resume reopen"
                } else {
                    "shared stream dead — await resume reopen"
                });
            }
        } else {
            self.stall_ticks = 0;
        }

        if !self.publish_playback() {
            return;
        }

        // Keep gapless flag accurate on DoP path too (always false there for now).
        if self.dsd_direct {
            self.snap.lock().gapless_armed = false;
            self.prime_rx = None;
        }

        if !self.dsd_direct {
            pump_pcm(
                &mut self.current_decode,
                &self.buffer,
                self.target_sr,
                self.auto_start,
                &mut self.seek_need,
                self.view_secs,
                self.view_start,
            );
            maybe_start_prime(
                &mut self.prime_wait,
                &mut self.prime_rx,
                &self.buffer,
                &self.current_decode,
                self.duration,
                self.prefer_exclusive,
                self.pcm_exclusive,
                self.pcm_sr,
                self.preferred_output.as_deref(),
                self.follow_source_rate,
                self.max_output_rate,
                self.mac_open_request,
            );
            publish_page(
                &self.buffer,
                &self.snap,
                self.target_sr,
                self.duration,
                self.view_secs,
                self.view_start,
                &mut self.page_shown,
                &mut self.page_complete,
                &self.pitch_params,
            );
        }
    }
    fn on_output_endpoints(
        &mut self,
        names: Vec<String>,
        default_name: Option<String>,
        baseline: bool,
    ) {
        let prev_default = self.last_default_name.clone();
        self.last_default_name = default_name.clone();
        {
            let mut s = self.snap.lock();
            s.endpoint_names = names.clone();
            s.endpoint_gen = s.endpoint_gen.wrapping_add(1);
        }
        let arrived = if baseline {
            None
        } else {
            #[cfg(windows)]
            let bluetooth = super::wasapi::bluetooth_render_names();
            #[cfg(not(windows))]
            let bluetooth: Vec<String> = Vec::new();
            super::output::arriving_bluetooth(&self.seen_endpoints, &names, &bluetooth)
        };
        self.seen_endpoints = names.clone();
        if baseline {
            return;
        }
        if let Some(bt) = arrived {
            self.preferred_output = Some(bt.clone());
            elog(&format!("bluetooth arrived {bt}"));
            {
                let mut s = self.snap.lock();
                s.adopt_name = bt.clone();
                s.adopt_gen = s.adopt_gen.wrapping_add(1);
            }
            if self.dsd_direct || self.dop_running.load(Ordering::SeqCst) {
                self.snap.lock().status = format!("蓝牙音箱已连接：{bt}，这一首结束后使用");
                return;
            }
            if !self.output_open && self.current_path.is_none() {
                self.snap.lock().status = format!("下次播放使用 {bt}");
                return;
            }
            self.lost_while_playing = false;
            retarget_output(
                &self.output_worker,
                &self.buffer,
                &self.snap,
                &mut self.pcm_sr,
                &mut self.target_sr,
                &mut self.output_open,
                &mut self.shared_needs_reopen,
                self.preferred_output.as_deref(),
                &self.current_path,
                &mut self.duration,
                &mut self.primed_next,
                &mut self.prime_rx,
                &mut self.current_decode,
                &mut self.stall_ticks,
                &mut self.stall_cursor,
                false,
                self.prefer_exclusive,
                &mut self.pcm_exclusive,
                self.follow_source_rate,
                self.max_output_rate,
                &mut self.mac_open_request,
                self.direct_out,
                self.dsd_direct,
                &mut self.decoded_sr,
            );
            return;
        }
        let open_name = {
            let name = self.snap.lock().device_name.clone();
            if name.is_empty() || name == "(not open)" || name == "—" {
                None
            } else {
                Some(name)
            }
        };
        let want_output = self.output_open || self.shared_needs_reopen;
        let action = super::output::decide_hotplug(
            self.preferred_output.as_deref(),
            open_name.as_deref(),
            want_output,
            prev_default.as_deref(),
            default_name.as_deref(),
            &names,
        );
        if let super::output::HotplugAction::Reopen { resume_lost } = action {
            let mac_device_gone = cfg!(target_os = "macos")
                && resume_lost
                && open_name.as_deref().is_some_and(|name| {
                    super::output::resolve_output_name(&names, Some(name)).is_none()
                });
            if super::exclusive_plan::exclusive_blocks_hotplug(self.dsd_direct, self.pcm_exclusive)
                && !mac_device_gone
            {
                self.snap.lock().status = if self.dsd_direct {
                    "输出设备有变化，下一首 PCM 生效".into()
                } else {
                    "输出设备有变化，独占中不切换".into()
                };
                return;
            }
            elog("hotplug reopen");
            let force = resume_lost && self.lost_while_playing;
            retarget_output(
                &self.output_worker,
                &self.buffer,
                &self.snap,
                &mut self.pcm_sr,
                &mut self.target_sr,
                &mut self.output_open,
                &mut self.shared_needs_reopen,
                self.preferred_output.as_deref(),
                &self.current_path,
                &mut self.duration,
                &mut self.primed_next,
                &mut self.prime_rx,
                &mut self.current_decode,
                &mut self.stall_ticks,
                &mut self.stall_cursor,
                force,
                self.prefer_exclusive,
                &mut self.pcm_exclusive,
                self.follow_source_rate,
                self.max_output_rate,
                &mut self.mac_open_request,
                self.direct_out,
                self.dsd_direct,
                &mut self.decoded_sr,
            );
            self.lost_while_playing = false;
        }
    }

    fn resume(&mut self) {
        if let Some(sess) = self.native_dsd.as_mut() {
            sess.resume();
        }
        if let Some(sess) = self.casting.as_mut() {
            if let Err(e) = sess.resume() {
                self.snap.lock().status = format!("渲染器继续失败：{e:#}");
            } else {
                let mut s = self.snap.lock();
                s.playing = true;
                s.status = format!("正在推送到 {}", sess.label());
            }
            return;
        }
        // After a track finishes, cursor sits at EOF — restart from 0
        // instead of no-op (UI play button sends Resume when path is set).
        if self.dsd_direct {
            let mut d = self.dop_buf.lock();
            if !d.samples.is_empty() {
                if d.finished || d.cursor >= d.samples.len() {
                    d.cursor = 0;
                }
                d.playing = true;
                d.finished = false;
            }
        } else {
            self.auto_start = true;
            // Monitor sleep often drops HDMI/DP audio. cpal may or may not
            // fire DeviceNotAvailable — on Windows always re-open shared
            // WASAPI on resume so play is never a silent "playing" lie.
            // A healthy exclusive PCM stream stays open: reopening it
            // would drop back to shared.
            let stream_dead = !self.buffer.lock().stream_ok.load(Ordering::SeqCst);
            let exclusive_healthy = self.pcm_exclusive && self.output_open && !stream_dead;
            if !exclusive_healthy {
                let must_reopen = !self.output_open || stream_dead || cfg!(windows);
                if must_reopen {
                    self.lost_while_playing = false;
                    let old_sr = self.pcm_sr;
                    let pos = {
                        let b = self.buffer.lock();
                        if old_sr == 0 {
                            0.0
                        } else {
                            ((b.base_frames + b.cursor / 2) as f64) / old_sr as f64
                        }
                    };
                    let native = self
                        .current_path
                        .as_ref()
                        .map(|p| {
                            let dsd = super::dsd::is_dsd_file(p)
                                || super::dsd::parse_sacd_path(p).is_some();
                            if cfg!(target_os = "macos") {
                                mac_native_rate(Some(p), dsd)
                            } else {
                                file_pcm_rate(p)
                            }
                        })
                        .unwrap_or(0);
                    if open_for_pcm(
                        &self.output_worker,
                        &self.buffer,
                        &self.snap,
                        &mut self.pcm_sr,
                        &mut self.output_open,
                        &mut self.pcm_exclusive,
                        self.preferred_output.as_deref(),
                        self.prefer_exclusive,
                        native,
                        self.follow_source_rate,
                        self.max_output_rate,
                        &mut self.mac_open_request,
                    )
                    .is_err()
                    {
                        self.shared_needs_reopen = true;
                        elog("resume: reopen output failed");
                        return;
                    }
                    self.shared_needs_reopen = false;
                    self.stall_ticks = 0;
                    self.stall_cursor = usize::MAX;
                    if self.pcm_sr != old_sr {
                        if let Some(path) = self.current_path.clone() {
                            match decoder::decode_file(&path, self.pcm_sr) {
                                Ok(decoded) => {
                                    self.duration = decoded.duration_secs;
                                    self.decoded_sr = self.pcm_sr;
                                    self.refresh_direct();
                                    let frame = (pos.max(0.0) * self.pcm_sr as f64) as usize;
                                    {
                                        let mut b = self.buffer.lock();
                                        b.samples = decoded.samples;
                                        b.base_frames = 0;
                                        b.input_done = true;
                                        self.current_decode = None;
                                        let max_c = b.samples.len().saturating_sub(2);
                                        b.cursor = (frame * 2).min(max_c);
                                        b.finished = false;
                                        b.playing = false;
                                        b.rate_frac = 0.0;
                                        b.reset_fx();
                                    }
                                    let mut s = self.snap.lock();
                                    s.duration_secs = self.duration;
                                    s.sample_rate = self.pcm_sr;
                                    s.position_secs = pos;
                                }
                                Err(e) => {
                                    elog(&format!("resume redecode: {e:#}"));
                                    self.buffer.lock().direct = false;
                                }
                            }
                        }
                    }
                    self.target_sr = self.pcm_sr;
                    elog("resume: output reopened");
                }
            }
            // Decide direct before playback resumes. A failed redecode leaves
            // samples from the previous rate, so the bypass stays off.
            self.refresh_direct();
            let need_restart = {
                let b = self.buffer.lock();
                !b.samples.is_empty()
                    && b.base_frames > 0
                    && (b.finished || (b.input_done && b.cursor + 1 >= b.samples.len()))
            };
            if need_restart {
                // Trimmed window at EOF: restart the stream from 0.
                if let Some(p) = self.current_path.clone() {
                    if let Ok(st) = decoder::PcmStream::open(&p, self.target_sr) {
                        let mut nb = self.buffer.lock();
                        nb.samples.clear();
                        nb.base_frames = 0;
                        nb.cursor = 0;
                        nb.input_done = false;
                        self.current_decode = Some(st);
                    }
                }
            }
            let mut b = self.buffer.lock();
            if !b.samples.is_empty() {
                let at_end = b.finished || (b.input_done && b.cursor + 1 >= b.samples.len());
                if at_end {
                    b.cursor = 0;
                }
                b.playing = true;
                b.finished = false;
                self.auto_start = true;
                self.stall_ticks = 0;
                self.stall_cursor = b.cursor;
            }
        }
    }

    fn seek_to(&mut self, secs: f64) {
        if let Some(sess) = self.casting.as_mut() {
            match sess.seek(secs) {
                Ok(()) => {
                    self.snap.lock().position_secs = secs.max(0.0);
                }
                Err(e) => {
                    self.snap.lock().status = format!("渲染器跳转失败：{e:#}");
                }
            }
            return;
        }
        if let Some(sess) = self.native_dsd.as_mut() {
            match sess.seek(secs) {
                Ok(dur) => {
                    let rate = sess.dsd_rate;
                    self.duration = dur;
                    self.target_sr = rate;
                    let mut s = self.snap.lock();
                    s.position_secs = secs.max(0.0);
                    s.duration_secs = dur;
                    s.sample_rate = rate;
                    s.playing = true;
                    s.finished = false;
                    s.error = None;
                    s.dsd_direct = true;
                    s.status = format!("ASIO native DSD{} · 1-bit", rate / 44100);
                }
                Err(e) => {
                    self.snap.lock().status = format!("ASIO 跳转失败：{e:#}");
                }
            }
            return;
        }
        if self.dsd_direct {
            let mut d = self.dop_buf.lock();
            let frame = (secs.max(0.0) * self.target_sr as f64) as usize;
            d.cursor = (frame * 2).min(d.samples.len().saturating_sub(2));
            d.finished = false;
        } else {
            let target_frames = (secs.max(0.0) * self.target_sr as f64) as usize;
            let mut b = self.buffer.lock();
            b.finished = false;
            b.rate_frac = 0.0;
            b.reset_fx();
            let idx_rel = target_frames.saturating_sub(b.base_frames) * 2;
            let in_buffer = target_frames >= b.base_frames && idx_rel + 1 < b.samples.len();
            if !in_buffer && (self.current_decode.is_some() || self.current_path.is_some()) {
                // A CUE "next" is a seek inside one large image. The old
                // path decoded (and audibly played) every sample up to
                // the target, which looked like fast-forwarding. Ask the
                // demuxer/decoder to jump, then start a fresh buffer at
                // the target. Keep the lock-free seek off the audio
                // callback's buffer.
                let was_playing = b.playing;
                drop(b);
                let mut sought = false;
                if let Some(stream) = self.current_decode.as_mut() {
                    match stream.seek(secs) {
                        Ok(_) => sought = true,
                        Err(e) => elog(&format!("stream seek failed: {e:#}")),
                    }
                }
                if !sought {
                    if let Some(p) = self.current_path.clone() {
                        match decoder::PcmStream::open(&p, self.target_sr) {
                            Ok(mut st) => match st.seek(secs) {
                                Ok(_) => {
                                    self.current_decode = Some(st);
                                    sought = true;
                                }
                                Err(e) => elog(&format!("seek reopen failed: {e:#}")),
                            },
                            Err(e) => elog(&format!("seek reopen: {e:#}")),
                        }
                    }
                }
                if sought {
                    let mut b = self.buffer.lock();
                    b.samples.clear();
                    b.base_frames = target_frames;
                    b.cursor = 0;
                    b.input_done = false;
                    b.finished = false;
                    b.playing = was_playing;
                    b.rate_frac = 0.0;
                    b.reset_fx();
                    self.seek_need = None;
                    self.page_shown = None;
                    self.page_complete = false;
                    return;
                }
                b = self.buffer.lock();
            }
            if target_frames < b.base_frames {
                // Fallback for formats without seek support: reopen the
                // stream and skip ahead without keeping the audio.
                drop(b);
                let mut reopened = false;
                if let Some(p) = self.current_path.clone() {
                    match decoder::PcmStream::open(&p, self.target_sr) {
                        Ok(mut st) => {
                            let mut skipped = 0usize;
                            while skipped < target_frames {
                                match st.pull(8192) {
                                    Ok(c) if !c.is_empty() => skipped += c.len() / 2,
                                    _ => break,
                                }
                            }
                            let mut b = self.buffer.lock();
                            b.samples.clear();
                            b.base_frames = target_frames.min(skipped);
                            b.cursor = 0;
                            b.input_done = false;
                            b.finished = false;
                            b.playing = false;
                            b.reset_fx();
                            self.current_decode = Some(st);
                            self.decoded_sr = self.target_sr;
                            self.page_shown = None;
                            self.seek_need = None;
                            reopened = true;
                        }
                        Err(e) => elog(&format!("seek reopen: {e:#}")),
                    }
                }
                if reopened {
                    return;
                }
                b = self.buffer.lock();
            }
            let idx_rel = target_frames.saturating_sub(b.base_frames) * 2;
            if b.input_done || idx_rel + 1 < b.samples.len() {
                let max_c = b.samples.len().saturating_sub(2);
                b.cursor = idx_rel.min(max_c);
                self.seek_need = None;
            } else {
                b.cursor = b.samples.len() & !1;
                self.seek_need = Some(target_frames * 2);
            }
            self.page_shown = None;
        }
    }

    fn load_and_play(&mut self, path: PathBuf) {
        if self.try_asio_handoff(&path) {
            return;
        }
        // Stop any prior DoP / native DSD session. pump_dop calls
        // IAudioClient::Stop only as the thread exits; ASIOInit
        // waits forever if that client is still exclusive.
        let was_exclusive = self.dsd_direct || self.dop_running.load(Ordering::SeqCst);
        stop_dop_thread(&self.dop_running, &mut self.dop_join);
        self.native_dsd = None;
        self.casting = None;
        self.buffer.lock().playing = false;
        self.dsd_direct = false;
        self.current_decode = None;
        self.seek_need = None;
        self.page_shown = None;
        self.page_complete = false;
        self.view_start = None;
        self.auto_start = false;

        // Stop waiting on in-flight prime; the worker may still finish and
        // populate the 88.2 kHz mid cache for a later decode.
        self.prime_rx = None;

        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        {
            let mut s = self.snap.lock();
            s.error = None;
            s.status = format!("准备播放 {name}…");
        }
        elog(&format!("LoadAndPlay begin {name}"));
        self.dop_fault_logged = false;

        let stream_dead = !self.buffer.lock().stream_ok.load(Ordering::SeqCst);
        let is_dsd = super::dsd::is_dsd_file(&path) || super::dsd::parse_sacd_path(&path).is_some();
        if self.try_cast_load(&path) {
            return;
        }
        let native_rate = if cfg!(target_os = "macos") {
            mac_native_rate(Some(&path), is_dsd)
        } else if is_dsd {
            0
        } else {
            file_pcm_rate(&path)
        };
        // DoP needs the endpoint free. PCM-mode DSD does not.
        let dop_later = is_dsd && super::dsd_out::dop_possible(&path, self.dsd_mode);
        let mac_want = if cfg!(target_os = "macos") {
            let requested =
                mac_requested_rate(self.follow_source_rate, self.max_output_rate, native_rate);
            if requested > 0 {
                super::output::effective_mac_rate(
                    self.preferred_output.as_deref(),
                    requested,
                    self.max_output_rate,
                )
            } else {
                0
            }
        } else {
            0
        };
        // Keep a healthy exclusive PCM stream for same-rate PCM and for
        // DSD that will be converted to PCM. A DoP file must release it.
        let keep_exclusive = self.pcm_exclusive
            && !dop_later
            && self.output_open
            && !stream_dead
            && !was_exclusive
            && if cfg!(target_os = "macos") && self.follow_source_rate {
                native_rate == 0 || mac_want == self.mac_open_request
            } else {
                is_dsd || native_rate == 0 || native_rate == self.pcm_sr
            };
        if self.pcm_exclusive && !keep_exclusive {
            self.output_worker.close_timeout(Duration::from_secs(2));
            self.output_open = false;
            self.pcm_exclusive = false;
            self.buffer.lock().stream_ok.store(false, Ordering::SeqCst);
        }
        // Reuse a completed prime when it matches the stream we are keeping.
        let reused = match self.primed_next.take() {
            Some(ready)
                if ready.path == path
                    && ready.sample_rate == self.pcm_sr
                    && self.output_open
                    && !stream_dead
                    && !self.shared_needs_reopen
                    && !was_exclusive
                    && (!self.prefer_exclusive || self.pcm_exclusive) =>
            {
                Some(ready)
            }
            _ => None,
        };
        let mut exclusive_fallback: Option<String> = None;

        if let Some(ready) = reused {
            self.duration = ready.duration_secs;
            self.current_path = Some(path.clone());
            self.target_sr = self.pcm_sr;
            self.dsd_direct = false;
            self.decoded_sr = ready.sample_rate;
            self.current_decode = ready.stream;
            self.auto_start = true;
            self.refresh_direct();
            {
                let mut b = self.buffer.lock();
                b.samples = ready.samples;
                b.base_frames = 0;
                b.input_done = self.current_decode.is_none();
                b.cursor = 0;
                b.playing = true;
                b.finished = false;
                b.rate_frac = 0.0;
                b.reset_fx();
            }
            {
                let mut s = self.snap.lock();
                s.path = Some(path);
                s.duration_secs = self.duration;
                s.sample_rate = self.pcm_sr;
                s.error = None;
                s.dsd_direct = false;
                s.finished = false;
                s.playing = true;
                s.status = if self.pcm_exclusive {
                    pcm_play_status(true, true, self.pcm_sr, None)
                } else {
                    "playing · primed".into()
                };
                s.mode = self.mode;
                s.waveform.clear();
                s.spectrogram = SpecGram::empty();
                s.pitch = PitchContour::empty();
                s.live_spectrogram = SpecGram::empty();
                s.live_pitch = PitchContour::empty();
                s.live_wave.clear();
                s.live_window_secs = 0.0;
            }
            return;
        }

        // Open output before decode. The worker thread owns the device so a
        // sticky DAC cannot freeze this loop. PCM, and DSD that will be
        // converted to PCM, try exclusive first. ASIO 1-bit and DoP need the
        // endpoint free — opening WASAPI shared here held the DAC at 48 kHz
        // and playback never started.
        if dop_later {
            if self.output_open || self.pcm_exclusive {
                self.output_worker.close_timeout(Duration::from_secs(2));
                self.output_open = false;
                self.pcm_exclusive = false;
                self.buffer.lock().stream_ok.store(false, Ordering::SeqCst);
            }
            self.shared_needs_reopen = false;
            self.target_sr = self.pcm_sr;
        } else {
            // In ASIO native mode this stream is closed again a few
            // lines later; opening it first churns the device and can
            // leave it busy when ASIOInit runs.
            let asio_will_take = self.dsd_mode == DsdOutputMode::AsioNative
                && is_dsd
                && super::asio_dsd::native_dsd_available();
            let need = !self.output_open
                || was_exclusive
                || self.shared_needs_reopen
                || stream_dead
                || (!self.prefer_exclusive && self.pcm_exclusive)
                || (cfg!(target_os = "macos")
                    && super::mac_rate::mac_needs_rate_reopen(
                        self.follow_source_rate,
                        self.output_open,
                        self.mac_open_request,
                        mac_want,
                    ));
            if need && !asio_will_take {
                self.shared_needs_reopen = false;
                match open_for_pcm(
                    &self.output_worker,
                    &self.buffer,
                    &self.snap,
                    &mut self.pcm_sr,
                    &mut self.output_open,
                    &mut self.pcm_exclusive,
                    self.preferred_output.as_deref(),
                    self.prefer_exclusive,
                    native_rate,
                    self.follow_source_rate,
                    self.max_output_rate,
                    &mut self.mac_open_request,
                ) {
                    Ok(reason) => exclusive_fallback = reason,
                    Err(()) => {
                        elog("open output failed");
                        return;
                    }
                }
            }
            self.target_sr = self.pcm_sr;
        }
        let needs_transcode = !is_dsd && crate::transcode::needs_ffmpeg(&path);
        if needs_transcode {
            elog(&format!("transcode begin {name}"));
        }
        self.snap.lock().status = if is_dsd
            && self.dsd_mode.wants_bitperfect()
            && super::dsd_out::dop_possible(&path, self.dsd_mode)
        {
            format!("正在打包 DoP… ({name})")
        } else if is_dsd {
            format!("DSD→PCM 转换中… ({name})")
        } else if needs_transcode {
            format!("正在转码 {name}…（首次播放会生成缓存）")
        } else {
            format!("decoding {name}…")
        };

        if self.try_direct_dsd(&path, &name, is_dsd) {
            return;
        }

        // 1-bit released the device. PCM fallback has to open it again,
        // and a bit-perfect request uses exclusive so the DAC is not left silent.
        if dop_later && !self.output_open {
            self.shared_needs_reopen = true;
        }
        if self.shared_needs_reopen {
            self.shared_needs_reopen = false;
            self.snap.lock().status = "DoP 失败，正在打开 PCM 输出…".into();
            match open_for_pcm(
                &self.output_worker,
                &self.buffer,
                &self.snap,
                &mut self.pcm_sr,
                &mut self.output_open,
                &mut self.pcm_exclusive,
                self.preferred_output.as_deref(),
                self.prefer_exclusive || self.dsd_mode.wants_bitperfect(),
                if cfg!(target_os = "macos") {
                    native_rate
                } else {
                    0
                },
                self.follow_source_rate,
                self.max_output_rate,
                &mut self.mac_open_request,
            ) {
                Ok(reason) => exclusive_fallback = reason,
                Err(()) => return,
            }
            self.target_sr = self.pcm_sr;
        }

        if is_dsd {
            // DSD→PCM runs on this thread; tell the user why the
            // click seems to hang. First play of a 5.1 SACD track
            // decodes the whole track, later plays hit the WAV cache.
            self.snap.lock().status =
                "正在把 DSD 解码为 PCM（多声道会下混成立体声；首次较慢，之后走缓存）…".into();
            elog(&format!("DSD→PCM decode begin {name}"));
            let decode_started = Instant::now();
            let decoded = decoder::decode_file(&path, self.pcm_sr);
            elog(&format!(
                "DSD→PCM decode done {:.1}s",
                decode_started.elapsed().as_secs_f64()
            ));
            if let Ok(d) = &decoded {
                // Loudness of the decoded audio, so a silent stream can
                // be told apart from a device that got no audio.
                let peak = d
                    .samples
                    .iter()
                    .take(self.pcm_sr as usize * 2)
                    .fold(0.0f32, |m, v| m.max(v.abs()));
                elog(&format!(
                    "PCM fallback peak(first second)={peak:.4} sr={}",
                    self.pcm_sr
                ));
            }
            match decoded {
                Ok(decoded) => {
                    self.duration = decoded.duration_secs;
                    self.current_path = Some(path.clone());
                    self.target_sr = self.pcm_sr;
                    self.dsd_direct = false;
                    self.decoded_sr = self.pcm_sr;
                    self.auto_start = true;
                    self.refresh_direct();
                    if self.direct_out && !self.buffer.lock().direct {
                        elog("direct requested but not applied (needs exclusive PCM)");
                    }
                    {
                        let mut b = self.buffer.lock();
                        b.samples = decoded.samples;
                        b.base_frames = 0;
                        b.input_done = true;
                        b.cursor = 0;
                        b.playing = true;
                        b.finished = false;
                        b.rate_frac = 0.0;
                        b.reset_fx();
                    }
                    publish_started(
                        &self.snap,
                        &path,
                        self.duration,
                        self.pcm_sr,
                        self.pcm_exclusive,
                        self.prefer_exclusive,
                        exclusive_fallback.as_deref(),
                        self.mode,
                    );
                    elog(&format!(
                        "playing ok dur={:.2}s sr={}",
                        self.duration, self.pcm_sr
                    ));
                }
                Err(e) => publish_decode_error(&self.snap, &e),
            }
        } else {
            match decoder::PcmStream::open(&path, self.pcm_sr) {
                Ok(stream) => {
                    self.duration = stream.duration_secs();
                    if self.duration <= 0.0 {
                        self.duration = 1.0;
                    }
                    self.current_path = Some(path.clone());
                    self.target_sr = self.pcm_sr;
                    self.dsd_direct = false;
                    self.decoded_sr = self.pcm_sr;
                    self.current_decode = Some(stream);
                    self.auto_start = true;
                    self.refresh_direct();
                    if self.direct_out && !self.buffer.lock().direct {
                        elog("direct requested but not applied (needs exclusive PCM)");
                    }
                    {
                        let mut b = self.buffer.lock();
                        b.samples.clear();
                        b.base_frames = 0;
                        b.input_done = false;
                        b.cursor = 0;
                        b.playing = false;
                        b.finished = false;
                        b.rate_frac = 0.0;
                        b.reset_fx();
                    }
                    {
                        let mut s = self.snap.lock();
                        s.path = Some(path.clone());
                        s.duration_secs = self.duration;
                        s.sample_rate = self.pcm_sr;
                        s.error = None;
                        s.dsd_direct = false;
                        s.finished = false;
                        s.playing = false;
                        s.status = format!("decoding {name}…");
                        s.mode = self.mode;
                        clear_viz(&mut s);
                    }
                    for _ in 0..8 {
                        pump_pcm(
                            &mut self.current_decode,
                            &self.buffer,
                            self.pcm_sr,
                            self.auto_start,
                            &mut self.seek_need,
                            self.view_secs,
                            self.view_start,
                        );
                        if self.buffer.lock().playing || self.current_decode.is_none() {
                            break;
                        }
                    }
                    if self.duration < 1.0 {
                        let frames = self.buffer.lock().samples.len() / 2;
                        let heard = frames as f64 / self.pcm_sr.max(1) as f64;
                        if heard > self.duration {
                            self.duration = heard;
                        }
                    }
                    let playing_now = self.buffer.lock().playing;
                    if playing_now {
                        let mut s = self.snap.lock();
                        s.playing = true;
                        s.status = pcm_play_status(
                            self.pcm_exclusive,
                            self.prefer_exclusive,
                            self.pcm_sr,
                            exclusive_fallback.as_deref(),
                        );
                    }
                    elog(&format!(
                        "playing head dur={:.2}s sr={} started={playing_now}",
                        self.duration, self.pcm_sr
                    ));
                }
                Err(e) => publish_decode_error(&self.snap, &e),
            }
        }
    }

    fn try_asio_handoff(&mut self, path: &std::path::Path) -> bool {
        let same_rate_native = self.dsd_mode == DsdOutputMode::AsioNative
            && (super::dsd::is_dsd_file(path) || super::dsd::parse_sacd_path(path).is_some());
        if same_rate_native {
            if let Some(sess) = self.native_dsd.as_mut() {
                // A second LoadAndPlay of the track that just
                // started used to cut the live stream (cursor
                // rewind) and the PHA-3 hashed for a few seconds.
                if self.current_path.as_deref() == Some(path)
                    && sess.alive()
                    && sess.position_secs() < 3.0
                {
                    elog("ASIO native duplicate start skipped");
                    return true;
                }
                match sess.handoff(path) {
                    Ok(()) => {
                        let rate = sess.dsd_rate;
                        self.duration = sess.duration_secs;
                        self.current_path = Some(path.to_path_buf());
                        self.target_sr = rate;
                        self.dsd_direct = true;
                        self.dop_running.store(false, Ordering::SeqCst);
                        self.casting = None;
                        self.current_decode = None;
                        self.seek_need = None;
                        self.page_shown = None;
                        self.page_complete = false;
                        self.auto_start = false;
                        self.prime_rx = None;
                        self.primed_next = None;
                        self.prime_wait = None;
                        self.buffer.lock().playing = false;
                        let name = path
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        elog(&format!(
                            "playing ok ASIO native handoff sr={rate} dur={:.2}s {name}",
                            self.duration
                        ));
                        let mut s = self.snap.lock();
                        s.path = Some(path.to_path_buf());
                        s.duration_secs = self.duration;
                        s.position_secs = 0.0;
                        s.sample_rate = rate;
                        s.error = None;
                        s.dsd_direct = true;
                        s.exclusive = true;
                        s.finished = false;
                        s.playing = true;
                        s.status = format!("ASIO native DSD{} · 1-bit", rate / 44100);
                        s.mode = self.mode;
                        s.waveform.clear();
                        s.spectrogram = SpecGram::empty();
                        s.pitch = PitchContour::empty();
                        s.live_spectrogram = SpecGram::empty();
                        s.live_pitch = PitchContour::empty();
                        drop(s);
                        self.refresh_direct();
                        return true;
                    }
                    Err(e) => {
                        elog(&format!("ASIO native handoff miss: {e:#}"));
                    }
                }
            }
        }
        false
    }

    fn try_cast_load(&mut self, path: &std::path::Path) -> bool {
        if let Some(target) = self.cast_target.clone() {
            if let Some(reason) = crate::cast::local_only_reason(path) {
                self.snap.lock().status = reason.into();
            } else {
                self.output_worker.close_timeout(Duration::from_secs(2));
                self.output_open = false;
                self.pcm_exclusive = false;
                self.dop_running.store(false, Ordering::SeqCst);
                match crate::cast::start(&target, path) {
                    Ok(session) => {
                        let label = session.label().to_string();
                        self.duration = 0.0;
                        self.current_path = Some(path.to_path_buf());
                        self.dsd_direct = false;
                        self.shared_needs_reopen = false;
                        let mut s = self.snap.lock();
                        s.path = Some(path.to_path_buf());
                        s.duration_secs = 0.0;
                        s.position_secs = 0.0;
                        s.sample_rate = 0;
                        s.error = None;
                        s.dsd_direct = false;
                        s.exclusive = false;
                        s.finished = false;
                        s.playing = true;
                        s.status = format!("正在推送到 {label}");
                        s.mode = self.mode;
                        s.waveform.clear();
                        s.spectrogram = SpecGram::empty();
                        s.pitch = PitchContour::empty();
                        s.live_spectrogram = SpecGram::empty();
                        s.live_pitch = PitchContour::empty();
                        s.live_wave.clear();
                        self.casting = Some(session);
                        return true;
                    }
                    Err(e) => {
                        self.shared_needs_reopen = true;
                        self.snap.lock().status = format!("推送失败（{e:#}），改在本机播放…");
                    }
                }
            }
        }
        false
    }

    fn try_direct_dsd(&mut self, path: &std::path::Path, name: &str, is_dsd: bool) -> bool {
        // ASIO native only when this binary linked the Steinberg shim.
        // The everyday zip has no host; it must not call the stub or
        // enumerate drivers before DoP.
        if self.dsd_mode == DsdOutputMode::AsioNative
            && is_dsd
            && super::asio_dsd::native_dsd_available()
        {
            self.output_worker.close_timeout(Duration::from_secs(2));
            self.output_open = false;
            self.pcm_exclusive = false;
            self.shared_needs_reopen = true;
            self.snap.lock().status = format!("正在准备 ASIO 1-bit… ({name})");
            elog(&format!("ASIO native load begin {name}"));
            let hint = {
                if self.asio_driver_cache.is_none() {
                    self.asio_driver_cache = Some(dsd_out::list_asio_drivers());
                }
                let drivers = self.asio_driver_cache.as_deref().unwrap_or(&[]);
                super::asio_dsd::prefer_sony_driver(drivers).map(|s| s.to_string())
            };
            let mut asio_started = None;
            let mut asio_err = None;
            for attempt in 0..2 {
                match super::asio_dsd::try_start_native_dsd(
                    path,
                    hint.as_deref(),
                    self.preferred_output.as_deref(),
                    attempt == 1,
                ) {
                    Ok(session) => {
                        asio_started = Some(session);
                        break;
                    }
                    Err(e) => {
                        elog(&format!("ASIO native failed: {e:#}"));
                        asio_err = Some(e);
                        if attempt == 0 {
                            elog("ASIO native retry");
                            thread::sleep(Duration::from_millis(300));
                        }
                    }
                }
            }
            match asio_started {
                Some(session) => {
                    self.output_worker.close_timeout(Duration::from_secs(2));
                    self.output_open = false;
                    self.duration = session.duration_secs;
                    self.current_path = Some(path.to_path_buf());
                    self.target_sr = session.dsd_rate;
                    self.dsd_direct = true;
                    self.shared_needs_reopen = true;
                    let mut s = self.snap.lock();
                    s.path = Some(path.to_path_buf());
                    s.duration_secs = self.duration;
                    s.sample_rate = session.dsd_rate;
                    s.error = None;
                    s.dsd_direct = true;
                    s.exclusive = true;
                    s.finished = false;
                    s.playing = true;
                    s.status = format!("ASIO native DSD{} · 1-bit", session.dsd_rate / 44100);
                    elog(&format!(
                        "playing ok ASIO native sr={} dur={:.2}s",
                        session.dsd_rate, self.duration
                    ));
                    s.waveform.clear();
                    s.spectrogram = SpecGram::empty();
                    s.pitch = PitchContour::empty();
                    s.live_spectrogram = SpecGram::empty();
                    s.live_pitch = PitchContour::empty();
                    self.native_dsd = Some(session);
                    self.asio_closed_logged = false;
                    self.refresh_direct();
                    return true;
                }
                None => {
                    let e = asio_err
                        .map(|err| format!("{err:#}"))
                        .unwrap_or_else(|| "unknown".into());
                    self.snap.lock().status = format!("ASIO native unavailable ({e}); trying DoP…");
                }
            }
        }

        // DoP for stereo DSF/DFF and for stereo/mono SACD ISO.
        // Everyday builds have no ASIO host, so a saved ASIO mode plays
        // stereo ISO as DoP 1-bit over WASAPI exclusive.
        let dop_try = if is_dsd && self.dsd_mode.wants_bitperfect() {
            if !super::asio_dsd::native_dsd_available()
                && self.dsd_mode == DsdOutputMode::AsioNative
            {
                elog("ASIO native not in this build; DoP 1-bit");
            }
            elog(&format!("DoP pack begin {name}"));
            dsd_out::try_load_dop(path, self.dsd_mode)
        } else {
            Ok(None)
        };
        let used_dop = match dop_try {
            Ok(Some(dop)) => {
                #[cfg(windows)]
                {
                    // Release shared/exclusive PCM before DoP Initialize.
                    self.output_worker.close_timeout(Duration::from_secs(2));
                    self.output_open = false;
                    self.pcm_exclusive = false;
                    self.dop_running.store(true, Ordering::SeqCst);
                    match super::wasapi::start_exclusive_dop_render(
                        self.dop_buf.clone(),
                        self.dop_running.clone(),
                        dop.sample_rate,
                        self.preferred_output.as_deref(),
                    ) {
                        Ok((msg, dev, join)) => {
                            self.dop_join = Some(join);
                            {
                                let mut d = self.dop_buf.lock();
                                d.samples = dop.samples;
                                d.cursor = 0;
                                d.playing = true;
                                d.finished = false;
                                d.failed = None;
                            }
                            self.duration = dop.duration_secs;
                            self.current_path = Some(path.to_path_buf());
                            self.target_sr = dop.sample_rate;
                            self.dsd_direct = true;
                            self.shared_needs_reopen = true;
                            let mut s = self.snap.lock();
                            s.path = Some(path.to_path_buf());
                            s.duration_secs = self.duration;
                            s.sample_rate = dop.sample_rate;
                            s.error = None;
                            s.dsd_direct = true;
                            s.exclusive = true;
                            s.finished = false;
                            s.playing = true;
                            s.device_name = dev;
                            s.status = format!("{msg} · DSD{} DoP", dop.dsd_rate / 44100);
                            elog(&format!(
                                "playing ok DoP sr={} dur={:.2}s",
                                dop.sample_rate, dop.duration_secs
                            ));
                            s.mode = self.mode;
                            s.waveform.clear();
                            s.spectrogram = SpecGram::empty();
                            s.pitch = PitchContour::empty();
                            s.live_spectrogram = SpecGram::empty();
                            s.live_pitch = PitchContour::empty();
                            drop(s);
                            self.refresh_direct();
                            true
                        }
                        Err(e) => {
                            self.dop_running.store(false, Ordering::SeqCst);
                            self.shared_needs_reopen = true;
                            elog(&format!("DoP unavailable {e:#}"));
                            self.snap.lock().status =
                                format!("DoP unavailable ({e:#}); falling back to PCM…");
                            false
                        }
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = dop;
                    false
                }
            }
            Ok(None) => false,
            Err(e) => {
                elog(&format!("DoP load failed {e:#}"));
                self.snap.lock().status = format!("DoP load failed ({e:#}); falling back to PCM…");
                false
            }
        };

        used_dop
    }

    fn publish_playback(&mut self) -> bool {
        {
            if let Some(sess) = self.casting.as_mut() {
                if self.tick.is_multiple_of(60) {
                    sess.poll();
                }
                let pos = sess.position();
                let dur = sess.duration();
                let paused = sess.paused();
                let label = sess.label().to_string();
                if dur > 0.0 {
                    self.duration = dur;
                }
                let mut s = self.snap.lock();
                s.playing = !paused;
                s.finished = false;
                s.position_secs = pos;
                s.duration_secs = self.duration;
                s.path = self.current_path.clone();
                s.dsd_direct = false;
                s.exclusive = false;
                s.gapless_armed = false;
                s.peak_l = 0.0;
                s.peak_r = 0.0;
                s.rms_l = 0.0;
                s.rms_r = 0.0;
                s.mode = self.mode;
                if s.status.is_empty() {
                    s.status = format!("正在推送到 {label}");
                }
            } else if let Some(ref mut sess) = self.native_dsd {
                sess.poll_prime();
                sess.poll_reset();
                sess.poll_health();
                let device_closed = !sess.alive();
                let pos_raw = sess.position_secs();
                // End when the DAC has read every submitted byte. The wall
                // clock reaches the TOC while a disc stall still owes audio,
                // and cutting there chops the song.
                let track_ended = sess.playback_done() && pos_raw > 0.5;
                if !track_ended && self.duration > 0.0 && pos_raw > self.duration {
                    self.duration = pos_raw;
                }
                let pos = pos_raw.min(self.duration.max(0.0));
                let (ml, mr) = sess.meter_levels();
                let wave_pts = if self.wave_saved {
                    None
                } else {
                    sess.wave_points()
                };
                let wave_done = sess.wave_complete();
                let buffering = sess.is_buffering();
                let underrun = sess.underrun_active();
                let paused = sess.is_paused();
                let rate = sess.dsd_rate;
                let mut s = self.snap.lock();
                if let Some(pts) = wave_pts.as_ref() {
                    if !pts.is_empty() {
                        s.waveform = wave_bins_from_points(pts);
                    }
                }
                s.playing = !device_closed && !track_ended && !paused;
                // A closed driver is not the end of the track: finishing would
                // skip to the next song before the user can reconnect.
                s.finished = track_ended && !device_closed;
                s.position_secs = pos;
                s.duration_secs = self.duration;
                s.path = self.current_path.clone();
                s.peak_l = ml.max(s.peak_l * 0.85);
                s.peak_r = mr.max(s.peak_r * 0.85);
                s.rms_l = ml;
                s.rms_r = mr;
                s.mode = self.mode;
                s.dsd_direct = true;
                s.gapless_armed = false;
                s.live_wave.clear();
                s.live_spectrogram = SpecGram::empty();
                s.live_pitch = PitchContour::empty();
                s.live_spectrum.clear();
                if device_closed {
                    s.status = "音频设备已断开".into();
                    s.error = Some("ASIO 设备已断开 — 点播放即可重连".into());
                } else if track_ended {
                    s.status = "finished".into();
                } else if buffering {
                    s.status = "正在缓冲…".into();
                } else if underrun {
                    s.status = "ASIO 欠载，已补静音".into();
                } else if !paused && (s.status == "正在缓冲…" || s.status == "ASIO 欠载，已补静音")
                {
                    s.status = format!("ASIO native DSD{} · 1-bit", rate / 44100);
                }
                drop(s);
                if device_closed && !self.asio_closed_logged {
                    // Keep the dead session so the next tick does not fall
                    // through to the PCM path and overwrite the disconnect.
                    elog("ASIO native device closed");
                    self.asio_closed_logged = true;
                } else if !device_closed {
                    self.asio_closed_logged = false;
                }
                if !self.wave_saved && wave_done {
                    if let (Some(path), Some(pts)) = (self.current_path.as_ref(), wave_pts.as_ref())
                    {
                        super::asio_dsd::save_wave_cache(path, 512, pts);
                        self.wave_saved = true;
                    }
                }
            } else if self.dsd_direct {
                let (pos, playing, finished, failed, levels) = {
                    let d = self.dop_buf.lock();
                    let pos = (d.cursor as f64 / 2.0) / self.target_sr.max(1) as f64;
                    let levels = d.levels(self.target_sr);
                    (pos, d.playing, d.finished, d.failed.clone(), levels)
                };
                if let Some(ref err) = failed {
                    if !self.dop_fault_logged {
                        elog(&format!("DoP stream ended: {err}"));
                        self.dop_fault_logged = true;
                    }
                }
                let mut s = self.snap.lock();
                s.playing = playing && failed.is_none();
                s.finished = finished;
                s.position_secs = pos;
                s.duration_secs = self.duration;
                s.path = self.current_path.clone();
                s.peak_l = levels.0.max(s.peak_l * 0.85);
                s.peak_r = levels.1.max(s.peak_r * 0.85);
                s.rms_l = levels.0;
                s.rms_r = levels.1;
                s.mode = self.mode;
                s.dsd_direct = true;
                s.live_wave.clear();
                s.live_spectrogram = SpecGram::empty();
                s.live_pitch = PitchContour::empty();
                s.live_spectrum.clear();
                if let Some(err) = failed {
                    s.error = Some(err);
                    s.status = "DoP 中断".into();
                } else if finished {
                    s.status = "finished".into();
                }
            } else {
                // Collect a finished head (or a full DSD convert) without blocking.
                if let Some((path_pending, rx)) = self.prime_rx.take() {
                    match rx.try_recv() {
                        Ok(Ok(ready)) => {
                            self.primed_next = Some(ready);
                            elog("prime ready");
                        }
                        Ok(Err(e)) => {
                            elog(&format!("prime failed: {e}"));
                            self.primed_next = None;
                        }
                        Err(crossbeam_channel::TryRecvError::Empty) => {
                            self.prime_rx = Some((path_pending, rx));
                        }
                        Err(crossbeam_channel::TryRecvError::Disconnected) => {
                            elog("prime worker disconnected");
                            self.primed_next = None;
                        }
                    }
                }

                // IMPORTANT: parking_lot::Mutex is not reentrant. Never lock `buffer`
                // twice in the same scope — that deadlocks the engine on the first
                // idle tick (finished == false), so LoadAndPlay sits forever in the queue.
                let finished_now = self.buffer.lock().finished;
                if finished_now {
                    if let Some(ready) = self.primed_next.take() {
                        if (self.pcm_exclusive
                            || (cfg!(target_os = "macos") && self.follow_source_rate))
                            && ready.sample_rate != self.pcm_sr
                        {
                            let want = ready.sample_rate;
                            if open_for_pcm(
                                &self.output_worker,
                                &self.buffer,
                                &self.snap,
                                &mut self.pcm_sr,
                                &mut self.output_open,
                                &mut self.pcm_exclusive,
                                self.preferred_output.as_deref(),
                                self.prefer_exclusive,
                                want,
                                self.follow_source_rate,
                                self.max_output_rate,
                                &mut self.mac_open_request,
                            )
                            .is_err()
                            {
                                elog("gapless exclusive reopen failed");
                                return false;
                            }
                        }
                        let path = ready.path.clone();
                        if ready.sample_rate == self.pcm_sr {
                            self.duration = ready.duration_secs.max(0.001);
                            self.current_decode = ready.stream;
                            self.current_path = Some(path.clone());
                            self.target_sr = self.pcm_sr;
                            self.dsd_direct = false;
                            self.decoded_sr = ready.sample_rate;
                            self.refresh_direct();
                            {
                                let mut b = self.buffer.lock();
                                b.samples = ready.samples;
                                b.base_frames = 0;
                                b.input_done = self.current_decode.is_none();
                                b.cursor = 0;
                                b.playing = true;
                                b.finished = false;
                                b.reset_fx();
                                b.rate_frac = 0.0;
                            }
                        } else {
                            match decoder::PcmStream::open(&path, self.pcm_sr) {
                                Ok(stream) => {
                                    self.duration = stream.duration_secs().max(0.001);
                                    self.current_decode = Some(stream);
                                    self.current_path = Some(path.clone());
                                    self.target_sr = self.pcm_sr;
                                    self.dsd_direct = false;
                                    self.decoded_sr = self.pcm_sr;
                                    self.refresh_direct();
                                    let mut b = self.buffer.lock();
                                    b.samples.clear();
                                    b.base_frames = 0;
                                    b.input_done = false;
                                    b.cursor = 0;
                                    b.playing = false;
                                    b.finished = false;
                                    b.reset_fx();
                                }
                                Err(e) => {
                                    elog(&format!("gapless redecode: {e:#}"));
                                    // The next track never replaced the buffer.
                                    // Leave current_path on the samples still
                                    // held, mark those samples as no longer
                                    // matching the open rate, and keep direct
                                    // off until a later successful decode.
                                    self.decoded_sr = 0;
                                    self.buffer.lock().direct = false;
                                    return false;
                                }
                            }
                            for _ in 0..8 {
                                pump_pcm(
                                    &mut self.current_decode,
                                    &self.buffer,
                                    self.pcm_sr,
                                    true,
                                    &mut self.seek_need,
                                    self.view_secs,
                                    self.view_start,
                                );
                                if self.buffer.lock().playing || self.current_decode.is_none() {
                                    break;
                                }
                            }
                        }
                        self.auto_start = true;
                        self.page_shown = None;
                        self.page_complete = false;
                        self.seek_need = None;
                        let mut s = self.snap.lock();
                        s.path = Some(path);
                        s.duration_secs = self.duration;
                        s.sample_rate = self.pcm_sr;
                        s.error = None;
                        s.dsd_direct = false;
                        s.finished = false;
                        s.playing = self.buffer.lock().playing;
                        s.gapless_armed = false;
                        s.status = if self.pcm_exclusive {
                            pcm_play_status(true, true, self.pcm_sr, None)
                        } else {
                            "playing · gapless".into()
                        };
                        s.mode = self.mode;
                        clear_viz(&mut s);
                        return false;
                    }
                }
                // Meters and the short spectrum only. The 4 s page is built separately.
                let (
                    playing_now,
                    finished_ui,
                    pos,
                    rate_now,
                    pitch_now,
                    peak_l,
                    peak_r,
                    rms_l,
                    rms_r,
                    mono_short,
                ) = {
                    let b = self.buffer.lock();
                    let pos =
                        ((b.base_frames + b.cursor / 2) as f64) / self.target_sr.max(1) as f64;
                    self.live_spec_tick = self.live_spec_tick.wrapping_add(1);
                    let mono_short = if b.playing
                        && !b.samples.is_empty()
                        && self.live_spec_tick.is_multiple_of(2)
                    {
                        Some(
                            extract_live_mono(
                                &b.samples,
                                b.cursor,
                                self.target_sr,
                                spectrogram::LIVE_SPECTRUM_SECS,
                            )
                            .0,
                        )
                    } else {
                        None
                    };
                    (
                        b.playing,
                        b.finished,
                        pos,
                        b.playback_rate,
                        b.pitch_semitones,
                        b.dsp.peak_l,
                        b.dsp.peak_r,
                        b.dsp.rms_l,
                        b.dsp.rms_r,
                        mono_short,
                    )
                };
                if let Some(mono) = mono_short {
                    let bars = spectrogram::spectrum_bars_from_mono(&mono, 96);
                    smooth_bars(&mut self.live_spectrum_cache, &bars);
                }
                let live_spectrum = self.live_spectrum_cache.clone();
                let mut s = self.snap.lock();
                s.playing = playing_now;
                s.finished = finished_ui;
                s.position_secs = pos;
                s.duration_secs = self.duration;
                s.path = self.current_path.clone();
                s.playback_rate = rate_now;
                s.pitch_semitones = pitch_now;
                if playing_now {
                    s.peak_l = peak_l;
                    s.peak_r = peak_r;
                    s.rms_l = rms_l;
                    s.rms_r = rms_r;
                } else {
                    s.peak_l = 0.0;
                    s.peak_r = 0.0;
                    s.rms_l = 0.0;
                    s.rms_r = 0.0;
                }
                let prime_pending = self.prime_rx.is_some() || self.prime_wait.is_some();
                s.mode = self.mode;
                s.dsd_direct = false;
                s.live_spectrum = live_spectrum;
                // Armed while a head is ready, decoding, or waiting for spare CPU.
                s.gapless_armed = self.primed_next.is_some() || prime_pending;
                if finished_ui {
                    if self.primed_next.is_some() {
                        s.finished = false;
                        s.status = "gapless…".into();
                    } else if prime_pending {
                        s.finished = false;
                        s.status = "下一曲转换中…".into();
                    } else {
                        s.status = "finished".into();
                    }
                } else if prime_pending && playing_now {
                    // Soft status while pre-converting the next DSF during playback.
                    if s.status == "playing" || s.status.starts_with("playing ·") {
                        s.status = "playing · 预转换下一曲…".into();
                    }
                }
                if let Some(err) = self.buffer.lock().stream_error.clone() {
                    if finished_ui {
                        if err.starts_with(decoder::TRUNCATED_PREFIX) {
                            // The file itself is short; playing it again ends
                            // at the same place.
                            s.error = Some(err);
                            s.status = "播放结束（文件不完整）".into();
                        } else {
                            s.error = Some(format!("播放中断：{err} — 点播放可重试"));
                            s.status = "播放中断（读取错误）".into();
                        }
                    }
                }
            }
        }
        true
    }
}

fn engine_loop(rx: Receiver<EngineCommand>, snap: Arc<Mutex<PlayerSnapshot>>) {
    EngineLoop::new(snap).run(rx);
}

fn clear_viz(s: &mut PlayerSnapshot) {
    s.waveform.clear();
    s.spectrogram = SpecGram::empty();
    s.pitch = PitchContour::empty();
    s.live_wave.clear();
    s.live_spectrogram = SpecGram::empty();
    s.live_pitch = PitchContour::empty();
    s.live_spectrum.clear();
    s.live_window_start = 0.0;
    s.live_window_secs = 0.0;
}

fn publish_started(
    snap: &Arc<Mutex<PlayerSnapshot>>,
    path: &std::path::Path,
    duration: f64,
    pcm_sr: u32,
    pcm_exclusive: bool,
    prefer_exclusive: bool,
    fallback: Option<&str>,
    mode: PlaybackMode,
) {
    let mut s = snap.lock();
    s.path = Some(path.to_path_buf());
    s.duration_secs = duration;
    s.sample_rate = pcm_sr;
    s.error = None;
    s.dsd_direct = false;
    s.finished = false;
    s.playing = true;
    s.status = pcm_play_status(pcm_exclusive, prefer_exclusive, pcm_sr, fallback);
    s.mode = mode;
    clear_viz(&mut s);
}

fn publish_decode_error(snap: &Arc<Mutex<PlayerSnapshot>>, err: &anyhow::Error) {
    elog(&format!("decode error: {err:#}"));
    let mut s = snap.lock();
    s.error = Some(format!("{err:#}"));
    s.status = "decode error".into();
    s.dsd_direct = false;
    clear_viz(&mut s);
}

fn smooth_bars(prev: &mut Vec<f32>, next: &[f32]) {
    if prev.len() != next.len() {
        *prev = next.to_vec();
        return;
    }
    for (p, n) in prev.iter_mut().zip(next) {
        let a = if *n >= *p { 0.55 } else { 0.18 };
        *p += (*n - *p) * a;
    }
}

fn pump_pcm(
    decode: &mut Option<decoder::PcmStream>,
    buffer: &Arc<Mutex<SharedBuffer>>,
    sr: u32,
    auto_start: bool,
    seek_need: &mut Option<usize>,
    view_secs: f64,
    view_start: Option<f64>,
) {
    let Some(stream) = decode.as_mut() else {
        return;
    };
    {
        let mut b = buffer.lock();
        if b.samples.is_empty() {
            b.stream_error = None;
        }
    }
    let sr_f = sr.max(1) as f64;
    let (decoded_frames, cursor_frames) = {
        let b = buffer.lock();
        (b.samples.len() / 2, b.cursor / 2)
    };
    let ahead = decoded_frames.saturating_sub(cursor_frames) as f64 / sr_f;
    let pos = cursor_frames as f64 / sr_f;
    let ahead_need = if let Some(start) = view_start {
        PCM_AHEAD_SECS
            .max(view_secs)
            .max(start + view_secs - pos + 0.5)
    } else {
        PCM_AHEAD_SECS.max(view_secs)
    };
    let budget = if seek_need.is_some() || ahead < 2.0 {
        48_000usize
    } else if ahead < ahead_need {
        16_384
    } else {
        0
    };
    let mut failed = false;
    let mut left = budget;
    while left > 0 && !stream.is_eof() {
        let n = left.min(8192);
        match stream.pull(n) {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) => {
                left = left.saturating_sub(chunk.len() / 2);
                buffer.lock().samples.extend_from_slice(&chunk);
            }
            Err(e) => {
                elog(&format!("stream decode: {e:#}"));
                failed = true;
                break;
            }
        }
    }
    let eof = failed || stream.is_eof();
    if eof {
        if let Some(err) = stream.error.clone() {
            elog(&format!("stream ended early: {err}"));
            buffer.lock().stream_error = Some(err);
        }
    }
    if eof {
        *decode = None;
    }
    let mut b = buffer.lock();
    if eof {
        b.input_done = true;
    }
    // Bound memory on long high-rate tracks.
    let keep_secs = if let Some(start) = view_start {
        let pos = (b.cursor / 2) as f64 / sr_f;
        8.0_f64.max(view_secs).max(pos - start + 0.5)
    } else {
        8.0_f64.max(view_secs)
    };
    super::output::trim_consumed(&mut b, sr_f, keep_secs);
    if let Some(idx) = *seek_need {
        let idx_rel = idx.saturating_sub(b.base_frames * 2);
        if b.samples.len() > idx_rel || b.input_done {
            let max_c = b.samples.len().saturating_sub(2);
            b.cursor = idx_rel.min(max_c);
            b.finished = false;
            b.rate_frac = 0.0;
            b.reset_fx();
            *seek_need = None;
            if auto_start && !b.samples.is_empty() {
                b.playing = true;
            }
        }
    } else if auto_start && !b.playing && !b.finished {
        let frames = b.samples.len() / 2;
        let enough = frames as f64 >= PCM_HEAD_SECS * sr_f || b.input_done;
        if enough && frames > 0 {
            b.playing = true;
        }
    }
}

fn maybe_start_prime(
    prime_wait: &mut Option<PathBuf>,
    prime_rx: &mut PrimeWait,
    buffer: &Arc<Mutex<SharedBuffer>>,
    current_decode: &Option<decoder::PcmStream>,
    duration: f64,
    prefer_exclusive: bool,
    pcm_exclusive: bool,
    pcm_sr: u32,
    preferred_output: Option<&str>,
    follow_source_rate: bool,
    max_output_rate: u32,
    mac_open_request: u32,
) {
    if prime_rx.is_some() || prime_wait.is_none() {
        return;
    }
    let (ahead, pos) = {
        let b = buffer.lock();
        let sr = pcm_sr.max(1) as f64;
        let decoded = b.samples.len() as f64 / 2.0 / sr;
        let played = b.cursor as f64 / 2.0 / sr;
        (decoded - played, played)
    };
    let remaining = (duration - pos).max(0.0);
    let idle = current_decode.is_none();
    if !(idle || ahead >= PCM_AHEAD_SECS || remaining < 6.0) {
        return;
    }
    let Some(path) = prime_wait.take() else {
        return;
    };
    let native = if cfg!(target_os = "macos") {
        let is_dsd = super::dsd::is_dsd_file(&path) || super::dsd::parse_sacd_path(&path).is_some();
        mac_native_rate(Some(&path), is_dsd)
    } else {
        decoder::probe_info(&path)
            .map(|info| info.sample_rate)
            .unwrap_or(0)
    };
    let sr = if cfg!(target_os = "macos") && follow_source_rate {
        let requested = mac_requested_rate(follow_source_rate, max_output_rate, native);
        let want = if requested > 0 {
            super::output::effective_mac_rate(preferred_output, requested, max_output_rate)
        } else {
            0
        };
        if want > 0 && want == mac_open_request {
            // Same request as the open stream. Prime at the rate that actually
            // opened, so a device fallback still gapless-swaps.
            pcm_sr.max(1)
        } else if want > 0 {
            want
        } else {
            pcm_sr.max(1)
        }
    } else {
        super::exclusive_plan::prime_target_rate(prefer_exclusive, pcm_exclusive, pcm_sr, native)
    };
    let (tx, rx) = unbounded();
    let path_bg = path.clone();
    thread::Builder::new()
        .name("hifi-prime".into())
        .spawn(move || {
            let _ = tx.send(prime_track(path_bg, sr));
        })
        .ok();
    *prime_rx = Some((path, rx));
}

fn prime_track(path: PathBuf, sr: u32) -> Result<ReadyTrack, String> {
    let heavy = super::dsd::is_dsd_file(&path) || super::dsd::parse_sacd_path(&path).is_some();
    if heavy {
        let decoded = decoder::decode_file(&path, sr).map_err(|e| format!("{e:#}"))?;
        return Ok(ReadyTrack {
            path,
            sample_rate: decoded.sample_rate,
            duration_secs: decoded.duration_secs,
            samples: decoded.samples,
            stream: None,
        });
    }
    let mut stream = decoder::PcmStream::open(&path, sr).map_err(|e| format!("{e:#}"))?;
    let rate = stream.sample_rate();
    let duration_secs = stream.duration_secs();
    let want = ((2.0 * rate as f64).round() as usize).max(1);
    let mut samples = Vec::new();
    while !stream.is_eof() && samples.len() / 2 < want {
        let chunk = stream.pull(8192).map_err(|e| format!("{e:#}"))?;
        if chunk.is_empty() {
            break;
        }
        samples.extend_from_slice(&chunk);
    }
    let stream = if stream.is_eof() { None } else { Some(stream) };
    Ok(ReadyTrack {
        path,
        samples,
        sample_rate: rate,
        duration_secs,
        stream,
    })
}

fn publish_page(
    buffer: &Arc<Mutex<SharedBuffer>>,
    snap: &Arc<Mutex<PlayerSnapshot>>,
    sr: u32,
    duration: f64,
    view_secs: f64,
    view_start: Option<f64>,
    shown: &mut Option<(u64, usize)>,
    complete: &mut bool,
    pitch_params: &PitchParams,
) {
    if sr == 0 || duration <= 0.0 {
        return;
    }
    let (page, page_start, page_secs, start_f, base_frames, take_frames, have_end) = {
        let b = buffer.lock();
        let frames = b.samples.len() / 2;
        if frames == 0 {
            return;
        }
        let pos = ((b.base_frames + b.cursor / 2) as f64) / sr as f64;
        let page_len = view_secs.clamp(VIEW_SECS_MIN, VIEW_SECS_MAX);
        let (page, page_start) = if let Some(start) = view_start {
            let start = start.clamp(0.0, (duration - 0.05).max(0.0));
            ((start * 1000.0).round() as u64, start)
        } else {
            let page = if pos <= 0.0 {
                0
            } else {
                (pos / page_len) as u64
            };
            (page, page as f64 * page_len)
        };
        let page_end = (page_start + page_len).min(duration.max(page_start + 0.05));
        let start_f_abs = (page_start * sr as f64) as usize;
        if start_f_abs < b.base_frames {
            // The page slipped out of the retained window; wait for the next one.
            return;
        }
        let start_f = start_f_abs - b.base_frames;
        let end_f = ((page_end * sr as f64) as usize)
            .saturating_sub(b.base_frames)
            .max(start_f + 1);
        if frames <= start_f {
            return;
        }
        let take = end_f.min(frames);
        let take_frames = take - start_f;
        if take_frames == 0 {
            return;
        }
        let have_end = frames >= end_f || b.input_done;
        if let Some((shown_page, shown_frames)) = *shown {
            if shown_page == page {
                if have_end && *complete {
                    return;
                }
                // Rebuilding the 4 s page is expensive; at 192 kHz a 50 ms
                // cadence starved the exclusive callback. Refresh ~3x per second.
                if !have_end && take_frames < shown_frames + (sr as usize / 3) {
                    return;
                }
            }
        }
        // The window must cover only the decoded audio. Using the nominal 4 s
        // page for a partial slice stretched the waveform/spectrogram and put
        // the playhead far ahead of the picture.
        let page_secs = (take_frames as f64 / sr as f64).max(0.05);
        (
            page,
            page_start,
            page_secs,
            start_f,
            b.base_frames,
            take_frames,
            have_end,
        )
    };
    // Snapshot the page in short chunks instead of holding the playback lock
    // for a whole 4 s extract. At 384 kHz that lock covered 12 MB, long enough
    // to stall the real-time callback at the page boundary. Copying 0.125 s at
    // a time keeps each lock hold small and lets the audio thread run between
    // chunks. Only the engine thread mutates samples/base_frames, so the range
    // stays valid while the audio thread advances its cursor.
    let mut slice = Vec::with_capacity(take_frames * 2);
    let copy_chunk = (sr as usize / 8).max(4096);
    let mut copied = 0usize;
    while copied < take_frames {
        let n = copy_chunk.min(take_frames - copied);
        {
            let b = buffer.lock();
            if b.base_frames != base_frames || b.samples.len() < (start_f + copied + n) * 2 {
                return;
            }
            let from = (start_f + copied) * 2;
            slice.extend_from_slice(&b.samples[from..from + n * 2]);
        }
        copied += n;
        if copied < take_frames {
            thread::yield_now();
        }
    }
    *shown = Some((page, take_frames));
    *complete = have_end;
    let wave = build_waveform(&slice, 384);
    // Spectrogram stays at the file rate so 96 kHz / 192 kHz extend to Nyquist.
    // Pitch stays near 32 kHz: F0 only needs a few kHz, and full-rate
    // autocorrelation dominated CPU on 192 kHz material.
    let frames = slice.len() / 2;
    let mut spec_mono = Vec::with_capacity(frames);
    for i in 0..frames {
        spec_mono.push((slice[i * 2] + slice[i * 2 + 1]) * 0.5);
    }
    let spec = spectrogram::build_from_mono(&spec_mono, 160, 96, sr);
    let step = (sr as usize).div_ceil(32_000).max(1);
    let analysis_sr = (sr as usize / step).max(8_000) as u32;
    let mut pitch_mono = Vec::with_capacity(spec_mono.len() / step + 1);
    let mut i = 0;
    while i < spec_mono.len() {
        pitch_mono.push(spec_mono[i]);
        i += step;
    }
    // 192 columns over the page ≈ 21 ms per point at the default 4 s page:
    // enough to follow vibrato and portamento without looking stepped.
    let contour = pitch::contour_from_mono(&pitch_mono, analysis_sr, 192, *pitch_params);
    let mut s = snap.lock();
    s.live_wave = wave;
    s.live_spectrogram = spec;
    s.live_pitch = contour;
    s.live_window_start = page_start;
    s.live_window_secs = page_secs;
}

/// Mono slice centered on the play cursor, for the live spectrum bars.
fn extract_live_mono(
    samples: &[f32],
    cursor: usize,
    sample_rate: u32,
    window_secs: f64,
) -> (Vec<f32>, f64, f64) {
    let frames = samples.len() / 2;
    let sr = sample_rate.max(1) as f64;
    let win_frames = ((window_secs * sr).round() as usize)
        .max(64)
        .min(frames.max(1));
    let win_secs = win_frames as f64 / sr;
    if frames == 0 {
        return (Vec::new(), 0.0, win_secs);
    }
    let cur_frame = (cursor / 2).min(frames.saturating_sub(1));
    let half = win_frames / 2;
    let start = cur_frame.saturating_sub(half);
    let end = (start + win_frames).min(frames);
    let start = end.saturating_sub(win_frames);
    let win_start = start as f64 / sr;
    let mut mono = Vec::with_capacity(end - start);
    for f in start..end {
        mono.push((samples[f * 2] + samples[f * 2 + 1]) * 0.5);
    }
    (mono, win_start, win_secs)
}

/// Downsample interleaved stereo f32 into `bins` L/R min/max columns.
fn build_waveform(samples: &[f32], bins: usize) -> Vec<WaveBin> {
    let frames = samples.len() / 2;
    if frames == 0 || bins == 0 {
        return Vec::new();
    }
    let mut out = vec![WaveBin::default(); bins];
    for (i, bin) in out.iter_mut().enumerate() {
        let start = i * frames / bins;
        let end = ((i + 1) * frames / bins).max(start + 1).min(frames);
        let mut l_mn = 0.0f32;
        let mut l_mx = 0.0f32;
        let mut r_mn = 0.0f32;
        let mut r_mx = 0.0f32;
        for f in start..end {
            let l = samples[f * 2];
            let r = samples[f * 2 + 1];
            l_mn = l_mn.min(l);
            l_mx = l_mx.max(l);
            r_mn = r_mn.min(r);
            r_mx = r_mx.max(r);
        }
        // Soft boost so quiet tracks remain visible.
        bin.l_min = (l_mn * 1.35).clamp(-1.0, 1.0);
        bin.l_max = (l_mx * 1.35).clamp(-1.0, 1.0);
        bin.r_min = (r_mn * 1.35).clamp(-1.0, 1.0);
        bin.r_max = (r_mx * 1.35).clamp(-1.0, 1.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "opens an audio output device; run with --ignored on a machine with sound"]
    fn load_and_play_advances_past_idle() {
        let engine = PlaybackEngine::start().expect("start");
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let s = engine.snapshot();
            if s.status.contains("engine ready") {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "never ready: {} err={:?}",
                s.status,
                s.error
            );
            thread::sleep(Duration::from_millis(20));
        }

        let path = std::env::temp_dir().join(format!("chifi-test-tone-{}.wav", std::process::id()));
        let sample_rate = 44_100u32;
        let frames = sample_rate as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / sample_rate as f32;
            let v = (t * 440.0 * std::f32::consts::TAU).sin() * 0.2;
            samples.push(v);
            samples.push(v);
        }
        crate::separate::write_wav_pcm16(&path, &samples, sample_rate).expect("write test tone");
        assert!(path.is_file(), "need {}", path.display());
        let tick0 = engine.snapshot().engine_tick;
        engine.send(EngineCommand::LoadAndPlay(path.clone()));

        // Phase 1: send() must flip status off idle immediately.
        {
            let s = engine.snapshot();
            assert!(
                s.status.starts_with("queued play") || !s.status.contains("engine ready"),
                "send() did not queue: {}",
                s.status
            );
        }

        // Phase 2: leave "queued" — engine thread accepted the command.
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            let s = engine.snapshot();
            let accepted = s.last_cmd.starts_with("LoadAndPlay")
                || s.status.contains("准备播放")
                || s.status.contains("打开")
                || s.status.contains("decoding")
                || s.status.contains("playing")
                || s.status.contains("output")
                || s.error.is_some();
            if accepted {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "engine never accepted LoadAndPlay: status={} tick={} last={}",
                s.status,
                s.engine_tick,
                s.last_cmd
            );
            thread::sleep(Duration::from_millis(20));
        }

        // Phase 3: open+decode must finish (playing, or explicit device/decode error).
        // On headless CI, cpal often errors or times out — that still proves the loop lives.
        loop {
            let s = engine.snapshot();
            let done = s.playing
                || s.status.contains("playing")
                || s.status.contains("decoding")
                || s.status.starts_with("output")
                || s.error.is_some()
                || (s.device_name != "(not open)" && !s.device_name.is_empty())
                || s.duration_secs > 0.5;
            if done {
                // The tick advances at the end of the engine iteration, so a
                // snapshot taken the instant a command is accepted can still
                // show tick0. Wait briefly instead of failing on the race.
                let wait_until = Instant::now() + Duration::from_millis(500);
                let mut tick = s.engine_tick;
                let mut errored = s.error.is_some();
                let mut playing = s.playing;
                while tick == tick0 && !errored && !playing && Instant::now() < wait_until {
                    thread::sleep(Duration::from_millis(10));
                    let fresh = engine.snapshot();
                    tick = fresh.engine_tick;
                    errored = fresh.error.is_some();
                    playing = fresh.playing;
                }
                eprintln!(
                    "done: status={} device={} tick={} last={} err={:?} playing={} dur={}",
                    s.status, s.device_name, tick, s.last_cmd, s.error, playing, s.duration_secs
                );
                assert!(
                    tick > tick0 || errored || playing,
                    "engine tick frozen at {}",
                    tick
                );
                engine.send(EngineCommand::Shutdown);
                let stop_deadline = Instant::now() + Duration::from_secs(30);
                loop {
                    if engine.snapshot().status == "engine stopped" {
                        break;
                    }
                    assert!(
                        Instant::now() < stop_deadline,
                        "engine did not stop: {}",
                        engine.snapshot().status
                    );
                    thread::sleep(Duration::from_millis(20));
                }
                let _ = std::fs::remove_file(&path);
                return;
            }
            assert!(
                Instant::now() < deadline,
                "open/decode stalled: status={} device={} tick={} last={} err={:?}",
                s.status,
                s.device_name,
                s.engine_tick,
                s.last_cmd,
                s.error
            );
            thread::sleep(Duration::from_millis(50));
        }
    }
}
