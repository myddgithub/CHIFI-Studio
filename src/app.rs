use eframe::egui;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::album_meta::{self, AlbumHit};
use crate::align::{self, AlignFile};
use crate::cover;
use crate::cue;
use crate::engine::dsp::{DspSettings, ReplayGainMode, EQ_BANDS, EQ_FREQS};
use crate::engine::pitch::PitchParams;
use crate::engine::{EngineCommand, PlaybackEngine, PlaybackMode};
use crate::fonts::{self, FontLoadRx};
use crate::i18n::{Lang, Tr};
use crate::library::{search_text, FolderNode, Library};
use crate::lyrics::{self, LyricsDoc, LyricsMsg, LyricsSource};
use crate::m3u;
use crate::media_keys::{MediaCmd, OsMedia};
use crate::persist::{self, AppState, SpecRangePersist, VizModePersist};
use crate::queue::{CueQueueItem, PlayQueue, QueueItem, SleepPlan};
use crate::score::{self, ScoreFile};
use crate::score_export::{self, StaffExport};
use crate::separate::{self, SepSettings, StemKind, StemSet};
use crate::study;
use crate::theme::{self, ThemeId};

mod dialogs;
mod panels;
mod sep_panel;
mod settings_panel;
mod viz;
use viz::*;

pub(super) fn playlist_edit_title_id() -> egui::Id {
    egui::Id::new("playlist_edit_title")
}

pub(super) fn playlist_edit_artist_id() -> egui::Id {
    egui::Id::new("playlist_edit_artist")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RightTab {
    Playlist,
    Queue,
    Settings,
    Separate,
    Help,
}

/// Pretrained models offered in the 拾韵 tab (name, i18n tooltip key).
const SEP_MODELS: &[(&str, &str)] = &[
    ("htdemucs", "sep_model_htdemucs_tip"),
    ("htdemucs_ft", "sep_model_htdemucs_ft_tip"),
    ("htdemucs_6s", "sep_model_htdemucs_6s_tip"),
    ("mdx_extra", "sep_model_mdx_extra_tip"),
    ("mdx_extra_q", "sep_model_mdx_extra_q_tip"),
];

/// One voice-type preset: pitch search range plus the distinct staff display
/// range used by the "Staff" view for that voice type.
#[derive(Clone, Copy)]
struct VoicePreset {
    key: &'static str,
    f_min: f32,
    f_max: f32,
    window_ms: f32,
    min_conf: f32,
    jump_semitones: f32,
    staff_min_hz: f32,
    staff_max_hz: f32,
}

const VOICE_PRESETS: [VoicePreset; 6] = [
    VoicePreset {
        key: "pitch_preset_male",
        f_min: 50.0,
        f_max: 900.0,
        window_ms: 35.0,
        min_conf: 0.25,
        jump_semitones: 6.0,
        staff_min_hz: 82.41,  // E2
        staff_max_hz: 659.26, // E5
    },
    VoicePreset {
        key: "pitch_preset_female",
        f_min: 100.0,
        f_max: 1600.0,
        window_ms: 25.0,
        min_conf: 0.25,
        jump_semitones: 6.0,
        staff_min_hz: 164.81,  // E3
        staff_max_hz: 1396.91, // F6
    },
    VoicePreset {
        key: "pitch_preset_child",
        f_min: 150.0,
        f_max: 1200.0,
        window_ms: 20.0,
        min_conf: 0.25,
        jump_semitones: 6.0,
        staff_min_hz: 220.0,   // A3
        staff_max_hz: 1174.66, // D6
    },
    VoicePreset {
        key: "pitch_preset_belcanto",
        f_min: 90.0,
        f_max: 1600.0,
        window_ms: 20.0,
        min_conf: 0.30,
        jump_semitones: 6.0,
        staff_min_hz: 130.81,  // C3
        staff_max_hz: 1396.91, // F6
    },
    VoicePreset {
        key: "pitch_preset_opera",
        f_min: 50.0,
        f_max: 1200.0,
        window_ms: 25.0,
        min_conf: 0.28,
        jump_semitones: 6.0,
        staff_min_hz: 98.0,    // G2
        staff_max_hz: 1174.66, // D6
    },
    VoicePreset {
        key: "pitch_preset_wide",
        f_min: 50.0,
        f_max: 4000.0,
        window_ms: 30.0,
        min_conf: 0.25,
        jump_semitones: 36.0,
        staff_min_hz: 50.0,
        staff_max_hz: 4000.0,
    },
];

fn preset_staff_bounds(
    f0_min: f32,
    f0_max: f32,
    window_ms: f32,
    min_conf: f32,
) -> Option<(f32, f32)> {
    VOICE_PRESETS
        .iter()
        .find(|p| {
            (p.f_min - f0_min).abs() < 0.5
                && (p.f_max - f0_max).abs() < 0.5
                && (p.window_ms - window_ms).abs() < 0.5
                && (p.min_conf - min_conf).abs() < 0.005
        })
        .map(|p| (p.staff_min_hz, p.staff_max_hz))
}

/// Fallback for custom (non-preset) F0 ranges: show a comfortable three-octave
/// window around the geometric center instead of the full search range.
fn compact_staff_bounds(f_min: f32, f_max: f32) -> (f32, f32) {
    if f_min <= 0.0 || f_max <= f_min {
        return (f_min, f_max);
    }
    if (f_max / f_min).log2() <= 3.0 {
        return (f_min, f_max);
    }
    let mid = (f_min * f_max).sqrt();
    let factor = 2.0f32.powf(1.5);
    ((mid / factor).max(f_min), (mid * factor).min(f_max))
}

/// Tighter widget typography and sliders for the Settings and Shiyun panels:
/// smaller rail, shorter value boxes, and a clearer heading/body/small scale.
fn compact_panel_style(ui: &mut egui::Ui) {
    let p = theme::palette();
    let body = (p.body_pt - 1.0).max(11.0);
    let small = (p.small_pt - 0.5).max(10.0);
    let styles = &mut ui.style_mut().text_styles;
    styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(body, egui::FontFamily::Proportional),
    );
    styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(body, egui::FontFamily::Proportional),
    );
    styles.insert(
        egui::TextStyle::Small,
        egui::FontId::new(small, egui::FontFamily::Proportional),
    );
    let spacing = ui.spacing_mut();
    spacing.slider_rail_height = 3.0;
    spacing.interact_size.y = 16.0;
    spacing.item_spacing.y = 3.0;
    spacing.button_padding = egui::vec2(8.0, 3.0);
}

/// Fold a Settings or Shiyun group. `id` stays stable when the language changes.
pub(super) fn fold_section(
    ui: &mut egui::Ui,
    id: &'static str,
    title: egui::RichText,
    open: bool,
    add: impl FnOnce(&mut egui::Ui),
) {
    egui::CollapsingHeader::new(title.strong())
        .id_salt(id)
        .default_open(open)
        .show(ui, add);
}

/// Volume sliders use a cubic position curve: stored volume is still linear
/// amplitude, but the lower end of the travel gets much finer control for
/// high-sensitivity headphones and USB-C dongles without a system volume.
pub(super) fn volume_curve_pos(volume: f32) -> f32 {
    volume.clamp(0.0, 1.0).cbrt()
}

pub(super) fn volume_from_curve_pos(position: f32) -> f32 {
    let p = position.clamp(0.0, 1.0);
    p * p * p
}

pub(super) fn volume_slider_text(position: f64) -> String {
    let v = volume_from_curve_pos(position as f32);
    if v <= 1e-6 {
        "−∞ dB".to_string()
    } else {
        format!("{:.1} dB", 20.0 * v.log10())
    }
}

pub(super) fn volume_slider_parse(text: &str) -> Option<f64> {
    let raw = text.trim().trim_end_matches("dB").trim();
    let db: f64 = raw.parse().ok()?;
    let gain = 10f64.powf(db / 20.0).clamp(0.0, 1.0);
    Some(gain.cbrt())
}

#[derive(Clone, Copy)]
enum LibraryNav {
    Up,
    Down,
    Left,
    Right,
}

/// One shot of the page currently shown in the waveform / spectrogram / pitch / staff.
#[derive(Clone, Copy)]
struct PagePlay {
    start: f64,
    stop_at: f64,
    /// Position when play was requested. Used until the seek lands on this page.
    from: f64,
    armed: bool,
}

/// Left-panel library filter.
#[derive(Clone, Debug, PartialEq, Eq)]
enum LibFilter {
    All,
    /// Tracks with rating ≥ 1 (and albums that contain rated tracks).
    Favorites,
    Folder(PathBuf),
    /// Session M3U order. Not saved in library.json — `sort_tracks` would drop it.
    Playlist {
        name: String,
        paths: Vec<PathBuf>,
    },
    /// Session CUE. Track ranges live in `HiFiApp::cue`, not in the library.
    Cue {
        name: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LyricsPick {
    Auto,
    Local,
    Online(lyrics::LyricsProvider),
}

/// The album folder chosen in the library tree. While it is active its cover
/// is shown and its information takes the place of lyrics; starting playback
/// leaves the preview and brings the lyrics back.
#[derive(Clone, Debug)]
struct ActiveAlbum {
    folder: PathBuf,
    artist: String,
    album: String,
    /// First track in the folder: its cover is the album cover.
    track: PathBuf,
}

#[derive(Clone, Debug, Default)]
enum AlbumInfoState {
    #[default]
    Idle,
    Loading,
    Ready(album_meta::AlbumInfo),
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
struct SepTarget {
    base: PathBuf,
    key: PathBuf,
    cue_index: Option<usize>,
    cue_start: f64,
    cue_end: Option<f64>,
}

/// Background cover resolve result: track path → optional image path.
type CoverResolveMsg = (PathBuf, Option<PathBuf>);
/// Background image decode: image path → pixels (or failure marker via None size).
type CoverDecodeMsg = (PathBuf, Option<egui::ColorImage>);

enum ConvertMsg {
    Progress {
        done: usize,
        total: usize,
        title: String,
    },
    Finished {
        ok: usize,
        failed: usize,
        dir: PathBuf,
        error: String,
    },
}

pub struct HiFiApp {
    engine: PlaybackEngine,
    library: Library,
    dsp: DspSettings,
    query: String,
    selected: Option<usize>,
    /// Library rows marked for a multi-track convert. Ctrl or Shift adds to it.
    marked: BTreeSet<usize>,
    mark_anchor: Option<usize>,
    cue_marked: BTreeSet<usize>,
    cue_mark_anchor: Option<usize>,
    playlist_edit_open: bool,
    playlist_edit_cue: bool,
    playlist_edit_ids: Vec<usize>,
    playlist_edit_title: String,
    playlist_edit_artist: String,
    playlist_edit_title_mixed: bool,
    playlist_edit_artist_mixed: bool,
    /// Focus the title field on the frame the edit window opens.
    playlist_edit_focus: bool,
    convert_open: bool,
    convert_jobs: Vec<crate::transcode::ConvertSource>,
    convert_format: crate::transcode::ConvertFormat,
    /// 0 keeps the source sample rate.
    convert_rate: u32,
    /// 0 keeps the source channels.
    convert_channels: u8,
    convert_bits: u8,
    convert_bitrate: u16,
    convert_dir: Option<PathBuf>,
    convert_rx: Option<mpsc::Receiver<ConvertMsg>>,
    album_meta_open: bool,
    album_meta_folder: Option<PathBuf>,
    album_meta_artist: String,
    album_meta_album: String,
    album_meta_hits: Vec<AlbumHit>,
    album_meta_selected: Option<usize>,
    album_meta_status: String,
    album_meta_search_rx: Option<mpsc::Receiver<Result<Vec<AlbumHit>, String>>>,
    album_meta_tracks_rx:
        Option<mpsc::Receiver<Result<(usize, Vec<album_meta::AlbumTrackMeta>), String>>>,
    album_meta_apply_rx: Option<mpsc::Receiver<Result<album_meta::ApplyReport, String>>>,
    /// Album folder activated in the library tree (cover + info preview).
    active_album: Option<ActiveAlbum>,
    /// While true the album info replaces the lyrics in the lyrics panel.
    album_preview: bool,
    album_info: AlbumInfoState,
    album_info_seq: u64,
    album_info_rx: Option<mpsc::Receiver<(u64, Result<album_meta::AlbumInfo, String>)>>,
    last_snap_path: Option<PathBuf>,
    /// Previous-frame gapless_armed — falling edge re-primes after a seamless swap.
    prev_gapless_armed: bool,
    shuffle: bool,
    mode: PlaybackMode,
    ab_a: Option<f64>,
    ab_b: Option<f64>,
    status_line: String,
    prefer_exclusive: bool,
    /// Windows WASAPI exclusive flag, kept when this Mac build saves settings.
    prefer_exclusive_windows: bool,
    /// Saved Mac hog flag, kept when a Windows build saves settings.
    mac_hog_mode: bool,
    /// macOS: follow the file sample rate up to `max_output_rate`.
    follow_source_rate: bool,
    /// macOS: highest output sample rate, never above 384 kHz.
    max_output_rate: u32,
    /// Bit-perfect direct output (exclusive + bypass DSP).
    direct: bool,
    cast_target: Option<crate::cast::CastTarget>,
    /// Saved listening setups. The track library is not part of a profile.
    profiles: Vec<persist::ListenProfile>,
    active_profile: String,
    profile_draft: String,
    /// Open CUE sheet. Session only; leaving this view drops it.
    cue: Option<cue::CueSheet>,
    cue_index: Option<usize>,
    /// After LoadAndPlay, seek here once the file has a duration. Does not pause.
    cue_seek: Option<(PathBuf, f64)>,
    /// Per-cue-track favorite ratings persisted in AppState.
    cue_ratings: HashMap<String, u8>,
    /// When false, hide lyrics panel so wave/VU can expand.
    show_lyrics: bool,
    /// Help window with usage and the detailed settings explanation.
    /// Spectrogram vs pitch contour in the lyrics-off meter slot.
    viz_mode: VizModePersist,
    /// Shared spectrogram / spectrum ceiling. Auto follows Nyquist.
    spec_range: SpecRangePersist,
    /// Pitch-plot floor (50–100 Hz) and ceiling (500–3500 Hz).
    f0_min_hz: f32,
    f0_max_hz: f32,
    /// Staff-view pitch range, chosen by the active voice preset.
    staff_min_hz: f32,
    staff_max_hz: f32,
    /// Show note names for every confirmed note in the Staff view.
    staff_notes: bool,
    /// Staff vibrato level: 0 off through 13, the previous strongest setting.
    staff_vibrato_level: u8,
    /// Numbered-notation labels plus estimated key in the Staff view.
    staff_jianpu: bool,
    /// Manual jianpu key override; None = use the automatic estimate.
    staff_key_override_pc: Option<u8>,
    staff_key_override_minor: bool,
    /// Printed staff: seconds on each continuous row, 5–20.
    score_export_secs: u8,
    /// Printed row height. 100 is one quarter of the previous row.
    score_export_height: u16,
    /// Staff HTML export font size. None follows the default for the row count.
    score_export_font: Option<f32>,
    /// Time-scale font size. None follows two sizes under the note-name default.
    score_export_time_font: Option<f32>,
    /// Lyric font size on the exported staff. None keeps the default of 11.
    score_export_lyric_font: Option<f32>,
    /// Dashed ledger lines above the five solid staff lines, 0–5.
    staff_ledger_above: u8,
    /// Dashed ledger lines below the five solid staff lines, 0–5.
    staff_ledger_below: u8,
    /// Draw aligned lyrics under the staff.
    staff_lyrics: bool,
    /// Draw pinyin and tone under staff lyrics.
    staff_pinyin_tone: bool,
    /// Accumulated pitch-class histogram and key estimate for the current track.
    key_track: Option<PathBuf>,
    key_pages: HashSet<u64>,
    key_hist: [f32; 12],
    key_frames: u32,
    key_estimate: Option<crate::engine::pitch::KeyEstimate>,
    /// Lyrics key of the track whose score sidecar is loaded.
    score_track: Option<String>,
    score_path: Option<PathBuf>,
    score: Option<ScoreFile>,
    score_selected: Option<usize>,
    score_job: Option<mpsc::Receiver<Result<(String, ScoreFile), String>>>,
    score_status: String,
    align_path: Option<PathBuf>,
    align: Option<AlignFile>,
    /// Stem cache can appear after the track opens; scan again once it does.
    align_checked: bool,
    aligner: align::AlignSettings,
    align_job: Option<align::RunningAlign>,
    /// One-click SOFA installer (reuse venv, download code + Mandarin model).
    sofa_installer: Option<align::SofaInstaller>,
    sofa_install_dialog: bool,
    sofa_install_gpu: bool,
    sofa_install_gpu_avail: bool,
    /// Start the pending alignment right after the SOFA installer succeeds.
    pending_sofa_align: bool,
    /// Measured content widths of the bottom transport/mode rows (next-frame
    /// centering without relying on guessed text widths).
    transport_row_w: f32,
    modes_row_w: f32,
    /// Play only the 4 s page currently drawn in the time plot, then pause.
    page_play: Option<PagePlay>,
    /// Track was not loaded yet when the 4 s play button was pressed.
    page_play_pending: bool,
    /// Seconds shown in the time plot. Wheel over the plot changes this.
    view_secs: f64,
    /// Free view start after a mouse-centered zoom. `None` follows the playhead page.
    view_start: Option<f64>,
    /// When true, playback may shift the free view after the playhead leaves it.
    view_follow: bool,
    /// Selected time range on the plot, in file seconds.
    viz_sel: Option<(f64, f64)>,
    /// Drag anchor while selecting a range, in file seconds.
    viz_drag_from: Option<f64>,
    /// Staff is also shown in its own resizable window.
    staff_popout: bool,
    /// Apply the opening size once; later frames leave the user's resize alone.
    staff_popout_place: bool,
    staff_popout_w: f32,
    staff_popout_h: f32,
    /// Last staff plot height in the main window.
    staff_view_h: f32,
    /// Track-relative ranges whose pitch curve was deleted before a score existed.
    pitch_cuts: Vec<(f64, f64)>,
    /// Pitch-extraction settings sent to the engine (拾韵 tab).
    pitch_params: PitchParams,
    /// Vocal separation preferences and the running job (background Demucs).
    separator: SepSettings,
    sep_job: Option<separate::RunningSep>,
    /// DSD→PCM conversion running in the background before separation starts.
    sep_convert_rx: Option<mpsc::Receiver<Result<(PathBuf, PathBuf), String>>>,
    /// Whether the app venv sees CUDA (checked once in the background).
    sep_gpu: Option<bool>,
    sep_gpu_rx: Option<mpsc::Receiver<bool>>,
    /// One-click environment installer (venv + Demucs + optional CUDA torch).
    installer: Option<separate::Installer>,
    install_dialog: bool,
    install_gpu: bool,
    install_gpu_avail: bool,
    /// Start the pending separation right after the installer succeeds.
    pending_separate: bool,
    /// Background "vocals + original high band" render.
    hf_mix_rx: Option<mpsc::Receiver<Result<PathBuf, String>>>,
    /// Background render of the pitch-shifted instrumental.
    shift_save_rx: Option<mpsc::Receiver<Result<PathBuf, String>>>,
    /// Stems known for `sep_base`.
    sep_stems: Option<StemSet>,
    /// Background sidecar/cache stem lookup for the current track.
    stem_probe_rx: Option<mpsc::Receiver<(PathBuf, Option<StemSet>)>>,
    /// Original track the cached `sep_stems` were produced from.
    sep_base: Option<PathBuf>,
    /// Stem cache identity: equal to `sep_base` for a normal file or an ISO
    /// track; synthetic and per-track for a CUE image.
    sep_key: Option<PathBuf>,
    /// CUE track the current stems were generated for (if any).
    sep_cue_index: Option<usize>,
    sep_cue_start: f64,
    sep_cue_end: Option<f64>,
    /// Which source is playing right now (original mix / vocals / instrumental).
    stem_view: StemKind,
    /// Active lyric line font size in points (inactive ≈ size − 2).
    lyrics_font_size: f32,
    /// Page and font preferences: interface size, line spacing, area fonts.
    typography: crate::typography::TypographySettings,
    /// Last track path (kept for persist / resume).
    last_track_path: Option<PathBuf>,
    /// Last playback position in seconds.
    last_position_secs: f64,
    /// If set, seek here and pause once that file is loaded.
    /// Startup leaves this empty so the player stays stopped.
    resume_pending: Option<(PathBuf, f64)>,
    /// Position last written via throttled persist (avoid rewriting every frame).
    last_pos_persist_secs: f64,
    /// DSD playback: PCM convert (default) or DoP bit-perfect exclusive.
    dsd_mode: crate::engine::dsd_out::DsdOutputMode,
    #[allow(dead_code)]
    exclusive_note_raw: String,
    exclusive_probe_rx: Option<mpsc::Receiver<String>>,
    advance_armed: bool,
    lang: Lang,
    font_status: String,
    font_load_rx: Option<FontLoadRx>,
    /// Loaded CJK font bytes, kept so area fonts can be re-applied on change.
    font_base: Option<fonts::FontLoadResult>,
    /// Cached ASIO registry / cpal device names (settings panel; avoid per-frame enum).
    asio_cache: Option<(Vec<String>, Vec<crate::engine::dsd_out::AsioDriverInfo>)>,
    /// Empty follows the OS default render endpoint. Persisted.
    /// A newly connected Bluetooth speaker updates this; other plug events do not.
    output_device: String,
    output_dev_names: Option<Vec<String>>,
    output_dev_rx: Option<mpsc::Receiver<Vec<String>>>,
    seen_endpoint_gen: u64,
    seen_adopt_gen: u64,
    /// Background library prune (drop missing files without blocking startup).
    /// Startup check of the catalog against the disks, done off the UI
    /// thread: missing files, covers that appeared, album sidecars.
    library_prune_rx: Option<mpsc::Receiver<crate::library::ScanChanges>>,
    /// Background metadata probe: track index → duration/sample-rate/channels.
    duration_probe_rx: mpsc::Receiver<(PathBuf, crate::engine::decoder::ProbeInfo)>,
    duration_probe_tx: mpsc::Sender<(PathBuf, crate::engine::decoder::ProbeInfo)>,
    duration_probe_inflight: HashSet<PathBuf>,
    /// Library sidebar filter: all / favorites / folder / session playlist.
    lib_filter: LibFilter,
    /// Library indices parallel to `LibFilter::Playlist.paths`. Rebuilt when stale.
    playlist_rows: Vec<usize>,
    /// Upcoming tracks played before the visible list. Session only.
    play_queue: PlayQueue,
    /// Set when `play_next` already popped the queue, so the following
    /// path-change does not pop the new front as well.
    skip_queue_pop: bool,
    /// `last_engine_cmd` at the moment `skip_queue_pop` was set.
    skip_anchor_cmd: String,
    /// Previous frame's `PlayerSnapshot::last_cmd`.
    last_engine_cmd: String,
    sleep: SleepPlan,
    /// Force-open folder-tree ancestors of this path (resume / reveal).
    folder_reveal: Option<PathBuf>,
    /// Scroll the library pane so the selected folder row is visible (once).
    scroll_lib_to_folder: bool,
    /// Scroll the track list to the selected row. Counts down across frames.
    scroll_track_frames: u8,
    /// Keep trying expand/scroll for a few frames (layout may need a pass).
    folder_reveal_frames: u8,
    cover_textures: HashMap<PathBuf, egui::TextureHandle>,
    /// App mark (E logo) — used on macOS where the title bar is traffic lights only.
    app_logo: Option<egui::TextureHandle>,
    /// Tracks (audio paths) already probed with no art found.
    cover_miss: HashSet<PathBuf>,
    /// Cover paths already handed to the UI. Avoids repeated network-share
    /// stats (a stalled share used to freeze the window).
    cover_checked: HashSet<PathBuf>,
    /// Image paths that failed to decode.
    cover_decode_miss: HashSet<PathBuf>,
    cover_resolve_inflight: HashSet<PathBuf>,
    cover_decode_inflight: HashSet<PathBuf>,
    cover_resolve_rx: mpsc::Receiver<CoverResolveMsg>,
    cover_resolve_tx: mpsc::Sender<CoverResolveMsg>,
    cover_decode_rx: mpsc::Receiver<CoverDecodeMsg>,
    cover_decode_tx: mpsc::Sender<CoverDecodeMsg>,
    /// Pending decoded images waiting to become textures.
    cover_decoded: HashMap<PathBuf, egui::ColorImage>,
    right_tab: RightTab,
    pub(crate) theme_id: ThemeId,
    /// Active EQ preset key (`flat` / `bass` / …); `None` if bands were edited manually.
    eq_preset: Option<&'static str>,
    /// Persist library/prefs after next meaningful mutation (debounced via flag).
    persist_dirty: bool,
    /// Two-click guard for the destructive "clear library" button.
    confirm_clear_library: bool,
    library_save_rx: Option<mpsc::Receiver<Result<(), String>>>,
    library_save_after: Option<Instant>,
    library_dirty_since: Option<Instant>,
    /// A setting changed and `settings.json` has not been written yet.
    settings_dirty: bool,
    settings_save_after: Option<Instant>,
    settings_save_rx: Option<mpsc::Receiver<Result<(), String>>>,
    /// The last next-track request and when it was made, so one frame asking
    /// twice does not reach the engine twice.
    prime_request: Option<(PathBuf, Instant)>,
    /// Size limit in GB for each automatically trimmed cache; 0 = none.
    cache_limit_gb: u32,
    /// Folder and size of each cache, measured off the UI thread when the
    /// settings panel first shows them and again after a change.
    cache_usage: Option<Vec<(crate::cache::CacheKind, PathBuf, crate::cache::Usage)>>,
    cache_usage_rx:
        Option<mpsc::Receiver<Vec<(crate::cache::CacheKind, PathBuf, crate::cache::Usage)>>>,
    /// The cache whose "clear" button was pressed once and awaits the second press.
    cache_confirm: Option<crate::cache::CacheKind>,
    cache_clear_rx: Option<mpsc::Receiver<(crate::cache::CacheKind, PathBuf, crate::cache::Usage)>>,
    /// Cached playlist indices for the current query and library filter.
    visible_rows: Vec<usize>,
    list_cache_valid: bool,
    list_cache_gen: u64,
    list_cache_query: String,
    list_cache_filter: LibFilter,
    /// Lowercased search text, parallel to `library.tracks`. Built on the first search.
    search_blobs: Vec<String>,
    search_blob_gen: u64,
    folder_tree_view: Vec<FolderNode>,
    /// `u64::MAX` until the first build, so an empty library still caches once.
    folder_tree_gen: u64,
    /// Last folder chosen in the library tree. Kept while a CUE view replaces the folder filter.
    lib_tree_sel: Option<PathBuf>,
    /// Pointer was over the library folder tree on the previous frame.
    library_hover: bool,
    /// Pointer was over the playlist on the previous frame.
    playlist_hover: bool,
    /// macOS delivers Control-click as a left click. Keep the matching release
    /// on the secondary button so the context menu still opens if Control lifts first.
    #[cfg(target_os = "macos")]
    macos_ctrl_click_as_secondary: bool,
    library_nav: Option<LibraryNav>,
    /// Next index into the visible list for duration / ReplayGain probes.
    probe_cursor: usize,
    lyrics: LyricsDoc,
    lyrics_key: Option<String>,
    /// Metadata for the current lookup; CUE tracks use the sheet's title,
    /// performer, album, and range instead of the image's library row.
    lyrics_query: Option<lyrics::LyricsQuery>,
    /// Audio/container file used for the local `.lrc` check.
    lyrics_local_path: Option<PathBuf>,
    /// The loaded lyric's timestamps are relative to this track, not to the
    /// whole CUE image.
    lyrics_track_relative: bool,
    /// Selected lyric source for the current track.
    lyrics_pick: LyricsPick,
    /// Lookup generation: stale local/network results must not replace a
    /// newer manual source selection.
    lyrics_seq: u64,
    lyrics_status: String,
    /// Current track lyrics timeline offset (secs). + = earlier, − = later.
    lyrics_offset_secs: f64,
    /// Persisted offsets keyed by `lyrics::track_key`.
    lyrics_offsets: HashMap<String, f64>,
    /// Automatic online lookups and saving into music folders.
    online: crate::online::OnlineSettings,
    /// True until a duration-aware online lookup has been issued (or local hit).
    lyrics_need_duration_retry: bool,
    lyrics_manual_open: bool,
    lyrics_manual_title: String,
    lyrics_manual_artist: String,
    lyrics_manual_source: LyricsPick,
    lyrics_rx: mpsc::Receiver<LyricsMsg>,
    lyrics_tx: mpsc::Sender<LyricsMsg>,
    /// UPnP / DLNA discovery results (settings panel).
    upnp_devices: Vec<crate::network::UpnpDevice>,
    chromecast_devices: Vec<crate::cast::ChromecastDevice>,
    upnp_status: String,
    upnp_scanning: bool,
    upnp_rx: Option<
        mpsc::Receiver<
            Result<
                (
                    Vec<crate::network::UpnpDevice>,
                    Vec<crate::cast::ChromecastDevice>,
                ),
                String,
            >,
        >,
    >,
    upnp_cd: Option<crate::network::ContentDirectory>,
    upnp_browse_id: String,
    upnp_browse_stack: Vec<String>,
    upnp_entries: Vec<crate::network::DidlEntry>,
    upnp_browse_busy: bool,
    upnp_browse_rx: Option<mpsc::Receiver<Result<UpnpBrowseMsg, String>>>,
    /// OS media keys / Now Playing (SMTC / Control Center).
    os_media: OsMedia,
    /// Notification area. Close hides the window while this icon is up.
    #[cfg(target_os = "windows")]
    tray: crate::tray::Tray,
    /// Tray menu 退出: the next close request ends the process.
    #[cfg(target_os = "windows")]
    tray_quit: bool,
}

enum UpnpBrowseMsg {
    Resolved {
        cd: crate::network::ContentDirectory,
        entries: Vec<crate::network::DidlEntry>,
    },
    Entries(Vec<crate::network::DidlEntry>),
    CachedPlay {
        path: PathBuf,
        title: String,
    },
}

impl HiFiApp {
    pub fn new(engine: PlaybackEngine, font_name: Option<String>) -> Self {
        let saved = persist::load();
        let typography = saved
            .as_ref()
            .map(|state| state.typography.clone())
            .unwrap_or_default();
        let lang = saved
            .as_ref()
            .map(|s| Lang::from(s.lang))
            .unwrap_or(Lang::Zh);
        // Start the icon before the library load so Close can hide once the window paints.
        #[cfg(target_os = "windows")]
        let tray = crate::tray::Tray::start(lang == Lang::Zh);
        let theme_id = saved
            .as_ref()
            .map(|s| ThemeId::from(s.theme))
            .unwrap_or(ThemeId::Black);
        let output_device = saved
            .as_ref()
            .map(|s| s.output_device.trim().to_string())
            .unwrap_or_default();
        let prefer_exclusive_windows = saved.as_ref().map(|s| s.prefer_exclusive).unwrap_or(true);
        let mac_hog_mode = saved.as_ref().map(|s| s.mac_hog_mode).unwrap_or(false);
        let prefer_exclusive = if cfg!(target_os = "macos") {
            mac_hog_mode
        } else {
            prefer_exclusive_windows
        };
        let follow_source_rate = saved.as_ref().map(|s| s.follow_source_rate).unwrap_or(true);
        let max_output_rate = crate::engine::mac_rate::clamp_max_rate(
            saved
                .as_ref()
                .map(|s| s.max_output_rate)
                .unwrap_or(crate::engine::mac_rate::MAC_DAC_MAX_HZ),
        );
        let direct = saved.as_ref().map(|s| s.direct).unwrap_or(false);
        let spec_range = saved.as_ref().map(|s| s.spec_range).unwrap_or_default();
        let staff_notes = saved.as_ref().map(|s| s.staff_notes).unwrap_or(false);
        let staff_vibrato_level = saved
            .as_ref()
            .map(|s| {
                let raw = s.staff_vibrato_level.unwrap_or(if s.staff_vibrato_strong {
                    4
                } else if s.staff_vibrato {
                    1
                } else {
                    0
                });
                if s.staff_vibrato_scale == Some(crate::score::VibratoStrength::SCALE) {
                    raw.min(crate::score::VibratoStrength::MAX_LEVEL)
                } else {
                    crate::score::VibratoStrength::migrate_legacy(raw)
                }
            })
            .unwrap_or(0);
        let staff_jianpu = saved.as_ref().map(|s| s.staff_jianpu).unwrap_or(false);
        let legacy_cols = saved.as_ref().map(|s| s.score_export_cols).unwrap_or(2);
        let score_export_secs = score_export::clamp_row_secs(
            saved
                .as_ref()
                .and_then(|s| s.score_export_secs)
                .unwrap_or_else(|| score_export::row_secs_from_frames(legacy_cols)),
        );
        let score_export_height = score_export::clamp_row_height(
            saved.as_ref().map(|s| s.score_export_height).unwrap_or(100),
        );
        let score_export_font = saved
            .as_ref()
            .and_then(|s| s.score_export_font)
            .map(score_export::clamp_export_font);
        let score_export_time_font = saved
            .as_ref()
            .and_then(|s| s.score_export_time_font)
            .map(score_export::clamp_export_font);
        let score_export_lyric_font = saved
            .as_ref()
            .and_then(|s| s.score_export_lyric_font)
            .map(score_export::clamp_export_font);
        let staff_ledger = saved
            .as_ref()
            .map(|s| s.staff_ledger)
            .unwrap_or(2)
            .clamp(0, 5);
        let staff_ledger_above = saved
            .as_ref()
            .and_then(|s| s.staff_ledger_above)
            .unwrap_or(staff_ledger)
            .clamp(0, 5);
        let staff_ledger_below = saved
            .as_ref()
            .and_then(|s| s.staff_ledger_below)
            .unwrap_or(staff_ledger)
            .clamp(0, 5);
        let staff_lyrics = saved.as_ref().map(|s| s.staff_lyrics).unwrap_or(true);
        let staff_pinyin_tone = saved.as_ref().map(|s| s.staff_pinyin_tone).unwrap_or(false);
        let mut aligner = saved
            .as_ref()
            .map(|s| s.aligner.clone())
            .unwrap_or_default();
        aligner.discover();
        // Manual key is stored per track in the score sidecar, not as one global override.
        let staff_key_override_pc = None;
        let staff_key_override_minor = false;
        let f0_min_hz = saved
            .as_ref()
            .map(|s| s.f0_min_hz)
            .unwrap_or(crate::engine::pitch::F0_VIEW_MIN_DEFAULT)
            .clamp(30.0, 500.0);
        let f0_max_hz = saved
            .as_ref()
            .map(|s| s.f0_max_hz)
            .unwrap_or(crate::engine::pitch::F0_VIEW_MAX_DEFAULT)
            .clamp(500.0, 4000.0);
        let mut separator = saved
            .as_ref()
            .map(|s| s.separator.clone())
            .unwrap_or_default();
        // Older saves froze the plain `python` template before the local venv
        // existed; upgrade it in place so the app-local Demucs is picked up.
        if separator.cmd.trim() == separate::DEFAULT_CMD && separate::venv_python().is_some() {
            separator.cmd = separate::default_command();
        }
        // Templates saved before the model field worked hard-coded `-n htdemucs`.
        // Rewrite them so editing the model actually changes the run.
        if !separator.cmd.contains("{model}") && separator.cmd.contains("-n htdemucs") {
            separator.cmd = separator.cmd.replace("-n htdemucs", "-n {model}");
        }
        // Repair a truncated model name (e.g. "htdemuc") saved by an older build.
        separator.model = separate::normalize_model(&separator.model);
        let mut pitch_params = saved.as_ref().map(|s| s.pitch).unwrap_or_default();
        pitch_params.f_min = f0_min_hz;
        pitch_params.f_max = f0_max_hz;
        let mut staff_min_hz = saved.as_ref().map(|s| s.staff_min_hz).unwrap_or(0.0);
        let mut staff_max_hz = saved.as_ref().map(|s| s.staff_max_hz).unwrap_or(0.0);
        if !(staff_min_hz.is_finite()
            && staff_max_hz.is_finite()
            && staff_min_hz > 0.0
            && staff_max_hz > staff_min_hz)
        {
            if let Some((lo, hi)) = preset_staff_bounds(
                f0_min_hz,
                f0_max_hz,
                pitch_params.window_ms,
                pitch_params.min_conf,
            ) {
                staff_min_hz = lo;
                staff_max_hz = hi;
            } else {
                let (lo, hi) = compact_staff_bounds(f0_min_hz, f0_max_hz);
                staff_min_hz = lo;
                staff_max_hz = hi;
            }
        }
        staff_min_hz = staff_min_hz.clamp(30.0, 4000.0);
        staff_max_hz = staff_max_hz.clamp(30.0, 4000.0);
        if staff_max_hz <= staff_min_hz + 10.0 {
            staff_min_hz = f0_min_hz;
            staff_max_hz = f0_max_hz;
        }
        engine.send(EngineCommand::SetPitch(pitch_params));
        engine.send(EngineCommand::SetViewSecs(4.0));
        // One-shot CUDA probe for the Shiyun tab; torch import takes a few
        // seconds, so it must never run on the UI thread.
        let (gpu_tx, gpu_rx) = mpsc::channel::<bool>();
        let sep_gpu_rx = match separate::venv_python() {
            Some(py) => {
                let _ = std::thread::Builder::new()
                    .name("hifi-gpu-probe".into())
                    .spawn(move || {
                        let mut cmd = std::process::Command::new(&py);
                        cmd.args([
                            "-c",
                            "import torch,sys;sys.stdout.write('1' if torch.cuda.is_available() else '0')",
                        ]);
                        #[cfg(windows)]
                        {
                            use std::os::windows::process::CommandExt;
                            cmd.creation_flags(0x0800_0000);
                        }
                        let ok = cmd
                            .output()
                            .ok()
                            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "1")
                            .unwrap_or(false);
                        let _ = gpu_tx.send(ok);
                    });
                Some(gpu_rx)
            }
            None => None,
        };
        let cast_target = saved
            .as_ref()
            .and_then(|s| crate::cast::parse_cast_target(&s.cast_target));
        let mut profiles = saved
            .as_ref()
            .map(|s| s.profiles.clone())
            .unwrap_or_default();
        profiles.truncate(24);
        let mut active_profile = saved
            .as_ref()
            .map(|s| s.active_profile.trim().to_string())
            .unwrap_or_default();
        if !profiles.iter().any(|p| p.name == active_profile) {
            active_profile.clear();
        }
        // No saved state means a new installation, which starts with the
        // cautious defaults; an existing one keeps what it has been doing.
        let cache_limit_gb = saved
            .as_ref()
            .map(|s| s.cache_limit_gb)
            .unwrap_or(crate::cache::DEFAULT_LIMIT_GB);
        let online = saved.as_ref().map(|s| s.online.clone()).unwrap_or_default();
        #[allow(unused_mut)]
        let (
            mut library,
            show_lyrics,
            viz_mode,
            lyrics_font_size,
            dsp,
            eq_preset,
            last_track_path,
            last_position_secs,
            mut dsd_mode,
            lyrics_offsets,
            cue_ratings,
        ) = match saved {
            Some(s) => (
                s.library,
                s.show_lyrics,
                s.viz_mode,
                s.lyrics_font_size.clamp(12.0, 36.0),
                s.dsp,
                s.eq_preset.as_deref().and_then(|k| match k {
                    "flat" => Some("flat"),
                    "bass" => Some("bass"),
                    "rock" => Some("rock"),
                    "vocal" => Some("vocal"),
                    "classical" => Some("classical"),
                    "jazz" => Some("jazz"),
                    "pop" => Some("pop"),
                    _ => None,
                }),
                s.last_track_path.map(PathBuf::from),
                s.last_position_secs.max(0.0),
                crate::engine::dsd_out::DsdOutputMode::from(s.dsd_mode),
                s.lyrics_offsets,
                s.cue_ratings,
            ),
            None => (
                Library::default(),
                true,
                VizModePersist::Spectrogram,
                15.0,
                DspSettings::default(),
                Some("flat"),
                None,
                0.0,
                crate::engine::dsd_out::DsdOutputMode::Pcm,
                HashMap::new(),
                HashMap::new(),
            ),
        };
        // Everyday builds have no ASIO host. A saved AsioNative mode stays selected
        // and plays stereo ISO as DoP 1-bit. An SDK build opens the Sony driver.
        let asio_stub_note = dsd_mode == crate::engine::dsd_out::DsdOutputMode::AsioNative
            && !crate::engine::asio_dsd::native_dsd_available();
        // DoP / WASAPI Exclusive are Windows-only; macOS/Linux always use PCM → CoreAudio/ALSA.
        #[cfg(not(windows))]
        {
            if dsd_mode != crate::engine::dsd_out::DsdOutputMode::Pcm {
                dsd_mode = crate::engine::dsd_out::DsdOutputMode::Pcm;
            }
        }
        // Re-sort with natural numeric order (older saves used lexicographic title order).
        library.sort_tracks();
        let tr = Tr::new(lang);
        let status_line = if asio_stub_note {
            tr.t("dsd_asio_stub")
        } else if library.tracks.is_empty() {
            tr.t("ready")
        } else {
            tr.tf("library_restored", library.tracks.len())
        };
        // WASAPI exclusive probe can hang for a long time on some ASIO/DAC stacks —
        // never do it on the UI thread before the first frame.
        let exclusive_probe_rx = {
            #[cfg(windows)]
            {
                let (tx, rx) = mpsc::channel();
                std::thread::Builder::new()
                    .name("wasapi-probe".into())
                    .spawn(move || {
                        let msg = match crate::engine::wasapi::probe_exclusive_default() {
                            Ok(info) => info.message,
                            Err(e) => format!("Exclusive probe failed: {e:#}"),
                        };
                        let _ = tx.send(msg);
                    })
                    .ok();
                Some(rx)
            }
            #[cfg(not(windows))]
            {
                let _ = ();
                None
            }
        };
        let font_load_rx = if font_name.is_none() {
            Some(fonts::start_cjk_font_load())
        } else {
            None
        };
        let font_status = match font_name {
            Some(n) => tr.tf("font_ok", n),
            None => tr.t("font_loading"),
        };
        let (cover_resolve_tx, cover_resolve_rx) = mpsc::channel();
        let (cover_decode_tx, cover_decode_rx) = mpsc::channel();
        let (lyrics_tx, lyrics_rx) = mpsc::channel();
        let (duration_probe_tx, duration_probe_rx) = mpsc::channel();
        // Keep the converted-audio caches under the size limit. Off the UI
        // thread: the folders can hold hundreds of large files.
        let _ = std::thread::Builder::new()
            .name("cache-trim".into())
            .spawn(move || {
                let removed = crate::cache::trim_all(cache_limit_gb);
                if removed.files > 0 {
                    eprintln!(
                        "[cache] limit {cache_limit_gb} GB: removed {} file(s), {}",
                        removed.files,
                        crate::cache::format_bytes(removed.bytes)
                    );
                }
            });
        // Prune missing files off the UI thread (can take a minute on slow/network roots).
        let library_prune_rx = {
            let lib = library.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::Builder::new()
                .name("lib-prune".into())
                .spawn(move || {
                    let before = lib.clone();
                    let mut pruned = persist::prune_missing_tracks(lib);
                    // Pick up Cover.jpg / Folder.jpg that appeared after last save
                    // (also case variants / parent-folder layouts on Z: etc.).
                    let _ = pruned.refresh_missing_sidecar_covers();
                    // Album information saved next to the music. This reads
                    // one file per album folder, so it must not run before
                    // the window is up.
                    let _ = album_meta::apply_sidecar_to_library(&mut pruned);
                    // Report what changed rather than the checked copy: the
                    // catalog in the window may have been edited meanwhile
                    // (an import, a rating), and replacing it would undo that.
                    let _ = tx.send(crate::library::ScanChanges::between(&before, &pruned));
                })
                .ok();
            Some(rx)
        };
        engine.send(EngineCommand::SetDsdMode(dsd_mode));
        engine.send(EngineCommand::SetDsp(dsp.clone()));
        if !output_device.is_empty() {
            engine.send(EngineCommand::SetOutputDevice(Some(output_device.clone())));
        }
        engine.send(EngineCommand::SetPreferExclusive(prefer_exclusive));
        engine.send(EngineCommand::SetFollowSourceRate(follow_source_rate));
        engine.send(EngineCommand::SetMaxOutputRate(max_output_rate));
        engine.send(EngineCommand::SetDirect(direct));
        if let Some(ref target) = cast_target {
            engine.send(EngineCommand::SetCast(Some(target.clone())));
        }

        // Land on the last track and open its folder. Do not decode or play;
        // the engine stays stopped until the user presses play.
        let mut selected = None;
        let mut lib_filter = LibFilter::All;
        let mut folder_reveal = None;
        let mut scroll_lib_to_folder = false;
        let mut folder_reveal_frames = 0_u8;
        let mut scroll_track_frames = 0_u8;
        let resume_pending = None;
        let mut lib_tree_sel = None;
        if let Some(ref path) = last_track_path {
            if let Some((idx, track)) = library
                .tracks
                .iter()
                .enumerate()
                .find(|(_, t)| &t.path == path)
                .map(|(i, t)| (i, t.clone()))
            {
                selected = Some(idx);
                scroll_track_frames = 12;
                let folder = PathBuf::from(&track.folder);
                if !folder.as_os_str().is_empty() {
                    folder_reveal = Some(folder.clone());
                    scroll_lib_to_folder = true;
                    folder_reveal_frames = 12;
                    lib_tree_sel = Some(folder.clone());
                    lib_filter = LibFilter::Folder(folder);
                }
            }
        }

        let mut app = Self {
            engine,
            library,
            dsp,
            query: String::new(),
            selected,
            marked: BTreeSet::new(),
            mark_anchor: None,
            cue_marked: BTreeSet::new(),
            cue_mark_anchor: None,
            playlist_edit_open: false,
            playlist_edit_cue: false,
            playlist_edit_ids: Vec::new(),
            playlist_edit_title: String::new(),
            playlist_edit_artist: String::new(),
            playlist_edit_title_mixed: false,
            playlist_edit_artist_mixed: false,
            playlist_edit_focus: false,
            convert_open: false,
            convert_jobs: Vec::new(),
            convert_format: crate::transcode::ConvertFormat::Flac,
            convert_rate: 0,
            convert_channels: 0,
            convert_bits: 24,
            convert_bitrate: 320,
            convert_dir: None,
            convert_rx: None,
            album_meta_open: false,
            album_meta_folder: None,
            album_meta_artist: String::new(),
            album_meta_album: String::new(),
            album_meta_hits: Vec::new(),
            album_meta_selected: None,
            album_meta_status: String::new(),
            album_meta_search_rx: None,
            album_meta_tracks_rx: None,
            album_meta_apply_rx: None,
            active_album: None,
            album_preview: false,
            album_info: AlbumInfoState::Idle,
            album_info_seq: 0,
            album_info_rx: None,
            last_snap_path: None,
            prev_gapless_armed: false,
            shuffle: false,
            mode: PlaybackMode::Sequential,
            ab_a: None,
            ab_b: None,
            status_line,
            prefer_exclusive,
            prefer_exclusive_windows,
            mac_hog_mode,
            follow_source_rate,
            max_output_rate,
            direct,
            cast_target,
            profiles,
            active_profile,
            profile_draft: String::new(),
            cue: None,
            cue_index: None,
            cue_seek: None,
            cue_ratings,
            show_lyrics,
            viz_mode,
            spec_range,
            f0_min_hz,
            f0_max_hz,
            staff_min_hz,
            staff_max_hz,
            staff_notes,
            staff_vibrato_level,
            staff_jianpu,
            staff_key_override_pc,
            staff_key_override_minor,
            score_export_secs,
            score_export_height,
            score_export_font,
            score_export_time_font,
            score_export_lyric_font,
            staff_ledger_above,
            staff_ledger_below,
            staff_lyrics,
            staff_pinyin_tone,
            aligner,
            align_job: None,
            sofa_installer: None,
            sofa_install_dialog: false,
            sofa_install_gpu: false,
            sofa_install_gpu_avail: false,
            pending_sofa_align: false,
            key_track: None,
            key_pages: HashSet::new(),
            key_hist: [0.0; 12],
            key_frames: 0,
            key_estimate: None,
            score_track: None,
            score_path: None,
            score: None,
            score_selected: None,
            score_job: None,
            score_status: String::new(),
            align_path: None,
            align: None,
            align_checked: false,
            transport_row_w: 0.0,
            modes_row_w: 0.0,
            page_play: None,
            page_play_pending: false,
            view_secs: 4.0,
            view_start: None,
            view_follow: true,
            viz_sel: None,
            viz_drag_from: None,
            staff_popout: false,
            staff_popout_place: false,
            staff_popout_w: 960.0,
            staff_popout_h: 180.0,
            staff_view_h: 160.0,
            pitch_cuts: Vec::new(),
            pitch_params,
            separator,
            sep_job: None,
            sep_convert_rx: None,
            sep_gpu: None,
            sep_gpu_rx,
            installer: None,
            install_dialog: false,
            install_gpu: false,
            install_gpu_avail: false,
            pending_separate: false,
            hf_mix_rx: None,
            shift_save_rx: None,
            sep_stems: None,
            stem_probe_rx: None,
            sep_base: None,
            sep_key: None,
            sep_cue_index: None,
            sep_cue_start: 0.0,
            sep_cue_end: None,
            stem_view: StemKind::Original,
            lyrics_font_size,
            typography,
            last_track_path,
            last_position_secs,
            resume_pending,
            last_pos_persist_secs: last_position_secs,
            dsd_mode,
            exclusive_note_raw: String::new(),
            exclusive_probe_rx,
            advance_armed: true,
            lang,
            font_status,
            font_load_rx,
            font_base: None,
            asio_cache: None,
            output_device,
            output_dev_names: None,
            output_dev_rx: None,
            seen_endpoint_gen: 0,
            seen_adopt_gen: 0,
            library_prune_rx,
            duration_probe_rx,
            duration_probe_tx,
            duration_probe_inflight: HashSet::new(),
            lib_filter,
            playlist_rows: Vec::new(),
            play_queue: PlayQueue::default(),
            skip_queue_pop: false,
            skip_anchor_cmd: String::new(),
            last_engine_cmd: String::new(),
            sleep: SleepPlan::Off,
            folder_reveal,
            scroll_lib_to_folder,
            scroll_track_frames,
            folder_reveal_frames,
            cover_textures: HashMap::new(),
            app_logo: None,
            cover_miss: HashSet::new(),
            cover_checked: HashSet::new(),
            cover_decode_miss: HashSet::new(),
            cover_resolve_inflight: HashSet::new(),
            cover_decode_inflight: HashSet::new(),
            cover_resolve_rx,
            cover_resolve_tx,
            cover_decode_rx,
            cover_decode_tx,
            cover_decoded: HashMap::new(),
            right_tab: RightTab::Playlist,
            theme_id,
            eq_preset,
            persist_dirty: false,
            confirm_clear_library: false,
            library_save_rx: None,
            library_save_after: None,
            library_dirty_since: None,
            settings_dirty: false,
            settings_save_after: None,
            settings_save_rx: None,
            prime_request: None,
            cache_limit_gb,
            cache_usage: None,
            cache_usage_rx: None,
            cache_confirm: None,
            cache_clear_rx: None,
            visible_rows: Vec::new(),
            list_cache_valid: false,
            list_cache_gen: 0,
            list_cache_query: String::new(),
            list_cache_filter: LibFilter::All,
            search_blobs: Vec::new(),
            search_blob_gen: u64::MAX,
            folder_tree_view: Vec::new(),
            folder_tree_gen: u64::MAX,
            lib_tree_sel,
            library_hover: false,
            playlist_hover: false,
            #[cfg(target_os = "macos")]
            macos_ctrl_click_as_secondary: false,
            library_nav: None,
            probe_cursor: 0,
            lyrics: LyricsDoc::default(),
            lyrics_key: None,
            lyrics_query: None,
            lyrics_local_path: None,
            lyrics_track_relative: false,
            lyrics_pick: LyricsPick::Auto,
            lyrics_seq: 0,
            lyrics_status: String::new(),
            lyrics_offset_secs: 0.0,
            lyrics_offsets,
            online,
            lyrics_need_duration_retry: false,
            lyrics_manual_open: false,
            lyrics_manual_title: String::new(),
            lyrics_manual_artist: String::new(),
            lyrics_manual_source: LyricsPick::Auto,
            lyrics_rx,
            lyrics_tx,
            upnp_devices: Vec::new(),
            chromecast_devices: Vec::new(),
            upnp_status: String::new(),
            upnp_scanning: false,
            upnp_rx: None,
            upnp_cd: None,
            upnp_browse_id: "0".into(),
            upnp_browse_stack: Vec::new(),
            upnp_entries: Vec::new(),
            upnp_browse_busy: false,
            upnp_browse_rx: None,
            os_media: OsMedia::new(),
            #[cfg(target_os = "windows")]
            tray,
            #[cfg(target_os = "windows")]
            tray_quit: false,
        };
        // Startup resumes the last track's folder directly (without going
        // through reveal_library_folder). Give single-image CUE albums the same
        // automatic split view in that case.
        if let LibFilter::Folder(folder) = app.lib_filter.clone() {
            app.auto_open_cue_for_folder(&folder);
        }
        app
    }

    /// The catalog changed (tracks, ratings, covers, folders). Schedules a
    /// rewrite of `library.json`; the settings are saved along with it.
    fn mark_persist(&mut self) {
        let now = Instant::now();
        if self.library_dirty_since.is_none() {
            self.library_dirty_since = Some(now);
        }
        self.persist_dirty = true;
        self.library_save_after = Some(now + Duration::from_millis(1500));
        self.mark_settings();
    }

    /// Only a setting changed. Schedules a write of the small
    /// `settings.json`; the catalog file is left alone.
    fn mark_settings(&mut self) {
        self.settings_dirty = true;
        self.settings_save_after = Some(Instant::now() + Duration::from_millis(500));
    }

    /// Apply the proportional interface size and make sure chosen area font
    /// families exist (the main CJK font may still be loading).
    pub fn apply_typography(&mut self, ctx: &egui::Context) {
        // Our size setting owns the zoom; browser-like Ctrl+Plus/Minus would
        // silently disagree with the saved choice.
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        ctx.set_zoom_factor(self.typography.ui_size.scale());
        if self.font_base.is_none() {
            fonts::ensure_chosen_families(ctx, &self.typography);
        }
    }

    /// Rebuild egui's font families after an area font changed.
    fn refresh_area_fonts(&mut self, ctx: &egui::Context) {
        if let Some(base) = self.font_base.as_ref() {
            let name = fonts::apply_fonts(ctx, base, &self.typography);
            self.font_status = self.tr().tf("font_ok", name);
        } else {
            fonts::ensure_chosen_families(ctx, &self.typography);
        }
        // New families bind at the start of the next pass. Discard this one
        // so the lyrics / album panels, which are drawn after Settings, do
        // not lay text out with a family that is not ready yet.
        ctx.request_discard("area font change");
        ctx.request_repaint();
    }

    fn invalidate_list_view(&mut self) {
        self.list_cache_valid = false;
        self.folder_tree_gen = u64::MAX;
        self.search_blob_gen = u64::MAX;
        self.search_blobs.clear();
        self.probe_cursor = 0;
    }

    /// Remove one track from the library. The file on disk is untouched.
    fn remove_track_from_library(&mut self, idx: usize) {
        if idx >= self.library.tracks.len() {
            return;
        }
        let removed = self.library.tracks.remove(idx);
        self.library.note_tracks_changed();
        if self.selected == Some(idx) {
            self.selected = None;
        } else if let Some(s) = self.selected.as_mut() {
            if *s > idx {
                *s -= 1;
            }
        }
        self.marked = self
            .marked
            .iter()
            .copied()
            .filter(|&i| i != idx)
            .map(|i| if i > idx { i - 1 } else { i })
            .collect();
        if let Some(anchor) = self.mark_anchor.as_mut() {
            if *anchor == idx {
                self.mark_anchor = None;
            } else if *anchor > idx {
                *anchor -= 1;
            }
        }
        self.invalidate_list_view();
        self.mark_persist();
        self.status_line = self.tr().tf("lib_removed_track", removed.title);
    }

    /// Append every track under `folder` to the play queue (library order).
    fn queue_folder_paths(&mut self, folder: &Path) {
        let key = folder.to_string_lossy().to_ascii_lowercase();
        let is_under = |p: &Path| {
            let s = p.to_string_lossy().to_ascii_lowercase();
            s == key || s.starts_with(&format!("{key}\\")) || s.starts_with(&format!("{key}/"))
        };
        let paths: Vec<PathBuf> = self
            .library
            .tracks
            .iter()
            .filter(|t| is_under(&t.path))
            .map(|t| t.path.clone())
            .collect();
        let n = paths.len();
        for p in paths {
            self.play_queue.push_back(p);
        }
        self.prime_following_track();
        self.status_line = self.tr().tf("queue_folder_ok", n);
    }

    /// Remove every track under `folder` (and the import root itself) from the
    /// library. Files on disk are untouched.
    fn remove_folder_from_library(&mut self, folder: &Path) {
        let key = folder.to_string_lossy().to_ascii_lowercase();
        let is_under = |p: &Path| {
            let s = p.to_string_lossy().to_ascii_lowercase();
            s == key || s.starts_with(&format!("{key}\\")) || s.starts_with(&format!("{key}/"))
        };
        let before = self.library.tracks.len();
        self.library.tracks.retain(|t| !is_under(&t.path));
        self.library.roots.retain(|r| !paths_eq(r, folder));
        let removed = before - self.library.tracks.len();
        self.library.note_tracks_changed();
        if matches!(&self.lib_filter, LibFilter::Folder(p) if paths_eq(p, folder)) {
            self.lib_filter = LibFilter::All;
        }
        self.selected = None;
        self.invalidate_list_view();
        self.mark_persist();
        self.status_line = self.tr().tf("lib_removed_folder", removed);
    }

    /// Rescan one folder and rebuild the playlist fields of the tracks inside it.
    fn refresh_folder_in_library(&mut self, folder: &Path) {
        let selected = self
            .selected
            .and_then(|idx| self.library.tracks.get(idx).map(|track| track.path.clone()));
        self.status_line = self.tr().t("lib_refresh_folder_busy");
        match self.library.refresh_folder(folder) {
            Some(result) => {
                self.selected = selected.and_then(|path| {
                    self.library
                        .tracks
                        .iter()
                        .position(|track| track.path == path)
                });
                self.invalidate_list_view();
                self.mark_persist();
                self.flush_persist_if_dirty();
                self.status_line = self
                    .tr()
                    .t("lib_refresh_folder_ok")
                    .replace("{0}", &result.added.to_string())
                    .replace("{1}", &result.removed.to_string())
                    .replace("{2}", &result.updated.to_string());
            }
            None => {
                self.status_line = self.tr().t("lib_refresh_folder_missing");
            }
        }
    }

    fn capture_state(&self) -> AppState {
        self.capture_state_with(self.library.clone())
    }

    /// The settings alone, for `settings.json`: no copy of the catalog.
    fn capture_settings(&self) -> AppState {
        self.capture_state_with(Library::default())
    }

    fn capture_state_with(&self, library: Library) -> AppState {
        AppState {
            library,
            lang: self.lang.into(),
            theme: self.theme_id.into(),
            show_lyrics: self.show_lyrics,
            viz_mode: self.viz_mode,
            spec_range: self.spec_range,
            lyrics_font_size: self.lyrics_font_size,
            typography: self.typography.clone(),
            f0_min_hz: self.f0_min_hz,
            f0_max_hz: self.f0_max_hz,
            staff_min_hz: self.staff_min_hz,
            staff_max_hz: self.staff_max_hz,
            staff_notes: self.staff_notes,
            staff_vibrato: self.staff_vibrato_level >= 1,
            staff_vibrato_strong: self.staff_vibrato_level
                >= crate::score::VibratoStrength::MAX_LEVEL,
            staff_vibrato_level: Some(
                self.staff_vibrato_level
                    .min(crate::score::VibratoStrength::MAX_LEVEL),
            ),
            staff_vibrato_scale: Some(crate::score::VibratoStrength::SCALE),
            staff_jianpu: self.staff_jianpu,
            staff_key_override_pc: self.staff_key_override_pc,
            staff_key_override_minor: self.staff_key_override_minor,
            score_export_cols: (self.score_export_secs / 5).clamp(1, 4),
            score_export_secs: Some(self.score_export_secs),
            score_export_height: self.score_export_height,
            score_export_font: self.score_export_font,
            score_export_time_font: self.score_export_time_font,
            score_export_lyric_font: self.score_export_lyric_font,
            staff_ledger: self.staff_ledger_above,
            staff_ledger_above: Some(self.staff_ledger_above),
            staff_ledger_below: Some(self.staff_ledger_below),
            staff_lyrics: self.staff_lyrics,
            staff_pinyin_tone: self.staff_pinyin_tone,
            aligner: self.aligner.clone(),
            dsp: self.dsp.clone(),
            eq_preset: self.eq_preset.map(|s| s.to_string()),
            last_track_path: self
                .last_track_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            last_position_secs: self.last_position_secs,
            dsd_mode: self.dsd_mode.into(),
            output_device: self.output_device.clone(),
            lyrics_offsets: self.lyrics_offsets.clone(),
            online: self.online.clone(),
            cache_limit_gb: self.cache_limit_gb,
            settings_split: true,
            cue_ratings: self.cue_ratings.clone(),
            prefer_exclusive: if cfg!(target_os = "macos") {
                // Keep the Windows exclusive flag untouched when a Mac writes settings.
                self.prefer_exclusive_windows
            } else {
                self.prefer_exclusive
            },
            follow_source_rate: self.follow_source_rate,
            max_output_rate: self.max_output_rate,
            mac_hog_mode: if cfg!(target_os = "macos") {
                self.prefer_exclusive
            } else {
                self.mac_hog_mode
            },
            direct: self.direct,
            exclusive_migrated: true,
            max_output_rate_384_migrated: true,
            cast_target: self
                .cast_target
                .as_ref()
                .map(crate::cast::format_cast_target)
                .unwrap_or_default(),
            profiles: self.profiles.clone(),
            active_profile: self.active_profile.clone(),
            separator: self.separator.clone(),
            pitch: self.pitch_params,
        }
    }

    fn save_state_now(&mut self) {
        // Refresh resume fields from the live engine snapshot before writing.
        let snap = self.engine.snapshot();
        if let Some(path) = snap.path.as_ref() {
            let persist_path = if self.is_stem_path(path) {
                self.sep_base.clone()
            } else {
                Some(path.clone())
            };
            if let Some(persist_path) = persist_path {
                self.last_track_path = Some(persist_path);
            }
            self.last_position_secs = self.base_position_for(path, snap.position_secs);
        }
        let state = self.capture_state();
        if let Err(e) = persist::save(&state) {
            eprintln!("persist save failed: {e:#}");
        } else {
            self.persist_dirty = false;
            self.library_dirty_since = None;
            self.library_save_after = None;
            self.last_pos_persist_secs = self.last_position_secs;
        }
        self.save_settings_now();
    }

    /// Write `settings.json` on this thread (import, exit).
    fn save_settings_now(&mut self) {
        self.wait_for_settings_save();
        let mut state = self.capture_settings();
        match persist::save_settings(&mut state) {
            Ok(()) => {
                self.settings_dirty = false;
                self.settings_save_after = None;
            }
            Err(e) => eprintln!("settings save failed: {e:#}"),
        }
    }

    fn spawn_settings_save_if_idle(&mut self) {
        if !self.settings_dirty || self.settings_save_rx.is_some() {
            return;
        }
        let mut state = self.capture_settings();
        self.settings_dirty = false;
        self.settings_save_after = None;
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new()
            .name("hifi-save-settings".into())
            .spawn(move || {
                let result = persist::save_settings(&mut state).map_err(|e| format!("{e:#}"));
                let _ = tx.send(result);
            }) {
            Ok(_) => self.settings_save_rx = Some(rx),
            Err(e) => {
                eprintln!("settings thread failed: {e}");
                self.settings_dirty = true;
            }
        }
    }

    fn poll_settings_save(&mut self) {
        let Some(rx) = self.settings_save_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                eprintln!("settings save failed: {e}");
                self.mark_settings();
            }
            Err(mpsc::TryRecvError::Empty) => self.settings_save_rx = Some(rx),
            Err(mpsc::TryRecvError::Disconnected) => self.mark_settings(),
        }
    }

    /// Let an in-flight background write finish so an older snapshot cannot
    /// land after a newer one.
    fn wait_for_settings_save(&mut self) {
        let Some(rx) = self.settings_save_rx.take() else {
            return;
        };
        match rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                eprintln!("settings save failed: {e}");
                self.settings_dirty = true;
            }
            Err(_) => self.settings_dirty = true,
        }
    }

    fn spawn_library_save_if_idle(&mut self) {
        if !self.persist_dirty || self.library_save_rx.is_some() {
            return;
        }
        let state = self.capture_state();
        self.persist_dirty = false;
        self.library_dirty_since = None;
        self.library_save_after = None;
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new()
            .name("hifi-save".into())
            .spawn(move || {
                let result = persist::save(&state).map_err(|e| format!("{e:#}"));
                let _ = tx.send(result);
            }) {
            Ok(_) => self.library_save_rx = Some(rx),
            Err(e) => {
                eprintln!("persist thread failed: {e}");
                self.persist_dirty = true;
            }
        }
    }

    fn poll_library_save(&mut self) {
        let Some(rx) = self.library_save_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                eprintln!("persist save failed: {e}");
                self.mark_persist();
            }
            Err(mpsc::TryRecvError::Empty) => self.library_save_rx = Some(rx),
            Err(mpsc::TryRecvError::Disconnected) => self.mark_persist(),
        }
    }

    /// Wait for an in-flight background save before writing another snapshot.
    /// Background writers and the UI writer share `persist`'s save lock; letting
    /// an older background snapshot land after a newer UI write would undo an
    /// import or another recent change.
    fn wait_for_library_save(&mut self) {
        let Some(rx) = self.library_save_rx.take() else {
            return;
        };
        match rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                eprintln!("persist save failed: {e}");
                self.persist_dirty = true;
            }
            Err(_) => self.persist_dirty = true,
        }
    }

    fn save_session_now(&self) {
        let path = self
            .last_track_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned());
        if let Err(e) = persist::save_session(path.as_deref(), self.last_position_secs) {
            eprintln!("session save failed: {e:#}");
        }
    }

    fn google_search(&mut self, title: &str, artist: &str) {
        let query = crate::transcode::search_query(title, artist);
        if query.is_empty() {
            self.status_line = self.tr().t("google_empty");
            return;
        }
        let url = crate::transcode::google_search_url(title, artist);
        Self::open_path_in_os(Path::new(&url));
        self.status_line = self.tr().tf("google_opened", query);
    }

    fn open_playlist_edit(&mut self, cue: bool, clicked: usize) {
        let ids: Vec<usize> = if cue {
            if self.cue_marked.contains(&clicked) && self.cue_marked.len() > 1 {
                self.cue_marked.iter().copied().collect()
            } else {
                vec![clicked]
            }
        } else if self.marked.contains(&clicked) && self.marked.len() > 1 {
            self.marked.iter().copied().collect()
        } else {
            vec![clicked]
        };
        let mut titles = Vec::new();
        let mut artists = Vec::new();
        if cue {
            let Some(sheet) = self.cue.as_ref() else {
                return;
            };
            for &id in &ids {
                let Some(track) = sheet.tracks.get(id) else {
                    continue;
                };
                titles.push(track.title.clone());
                let artist = if track.performer.trim().is_empty() {
                    sheet.performer.clone()
                } else {
                    track.performer.clone()
                };
                artists.push(artist);
            }
        } else {
            for &id in &ids {
                let Some(track) = self.library.tracks.get(id) else {
                    continue;
                };
                titles.push(track.title.clone());
                artists.push(track.artist.clone());
            }
        }
        if titles.is_empty() {
            return;
        }
        let title_mixed = titles.iter().any(|title| title != &titles[0]);
        let artist_mixed = artists.iter().any(|artist| artist != &artists[0]);
        self.playlist_edit_cue = cue;
        self.playlist_edit_ids = ids;
        self.playlist_edit_title = if title_mixed {
            String::new()
        } else {
            titles[0].clone()
        };
        self.playlist_edit_artist = if artist_mixed {
            String::new()
        } else {
            artists[0].clone()
        };
        self.playlist_edit_title_mixed = title_mixed;
        self.playlist_edit_artist_mixed = artist_mixed;
        self.playlist_edit_open = true;
        self.playlist_edit_focus = true;
    }

    fn select_all_playlist(&mut self) {
        if matches!(self.lib_filter, LibFilter::Cue { .. }) {
            let count = self
                .cue
                .as_ref()
                .map(|sheet| sheet.tracks.len())
                .unwrap_or(0);
            self.cue_marked = (0..count).collect();
            self.cue_mark_anchor = (count > 0).then_some(0);
            if count > 0 {
                self.status_line = self.tr().tf("playlist_select_all", count);
            }
            return;
        }
        let rows = self.visible_indices();
        self.marked = rows.iter().copied().collect();
        self.mark_anchor = rows.first().copied();
        if !rows.is_empty() {
            self.status_line = self.tr().tf("playlist_select_all", rows.len());
        }
    }

    fn locate_playlist_folder(&mut self, idx: usize) {
        let Some(track) = self.library.tracks.get(idx) else {
            return;
        };
        let folder = if track.folder.trim().is_empty() {
            track.path.parent().map(Path::to_path_buf)
        } else {
            Some(PathBuf::from(track.folder.trim()))
        };
        let Some(folder) = folder.filter(|path| !path.as_os_str().is_empty()) else {
            self.status_line = self.tr().t("playlist_locate_missing");
            return;
        };
        self.selected = Some(idx);
        self.marked.clear();
        self.marked.insert(idx);
        self.mark_anchor = Some(idx);
        self.reveal_library_folder(folder);
        self.scroll_track_frames = 12;
        self.status_line = self.tr().t("playlist_locate_folder");
    }

    fn locate_cue_folder(&mut self, cue_index: usize) {
        let folder = self.cue.as_ref().and_then(|sheet| {
            sheet
                .path
                .as_ref()
                .and_then(|path| path.parent().map(Path::to_path_buf))
                .or_else(|| {
                    sheet
                        .tracks
                        .get(cue_index)
                        .and_then(|track| track.audio.parent().map(Path::to_path_buf))
                })
        });
        let Some(folder) = folder.filter(|path| !path.as_os_str().is_empty()) else {
            self.status_line = self.tr().t("playlist_locate_missing");
            return;
        };
        let audio = self
            .cue
            .as_ref()
            .and_then(|sheet| sheet.tracks.get(cue_index))
            .map(|track| track.audio.clone());
        self.reveal_library_folder(folder);
        if let Some(audio) = audio {
            self.selected = self
                .library
                .tracks
                .iter()
                .position(|track| m3u::same_path(&track.path, &audio));
            if let Some(idx) = self.selected {
                self.marked.clear();
                self.marked.insert(idx);
                self.mark_anchor = Some(idx);
                self.scroll_track_frames = 12;
            }
        }
        self.status_line = self.tr().t("playlist_locate_folder");
    }

    fn apply_playlist_edit(&mut self) {
        let ids = self.playlist_edit_ids.clone();
        let title = self.playlist_edit_title.trim().to_string();
        let artist = self.playlist_edit_artist.trim().to_string();
        let batch = ids.len() > 1;
        let change_title = !title.is_empty() || (!batch && !self.playlist_edit_title_mixed);
        let change_artist = !artist.is_empty() || (!batch && !self.playlist_edit_artist_mixed);
        if !change_title && !change_artist {
            self.playlist_edit_open = false;
            return;
        }
        let mut changed = 0usize;
        if self.playlist_edit_cue {
            if let Some(sheet) = self.cue.as_mut() {
                for id in ids {
                    let Some(track) = sheet.tracks.get_mut(id) else {
                        continue;
                    };
                    if change_title {
                        track.title = title.clone();
                    }
                    if change_artist {
                        track.performer = artist.clone();
                    }
                    changed += 1;
                }
            }
        } else {
            for id in ids {
                let Some(track) = self.library.tracks.get_mut(id) else {
                    continue;
                };
                if change_title {
                    track.title = title.clone();
                }
                if change_artist {
                    track.artist = artist.clone();
                }
                // Keep a later tag probe from putting the old file tags back.
                track.tags_probed = true;
                changed += 1;
            }
            if changed > 0 {
                self.library.note_tracks_changed();
                self.invalidate_list_view();
                self.mark_persist();
            }
        }
        if changed > 0 {
            let current_edited = if self.playlist_edit_cue {
                self.cue_index
                    .is_some_and(|index| self.playlist_edit_ids.contains(&index))
            } else {
                self.selected
                    .is_some_and(|index| self.playlist_edit_ids.contains(&index))
            };
            if current_edited {
                if let Some(query) = self.lyrics_query.as_mut() {
                    if change_title {
                        query.title = title;
                    }
                    if change_artist {
                        query.artist = artist;
                    }
                }
            }
            self.status_line = self.tr().tf("playlist_edit_done", changed);
        }
        self.playlist_edit_open = false;
    }

    fn google_search_folder(&mut self, folder: &Path) {
        let query = crate::library::folder_search_query(folder);
        if query.trim().is_empty() {
            self.status_line = self.tr().t("google_folder_empty");
            return;
        }
        let url = format!(
            "https://www.google.com/search?q={}",
            urlencoding::encode(&query)
        );
        Self::open_path_in_os(Path::new(&url));
        self.status_line = self.tr().tf("google_opened", query);
    }

    fn album_preview_active(&self) -> bool {
        self.album_preview && self.active_album.is_some()
    }

    fn track_in_folder(track: &crate::library::Track, folder: &Path) -> bool {
        crate::library::folder_contains(Path::new(&track.folder), folder)
            || crate::library::folder_contains(&track.path, folder)
    }

    /// Track the play button should start while an album is activated: the
    /// selected track when it belongs to this album, otherwise the first one.
    fn album_preview_play_index(&self) -> Option<usize> {
        if !self.album_preview_active() {
            return None;
        }
        let album = self.active_album.as_ref()?;
        if let Some(idx) = self.selected {
            if self
                .library
                .tracks
                .get(idx)
                .is_some_and(|track| Self::track_in_folder(track, &album.folder))
            {
                return Some(idx);
            }
        }
        self.library
            .tracks
            .iter()
            .position(|track| Self::track_in_folder(track, &album.folder))
    }

    fn clear_active_album(&mut self) {
        self.active_album = None;
        self.album_preview = false;
        self.album_info = AlbumInfoState::Idle;
        self.album_info_seq = self.album_info_seq.wrapping_add(1);
        self.album_info_rx = None;
    }

    /// Selecting an album folder activates the album: its cover is shown and
    /// its information is fetched for the lyrics panel. Playback is not
    /// started and lyrics are not searched yet.
    fn activate_album_folder(&mut self, folder: &Path) {
        let Some(first_idx) = self
            .library
            .tracks
            .iter()
            .position(|track| Self::track_in_folder(track, folder))
        else {
            self.clear_active_album();
            return;
        };
        let track = self.library.tracks[first_idx].clone();
        let (guess_artist, guess_album) = crate::library::folder_album_guess(folder);
        let artist = if track.artist.trim().is_empty() {
            guess_artist
        } else {
            track.artist.trim().to_string()
        };
        let album = if track.album.trim().is_empty() {
            guess_album
        } else {
            track.album.trim().to_string()
        };
        // Like the web player, choosing a folder also chooses its first track
        // while nothing is playing, so the play button starts this album.
        let snap = self.engine.snapshot();
        let selected_in_folder = self
            .selected
            .and_then(|idx| self.library.tracks.get(idx))
            .is_some_and(|track| Self::track_in_folder(track, folder));
        if !snap.playing && !selected_in_folder {
            self.selected = Some(first_idx);
        }
        self.album_preview = true;
        // A cover lookup may have missed before; the album was now chosen by
        // hand, so let the cover be looked up again.
        self.cover_miss.remove(&track.path);
        if let Some(cover) = track.cover.as_ref() {
            self.cover_decode_miss.remove(cover);
        }
        let same = self.active_album.as_ref().is_some_and(|active| {
            active.folder == folder && active.artist == artist && active.album == album
        });
        if same {
            if matches!(
                self.album_info,
                AlbumInfoState::Idle | AlbumInfoState::Failed
            ) && self.album_info_rx.is_none()
            {
                self.start_album_info(artist, album);
            }
            return;
        }
        self.active_album = Some(ActiveAlbum {
            folder: folder.to_path_buf(),
            artist: artist.clone(),
            album: album.clone(),
            track: track.path.clone(),
        });
        self.start_album_info(artist, album);
    }

    fn start_album_info(&mut self, artist: String, album: String) {
        self.album_info_seq = self.album_info_seq.wrapping_add(1);
        let seq = self.album_info_seq;
        let (tx, rx) = mpsc::channel();
        self.album_info_rx = Some(rx);
        self.album_info = AlbumInfoState::Loading;
        std::thread::Builder::new()
            .name("album-info".into())
            .spawn(move || {
                let result = album_meta::lookup_album_info(&artist, &album);
                let _ = tx.send((seq, result));
            })
            .ok();
    }

    fn poll_album_info(&mut self, ctx: &egui::Context) {
        if let Some(rx) = self.album_info_rx.take() {
            match rx.try_recv() {
                Ok((seq, result)) => {
                    if seq == self.album_info_seq {
                        self.album_info = match result {
                            Ok(info) => AlbumInfoState::Ready(info),
                            Err(_) => AlbumInfoState::Failed,
                        };
                        ctx.request_repaint();
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.album_info_rx = Some(rx);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.album_info = AlbumInfoState::Failed;
                    ctx.request_repaint();
                }
            }
        }
    }

    fn open_album_meta(&mut self, folder: PathBuf) {
        let (artist, album) = crate::library::folder_album_guess(&folder);
        self.album_meta_folder = Some(folder);
        self.album_meta_artist = artist;
        self.album_meta_album = album;
        self.album_meta_hits.clear();
        self.album_meta_selected = None;
        self.album_meta_status.clear();
        self.album_meta_open = true;
        self.start_album_meta_search();
    }

    fn start_album_meta_search(&mut self) {
        if self.album_meta_search_rx.is_some() || self.album_meta_apply_rx.is_some() {
            return;
        }
        let artist = self.album_meta_artist.clone();
        let album = self.album_meta_album.clone();
        let (tx, rx) = mpsc::channel();
        self.album_meta_search_rx = Some(rx);
        self.album_meta_status = self.tr().t("album_meta_searching");
        self.album_meta_hits.clear();
        self.album_meta_selected = None;
        std::thread::Builder::new()
            .name("album-meta-search".into())
            .spawn(move || {
                let _ = tx.send(album_meta::search_albums(&artist, &album));
            })
            .ok();
    }

    fn poll_album_meta(&mut self) {
        if let Some(rx) = self.album_meta_search_rx.take() {
            match rx.try_recv() {
                Ok(Ok(hits)) => {
                    self.album_meta_status = self.tr().tf("album_meta_hits", hits.len());
                    self.album_meta_hits = hits;
                }
                Ok(Err(err)) => {
                    self.album_meta_status = self.tr().tf("album_meta_failed", err);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.album_meta_search_rx = Some(rx);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.album_meta_status = self.tr().t("album_meta_failed_plain");
                }
            }
        }
        if let Some(rx) = self.album_meta_tracks_rx.take() {
            match rx.try_recv() {
                Ok(Ok((index, tracks))) => {
                    if let Some(hit) = self.album_meta_hits.get_mut(index) {
                        hit.tracks = tracks;
                    }
                    self.album_meta_status = self.tr().t("album_meta_tracks_ready");
                }
                Ok(Err(err)) => {
                    self.album_meta_status = self.tr().tf("album_meta_failed", err);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.album_meta_tracks_rx = Some(rx);
                }
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
        if let Some(rx) = self.album_meta_apply_rx.take() {
            match rx.try_recv() {
                Ok(Ok(report)) => {
                    self.album_meta_status =
                        self.tr()
                            .tf2("album_meta_saved", report.playlist, report.tagged);
                    self.status_line = self.album_meta_status.clone();
                    self.invalidate_list_view();
                    self.mark_persist();
                }
                Ok(Err(err)) => {
                    self.album_meta_status = self.tr().tf("album_meta_failed", err);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.album_meta_apply_rx = Some(rx);
                }
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
    }

    fn request_album_tracks(&mut self, index: usize) {
        let Some(hit) = self.album_meta_hits.get(index).cloned() else {
            return;
        };
        if !hit.tracks.is_empty() || self.album_meta_tracks_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.album_meta_tracks_rx = Some(rx);
        self.album_meta_status = self.tr().t("album_meta_loading_tracks");
        std::thread::Builder::new()
            .name("album-meta-tracks".into())
            .spawn(move || {
                let result = album_meta::load_tracks(&hit).map(|tracks| (index, tracks));
                let _ = tx.send(result);
            })
            .ok();
    }

    fn apply_album_meta(&mut self) {
        let Some(folder) = self.album_meta_folder.clone() else {
            return;
        };
        let Some(index) = self.album_meta_selected else {
            self.album_meta_status = self.tr().t("album_meta_pick");
            return;
        };
        let Some(hit) = self.album_meta_hits.get(index).cloned() else {
            return;
        };
        if hit.tracks.is_empty() {
            self.request_album_tracks(index);
            self.album_meta_status = self.tr().t("album_meta_need_tracks");
            return;
        }
        if self.album_meta_apply_rx.is_some() {
            return;
        }
        let tracks: Vec<(usize, PathBuf, String)> = self
            .library
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| crate::library::folder_contains(Path::new(&track.folder), &folder))
            .map(|(idx, track)| (idx, track.path.clone(), track.title.clone()))
            .collect();
        if tracks.is_empty() {
            self.album_meta_status = self.tr().t("album_meta_no_tracks");
            return;
        }
        // Update the playlist immediately so the list matches the chosen album.
        let mut sidecar_tracks = Vec::new();
        let mut playlist = 0usize;
        for (idx, path, title) in &tracks {
            let matched = album_meta::match_track(path, title, &hit.tracks);
            let new_title = matched
                .map(|item| item.title.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| title.clone());
            let new_artist = matched
                .map(|item| item.artist.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| hit.artist.clone());
            if let Some(track) = self.library.tracks.get_mut(*idx) {
                track.title = new_title.clone();
                if !new_artist.trim().is_empty() {
                    track.artist = new_artist.clone();
                }
                if !hit.album.trim().is_empty() {
                    track.album = hit.album.clone();
                }
                track.tags_probed = true;
                playlist += 1;
            }
            sidecar_tracks.push(album_meta::SidecarTrack {
                file: path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                title: new_title,
                artist: new_artist,
                album: hit.album.clone(),
            });
        }
        self.library.note_tracks_changed();
        self.invalidate_list_view();
        self.mark_persist();

        let sidecar = album_meta::AlbumSidecar {
            artist: hit.artist.clone(),
            album: hit.album.clone(),
            year: hit.year.clone(),
            source: hit.source.clone(),
            tracks: sidecar_tracks.clone(),
        };
        let jobs: Vec<(PathBuf, String, String, String)> = tracks
            .iter()
            .zip(sidecar_tracks.iter())
            .map(|((_, path, _), item)| {
                (
                    path.clone(),
                    item.title.clone(),
                    item.artist.clone(),
                    item.album.clone(),
                )
            })
            .collect();
        let (tx, rx) = mpsc::channel();
        self.album_meta_apply_rx = Some(rx);
        self.album_meta_status = self.tr().t("album_meta_saving");
        std::thread::Builder::new()
            .name("album-meta-save".into())
            .spawn(move || {
                if let Err(err) = album_meta::write_sidecar(&folder, &sidecar) {
                    let _ = tx.send(Err(err));
                    return;
                }
                let mut tagged = 0usize;
                for (path, title, artist, album) in jobs {
                    if album_meta::write_file_tags(&path, &title, &artist, &album).is_ok() {
                        tagged += 1;
                    }
                }
                let _ = tx.send(Ok(album_meta::ApplyReport { playlist, tagged }));
            })
            .ok();
    }

    fn open_lyrics_manual(&mut self) {
        let (title, artist) = if let Some(query) = self.lyrics_query.as_ref() {
            (query.title.clone(), query.artist.clone())
        } else if let Some(track) = self
            .selected
            .and_then(|index| self.library.tracks.get(index))
        {
            (track.title.clone(), track.artist.clone())
        } else {
            (String::new(), String::new())
        };
        self.lyrics_manual_title = title;
        self.lyrics_manual_artist = artist;
        if !matches!(
            self.lyrics_manual_source,
            LyricsPick::Auto | LyricsPick::Online(_)
        ) {
            self.lyrics_manual_source = LyricsPick::Auto;
        }
        self.lyrics_manual_open = true;
    }

    fn start_lyrics_manual(&mut self) {
        let title = self.lyrics_manual_title.trim().to_string();
        if title.is_empty() {
            self.lyrics_status = self.tr().t("lyrics_manual_need_title");
            return;
        }
        let (mut query, local_path) =
            match (self.lyrics_query.clone(), self.lyrics_local_path.clone()) {
                (Some(query), Some(path)) => (query, path),
                _ => {
                    let Some(track) = self
                        .selected
                        .and_then(|index| self.library.tracks.get(index))
                        .cloned()
                    else {
                        return;
                    };
                    let query = lyrics::LyricsQuery::from_track(&track);
                    (query, track.path.clone())
                }
            };
        query.title = title;
        query.artist = self.lyrics_manual_artist.trim().to_string();
        let pick = match self.lyrics_manual_source {
            LyricsPick::Online(provider) => LyricsPick::Online(provider),
            _ => LyricsPick::Auto,
        };
        self.lyrics_manual_open = false;
        self.begin_lyrics_online(query, local_path, pick);
    }

    /// Online lookup that skips the local LRC, so a manual search can replace
    /// lyrics that were already found.
    fn begin_lyrics_online(
        &mut self,
        query: lyrics::LyricsQuery,
        local_path: PathBuf,
        pick: LyricsPick,
    ) {
        self.lyrics_seq = self.lyrics_seq.wrapping_add(1);
        let key = query.key.clone();
        self.lyrics_key = Some(key);
        self.lyrics_query = Some(query);
        self.lyrics_local_path = Some(local_path);
        self.lyrics_pick = pick;
        self.lyrics = LyricsDoc::default();
        self.lyrics_track_relative = false;
        self.lyrics_status = self.tr().t("lyrics_loading");
        self.lyrics_need_duration_retry = true;
    }

    fn mark_click(
        marked: &mut BTreeSet<usize>,
        anchor: &mut Option<usize>,
        order: &[usize],
        idx: usize,
        ctrl: bool,
        shift: bool,
    ) -> bool {
        if shift {
            let from = anchor.unwrap_or(idx);
            let a = order.iter().position(|&i| i == from).unwrap_or(0);
            let b = order.iter().position(|&i| i == idx).unwrap_or(a);
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            if !ctrl {
                marked.clear();
            }
            marked.extend(order[lo..=hi].iter().copied());
            *anchor = Some(from);
            return false;
        }
        if ctrl {
            if !marked.remove(&idx) {
                marked.insert(idx);
            }
            *anchor = Some(idx);
            return false;
        }
        marked.clear();
        marked.insert(idx);
        *anchor = Some(idx);
        true
    }

    fn convert_sources_for_marks(&self) -> Vec<crate::transcode::ConvertSource> {
        let mut ids: Vec<usize> = self.marked.iter().copied().collect();
        if ids.is_empty() {
            if let Some(idx) = self.selected {
                ids.push(idx);
            }
        }
        ids.into_iter()
            .filter_map(|idx| self.library.tracks.get(idx))
            .map(|track| crate::transcode::ConvertSource {
                path: track.path.clone(),
                start_secs: None,
                end_secs: None,
                artist: track.artist.clone(),
                title: track.title.clone(),
                sample_rate_hz: track.sample_rate_hz,
            })
            .collect()
    }

    /// Every library track in `folder` and its subfolders.
    fn convert_sources_for_folder(&self, folder: &Path) -> Vec<crate::transcode::ConvertSource> {
        self.library
            .tracks
            .iter()
            .filter(|track| {
                let track_folder = Path::new(&track.folder);
                crate::library::folder_contains(track_folder, folder)
            })
            .map(|track| crate::transcode::ConvertSource {
                path: track.path.clone(),
                start_secs: None,
                end_secs: None,
                artist: track.search_artist(),
                title: track.title.clone(),
                sample_rate_hz: track.sample_rate_hz,
            })
            .collect()
    }

    fn convert_sources_for_cue(&self) -> Vec<crate::transcode::ConvertSource> {
        let Some(sheet) = self.cue.as_ref() else {
            return Vec::new();
        };
        let mut ids: Vec<usize> = self.cue_marked.iter().copied().collect();
        if ids.is_empty() {
            if let Some(idx) = self.cue_index {
                ids.push(idx);
            }
        }
        ids.into_iter()
            .filter_map(|idx| sheet.tracks.get(idx))
            .map(|track| {
                let artist = if track.performer.trim().is_empty() {
                    sheet.performer.clone()
                } else {
                    track.performer.clone()
                };
                crate::transcode::ConvertSource {
                    path: track.audio.clone(),
                    start_secs: Some(track.start_secs),
                    end_secs: track.end_secs,
                    artist,
                    title: track.title.clone(),
                    sample_rate_hz: 0,
                }
            })
            .collect()
    }

    fn open_convert_dialog(&mut self, jobs: Vec<crate::transcode::ConvertSource>) {
        if jobs.is_empty() {
            self.status_line = self.tr().t("convert_none");
            return;
        }
        if self.convert_dir.is_none() {
            self.convert_dir = jobs.first().and_then(|job| {
                let path = crate::engine::dsd::parse_sacd_path(&job.path)
                    .map(|(iso, _, _)| iso)
                    .unwrap_or_else(|| job.path.clone());
                path.parent().map(|p| p.to_path_buf())
            });
        }
        self.convert_jobs = jobs;
        self.convert_open = true;
    }

    fn start_convert(&mut self) {
        if self.convert_rx.is_some() {
            return;
        }
        let Some(dir) = self.convert_dir.clone() else {
            self.status_line = self.tr().t("convert_need_folder");
            return;
        };
        let Some(ffmpeg) = crate::transcode::find_ffmpeg() else {
            self.status_line = self.tr().t("convert_need_ffmpeg");
            return;
        };
        let jobs = self.convert_jobs.clone();
        if jobs.is_empty() {
            self.status_line = self.tr().t("convert_none");
            return;
        }
        let spec = crate::transcode::ConvertSpec {
            format: self.convert_format,
            sample_rate: (self.convert_rate > 0).then_some(self.convert_rate),
            channels: (self.convert_channels > 0).then_some(self.convert_channels),
            bit_depth: self.convert_bits,
            bitrate_kbps: self.convert_bitrate,
        };
        let (tx, rx) = mpsc::channel();
        self.convert_rx = Some(rx);
        self.convert_open = false;
        std::thread::spawn(move || {
            let total = jobs.len();
            let mut ok = 0usize;
            let mut failed = 0usize;
            let mut error = String::new();
            for (i, job) in jobs.iter().enumerate() {
                let _ = tx.send(ConvertMsg::Progress {
                    done: i,
                    total,
                    title: job.title.clone(),
                });
                let stem = crate::transcode::output_stem(&job.artist, &job.title);
                let dest = crate::transcode::unique_output_path(&dir, &stem, spec.format.ext());
                match crate::transcode::convert_source(&ffmpeg, job, &spec, &dest) {
                    Ok(()) => ok += 1,
                    Err(err) => {
                        failed += 1;
                        if error.is_empty() {
                            error = err;
                        }
                    }
                }
            }
            let _ = tx.send(ConvertMsg::Finished {
                ok,
                failed,
                dir,
                error,
            });
        });
    }

    fn poll_convert(&mut self) {
        let Some(rx) = self.convert_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(ConvertMsg::Progress { done, total, title }) => {
                self.status_line = self
                    .tr()
                    .t("convert_busy")
                    .replace("{0}", &(done + 1).to_string())
                    .replace("{1}", &total.to_string())
                    .replace("{2}", &title);
                self.convert_rx = Some(rx);
            }
            Ok(ConvertMsg::Finished {
                ok,
                failed,
                dir,
                error,
            }) => {
                self.status_line = if failed == 0 {
                    self.tr().tf2("convert_done", ok, dir.display())
                } else {
                    self.tr()
                        .tf2("convert_partial", ok, failed)
                        .replace("{2}", &error)
                };
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.convert_rx = Some(rx);
            }
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }

    fn open_path_in_os(path: &Path) {
        if path.as_os_str().is_empty() {
            return;
        }
        #[cfg(windows)]
        {
            // ShellExecute is the normal Windows "open folder" path. Spawning
            // explorer.exe directly can silently fail for unusual shell
            // configurations (and for some Unicode/UNC paths).
            use std::os::windows::ffi::OsStrExt;
            use windows::core::PCWSTR;
            use windows::Win32::UI::Shell::ShellExecuteW;
            use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let operation = "open\0".encode_utf16().collect::<Vec<u16>>();
            let result = unsafe {
                ShellExecuteW(
                    None,
                    PCWSTR(operation.as_ptr()),
                    PCWSTR(wide.as_ptr()),
                    None,
                    None,
                    SW_SHOWNORMAL,
                )
            };
            if result.0 as isize <= 32 {
                // Last resort for unusual shell configurations.
                let _ = std::process::Command::new("explorer").arg(path).spawn();
            }
        }
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open").arg(path).spawn();
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let _ = std::process::Command::new("xdg-open").arg(path).spawn();
        }
    }

    fn flush_persist_if_dirty(&mut self) {
        if self.persist_dirty {
            self.library_save_after = Some(Instant::now());
            self.spawn_library_save_if_idle();
        }
        if self.settings_dirty {
            self.settings_save_after = Some(Instant::now());
            self.spawn_settings_save_if_idle();
        }
    }

    fn tr(&self) -> Tr {
        Tr::new(self.lang)
    }

    /// Engine status messages are written in Chinese (they also go to the log).
    /// Translate the user-visible ones at render time so the UI is fully English
    /// when the language is English.
    fn localize(&self, text: &str) -> String {
        if self.lang != Lang::En {
            return text.to_string();
        }
        const PAIRS: &[(&str, &str)] = &[
            ("正在打开音频设备…", "Opening audio device…"),
            ("正在尝试 WASAPI 独占…", "Trying WASAPI exclusive…"),
            (
                "正在按新设备采样率重解码…",
                "Re-decoding for the new device rate…",
            ),
            (
                "已停止推送，下一首按新目标播放",
                "Casting stopped; next track uses the new target",
            ),
            (
                "输出设备已记下，下一首 PCM 生效",
                "Output device saved; applies to the next PCM track",
            ),
            (
                "独占偏好已记下，下一首 PCM 生效",
                "Exclusive preference saved; applies to the next PCM track",
            ),
            (
                "下次播放优先 WASAPI 独占",
                "Next playback prefers WASAPI exclusive",
            ),
            ("下次播放推送到 ", "Next playback casts to "),
            ("下次播放使用 ", "Next playback uses "),
            ("蓝牙音箱已连接：", "Bluetooth speaker connected: "),
            ("，这一首结束后使用", "; used after this track"),
            ("正在推送到 ", "Casting to "),
            ("已暂停 · ", "Paused · "),
            ("渲染器暂停失败：", "Renderer pause failed: "),
            ("渲染器继续失败：", "Renderer resume failed: "),
            ("渲染器跳转失败：", "Renderer seek failed: "),
            ("ASIO 跳转失败：", "ASIO seek failed: "),
            ("准备播放 ", "Preparing "),
            ("推送失败（", "Cast failed ("),
            ("），改在本机播放…", "); playing locally…"),
            ("正在打包 DoP… ", "Packing DoP… "),
            ("DSD→PCM 转换中… ", "Converting DSD→PCM… "),
            ("正在准备 ASIO 1-bit… ", "Preparing ASIO 1-bit… "),
            (
                "DoP 失败，正在打开 PCM 输出…",
                "DoP failed; opening PCM output…",
            ),
            (
                "正在把 DSD 解码为 PCM（多声道会下混成立体声；首次较慢，之后走缓存）…",
                "Decoding DSD→PCM (multichannel is downmixed; the first play is slower)…",
            ),
            ("音频设备已断开", "Audio device disconnected"),
            ("DoP 中断", "DoP interrupted"),
            ("下一曲转换中…", "Converting the next track…"),
            ("预转换下一曲", "pre-converting next track"),
            ("独占未打开（", "Exclusive unavailable ("),
            ("），改用共享 · ", "); shared · "),
            (
                "播放中 · WASAPI Exclusive · ",
                "Playing · WASAPI Exclusive · ",
            ),
            ("播放中 · 共享模式 · ", "Playing · shared · "),
            ("播放中 · ", "Playing · "),
            ("未找到「", "\""),
            ("」，改用 ", "\" not found; using "),
            ("引擎线程崩溃: ", "Engine thread crashed: "),
            (
                "引擎已停止，无法发送命令: ",
                "Engine stopped; cannot send command: ",
            ),
            ("音频设备打开失败: ", "Opening audio device failed: "),
            ("错误: ", "Error: "),
            (
                "只支持 SACD 立体声或单声道（这一区是 ",
                "SACD stereo/mono only (this area has ",
            ),
            (" 声道）", " channels)"),
            ("▶ 发送播放: ", "▶ Playing: "),
            ("▶ 无效曲目索引 ", "▶ Invalid track index "),
            ("正在把 DSD 解码为 PCM", "Decoding DSD→PCM"),
            ("SACD ISO 仍在本机播放", "SACD ISO keeps playing locally"),
            ("DSD 文件仍在本机播放", "DSD keeps playing locally"),
            (
                "文件不在本机，改走原来的播放",
                "File is not local; using normal playback",
            ),
            (
                "原生 1-bit 只支持未压缩的 DSF、DFF 和立体声 SACD ISO",
                "Native 1-bit supports uncompressed DSF, DFF and stereo SACD ISO only",
            ),
            ("这台设备没有 AVTransport", "This device has no AVTransport"),
            (
                "AVTransport 没有 controlURL",
                "AVTransport has no controlURL",
            ),
            (
                "Chromecast 这一版不跳转",
                "Chromecast seeking is not supported yet",
            ),
            (
                "Chromecast 要求设备认证，这一版改在本机播放",
                "Chromecast requires authentication; playing locally",
            ),
            (
                "Chromecast 没有返回媒体通道",
                "Chromecast returned no media channel",
            ),
            ("Chromecast 主机名无效", "Invalid Chromecast host name"),
            (
                "无法解析 Chromecast 消息",
                "Could not decode the Chromecast message",
            ),
            ("cast 消息过长", "Cast message too large"),
        ];
        let mut out = text.to_string();
        for (zh, en) in PAIRS {
            if out.contains(zh) {
                out = out.replace(zh, en);
            }
        }
        out
    }

    fn exclusive_note(&self) -> String {
        #[cfg(windows)]
        {
            if !self.exclusive_note_raw.is_empty() {
                self.exclusive_note_raw.clone()
            } else if self.exclusive_probe_rx.is_some() {
                self.tr().t("exclusive_probing")
            } else {
                String::new()
            }
        }
        #[cfg(not(windows))]
        {
            self.tr().t("exclusive_win_only")
        }
    }

    fn ensure_asio_cache(&mut self) {
        if self.asio_cache.is_some() {
            return;
        }
        let cpal = if crate::engine::output::asio_feature_enabled() {
            crate::engine::output::list_asio_cpal_devices()
        } else {
            Vec::new()
        };
        let drivers = crate::engine::dsd_out::list_asio_drivers();
        self.asio_cache = Some((cpal, drivers));
    }

    fn start_upnp_scan(&mut self) {
        if self.upnp_scanning {
            return;
        }
        self.upnp_scanning = true;
        self.upnp_status = self.tr().t("upnp_scanning");
        let (tx, rx) = mpsc::channel();
        self.upnp_rx = Some(rx);
        std::thread::spawn(move || {
            let upnp = crate::network::discover_upnp(std::time::Duration::from_secs(3));
            let cast = crate::cast::discover_chromecast(std::time::Duration::from_secs(2))
                .unwrap_or_default();
            let result = match upnp {
                Ok(devs) => Ok((devs, cast)),
                Err(e) if cast.is_empty() => Err(format!("{e:#}")),
                Err(_) => Ok((Vec::new(), cast)),
            };
            let _ = tx.send(result);
        });
    }

    fn poll_upnp(&mut self) {
        if let Some(rx) = self.upnp_rx.take() {
            match rx.try_recv() {
                Ok(Ok((devs, cast))) => {
                    let n = devs.len();
                    let cn = cast.len();
                    self.upnp_devices = devs;
                    self.chromecast_devices = cast;
                    self.upnp_scanning = false;
                    self.upnp_status = format!(
                        "{}，{}",
                        self.tr().tf("upnp_ok", n),
                        self.tr().tf("chromecast_n", cn)
                    );
                }
                Ok(Err(e)) => {
                    self.upnp_scanning = false;
                    self.upnp_status = format!("{}: {e}", self.tr().t("upnp_fail"));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.upnp_rx = Some(rx);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.upnp_scanning = false;
                }
            }
        }
        self.poll_upnp_browse();
    }

    fn choose_cast(&mut self, target: Option<crate::cast::CastTarget>) {
        self.cast_target = target.clone();
        self.engine.send(EngineCommand::SetCast(target));
        self.mark_settings();
    }

    fn open_upnp_server(&mut self, location: String) {
        if self.upnp_browse_busy {
            return;
        }
        self.upnp_browse_busy = true;
        self.upnp_status = self.tr().t("upnp_browsing");
        let (tx, rx) = mpsc::channel();
        self.upnp_browse_rx = Some(rx);
        std::thread::spawn(move || {
            let result = (|| {
                let cd = crate::network::resolve_content_directory(&location)
                    .map_err(|e| format!("{e:#}"))?;
                let entries = crate::network::browse_direct_children(&cd, "0")
                    .map_err(|e| format!("{e:#}"))?;
                Ok(UpnpBrowseMsg::Resolved { cd, entries })
            })();
            let _ = tx.send(result);
        });
    }

    fn browse_upnp(&mut self, object_id: String, push_stack: bool) {
        let Some(cd) = self.upnp_cd.clone() else {
            return;
        };
        if self.upnp_browse_busy {
            return;
        }
        if push_stack {
            self.upnp_browse_stack.push(self.upnp_browse_id.clone());
        }
        self.upnp_browse_id = object_id.clone();
        self.upnp_browse_busy = true;
        self.upnp_status = self.tr().t("upnp_browsing");
        let (tx, rx) = mpsc::channel();
        self.upnp_browse_rx = Some(rx);
        std::thread::spawn(move || {
            let result = crate::network::browse_direct_children(&cd, &object_id)
                .map(UpnpBrowseMsg::Entries)
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(result);
        });
    }

    fn play_upnp_item(&mut self, url: String, title: String) {
        if self.upnp_browse_busy {
            return;
        }
        self.upnp_browse_busy = true;
        self.upnp_status = self.tr().t("upnp_caching");
        let (tx, rx) = mpsc::channel();
        self.upnp_browse_rx = Some(rx);
        std::thread::spawn(move || {
            let result = crate::network::cache_media_url(&url, &title)
                .map(|path| UpnpBrowseMsg::CachedPlay { path, title })
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(result);
        });
    }

    fn poll_upnp_browse(&mut self) {
        let Some(rx) = self.upnp_browse_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(msg)) => {
                self.upnp_browse_busy = false;
                match msg {
                    UpnpBrowseMsg::Resolved { cd, entries } => {
                        self.upnp_status = self.tr().tf(
                            "upnp_browse_ok",
                            format!("{} ({})", cd.friendly_name, entries.len()),
                        );
                        self.upnp_cd = Some(cd);
                        self.upnp_browse_id = "0".into();
                        self.upnp_browse_stack.clear();
                        self.upnp_entries = entries;
                    }
                    UpnpBrowseMsg::Entries(entries) => {
                        self.upnp_status = self.tr().tf("upnp_browse_ok", entries.len());
                        self.upnp_entries = entries;
                    }
                    UpnpBrowseMsg::CachedPlay { path, title } => {
                        self.upnp_status = self.tr().tf("upnp_play_ok", &title);
                        // Ensure library has a row so selection / lyrics work.
                        let idx = self
                            .library
                            .tracks
                            .iter()
                            .position(|t| t.path == path)
                            .unwrap_or_else(|| {
                                let mut t = crate::library::Track::from_path(path.clone());
                                if !title.is_empty() {
                                    t.title = title;
                                }
                                self.library.tracks.push(t);
                                self.library.note_tracks_changed();
                                self.mark_persist();
                                self.library.tracks.len() - 1
                            });
                        self.play_index(idx);
                    }
                }
            }
            Ok(Err(e)) => {
                self.upnp_browse_busy = false;
                self.upnp_status = format!("{}: {e}", self.tr().t("upnp_browse_fail"));
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.upnp_browse_rx = Some(rx);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.upnp_browse_busy = false;
            }
        }
    }

    fn poll_duration_probes(&mut self) {
        let mut reapply_rg_idx: Option<usize> = None;
        let mut list_dirty = false;
        while let Ok((path, info)) = self.duration_probe_rx.try_recv() {
            self.duration_probe_inflight.remove(&path);
            let Some(idx) = self
                .library
                .tracks
                .iter()
                .position(|track| track.path == path)
            else {
                continue;
            };
            if let Some(t) = self.library.tracks.get_mut(idx) {
                let mut changed = false;
                // Embedded tags beat the filename heuristic. Empty fields leave
                // the existing filename-derived fallback untouched. Apply once;
                // old library entries have tags_probed=false (serde default).
                if info.tags_probed && !t.tags_probed {
                    let stem = t
                        .path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let mut tag_title = crate::library::strip_track_prefix(&info.title).to_string();
                    // A tag that only repeats `13 Cabaret.dff` still carries the filename index.
                    if !stem.is_empty()
                        && (info.title.trim() == stem.trim() || tag_title == stem.trim())
                    {
                        let from_file = crate::library::song_title_from_filename(stem.trim());
                        if !from_file.is_empty() {
                            tag_title = from_file;
                        }
                    }
                    if !tag_title.is_empty() && tag_title != t.title {
                        t.title = tag_title;
                        list_dirty = true;
                    }
                    let tag_artist = crate::library::clean_artist_label(&info.artist);
                    if !tag_artist.is_empty() && tag_artist != t.artist {
                        t.artist = tag_artist;
                        list_dirty = true;
                    }
                    if !info.album.is_empty() && info.album != t.album {
                        t.album = info.album.clone();
                        list_dirty = true;
                    }
                    if !info.genre.is_empty() && info.genre != t.genre {
                        t.genre = info.genre.clone();
                        list_dirty = true;
                    }
                    // A tag that only repeats the folder must not hide the
                    // performer written in the title.
                    if crate::library::prefer_title_artist(t) {
                        list_dirty = true;
                    }
                    t.tags_probed = true;
                    changed = true;
                }
                if info.duration_secs > 0.05 && t.duration_secs <= 0.05 {
                    t.duration_secs = info.duration_secs;
                    changed = true;
                }
                if info.sample_rate > 0 && t.sample_rate_hz == 0 {
                    t.sample_rate_hz = info.sample_rate;
                    changed = true;
                }
                if info.channels > 0 && t.channels == 0 {
                    t.channels = info.channels;
                    changed = true;
                }
                if info.bit_depth > 0 && t.bit_depth == 0 {
                    t.bit_depth = info.bit_depth;
                    changed = true;
                }
                if info.rg_probed && !t.rg_probed {
                    t.rg_track_gain_db = info.rg_track_gain_db;
                    t.rg_album_gain_db = info.rg_album_gain_db;
                    t.rg_track_peak = info.rg_track_peak;
                    t.rg_album_peak = info.rg_album_peak;
                    t.rg_probed = true;
                    changed = true;
                    if self.selected == Some(idx) {
                        reapply_rg_idx = Some(idx);
                    }
                }
                if changed {
                    self.mark_persist();
                }
            }
        }
        if let Some(idx) = reapply_rg_idx {
            if let Some(t) = self.library.tracks.get(idx).cloned() {
                self.apply_replaygain_for_track(&t);
            }
        }
        if list_dirty {
            self.invalidate_list_view();
        }
    }

    /// Probe a few visible tracks that still lack duration / ReplayGain (non-blocking).
    /// Each frame looks at a short window so a large library is not scanned from the top.
    fn kick_duration_probes(&mut self, indices: &[usize]) {
        if indices.is_empty() {
            return;
        }
        let mut kicked = 0usize;
        let start = self.probe_cursor % indices.len();
        let limit = 256.min(indices.len());
        for step in 0..limit {
            if kicked >= 4 {
                self.probe_cursor = (start + step) % indices.len();
                return;
            }
            let idx = indices[(start + step) % indices.len()];
            let Some(t) = self.library.tracks.get(idx) else {
                continue;
            };
            if self.duration_probe_inflight.contains(&t.path) {
                continue;
            }
            // Probe when duration, bit-depth, ReplayGain, or embedded tags are
            // still unknown. SACD rows already carry their metadata from the ISO.
            let sacd = t.path.to_string_lossy().contains("|SACD|");
            if t.duration_secs > 0.05 && t.bit_depth > 0 && t.rg_probed && (t.tags_probed || sacd) {
                continue;
            }
            let path = t.path.clone();
            self.duration_probe_inflight.insert(path.clone());
            let tx = self.duration_probe_tx.clone();
            std::thread::spawn(move || {
                let info = crate::engine::decoder::probe_info(&path).unwrap_or_default();
                let _ = tx.send((path, info));
            });
            kicked += 1;
        }
        self.probe_cursor = (start + limit) % indices.len();
    }

    fn apply_replaygain_for_track(&mut self, track: &crate::library::Track) {
        let (gain, peak) = match self.dsp.replaygain_mode {
            ReplayGainMode::Off => (0.0_f32, 1.0_f32),
            ReplayGainMode::Track => (
                track
                    .rg_track_gain_db
                    .or(track.rg_album_gain_db)
                    .unwrap_or(0.0),
                track
                    .rg_track_peak
                    .or(track.rg_album_peak)
                    .unwrap_or(1.0)
                    .max(0.01),
            ),
            ReplayGainMode::Album => (
                track
                    .rg_album_gain_db
                    .or(track.rg_track_gain_db)
                    .unwrap_or(0.0),
                track
                    .rg_album_peak
                    .or(track.rg_track_peak)
                    .unwrap_or(1.0)
                    .max(0.01),
            ),
        };
        if (self.dsp.replaygain_gain_db - gain).abs() > 0.001
            || (self.dsp.replaygain_peak - peak).abs() > 0.001
        {
            self.dsp.replaygain_gain_db = gain;
            self.dsp.replaygain_peak = peak;
            self.engine.send(EngineCommand::SetDsp(self.dsp.clone()));
        }
    }

    fn play_index(&mut self, idx: usize) {
        if !self.page_play_pending {
            self.clear_page_play();
        }
        // A single-file album may ship a sidecar .cue instead of per-track
        // files. Treat that image as the CUE playlist, not one long track.
        if let Some(t) = self.library.tracks.get(idx).cloned() {
            // Playing this album leaves the album preview and shows lyrics.
            self.album_preview = false;
            if let Some(cue_idx) = self.auto_open_cue_for_audio(&t.path) {
                self.play_cue(cue_idx);
                return;
            }
        }
        self.cue_index = None;
        self.cue_seek = None;
        self.stem_view = StemKind::Original;
        if let Some(t) = self.library.tracks.get(idx).cloned() {
            self.selected = Some(idx);
            // Re-try cover lookup for this track (prior miss may have been a Z: glitch).
            self.cover_miss.remove(&t.path);
            if let Some(c) = t.cover.as_ref() {
                self.cover_decode_miss.remove(c);
            }
            let name = t
                .path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| t.title.clone());
            self.status_line = format!("▶ 发送播放: {name}");
            self.apply_replaygain_for_track(&t);
            // The engine may already be on this track (OS media echo, the play
            // button and the row click can both fire). Re-sending LoadAndPlay
            // restarts the decode for nothing, so resume instead.
            let snap = self.engine.snapshot();
            let already = snap
                .path
                .as_ref()
                .is_some_and(|p| m3u::same_path(p, &t.path));
            if already && !snap.finished {
                if !snap.playing {
                    self.engine.send(EngineCommand::Resume);
                }
            } else {
                self.engine.send(EngineCommand::LoadAndPlay(t.path.clone()));
            }
            // Defer gapless prime so LoadAndPlay is not followed by another full decode
            // in the same engine burst (keeps "click → sound" snappy).
            self.begin_lyrics_for(&t);
        } else {
            self.status_line = format!("▶ 无效曲目索引 {idx}");
        }
    }

    fn clear_cue(&mut self) {
        self.cue = None;
        self.cue_index = None;
        self.cue_seek = None;
    }

    fn current_cue_track(&self, playing: Option<&Path>) -> Option<&cue::CueTrack> {
        let idx = self.cue_index?;
        let track = self.cue.as_ref()?.tracks.get(idx)?;
        let path = playing?;
        if m3u::same_path(path, &track.audio) {
            Some(track)
        } else {
            None
        }
    }

    /// Slider origin and length. A CUE track shows time inside that track.
    fn cue_slider(&self, _file_pos: f64, file_dur: f64) -> (f64, f64) {
        let file_dur = file_dur.max(0.0);
        let Some(track) = self.current_cue_track(self.engine.snapshot().path.as_deref()) else {
            return (0.0, file_dur);
        };
        let origin = track.start_secs.clamp(0.0, file_dur);
        let end = track
            .end_secs
            .unwrap_or(file_dur)
            .clamp(origin, file_dur.max(origin));
        (origin, (end - origin).max(0.0))
    }

    fn play_cue(&mut self, index: usize) {
        if !self.page_play_pending {
            self.clear_page_play();
        }
        let Some(sheet) = self.cue.clone() else {
            return;
        };
        let Some(track) = sheet.tracks.get(index).cloned() else {
            return;
        };
        self.drop_prime();
        self.cue_index = Some(index);
        if !track.audio.is_file() {
            self.cue_seek = None;
            self.status_line = self.tr().tf("cue_missing", &track.title);
            return;
        }
        self.album_preview = false;
        self.refresh_stems();
        if let Some(lib) = self
            .library
            .tracks
            .iter()
            .find(|t| m3u::same_path(&t.path, &track.audio))
            .cloned()
        {
            self.apply_replaygain_for_track(&lib);
            self.selected = self
                .library
                .tracks
                .iter()
                .position(|t| m3u::same_path(&t.path, &track.audio));
        }
        self.begin_lyrics_for_cue(&sheet, index);
        let snap = self.engine.snapshot();
        let same = snap
            .path
            .as_ref()
            .is_some_and(|p| m3u::same_path(p, &track.audio));
        self.status_line = format!("▶ {}", track.title);
        if same {
            self.cue_seek = None;
            self.engine.send(EngineCommand::Seek(track.start_secs));
            if !snap.playing {
                self.engine.send(EngineCommand::Resume);
            }
            return;
        }
        self.cue_seek = if track.start_secs > 0.15 {
            Some((track.audio.clone(), track.start_secs))
        } else {
            None
        };
        self.engine
            .send(EngineCommand::LoadAndPlay(track.audio.clone()));
    }

    fn play_cue_step(&mut self, dir: i32) {
        let Some(sheet) = self.cue.clone() else {
            return;
        };
        let n = sheet.tracks.len();
        if n == 0 {
            return;
        }
        let cur = self.cue_index.unwrap_or(0).min(n - 1);
        if self.mode == PlaybackMode::RepeatOne && dir > 0 {
            self.play_cue(cur);
            return;
        }
        if dir > 0 && cur + 1 >= n {
            if self.mode == PlaybackMode::RepeatAll {
                self.play_cue(0);
            }
            return;
        }
        if dir < 0 && cur == 0 {
            if self.mode == PlaybackMode::RepeatAll {
                self.play_cue(n - 1);
            } else {
                self.play_cue(0);
            }
            return;
        }
        let next = (cur as isize + dir as isize) as usize;
        self.play_cue(next);
    }

    fn open_cue_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(self.tr().t("cue_filter"), &["cue"])
            .pick_file()
        {
            self.open_cue_files(&[path]);
        }
    }

    fn open_cue_files(&mut self, files: &[PathBuf]) {
        let Some(path) = files.first() else {
            return;
        };
        match cue::load(path) {
            Ok(mut sheet) => {
                let name = sheet.name.clone();
                let n = sheet.tracks.len();
                let missing = sheet.missing;
                if let Some(cue_path) = sheet.path.clone() {
                    for track in &mut sheet.tracks {
                        if let Some(&rating) =
                            self.cue_ratings.get(&cue::rating_key(&cue_path, track))
                        {
                            track.rating = rating.min(5);
                        }
                    }
                }
                let audio: Vec<PathBuf> = sheet
                    .tracks
                    .iter()
                    .filter(|t| t.audio.is_file())
                    .map(|t| t.audio.clone())
                    .collect();
                self.cue = Some(sheet);
                self.cue_index = None;
                self.cue_marked.clear();
                self.cue_mark_anchor = None;
                self.cue_seek = None;
                self.lib_filter = LibFilter::Cue { name: name.clone() };
                self.right_tab = RightTab::Playlist;
                let added = self.library.add_files(audio);
                if added > 0 {
                    self.mark_persist();
                }
                self.status_line = self
                    .tr()
                    .t("cue_opened")
                    .replace("{0}", &name)
                    .replace("{1}", &n.to_string())
                    .replace("{2}", &missing.to_string());
            }
            Err(_) => {
                self.status_line = self.tr().t("cue_fail");
            }
        }
    }

    /// Automatically open a same-directory CUE when `audio` is a single-file
    /// image that the sheet splits into several tracks. Returns the cue track
    /// index that contains the start of that audio file.
    fn auto_open_cue_for_audio(&mut self, audio: &Path) -> Option<usize> {
        if matches!(
            self.lib_filter,
            LibFilter::Cue { .. } | LibFilter::Playlist { .. }
        ) {
            return None;
        }
        let cue_path = cue::find_for_audio(audio)?;
        let sheet = cue::load(&cue_path).ok()?;
        let index = cue::track_at(&sheet.tracks, audio, 0.0).or_else(|| {
            sheet
                .tracks
                .iter()
                .position(|track| m3u::same_path(&track.audio, audio))
        })?;
        self.open_cue_files(&[cue_path]);
        if !matches!(self.lib_filter, LibFilter::Cue { .. }) {
            return None;
        }
        self.cue_index = Some(index);
        Some(index)
    }

    /// When a folder holds one unsplit image and a matching CUE, show the CUE
    /// tracks instead of the single audio file. Folders that already contain
    /// per-track audio are left alone.
    fn auto_open_cue_for_folder(&mut self, folder: &Path) -> bool {
        if !matches!(self.lib_filter, LibFilter::Folder(_)) {
            return false;
        }
        let mut direct: Vec<PathBuf> = self
            .library
            .tracks
            .iter()
            .filter(|track| m3u::same_path(Path::new(&track.folder), folder))
            .map(|track| track.path.clone())
            .collect();
        direct.sort();
        direct.dedup_by(|a, b| m3u::same_path(a, b));
        if direct.len() != 1 || !direct[0].is_file() {
            return false;
        }
        self.auto_open_cue_for_audio(&direct[0]).is_some()
    }

    /// Play / resume in CUE mode using the highlighted cue track. Returns false
    /// when no CUE playlist is active so callers can use their normal path.
    fn cue_play_or_resume(&mut self) -> bool {
        if !matches!(self.lib_filter, LibFilter::Cue { .. }) || self.cue.is_none() {
            return false;
        }
        let snap = self.engine.snapshot();
        let index = self.cue_index.unwrap_or(0);
        let cue_audio = self
            .cue
            .as_ref()
            .and_then(|sheet| sheet.tracks.get(index))
            .map(|track| track.audio.clone());
        let on_this_audio = snap
            .path
            .as_ref()
            .zip(cue_audio.as_ref())
            .is_some_and(|(playing, audio)| m3u::same_path(playing, audio));
        if on_this_audio && !snap.finished {
            self.album_preview = false;
            self.engine.send(EngineCommand::Resume);
        } else {
            self.play_cue(index);
        }
        true
    }

    fn set_cue_track_rating(&mut self, index: usize, rating: u8) {
        let rating = rating.min(5);
        let Some(sheet) = self.cue.as_mut() else {
            return;
        };
        let Some(cue_path) = sheet.path.clone() else {
            return;
        };
        let Some(track) = sheet.tracks.get_mut(index) else {
            return;
        };
        track.rating = rating;
        let key = cue::rating_key(&cue_path, track);
        self.cue_ratings.insert(key, rating);
        self.mark_settings();
    }

    fn set_cue_sheet_rating(&mut self, rating: u8) {
        let rating = rating.min(5);
        let Some(sheet) = self.cue.as_mut() else {
            return;
        };
        let Some(cue_path) = sheet.path.clone() else {
            return;
        };
        for track in &mut sheet.tracks {
            track.rating = rating;
            let key = cue::rating_key(&cue_path, track);
            self.cue_ratings.insert(key, rating);
        }
        self.mark_settings();
    }

    fn save_listening_profile(&mut self) {
        let name: String = self.profile_draft.trim().chars().take(40).collect();
        if name.is_empty() {
            self.status_line = self.tr().t("profile_need_name");
            return;
        }
        let profile = persist::ListenProfile {
            name: name.clone(),
            dsp: self.dsp.clone(),
            eq_preset: self.eq_preset.map(|s| s.to_string()),
            output_device: self.output_device.clone(),
            prefer_exclusive: if cfg!(target_os = "macos") {
                self.prefer_exclusive_windows
            } else {
                self.prefer_exclusive
            },
            follow_source_rate: self.follow_source_rate,
            max_output_rate: self.max_output_rate,
            mac_hog_mode: if cfg!(target_os = "macos") {
                self.prefer_exclusive
            } else {
                self.mac_hog_mode
            },
            dsd_mode: self.dsd_mode.into(),
        };
        if let Some(slot) = self.profiles.iter_mut().find(|p| p.name == name) {
            *slot = profile;
        } else if self.profiles.len() >= 24 {
            self.status_line = self.tr().t("profile_full");
            return;
        } else {
            self.profiles.push(profile);
        }
        self.active_profile = name.clone();
        self.mark_settings();
        self.status_line = self.tr().tf("profile_saved", name);
    }

    fn apply_listening_profile(&mut self, name: &str) {
        let Some(profile) = self.profiles.iter().find(|p| p.name == name).cloned() else {
            return;
        };
        self.dsp = profile.dsp.clone();
        self.eq_preset = profile.eq_preset.as_deref().and_then(eq_preset_key);
        self.apply_dsp();
        let want_exclusive = if cfg!(target_os = "macos") {
            profile.mac_hog_mode
        } else {
            profile.prefer_exclusive
        };
        if self.prefer_exclusive != want_exclusive {
            self.prefer_exclusive = want_exclusive;
            self.engine
                .send(EngineCommand::SetPreferExclusive(want_exclusive));
        }
        if cfg!(target_os = "macos") {
            let follow = profile.follow_source_rate;
            let max_hz = crate::engine::mac_rate::clamp_max_rate(profile.max_output_rate);
            if self.follow_source_rate != follow {
                self.follow_source_rate = follow;
                self.engine.send(EngineCommand::SetFollowSourceRate(follow));
            }
            if self.max_output_rate != max_hz {
                self.max_output_rate = max_hz;
                self.engine.send(EngineCommand::SetMaxOutputRate(max_hz));
            }
        }
        let mode = crate::engine::dsd_out::DsdOutputMode::from(profile.dsd_mode);
        if self.dsd_mode != mode {
            self.dsd_mode = mode;
            self.engine.send(EngineCommand::SetDsdMode(mode));
        }
        if self.output_device != profile.output_device {
            self.set_output_device(profile.output_device.clone());
        }
        if let Some(idx) = self.selected {
            if let Some(track) = self.library.tracks.get(idx).cloned() {
                self.apply_replaygain_for_track(&track);
            }
        }
        self.active_profile = profile.name.clone();
        self.mark_settings();
        self.status_line = self.tr().tf("profile_applied", profile.name);
    }

    fn delete_listening_profile(&mut self, name: &str) {
        self.profiles.retain(|p| p.name != name);
        if self.active_profile == name {
            self.active_profile.clear();
        }
        self.mark_settings();
        self.status_line = self.tr().tf("profile_deleted", name);
    }

    fn paint_profiles(&mut self, ui: &mut egui::Ui) {
        let tr = self.tr();
        ui.label(
            egui::RichText::new(tr.t("profiles_hint"))
                .color(theme::TEXT_DIM())
                .small(),
        );
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.profile_draft)
                    .id(egui::Id::new("hifi_profile_name"))
                    .desired_width(140.0)
                    .hint_text(tr.t("profile_name")),
            );
            if ui.button(tr.t("profile_save")).clicked() {
                self.save_listening_profile();
            }
        });
        let names: Vec<String> = self.profiles.iter().map(|p| p.name.clone()).collect();
        let mut apply: Option<String> = None;
        let mut delete: Option<String> = None;
        for name in names {
            ui.horizontal(|ui| {
                let selected = self.active_profile == name;
                if ui
                    .selectable_label(
                        selected,
                        egui::RichText::new(&name).color(theme::TEXT_BRIGHT()),
                    )
                    .clicked()
                    && !selected
                {
                    apply = Some(name.clone());
                }
                if ui.button(tr.t("profile_delete")).clicked() {
                    delete = Some(name.clone());
                }
            });
        }
        if let Some(name) = apply {
            self.apply_listening_profile(&name);
        }
        if let Some(name) = delete {
            self.delete_listening_profile(&name);
        }
    }

    fn begin_lyrics_query(
        &mut self,
        query: lyrics::LyricsQuery,
        local_path: PathBuf,
        pick: LyricsPick,
    ) {
        self.lyrics_seq = self.lyrics_seq.wrapping_add(1);
        let request_id = self.lyrics_seq;
        let key = query.key.clone();
        let sidecar_stem = query.sidecar_stem.clone();
        self.lyrics_key = Some(key.clone());
        self.lyrics_query = Some(query);
        self.lyrics_local_path = Some(local_path.clone());
        self.lyrics_pick = pick;
        self.lyrics_offset_secs = self
            .lyrics_offsets
            .get(&key)
            .copied()
            .unwrap_or(0.0)
            .clamp(-30.0, 30.0);
        self.lyrics = LyricsDoc::default();
        self.lyrics_track_relative = false;
        // Never stat the audio's folder on the UI thread: a stalled network
        // share would freeze the window on every track change. Check the
        // sidecar .lrc in the background, then fall back to the network.
        self.lyrics_need_duration_retry = false;
        self.lyrics_status = self.tr().t("lyrics_loading");
        match pick {
            LyricsPick::Auto | LyricsPick::Local => {
                let tx = self.lyrics_tx.clone();
                // A lyric fetched earlier and kept in the data directory
                // counts for the automatic choice, not for "local file only".
                let use_cache = pick == LyricsPick::Auto;
                let track_relative_cache = self
                    .lyrics_query
                    .as_ref()
                    .is_some_and(|query| query.start_secs.is_some());
                std::thread::Builder::new()
                    .name("lyrics-local".into())
                    .spawn(move || {
                        let loaded = lyrics::load_local_info(&local_path, sidecar_stem.as_deref());
                        let (track_relative, doc) = match loaded {
                            Some((doc, track_relative)) => (track_relative, Some(doc)),
                            None if use_cache => (track_relative_cache, lyrics::load_cached(&key)),
                            None => (false, None),
                        };
                        let _ = tx.send(lyrics::LyricsMsg::LocalChecked {
                            track_key: key.clone(),
                            request_id,
                            track_relative,
                            doc,
                        });
                    })
                    .ok();
            }
            LyricsPick::Online(_) => {
                self.lyrics_need_duration_retry = true;
            }
        }
    }

    fn begin_lyrics_for(&mut self, track: &crate::library::Track) {
        // A CUE track is a range in one image. The library row is the image,
        // so look up lyrics with the title/performer/album shown in the sheet.
        if let Some(cue_track) = self.current_cue_track(Some(&track.path)).cloned() {
            if let Some(sheet) = self.cue.clone() {
                let query = lyrics::LyricsQuery::from_cue(&sheet, &cue_track, Some(track));
                if self.lyrics_key.as_deref() == Some(query.key.as_str()) {
                    return;
                }
                self.begin_lyrics_query(query, track.path.clone(), LyricsPick::Auto);
                return;
            }
        }
        let query = lyrics::LyricsQuery::from_track(track);
        if self.lyrics_key.as_deref() == Some(query.key.as_str())
            && (self.lyrics_pick != LyricsPick::Auto || !self.lyrics.lines.is_empty())
        {
            return;
        }
        self.begin_lyrics_query(query, track.path.clone(), LyricsPick::Auto);
    }

    /// Lyrics for one CUE track, using the metadata displayed in its playlist.
    fn begin_lyrics_for_cue(&mut self, sheet: &cue::CueSheet, index: usize) {
        let Some(cue_track) = sheet.tracks.get(index) else {
            return;
        };
        let fallback = self
            .library
            .tracks
            .iter()
            .find(|track| m3u::same_path(&track.path, &cue_track.audio));
        let query = lyrics::LyricsQuery::from_cue(sheet, cue_track, fallback);
        let local_path = cue_track.audio.clone();
        self.begin_lyrics_query(query, local_path, LyricsPick::Auto);
    }

    /// Re-run the current track's lookup against one manually picked source.
    fn request_lyrics_pick(&mut self, pick: LyricsPick) {
        let (query, local_path) = match (self.lyrics_query.clone(), self.lyrics_local_path.clone())
        {
            (Some(query), Some(path)) => (query, path),
            _ => {
                let Some(track) = self
                    .selected
                    .and_then(|index| self.library.tracks.get(index))
                    .cloned()
                else {
                    return;
                };
                (lyrics::LyricsQuery::from_track(&track), track.path.clone())
            }
        };
        self.begin_lyrics_query(query, local_path, pick);
    }

    fn lyrics_provider_label(&self, id: &str) -> String {
        lyrics::LyricsProvider::from_id(id)
            .map(|provider| self.tr().t(provider.label_key()))
            .unwrap_or_else(|| id.to_string())
    }

    /// Persist a fetched online lyric next to the audio file. Long containers
    /// use the track-numbered sidecar stem from `LyricsQuery`.
    fn save_lyrics_async(&self) {
        if self.lyrics.lines.is_empty() {
            return;
        }
        let (Some(query), Some(audio_path)) =
            (self.lyrics_query.as_ref(), self.lyrics_local_path.as_ref())
        else {
            return;
        };
        let doc = self.lyrics.clone();
        let audio_path = audio_path.clone();
        let sidecar_stem = query.sidecar_stem.clone();
        let key = query.key.clone();
        let into_music_folder = self.online.save_to_music_folders;
        let _ = std::thread::Builder::new()
            .name("lyrics-save".into())
            .spawn(move || {
                if into_music_folder {
                    let _ = lyrics::save_local(&doc, &audio_path, sidecar_stem.as_deref());
                } else {
                    let _ = lyrics::save_cached(&doc, &key);
                }
            });
    }

    /// Adjust lyrics timeline: positive = earlier (向前), negative = later (向后).
    fn nudge_lyrics_offset(&mut self, delta: f64) {
        let next = (self.lyrics_offset_secs + delta).clamp(-30.0, 30.0);
        if (next - self.lyrics_offset_secs).abs() < 0.001 {
            return;
        }
        self.lyrics_offset_secs = next;
        if let Some(key) = self.lyrics_key.clone() {
            if next.abs() < 0.001 {
                self.lyrics_offsets.remove(&key);
                self.lyrics_offset_secs = 0.0;
            } else {
                self.lyrics_offsets.insert(key, next);
            }
            self.mark_settings();
        }
    }

    fn reset_lyrics_offset(&mut self) {
        if self.lyrics_offset_secs.abs() < 0.001 && self.lyrics_key.is_none() {
            return;
        }
        self.lyrics_offset_secs = 0.0;
        if let Some(key) = self.lyrics_key.as_ref() {
            self.lyrics_offsets.remove(key);
        }
        self.mark_settings();
    }

    /// A numbered CUE lyric is already one song. A container-wide sidecar
    /// covers the whole image, so only the current track's lines are shown.
    fn lyrics_for_current_range(
        &self,
        doc: lyrics::LyricsDoc,
        track_relative: bool,
        duration_secs: f64,
    ) -> lyrics::LyricsDoc {
        if track_relative {
            return doc;
        }
        let Some(start) = self
            .lyrics_query
            .as_ref()
            .and_then(|query| query.start_secs)
        else {
            return doc;
        };
        let end = self
            .lyrics_query
            .as_ref()
            .and_then(|query| query.end_secs)
            .or_else(|| (duration_secs > 1.0).then_some(duration_secs));
        lyrics::slice_to_range(&doc, start, end)
    }

    fn poll_lyrics(&mut self, duration_secs: f64) {
        while let Ok(msg) = self.lyrics_rx.try_recv() {
            match msg {
                LyricsMsg::Ready {
                    track_key,
                    request_id,
                    doc,
                } => {
                    if self.lyrics_key.as_deref() == Some(track_key.as_str())
                        && request_id == self.lyrics_seq
                    {
                        self.lyrics = doc;
                        self.lyrics_track_relative = self
                            .lyrics_query
                            .as_ref()
                            .is_some_and(|query| query.start_secs.is_some());
                        self.lyrics_need_duration_retry = false;
                        self.lyrics_status = match self.lyrics.source {
                            LyricsSource::Local => self.tr().t("lyrics_local"),
                            LyricsSource::Network => {
                                if self.lyrics.provider.is_empty() {
                                    self.tr().t("lyrics_network")
                                } else {
                                    let provider =
                                        self.lyrics_provider_label(&self.lyrics.provider);
                                    format!("{} · {}", self.tr().t("lyrics_network"), provider)
                                }
                            }
                            LyricsSource::None => String::new(),
                        };
                        if self.lyrics.source == LyricsSource::Network {
                            self.save_lyrics_async();
                        }
                    }
                }
                LyricsMsg::Failed {
                    track_key,
                    request_id,
                    message,
                } => {
                    if self.lyrics_key.as_deref() == Some(track_key.as_str())
                        && request_id == self.lyrics_seq
                        && self.lyrics.lines.is_empty()
                    {
                        self.lyrics_need_duration_retry = false;
                        self.lyrics_status = if message.is_empty()
                            || message.contains("no lyrics")
                            || message.contains("no songs")
                            || message.contains("no hits")
                            || message.contains("no matching")
                            || message.contains("empty")
                        {
                            self.tr().t("lyrics_none")
                        } else {
                            message
                        };
                    }
                }
                LyricsMsg::LocalChecked {
                    track_key,
                    request_id,
                    track_relative,
                    doc,
                } => {
                    if self.lyrics_key.as_deref() == Some(track_key.as_str())
                        && request_id == self.lyrics_seq
                    {
                        if let Some(doc) = doc {
                            let doc =
                                self.lyrics_for_current_range(doc, track_relative, duration_secs);
                            if doc.lines.is_empty() {
                                if self.lyrics_pick == LyricsPick::Local {
                                    self.lyrics_need_duration_retry = false;
                                    self.lyrics_status = self.tr().t("lyrics_local_missing");
                                } else {
                                    self.lyrics_need_duration_retry = true;
                                }
                            } else {
                                self.lyrics_status = if doc.source == LyricsSource::Network {
                                    self.tr().t("lyrics_network")
                                } else {
                                    self.tr().t("lyrics_local")
                                };
                                self.lyrics = doc;
                                self.lyrics_track_relative = track_relative;
                                self.lyrics_need_duration_retry = false;
                            }
                        } else if self.lyrics_pick == LyricsPick::Local {
                            self.lyrics_need_duration_retry = false;
                            self.lyrics_status = self.tr().t("lyrics_local_missing");
                        } else {
                            // No local file: allow the network lookup once the
                            // engine knows the duration.
                            self.lyrics_need_duration_retry = true;
                        }
                    }
                }
            }
        }
        if self.lyrics_need_duration_retry
            && matches!(self.lyrics_pick, LyricsPick::Auto | LyricsPick::Online(_))
        {
            if let Some(query) = self.lyrics_query.clone() {
                let lookup_duration = query.duration(duration_secs);
                // Picking a source by hand is a request in itself. The
                // automatic lookup waits until the choices were confirmed and
                // then asks only the sources that are switched on.
                let providers = match self.lyrics_pick {
                    LyricsPick::Online(provider) => vec![provider],
                    _ => self.online.auto_lyrics_providers(),
                };
                let waiting_for_notice =
                    self.lyrics_pick == LyricsPick::Auto && !self.online.notice_seen;
                if self.lyrics_key.as_deref() == Some(query.key.as_str())
                    && lookup_duration >= 1.0
                    && waiting_for_notice
                {
                    // Nothing is sent before the first-use notice is answered;
                    // the lookup starts as soon as it is.
                    self.lyrics_status = self.tr().t("lyrics_none");
                } else if self.lyrics_key.as_deref() == Some(query.key.as_str())
                    && lookup_duration >= 1.0
                {
                    self.lyrics_need_duration_retry = false;
                    if providers.is_empty() {
                        self.lyrics_status = self.tr().t("lyrics_online_off");
                    } else {
                        lyrics::fetch_async(
                            query.key,
                            self.lyrics_seq,
                            query.title,
                            query.artist,
                            query.album,
                            lookup_duration,
                            providers,
                            self.lyrics_tx.clone(),
                        );
                    }
                }
            }
        }
    }

    fn visible_indices(&mut self) -> Vec<usize> {
        self.rebuild_visible_cache();
        self.visible_rows.clone()
    }

    fn rebuild_visible_cache(&mut self) {
        self.refresh_playlist_rows();
        let gen = self.library.generation();
        if self.list_cache_valid
            && self.list_cache_gen == gen
            && self.list_cache_query == self.query
            && self.list_cache_filter == self.lib_filter
        {
            return;
        }
        let q = self.query.trim().to_lowercase();
        if !q.is_empty()
            && (self.search_blob_gen != gen || self.search_blobs.len() != self.library.tracks.len())
        {
            self.search_blobs = self.library.tracks.iter().map(search_text).collect();
            self.search_blob_gen = gen;
        }
        let blobs = if q.is_empty() {
            None
        } else {
            Some(self.search_blobs.as_slice())
        };
        self.visible_rows = match &self.lib_filter {
            LibFilter::Cue { .. } => Vec::new(),
            LibFilter::Playlist { .. } => {
                if q.is_empty() {
                    self.playlist_rows.clone()
                } else {
                    self.playlist_rows
                        .iter()
                        .copied()
                        .filter(|&idx| {
                            blobs
                                .and_then(|rows| rows.get(idx))
                                .is_some_and(|blob| blob.contains(&q))
                        })
                        .collect()
                }
            }
            LibFilter::All => self.library.filtered_with(&self.query, None, false, blobs),
            LibFilter::Favorites => self.library.filtered_with(&self.query, None, true, blobs),
            LibFilter::Folder(path) => {
                self.library
                    .filtered_with(&self.query, Some(path.as_path()), false, blobs)
            }
        };
        self.list_cache_valid = true;
        self.list_cache_gen = gen;
        self.list_cache_query = self.query.clone();
        self.list_cache_filter = self.lib_filter.clone();
    }

    /// Map playlist paths onto current library indices. Rewrites paths to the
    /// stored library path so later frames compare equal without allocating.
    fn refresh_playlist_rows(&mut self) {
        let Some(paths) = (match &self.lib_filter {
            LibFilter::Playlist { paths, .. } => Some(paths.clone()),
            _ => None,
        }) else {
            self.playlist_rows.clear();
            return;
        };
        let fresh = paths.len() == self.playlist_rows.len()
            && paths.iter().zip(&self.playlist_rows).all(|(path, &idx)| {
                self.library
                    .tracks
                    .get(idx)
                    .is_some_and(|track| track.path == *path)
            });
        if fresh {
            return;
        }
        let mut by_path: HashMap<String, usize> = HashMap::with_capacity(self.library.tracks.len());
        for (idx, track) in self.library.tracks.iter().enumerate() {
            by_path.entry(m3u::path_key(&track.path)).or_insert(idx);
        }
        let mut rows = Vec::with_capacity(paths.len());
        let mut canon = Vec::with_capacity(paths.len());
        for path in &paths {
            let Some(&idx) = by_path.get(&m3u::path_key(path)) else {
                continue;
            };
            let Some(track) = self.library.tracks.get(idx) else {
                continue;
            };
            canon.push(track.path.clone());
            rows.push(idx);
        }
        self.playlist_rows = rows;
        if let LibFilter::Playlist { paths, .. } = &mut self.lib_filter {
            *paths = canon;
        }
    }

    fn set_play_mode(&mut self, mode: PlaybackMode) {
        self.mode = mode;
        self.shuffle = matches!(mode, PlaybackMode::Shuffle);
        self.engine.send(EngineCommand::SetMode(mode));
        self.prime_following_track();
    }

    /// Ask the engine to prepare the track after this one. Repeat requests
    /// for the same file within a second are dropped: several callers fire in
    /// one frame (a queue edit, a mode change, the end of a page), and the
    /// engine would otherwise log and inspect the same track twice.
    fn prime_next_track(&mut self, path: PathBuf) {
        if prime_should_skip(self.prime_request.as_ref(), &path, Instant::now()) {
            return;
        }
        self.prime_request = Some((path.clone(), Instant::now()));
        self.engine.send(EngineCommand::PrimeNext(path));
    }

    fn drop_prime(&mut self) {
        self.prime_request = None;
        self.engine.send(EngineCommand::DropPrime);
    }

    fn prime_following_track(&mut self) {
        if self.cue_index.is_some() && matches!(self.lib_filter, LibFilter::Cue { .. }) {
            self.drop_prime();
            return;
        }
        if matches!(self.sleep, SleepPlan::EndOfTrack) {
            self.drop_prime();
            return;
        }
        if self.mode != PlaybackMode::RepeatOne {
            while let Some(item) = self.play_queue.front().cloned() {
                match item {
                    QueueItem::Library(path) => {
                        if self
                            .library
                            .tracks
                            .iter()
                            .any(|track| m3u::same_path(&track.path, &path))
                        {
                            self.prime_next_track(path);
                            return;
                        }
                        self.play_queue.pop_front();
                    }
                    QueueItem::Cue(_) => {
                        // A CUE item is a range; priming the whole image would
                        // play the wrong audio. Play it through the normal queue path.
                        self.drop_prime();
                        return;
                    }
                }
            }
        }
        let Some(next_idx) = self.next_visible_index(1) else {
            // Nothing to follow (end of list, or shuffle with an empty queue).
            // Drop a stale prime so a removed queue head cannot still gapless-start.
            self.drop_prime();
            return;
        };
        if let Some(t) = self.library.tracks.get(next_idx) {
            self.prime_next_track(t.path.clone());
        } else {
            self.drop_prime();
        }
    }

    fn arm_queue_skip(&mut self) {
        self.skip_queue_pop = true;
        self.skip_anchor_cmd = self.last_engine_cmd.clone();
    }

    /// Play one queued item. Returns false for a missing library file so the
    /// caller can drop it and try the next queued item.
    fn play_queued_item(&mut self, item: QueueItem) -> bool {
        match item {
            QueueItem::Library(path) => {
                let Some(idx) = self
                    .library
                    .tracks
                    .iter()
                    .position(|track| m3u::same_path(&track.path, &path))
                else {
                    return false;
                };
                let changed = self
                    .engine
                    .snapshot()
                    .path
                    .as_ref()
                    .is_none_or(|playing| !m3u::same_path(playing, &path));
                if changed {
                    self.arm_queue_skip();
                }
                self.play_index(idx);
                true
            }
            QueueItem::Cue(cue_item) => {
                let same_sheet = self
                    .cue
                    .as_ref()
                    .and_then(|sheet| sheet.path.as_deref())
                    .is_some_and(|path| m3u::same_path(path, &cue_item.cue_path));
                if !same_sheet {
                    self.open_cue_files(std::slice::from_ref(&cue_item.cue_path));
                }
                let Some((index, target)) = self.cue.as_ref().and_then(|sheet| {
                    if !sheet
                        .path
                        .as_deref()
                        .is_some_and(|path| m3u::same_path(path, &cue_item.cue_path))
                    {
                        return None;
                    }
                    let index = sheet
                        .tracks
                        .iter()
                        .position(|track| track.number == cue_item.track_number)?;
                    Some((index, sheet.tracks[index].audio.clone()))
                }) else {
                    return false;
                };
                let changed = self
                    .engine
                    .snapshot()
                    .path
                    .as_ref()
                    .is_none_or(|playing| !m3u::same_path(playing, &target));
                if changed {
                    self.arm_queue_skip();
                }
                self.play_cue(index);
                true
            }
        }
    }

    fn enqueue(&mut self, idx: usize, front: bool) {
        let Some(track) = self.library.tracks.get(idx) else {
            return;
        };
        let title = track.title.clone();
        let path = track.path.clone();
        if front {
            self.play_queue.push_front(QueueItem::Library(path));
            self.status_line = self.tr().tf("queue_next_ok", title);
        } else {
            self.play_queue.push_back(QueueItem::Library(path));
            self.status_line = self.tr().tf("queue_added", title);
        }
        self.prime_following_track();
    }

    /// Queue one track from the open CUE sheet. The item stores the sheet path
    /// and track number, so it still resolves if the sheet is reopened later.
    fn enqueue_cue(&mut self, index: usize, front: bool) {
        let Some(sheet) = self.cue.as_ref() else {
            return;
        };
        let Some(cue_path) = sheet.path.clone() else {
            return;
        };
        let Some(track) = sheet.tracks.get(index) else {
            return;
        };
        let title = track.title.clone();
        let artist = if !track.performer.trim().is_empty() {
            track.performer.clone()
        } else {
            sheet.performer.clone()
        };
        let item = QueueItem::Cue(CueQueueItem {
            cue_path,
            track_number: track.number,
            title: title.clone(),
            artist,
        });
        if front {
            self.play_queue.push_front(item);
            self.status_line = self.tr().tf("queue_next_ok", title);
        } else {
            self.play_queue.push_back(item);
            self.status_line = self.tr().tf("queue_added", title);
        }
        self.prime_following_track();
    }

    fn arm_sleep_minutes(&mut self, mins: u64) {
        self.sleep = SleepPlan::minutes_from_now(mins);
        self.status_line = self.tr().tf("sleep_started", mins);
    }

    fn arm_sleep_end_of_track(&mut self) {
        self.sleep = SleepPlan::EndOfTrack;
        self.drop_prime();
        self.status_line = self.tr().t("sleep_end_armed");
    }

    fn cancel_sleep(&mut self) {
        if matches!(self.sleep, SleepPlan::Off) {
            return;
        }
        self.sleep = SleepPlan::Off;
        self.prime_following_track();
        self.status_line = self.tr().t("sleep_off");
    }

    fn fire_sleep(&mut self) {
        self.sleep = SleepPlan::Off;
        self.advance_armed = false;
        self.drop_prime();
        self.engine.send(EngineCommand::Pause);
        self.status_line = self.tr().t("sleep_fired");
    }

    fn poll_sleep(&mut self, ctx: &egui::Context, snap_finished: bool) {
        if self.sleep.due(Instant::now()) {
            self.fire_sleep();
            return;
        }
        if matches!(self.sleep, SleepPlan::EndOfTrack) && snap_finished && self.advance_armed {
            self.fire_sleep();
            return;
        }
        if matches!(self.sleep, SleepPlan::Deadline(_)) {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    fn sleep_menu(&mut self, ui: &mut egui::Ui) {
        let tr = self.tr();
        let label = match self.sleep {
            SleepPlan::Off => tr.t("sleep"),
            SleepPlan::Deadline(deadline) => {
                let left = deadline.saturating_duration_since(Instant::now());
                tr.tf("sleep_left", format_time(left.as_secs_f64()))
            }
            SleepPlan::EndOfTrack => tr.t("sleep_end_short"),
        };
        ui.menu_button(
            egui::RichText::new(label).color(theme::TEXT_BRIGHT()),
            |ui| {
                for mins in [15_u64, 30, 45, 60, 90] {
                    if ui.button(tr.tf("sleep_min", mins)).clicked() {
                        self.arm_sleep_minutes(mins);
                        ui.close_menu();
                    }
                }
                if ui.button(tr.t("sleep_end_track")).clicked() {
                    self.arm_sleep_end_of_track();
                    ui.close_menu();
                }
                if !matches!(self.sleep, SleepPlan::Off)
                    && ui.button(tr.t("sleep_cancel")).clicked()
                {
                    self.cancel_sleep();
                    ui.close_menu();
                }
            },
        );
    }

    fn draw_queue_panel(&mut self, ui: &mut egui::Ui, tr: &crate::i18n::Tr) {
        ui.horizontal(|ui| {
            if ui.button(tr.t("queue_clear")).clicked() {
                self.play_queue.clear();
                self.prime_following_track();
            }
            let cue_current = if matches!(self.lib_filter, LibFilter::Cue { .. }) {
                self.cue_index
            } else {
                None
            };
            if (self.selected.is_some() || cue_current.is_some())
                && ui.button(tr.t("queue_add_current")).clicked()
            {
                if let Some(index) = cue_current {
                    self.enqueue_cue(index, false);
                } else if let Some(idx) = self.selected {
                    self.enqueue(idx, false);
                }
            }
        });
        if self.play_queue.is_empty() {
            ui.label(
                egui::RichText::new(tr.t("queue_empty"))
                    .color(theme::TEXT_DIM())
                    .small(),
            );
            return;
        }
        let remove_label = tr.t("queue_remove");
        let items: Vec<QueueItem> = self.play_queue.items().to_vec();
        let mut remove_at: Option<usize> = None;
        let mut play_at: Option<usize> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (row, item) in items.iter().enumerate() {
                    let title = match item {
                        QueueItem::Library(path) => self
                            .library
                            .tracks
                            .iter()
                            .find(|track| m3u::same_path(&track.path, path))
                            .map(|track| track.title.clone())
                            .unwrap_or_else(|| {
                                path.file_name()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| path.display().to_string())
                            }),
                        QueueItem::Cue(cue) => cue.title.clone(),
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!("{:>2}", row + 1))
                                .monospace()
                                .small()
                                .color(theme::TEXT_DIM()),
                        );
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(&title).color(theme::TEXT_BRIGHT()),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
                            play_at = Some(row);
                        }
                        if ui.button(&remove_label).clicked() {
                            remove_at = Some(row);
                        }
                    });
                }
            });
        if play_at.is_some() {
            remove_at = None;
        }
        if let Some(row) = play_at {
            let item = self.play_queue.items().get(row).cloned();
            self.play_queue.remove(row);
            if let Some(item) = item {
                let _ = self.play_queued_item(item);
            }
            self.prime_following_track();
        } else if let Some(row) = remove_at {
            self.play_queue.remove(row);
            self.prime_following_track();
        }
    }

    fn next_visible_index(&mut self, dir: i32) -> Option<usize> {
        let indices = self.visible_indices();
        if indices.is_empty() {
            return None;
        }
        let cur_pos = self
            .selected
            .and_then(|s| indices.iter().position(|&i| i == s))
            .unwrap_or(0);
        let n = indices.len();
        let shuffle = self.shuffle || self.mode == PlaybackMode::Shuffle;
        if shuffle {
            return None;
        }
        let next_pos = if self.mode == PlaybackMode::RepeatOne && dir > 0 {
            cur_pos
        } else {
            let i = cur_pos as isize + dir as isize;
            if i < 0 {
                if self.mode == PlaybackMode::RepeatAll {
                    n - 1
                } else {
                    return None; // already at first — no wrap
                }
            } else if i as usize >= n {
                if self.mode == PlaybackMode::RepeatAll {
                    0
                } else {
                    return None; // already at last — no wrap
                }
            } else {
                i as usize
            }
        };
        indices.get(next_pos).copied()
    }

    fn play_next(&mut self, dir: i32) {
        if dir > 0 && self.mode != PlaybackMode::RepeatOne {
            while let Some(item) = self.play_queue.pop_front() {
                if self.play_queued_item(item) {
                    return;
                }
            }
        }
        if matches!(self.lib_filter, LibFilter::Cue { .. }) && self.cue.is_some() {
            self.play_cue_step(dir);
            return;
        }
        let indices = self.visible_indices();
        if indices.is_empty() {
            return;
        }
        let cur_pos = self
            .selected
            .and_then(|s| indices.iter().position(|&i| i == s))
            .unwrap_or(0);
        let n = indices.len();
        let shuffle = self.shuffle || self.mode == PlaybackMode::Shuffle;
        let next_pos = if shuffle && !(self.mode == PlaybackMode::RepeatOne && dir > 0) {
            use std::collections::hash_map::DefaultHasher;
            use std::hash::{Hash, Hasher};
            let mut h = DefaultHasher::new();
            cur_pos.hash(&mut h);
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
                .hash(&mut h);
            (h.finish() as usize) % n
        } else if self.mode == PlaybackMode::RepeatOne && dir > 0 {
            cur_pos
        } else {
            let i = cur_pos as isize + dir as isize;
            if i < 0 {
                if self.mode == PlaybackMode::RepeatAll || shuffle {
                    n - 1
                } else {
                    // Sequential/RepeatOne at the first track: no wrap and no restart.
                    return;
                }
            } else if i as usize >= n {
                if self.mode == PlaybackMode::RepeatAll || shuffle {
                    0
                } else {
                    // Sequential at the last track: stop here instead of reloading
                    // the last track forever. The engine holds the finished session;
                    // the play button can still restart it on demand.
                    return;
                }
            } else {
                i as usize
            }
        };
        self.play_index(indices[next_pos]);
    }

    fn import_files(&mut self) {
        let filter = self.tr().t("audio_filter");
        if let Some(files) = rfd::FileDialog::new()
            .add_filter(
                &filter,
                &[
                    "mp3", "flac", "wav", "ogg", "opus", "m4a", "aac", "aiff", "dsf", "dff", "iso",
                ],
            )
            .pick_files()
        {
            self.import_paths(files, Vec::new());
        }
    }

    fn import_folder(&mut self) {
        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
            self.status_line = self.tr().t("importing");
            self.import_paths(Vec::new(), vec![folder]);
        }
    }

    fn import_library_dialog(&mut self) {
        let filter = self.tr().t("library_filter");
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(&filter, &["json", "bak", "bak2"])
            .pick_file()
        {
            self.import_library_file(&path);
        }
    }

    fn import_library_file(&mut self, path: &Path) {
        match persist::read_state_file(path) {
            Ok(mut state) => {
                persist::repair_library_text(&mut state.library);
                let keep_path = self
                    .selected
                    .and_then(|i| self.library.tracks.get(i).map(|t| t.path.clone()));
                let (tracks, roots) = self.library.merge_imported(state.library);
                if tracks > 0 || roots > 0 {
                    self.selected = keep_path
                        .and_then(|p| self.library.tracks.iter().position(|t| t.path == p));
                    self.invalidate_list_view();
                    self.cover_miss.clear();
                    self.cover_decode_miss.clear();
                    self.status_line = self.tr().tf2("lib_imported", tracks, roots);
                    self.mark_persist();
                    // Import must survive an immediate exit: wait for any older
                    // background snapshot, then write the merged catalog now.
                    self.wait_for_library_save();
                    self.save_state_now();
                    if self.persist_dirty {
                        self.status_line = self.tr().t("lib_save_failed");
                    }
                } else {
                    self.status_line = self.tr().t("lib_import_empty");
                }
            }
            Err(e) => {
                self.status_line = self.tr().tf("lib_import_fail", format!("{e:#}"));
            }
        }
    }

    fn open_m3u_dialog(&mut self) {
        let filter = self.tr().t("m3u_filter");
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(&filter, &["m3u8", "m3u"])
            .pick_file()
        {
            self.open_m3u_files(&[path]);
        }
    }

    fn save_m3u_dialog(&mut self) {
        if matches!(self.lib_filter, LibFilter::Cue { .. }) {
            self.status_line = self.tr().t("cue_not_m3u");
            return;
        }
        self.refresh_playlist_rows();
        let indices = match &self.lib_filter {
            LibFilter::Playlist { .. } => self.playlist_rows.clone(),
            _ => self.visible_indices(),
        };
        if indices.is_empty() {
            self.status_line = self.tr().t("m3u_save_empty");
            return;
        }
        let default_name = self.default_m3u_name();
        let filter = self.tr().t("m3u_filter");
        let Some(mut path) = rfd::FileDialog::new()
            .add_filter(&filter, &["m3u8"])
            .set_file_name(&default_name)
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("m3u8");
        }
        let items: Vec<m3u::M3uItem> = indices
            .iter()
            .filter_map(|&idx| {
                let track = self.library.tracks.get(idx)?;
                Some(m3u::M3uItem {
                    path: track.path.clone(),
                    artist: track.artist.clone(),
                    title: track.title.clone(),
                    duration_secs: track.duration_secs,
                })
            })
            .collect();
        let text = m3u::write_m3u(&items);
        match std::fs::write(&path, text.as_bytes()) {
            Ok(()) => {
                let name = path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| default_name);
                self.status_line = self
                    .tr()
                    .t("m3u_saved")
                    .replace("{0}", &name)
                    .replace("{1}", &items.len().to_string());
            }
            Err(_) => {
                self.status_line = self.tr().t("m3u_write_fail");
            }
        }
    }

    fn default_m3u_name(&self) -> String {
        let stem = match &self.lib_filter {
            LibFilter::Playlist { name, .. } => Path::new(name)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned()),
            LibFilter::Folder(path) => path.file_name().map(|s| s.to_string_lossy().into_owned()),
            LibFilter::Cue { name } => Some(name.clone()),
            LibFilter::All | LibFilter::Favorites => None,
        };
        match stem {
            Some(stem) if !stem.trim().is_empty() => format!("{}.m3u8", stem.trim()),
            _ => "playlist.m3u8".into(),
        }
    }

    /// Load one or more playlists as the session queue, in file order.
    fn open_m3u_files(&mut self, files: &[PathBuf]) {
        self.clear_cue();
        let mut known: HashMap<String, PathBuf> = HashMap::with_capacity(self.library.tracks.len());
        for track in &self.library.tracks {
            known
                .entry(m3u::path_key(&track.path))
                .or_insert_with(|| track.path.clone());
        }
        let mut parsed_paths = Vec::new();
        let mut skipped_remote = 0usize;
        let mut missing = 0usize;
        let mut name = String::new();
        let mut any_read = false;
        for file in files {
            let bytes = match std::fs::read(file) {
                Ok(bytes) => bytes,
                Err(_) => {
                    missing += 1;
                    continue;
                }
            };
            any_read = true;
            if name.is_empty() {
                name = file
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "playlist.m3u8".into());
            }
            let text = m3u::decode_playlist_bytes(&bytes, m3u::is_m3u8(file));
            let base = file.parent().unwrap_or_else(|| Path::new("."));
            let parsed = m3u::parse(&text, base);
            skipped_remote += parsed.skipped_remote;
            for path in parsed.paths {
                if !crate::library::is_audio_path(&path) {
                    missing += 1;
                    continue;
                }
                let key = m3u::path_key(&path);
                if let Some(existing) = known.get(&key) {
                    parsed_paths.push(existing.clone());
                } else if path.is_file() {
                    known.insert(key, path.clone());
                    parsed_paths.push(path);
                } else {
                    missing += 1;
                }
            }
        }
        if parsed_paths.is_empty() {
            self.status_line = if any_read {
                self.tr()
                    .t("m3u_empty")
                    .replace("{0}", &missing.to_string())
                    .replace("{1}", &skipped_remote.to_string())
            } else {
                self.tr().t("m3u_read_fail")
            };
            return;
        }
        let keep = self
            .selected
            .and_then(|idx| self.library.tracks.get(idx).map(|track| track.path.clone()));
        let added = self.library.add_files(parsed_paths.iter().cloned());
        if let Some(path) = keep {
            self.selected = self
                .library
                .tracks
                .iter()
                .position(|track| m3u::same_path(&track.path, &path));
        }
        self.lib_filter = LibFilter::Playlist {
            name: name.clone(),
            paths: parsed_paths,
        };
        self.playlist_rows.clear();
        self.refresh_playlist_rows();
        let count = self.playlist_rows.len();
        if added > 0 {
            self.mark_persist();
            self.flush_persist_if_dirty();
        }
        if count == 0 {
            self.lib_filter = LibFilter::All;
            self.playlist_rows.clear();
            self.status_line = self
                .tr()
                .t("m3u_empty")
                .replace("{0}", &missing.to_string())
                .replace("{1}", &skipped_remote.to_string());
            return;
        }
        self.status_line = self
            .tr()
            .t("m3u_opened")
            .replace("{0}", &name)
            .replace("{1}", &count.to_string())
            .replace("{2}", &missing.to_string())
            .replace("{3}", &skipped_remote.to_string());
    }

    /// Shared import path for file dialogs and drag-drop.
    fn import_paths(&mut self, files: Vec<PathBuf>, folders: Vec<PathBuf>) {
        let mut n = 0usize;
        if !files.is_empty() {
            n += self.library.add_files(files);
        }
        for folder in folders {
            n += self.library.add_folder(&folder);
            self.reveal_library_folder(folder);
        }
        if n > 0 {
            crate::library::fill_missing_artists(&mut self.library);
            album_meta::apply_sidecar_to_library(&mut self.library);
            self.status_line = self.tr().tf("imported_files", n);
            self.mark_persist();
            self.flush_persist_if_dirty();
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<_> = ctx.input(|i| i.raw.dropped_files.clone());
        if dropped.is_empty() {
            return;
        }
        let mut files = Vec::new();
        let mut folders = Vec::new();
        let mut playlists = Vec::new();
        let mut cues = Vec::new();
        for f in dropped {
            let Some(path) = f.path else {
                continue;
            };
            if path.is_dir() {
                folders.push(path);
            } else if cue::is_cue(&path) {
                cues.push(path);
            } else if m3u::is_playlist(&path) {
                playlists.push(path);
            } else {
                files.push(path);
            }
        }
        if files.is_empty() && folders.is_empty() && playlists.is_empty() && cues.is_empty() {
            return;
        }
        if !files.is_empty() || !folders.is_empty() {
            self.status_line = self.tr().t("importing");
            self.import_paths(files, folders);
        }
        if !playlists.is_empty() {
            self.open_m3u_files(&playlists);
        }
        if !cues.is_empty() {
            self.open_cue_files(&cues);
        }
    }

    fn seek_by(&mut self, delta_secs: f64) {
        let snap = self.engine.snapshot();
        if snap.path.is_none() {
            return;
        }
        self.clear_page_play();
        let dur = snap.duration_secs.max(0.0);
        let pos = (snap.position_secs + delta_secs).clamp(0.0, (dur - 0.05).max(0.0));
        self.engine.send(EngineCommand::Seek(pos));
    }

    /// Move to the previous (`dir < 0`) or next (`dir > 0`) displayed page.
    fn seek_page(&mut self, dir: i32) {
        let snap = self.engine.snapshot();
        if snap.path.is_none() {
            return;
        }
        self.clear_page_play();
        let (start, _) = self.visible_page(&snap);
        let span = self.view_secs.max(0.5);
        let dur = snap.duration_secs.max(0.0);
        let target = if dir < 0 {
            (start - span).max(0.0)
        } else {
            (start + span).min((dur - span).max(0.0))
        };
        self.view_start = Some(target);
        self.view_follow = true;
        self.engine.send(EngineCommand::SetView {
            start: Some(target),
            secs: span,
        });
        self.engine
            .send(EngineCommand::Seek(target.min((dur - 0.05).max(0.0))));
    }

    fn clear_page_play(&mut self) {
        self.page_play = None;
        self.page_play_pending = false;
    }

    /// The page drawn for the current playhead, matching the engine page grid.
    fn visible_page(&self, snap: &crate::engine::player::PlayerSnapshot) -> (f64, f64) {
        if snap.live_window_secs > 0.05 {
            let start = snap.live_window_start.max(0.0);
            return (start, start + snap.live_window_secs);
        }
        let pos = snap.position_secs.max(0.0);
        let span = self.view_secs.max(0.5);
        let start = if pos <= 0.0 {
            0.0
        } else {
            (pos / span).floor() * span
        };
        let end = (start + span).min(snap.duration_secs.max(start + 0.05));
        (start, end)
    }

    fn begin_range_play(
        &mut self,
        snap: &crate::engine::player::PlayerSnapshot,
        mut start: f64,
        mut end: f64,
    ) {
        if let Some(track) = self.current_cue_track(snap.path.as_deref()) {
            let cue_end = track.end_secs.unwrap_or(snap.duration_secs);
            start = start.max(track.start_secs);
            end = end.min(cue_end.max(start + 0.05));
        }
        if end <= start {
            return;
        }
        let stop_at = if end - start > 0.08 { end - 0.04 } else { end };
        self.page_play_pending = false;
        self.page_play = Some(PagePlay {
            start,
            stop_at,
            from: snap.position_secs,
            armed: false,
        });
        self.advance_armed = false;
        self.drop_prime();
        self.engine.send(EngineCommand::Seek(start));
        if !snap.playing || snap.finished {
            self.engine.send(EngineCommand::Resume);
        }
    }

    fn begin_page_play(&mut self, snap: &crate::engine::player::PlayerSnapshot) {
        if let Some((a, b)) = self.viz_sel {
            let start = a.min(b);
            let end = a.max(b);
            if end - start >= 0.04 {
                self.begin_range_play(snap, start, end);
                return;
            }
        }
        let (start, end) = self.visible_page(snap);
        self.begin_range_play(snap, start, end);
    }

    fn send_view(&mut self) {
        self.engine.send(EngineCommand::SetView {
            start: self.view_start,
            secs: self.view_secs.max(0.5),
        });
    }

    /// Fit the visible window to the dragged selection.
    fn fit_view_to_selection(&mut self) {
        let Some((a, b)) = self.viz_sel else {
            return;
        };
        let snap = self.engine.snapshot();
        let duration = snap.duration_secs.max(0.0);
        let mut start = a.min(b).max(0.0);
        let mut end = a.max(b);
        if duration > 0.0 {
            end = end.min(duration);
            start = start.min(end);
        }
        let mut span = (end - start).max(0.05);
        if span < 0.5 {
            let mid = (start + end) * 0.5;
            span = 0.5;
            start = (mid - span * 0.5).max(0.0);
            if duration > 0.0 && start + span > duration {
                start = (duration - span).max(0.0);
            }
        }
        if duration > 0.0 {
            span = span.min(duration.max(0.5));
            start = Self::clamp_view_start(start, span, duration);
        }
        self.view_secs = span;
        self.view_start = Some(start);
        self.view_follow = Self::playhead_in_view(snap.position_secs, start, span);
        self.send_view();
    }

    fn clamp_view_start(start: f64, secs: f64, duration: f64) -> f64 {
        if duration <= secs {
            0.0
        } else {
            start.clamp(0.0, duration - secs)
        }
    }

    /// Zoom around `anchor`. If zoom-out is already at the limit, pan so more
    /// of the track enters from the side under the mouse.
    fn zoom_view(
        &mut self,
        scroll_y: f32,
        anchor: f64,
        snap: &crate::engine::player::PlayerSnapshot,
    ) {
        if scroll_y.abs() < f32::EPSILON {
            return;
        }
        let duration = snap.duration_secs.max(0.0);
        let live = snap.live_window_secs > 0.05;
        let old_start = if let Some(start) = self.view_start {
            start
        } else if live {
            snap.live_window_start.max(0.0)
        } else {
            0.0
        };
        let near_end = duration > 0.0
            && live
            && snap.live_window_start + snap.live_window_secs >= duration - 0.05;
        let old_secs = if live && (snap.live_window_secs + 0.1 >= self.view_secs || near_end) {
            snap.live_window_secs
        } else {
            self.view_secs
        }
        .clamp(0.5, 3600.0);
        let zoom_cap = 32.0_f64.max(old_secs);
        let max_secs = if duration > 0.5 {
            zoom_cap.min(duration)
        } else {
            zoom_cap
        };
        let zoom_out = scroll_y < 0.0;
        if zoom_out && old_secs + 0.01 >= max_secs {
            let center = old_start + old_secs * 0.5;
            let step = old_secs * 0.25;
            let next = if anchor < center {
                old_start - step
            } else {
                old_start + step
            };
            let start = Self::clamp_view_start(next, old_secs, duration.max(old_secs));
            self.view_secs = old_secs.max(0.5);
            self.view_start = Some(start);
            self.view_follow = Self::playhead_in_view(snap.position_secs, start, old_secs);
            self.send_view();
            return;
        }
        let factor = if scroll_y > 0.0 { 1.0 / 1.25 } else { 1.25 };
        let new_secs = (old_secs * factor).clamp(0.5, max_secs);
        let frac = ((anchor - old_start) / old_secs.max(0.001)).clamp(0.0, 1.0);
        let mut new_start = anchor - frac * new_secs;
        // If one edge hits the track, keep growing from the other side.
        if new_start < 0.0 {
            new_start = 0.0;
        }
        if duration > 0.0 && new_start + new_secs > duration {
            new_start = (duration - new_secs).max(0.0);
        }
        self.view_secs = new_secs;
        self.view_start = Some(new_start);
        self.view_follow = Self::playhead_in_view(snap.position_secs, new_start, new_secs);
        self.send_view();
    }

    fn playhead_in_view(pos: f64, start: f64, secs: f64) -> bool {
        pos + 0.001 >= start && pos < start + secs - 0.001
    }

    fn follow_view_if_needed(&mut self, snap: &crate::engine::player::PlayerSnapshot) {
        let Some(start) = self.view_start else {
            return;
        };
        if !snap.playing || snap.duration_secs <= 0.0 {
            return;
        }
        let secs = self.view_secs.max(0.5);
        let pos = snap.position_secs;
        if Self::playhead_in_view(pos, start, secs) {
            self.view_follow = true;
            return;
        }
        if !self.view_follow {
            return;
        }
        let next = Self::clamp_view_start(pos, secs, snap.duration_secs);
        if (next - start).abs() < 0.001 {
            return;
        }
        self.view_start = Some(next);
        self.send_view();
    }

    fn plot_time_at(
        &self,
        rect: egui::Rect,
        inset_l: f32,
        inset_r: f32,
        x: f32,
        live: bool,
        snap: &crate::engine::player::PlayerSnapshot,
        dur: f64,
    ) -> f64 {
        let frac = ((x - rect.left() - inset_l) / (rect.width() - inset_l - inset_r).max(1.0))
            .clamp(0.0, 1.0) as f64;
        if live {
            snap.live_window_start + frac * snap.live_window_secs
        } else {
            frac * dur
        }
    }

    fn paint_viz_selection(
        &self,
        ui: &egui::Ui,
        rect: egui::Rect,
        inset_l: f32,
        inset_r: f32,
        live: bool,
        snap: &crate::engine::player::PlayerSnapshot,
        dur: f64,
    ) {
        let Some((a, b)) = self.viz_sel else {
            return;
        };
        let start = a.min(b);
        let end = a.max(b);
        let (win_start, win_secs) = if live {
            (snap.live_window_start, snap.live_window_secs.max(0.001))
        } else {
            (0.0, dur.max(0.001))
        };
        let win_end = win_start + win_secs;
        let lo = start.max(win_start);
        let hi = end.min(win_end);
        if hi <= lo {
            return;
        }
        let plot_left = rect.left() + inset_l;
        let plot_w = (rect.width() - inset_l - inset_r).max(1.0);
        let x0 = plot_left + ((lo - win_start) / win_secs) as f32 * plot_w;
        let x1 = plot_left + ((hi - win_start) / win_secs) as f32 * plot_w;
        let sel = egui::Rect::from_min_max(
            egui::pos2(x0, rect.top() + 1.0),
            egui::pos2(x1.max(x0 + 1.0), rect.bottom() - 1.0),
        );
        ui.painter().rect_filled(
            sel,
            0.0,
            egui::Color32::from_rgba_unmultiplied(80, 160, 255, 48),
        );
    }

    /// Click seeks. Drag selects a range. Wheel zooms the visible time.
    /// Returns the seek time when the gesture was a click.
    fn handle_viz_pointer(
        &mut self,
        ui: &egui::Ui,
        resp: &egui::Response,
        rect: egui::Rect,
        inset_l: f32,
        inset_r: f32,
        live: bool,
        snap: &crate::engine::player::PlayerSnapshot,
        dur: f64,
        clear_on_right_click: bool,
    ) -> Option<f64> {
        if resp.hovered() {
            let scroll = ui.input(|i| i.raw_scroll_delta.y);
            if scroll.abs() > f32::EPSILON {
                let anchor = resp
                    .hover_pos()
                    .map(|pos| self.plot_time_at(rect, inset_l, inset_r, pos.x, live, snap, dur))
                    .unwrap_or(snap.position_secs);
                self.zoom_view(scroll, anchor, snap);
            }
        }
        if clear_on_right_click && resp.secondary_clicked() {
            self.viz_sel = None;
            self.viz_drag_from = None;
            return None;
        }
        let pointer_time = resp
            .interact_pointer_pos()
            .map(|pos| self.plot_time_at(rect, inset_l, inset_r, pos.x, live, snap, dur));
        if resp.drag_started() {
            self.viz_drag_from = pointer_time;
        }
        if resp.dragged() {
            if let (Some(from), Some(now)) = (self.viz_drag_from, pointer_time) {
                self.viz_sel = Some((from, now));
            }
            return None;
        }
        if resp.drag_stopped() {
            let short = self
                .viz_sel
                .map(|(a, b)| (a - b).abs() < 0.04)
                .unwrap_or(true);
            self.viz_drag_from = None;
            if short {
                self.viz_sel = None;
                return pointer_time;
            }
            return None;
        }
        if resp.clicked() {
            self.viz_sel = None;
            return pointer_time;
        }
        None
    }

    fn play_visible_page(&mut self) {
        let snap = self.engine.snapshot();
        if self.page_play.is_some() && snap.playing {
            self.clear_page_play();
            self.engine.send(EngineCommand::Pause);
            return;
        }
        if snap.path.is_none() || snap.duration_secs <= 0.25 {
            self.page_play_pending = true;
            if snap.path.is_none() {
                if self.cue_play_or_resume() {
                    return;
                }
                if let Some(i) = self.selected {
                    self.play_index(i);
                    self.page_play_pending = true;
                } else {
                    self.page_play_pending = false;
                }
            }
            return;
        }
        self.begin_page_play(&snap);
    }

    fn poll_page_play(
        &mut self,
        ctx: &egui::Context,
        snap: &crate::engine::player::PlayerSnapshot,
    ) {
        if self.page_play_pending && snap.path.is_some() && snap.duration_secs > 0.25 {
            self.begin_page_play(snap);
        }
        let Some(mut page) = self.page_play else {
            return;
        };
        ctx.request_repaint();
        let pos = snap.position_secs;
        // Arm only after the seek has landed near the page start. The playhead
        // may still be at the end of the page for a frame after the click.
        let landed = pos + 0.05 >= page.start && pos <= page.start + 0.45;
        let seek_moved =
            (pos - page.from).abs() > 0.12 && pos + 0.05 >= page.start && pos < page.stop_at;
        if landed || seek_moved {
            page.armed = true;
        }
        if page.armed && (snap.finished || pos >= page.stop_at) {
            self.engine.send(EngineCommand::Pause);
            self.page_play = None;
            self.advance_armed = false;
            self.prime_following_track();
            return;
        }
        if page.armed && pos + 0.25 < page.start {
            self.page_play = None;
            return;
        }
        self.page_play = Some(page);
    }

    fn nudge_volume(&mut self, delta: f32) {
        let position = volume_curve_pos(self.dsp.volume) + delta;
        let v = volume_from_curve_pos(position);
        if (v - self.dsp.volume).abs() > f32::EPSILON {
            self.dsp.volume = v;
            self.apply_dsp();
        }
    }

    fn toggle_play_pause(&mut self) {
        self.clear_page_play();
        let snap = self.engine.snapshot();
        if snap.playing {
            self.engine.send(EngineCommand::Pause);
            return;
        }
        if self.cue_play_or_resume() {
            return;
        }
        if let Some(i) = self.album_preview_play_index() {
            self.play_index(i);
            return;
        }
        if snap.finished {
            if let Some(i) = self.selected {
                self.play_index(i);
            } else {
                self.engine.send(EngineCommand::Resume);
            }
            return;
        }
        if snap.path.is_some() {
            self.engine.send(EngineCommand::Resume);
        } else if let Some(i) = self.selected {
            self.play_index(i);
        }
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        // Skip while a text field is focused, so arrows and Ctrl+A edit that text.
        // Do NOT use wants_keyboard_input(): in egui that is true for ANY focused
        // widget (volume slider, buttons…), which silently ate ArrowLeft/Right.
        let search_id = egui::Id::new("hifi_search");
        let profile_id = egui::Id::new("hifi_profile_name");
        let edit_title_id = playlist_edit_title_id();
        let edit_artist_id = playlist_edit_artist_id();
        if ctx.memory(|m| {
            let focused = m.focused();
            focused == Some(search_id)
                || focused == Some(profile_id)
                || focused == Some(edit_title_id)
                || focused == Some(edit_artist_id)
        }) {
            return;
        }

        let mut space = false;
        let mut left = false;
        let mut right = false;
        let mut shift_left = false;
        let mut shift_right = false;
        let mut up = false;
        let mut down = false;
        let mut next = false;
        let mut prev = false;
        let mut stop = false;
        let mut select_all = false;

        // consume_key so a focused Slider does not also step volume/seek the same press.
        let library_keys = self.library_hover;
        self.library_nav = None;
        ctx.input_mut(|i| {
            use egui::{Key, Modifiers};
            space = i.consume_key(Modifiers::NONE, Key::Space);

            if library_keys {
                if i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                    self.library_nav = Some(LibraryNav::Left);
                } else if i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                    self.library_nav = Some(LibraryNav::Right);
                } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    self.library_nav = Some(LibraryNav::Up);
                } else if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    self.library_nav = Some(LibraryNav::Down);
                }
            }

            if i.consume_key(Modifiers::SHIFT, Key::ArrowLeft) {
                shift_left = true;
            } else if (!library_keys
                && (i.consume_key(Modifiers::NONE, Key::ArrowLeft)
                    || i.consume_key(Modifiers::NONE, Key::J)))
                || (library_keys && i.consume_key(Modifiers::NONE, Key::J))
            {
                left = true;
            }

            if i.consume_key(Modifiers::SHIFT, Key::ArrowRight) {
                shift_right = true;
            } else if (!library_keys
                && (i.consume_key(Modifiers::NONE, Key::ArrowRight)
                    || i.consume_key(Modifiers::NONE, Key::L)))
                || (library_keys && i.consume_key(Modifiers::NONE, Key::L))
            {
                right = true;
            }

            if library_keys {
                up = i.consume_key(Modifiers::NONE, Key::Equals);
                down = i.consume_key(Modifiers::NONE, Key::Minus);
            } else {
                up = i.consume_key(Modifiers::NONE, Key::ArrowUp)
                    || i.consume_key(Modifiers::NONE, Key::Equals);
                down = i.consume_key(Modifiers::NONE, Key::ArrowDown)
                    || i.consume_key(Modifiers::NONE, Key::Minus);
            }

            next = i.consume_key(Modifiers::NONE, Key::N)
                || i.consume_key(Modifiers::NONE, Key::CloseBracket);
            prev = i.consume_key(Modifiers::NONE, Key::P)
                || i.consume_key(Modifiers::NONE, Key::OpenBracket);
            stop = i.consume_key(Modifiers::NONE, Key::S);
            if self.playlist_hover
                && self.right_tab == RightTab::Playlist
                && !self.playlist_edit_open
            {
                select_all = i.consume_key(Modifiers::COMMAND, Key::A);
            }
        });

        if space {
            self.toggle_play_pause();
        }
        if left {
            self.seek_by(-5.0);
        }
        if right {
            self.seek_by(5.0);
        }
        if shift_left {
            self.seek_by(-30.0);
        }
        if shift_right {
            self.seek_by(30.0);
        }
        if up {
            self.nudge_volume(0.05);
        }
        if down {
            self.nudge_volume(-0.05);
        }
        if next {
            self.play_next(1);
        }
        if prev {
            self.play_next(-1);
        }
        if stop {
            self.clear_page_play();
            self.advance_armed = false;
            self.engine.send(EngineCommand::Stop);
        }
        if select_all {
            self.select_all_playlist();
        }
    }

    fn handle_os_media_cmds(&mut self) {
        let cmds = self.os_media.poll();
        for cmd in cmds {
            match cmd {
                MediaCmd::Toggle => self.toggle_play_pause(),
                MediaCmd::Play => {
                    let snap = self.engine.snapshot();
                    if !snap.playing {
                        self.toggle_play_pause();
                    }
                }
                MediaCmd::Pause => {
                    self.engine.send(EngineCommand::Pause);
                }
                MediaCmd::Next => self.play_next(1),
                MediaCmd::Previous => self.play_next(-1),
                MediaCmd::Stop => {
                    self.clear_page_play();
                    self.advance_armed = false;
                    self.engine.send(EngineCommand::Stop);
                }
                MediaCmd::SeekBy(delta) => self.seek_by(delta),
                MediaCmd::SetPosition(pos) => {
                    self.clear_page_play();
                    self.engine.send(EngineCommand::Seek(pos.max(0.0)));
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    fn handle_tray(&mut self, ctx: &egui::Context) {
        self.tray.set_lang_zh(self.lang == Lang::Zh);
        for cmd in self.tray.poll() {
            match cmd {
                crate::tray::TrayCmd::Show => {
                    let _ = crate::tray::set_player_cloaked(false);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                crate::tray::TrayCmd::Toggle => self.toggle_play_pause(),
                crate::tray::TrayCmd::Prev => self.play_next(-1),
                crate::tray::TrayCmd::Next => self.play_next(1),
                crate::tray::TrayCmd::Quit => {
                    self.tray_quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if close_requested
            && crate::tray::hide_instead_of_quit(self.tray.ready(), self.tray_quit)
            && crate::tray::set_player_cloaked(true)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
    }

    fn apply_dsp(&mut self) {
        self.active_profile.clear();
        self.engine.send(EngineCommand::SetDsp(self.dsp.clone()));
        self.mark_settings();
    }

    /// Keep the view range and the extraction range in sync, then ask the
    /// engine to rebuild the pitch page with the new parameters.
    /// Accumulate pitch-class weights from each complete 4 s page once, so the
    /// key label becomes more stable over the track while never flickering on
    /// every page refresh.
    fn observe_key_page(&mut self, snap: &crate::engine::player::PlayerSnapshot) {
        let Some(path) = snap.path.as_ref() else {
            return;
        };
        if self.key_track.as_ref() != Some(path) {
            self.key_track = Some(path.clone());
            self.key_pages.clear();
            self.key_hist = [0.0; 12];
            self.key_frames = 0;
            self.key_estimate = None;
        }
        let contour = &snap.live_pitch;
        if contour.cols == 0 || contour.hz.is_empty() {
            return;
        }
        let span = self.view_secs.max(0.5);
        let page = (snap.live_window_start.max(0.0) / span).floor() as u64;
        let near_end = snap.duration_secs > 0.0
            && snap.live_window_start + snap.live_window_secs >= snap.duration_secs - 0.05;
        if snap.live_window_secs + 0.1 < span && !near_end {
            return;
        }
        if !self.key_pages.insert(page) {
            return;
        }
        let mut added = 0u32;
        for (i, &hz) in contour.hz.iter().enumerate() {
            if hz <= 0.0 || hz < self.f0_min_hz || hz > self.f0_max_hz {
                continue;
            }
            let conf = contour.conf.get(i).copied().unwrap_or(0.0);
            if conf < 0.25 {
                continue;
            }
            let midi = crate::engine::pitch::midi_from_hz(hz);
            let pc = (midi.round() as i32).rem_euclid(12) as usize;
            self.key_hist[pc] += conf.clamp(0.0, 1.0);
            added += 1;
        }
        if added > 0 {
            self.key_frames = self.key_frames.saturating_add(added);
            if self.key_frames >= 12 {
                self.key_estimate = crate::engine::pitch::estimate_key(&self.key_hist);
            }
        }
    }

    fn score_origin(&self, path: Option<&Path>) -> f64 {
        let Some(path) = path else {
            return 0.0;
        };
        if self.is_stem_path(path) {
            return 0.0;
        }
        self.current_cue_track(Some(path))
            .map(|track| track.start_secs)
            .unwrap_or(0.0)
    }

    fn sync_score(&mut self) {
        let Some(query) = self.lyrics_query.as_ref() else {
            return;
        };
        if self.score_track.as_deref() == Some(query.key.as_str()) {
            if self.align.is_none() && !self.align_checked {
                if let Some(audio) = self.lyrics_local_path.clone() {
                    let stem = query.sidecar_stem.clone();
                    self.load_align_for_track(&audio, stem.as_deref());
                }
            }
            return;
        }
        let key = query.key.clone();
        let stem = query.sidecar_stem.clone();
        self.score_track = Some(key);
        self.score_selected = None;
        self.pitch_cuts.clear();
        self.score = None;
        self.score_status.clear();
        self.align = None;
        self.align_path = None;
        self.align_checked = false;
        self.staff_key_override_pc = None;
        self.staff_key_override_minor = false;
        self.key_pages.clear();
        self.key_hist = [0.0; 12];
        self.key_frames = 0;
        self.key_estimate = None;
        let Some(audio) = self.lyrics_local_path.clone() else {
            self.score_path = None;
            return;
        };
        self.align_path = align::align_path(&audio, stem.as_deref());
        self.load_align_for_track(&audio, stem.as_deref());
        let Some(path) = score::score_path(&audio, stem.as_deref()) else {
            self.score_path = None;
            return;
        };
        self.score_path = Some(path.clone());
        match score::load(&path) {
            Ok(Some(file)) => {
                if file.key_manual {
                    self.staff_key_override_pc = file.key_tonic.filter(|pc| *pc < 12);
                    self.staff_key_override_minor = file.key_minor;
                } else if let Some(estimate) = file.key() {
                    self.key_estimate = Some(estimate);
                }
                let loaded = file.has_notes();
                self.score = Some(file);
                if loaded {
                    self.score_status = self.tr().t("score_loaded");
                }
            }
            Ok(None) => {}
            Err(err) => self.score_status = err,
        }
    }

    fn export_saved_staff(&mut self) {
        let Some(score) = self.score.as_ref().filter(|score| score.has_notes()) else {
            self.score_status = self.tr().t("score_export_need");
            return;
        };
        let Some(json_path) = self.score_path.clone() else {
            self.score_status = self.tr().t("score_export_need");
            return;
        };
        let html_path = score_export::html_path(&json_path);
        let title = html_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "score".into());
        let opts = StaffExport {
            title,
            f_min: self.f0_min_hz,
            f_max: self.f0_max_hz,
            staff_min_hz: self.staff_min_hz,
            staff_max_hz: self.staff_max_hz,
            show_notes: self.staff_notes,
            show_jianpu: self.staff_jianpu,
            row_secs: self.score_export_secs,
            row_height: self.score_export_height,
            ledger_above: self.staff_ledger_above,
            ledger_below: self.staff_ledger_below,
            font_size: self
                .score_export_font
                .unwrap_or_else(|| score_export::default_export_font(self.score_export_secs)),
            font_custom: self.score_export_font.is_some(),
            time_font_size: self.score_export_time_font,
            lyric_font_size: self.score_export_lyric_font,
            show_lyrics: self.staff_lyrics,
            show_pinyin_tone: self.staff_pinyin_tone,
        };
        match score_export::write_html_aligned(&html_path, score, &opts, self.align.as_ref()) {
            Ok(()) => {
                self.score_status = self.tr().t("score_exported");
                Self::open_path_in_os(&html_path);
            }
            Err(err) => self.score_status = err,
        }
    }

    fn persist_score(&mut self) {
        let Some(path) = self.score_path.clone() else {
            return;
        };
        let Some(score) = self.score.as_ref() else {
            return;
        };
        if let Err(err) = score::save(&path, score) {
            self.score_status = err;
        }
    }

    fn apply_track_key(&mut self, tonic: Option<u8>, minor: bool) {
        self.staff_key_override_pc = tonic;
        self.staff_key_override_minor = minor && tonic.is_some();
        if self.score.is_none() {
            self.score = Some(ScoreFile {
                version: score::SCORE_VERSION,
                hop_secs: score::PAGE_SECS / score::PAGE_COLS as f64,
                ..ScoreFile::default()
            });
        }
        if let Some(score) = self.score.as_mut() {
            if let Some(pc) = tonic {
                score.key_tonic = Some(pc);
                score.key_minor = minor;
                score.key_manual = true;
            } else {
                score.key_manual = false;
            }
        }
        self.persist_score();
    }

    fn vibrato_strength(&self) -> crate::score::VibratoStrength {
        crate::score::VibratoStrength::from_level(self.staff_vibrato_level)
    }

    fn start_score_save(&mut self) {
        if self.score_job.is_some() {
            return;
        }
        let Some(track_key) = self.score_track.clone() else {
            return;
        };
        let snap = self.engine.snapshot();
        let Some(path) = snap.path.clone() else {
            return;
        };
        let vocals = self
            .sep_stems
            .as_ref()
            .and_then(|stems| stems.vocals.clone())
            .filter(|vocals| vocals.is_file());
        let (source, start, end, source_stem) = if let Some(vocals) = vocals {
            (vocals, 0.0, None, "vocals")
        } else if self.is_vocals_path(&path) {
            (path, 0.0, None, "vocals")
        } else if self.is_stem_path(&path) {
            (path, 0.0, None, "original")
        } else if let Some(track) = self.current_cue_track(Some(&path)) {
            (
                track.audio.clone(),
                track.start_secs,
                track.end_secs,
                "original",
            )
        } else {
            (path, 0.0, None, "original")
        };
        let params = self.pitch_params;
        let vibrato = self.vibrato_strength();
        let (tx, rx) = mpsc::channel();
        self.score_job = Some(rx);
        self.score_status = self.tr().t("score_working");
        let _ = std::thread::Builder::new()
            .name("hifi-score".into())
            .spawn(move || {
                let result =
                    score::analyze_track(&source, start, end, params, vibrato).map(|mut file| {
                        file.source_stem = Some(source_stem.into());
                        (track_key, file)
                    });
                let _ = tx.send(result);
            });
    }

    fn is_vocals_path(&self, path: &Path) -> bool {
        self.sep_stems.as_ref().is_some_and(|stems| {
            stems
                .vocals
                .as_deref()
                .is_some_and(|vocals| m3u::same_path(vocals, path))
                || m3u::same_path(&stems.dir.join("vocals_hf.wav"), path)
        })
    }

    fn load_align_for_track(&mut self, audio: &Path, sidecar_stem: Option<&str>) {
        let stem_dir = self
            .sep_stems
            .as_ref()
            .map(|stems| stems.dir.clone())
            .or_else(|| Some(separate::cache_dir(audio)));
        self.align_checked = true;
        let Some(source) = align::find_align_source(audio, sidecar_stem, stem_dir.as_deref())
        else {
            return;
        };
        match align::load_any(&source) {
            Ok(file) => {
                if let Some(dest) = self.align_path.clone() {
                    if dest != source {
                        let _ = align::save(&dest, &file);
                    }
                }
                self.align = Some(file);
                if self.score_status.is_empty() {
                    self.score_status = self.tr().t("align_loaded");
                }
            }
            Err(err) => {
                self.score_status = format!("{}: {err}", self.tr().t("align_failed"));
            }
        }
    }

    fn import_align(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Alignment", &["TextGrid", "textgrid", "json"])
            .pick_file()
        else {
            return;
        };
        match align::load_any(&path) {
            Ok(file) => {
                if let Some(dest) = self.align_path.clone() {
                    if let Err(err) = align::save(&dest, &file) {
                        self.score_status = err;
                        return;
                    }
                }
                self.align = Some(file);
                self.score_status = self.tr().t("align_loaded");
            }
            Err(err) => self.score_status = format!("{}: {err}", self.tr().t("align_failed")),
        }
    }

    fn choose_sofa_dir(&mut self) {
        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
            self.aligner.sofa_dir = dir;
            if self.aligner.dictionary_path.as_os_str().is_empty() {
                self.aligner.dictionary_path = self.aligner.dictionary();
            }
            self.mark_settings();
        }
    }

    fn choose_sofa_model(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("SOFA model", &["ckpt", "onnx"])
            .pick_file()
        {
            self.aligner.model_path = path;
            self.mark_settings();
        }
    }

    fn sofa_runtime_ready(&mut self) -> bool {
        self.aligner.discover();
        self.aligner.ready().is_ok() && align::deps_ready(&self.aligner.python())
    }

    fn open_sofa_install(&mut self, pending_align: bool) {
        if self.sofa_installer.is_some() || self.installer.is_some() {
            self.score_status = self.tr().t("sofa_install_busy");
            return;
        }
        self.sofa_install_dialog = true;
        self.pending_sofa_align = pending_align;
        self.sofa_install_gpu_avail = separate::has_nvidia();
        self.sofa_install_gpu = self.sofa_install_gpu_avail;
        if pending_align {
            self.score_status = self.tr().t("sofa_need_setup");
        }
    }

    fn start_sofa_align(&mut self) {
        if self.align_job.is_some() || self.sofa_installer.is_some() {
            return;
        }
        let Some(vocals) = self
            .sep_stems
            .as_ref()
            .and_then(|stems| stems.vocals.clone())
            .filter(|path| path.is_file())
        else {
            self.score_status = self.tr().t("sofa_need_vocals");
            return;
        };
        let Some(audio) = self.lyrics_local_path.clone() else {
            self.score_status = self.tr().t("sofa_need_lyrics");
            return;
        };
        if !self.sofa_runtime_ready() {
            self.open_sofa_install(true);
            return;
        }
        let stem = self
            .lyrics_query
            .as_ref()
            .and_then(|query| query.sidecar_stem.clone());
        let lyrics_path = lyrics::find_local_lrc(&audio, stem.as_deref()).or_else(|| {
            if self.lyrics.lines.is_empty() {
                return None;
            }
            let temp = crate::persist::data_dir().join("sofa-lyrics.lrc");
            lyrics::save_local(&self.lyrics, &audio, stem.as_deref())
                .ok()
                .or_else(|| {
                    std::fs::write(&temp, lyrics::render_lrc(&self.lyrics)).ok()?;
                    Some(temp)
                })
        });
        let Some(lyrics_path) = lyrics_path else {
            self.score_status = self.tr().t("sofa_need_lyrics");
            return;
        };
        if align::lyrics_need_english(&lyrics_path) && !align::english_ready(&self.aligner.sofa_dir)
        {
            self.open_sofa_install(true);
            self.score_status = self.tr().t("sofa_need_english");
            return;
        }
        let Some(out_align) = self
            .align_path
            .clone()
            .or_else(|| align::align_path(&audio, stem.as_deref()))
        else {
            self.score_status = self.tr().t("sofa_need_lyrics");
            return;
        };
        let out_textgrid = out_align.with_extension("TextGrid");
        let work_dir = crate::persist::data_dir().join("sofa-work");
        let log_path = crate::persist::data_dir().join("align.log");
        let cue_start = self
            .lyrics_query
            .as_ref()
            .and_then(|query| query.start_secs)
            .unwrap_or(0.0);
        let mut time_shift = -self.lyrics_offset_secs;
        if !self.lyrics_track_relative {
            time_shift -= cue_start;
        }
        let request = align::AlignRequest {
            vocals,
            lyrics: lyrics_path,
            out_align,
            out_textgrid,
            work_dir,
            log_path,
            time_shift,
            settings: self.aligner.clone(),
        };
        match align::RunningAlign::start(request) {
            Ok(job) => {
                self.align_job = Some(job);
                self.score_status = self.tr().t("sofa_working");
            }
            Err(err) => self.score_status = format!("{}: {err}", self.tr().t("align_failed")),
        }
    }

    fn poll_sofa_install(&mut self) {
        let install_result = self
            .sofa_installer
            .as_mut()
            .and_then(|installer| installer.poll());
        let progress = self
            .sofa_installer
            .as_ref()
            .map(|installer| (installer.step, installer.last_line.clone()));
        if install_result.is_none() {
            if let Some((step, last_line)) = progress {
                let step = match step {
                    0 => self.tr().t("sofa_step_env"),
                    1 => self.tr().t("sofa_step_torch"),
                    2 => self.tr().t("sofa_step_deps"),
                    3 => self.tr().t("sofa_step_code"),
                    4 => self.tr().t("sofa_step_model"),
                    _ => self.tr().t("sofa_step_english"),
                };
                self.score_status = if last_line.is_empty() {
                    format!("{} {step}", self.tr().t("sofa_install_running"))
                } else {
                    format!(
                        "{} {step} · {}",
                        self.tr().t("sofa_install_running"),
                        last_line
                    )
                };
            }
        }
        let Some(result) = install_result else {
            return;
        };
        self.sofa_installer = None;
        match result {
            Ok(()) => {
                self.aligner.discover();
                self.mark_settings();
                self.score_status = self.tr().t("sofa_install_done");
                let again = self.pending_sofa_align;
                self.pending_sofa_align = false;
                if again {
                    self.start_sofa_align();
                }
            }
            Err(err) => {
                self.pending_sofa_align = false;
                self.score_status = format!("{}: {err}", self.tr().t("sofa_install_failed"));
            }
        }
    }

    fn poll_align_job(&mut self) {
        let Some(job) = self.align_job.as_mut() else {
            return;
        };
        let result = job.poll();
        let last_line = job.last_line.clone();
        if result.is_none() {
            if !last_line.is_empty() {
                self.score_status = format!("{} {}", self.tr().t("sofa_working"), last_line);
            }
            return;
        }
        let Some(result) = result else {
            return;
        };
        self.align_job = None;
        match result {
            Ok(path) => match align::load(&path) {
                Ok(Some(file)) => {
                    self.align = Some(file);
                    self.align_checked = true;
                    self.score_status = self.tr().t("sofa_done");
                }
                Ok(None) => self.score_status = self.tr().t("align_failed"),
                Err(err) => self.score_status = format!("{}: {err}", self.tr().t("align_failed")),
            },
            Err(err) => self.score_status = format!("{}: {err}", self.tr().t("align_failed")),
        }
    }

    fn export_study(&mut self) {
        let Some(score) = self.score.as_ref().filter(|score| score.has_notes()) else {
            self.score_status = self.tr().t("study_need");
            return;
        };
        let Some(align) = self.align.as_ref().filter(|align| align.has_syllables()) else {
            self.score_status = self.tr().t("study_need");
            return;
        };
        let Some(audio) = self.lyrics_local_path.clone() else {
            self.score_status = self.tr().t("study_need");
            return;
        };
        let stem = self
            .lyrics_query
            .as_ref()
            .and_then(|query| query.sidecar_stem.clone());
        let Some(csv_path) = align::study_path(&audio, stem.as_deref(), "study.csv") else {
            self.score_status = self.tr().t("study_need");
            return;
        };
        let Some(json_path) = align::study_path(&audio, stem.as_deref(), "study.json") else {
            self.score_status = self.tr().t("study_need");
            return;
        };
        let Some(textgrid_path) = align::study_path(&audio, stem.as_deref(), "study.TextGrid")
        else {
            self.score_status = self.tr().t("study_need");
            return;
        };
        let title = csv_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "study".into());
        let built = study::build_study(&title, score, align);
        match study::export_all(&csv_path, &json_path, &textgrid_path, &built, score) {
            Ok(()) => {
                self.score_status = self.tr().t("study_exported");
                Self::open_path_in_os(&csv_path);
            }
            Err(err) => self.score_status = err,
        }
    }

    fn poll_score_job(&mut self) {
        let Some(rx) = self.score_job.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok((track_key, mut file))) => {
                self.score_job = None;
                if self.score_track.as_deref() != Some(track_key.as_str()) {
                    return;
                }
                if let Some(prev) = self.score.as_ref() {
                    if prev.key_manual {
                        file.key_tonic = prev.key_tonic;
                        file.key_minor = prev.key_minor;
                        file.key_manual = true;
                    }
                }
                for &(start, end) in &self.pitch_cuts {
                    score::erase_pitch_range(&mut file, start, end);
                }
                self.score = Some(file);
                self.score_selected = None;
                self.persist_score();
                if self.score_status != self.tr().t("score_failed")
                    && !self.score_status.contains("write ")
                {
                    self.score_status = self.tr().t("score_saved");
                }
            }
            Ok(Err(err)) => {
                self.score_job = None;
                self.score_status = format!("{}: {err}", self.tr().t("score_failed"));
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.score_job = None;
                self.score_status = self.tr().t("score_failed");
            }
        }
    }

    fn nudge_selected_note(&mut self, delta: i32, reset: bool) {
        let Some(index) = self.score_selected else {
            return;
        };
        let Some(note) = self
            .score
            .as_mut()
            .and_then(|score| score.notes.get_mut(index))
        else {
            return;
        };
        if reset {
            note.midi = note.detected_midi;
        } else {
            note.midi = (note.midi + delta).clamp(0, 127);
        }
        self.persist_score();
    }

    fn apply_pitch(&mut self) {
        self.pitch_params.f_min = self.f0_min_hz;
        self.pitch_params.f_max = self.f0_max_hz;
        self.engine.send(EngineCommand::SetPitch(self.pitch_params));
        self.mark_settings();
    }

    fn set_lang(&mut self, lang: Lang) {
        self.lang = lang;
        self.mark_settings();
        let tr = self.tr();
        if self.library.tracks.is_empty() {
            self.status_line = tr.t("ready");
        }
        if let Some(name) = self
            .font_status
            .split([':', '：'])
            .nth(1)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('□'))
        {
            self.font_status = tr.tf("font_ok", name);
        } else if self.font_status.contains('□')
            || self.font_status.contains("未找到")
            || self.font_status.contains("No system")
        {
            self.font_status = tr.t("font_missing");
        }
    }

    fn poll_cover_jobs(&mut self, ctx: &egui::Context) {
        while let Ok((track, cover)) = self.cover_resolve_rx.try_recv() {
            self.cover_resolve_inflight.remove(&track);
            if let Some(cover) = cover {
                self.cover_checked.insert(cover.clone());
                if let Some(t) = self.library.tracks.iter().find(|t| t.path == track) {
                    let folder = t.folder.clone();
                    self.library.set_folder_cover(&folder, cover);
                    self.mark_persist();
                }
            } else {
                self.cover_miss.insert(track);
            }
            ctx.request_repaint();
        }
        while let Ok((path, img)) = self.cover_decode_rx.try_recv() {
            self.cover_decode_inflight.remove(&path);
            match img {
                Some(img) => {
                    self.cover_decoded.insert(path, img);
                }
                None => {
                    self.cover_decode_miss.insert(path);
                }
            }
            ctx.request_repaint();
        }
    }

    /// Lazy-load the E fidelity mark for in-app chrome (macOS brand strip).
    fn app_logo_texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        if let Some(tex) = self.app_logo.as_ref() {
            return Some(tex.clone());
        }
        const PNG: &[u8] = include_bytes!("../assets/icon.png");
        let img = image::load_from_memory(PNG).ok()?.into_rgba8();
        let size = [img.width() as usize, img.height() as usize];
        let color = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
        let tex = ctx.load_texture("app_logo_e", color, egui::TextureOptions::LINEAR);
        self.app_logo = Some(tex.clone());
        Some(tex)
    }

    fn cover_texture(&mut self, ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
        if let Some(tex) = self.cover_textures.get(path) {
            return Some(tex.clone());
        }
        if let Some(img) = self.cover_decoded.remove(path) {
            let tex = ctx.load_texture(
                format!("cover-{}", path.to_string_lossy()),
                img,
                egui::TextureOptions::LINEAR,
            );
            self.cover_textures.insert(path.to_path_buf(), tex.clone());
            return Some(tex);
        }
        if self.cover_decode_miss.contains(path) || self.cover_decode_inflight.contains(path) {
            return None;
        }
        // Decode off the UI thread so clicks stay responsive.
        self.cover_decode_inflight.insert(path.to_path_buf());
        let path_owned = path.to_path_buf();
        let tx = self.cover_decode_tx.clone();
        std::thread::spawn(move || {
            let img = cover::load_color_image(&path_owned).ok().map(|img| {
                if img.width() > 512 || img.height() > 512 {
                    resize_color_image(&img, 512)
                } else {
                    img
                }
            });
            let _ = tx.send((path_owned, img));
        });
        None
    }

    /// Return known cover path immediately; kick off background resolve if needed.
    fn ensure_cover_path(&mut self) -> Option<PathBuf> {
        let album_preview = self.album_preview_active();
        let album_track = if album_preview {
            self.active_album.as_ref().map(|album| album.track.clone())
        } else {
            None
        };
        let idx = album_track
            .and_then(|path| self.library.tracks.iter().position(|t| t.path == path))
            .or(self.selected)
            .or_else(|| {
                if let LibFilter::Folder(folder) = &self.lib_filter {
                    self.library.tracks.iter().position(|t| {
                        Path::new(&t.folder) == folder.as_path()
                            || t.folder.starts_with(&format!(
                                "{}{}",
                                folder.display(),
                                std::path::MAIN_SEPARATOR
                            ))
                    })
                } else {
                    None
                }
            })?;
        // Return the known cover immediately. Do not stat it here: this runs
        // every UI frame, and a missing/renamed file on a stalled network share
        // used to freeze the window. The background decoder reports failures.
        if let Some(c) = self.library.tracks.get(idx).and_then(|t| t.cover.clone()) {
            self.cover_checked.insert(c.clone());
            return Some(c);
        }
        let track = self.library.tracks.get(idx)?;
        let path = track.path.clone();
        let folder = PathBuf::from(&track.folder);
        let artist = track.artist.clone();
        let album = track.album.clone();
        if self.cover_resolve_inflight.contains(&path) {
            return None;
        }
        if self.cover_miss.contains(&path) {
            return None;
        }
        self.cover_resolve_inflight.insert(path.clone());
        let tx = self.cover_resolve_tx.clone();
        let online = cover::OnlineCover {
            // Choosing an album by hand is a request in itself, so its cover
            // may also be looked up online while the preview is shown.
            lookup: self.online.auto_lookup() || album_preview,
            save_to_folder: self.online.save_to_music_folders,
        };
        std::thread::Builder::new()
            .name("cover-resolve".into())
            .spawn(move || {
                let cover = cover::resolve_cover_lazy(&path, &folder, &artist, &album, online);
                let _ = tx.send((path, cover));
            })
            .ok();
        None
    }

    /// Expand library tree ancestors of `folder` and scroll that row into view.
    fn reveal_library_folder(&mut self, folder: PathBuf) {
        if folder.as_os_str().is_empty() {
            return;
        }
        self.folder_reveal = Some(folder.clone());
        self.scroll_lib_to_folder = true;
        self.folder_reveal_frames = 12;
        self.clear_cue();
        self.lib_filter = LibFilter::Folder(folder.clone());
        self.auto_open_cue_for_folder(&folder);
    }

    /// `depth == 0` = import roots (expanded); deeper levels stay collapsed by default.
    /// When `reveal` is set, force-open every ancestor so the target folder is visible.
    /// Toggle column is fixed-width so labels at the same depth stay left-aligned.
    fn show_folder_tree(
        ui: &mut egui::Ui,
        nodes: &[FolderNode],
        filter: &mut LibFilter,
        depth: u32,
        open_folder_label: &str,
        remove_folder_label: &str,
        refresh_folder_label: &str,
        queue_folder_label: &str,
        convert_folder_label: &str,
        google_folder_label: &str,
        album_meta_label: &str,
        reveal: Option<&Path>,
        tree_sel: Option<&Path>,
        scroll_to_sel: &mut bool,
        remove: &mut Option<PathBuf>,
        refresh: &mut Option<PathBuf>,
        queue: &mut Option<PathBuf>,
        convert: &mut Option<PathBuf>,
        google: &mut Option<PathBuf>,
        album_meta: &mut Option<PathBuf>,
        clicked: &mut Option<PathBuf>,
    ) {
        const INDENT: f32 = 14.0;
        const TOGGLE_W: f32 = 16.0;
        for node in nodes {
            let raw = format!("{} ({})", node.name, node.track_count);
            let label = egui::RichText::new(raw.as_str()).color(theme::TEXT_BRIGHT());
            let is_sel = match filter {
                LibFilter::Folder(p) => paths_eq(p, &node.path),
                LibFilter::Cue { .. } => tree_sel.is_some_and(|p| paths_eq(p, &node.path)),
                _ => false,
            };
            let has_children = !node.children.is_empty();
            let id = ui.make_persistent_id(("folder", node.path.to_string_lossy().to_string()));
            let default_open = depth == 0;
            // Ancestors of the reveal target must be open so the selected row is reachable.
            let force_open = reveal
                .map(|r| path_is_strict_ancestor(&node.path, r))
                .unwrap_or(false);
            let mut open = if has_children {
                ui.ctx().data_mut(|d| {
                    let v = d.get_temp_mut_or_insert_with(id, || default_open || force_open);
                    if force_open {
                        *v = true;
                    }
                    *v
                })
            } else {
                false
            };

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(depth as f32 * INDENT);
                let (tog_rect, tog_resp) =
                    ui.allocate_exact_size(egui::vec2(TOGGLE_W, TOGGLE_W), egui::Sense::click());
                if has_children {
                    let glyph = if open { "−" } else { "+" };
                    ui.painter().text(
                        tog_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        glyph,
                        egui::FontId::monospace(13.0),
                        theme::TEXT_BRIGHT(),
                    );
                    if tog_resp.clicked() {
                        open = !open;
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(id, open);
                        });
                    }
                }
                // Leaf nodes keep the same toggle-column width (spacer above) so text aligns.
                // A long folder name ends in an ellipsis; hovering shows it whole.
                let resp = truncated_selectable_label(ui, is_sel, label);
                if resp.clicked() {
                    *filter = LibFilter::Folder(node.path.clone());
                    *clicked = Some(node.path.clone());
                }
                if is_sel && *scroll_to_sel {
                    resp.scroll_to_me(Some(egui::Align::Center));
                    *scroll_to_sel = false;
                }
                resp.context_menu(|ui| {
                    if ui.button(open_folder_label).clicked() {
                        Self::open_path_in_os(&node.path);
                        ui.close_menu();
                    }
                    if ui.button(queue_folder_label).clicked() {
                        *queue = Some(node.path.clone());
                        ui.close_menu();
                    }
                    if ui.button(convert_folder_label).clicked() {
                        *convert = Some(node.path.clone());
                        ui.close_menu();
                    }
                    if ui.button(google_folder_label).clicked() {
                        *google = Some(node.path.clone());
                        ui.close_menu();
                    }
                    if ui.button(album_meta_label).clicked() {
                        *album_meta = Some(node.path.clone());
                        ui.close_menu();
                    }
                    if ui.button(refresh_folder_label).clicked() {
                        *refresh = Some(node.path.clone());
                        ui.close_menu();
                    }
                    if ui.button(remove_folder_label).clicked() {
                        *remove = Some(node.path.clone());
                        ui.close_menu();
                    }
                });
            });

            if has_children && open {
                let children: Vec<FolderNode> =
                    node.children_natural().into_iter().cloned().collect();
                Self::show_folder_tree(
                    ui,
                    &children,
                    filter,
                    depth + 1,
                    open_folder_label,
                    remove_folder_label,
                    refresh_folder_label,
                    queue_folder_label,
                    convert_folder_label,
                    google_folder_label,
                    album_meta_label,
                    reveal,
                    tree_sel,
                    scroll_to_sel,
                    remove,
                    refresh,
                    queue,
                    convert,
                    google,
                    album_meta,
                    clicked,
                );
            }
        }
    }

    /// Favorite tracks/albums listed inside the library panel (not only the playlist).
    fn show_favorites_in_library(&mut self, ui: &mut egui::Ui) {
        let tr = self.tr();
        let indices = self.visible_indices();
        if indices.is_empty() {
            ui.label(
                egui::RichText::new(tr.t("favorites_empty"))
                    .color(theme::TEXT_DIM())
                    .small(),
            );
            return;
        }
        let unknown = tr.t("unknown_artist");
        let mut play_idx: Option<usize> = None;
        let row_h = (22.0
            * self
                .typography
                .spacing(crate::typography::TextArea::Library)
                .row_factor())
        .max(16.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, row_h, indices.len(), |ui, range| {
                for row in range {
                    let idx = indices[row];
                    let Some(t) = self.library.tracks.get(idx) else {
                        continue;
                    };
                    let stars = "★".repeat(t.rating as usize);
                    let line = format!("{}  {} — {}", stars, t.title, t.display_artist(&unknown));
                    let sel = self.selected == Some(idx);
                    if truncated_selectable_label(
                        ui,
                        sel,
                        egui::RichText::new(line)
                            .color(theme::TEXT_BRIGHT())
                            .small(),
                    )
                    .clicked()
                    {
                        play_idx = Some(idx);
                    }
                }
            });
        if let Some(idx) = play_idx {
            self.play_index(idx);
        }
    }

    fn folder_open_id(ui: &egui::Ui, path: &Path) -> egui::Id {
        ui.make_persistent_id(("folder", path.to_string_lossy().to_string()))
    }

    fn folder_is_open(ui: &egui::Ui, path: &Path, depth: u32, reveal: Option<&Path>) -> bool {
        let force_open = reveal
            .map(|target| path_is_strict_ancestor(path, target))
            .unwrap_or(false);
        let id = Self::folder_open_id(ui, path);
        ui.ctx()
            .data(|data| data.get_temp::<bool>(id))
            .unwrap_or(depth == 0 || force_open)
            || force_open
    }

    fn set_folder_open(ui: &egui::Ui, path: &Path, open: bool) {
        let id = Self::folder_open_id(ui, path);
        ui.ctx().data_mut(|data| data.insert_temp(id, open));
    }

    fn visible_folder_rows(
        ui: &egui::Ui,
        nodes: &[FolderNode],
        depth: u32,
        reveal: Option<&Path>,
        out: &mut Vec<(PathBuf, bool, bool)>,
    ) {
        for node in nodes {
            let has_children = !node.children.is_empty();
            let open = has_children && Self::folder_is_open(ui, &node.path, depth, reveal);
            out.push((node.path.clone(), has_children, open));
            if open {
                let children: Vec<FolderNode> =
                    node.children_natural().into_iter().cloned().collect();
                Self::visible_folder_rows(ui, &children, depth + 1, reveal, out);
            }
        }
    }

    fn library_nav_folder(&self) -> Option<PathBuf> {
        match &self.lib_filter {
            LibFilter::Folder(path) => Some(path.clone()),
            LibFilter::Cue { .. } => self.lib_tree_sel.clone().or_else(|| {
                self.cue.as_ref().and_then(|sheet| {
                    sheet
                        .tracks
                        .iter()
                        .find(|track| track.audio.is_file())
                        .and_then(|track| track.audio.parent().map(|parent| parent.to_path_buf()))
                })
            }),
            _ => self.lib_tree_sel.clone(),
        }
    }

    fn visible_folder_index(
        rows: &[(PathBuf, bool, bool)],
        nodes: &[FolderNode],
        path: &Path,
    ) -> Option<usize> {
        if let Some(index) = rows.iter().position(|(row, _, _)| paths_eq(row, path)) {
            return Some(index);
        }
        let mut walk = path.to_path_buf();
        while let Some(parent) = Self::folder_parent(nodes, &walk) {
            if let Some(index) = rows.iter().position(|(row, _, _)| paths_eq(row, &parent)) {
                return Some(index);
            }
            walk = parent;
        }
        None
    }

    fn folder_parent(nodes: &[FolderNode], target: &Path) -> Option<PathBuf> {
        for node in nodes {
            if node
                .children_natural()
                .iter()
                .any(|child| paths_eq(&child.path, target))
            {
                return Some(node.path.clone());
            }
            let children: Vec<FolderNode> = node.children_natural().into_iter().cloned().collect();
            if let Some(parent) = Self::folder_parent(&children, target) {
                return Some(parent);
            }
        }
        None
    }

    fn apply_library_nav(&mut self, ui: &egui::Ui, reveal: Option<&Path>) {
        let Some(nav) = self.library_nav.take() else {
            return;
        };
        let mut rows = Vec::new();
        Self::visible_folder_rows(ui, &self.folder_tree_view, 0, reveal, &mut rows);
        if rows.is_empty() {
            return;
        }
        let current = self
            .library_nav_folder()
            .and_then(|path| Self::visible_folder_index(&rows, &self.folder_tree_view, &path));
        let select = |app: &mut Self, path: PathBuf| {
            app.clear_cue();
            app.lib_tree_sel = Some(path.clone());
            app.lib_filter = LibFilter::Folder(path.clone());
            app.folder_reveal = Some(path.clone());
            app.scroll_lib_to_folder = true;
            app.folder_reveal_frames = 12;
            app.auto_open_cue_for_folder(&path);
        };
        match nav {
            LibraryNav::Down => {
                let next = current.map(|i| (i + 1).min(rows.len() - 1)).unwrap_or(0);
                select(self, rows[next].0.clone());
            }
            LibraryNav::Up => {
                let next = current.map(|i| i.saturating_sub(1)).unwrap_or(0);
                select(self, rows[next].0.clone());
            }
            LibraryNav::Right => {
                let Some(index) = current else {
                    select(self, rows[0].0.clone());
                    return;
                };
                let (path, has_children, open) = rows[index].clone();
                if has_children && !open {
                    Self::set_folder_open(ui, &path, true);
                } else if has_children && open && index + 1 < rows.len() {
                    select(self, rows[index + 1].0.clone());
                }
            }
            LibraryNav::Left => {
                let Some(index) = current else {
                    return;
                };
                let (path, has_children, open) = rows[index].clone();
                if has_children && open {
                    Self::set_folder_open(ui, &path, false);
                } else if let Some(parent) = Self::folder_parent(&self.folder_tree_view, &path) {
                    select(self, parent);
                }
            }
        }
    }

    fn paint_folder_browser(&mut self, ui: &mut egui::Ui, open_label: &str) {
        let gen = self.library.generation();
        if self.folder_tree_gen != gen {
            self.folder_tree_view = self.library.folder_tree().clone();
            self.folder_tree_gen = gen;
        }
        let reveal_for_nav = self.folder_reveal.clone();
        self.apply_library_nav(ui, reveal_for_nav.as_deref());
        let reveal = self.folder_reveal.clone();
        let remove_label = self.tr().t("lib_remove_folder");
        let refresh_label = self.tr().t("lib_refresh_folder");
        let queue_label = self.tr().t("queue_folder_add");
        let convert_label = self.tr().t("convert_folder_menu");
        let google_folder_label = self.tr().t("google_folder");
        let album_meta_label = self.tr().t("album_meta_menu");
        let mut remove_folder: Option<PathBuf> = None;
        let mut refresh_folder: Option<PathBuf> = None;
        let mut queue_folder: Option<PathBuf> = None;
        let mut convert_folder: Option<PathBuf> = None;
        let mut google_folder: Option<PathBuf> = None;
        let mut album_meta_folder: Option<PathBuf> = None;
        let mut clicked_folder: Option<PathBuf> = None;
        let filter_before = self.lib_filter.clone();
        let tree_sel = self.lib_tree_sel.clone();
        Self::show_folder_tree(
            ui,
            &self.folder_tree_view,
            &mut self.lib_filter,
            0,
            open_label,
            &remove_label,
            &refresh_label,
            &queue_label,
            &convert_label,
            &google_folder_label,
            &album_meta_label,
            reveal.as_deref(),
            tree_sel.as_deref(),
            &mut self.scroll_lib_to_folder,
            &mut remove_folder,
            &mut refresh_folder,
            &mut queue_folder,
            &mut convert_folder,
            &mut google_folder,
            &mut album_meta_folder,
            &mut clicked_folder,
        );
        if let LibFilter::Folder(folder) = self.lib_filter.clone() {
            self.lib_tree_sel = Some(folder.clone());
            let clicked_again = clicked_folder
                .as_deref()
                .is_some_and(|path| paths_eq(path, &folder));
            if self.lib_filter != filter_before || clicked_again {
                self.clear_cue();
                self.auto_open_cue_for_folder(&folder);
                self.activate_album_folder(&folder);
            }
        } else if self.lib_filter != filter_before {
            if !matches!(self.lib_filter, LibFilter::Cue { .. }) {
                self.lib_tree_sel = None;
            }
            self.clear_active_album();
        }
        if let Some(folder) = remove_folder {
            self.remove_folder_from_library(&folder);
        }
        if let Some(folder) = refresh_folder {
            self.refresh_folder_in_library(&folder);
        }
        if let Some(folder) = queue_folder {
            self.queue_folder_paths(&folder);
        }
        if let Some(folder) = convert_folder {
            let jobs = self.convert_sources_for_folder(&folder);
            if self.convert_dir.is_none() {
                self.convert_dir = Some(folder);
            }
            self.open_convert_dialog(jobs);
        }
        if let Some(folder) = google_folder {
            self.google_search_folder(&folder);
        }
        if let Some(folder) = album_meta_folder {
            self.open_album_meta(folder);
        }
        self.library_hover = ui.rect_contains_pointer(ui.clip_rect());
        if self.folder_reveal.is_some() {
            self.folder_reveal_frames = self.folder_reveal_frames.saturating_sub(1);
            if self.folder_reveal_frames == 0 || !self.scroll_lib_to_folder {
                self.folder_reveal = None;
                self.scroll_lib_to_folder = false;
            } else {
                ui.ctx().request_repaint();
            }
        }
    }

    fn set_output_device(&mut self, name: String) {
        self.active_profile.clear();
        self.output_device = name.trim().to_string();
        let pref = if self.output_device.is_empty() {
            None
        } else {
            Some(self.output_device.clone())
        };
        self.engine.send(EngineCommand::SetOutputDevice(pref));
        self.mark_settings();
        self.status_line = if self.output_device.is_empty() {
            self.tr().t("output_default")
        } else {
            self.tr().tf("output_switched", &self.output_device)
        };
    }

    fn refresh_output_devices(&mut self) {
        self.output_dev_names = None;
        self.output_dev_rx = None;
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("hifi-outdev".into())
            .spawn(move || {
                let _ = tx.send(crate::engine::output::list_output_devices());
            });
        self.output_dev_rx = Some(rx);
    }

    fn poll_output_device_list(&mut self) {
        let msg = {
            let Some(rx) = self.output_dev_rx.as_ref() else {
                return;
            };
            rx.try_recv()
        };
        match msg {
            Ok(names) => {
                self.output_dev_names = Some(names);
                self.output_dev_rx = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.output_dev_rx = None;
                if self.output_dev_names.is_none() {
                    self.output_dev_names = Some(Vec::new());
                }
            }
        }
    }

    /// Original track the stems belong to (falls back to the playing file).
    fn sep_base_path(&self) -> Option<PathBuf> {
        self.sep_base
            .clone()
            .or_else(|| self.engine.snapshot().path.clone())
            .or_else(|| self.last_track_path.clone())
    }

    fn is_stem_path(&self, path: &Path) -> bool {
        self.sep_stems.as_ref().is_some_and(|s| {
            s.vocals.as_deref().is_some_and(|p| m3u::same_path(p, path))
                || s.instrumental
                    .as_deref()
                    .is_some_and(|p| m3u::same_path(p, path))
                || m3u::same_path(&s.dir.join("vocals_hf.wav"), path)
        })
    }

    /// The engine reports a stem's own 0-based position. Session resume stores
    /// the original CUE image's absolute position instead.
    fn base_position_for(&self, path: &Path, position_secs: f64) -> f64 {
        if self.is_stem_path(path) && self.sep_cue_index.is_some() {
            (position_secs + self.sep_cue_start).max(0.0)
        } else {
            position_secs.max(0.0)
        }
    }

    /// The logical source whose stems the UI currently targets. A CUE track is
    /// represented by its whole image plus a synthetic per-track cache key.
    fn sep_target(&self) -> Option<SepTarget> {
        let snap = self.engine.snapshot();
        if let Some(path) = snap.path.as_ref() {
            if self.is_stem_path(path) {
                if let (Some(base), Some(key)) = (self.sep_base.clone(), self.sep_key.clone()) {
                    return Some(SepTarget {
                        base,
                        key,
                        cue_index: self.sep_cue_index,
                        cue_start: self.sep_cue_start,
                        cue_end: self.sep_cue_end,
                    });
                }
            }
        }
        if let Some(sheet) = self.cue.as_ref() {
            let engine_on_cue = snap.path.as_ref().is_some_and(|path| {
                sheet
                    .tracks
                    .iter()
                    .any(|track| m3u::same_path(&track.audio, path))
            });
            let cue_active = engine_on_cue
                || (snap.path.is_none() && matches!(self.lib_filter, LibFilter::Cue { .. }));
            if cue_active {
                let index = self
                    .cue_index
                    .or_else(|| {
                        snap.path
                            .as_ref()
                            .and_then(|path| cue::track_at(&sheet.tracks, path, snap.position_secs))
                    })
                    .or_else(|| matches!(self.lib_filter, LibFilter::Cue { .. }).then_some(0usize));
                if let Some(index) = index {
                    if let Some(track) = sheet.tracks.get(index) {
                        let base = track.audio.clone();
                        let key = separate::cue_source_path(
                            &base,
                            sheet.path.as_deref(),
                            track.number,
                            track.start_secs,
                            track.end_secs,
                        );
                        return Some(SepTarget {
                            base,
                            key,
                            cue_index: Some(index),
                            cue_start: track.start_secs,
                            cue_end: track.end_secs,
                        });
                    }
                }
            }
        }
        let base = snap
            .path
            .clone()
            .filter(|path| !self.is_stem_path(path))
            .or_else(|| self.sep_base.clone())
            .or_else(|| self.last_track_path.clone())?;
        Some(SepTarget {
            key: base.clone(),
            base,
            cue_index: None,
            cue_start: 0.0,
            cue_end: None,
        })
    }

    /// Re-check the stem cache when the playing track changes.
    fn refresh_stems(&mut self) {
        let Some(target) = self.sep_target() else {
            return;
        };
        let same_key = self
            .sep_key
            .as_ref()
            .is_some_and(|key| m3u::same_path(key, &target.key));
        if same_key && (self.sep_stems.is_some() || self.stem_probe_rx.is_some()) {
            return;
        }
        if !same_key {
            self.sep_stems = None;
            self.stem_view = StemKind::Original;
        }
        self.sep_base = Some(target.base);
        self.sep_key = Some(target.key.clone());
        self.sep_cue_index = target.cue_index;
        self.sep_cue_start = target.cue_start;
        self.sep_cue_end = target.cue_end;
        // Sidecar/cache lookup stats the source folder (and canonicalizes it).
        // Keep that off the UI thread so a stalled network share cannot freeze
        // playback; the result is installed by poll_stem_probe.
        let (tx, rx) = mpsc::channel();
        self.stem_probe_rx = Some(rx);
        let sidecar = self.separator.sidecar && target.cue_index.is_none();
        let key = target.key;
        if std::thread::Builder::new()
            .name("hifi-stems".into())
            .spawn(move || {
                let stems = separate::find_stems(&key, sidecar);
                let _ = tx.send((key, stems));
            })
            .is_err()
        {
            self.stem_probe_rx = None;
        }
    }

    fn poll_stem_probe(&mut self) {
        let Some(rx) = self.stem_probe_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok((path, stems)) => {
                let current = self
                    .sep_key
                    .as_ref()
                    .is_some_and(|key| m3u::same_path(key, &path));
                if current && self.sep_stems.is_none() {
                    self.sep_stems = stems.filter(|set| set.any());
                    if self.align.is_none() {
                        self.align_checked = false;
                    }
                    self.stem_view = StemKind::Original;
                }
            }
            Err(mpsc::TryRecvError::Empty) => self.stem_probe_rx = Some(rx),
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }

    /// Play the mix, the vocals or the instrumental at the same position.
    /// Visualisation follows the playing buffer, so the vocal view is
    /// accompaniment-free with no engine changes.
    fn switch_stem(&mut self, kind: StemKind) {
        let Some(base) = self.sep_base.clone() else {
            return;
        };
        let Some(set) = self.sep_stems.clone() else {
            return;
        };
        let target = match kind {
            StemKind::Original => base.clone(),
            StemKind::Vocals if self.separator.keep_hf => {
                let hf = set.dir.join("vocals_hf.wav");
                if hf.is_file() {
                    hf
                } else if let Some(p) = set.path(StemKind::Vocals) {
                    p.to_path_buf()
                } else {
                    return;
                }
            }
            other => match set.path(other) {
                Some(p) => p.to_path_buf(),
                None => return,
            },
        };
        let snap = self.engine.snapshot();
        let current_is_base = snap.path.as_ref().is_some_and(|p| m3u::same_path(p, &base));
        let current_is_stem = snap.path.as_ref().is_some_and(|p| self.is_stem_path(p));
        let here = current_is_base || current_is_stem;
        let raw_pos = if here {
            snap.position_secs
        } else {
            self.last_position_secs
        };
        let target_is_base = m3u::same_path(&target, &base);
        let cue_start = self.sep_cue_start;
        let pos = if current_is_base && !target_is_base {
            (raw_pos - cue_start).max(0.0)
        } else if current_is_stem && target_is_base {
            raw_pos + cue_start
        } else if !here && !target_is_base {
            (raw_pos - cue_start).max(0.0)
        } else {
            raw_pos
        };
        self.stem_view = kind;
        if snap
            .path
            .as_ref()
            .is_some_and(|p| m3u::same_path(p, &target))
        {
            return;
        }
        self.drop_prime();
        self.engine.send(EngineCommand::LoadAndPlay(target.clone()));
        if pos > 0.25 {
            self.cue_seek = Some((target, pos));
        }
        let name = base
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tr = self.tr();
        self.status_line = format!("{} · {name}", tr.t(kind.key()));
    }

    /// Render `vocals_hf.wav` in the background (vocals + high-passed original).
    fn start_hf_mix(&mut self) {
        if self.hf_mix_rx.is_some() {
            return;
        }
        let (Some(base), Some(set)) = (self.sep_base.clone(), self.sep_stems.clone()) else {
            return;
        };
        let Some(voc) = set.vocals.clone() else {
            return;
        };
        let out = set.dir.join("vocals_hf.wav");
        let cutoff = self.separator.hf_cutoff_hz;
        let amount = self.separator.hf_amount;
        let start_secs = self.sep_cue_index.map(|_| self.sep_cue_start);
        let end_secs = self.sep_cue_end;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res =
                separate::make_vocals_hf(&base, start_secs, end_secs, &voc, &out, cutoff, amount)
                    .map(|_| out);
            let _ = tx.send(res);
        });
        self.hf_mix_rx = Some(rx);
        self.status_line = self.tr().t("sep_hf_mixing");
    }

    fn poll_hf_mix(&mut self) {
        let Some(rx) = self.hf_mix_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(out)) => {
                self.status_line = self.tr().t("sep_hf_done");
                // The mix was rewritten at the same path; without forcing a
                // reload the engine keeps playing the previous buffer.
                let snap = self.engine.snapshot();
                let playing = snap.path.as_ref().is_some_and(|p| m3u::same_path(p, &out));
                if playing {
                    let pos = snap.position_secs;
                    self.drop_prime();
                    self.engine.send(EngineCommand::LoadAndPlay(out.clone()));
                    if pos > 0.25 {
                        self.cue_seek = Some((out, pos));
                    }
                } else if self.stem_view == StemKind::Vocals {
                    self.switch_stem(StemKind::Vocals);
                }
            }
            Ok(Err(e)) => self.sep_failed(&e),
            Err(mpsc::TryRecvError::Empty) => self.hf_mix_rx = Some(rx),
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }

    fn start_separation(&mut self) {
        if self.sep_job.is_some() || self.installer.is_some() || self.sofa_installer.is_some() {
            return;
        }
        // Guard against a stale/truncated model name even before the first save.
        let model = separate::normalize_model(&self.separator.model);
        if model != self.separator.model {
            self.separator.model = model;
            self.mark_settings();
        }
        if !separate::env_ready() {
            // No local Demucs yet: ask before downloading anything.
            self.install_dialog = true;
            self.pending_separate = true;
            self.install_gpu_avail = separate::has_nvidia();
            self.install_gpu = self.install_gpu_avail;
            return;
        }
        self.refresh_stems();
        let Some(base) = self.sep_base.clone().or_else(|| self.sep_base_path()) else {
            return;
        };
        let key = self.sep_key.clone().unwrap_or_else(|| base.clone());
        if self.sep_cue_index.is_some() {
            // A CUE track is a range in one image. Demucs must receive only
            // that range, never the whole image.
            if self.sep_convert_rx.is_some() {
                return;
            }
            self.status_line = self.tr().t("sep_cue_prepare");
            let (tx, rx) = mpsc::channel();
            let source = base.clone();
            let key = key.clone();
            let start_secs = self.sep_cue_start;
            let end_secs = self.sep_cue_end;
            let _ = std::thread::Builder::new()
                .name("hifi-cue-pcm".into())
                .spawn(move || {
                    let res = (|| -> Result<PathBuf, String> {
                        let dir = separate::cache_dir(&key);
                        std::fs::create_dir_all(&dir)
                            .map_err(|e| format!("create {}: {e}", dir.display()))?;
                        let wav = dir.join("cue_input.wav");
                        let track = separate::decode_range_44k(&source, start_secs, end_secs)?;
                        separate::write_wav_pcm16(&wav, &track.samples, track.sample_rate)?;
                        Ok(wav)
                    })();
                    let _ = tx.send(res.map(|wav| (key, wav)));
                });
            self.sep_convert_rx = Some(rx);
            return;
        }
        let input = base.clone();
        if separate::is_dsd(&base) {
            // Demucs cannot read DSD: decode to 44.1 kHz PCM on a worker thread
            // so the UI stays responsive (a first-time SACD can take seconds).
            if self.sep_convert_rx.is_some() {
                return;
            }
            self.status_line = self.tr().t("sep_dsd_convert");
            let (tx, rx) = mpsc::channel();
            let src = key.clone();
            let _ = std::thread::Builder::new()
                .name("hifi-dsd-pcm".into())
                .spawn(move || {
                    let res = (|| -> Result<PathBuf, String> {
                        let dir = separate::cache_dir(&src);
                        std::fs::create_dir_all(&dir)
                            .map_err(|e| format!("create {}: {e}", dir.display()))?;
                        let wav = dir.join("dsd_input.wav");
                        let track = crate::engine::dsd::decode_dsd_or_sacd(&src, 44_100)
                            .map_err(|e| format!("DSD→PCM: {e:#}"))?;
                        separate::write_wav_pcm16(&wav, &track.samples, 44_100)?;
                        Ok(wav)
                    })();
                    let _ = tx.send(res.map(|wav| (src, wav)));
                });
            self.sep_convert_rx = Some(rx);
            return;
        }
        match separate::start_with_input(&key, &input, &self.separator) {
            Ok(job) => {
                self.status_line = self.tr().t("sep_started");
                self.sep_job = Some(job);
            }
            Err(e) => self.sep_failed(&e),
        }
    }

    fn sep_failed(&mut self, msg: &str) {
        separate::log_error(&format!(
            "separation failed: {msg}\n  data_dir={}\n  cache_root={}\n  cmd={}",
            persist::data_dir().display(),
            separate::cache_root().display(),
            self.separator.cmd
        ));
        self.status_line = format!("{}: {msg}", self.tr().t("sep_failed"));
    }

    fn poll_separation(&mut self) {
        self.poll_hf_mix();
        self.poll_shift_save();
        let install_result = self.installer.as_mut().and_then(|i| i.poll());
        if let Some(res) = install_result {
            self.installer = None;
            match res {
                Ok(()) => {
                    self.status_line = self.tr().t("install_done");
                    // A venv created during this session should replace the
                    // plain `python` template.
                    if self.separator.cmd.trim() == separate::DEFAULT_CMD {
                        self.separator.cmd = separate::default_command();
                        self.mark_settings();
                    }
                    let again = self.pending_separate;
                    self.pending_separate = false;
                    if again {
                        self.start_separation();
                    }
                }
                Err(e) => {
                    self.pending_separate = false;
                    self.sep_failed(&format!("install: {e}"));
                }
            }
        }
        if let Some(rx) = self.sep_gpu_rx.take() {
            match rx.try_recv() {
                Ok(v) => self.sep_gpu = Some(v),
                Err(mpsc::TryRecvError::Empty) => self.sep_gpu_rx = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
        if let Some(rx) = self.sep_convert_rx.take() {
            match rx.try_recv() {
                Ok(Ok((source, wav))) => {
                    match separate::start_with_input(&source, &wav, &self.separator) {
                        Ok(job) => {
                            self.sep_job = Some(job);
                            self.status_line = self.tr().t("sep_started");
                        }
                        Err(e) => self.sep_failed(&e),
                    }
                    return;
                }
                Ok(Err(e)) => {
                    self.sep_failed(&e);
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => self.sep_convert_rx = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => {
                    let message = self.tr().t("sep_prepare_lost");
                    self.sep_failed(&message);
                    return;
                }
            }
        }
        let Some(job) = self.sep_job.as_mut() else {
            return;
        };
        let Some(result) = job.poll() else {
            return;
        };
        let base = job.source.clone();
        self.sep_job = None;
        let cache = separate::cache_dir(&base);
        let _ = std::fs::remove_file(cache.join("dsd_input.wav"));
        let _ = std::fs::remove_file(cache.join("cue_input.wav"));
        match result {
            Ok(set) => {
                // Only adopt the stems if the user is still on the separated
                // track; otherwise they stay on disk and `refresh_stems` finds
                // them when that track is played again.
                let current_key = self.sep_key.clone();
                if current_key
                    .as_ref()
                    .is_some_and(|key| m3u::same_path(key, &base))
                {
                    self.sep_stems = Some(set);
                    if self.align.is_none() {
                        self.align_checked = false;
                    }
                    self.stem_view = StemKind::Original;
                }
                self.status_line = self.tr().t("sep_done");
                if self.separator.keep_hf {
                    self.start_hf_mix();
                }
            }
            Err(e) => self.sep_failed(&e),
        }
    }

    fn export_vocals(&mut self) {
        let Some(src) = self.sep_stems.as_ref().and_then(|s| s.vocals.clone()) else {
            return;
        };
        let Some(dir) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        let ext = src
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_else(|| "wav".into());
        let mut base = self
            .sep_base
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "vocals".into());
        if let (Some(index), Some(sheet)) = (self.sep_cue_index, self.cue.as_ref()) {
            if let Some(track) = sheet.tracks.get(index) {
                base = format!("{base} - {:02}", track.number);
            }
        }
        let dest = dir.join(format!("{base} - vocals.{ext}"));
        self.status_line = match separate::export_to(&src, &dest) {
            Ok(()) => format!("{}: {}", self.tr().t("sep_exported"), dest.display()),
            Err(e) => format!("{}: {e}", self.tr().t("sep_failed")),
        };
    }

    fn save_shifted_instrumental(&mut self) {
        if self.shift_save_rx.is_some() {
            return;
        }
        let shift = self.engine.snapshot().pitch_semitones;
        let Some(src) = self.sep_stems.as_ref().and_then(|s| s.instrumental.clone()) else {
            self.status_line = self.tr().t("transpose_save_need");
            return;
        };
        if shift == 0 {
            self.status_line = self.tr().t("transpose_save_need");
            return;
        }
        let mut base = self
            .sep_base
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "instrumental".into());
        if let (Some(index), Some(sheet)) = (self.sep_cue_index, self.cue.as_ref()) {
            if let Some(track) = sheet.tracks.get(index) {
                base = format!("{base} - {:02}", track.number);
            }
        }
        let tag = if shift > 0 {
            format!("+{shift}")
        } else {
            shift.to_string()
        };
        let default_name = format!("{base} - instrumental {tag}.wav");
        let filter = self.tr().t("wav_filter");
        let Some(mut dest) = rfd::FileDialog::new()
            .add_filter(&filter, &["wav"])
            .set_file_name(&default_name)
            .save_file()
        else {
            return;
        };
        if dest.extension().is_none() {
            dest.set_extension("wav");
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res = write_shifted_instrumental(&src, &dest, shift).map(|_| dest);
            let _ = tx.send(res);
        });
        self.shift_save_rx = Some(rx);
        self.status_line = self.tr().t("transpose_saving");
    }

    fn poll_shift_save(&mut self) {
        let Some(rx) = self.shift_save_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(path)) => {
                self.status_line =
                    format!("{}: {}", self.tr().t("transpose_saved"), path.display());
            }
            Ok(Err(e)) => {
                self.status_line = format!("{}: {e}", self.tr().t("sep_failed"));
            }
            Err(mpsc::TryRecvError::Empty) => self.shift_save_rx = Some(rx),
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }

    fn measure_caches(&mut self) {
        if self.cache_usage_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("cache-usage".into())
            .spawn(move || {
                let rows = crate::cache::CacheKind::ALL
                    .into_iter()
                    .map(|kind| {
                        let dir = kind.dir();
                        let usage = crate::cache::usage(&dir);
                        (kind, dir, usage)
                    })
                    .collect();
                let _ = tx.send(rows);
            });
        if spawned.is_ok() {
            self.cache_usage_rx = Some(rx);
        }
    }

    /// Why a cache cannot be emptied or moved right now, if it cannot.
    fn cache_busy(&self, kind: crate::cache::CacheKind) -> bool {
        match kind {
            crate::cache::CacheKind::Stems => {
                self.sep_job.is_some()
                    || self.align_job.is_some()
                    || self.stem_view != StemKind::Original
            }
            _ => false,
        }
    }

    fn clear_cache(&mut self, kind: crate::cache::CacheKind) {
        if self.cache_clear_rx.is_some() || self.cache_busy(kind) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("cache-clear".into())
            .spawn(move || {
                let dir = kind.dir();
                let removed = crate::cache::clear(&dir);
                let _ = tx.send((kind, dir, removed));
            });
        if spawned.is_ok() {
            self.cache_clear_rx = Some(rx);
        }
    }

    fn poll_cache_tasks(&mut self) {
        if let Some(rx) = self.cache_usage_rx.take() {
            match rx.try_recv() {
                Ok(rows) => self.cache_usage = Some(rows),
                Err(mpsc::TryRecvError::Empty) => self.cache_usage_rx = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
        let Some(rx) = self.cache_clear_rx.take() else {
            return;
        };
        let (kind, dir, removed) = match rx.try_recv() {
            Ok(done) => done,
            Err(mpsc::TryRecvError::Empty) => {
                self.cache_clear_rx = Some(rx);
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => return,
        };
        match kind {
            crate::cache::CacheKind::Stems => self.forget_stems(),
            crate::cache::CacheKind::Covers => {
                // The catalog pointed at the deleted files; look the covers
                // up again when they are next shown.
                if self.library.forget_covers_under(&dir) > 0 {
                    self.invalidate_list_view();
                    self.mark_persist();
                }
                self.cover_miss.clear();
                self.cover_decode_miss.clear();
            }
            _ => {}
        }
        self.status_line = self.tr().tf2(
            "cache_cleared",
            removed.files,
            crate::cache::format_bytes(removed.bytes),
        );
        self.measure_caches();
    }

    /// Look again for the current track's stems (their folder was emptied
    /// or moved).
    fn forget_stems(&mut self) {
        self.sep_stems = None;
        self.sep_key = None;
        self.stem_probe_rx = None;
        self.refresh_stems();
    }

    fn move_legacy_caches(&mut self) {
        let mut moved = 0usize;
        let mut failed: Option<String> = None;
        for (kind, from, to) in crate::cache::movable_legacy() {
            if self.cache_busy(kind) {
                failed = Some(self.tr().t("cache_busy"));
                continue;
            }
            match crate::cache::move_dir(&from, &to) {
                Ok(()) => moved += 1,
                Err(e) => failed = Some(e),
            }
        }
        separate::forget_cache_root();
        self.forget_stems();
        self.status_line = match failed {
            Some(e) => self.tr().tf("cache_move_failed", e),
            None => self.tr().tf("cache_moved", moved),
        };
        self.measure_caches();
    }

    fn draw_sep_panel(&mut self, ui: &mut egui::Ui) {
        compact_panel_style(ui);
        egui::ScrollArea::vertical().show(ui, |ui| {
            compact_panel_style(ui);
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.spacing_mut().item_spacing.x = 6.0;
            self.draw_sep_body(ui);
        });
    }

    fn staff_context_menu(&mut self, resp: &egui::Response, ctx: &egui::Context) {
        let open_label = self.tr().t("staff_popout");
        let close_label = self.tr().t("staff_popout_close");
        let clear_label = self.tr().t("staff_clear_sel");
        let mut open = false;
        let mut close = false;
        let mut clear = false;
        let mut delete_pitch = false;
        let mut show_sel = false;
        resp.context_menu(|ui| {
            if self.staff_popout {
                if ui.button(&close_label).clicked() {
                    close = true;
                    ui.close_menu();
                }
            } else if ui.button(&open_label).clicked() {
                open = true;
                ui.close_menu();
            }
            if self.viz_sel.is_some() && ui.button(self.tr().t("staff_show_sel")).clicked() {
                show_sel = true;
                ui.close_menu();
            }
            if self.viz_sel.is_some() && ui.button(&clear_label).clicked() {
                clear = true;
                ui.close_menu();
            }
            if self.viz_sel.is_some() && ui.button(self.tr().t("staff_delete_pitch")).clicked() {
                delete_pitch = true;
                ui.close_menu();
            }
        });
        if open {
            self.open_staff_popout(ctx);
        }
        if close {
            self.staff_popout = false;
        }
        if clear {
            self.viz_sel = None;
            self.viz_drag_from = None;
        }
        if delete_pitch {
            self.delete_selected_pitch_curve();
        }
        if show_sel {
            self.fit_view_to_selection();
        }
    }

    fn delete_selected_pitch_curve(&mut self) {
        let Some((a, b)) = self.viz_sel else {
            return;
        };
        let snap = self.engine.snapshot();
        let origin = self.score_origin(snap.path.as_deref());
        let start = (a.min(b) - origin).max(0.0);
        let end = (a.max(b) - origin).max(start);
        if end - start < 0.02 {
            return;
        }
        self.pitch_cuts.push((start, end));
        if let Some(score) = self.score.as_mut() {
            if !score.hz.is_empty() {
                score::erase_pitch_range(score, start, end);
                self.score_selected = None;
                self.persist_score();
            }
        }
        self.score_status = self.tr().t("staff_pitch_deleted");
    }

    fn blank_pitch_cuts(
        &self,
        contour: &mut crate::engine::pitch::PitchContour,
        page_start: f64,
        page_secs: f64,
    ) {
        if self.pitch_cuts.is_empty() || contour.cols == 0 || page_secs <= 0.0 {
            return;
        }
        let cols = contour.cols.min(contour.hz.len());
        for i in 0..cols {
            let t = page_start + (i as f64 + 0.5) / cols as f64 * page_secs;
            if self
                .pitch_cuts
                .iter()
                .any(|&(start, end)| t >= start && t < end)
            {
                contour.hz[i] = 0.0;
                if let Some(conf) = contour.conf.get_mut(i) {
                    *conf = 0.0;
                }
            }
        }
    }

    fn open_staff_popout(&mut self, ctx: &egui::Context) {
        let screen_w = ctx.input(|i| {
            i.viewport()
                .monitor_size
                .map(|size| size.x)
                .unwrap_or_else(|| i.screen_rect().width())
        });
        self.staff_popout_w = (screen_w * 0.75).max(480.0);
        // Keep the staff itself at the height it already has in the player.
        self.staff_popout_h = (self.staff_view_h + 28.0).max(96.0);
        self.staff_popout_place = true;
        self.staff_popout = true;
    }
}

impl HiFiApp {
    /// A job running elsewhere whose progress or result the window shows.
    fn background_busy(&self) -> bool {
        self.align_job.is_some()
            || self.sofa_installer.is_some()
            || self.installer.is_some()
            || self.sep_job.is_some()
            || self.sep_gpu_rx.is_some()
            || self.stem_probe_rx.is_some()
            || self.convert_rx.is_some()
            || self.upnp_browse_busy
            || self.upnp_scanning
            || self.library_save_rx.is_some()
            || self.settings_save_rx.is_some()
            || self.library_prune_rx.is_some()
            || self.cache_usage_rx.is_some()
            || self.cache_clear_rx.is_some()
            || self.font_load_rx.is_some()
            || self.album_info_rx.is_some()
            || !self.cover_resolve_inflight.is_empty()
            || !self.cover_decode_inflight.is_empty()
    }

    fn prepare_frame(
        &mut self,
        ctx: &egui::Context,
    ) -> (
        crate::engine::player::PlayerSnapshot,
        Vec<usize>,
        Option<egui::TextureHandle>,
    ) {
        self.poll_stem_probe();
        self.poll_separation();
        #[cfg(target_os = "windows")]
        self.handle_tray(ctx);
        self.os_media.ensure_attached();
        self.handle_dropped_files(ctx);
        self.handle_keyboard_shortcuts(ctx);
        self.handle_os_media_cmds();

        // Taskbar button uses shell/.exe icons; re-apply once the HWND exists.
        #[cfg(target_os = "windows")]
        crate::win_icon::apply_exe_icons_to_window();

        // Apply CJK font when background read finishes (keeps first paint instant).
        if let Some(rx) = self.font_load_rx.take() {
            match rx.try_recv() {
                Ok(loaded) => {
                    // Windows: huge YaHei + Defender can freeze set_fonts; macOS
                    // needs ~15–40 MB Songti/STHeiti so the limit is higher there.
                    if loaded.bytes.len() > fonts::apply_size_limit_bytes() {
                        let tr = self.tr();
                        self.font_status = tr.t("font_too_large");
                        eprintln!(
                            "CJK font skipped ({} bytes > limit {}): {}",
                            loaded.bytes.len(),
                            fonts::apply_size_limit_bytes(),
                            loaded.path.display()
                        );
                    } else {
                        let name = fonts::apply_fonts(ctx, &loaded, &self.typography);
                        self.font_base = Some(loaded);
                        let tr = self.tr();
                        self.font_status = tr.tf("font_ok", name);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.font_load_rx = Some(rx);
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let tr = self.tr();
                    self.font_status = tr.t("font_missing");
                }
            }
        }
        if let Some(rx) = self.exclusive_probe_rx.take() {
            match rx.try_recv() {
                Ok(msg) => self.exclusive_note_raw = msg,
                Err(mpsc::TryRecvError::Empty) => {
                    self.exclusive_probe_rx = Some(rx);
                }
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
        if let Some(rx) = self.library_prune_rx.take() {
            match rx.try_recv() {
                Ok(changes) => {
                    let keep_path = self
                        .selected
                        .and_then(|i| self.library.tracks.get(i).map(|t| t.path.clone()));
                    let (removed, updated) = self.library.apply_scan(&changes);
                    let changed = removed > 0;
                    if changed {
                        let n = self.library.tracks.len();
                        self.status_line = self.tr().tf("library_restored", n);
                        // Row numbers shifted; marks by index are no longer valid.
                        self.marked.clear();
                        self.mark_anchor = None;
                    }
                    if let Some(path) = keep_path {
                        self.selected = self.library.tracks.iter().position(|t| t.path == path);
                        if self.selected.is_some() && self.engine.snapshot().path.is_none() {
                            self.scroll_track_frames = 12;
                        }
                    }
                    self.invalidate_list_view();
                    // Allow cover resolve again after sidecar rescan (Cover.jpg on Z: etc.).
                    self.cover_miss.clear();
                    self.cover_decode_miss.clear();
                    // Only save when the prune actually removed tracks. Saving on
                    // every startup rotated the .bak copies even when nothing
                    // changed, so an empty catalog could overwrite all backups.
                    if changed || updated > 0 {
                        self.mark_persist();
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.library_prune_rx = Some(rx);
                }
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
        self.poll_cover_jobs(ctx);
        self.poll_duration_probes();
        self.poll_album_meta();
        self.poll_album_info(ctx);
        self.poll_upnp();
        self.poll_output_device_list();
        let snap = self.engine.snapshot();
        self.follow_view_if_needed(&snap);
        self.observe_key_page(&snap);
        self.sync_score();
        self.poll_score_job();
        self.poll_sofa_install();
        self.poll_align_job();
        if snap.endpoint_gen != self.seen_endpoint_gen {
            self.seen_endpoint_gen = snap.endpoint_gen;
            if !snap.endpoint_names.is_empty() {
                self.output_dev_names = Some(snap.endpoint_names.clone());
            }
        }
        if snap.adopt_gen != self.seen_adopt_gen {
            self.seen_adopt_gen = snap.adopt_gen;
            let name = snap.adopt_name.trim();
            if !name.is_empty() && !self.output_device.eq_ignore_ascii_case(name) {
                self.output_device = name.to_string();
                self.status_line = self.tr().tf("output_switched", name);
                self.mark_settings();
            }
        }

        // Armed only when a load was asked to resume mid-track. Startup does not arm this.
        if let Some((path, pos)) = self.resume_pending.clone() {
            if snap.path.as_ref() == Some(&path) && snap.duration_secs > 0.25 {
                let max_pos = (snap.duration_secs - 0.35).max(0.0);
                let seek_to = pos.clamp(0.0, max_pos);
                if seek_to > 0.2 {
                    self.engine.send(EngineCommand::Seek(seek_to));
                }
                self.engine.send(EngineCommand::Pause);
                self.last_position_secs = seek_to;
                self.resume_pending = None;
            } else if snap.error.is_some()
                || (snap.path.is_some() && snap.path.as_ref() != Some(&path))
            {
                self.resume_pending = None;
            }
        }

        if let Some((path, pos)) = self.cue_seek.clone() {
            if snap.path.as_ref().is_some_and(|p| m3u::same_path(p, &path))
                && snap.duration_secs > 0.25
            {
                let max_pos = (snap.duration_secs - 0.05).max(0.0);
                self.engine.send(EngineCommand::Seek(pos.min(max_pos)));
                self.cue_seek = None;
            } else if snap.error.is_some() {
                self.cue_seek = None;
            }
        } else if self.cue_seek.is_none()
            && matches!(self.lib_filter, LibFilter::Cue { .. })
            && self.cue_index.is_some()
        {
            if let Some(path) = snap.path.clone() {
                if let Some(i) = self
                    .cue
                    .as_ref()
                    .and_then(|sheet| cue::track_at(&sheet.tracks, &path, snap.position_secs))
                {
                    let changed = self.cue_index != Some(i);
                    self.cue_index = Some(i);
                    if changed {
                        if let Some(sheet) = self.cue.clone() {
                            self.begin_lyrics_for_cue(&sheet, i);
                        }
                        self.refresh_stems();
                    }
                }
            }
        }

        // Remember last track / position for the next launch (disk write throttled).
        // While a stem is playing, remember the original track instead so the next
        // launch resumes the real library entry, not a cache file.
        if let Some(path) = snap.path.as_ref() {
            let persist_path = if self.is_stem_path(path) {
                self.sep_base.clone()
            } else {
                Some(path.clone())
            };
            let base_position = self.base_position_for(path, snap.position_secs);
            if let Some(path) = persist_path {
                let path_changed = self.last_track_path.as_ref() != Some(&path);
                self.last_track_path = Some(path);
                self.last_position_secs = base_position;
                if path_changed
                    || (self.last_position_secs - self.last_pos_persist_secs).abs() >= 5.0
                {
                    self.last_pos_persist_secs = self.last_position_secs;
                    self.save_session_now();
                }
            }
        }

        let path_changed = snap.path != self.last_snap_path;
        // `send(LoadAndPlay)` stamps last_cmd as "queue LoadAndPlay …" immediately.
        // The engine later replaces that with "LoadAndPlay …". Only the latter means
        // the load finished; a same-path load never trips `path_changed`.
        let load_acked = self.skip_queue_pop
            && snap.last_cmd != self.skip_anchor_cmd
            && snap.last_cmd.starts_with("LoadAndPlay");
        let mut skip_consumed = false;
        if path_changed {
            self.album_preview = false;
            self.last_snap_path = snap.path.clone();
            self.view_start = None;
            self.view_secs = 4.0;
            self.view_follow = true;
            self.send_view();
            self.viz_sel = None;
            self.viz_drag_from = None;
            self.refresh_stems();
            if let Some(path) = snap.path.as_ref() {
                if self.skip_queue_pop {
                    self.skip_queue_pop = false;
                    skip_consumed = true;
                } else if self.mode != PlaybackMode::RepeatOne
                    && self.play_queue.front_matches(path)
                {
                    self.play_queue.pop_front();
                }
                if let Some((idx, track)) = self
                    .library
                    .tracks
                    .iter()
                    .enumerate()
                    .find(|(_, t)| &t.path == path)
                    .map(|(i, t)| (i, t.clone()))
                {
                    self.selected = Some(idx);
                    self.apply_replaygain_for_track(&track);
                    self.begin_lyrics_for(&track);
                    self.prime_following_track();
                }
            }
        } else if load_acked {
            self.skip_queue_pop = false;
            skip_consumed = true;
        }

        // Publish Now Playing / SMTC metadata for OS media keys.
        {
            // A stem plays from the cache; show the original track's metadata.
            let lookup = if let Some(path) = snap.path.as_ref() {
                if self.is_stem_path(path) {
                    self.sep_base.clone()
                } else {
                    Some(path.clone())
                }
            } else {
                None
            };
            let (mut title, mut artist, mut album, cover) = if let Some(path) = snap.path.as_ref() {
                self.library
                    .tracks
                    .iter()
                    .find(|t| Some(&t.path) == lookup.as_ref())
                    .map(|t| {
                        (
                            t.title.clone(),
                            t.artist.clone(),
                            t.album.clone(),
                            t.cover.clone(),
                        )
                    })
                    .unwrap_or_else(|| {
                        (
                            path.file_stem()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                            String::new(),
                            String::new(),
                            None,
                        )
                    })
            } else {
                (String::new(), String::new(), String::new(), None)
            };
            if let Some(track) = self.current_cue_track(snap.path.as_deref()) {
                title = track.title.clone();
                if !track.performer.is_empty() {
                    artist = track.performer.clone();
                }
                if let Some(sheet) = self.cue.as_ref() {
                    if !sheet.album.is_empty() {
                        album = sheet.album.clone();
                    }
                }
            }
            if self.stem_view != StemKind::Original {
                let tag = self.tr().t(self.stem_view.key());
                title = format!("{title} · {tag}");
            }
            self.os_media.sync(
                &title,
                &artist,
                &album,
                snap.duration_secs,
                snap.position_secs,
                snap.playing,
                cover.as_deref(),
            );
        }
        // RepeatOne gapless keeps the same path — re-prime on falling edge of gapless_armed.
        // A queued copy of the same file also swaps without a path change.
        if self.prev_gapless_armed && !snap.gapless_armed && snap.playing {
            // Same-path gapless (queue head is the file already playing) has no
            // path change. A manual play_next of that same file also drops
            // gapless_armed; `skip_consumed` keeps that from popping twice.
            if !path_changed && !skip_consumed && self.mode != PlaybackMode::RepeatOne {
                if self.skip_queue_pop {
                    self.skip_queue_pop = false;
                } else if let Some(path) = snap.path.as_ref() {
                    if self.play_queue.front_matches(path) {
                        self.play_queue.pop_front();
                    }
                }
            }
            self.prime_following_track();
        }
        self.prev_gapless_armed = snap.gapless_armed;
        self.last_engine_cmd = snap.last_cmd.clone();
        // Persist duration learned from playback.
        if let Some(idx) = self.selected {
            if snap.duration_secs > 0.5 {
                if let Some(t) = self.library.tracks.get_mut(idx) {
                    let mut changed = false;
                    if (t.duration_secs - snap.duration_secs).abs() > 0.5 {
                        t.duration_secs = snap.duration_secs;
                        changed = true;
                    }
                    // Do not freeze the idle 48 kHz mix rate onto a DSD track.
                    // The lyrics panel reads the live output rate while it is playing.
                    let dsd_file = t.bit_depth == 1
                        || t.path.to_string_lossy().contains("|SACD|")
                        || t.path
                            .extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| {
                                e.eq_ignore_ascii_case("dsf") || e.eq_ignore_ascii_case("dff")
                            });
                    if !dsd_file && t.sample_rate_hz == 0 && snap.sample_rate > 0 {
                        t.sample_rate_hz = snap.sample_rate;
                        changed = true;
                    }
                    if t.channels == 0 {
                        t.channels = 2;
                        changed = true;
                    }
                    if changed {
                        self.mark_persist();
                    }
                }
            }
        }
        if let (Some(a), Some(b)) = (self.ab_a, self.ab_b) {
            if snap.playing && snap.position_secs >= b {
                self.engine.send(EngineCommand::Seek(a));
            }
        }

        self.poll_page_play(ctx, &snap);
        self.poll_sleep(ctx, snap.finished);

        if snap.finished
            && self.advance_armed
            && self.page_play.is_none()
            && !self.page_play_pending
        {
            // Engine has a primed next buffer — let it swap; do not LoadAndPlay over it.
            if snap.gapless_armed {
                // wait for seamless path change
            } else {
                self.advance_armed = false;
                match self.mode {
                    PlaybackMode::RepeatOne => {
                        if let Some(i) = self.selected {
                            self.play_index(i);
                        }
                    }
                    _ => self.play_next(1),
                }
            }
        } else if snap.playing {
            self.advance_armed = true;
        }

        self.refresh_playlist_rows();
        let indices = self.visible_indices();
        self.kick_duration_probes(&indices);
        let cover_path = self.ensure_cover_path();
        let cover_tex = cover_path.as_ref().and_then(|p| self.cover_texture(ctx, p));
        (snap, indices, cover_tex)
    }

    fn draw_top_chrome(&mut self, ctx: &egui::Context) {
        let tr = self.tr();
        // —— Top chrome ——
        // macOS: native title bar is traffic lights only (no app glyph), so brand the
        // content chrome with the E mark. Windows/Linux: taskbar/title already carry it.
        let mac_brand = cfg!(target_os = "macos");
        let top_h = if mac_brand { 44.0 } else { 36.0 };
        let app_logo = if mac_brand {
            self.app_logo_texture(ctx)
        } else {
            None
        };
        egui::TopBottomPanel::top("top")
            .exact_height(top_h)
            .frame(
                egui::Frame::none()
                    .fill(theme::BG_PANEL())
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER()))
                    .inner_margin(egui::Margin::symmetric(
                        10.0,
                        if mac_brand { 8.0 } else { 6.0 },
                    )),
            )
            .show_fixed(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width() * 0.45, ui.available_height()),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            if let Some(tex) = app_logo.as_ref() {
                                let side = 28.0_f32;
                                let logo_resp = ui.add(
                                    egui::Image::new(tex)
                                        .fit_to_exact_size(egui::vec2(side, side))
                                        .rounding(egui::Rounding::same(6.0)),
                                );
                                logo_resp.on_hover_text(crate::brand::APP_TITLE);
                                ui.add_space(8.0);
                                ui.vertical(|ui| {
                                    ui.add_space(1.0);
                                    ui.label(
                                        egui::RichText::new(crate::brand::APP_TITLE)
                                            .color(theme::TEXT_BRIGHT())
                                            .size(14.0)
                                            .strong(),
                                    );
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "v{}",
                                            env!("CARGO_PKG_VERSION")
                                        ))
                                        .color(theme::TEXT_DIM())
                                        .size(10.0),
                                    );
                                });
                            } else {
                                ui.label(
                                    egui::RichText::new(crate::brand::APP_TITLE)
                                        .color(theme::TEXT_BRIGHT())
                                        .strong(),
                                );
                                ui.label(
                                    egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                                        .color(theme::TEXT_DIM())
                                        .small(),
                                );
                            }
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(tr.t("import_folder")).clicked() {
                            self.import_folder();
                        }
                        if ui.button(tr.t("import_files")).clicked() {
                            self.import_files();
                        }
                        if ui.button(tr.t("save_m3u")).clicked() {
                            self.save_m3u_dialog();
                        }
                        if ui.button(tr.t("open_m3u")).clicked() {
                            self.open_m3u_dialog();
                        }
                        if ui.button(tr.t("open_cue")).clicked() {
                            self.open_cue_dialog();
                        }
                        ui.add(
                            egui::TextEdit::singleline(&mut self.query)
                                .id(egui::Id::new("hifi_search"))
                                .desired_width(180.0)
                                .hint_text(tr.t("search")),
                        );
                    });
                });
            });
    }

    fn draw_engine_status(
        &mut self,
        ctx: &egui::Context,
        snap: &crate::engine::player::PlayerSnapshot,
    ) {
        // Full-width engine status — never share a row with RTL import/search (was clipped).
        egui::TopBottomPanel::top("engine_status")
            .exact_height(26.0)
            .frame(
                egui::Frame::none()
                    .fill(if snap.error.is_some() {
                        egui::Color32::from_rgb(48, 18, 18)
                    } else {
                        theme::BG()
                    })
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER()))
                    .inner_margin(egui::Margin::symmetric(10.0, 4.0)),
            )
            .show_fixed(ctx, |ui| {
                ui.horizontal(|ui| {
                    let device = if snap.device_name.is_empty() {
                        "—"
                    } else {
                        snap.device_name.as_str()
                    };
                    ui.label(
                        egui::RichText::new(format!("♪ {device}"))
                            .color(theme::TEXT_DIM())
                            .small(),
                    );
                    ui.separator();
                    ui.label(
                        egui::RichText::new(format!("t{}", snap.engine_tick))
                            .color(theme::TEXT_DIM())
                            .small(),
                    );
                    ui.separator();
                    if let Some(err) = snap.error.as_ref() {
                        let msg = self.localize(&format!("错误: {err}"));
                        ui.label(
                            egui::RichText::new(msg)
                                .color(egui::Color32::from_rgb(255, 120, 100))
                                .strong(),
                        );
                    } else {
                        // Always show engine status (queued/opening/decoding/playing).
                        // Local status_line is only a fallback when engine is still idle.
                        let idle = snap.status.contains("engine ready")
                            || snap.status.contains("click a track")
                            || snap.status == "starting…"
                            || snap.status == "ready";
                        let text = if !idle && !snap.status.is_empty() {
                            snap.status.as_str()
                        } else if !self.status_line.is_empty() {
                            self.status_line.as_str()
                        } else if !snap.status.is_empty() {
                            snap.status.as_str()
                        } else {
                            "—"
                        };
                        let text = self.localize(text);
                        ui.label(
                            egui::RichText::new(text)
                                .color(theme::TEXT_BRIGHT())
                                .strong(),
                        );
                    }
                    if !snap.last_cmd.is_empty() {
                        ui.separator();
                        ui.label(
                            egui::RichText::new(&snap.last_cmd)
                                .color(theme::TEXT_DIM())
                                .small(),
                        );
                    }
                });
            });
    }

    fn draw_bottom_bar(
        &mut self,
        ctx: &egui::Context,
        snap: &crate::engine::player::PlayerSnapshot,
        indices: &[usize],
    ) {
        let tr = self.tr();
        // —— Bottom bar: title | large centered transport | volume ——
        egui::TopBottomPanel::bottom("bottom")
            .exact_height(104.0)
            .frame(
                egui::Frame::none()
                    .fill(theme::BG_PANEL())
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER()))
                    .inner_margin(egui::Margin::symmetric(12.0, 6.0)),
            )
            .show_fixed(ctx, |ui| {
                let mut title = self
                    .selected
                    .and_then(|i| self.library.tracks.get(i))
                    .map(|t| t.title.clone())
                    .unwrap_or_else(|| "—".into());
                let mut artist = self
                    .selected
                    .and_then(|i| self.library.tracks.get(i))
                    .map(|t| t.display_artist(&tr.t("unknown_artist")))
                    .unwrap_or_default();
                if let Some(track) = self.current_cue_track(snap.path.as_deref()) {
                    title = track.title.clone();
                    if !track.performer.is_empty() {
                        artist = track.performer.clone();
                    }
                }
                if self.stem_view != StemKind::Original {
                    let tag = tr.t(self.stem_view.key());
                    title = format!("{title} · {tag}");
                }

                // Row 1: three equal columns — title | large transport | volume
                let (row1, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 56.0),
                    egui::Sense::hover(),
                );
                let col_w = row1.width() / 3.0;
                let left_r =
                    egui::Rect::from_min_size(row1.left_top(), egui::vec2(col_w, row1.height()));
                let mid_r = egui::Rect::from_min_size(
                    egui::pos2(row1.left() + col_w, row1.top()),
                    egui::vec2(col_w, row1.height()),
                );
                let right_r = egui::Rect::from_min_size(
                    egui::pos2(row1.left() + col_w * 2.0, row1.top()),
                    egui::vec2(col_w, row1.height()),
                );

                ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(left_r)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        ui.vertical(|ui| {
                            ui.set_max_width(col_w - 8.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&title)
                                        .size(14.0)
                                        .color(theme::TEXT_BRIGHT())
                                        .strong(),
                                )
                                .truncate(),
                            );
                            if !artist.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&artist)
                                            .color(theme::TEXT_DIM())
                                            .small(),
                                    )
                                    .truncate(),
                                );
                            }
                        });
                    },
                );

                ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(mid_r)
                        .layout(egui::Layout::top_down(egui::Align::Center)),
                    |ui| {
                        // Equal-size transport: prev / play / stop / next / slow / fast / lyrics + A−/A+.
                        let btn = 36.0_f32;
                        let size_btn_w = 28.0_f32;
                        let gap_x = 6.0_f32;
                        let rate = if snap.playback_rate > 0.01 {
                            snap.playback_rate
                        } else {
                            1.0
                        };
                        let rate_tip = tr.tf("rate_tip", format!("{rate:.2}"));
                        let transport_pad = if self.transport_row_w > 0.0 {
                            ((ui.available_width() - self.transport_row_w) * 0.5).max(0.0)
                        } else {
                            0.0
                        };
                        let transport_row = ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap_x;
                            // Horizontal rows start at the left edge of their
                            // container; the cached content width supplies an
                            // exact half-leftover pad so it stays centred at any
                            // window/fullscreen size.
                            ui.add_space(transport_pad);

                            let icon_btn = |label: &str| {
                                egui::Button::new(egui::RichText::new(label).size(16.0))
                            };
                            let text_btn = |label: &str, selected: bool| {
                                let pal = theme::palette();
                                let (fill, stroke, color) = if selected {
                                    (
                                        pal.accent,
                                        egui::Stroke::new(1.5_f32, pal.text_bright),
                                        egui::Color32::WHITE,
                                    )
                                } else {
                                    (
                                        pal.bg_raised,
                                        egui::Stroke::new(1.0_f32, pal.border),
                                        pal.text_bright,
                                    )
                                };
                                egui::Button::new(
                                    egui::RichText::new(label).size(13.0).color(color),
                                )
                                .fill(fill)
                                .stroke(stroke)
                            };

                            if ui.add_sized([btn, btn], icon_btn("⏮")).clicked() {
                                self.play_next(-1);
                            }
                            let back = ui
                                .add_sized([btn, btn], icon_btn("⏪"))
                                .on_hover_text(tr.t("seek_back"));
                            if back.clicked() {
                                self.seek_by(-10.0);
                            } else if back.secondary_clicked() {
                                self.seek_page(-1);
                            }
                            let play_label = if snap.playing { "⏸" } else { "▶" };
                            if ui.add_sized([btn, btn], icon_btn(play_label)).clicked() {
                                self.clear_page_play();
                                if snap.playing {
                                    self.engine.send(EngineCommand::Pause);
                                } else if self.cue_play_or_resume() {
                                    // CUE playlist handling already resumed or started playback.
                                } else if let Some(i) = self.album_preview_play_index() {
                                    self.play_index(i);
                                } else if snap.finished {
                                    if let Some(i) = self.selected {
                                        self.play_index(i);
                                    } else if let Some(&i) = indices.first() {
                                        self.play_index(i);
                                    } else {
                                        self.engine.send(EngineCommand::Resume);
                                    }
                                } else if snap.path.is_some() {
                                    self.engine.send(EngineCommand::Resume);
                                } else if let Some(i) = self.selected {
                                    self.play_index(i);
                                } else if let Some(&i) = indices.first() {
                                    self.play_index(i);
                                }
                            }
                            let page_on = self.page_play.is_some() && snap.playing;
                            let page_label = if self.viz_sel.is_some() {
                                tr.t("play_sel")
                            } else {
                                tr.t("play_page")
                            };
                            if ui
                                .add_sized([btn, btn], text_btn(&page_label, page_on))
                                .on_hover_text(tr.t("play_page_tip"))
                                .clicked()
                            {
                                self.play_visible_page();
                            }
                            let show_sel_label = tr.t("show_sel");
                            let fit_sel = ui
                                .add_enabled_ui(self.viz_sel.is_some(), |ui| {
                                    ui.add_sized([btn, btn], text_btn(&show_sel_label, false))
                                        .on_hover_text(tr.t("show_sel_tip"))
                                        .clicked()
                                })
                                .inner;
                            if fit_sel {
                                self.fit_view_to_selection();
                            }
                            if ui
                                .add_sized([btn, btn], icon_btn("⏹"))
                                .on_hover_text(tr.t("stop"))
                                .clicked()
                            {
                                self.clear_page_play();
                                self.advance_armed = false;
                                self.engine.send(EngineCommand::Stop);
                            }
                            let fwd = ui
                                .add_sized([btn, btn], icon_btn("⏩"))
                                .on_hover_text(tr.t("seek_fwd"));
                            if fwd.clicked() {
                                self.seek_by(10.0);
                            } else if fwd.secondary_clicked() {
                                self.seek_page(1);
                            }
                            if ui.add_sized([btn, btn], icon_btn("⏭")).clicked() {
                                self.play_next(1);
                            }
                            let slow_r = ui
                                .add_sized([btn, btn], text_btn(&tr.t("slow"), rate < 0.99))
                                .on_hover_text(format!("{} · {}", rate_tip, tr.t("rate_reset")));
                            if slow_r.clicked() {
                                let next = ((rate * 4.0).round() / 4.0 - 0.25).clamp(0.5, 2.0);
                                self.engine.send(EngineCommand::SetRate(next));
                            }
                            if slow_r.secondary_clicked() {
                                self.engine.send(EngineCommand::SetRate(1.0));
                            }
                            let fast_r = ui
                                .add_sized([btn, btn], text_btn(&tr.t("fast"), rate > 1.01))
                                .on_hover_text(format!("{} · {}", rate_tip, tr.t("rate_reset")));
                            if fast_r.clicked() {
                                let next = ((rate * 4.0).round() / 4.0 + 0.25).clamp(0.5, 2.0);
                                self.engine.send(EngineCommand::SetRate(next));
                            }
                            if fast_r.secondary_clicked() {
                                self.engine.send(EngineCommand::SetRate(1.0));
                            }
                            let shift = snap.pitch_semitones;
                            let shift_label = if shift == 0 {
                                tr.t("transpose")
                            } else if shift > 0 {
                                format!("+{shift}")
                            } else {
                                shift.to_string()
                            };
                            let shift_btn = ui
                                .add_sized([btn, btn], text_btn(&shift_label, shift != 0))
                                .on_hover_text(tr.t("transpose_tip"));
                            if shift_btn.clicked() {
                                self.engine
                                    .send(EngineCommand::SetPitchShift((shift + 1).clamp(-12, 12)));
                            } else if shift_btn.secondary_clicked() {
                                self.engine
                                    .send(EngineCommand::SetPitchShift((shift - 1).clamp(-12, 12)));
                            }
                            if ui
                                .add_sized([btn, btn], text_btn(&tr.t("lyrics"), self.show_lyrics))
                                .clicked()
                            {
                                self.show_lyrics = !self.show_lyrics;
                                self.mark_settings();
                            }
                            let font_tip =
                                tr.tf("lyrics_font_tip", format!("{:.0}", self.lyrics_font_size));
                            if ui
                                .add_sized([size_btn_w, btn], text_btn("A−", false))
                                .on_hover_text(format!(
                                    "{} · {}",
                                    font_tip,
                                    tr.t("lyrics_font_smaller")
                                ))
                                .clicked()
                            {
                                let next = (self.lyrics_font_size - 1.0).clamp(12.0, 36.0);
                                if (next - self.lyrics_font_size).abs() > 0.01 {
                                    self.lyrics_font_size = next;
                                    self.mark_settings();
                                }
                            }
                            if ui
                                .add_sized([size_btn_w, btn], text_btn("A+", false))
                                .on_hover_text(format!(
                                    "{} · {}",
                                    font_tip,
                                    tr.t("lyrics_font_larger")
                                ))
                                .clicked()
                            {
                                let next = (self.lyrics_font_size + 1.0).clamp(12.0, 36.0);
                                if (next - self.lyrics_font_size).abs() > 0.01 {
                                    self.lyrics_font_size = next;
                                    self.mark_settings();
                                }
                            }
                        });
                        let transport_w =
                            (transport_row.response.rect.width() - transport_pad).max(0.0);
                        if transport_w > 0.0 {
                            self.transport_row_w = transport_w;
                        }
                        // Play modes — measure then pad so the whole chip row is centered.
                        let modes = [
                            (PlaybackMode::Sequential, tr.t("repeat_seq")),
                            (PlaybackMode::RepeatAll, tr.t("repeat_all")),
                            (PlaybackMode::RepeatOne, tr.t("repeat_one")),
                            (PlaybackMode::Shuffle, tr.t("shuffle")),
                        ];
                        let mode_gap = 8.0_f32;
                        let modes_pad = if self.modes_row_w > 0.0 {
                            ((ui.available_width() - self.modes_row_w) * 0.5).max(0.0)
                        } else {
                            0.0
                        };
                        let modes_row = ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = mode_gap;
                            ui.add_space(modes_pad);
                            for (m, label) in &modes {
                                let selected = self.mode == *m;
                                if ui
                                    .selectable_label(
                                        selected,
                                        egui::RichText::new(label).size(14.0),
                                    )
                                    .clicked()
                                {
                                    self.set_play_mode(*m);
                                }
                            }
                            if ui.button(egui::RichText::new("A-B").size(14.0)).clicked() {
                                if self.ab_a.is_none() {
                                    self.ab_a = Some(snap.position_secs);
                                    self.ab_b = None;
                                    self.status_line = self.tr().t("ab_a");
                                } else if self.ab_b.is_none() {
                                    self.ab_b = Some(snap.position_secs);
                                    self.status_line = self.tr().t("ab_on");
                                } else {
                                    self.ab_a = None;
                                    self.ab_b = None;
                                    self.status_line = self.tr().t("ab_off");
                                }
                            }
                        });
                        let measured_modes_w =
                            (modes_row.response.rect.width() - modes_pad).max(0.0);
                        if measured_modes_w > 0.0 {
                            self.modes_row_w = measured_modes_w;
                        }
                    },
                );

                ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(right_r)
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                    |ui| {
                        let mut vol = volume_curve_pos(self.dsp.volume);
                        ui.add_sized(
                            [100.0, 18.0],
                            egui::Slider::new(&mut vol, 0.0..=1.0).show_value(false),
                        );
                        let new_volume = volume_from_curve_pos(vol);
                        if (new_volume - self.dsp.volume).abs() > f32::EPSILON {
                            self.dsp.volume = new_volume;
                            self.apply_dsp();
                        }
                        ui.label(
                            egui::RichText::new(tr.t("volume"))
                                .color(theme::TEXT_DIM())
                                .small(),
                        );
                    },
                );

                // Row 2: seek bar (expands) + truncated device info on the right
                ui.horizontal(|ui| {
                    let (cue_origin, cue_len) =
                        self.cue_slider(snap.position_secs, snap.duration_secs);
                    let shown = (snap.position_secs - cue_origin).clamp(0.0, cue_len.max(0.0));
                    let mut pos = shown as f32;
                    let dur = cue_len.max(0.001) as f32;
                    ui.label(
                        egui::RichText::new(format_time(shown))
                            .color(theme::TEXT_DIM())
                            .monospace()
                            .small(),
                    );
                    // Total duration sits next to the elapsed time, not at the far
                    // right: that keeps the device text readable.
                    ui.label(
                        egui::RichText::new(format!("/ {}", format_time(cue_len)))
                            .color(theme::TEXT_DIM())
                            .monospace()
                            .small(),
                    );
                    let device = format!("{} · {:.0} Hz", snap.device_name, snap.sample_rate);
                    // A DSD track that is not going out as 1-bit is being
                    // converted to PCM (Bluetooth, or DoP unavailable). Say so
                    // instead of leaving it to the status bar.
                    let dsd_source = snap.path.as_deref().is_some_and(|p| {
                        crate::engine::dsd::is_dsd_file(p)
                            || crate::engine::dsd::parse_sacd_path(p).is_some()
                    });
                    let dsd_to_pcm = dsd_source && !snap.dsd_direct && snap.sample_rate > 0;
                    let device = if dsd_to_pcm {
                        format!("{device} · DSD→PCM")
                    } else {
                        device
                    };
                    // Reserve a wide right-hand area for the output status:
                    // device names plus rate/format used to clip at 260 px.
                    let seek_w = (ui.available_width() - 520.0).max(120.0);
                    ui.scope(|ui| {
                        ui.set_width(seek_w);
                        let resp = ui.add(
                            egui::Slider::new(&mut pos, 0.0..=dur)
                                .show_value(false)
                                .trailing_fill(true),
                        );
                        // A native (ASIO) seek is not a cursor move: it restarts
                        // the reader and splices the stream. Dragging emits one
                        // Seek per frame, so a DSF (whole-track re-read) queues
                        // dozens of jumps and ends up bouncing between stale
                        // positions. Jump once, on release.
                        let native_seek =
                            self.dsd_mode == crate::engine::dsd_out::DsdOutputMode::AsioNative;
                        let fire = if native_seek {
                            resp.drag_stopped() || resp.clicked()
                        } else {
                            resp.changed()
                        };
                        if fire {
                            self.engine
                                .send(EngineCommand::Seek(cue_origin + pos as f64));
                        }
                    });
                    ui.add_space(8.0);
                    let device_w = ui.available_width().max(80.0);
                    let full_device = device;
                    ui.allocate_ui_with_layout(
                        egui::vec2(device_w, 18.0),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.set_max_width(device_w);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(full_device)
                                        .color(theme::TEXT_DIM())
                                        .small(),
                                )
                                .truncate(),
                            );
                        },
                    );
                });
            });
    }

    fn draw_library_panel(&mut self, ctx: &egui::Context, third: f32) {
        let tr = self.tr();
        egui::SidePanel::left("lib")
            .exact_width(third)
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(theme::BG_PANEL())
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER()))
                    .inner_margin(egui::Margin::same(8.0)),
            )
            .show_fixed(ctx, |ui| {
                self.library_hover = false;
                let library_font = self
                    .typography
                    .font(crate::typography::TextArea::Library)
                    .to_string();
                crate::fonts::scope_area_font(ui, &library_font);
                ui.set_max_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(tr.t("folders"))
                            .color(theme::TEXT_BRIGHT())
                            .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("{}", self.library.tracks.len()))
                                .color(theme::TEXT_DIM())
                                .small(),
                        );
                    });
                });
                ui.add_space(2.0);
                let fav_n = self.library.tracks.iter().filter(|t| t.rating >= 1).count();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if ui
                        .selectable_label(
                            self.lib_filter == LibFilter::All,
                            egui::RichText::new(tr.t("all_tracks"))
                                .color(theme::TEXT_BRIGHT())
                                .small(),
                        )
                        .clicked()
                    {
                        self.clear_cue();
                        self.lib_filter = LibFilter::All;
                    }
                    if ui
                        .selectable_label(
                            self.lib_filter == LibFilter::Favorites,
                            egui::RichText::new(format!("{} ({})", tr.t("favorites"), fav_n))
                                .color(theme::TEXT_BRIGHT())
                                .small(),
                        )
                        .clicked()
                    {
                        self.clear_cue();
                        self.lib_filter = LibFilter::Favorites;
                    }
                    let playlist_name = match &self.lib_filter {
                        LibFilter::Playlist { name, .. } | LibFilter::Cue { name } => {
                            Some(name.clone())
                        }
                        _ => None,
                    };
                    if let Some(name) = playlist_name {
                        // Cue names are file stems and can be far wider than this column.
                        let _ = truncated_selectable_label(
                            ui,
                            true,
                            egui::RichText::new(name)
                                .color(theme::TEXT_BRIGHT())
                                .small(),
                        );
                    }
                });
                ui.separator();
                if self.lib_filter == LibFilter::Favorites {
                    // Favorites browse in the library column; playlist only mirrors
                    // this filter while 最爱 is selected.
                    self.show_favorites_in_library(ui);
                } else {
                    let open_label = tr.t("open_containing_folder");
                    let library_gap = self
                        .typography
                        .spacing(crate::typography::TextArea::Library)
                        .library_gap();
                    egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .hscroll(true)
                        .vscroll(true)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = library_gap;
                            ui.set_min_width(ui.available_width());
                            self.paint_folder_browser(ui, &open_label);
                        });
                    if !matches!(self.lib_filter, LibFilter::Cue { .. }) {
                        self.clear_cue();
                    }
                }
            });
    }

    fn draw_playlist_panel(
        &mut self,
        ctx: &egui::Context,
        third: f32,
        indices: &[usize],
        snap: &crate::engine::player::PlayerSnapshot,
    ) {
        let tr = self.tr();
        // —— Right playlist / DSP ——
        egui::SidePanel::right("right")
            .exact_width(third)
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(theme::BG_PANEL())
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER()))
                    .inner_margin(egui::Margin::same(8.0)),
            )
            .show_fixed(ctx, |ui| {
                self.playlist_hover = false;
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            self.right_tab == RightTab::Playlist,
                            egui::RichText::new(tr.t("playlist")).color(theme::TEXT_BRIGHT()),
                        )
                        .clicked()
                    {
                        self.right_tab = RightTab::Playlist;
                    }
                    let queue_n = self.play_queue.len();
                    let queue_label = if queue_n == 0 {
                        tr.t("queue_tab")
                    } else {
                        format!("{} ({queue_n})", tr.t("queue_tab"))
                    };
                    if ui
                        .selectable_label(
                            self.right_tab == RightTab::Queue,
                            egui::RichText::new(queue_label).color(theme::TEXT_BRIGHT()),
                        )
                        .clicked()
                    {
                        self.right_tab = RightTab::Queue;
                    }
                    if ui
                        .selectable_label(
                            self.right_tab == RightTab::Settings,
                            egui::RichText::new(tr.t("settings")).color(theme::TEXT_BRIGHT()),
                        )
                        .clicked()
                    {
                        self.right_tab = RightTab::Settings;
                    }
                    if ui
                        .selectable_label(
                            self.right_tab == RightTab::Separate,
                            egui::RichText::new(tr.t("sep_tab")).color(theme::TEXT_BRIGHT()),
                        )
                        .clicked()
                    {
                        self.right_tab = RightTab::Separate;
                    }
                    self.sleep_menu(ui);
                    let help_label = if self.lang == Lang::En {
                        "Help"
                    } else {
                        "帮助"
                    };
                    if ui.button(help_label).clicked() {
                        self.right_tab = RightTab::Help;
                    }
                    // Language toggle sits just right of Help (was buried in Settings).
                    ui.add_space(10.0);
                    let lang_label = if self.lang == Lang::Zh { "EN" } else { "中" };
                    if ui.button(lang_label).on_hover_text(tr.t("lang")).clicked() {
                        self.set_lang(if self.lang == Lang::Zh {
                            Lang::En
                        } else {
                            Lang::Zh
                        });
                    }
                });
                ui.separator();
                match self.right_tab {
                    RightTab::Playlist => {
                        let playlist_font = self
                            .typography
                            .font(crate::typography::TextArea::Playlist)
                            .to_string();
                        let playlist_family = crate::fonts::ready_family(ui.ctx(), &playlist_font);
                        let playlist_spacing = self
                            .typography
                            .spacing(crate::typography::TextArea::Playlist);
                        crate::fonts::scope_area_font(ui, &playlist_font);
                        if matches!(self.lib_filter, LibFilter::Cue { .. }) {
                            self.paint_cue_playlist(ui);
                        } else {
                            let list_caption = match &self.lib_filter {
                                LibFilter::Playlist { name, .. } => {
                                    tr.tf2("m3u_header", name, indices.len())
                                }
                                _ => tr.tf("tracks_in_folder", indices.len()),
                            };
                            ui.label(
                                egui::RichText::new(list_caption)
                                    .color(theme::TEXT())
                                    .small(),
                            );
                            // Columns: # | title | artist | rating | duration (rightmost).
                            let num_w = 32.0_f32;
                            let star_w = 92.0_f32;
                            let dur_w = 48.0_f32;
                            let gap = 6.0_f32;
                            let header_h = 18.0_f32;
                            let row_h = (26.0 * playlist_spacing.row_factor()).max(18.0);
                            let unknown_artist = tr.t("unknown_artist");
                            let title_hdr = tr.t("title");
                            let artist_hdr = tr.t("artist");
                            let rating_hdr = tr.t("rating");
                            let duration_hdr = tr.t("duration");
                            // Split flexible width between title / artist; never let fixed
                            // columns force title_w into overlapping the artist cell.
                            let col_widths = |total: f32| -> (f32, f32) {
                                let fixed = num_w + star_w + dur_w + gap * 4.0;
                                let rest = (total - fixed).max(0.0);
                                let artist_w = (rest * 0.28).clamp(0.0, 110.0).min(rest * 0.45);
                                let title_w = (rest - artist_w).max(0.0);
                                (title_w, artist_w)
                            };

                            let paint_header = |ui: &mut egui::Ui| {
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(ui.available_width(), header_h),
                                    egui::Sense::hover(),
                                );
                                let (title_w, artist_w) = col_widths(rect.width());
                                let cells = [
                                    (num_w, "#"),
                                    (title_w, title_hdr.as_str()),
                                    (artist_w, artist_hdr.as_str()),
                                    (star_w, rating_hdr.as_str()),
                                    (dur_w, duration_hdr.as_str()),
                                ];
                                let mut x = rect.left();
                                for (i, (w, label)) in cells.iter().enumerate() {
                                    let cell = egui::Rect::from_min_size(
                                        egui::pos2(x, rect.top()),
                                        egui::vec2(*w, rect.height()),
                                    );
                                    let align = if i == cells.len() - 1 {
                                        egui::Align2::RIGHT_CENTER
                                    } else {
                                        egui::Align2::LEFT_CENTER
                                    };
                                    let pos = if i == cells.len() - 1 {
                                        egui::pos2(cell.right() - 2.0, cell.center().y)
                                    } else {
                                        egui::pos2(cell.left() + 2.0, cell.center().y)
                                    };
                                    ui.painter().with_clip_rect(cell).text(
                                        pos,
                                        align,
                                        *label,
                                        egui::FontId::new(12.0, playlist_family.clone()),
                                        theme::TEXT(),
                                    );
                                    x += *w;
                                    if i + 1 < cells.len() {
                                        ui.painter().vline(
                                            x + gap * 0.5,
                                            rect.y_range(),
                                            egui::Stroke::new(1.0_f32, theme::BORDER()),
                                        );
                                        x += gap;
                                    }
                                }
                            };
                            paint_header(ui);
                            ui.separator();

                            let mut play_clicked: Option<usize> = None;
                            // Click anywhere on the row (except stars) to play.
                            let mut rating_set: Option<(usize, u8)> = None;
                            let mut album_rating_set: Option<(usize, u8)> = None;
                            let mut album_fav_toggle: Option<(usize, bool)> = None;
                            let mut remove_track: Option<usize> = None;
                            let mut queue_action: Option<(usize, bool)> = None;
                            let rate_hint = tr.t("rate_album_hint");
                            let album_fav_add = tr.t("album_fav_add");
                            let album_fav_clear = tr.t("album_fav_clear");
                            let queue_add = tr.t("queue_add");
                            let queue_next_label = tr.t("queue_next");
                            let remove_track_label = tr.t("lib_remove_track");
                            let google_track = tr.t("google_track");
                            let google_album = tr.t("google_album");
                            let convert_menu = tr.t("convert_menu");
                            let playlist_edit = tr.t("playlist_edit");
                            let playlist_locate = tr.t("playlist_locate");
                            let mut google_query: Option<(String, String)> = None;
                            let mut convert_marked = false;
                            let mut edit_track: Option<usize> = None;
                            let mut locate_track: Option<usize> = None;
                            self.playlist_hover = ui.rect_contains_pointer(ui.max_rect());
                            let mut list_scroll =
                                egui::ScrollArea::vertical().auto_shrink([false, false]);
                            if self.scroll_track_frames > 0 {
                                if let Some(sel) = self.selected {
                                    if let Some(row) = indices.iter().position(|&i| i == sel) {
                                        let spacing = ui.spacing().item_spacing.y;
                                        list_scroll = list_scroll
                                            .vertical_scroll_offset(row as f32 * (row_h + spacing));
                                        self.scroll_track_frames = 0;
                                    }
                                }
                                if self.scroll_track_frames > 0 {
                                    self.scroll_track_frames -= 1;
                                    ui.ctx().request_repaint();
                                }
                            }
                            list_scroll.show_rows(ui, row_h, indices.len(), |ui, row_range| {
                                for row in row_range {
                                    let idx = indices[row];
                                    let track = &self.library.tracks[idx];
                                    let title = track.title.clone();
                                    let artist = track.display_artist(&unknown_artist);
                                    let rating = track.rating.min(5);
                                    let dur_txt = if track.duration_secs > 0.05 {
                                        format_time(track.duration_secs)
                                    } else {
                                        "—:—".into()
                                    };
                                    let selected =
                                        self.selected == Some(idx) || self.marked.contains(&idx);
                                    // One interactive rect for the whole row. Paint text with
                                    // painter (not Labels) so nested widgets cannot steal clicks.
                                    let row_id = ui.id().with("pl_row").with(idx);
                                    let (row_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), row_h),
                                        egui::Sense::hover(),
                                    );
                                    let row_resp =
                                        ui.interact(row_rect, row_id, egui::Sense::click());
                                    if selected || row_resp.hovered() {
                                        ui.painter().rect_filled(
                                            row_rect,
                                            0.0,
                                            if selected {
                                                theme::palette().bg_selected
                                            } else {
                                                theme::BG_RAISED()
                                            },
                                        );
                                    }
                                    row_resp.context_menu(|ui| {
                                        if ui.button(&queue_next_label).clicked() {
                                            queue_action = Some((idx, true));
                                            ui.close_menu();
                                        }
                                        if ui.button(&queue_add).clicked() {
                                            queue_action = Some((idx, false));
                                            ui.close_menu();
                                        }
                                        if ui.button(&album_fav_add).clicked() {
                                            album_fav_toggle = Some((idx, true));
                                            ui.close_menu();
                                        }
                                        if ui.button(&album_fav_clear).clicked() {
                                            album_fav_toggle = Some((idx, false));
                                            ui.close_menu();
                                        }
                                        if ui.button(&remove_track_label).clicked() {
                                            remove_track = Some(idx);
                                            ui.close_menu();
                                        }
                                        if ui.button(&playlist_edit).clicked() {
                                            edit_track = Some(idx);
                                            ui.close_menu();
                                        }
                                        if ui.button(&playlist_locate).clicked() {
                                            locate_track = Some(idx);
                                            ui.close_menu();
                                        }
                                        ui.separator();
                                        if ui.button(&google_track).clicked() {
                                            google_query =
                                                Some((title.clone(), track.search_artist()));
                                            ui.close_menu();
                                        }
                                        if ui.button(&google_album).clicked() {
                                            let album = if track.album.trim().is_empty() {
                                                title.clone()
                                            } else {
                                                track.album.clone()
                                            };
                                            google_query = Some((album, track.search_artist()));
                                            ui.close_menu();
                                        }
                                        if ui.button(&convert_menu).clicked() {
                                            convert_marked = true;
                                            ui.close_menu();
                                        }
                                    });
                                    let (title_w, artist_w) = col_widths(row_rect.width());
                                    let mut x = row_rect.left();
                                    let cell = |x0: f32, w: f32| {
                                        egui::Rect::from_min_size(
                                            egui::pos2(x0, row_rect.top()),
                                            egui::vec2(w, row_h),
                                        )
                                    };

                                    // Clip to cell so long titles never paint over artist.
                                    let paint_left =
                                        |ui: &mut egui::Ui,
                                         rect: egui::Rect,
                                         text: &str,
                                         color: egui::Color32,
                                         size: f32,
                                         mono: bool| {
                                            let font = if mono {
                                                egui::FontId::monospace(size)
                                            } else {
                                                egui::FontId::new(size, playlist_family.clone())
                                            };
                                            ui.painter().with_clip_rect(rect).text(
                                                egui::pos2(rect.left() + 2.0, rect.center().y),
                                                egui::Align2::LEFT_CENTER,
                                                text,
                                                font,
                                                color,
                                            );
                                        };

                                    // #
                                    paint_left(
                                        ui,
                                        cell(x, num_w),
                                        &format!("{:>3}", row + 1),
                                        theme::TEXT_DIM(),
                                        11.0,
                                        true,
                                    );
                                    x += num_w + gap;
                                    ui.painter().vline(
                                        x - gap * 0.5,
                                        row_rect.y_range(),
                                        egui::Stroke::new(1.0_f32, theme::BORDER()),
                                    );

                                    // Title
                                    let title_rect = cell(x, title_w);
                                    paint_left(
                                        ui,
                                        title_rect,
                                        &title,
                                        theme::TEXT_BRIGHT(),
                                        13.0,
                                        false,
                                    );
                                    x += title_w + gap;
                                    ui.painter().vline(
                                        x - gap * 0.5,
                                        row_rect.y_range(),
                                        egui::Stroke::new(1.0_f32, theme::BORDER()),
                                    );

                                    // Artist
                                    let artist_rect = cell(x, artist_w);
                                    paint_left(
                                        ui,
                                        artist_rect,
                                        &artist,
                                        theme::TEXT(),
                                        12.0,
                                        false,
                                    );
                                    x += artist_w + gap;
                                    ui.painter().vline(
                                        x - gap * 0.5,
                                        row_rect.y_range(),
                                        egui::Stroke::new(1.0_f32, theme::BORDER()),
                                    );

                                    // Stars + album-favorite (only interactive sub-widgets)
                                    let star_rect = cell(x, star_w);
                                    let mut star_clicked = false;
                                    ui.allocate_new_ui(
                                        egui::UiBuilder::new().max_rect(star_rect).layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                        ),
                                        |ui| {
                                            ui.set_width(star_w);
                                            ui.spacing_mut().item_spacing.x = 1.0;
                                            for s in 1u8..=5 {
                                                let filled = rating >= s;
                                                let glyph = if filled { "★" } else { "☆" };
                                                let color = if filled {
                                                    theme::ACCENT()
                                                } else {
                                                    theme::TEXT_DIM()
                                                };
                                                let r = ui
                                                    .add(
                                                        egui::Label::new(
                                                            egui::RichText::new(glyph)
                                                                .color(color)
                                                                .size(13.0),
                                                        )
                                                        .sense(egui::Sense::click()),
                                                    )
                                                    .on_hover_text(&rate_hint);
                                                if r.clicked() {
                                                    star_clicked = true;
                                                    let next = if rating == s { 0 } else { s };
                                                    rating_set = Some((idx, next));
                                                }
                                                if r.secondary_clicked() {
                                                    star_clicked = true;
                                                    album_rating_set = Some((idx, s));
                                                }
                                            }
                                            let alb = ui
                                                .add(
                                                    egui::Label::new(
                                                        egui::RichText::new("Ⓐ")
                                                            .color(theme::TEXT_DIM())
                                                            .size(12.0),
                                                    )
                                                    .sense(egui::Sense::click()),
                                                )
                                                .on_hover_text(&album_fav_add);
                                            if alb.clicked() {
                                                star_clicked = true;
                                                album_fav_toggle = Some((idx, true));
                                            }
                                            if alb.secondary_clicked() {
                                                star_clicked = true;
                                                album_fav_toggle = Some((idx, false));
                                            }
                                        },
                                    );
                                    x += star_w + gap;
                                    ui.painter().vline(
                                        x - gap * 0.5,
                                        row_rect.y_range(),
                                        egui::Stroke::new(1.0_f32, theme::BORDER()),
                                    );

                                    // Duration (rightmost)
                                    ui.painter().text(
                                        egui::pos2(
                                            cell(x, dur_w).right() - 2.0,
                                            row_rect.center().y,
                                        ),
                                        egui::Align2::RIGHT_CENTER,
                                        dur_txt,
                                        egui::FontId::monospace(11.0),
                                        theme::TEXT_DIM(),
                                    );

                                    // Play on row click outside the star column.
                                    let click_on_stars = row_resp
                                        .interact_pointer_pos()
                                        .map(|p| star_rect.contains(p))
                                        .unwrap_or(false);
                                    if row_resp.secondary_clicked() && !self.marked.contains(&idx) {
                                        self.marked.clear();
                                        self.marked.insert(idx);
                                        self.mark_anchor = Some(idx);
                                    }
                                    if row_resp.clicked() && !star_clicked && !click_on_stars {
                                        let mods = ui.input(|input| input.modifiers);
                                        Self::mark_click(
                                            &mut self.marked,
                                            &mut self.mark_anchor,
                                            indices,
                                            idx,
                                            mods.ctrl || mods.command,
                                            mods.shift,
                                        );
                                    }
                                    if row_resp.double_clicked() && !star_clicked && !click_on_stars
                                    {
                                        play_clicked = Some(idx);
                                    }

                                    // Full-row Sense::click steals `hovered` from child hover
                                    // interacts, so title/artist tooltips must hang off the row.
                                    // Only show when the cell text is actually clipped.
                                    if row_resp.hovered() || row_resp.contains_pointer() {
                                        if let Some(pos) = ui.ctx().pointer_interact_pos() {
                                            if title_rect.contains(pos)
                                                && text_wider_than(ui, &title, 13.0, title_w - 4.0)
                                            {
                                                row_resp.show_tooltip_text(&title);
                                            } else if artist_rect.contains(pos)
                                                && text_wider_than(
                                                    ui,
                                                    &artist,
                                                    12.0,
                                                    artist_w - 4.0,
                                                )
                                            {
                                                row_resp.show_tooltip_text(&artist);
                                            }
                                        }
                                    }
                                }
                            });
                            if let Some(idx) = play_clicked {
                                self.play_index(idx);
                            }
                            if let Some((idx, stars)) = rating_set {
                                if self.library.tracks.get(idx).is_some() {
                                    self.library.tracks[idx].set_rating(stars);
                                    self.library.note_tracks_changed();
                                    self.mark_persist();
                                }
                            }
                            if let Some((idx, stars)) = album_rating_set {
                                let n = self.library.set_album_rating(idx, stars);
                                if n > 0 {
                                    self.status_line = self.tr().tf2("album_rated", stars, n);
                                    self.mark_persist();
                                }
                            }
                            if let Some((idx, front)) = queue_action {
                                self.enqueue(idx, front);
                            }
                            if let Some(idx) = remove_track {
                                self.remove_track_from_library(idx);
                            }
                            if let Some((title, artist)) = google_query {
                                self.google_search(&title, &artist);
                            }
                            if convert_marked {
                                let jobs = self.convert_sources_for_marks();
                                self.open_convert_dialog(jobs);
                            }
                            if let Some(idx) = edit_track {
                                self.open_playlist_edit(false, idx);
                            }
                            if let Some(idx) = locate_track {
                                self.locate_playlist_folder(idx);
                            }
                            if let Some((idx, add)) = album_fav_toggle {
                                let stars = if add { 5 } else { 0 };
                                let n = self.library.set_album_rating(idx, stars);
                                if n > 0 {
                                    self.status_line = if add {
                                        self.tr().tf("album_fav_ok", n)
                                    } else {
                                        self.tr().tf("album_fav_cleared", n)
                                    };
                                    self.mark_persist();
                                }
                            }
                        }
                    }
                    RightTab::Queue => {
                        self.draw_queue_panel(ui, &tr);
                    }
                    RightTab::Settings => {
                        self.draw_settings_panel(ui, ctx, &snap.device_name, snap.sample_rate);
                    }
                    RightTab::Separate => {
                        self.draw_sep_panel(ui);
                    }
                    RightTab::Help => {
                        self.draw_help_panel(ui);
                    }
                }
            });
    }

    fn draw_center_panel(
        &mut self,
        ctx: &egui::Context,
        snap: &crate::engine::player::PlayerSnapshot,
        cover_tex: Option<egui::TextureHandle>,
        _third: f32,
    ) {
        let tr = self.tr();
        // —— Center: cover + meters / lyrics ——
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(theme::BG())
                    .inner_margin(egui::Margin::symmetric(10.0, 6.0)),
            )
            .show(ctx, |ui| {
                let avail = ui.available_size();
                let full_w = avail.x.max(1.0);
                // DoP / ASIO have no PCM frames. Drop the graph rows only.
                // The cover keeps the same rectangle; lyrics take the graph slot.
                // While an album is activated its information is being fetched
                // and shown: keep every visualization graph hidden until the
                // album is played (the preview then ends).
                let album_preview = self.album_preview_active();
                let hide_viz = self.dsd_mode.wants_bitperfect() || album_preview;
                let lyrics_on = self.show_lyrics || album_preview;
                let gap = 4.0_f32;

                // Lyrics off: top 1/2 cover; bottom 1/2 = wave:声谱:频谱:能量 = 2:2:2:1.
                // Lyrics on: compact square cover + wave/VU + lyrics panel.
                // Inter-row gaps MUST be subtracted from the budget — otherwise the
                // last row (VU / wave R lane) is clipped by the region below.
                const ROW_GAP: f32 = 1.0;
                let (cover_side, meter_h, wave_h, gram_h, spectrum_h, vu_h, lyrics_h, time_in_wave) =
                    if lyrics_on {
                        let meter_slot = 82.0_f32;
                        let cover_side = full_w
                            .min((avail.y - meter_slot - 140.0).max(140.0))
                            .clamp(140.0, 380.0);
                        let mut lyrics_h = (avail.y - cover_side - meter_slot - 12.0).max(120.0);
                        if hide_viz {
                            lyrics_h += meter_slot + gap;
                        }
                        let time_h = 16.0_f32;
                        let inner = (meter_slot - time_h - ROW_GAP * 2.0).max(20.0);
                        let wave = (inner * 0.72).floor().max(28.0);
                        let vu = (inner - wave).max(12.0);
                        let shown_meter = if hide_viz { 0.0 } else { meter_slot };
                        (cover_side, shown_meter, wave, 0.0, 0.0, vu, lyrics_h, false)
                    } else {
                        let top_h = avail.y * 0.5;
                        let lower_h = (avail.y - top_h - gap).max(1.0);
                        if hide_viz {
                            // 1-bit / DoP has no PCM frames: density waveform plus
                            // the live stereo meter in the top third of the info
                            // area; the track card keeps the lower two thirds.
                            let viz_h = ((lower_h - gap - 4.0) / 3.0).max(52.0);
                            let info_h = (lower_h - viz_h - gap - 4.0).max(140.0);
                            let inner = (viz_h - ROW_GAP * 2.0).max(16.0);
                            let wave = (inner * 0.55).floor().max(24.0);
                            let vu = (inner - wave).max(12.0);
                            (0.0, viz_h, wave, 0.0, 0.0, vu, info_h, false)
                        } else {
                            // three ROW_GAPs between wave|gram|spectrum|vu
                            let inner = (lower_h - ROW_GAP * 3.0).max(7.0);
                            let unit = inner / 7.0;
                            // In staff mode the wave row is dropped and its
                            // height goes to the staff, which needs room for a
                            // fixed, non-jumping treble staff. A small time
                            // header replaces the time text that sat in the wave.
                            let staff_mode = self.viz_mode == VizModePersist::Staff;
                            let wave = if staff_mode {
                                0.0
                            } else {
                                (unit * 2.0).floor()
                            };
                            let gram = if staff_mode {
                                (unit * 4.0 - 16.0).max(24.0).floor()
                            } else {
                                (unit * 2.0).floor()
                            };
                            (
                                0.0,
                                lower_h,
                                wave,
                                gram,
                                (unit * 2.0).floor(),
                                (unit * 1.0).floor().max(12.0),
                                0.0,
                                !staff_mode,
                            )
                        }
                    };

                if lyrics_on {
                    ui.vertical_centered(|ui| {
                        draw_cover_square(ui, cover_side, cover_tex.as_ref(), &tr.t("no_cover"));
                    });
                } else {
                    let top_h = avail.y * 0.5;
                    let (cover_rect, _) =
                        ui.allocate_exact_size(egui::vec2(full_w, top_h), egui::Sense::hover());
                    draw_cover_fill(ui, cover_rect, cover_tex.as_ref(), &tr.t("no_cover"));
                }

                if meter_h > 0.0 {
                ui.add_space(gap);
                ui.allocate_ui_with_layout(
                    egui::vec2(full_w, meter_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let dur = snap.duration_secs.max(0.001);
                        let progress = (snap.position_secs / dur).clamp(0.0, 1.0) as f32;
                        let live = snap.live_window_secs > 0.0 && !snap.live_wave.is_empty();
                        let bar_w = ui.available_width();

                        let left_t = if live {
                            format_time(snap.live_window_start)
                        } else {
                            format_time(snap.position_secs)
                        };
                        let right_t = if live {
                            format_time(snap.live_window_start + snap.live_window_secs)
                        } else {
                            format_time(snap.duration_secs)
                        };

                        if !time_in_wave {
                            let mut fit_sel = false;
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(&left_t)
                                        .color(theme::TEXT_BRIGHT())
                                        .monospace()
                                        .small(),
                                );
                                if self.viz_sel.is_some()
                                    && ui
                                        .small_button(tr.t("staff_show_sel"))
                                        .on_hover_text(tr.t("show_sel_tip"))
                                        .clicked()
                                {
                                    fit_sel = true;
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(&right_t)
                                                .color(theme::TEXT_BRIGHT())
                                                .monospace()
                                                .small(),
                                        );
                                    },
                                );
                            });
                            if fit_sel {
                                self.fit_view_to_selection();
                            }
                        }

                        let wave_progress = if live {
                            ((snap.position_secs - snap.live_window_start)
                                / snap.live_window_secs.max(0.001))
                            .clamp(0.0, 1.0) as f32
                        } else {
                            progress
                        };
                        let (inset_l, inset_r) = viz_time_insets(ui);
                        let mut plot_inset_l = inset_l;
                        if wave_h > 0.0 {
                            let (wave_rect, wave_resp) = ui.allocate_exact_size(
                                egui::vec2(bar_w, wave_h),
                                egui::Sense::click_and_drag(),
                            );
                            let wave_bins = if live {
                                &snap.live_wave
                            } else {
                                &snap.waveform
                            };
                            draw_waveform_stereo(
                                ui,
                                wave_rect,
                                wave_bins,
                                wave_progress,
                                inset_l,
                                inset_r,
                            );
                            if time_in_wave {
                                let painter = ui.painter();
                                painter.text(
                                    egui::pos2(wave_rect.left() + 18.0, wave_rect.top() + 3.0),
                                    egui::Align2::LEFT_TOP,
                                    &left_t,
                                    egui::FontId::monospace(11.0),
                                    theme::TEXT_BRIGHT(),
                                );
                                painter.text(
                                    egui::pos2(wave_rect.right() - 4.0, wave_rect.top() + 3.0),
                                    egui::Align2::RIGHT_TOP,
                                    &right_t,
                                    egui::FontId::monospace(11.0),
                                    theme::TEXT_BRIGHT(),
                                );
                            }
                            self.paint_viz_selection(
                                ui, wave_rect, inset_l, inset_r, live, snap, dur,
                            );
                            if let Some(seek) = self.handle_viz_pointer(
                                ui, &wave_resp, wave_rect, inset_l, inset_r, live, snap, dur, true,
                            ) {
                                self.engine.send(EngineCommand::Seek(seek.max(0.0)));
                            }
                        }

                        // 声谱 / 音高连续图 + 频谱图 when lyrics hidden.
                        if !lyrics_on && gram_h > 0.0 {
                            ui.add_space(ROW_GAP);
                            let (gram_rect, gram_resp) = ui.allocate_exact_size(
                                egui::vec2(bar_w, gram_h),
                                egui::Sense::click_and_drag(),
                            );
                            match self.viz_mode {
                                VizModePersist::Spectrogram => {
                                    let spec = if live && !snap.live_spectrogram.data.is_empty()
                                    {
                                        &snap.live_spectrogram
                                    } else {
                                        &snap.spectrogram
                                    };
                                    draw_spectrogram(
                                        ui,
                                        gram_rect,
                                        spec,
                                        wave_progress,
                                        inset_l,
                                        inset_r,
                                        self.spec_range.ceiling_hz(),
                                    );
                                }
                                VizModePersist::Pitch => {
                                    let contour = if live && !snap.live_pitch.hz.is_empty() {
                                        &snap.live_pitch
                                    } else {
                                        &snap.pitch
                                    };
                                    draw_pitch_contour(
                                        ui,
                                        gram_rect,
                                        contour,
                                        wave_progress,
                                        self.f0_min_hz,
                                        self.f0_max_hz,
                                        inset_l,
                                        inset_r,
                                    );
                                }
                                VizModePersist::Staff => {
                                    let origin = self.score_origin(snap.path.as_deref());
                                    let (page_start, page_secs, staff_progress) = if live {
                                        (
                                            (snap.live_window_start - origin).max(0.0),
                                            snap.live_window_secs.max(0.05),
                                            wave_progress,
                                        )
                                    } else {
                                        let span = (dur - origin).max(0.05);
                                        let rel = (snap.position_secs - origin).max(0.0);
                                        (0.0, span, (rel / span).clamp(0.0, 1.0) as f32)
                                    };
                                    let saved = self
                                        .score
                                        .as_ref()
                                        .filter(|score| score.has_notes());
                                    let saved_contour = saved.map(|score| {
                                        score::contour_window(
                                            score,
                                            page_start,
                                            page_secs,
                                            score::PAGE_COLS,
                                        )
                                    });
                                    let saved_runs = saved
                                        .filter(|score| {
                                            score.vibrato_strength() == self.vibrato_strength()
                                        })
                                        .map(|score| {
                                            score::runs_window(
                                                score,
                                                page_start,
                                                page_secs,
                                                score::PAGE_COLS,
                                            )
                                        });
                                    let mut contour = if let Some(contour) = saved_contour.as_ref() {
                                        contour.clone()
                                    } else if live && !snap.live_pitch.hz.is_empty() {
                                        snap.live_pitch.clone()
                                    } else {
                                        snap.pitch.clone()
                                    };
                                    self.blank_pitch_cuts(&mut contour, page_start, page_secs);
                                    let jianpu_key = match self.staff_key_override_pc {
                                        Some(pc) => Some(crate::engine::pitch::KeyEstimate {
                                            tonic_pc: pc,
                                            minor: self.staff_key_override_minor,
                                        }),
                                        None => self.key_estimate,
                                    };
                                    let sig_count = jianpu_key
                                        .map(|k| {
                                            crate::engine::pitch::key_signature(k.tonic_pc, k.minor)
                                                .count
                                        })
                                        .unwrap_or(0);
                                    if self.staff_notes || self.staff_jianpu || sig_count > 0 {
                                        plot_inset_l = staff_clef_inset(
                                            ui,
                                            gram_rect,
                                            self.f0_min_hz,
                                            self.f0_max_hz,
                                            self.staff_min_hz,
                                            self.staff_max_hz,
                                            self.staff_ledger_above,
                                            self.staff_ledger_below,
                                            sig_count,
                                            self.staff_notes || self.staff_jianpu,
                                        )
                                        .max(inset_l);
                                    }
                                    draw_staff_band(
                                        ui,
                                        gram_rect,
                                        &contour,
                                        staff_progress,
                                        self.f0_min_hz,
                                        self.f0_max_hz,
                                        self.staff_min_hz,
                                        self.staff_max_hz,
                                        self.staff_notes,
                                        self.vibrato_strength(),
                                        self.staff_jianpu,
                                        jianpu_key,
                                        plot_inset_l,
                                        inset_r,
                                        saved_runs.as_deref(),
                                        self.score_selected,
                                        self.staff_ledger_above,
                                        self.staff_ledger_below,
                                        page_start,
                                        page_secs,
                                        self.align.as_ref(),
                                        self.staff_lyrics,
                                        self.staff_pinyin_tone,
                                    );
                                }
                            }
                            self.paint_viz_selection(
                                ui,
                                gram_rect,
                                plot_inset_l,
                                inset_r,
                                live,
                                snap,
                                dur,
                            );
                            if self.viz_mode == VizModePersist::Staff {
                                self.staff_view_h = gram_rect.height();
                                self.staff_context_menu(&gram_resp, ui.ctx());
                            }
                            if let Some(seek) = self.handle_viz_pointer(
                                ui,
                                &gram_resp,
                                gram_rect,
                                plot_inset_l,
                                inset_r,
                                live,
                                snap,
                                dur,
                                self.viz_mode != VizModePersist::Staff,
                            ) {
                                let mut picked = false;
                                if self.viz_mode == VizModePersist::Staff {
                                    if let Some(score) =
                                        self.score.as_ref().filter(|score| score.has_notes())
                                    {
                                        let origin = self.score_origin(snap.path.as_deref());
                                        let t = (seek - origin).max(0.0);
                                        if let Some(index) = score::note_at(score, t) {
                                            self.score_selected = Some(index);
                                            picked = true;
                                        }
                                    }
                                }
                                if !picked {
                                    self.engine.send(EngineCommand::Seek(seek.max(0.0)));
                                }
                            }

                            ui.add_space(ROW_GAP);
                            let (spectrum_rect, _) = ui.allocate_exact_size(
                                egui::vec2(bar_w, spectrum_h),
                                egui::Sense::hover(),
                            );
                            draw_spectrum_bars(
                                ui,
                                spectrum_rect,
                                &snap.live_spectrum,
                                snap.sample_rate,
                                inset_l,
                                self.spec_range.ceiling_hz(),
                            );
                        }

                        ui.add_space(ROW_GAP);
                        // Use remaining height so VU R is never clipped by overflow.
                        let vu_alloc = ui.available_height().min(vu_h).max(10.0);
                        let (vu_rect, _) =
                            ui.allocate_exact_size(egui::vec2(bar_w, vu_alloc), egui::Sense::hover());
                        draw_vu_stacked(ui, vu_rect, snap.peak_l, snap.peak_r);
                    },
                );
                }

                if (lyrics_on || hide_viz) && lyrics_h > 0.0 {
                    ui.add_space(4.0);
                    self.draw_lyrics_panel(ui, full_w, lyrics_h, snap.position_secs, snap, !lyrics_on);
                }
            });
    }

    fn finish_frame(&mut self, ctx: &egui::Context, snap: &crate::engine::player::PlayerSnapshot) {
        self.poll_library_save();
        if persist::library_save_due(
            self.persist_dirty,
            self.library_save_rx.is_some(),
            self.library_dirty_since,
            self.library_save_after,
            Instant::now(),
        ) {
            self.spawn_library_save_if_idle();
        }
        self.poll_cache_tasks();
        self.poll_settings_save();
        if self.settings_dirty
            && self.settings_save_rx.is_none()
            && self
                .settings_save_after
                .is_some_and(|t| Instant::now() >= t)
        {
            self.spawn_settings_save_if_idle();
        }

        self.poll_convert();
        self.convert_window(ctx);
        self.album_meta_window(ctx);
        self.lyrics_manual_window(ctx);
        self.playlist_edit_window(ctx);
        self.install_window(ctx);
        self.sofa_install_window(ctx);
        self.online_notice_window(ctx);
        self.show_staff_popout(ctx);
        // Only a playing track needs a steady frame rate (meters, playhead,
        // scrolling lyrics). Background work needs an occasional look, and
        // an idle window needs almost nothing: the UI is event-driven, and a
        // fixed 30 fps kept the whole program awake on battery.
        let delay = if snap.playing {
            Duration::from_millis(33)
        } else if self.background_busy() {
            Duration::from_millis(120)
        } else {
            Duration::from_millis(1000)
        };
        ctx.request_repaint_after(delay);
    }
}

impl eframe::App for HiFiApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // winit reports macOS Control-click as the primary button. Native menus
        // treat that combination as a right-click, so rewrite it before egui
        // decides whether a context menu should open.
        #[cfg(target_os = "macos")]
        remap_macos_ctrl_click(
            &mut raw_input.events,
            &mut self.macos_ctrl_click_as_secondary,
        );
        #[cfg(not(target_os = "macos"))]
        let _ = raw_input;
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let (snap, indices, cover_tex) = self.prepare_frame(ctx);
        self.draw_top_chrome(ctx);
        self.draw_engine_status(ctx, &snap);
        self.draw_bottom_bar(ctx, &snap, &indices);
        let third = ctx.available_rect().width() / 3.0;
        self.draw_library_panel(ctx, third);
        self.draw_playlist_panel(ctx, third, &indices, &snap);
        self.poll_lyrics(snap.duration_secs);
        self.draw_center_panel(ctx, &snap, cover_tex, third);
        self.finish_frame(ctx, &snap);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        #[cfg(target_os = "windows")]
        self.tray.shutdown();
        // Stop the device first so the audio threads start unwinding while the
        // library is written.
        self.engine.send(EngineCommand::Shutdown);
        // Do not exit while a background save is still writing: an import or
        // other recent edit would be lost. The wait is normally just the tail
        // of one save; a second write is serialized by persist's save lock.
        self.wait_for_library_save();
        self.wait_for_settings_save();
        self.save_session_now();
        // Only rewrite the whole catalog when something actually changed.
        if self.persist_dirty {
            self.save_state_now();
        } else if self.settings_dirty {
            self.save_settings_now();
        }
    }
}

/// Turn a macOS Control-click into the secondary button egui uses for menus.
#[cfg(any(test, target_os = "macos"))]
fn remap_macos_ctrl_click(events: &mut [egui::Event], remapped_down: &mut bool) {
    for event in events {
        let egui::Event::PointerButton {
            button,
            pressed,
            modifiers,
            ..
        } = event
        else {
            continue;
        };
        if *button != egui::PointerButton::Primary {
            continue;
        }
        if *pressed {
            if modifiers.ctrl {
                *button = egui::PointerButton::Secondary;
                *remapped_down = true;
            }
        } else if *remapped_down {
            *button = egui::PointerButton::Secondary;
            *remapped_down = false;
        }
    }
}

fn prime_should_skip(last: Option<&(PathBuf, Instant)>, path: &Path, now: Instant) -> bool {
    last.is_some_and(|(asked, at)| {
        asked == path
            && now
                .checked_duration_since(*at)
                .is_some_and(|age| age < Duration::from_millis(1500))
    })
}

#[cfg(test)]
mod prime_tests {
    use super::*;

    #[test]
    fn one_frame_asking_twice_reaches_the_engine_once() {
        let now = Instant::now();
        let path = PathBuf::from("Z:/music/a.flac");
        let asked = (path.clone(), now);
        assert!(prime_should_skip(
            Some(&asked),
            &path,
            now + Duration::from_millis(1)
        ));
        assert!(prime_should_skip(
            Some(&asked),
            &path,
            now + Duration::from_millis(1499)
        ));
        // A later real change still goes through.
        assert!(!prime_should_skip(
            Some(&asked),
            &path,
            now + Duration::from_millis(1500)
        ));
        // A different track is never skipped.
        assert!(!prime_should_skip(
            Some(&asked),
            Path::new("Z:/music/b.flac"),
            now
        ));
        // Nothing asked before.
        assert!(!prime_should_skip(None, &path, now));
    }
}

#[cfg(test)]
mod macos_ctrl_click_tests {
    use super::*;

    fn click(button: egui::PointerButton, pressed: bool, ctrl: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: egui::pos2(10.0, 10.0),
            button,
            pressed,
            modifiers: egui::Modifiers {
                ctrl,
                ..Default::default()
            },
        }
    }

    fn button_of(event: &egui::Event) -> egui::PointerButton {
        match event {
            egui::Event::PointerButton { button, .. } => *button,
            other => panic!("expected pointer button, got {other:?}"),
        }
    }

    #[test]
    fn control_click_becomes_a_secondary_click() {
        let mut events = vec![
            click(egui::PointerButton::Primary, true, true),
            click(egui::PointerButton::Primary, false, true),
        ];
        let mut remapped_down = false;
        remap_macos_ctrl_click(&mut events, &mut remapped_down);
        assert_eq!(button_of(&events[0]), egui::PointerButton::Secondary);
        assert_eq!(button_of(&events[1]), egui::PointerButton::Secondary);
        assert!(!remapped_down);
    }

    #[test]
    fn release_stays_secondary_if_control_lifts_first() {
        let mut events = vec![
            click(egui::PointerButton::Primary, true, true),
            click(egui::PointerButton::Primary, false, false),
        ];
        let mut remapped_down = false;
        remap_macos_ctrl_click(&mut events, &mut remapped_down);
        assert_eq!(button_of(&events[0]), egui::PointerButton::Secondary);
        assert_eq!(button_of(&events[1]), egui::PointerButton::Secondary);
        assert!(!remapped_down);
    }

    #[test]
    fn plain_click_and_real_right_click_stay_unchanged() {
        let mut events = vec![
            click(egui::PointerButton::Primary, true, false),
            click(egui::PointerButton::Primary, false, false),
            click(egui::PointerButton::Secondary, true, false),
            click(egui::PointerButton::Secondary, false, false),
        ];
        let mut remapped_down = false;
        remap_macos_ctrl_click(&mut events, &mut remapped_down);
        assert_eq!(button_of(&events[0]), egui::PointerButton::Primary);
        assert_eq!(button_of(&events[1]), egui::PointerButton::Primary);
        assert_eq!(button_of(&events[2]), egui::PointerButton::Secondary);
        assert_eq!(button_of(&events[3]), egui::PointerButton::Secondary);
        assert!(!remapped_down);
    }
}
