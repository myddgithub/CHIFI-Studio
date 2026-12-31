//! Persist library + UI prefs under the user data directory.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::engine::dsd_out::DsdModePersist;
use crate::engine::dsp::DspSettings;
use crate::i18n::Lang;
use crate::library::Library;
use crate::theme::ThemeId;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppState {
    pub library: Library,
    #[serde(default)]
    pub lang: LangPersist,
    #[serde(default)]
    pub theme: ThemePersist,
    #[serde(default = "default_true")]
    pub show_lyrics: bool,
    /// When lyrics are hidden: spectrogram vs melody pitch contour in that slot.
    #[serde(default)]
    pub viz_mode: VizModePersist,
    /// Ceiling for the spectrogram and spectrum. Missing in older libraries.
    #[serde(default)]
    pub spec_range: SpecRangePersist,
    /// Active lyric line font size (points). Inactive lines use size − 2.
    #[serde(default = "default_lyrics_font_size")]
    pub lyrics_font_size: f32,
    /// Page and font preferences: interface size, line spacing and per-area
    /// fonts. Missing in older saves, which get the previous look.
    #[serde(default)]
    pub typography: crate::typography::TypographySettings,
    /// Full DSP / EQ chain (restored on next launch).
    #[serde(default)]
    pub dsp: DspSettings,
    /// Named EQ preset key (`flat` / `bass` / …); `None` if bands were edited manually.
    #[serde(default)]
    pub eq_preset: Option<String>,
    /// Last played track path (resume on next launch).
    #[serde(default)]
    pub last_track_path: Option<String>,
    /// Last playback position in seconds for `last_track_path`.
    #[serde(default)]
    pub last_position_secs: f64,
    #[serde(default)]
    pub dsd_mode: DsdModePersist,
    /// Render endpoint name. Empty follows the OS default.
    /// Hotplug may move the live stream; this string changes only when the user picks a device.
    #[serde(default)]
    pub output_device: String,
    /// Per-track lyrics timeline offset in seconds (keyed by `lyrics::track_key`).
    /// Positive = lyrics earlier (向前); negative = lyrics later (向后).
    #[serde(default)]
    pub lyrics_offsets: HashMap<String, f64>,
    /// CUE-track favorite ratings, keyed by `cue::rating_key(path, track)`.
    #[serde(default)]
    pub cue_ratings: HashMap<String, u8>,
    /// PCM tries WASAPI exclusive on the selected device, at the file's own rate.
    /// Missing in old libraries.
    #[serde(default)]
    pub prefer_exclusive: bool,
    /// One-time migration marker: 0.2.62 enables exclusive output for configs
    /// saved before the flag existed.
    #[serde(default)]
    pub exclusive_migrated: bool,
    /// One-time migration marker: the old default Mac USB DAC cap was
    /// 192 kHz before 0.6.20 raised the product cap to 384 kHz.
    #[serde(default)]
    pub max_output_rate_384_migrated: bool,
    /// Bit-perfect direct output: exclusive at the file rate with DSP bypassed.
    #[serde(default)]
    pub direct: bool,
    /// macOS: open the device at the file sample rate, capped by `max_output_rate`.
    /// Missing in older saves, which then follow the source (the new default).
    #[serde(default = "default_true")]
    pub follow_source_rate: bool,
    /// macOS: highest output rate in Hz. 0 or missing means the product max.
    #[serde(default = "default_max_output_rate")]
    pub max_output_rate: u32,
    /// macOS: try Core Audio hog mode. Missing stays off so an older Windows
    /// `prefer_exclusive` flag does not take exclusive access on a Mac.
    #[serde(default)]
    pub mac_hog_mode: bool,
    /// Empty plays on this PC. `upnp\tlocation\tname` or `cc\thost\tport\tname`.
    #[serde(default)]
    pub cast_target: String,
    /// Named snapshots of DSP, output device, exclusive, and DSD mode.
    /// Missing in old libraries. Does not include the track list.
    #[serde(default)]
    pub profiles: Vec<ListenProfile>,
    /// Name of the profile last applied. Empty if the user then changed a setting.
    #[serde(default)]
    pub active_profile: String,
    /// Pitch-plot floor, Hz. Clamped to 50–100. Missing in old libraries.
    #[serde(default = "default_f0_min_hz")]
    pub f0_min_hz: f32,
    /// Pitch-plot ceiling, Hz. Clamped to 800–1600. Missing in old libraries.
    #[serde(default = "default_f0_max_hz")]
    pub f0_max_hz: f32,
    /// Staff-view pitch range (Hz), set by the selected voice preset. Missing in
    /// older saves; the app then derives it from the F0 range.
    #[serde(default)]
    pub staff_min_hz: f32,
    #[serde(default)]
    pub staff_max_hz: f32,
    /// Show note names at each confirmed note on the staff view.
    #[serde(default)]
    pub staff_notes: bool,
    /// Smooth the staff note quantization against natural vocal vibrato.
    #[serde(default)]
    pub staff_vibrato: bool,
    /// Wider vibrato smoothing, for a larger vocal swing.
    #[serde(default)]
    pub staff_vibrato_strong: bool,
    /// Staff vibrato level. Scale 2 uses 0 off through 13, the previous strongest.
    /// Older saves used 0 off, 1 vibrato, 2 firmer, 3 strong, 4 strongest.
    /// Missing in older saves; the two flags above then choose the level.
    #[serde(default)]
    pub staff_vibrato_level: Option<u8>,
    /// 2 = fine vibrato scale. Missing means the older 0–4 levels.
    #[serde(default)]
    pub staff_vibrato_scale: Option<u8>,
    /// Show numbered notation (jianpu) labels and the estimated key on Staff.
    #[serde(default)]
    pub staff_jianpu: bool,
    /// Manual key override (tonic pitch class, C = 0); None = automatic.
    #[serde(default)]
    pub staff_key_override_pc: Option<u8>,
    #[serde(default)]
    pub staff_key_override_minor: bool,
    /// Older export setting: 1–4 frames of 5 seconds. Used when seconds are absent.
    #[serde(default = "default_score_export_cols")]
    pub score_export_cols: u8,
    /// Printed staff: seconds on each row, 5–20.
    #[serde(default)]
    pub score_export_secs: Option<u8>,
    /// Printed row height. 100 is one quarter of the previous row; 400 is that height.
    #[serde(default = "default_row_height")]
    pub score_export_height: u16,
    /// Staff HTML export font size. None means the default for the row count.
    #[serde(default)]
    pub score_export_font: Option<f32>,
    /// Time-scale font size. None means two sizes under the note-name default.
    #[serde(default)]
    pub score_export_time_font: Option<f32>,
    /// Lyric font size on the exported staff. None keeps the default of 11.
    #[serde(default)]
    pub score_export_lyric_font: Option<f32>,
    /// Older combined ledger count. Used when the split fields are absent.
    #[serde(default = "default_staff_ledger")]
    pub staff_ledger: u8,
    /// Dashed lines above the five solid staff lines, 0–5.
    #[serde(default)]
    pub staff_ledger_above: Option<u8>,
    /// Dashed lines below the five solid staff lines, 0–5.
    #[serde(default)]
    pub staff_ledger_below: Option<u8>,
    /// Vocal separation command template and model. Missing in old libraries.
    #[serde(default)]
    pub separator: crate::separate::SepSettings,
    /// Pitch-extraction settings (觅韵 tab). Missing in old libraries.
    #[serde(default)]
    pub pitch: crate::engine::pitch::PitchParams,
    /// Draw aligned lyrics under the staff. Missing means on.
    #[serde(default = "default_true")]
    pub staff_lyrics: bool,
    /// Draw pinyin and tone under staff lyrics.
    #[serde(default)]
    pub staff_pinyin_tone: bool,
    /// SOFA forced-alignment paths. Missing in old libraries.
    #[serde(default)]
    pub aligner: crate::align::AlignSettings,
    /// Automatic online lookups and saving into music folders. A catalog
    /// saved before these switches existed keeps that version's behaviour.
    #[serde(default = "crate::online::OnlineSettings::before_switches")]
    pub online: crate::online::OnlineSettings,
    /// Size limit in GB for each automatically trimmed cache (DSD converted
    /// to PCM, ffmpeg transcodes). 0 = no limit.
    #[serde(default = "default_cache_limit_gb")]
    pub cache_limit_gb: u32,
    /// Written as `true` by every build that keeps the settings in
    /// `settings.json`. A catalog without it was last written by an older
    /// build, so the settings inside that catalog are the current ones.
    #[serde(default)]
    pub settings_split: bool,
}

/// One saved listening setup. Volume lives inside `dsp`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ListenProfile {
    pub name: String,
    pub dsp: DspSettings,
    #[serde(default)]
    pub eq_preset: Option<String>,
    #[serde(default)]
    pub output_device: String,
    #[serde(default)]
    pub prefer_exclusive: bool,
    /// macOS: follow the file sample rate. Missing in older profiles means on.
    #[serde(default = "default_true")]
    pub follow_source_rate: bool,
    /// macOS: highest output rate. Missing means the product cap.
    #[serde(default = "default_max_output_rate")]
    pub max_output_rate: u32,
    /// macOS hog mode. Separate from Windows `prefer_exclusive`.
    #[serde(default)]
    pub mac_hog_mode: bool,
    #[serde(default)]
    pub dsd_mode: DsdModePersist,
}

fn default_cache_limit_gb() -> u32 {
    crate::cache::DEFAULT_LIMIT_GB
}

fn default_true() -> bool {
    true
}

fn default_max_output_rate() -> u32 {
    crate::engine::mac_rate::MAC_DAC_MAX_HZ
}

fn default_lyrics_font_size() -> f32 {
    15.0
}

fn default_score_export_cols() -> u8 {
    2
}

fn default_row_height() -> u16 {
    100
}

fn default_staff_ledger() -> u8 {
    2
}

fn default_f0_min_hz() -> f32 {
    crate::engine::pitch::F0_VIEW_MIN_DEFAULT
}

fn default_f0_max_hz() -> f32 {
    crate::engine::pitch::F0_VIEW_MAX_DEFAULT
}

/// Center-meter visualization when lyrics are off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VizModePersist {
    #[default]
    Spectrogram,
    Pitch,
    /// Time-aligned staff pitch band (absolute pitch only, no rhythm).
    Staff,
}

/// Manual ceiling shared by the spectrogram and the spectrum bars.
/// `Auto` follows the file up to Nyquist.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpecRangePersist {
    #[default]
    Auto,
    #[serde(rename = "20k")]
    K20,
    #[serde(rename = "24k")]
    K24,
    #[serde(rename = "48k")]
    K48,
    #[serde(rename = "96k")]
    K96,
}

impl SpecRangePersist {
    pub fn ceiling_hz(self) -> Option<f32> {
        match self {
            Self::Auto => None,
            Self::K20 => Some(20_000.0),
            Self::K24 => Some(24_000.0),
            Self::K48 => Some(48_000.0),
            Self::K96 => Some(96_000.0),
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Auto => "viz_spec_range_auto",
            Self::K20 => "viz_spec_range_20",
            Self::K24 => "viz_spec_range_24",
            Self::K48 => "viz_spec_range_48",
            Self::K96 => "viz_spec_range_96",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LangPersist {
    #[default]
    Zh,
    En,
}

impl From<Lang> for LangPersist {
    fn from(l: Lang) -> Self {
        match l {
            Lang::Zh => LangPersist::Zh,
            Lang::En => LangPersist::En,
        }
    }
}

impl From<LangPersist> for Lang {
    fn from(l: LangPersist) -> Self {
        match l {
            LangPersist::Zh => Lang::Zh,
            LangPersist::En => Lang::En,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePersist {
    #[default]
    Black,
    Warm,
    Blue,
    Forest,
    Rose,
    Mist,
    Oled,
    Aurora,
    Moss,
    Neon,
}

impl From<ThemeId> for ThemePersist {
    fn from(t: ThemeId) -> Self {
        match t {
            ThemeId::Black => ThemePersist::Black,
            ThemeId::Warm => ThemePersist::Warm,
            ThemeId::Blue => ThemePersist::Blue,
            ThemeId::Mist => ThemePersist::Mist,
            ThemeId::Oled => ThemePersist::Oled,
            ThemeId::Aurora => ThemePersist::Aurora,
            ThemeId::Moss => ThemePersist::Moss,
            ThemeId::Neon => ThemePersist::Neon,
        }
    }
}

impl From<ThemePersist> for ThemeId {
    fn from(t: ThemePersist) -> Self {
        match t {
            ThemePersist::Black => ThemeId::Black,
            ThemePersist::Warm => ThemeId::Warm,
            ThemePersist::Blue => ThemeId::Blue,
            // Removed themes stay deserialisable; map them onto survivors.
            ThemePersist::Forest => ThemeId::Moss,
            ThemePersist::Rose => ThemeId::Black,
            ThemePersist::Mist => ThemeId::Mist,
            ThemePersist::Oled => ThemeId::Oled,
            ThemePersist::Aurora => ThemeId::Aurora,
            ThemePersist::Moss => ThemeId::Moss,
            ThemePersist::Neon => ThemeId::Neon,
        }
    }
}

/// Environment variable that moves every file the player keeps (catalog,
/// settings, logs, caches, the Python environment) into one folder of the
/// user's choosing. Useful for trying a build without touching the real data.
pub const DATA_DIR_ENV: &str = "CHIFI_DATA_DIR";

#[cfg(test)]
thread_local! {
    static TEST_DATA_DIR: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Point `data_dir()` at `dir` for the current test thread until the guard
/// is dropped. Tests run on their own threads, so this cannot leak into
/// another test the way changing `APPDATA` for the whole process does.
#[cfg(test)]
pub(crate) fn use_test_data_dir(dir: &std::path::Path) -> TestDataDir {
    TEST_DATA_DIR.with(|slot| *slot.borrow_mut() = Some(dir.to_path_buf()));
    TestDataDir
}

#[cfg(test)]
pub(crate) struct TestDataDir;

#[cfg(test)]
impl Drop for TestDataDir {
    fn drop(&mut self) {
        TEST_DATA_DIR.with(|slot| *slot.borrow_mut() = None);
    }
}

/// True when `CHIFI_DATA_DIR` (or a test) chose the data folder: then
/// nothing is kept outside it, not even in the system temp folder.
pub fn data_dir_is_overridden() -> bool {
    data_dir_override().is_some()
}

fn data_dir_override() -> Option<PathBuf> {
    #[cfg(test)]
    {
        if let Some(dir) = TEST_DATA_DIR.with(|slot| slot.borrow().clone()) {
            return Some(dir);
        }
    }
    std::env::var_os(DATA_DIR_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Where files that can be produced again are kept: decoded and converted
/// audio, separated stems, downloaded covers and lyrics. On Windows this is
/// the local (non-roaming) profile folder; a cache of several gigabytes does
/// not belong in the roaming one.
pub fn cache_base() -> PathBuf {
    if let Some(dir) = data_dir_override() {
        return dir.join("cache");
    }
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(local).join("HiFiPlayer");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Caches")
                .join("HiFiPlayer");
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(cache) = std::env::var("XDG_CACHE_HOME") {
            if !cache.is_empty() {
                return PathBuf::from(cache).join("hifi-player");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".cache").join("hifi-player");
        }
    }
    data_dir().join("cache")
}

pub fn data_dir() -> PathBuf {
    if let Some(dir) = data_dir_override() {
        return dir;
    }
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("HiFiPlayer");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("HiFiPlayer");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("hifi-player");
    }
    PathBuf::from(".").join("hifi-player-data")
}

fn state_path() -> PathBuf {
    data_dir().join("library.json")
}

/// Everything in `AppState` except the catalog. A setting changes far more
/// often than the list of tracks, and saving it must not rewrite a catalog
/// of tens of megabytes. `library.json` still carries a copy of the settings
/// as they were at its last save, so older builds and the import button can
/// read it unchanged.
fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

static SETTINGS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Write the settings of `state` to `settings.json`. The catalog in `state`
/// is not written and not walked, whatever its size.
pub fn save_settings(state: &mut AppState) -> Result<()> {
    let dir = data_dir();
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    save_settings_to(&settings_path(), state)
}

fn save_settings_to(path: &std::path::Path, state: &mut AppState) -> Result<()> {
    use std::io::Write;
    // Set the catalog aside while serializing, then put it back.
    let library = std::mem::take(&mut state.library);
    let value = serde_json::to_value(&*state);
    state.library = library;
    let mut value = value.context("serialize settings")?;
    if let Some(map) = value.as_object_mut() {
        map.remove("library");
        map.insert("settings_split".into(), serde_json::Value::Bool(true));
    }
    let json = serde_json::to_vec_pretty(&value).context("serialize settings")?;

    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = path.with_extension("json.tmp");
    {
        let mut file =
            fs::File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
        file.write_all(&json).context("write settings")?;
        file.sync_all().context("sync settings")?;
    }
    // Keep the previous file: if the write above was cut short by a crash
    // the rename below never happens, and if the rename pair is interrupted
    // the `.bak` is still a complete copy.
    if path.exists() {
        let bak = path.with_extension("json.bak");
        let _ = fs::remove_file(&bak);
        fs::rename(path, &bak).with_context(|| format!("backup {}", path.display()))?;
    }
    fs::rename(&tmp, path).with_context(|| format!("rename to {}", path.display()))?;
    Ok(())
}

/// Settings from `settings.json`, or from its `.bak` when the file is
/// missing or damaged. The returned state has an empty catalog.
fn read_settings(path: &std::path::Path) -> Option<AppState> {
    let read = |file: &std::path::Path| -> Option<AppState> {
        let bytes = fs::read(file).ok()?;
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        value
            .as_object_mut()?
            .insert("library".into(), serde_json::json!({}));
        serde_json::from_value(value).ok()
    };
    read(path).or_else(|| {
        let bak = path.with_extension("json.bak");
        let settings = read(&bak)?;
        log_data(&format!("settings read from {}", bak.display()));
        Some(settings)
    })
}

/// Put the separately saved settings onto a loaded catalog.
///
/// `settings.json` is used when the catalog says it was written by a build
/// that keeps settings there. A catalog without that mark was written by an
/// older build after any `settings.json` that may exist, so the settings in
/// the catalog are newer and stay.
fn with_saved_settings(state: AppState, settings: Option<AppState>) -> AppState {
    match settings {
        Some(settings) if state.settings_split => AppState {
            library: state.library,
            ..settings
        },
        _ => state,
    }
}

/// Playback position, separate from the large library file.
/// Playing updates this every few seconds and leaves `library.json` alone.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionState {
    #[serde(default)]
    pub last_track_path: Option<String>,
    #[serde(default)]
    pub last_position_secs: f64,
}

fn session_path() -> PathBuf {
    data_dir().join("session.json")
}

pub(crate) fn apply_session(state: &mut AppState, session: SessionState) {
    if session.last_track_path.is_some() {
        state.last_track_path = session.last_track_path;
        state.last_position_secs = session.last_position_secs.max(0.0);
    }
}

/// When a full library write should start.
/// A quiet 1.5s after the last edit, or at least every 8s while edits keep coming.
/// `inflight` blocks a second write so two threads cannot rename the same file.
pub(crate) fn library_save_due(
    dirty: bool,
    inflight: bool,
    dirty_since: Option<Instant>,
    save_after: Option<Instant>,
    now: Instant,
) -> bool {
    if !dirty || inflight {
        return false;
    }
    if dirty_since.is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_secs(8)) {
        return true;
    }
    save_after.is_some_and(|t| now >= t)
}

/// Stream `library.json` instead of reading it into a 56 MB string first.
fn read_state(path: &std::path::Path) -> Option<AppState> {
    read_state_file(path).ok()
}

/// Read a catalog file without touching the current process state. Also used by
/// the "Import library" button to merge old library.json / .bak files.
pub fn read_state_file(path: &std::path::Path) -> Result<AppState> {
    let file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut reader = std::io::BufReader::with_capacity(1 << 20, file);
    serde_json::from_reader(&mut reader).with_context(|| format!("parse {}", path.display()))
}

fn log_data(msg: &str) {
    use std::io::Write;
    eprintln!("{msg}");
    let dir = data_dir();
    let _ = fs::create_dir_all(&dir);
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("startup.log"))
    {
        let _ = writeln!(f, "{msg}");
    }
}

/// Keep a timestamped copy in the data directory before a catalog can be
/// overwritten. Returns the new path when the copy succeeded.
fn preserve_copy(path: &std::path::Path, prefix: &str) -> Option<PathBuf> {
    let dir = data_dir();
    fs::create_dir_all(&dir).ok()?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut dest = dir.join(format!("{prefix}-{stamp}.json"));
    let mut n = 1u32;
    while dest.exists() {
        dest = dir.join(format!("{prefix}-{stamp}-{n}.json"));
        n += 1;
    }
    fs::copy(path, &dest).ok()?;
    Some(dest)
}

const AUTOBACKUP_PREFIX: &str = "library.autobackup-";
const AUTOBACKUP_KEEP: usize = 3;

fn autobackup_paths(dir: &std::path::Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(AUTOBACKUP_PREFIX) && n.ends_with(".json"))
        })
        .collect();
    paths.sort();
    paths
}

/// Keep at most three automatic snapshots, at most one per 24 hours. The
/// snapshots are complete `library.json` catalogs and can be imported directly
/// with the "Import library" button.
fn maybe_auto_backup(
    dir: &std::path::Path,
    path: &std::path::Path,
    now: SystemTime,
) -> Option<PathBuf> {
    let backups = autobackup_paths(dir);
    let fresh = backups.last().is_some_and(|last| {
        fs::metadata(last)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age < Duration::from_secs(24 * 60 * 60))
    });
    if fresh {
        return None;
    }
    let stamp = now.duration_since(UNIX_EPOCH).ok()?.as_millis();
    let mut dest = dir.join(format!("{AUTOBACKUP_PREFIX}{stamp}.json"));
    let mut n = 1u32;
    while dest.exists() {
        dest = dir.join(format!("{AUTOBACKUP_PREFIX}{stamp}-{n}.json"));
        n += 1;
    }
    fs::copy(path, &dest).ok()?;
    let backups = autobackup_paths(dir);
    if backups.len() > AUTOBACKUP_KEEP {
        for old in &backups[..backups.len() - AUTOBACKUP_KEEP] {
            let _ = fs::remove_file(old);
        }
    }
    Some(dest)
}

/// One-time display repair for Latin-1-decoded SACD/CUE tags. Returns true when
/// anything changed.
pub fn repair_library_text(library: &mut Library) -> bool {
    let mut repaired = false;
    for track in &mut library.tracks {
        for field in [&mut track.title, &mut track.artist, &mut track.album] {
            let fixed = crate::textfix::repair(field.as_str());
            if fixed != *field {
                *field = fixed;
                repaired = true;
            }
        }
    }
    repaired
}

/// Raise the old implicit 192 kHz Mac cap once. New builds can reach 384 kHz;
/// a later deliberate 192 kHz choice is kept because the marker is already set.
fn migrate_max_output_rate(state: &mut AppState) -> bool {
    if state.max_output_rate_384_migrated {
        return false;
    }
    state.max_output_rate_384_migrated = true;
    const OLD_DEFAULT: u32 = 192_000;
    if state.max_output_rate == OLD_DEFAULT {
        state.max_output_rate = crate::engine::mac_rate::MAC_DAC_MAX_HZ;
    }
    for profile in &mut state.profiles {
        if profile.max_output_rate == OLD_DEFAULT {
            profile.max_output_rate = crate::engine::mac_rate::MAC_DAC_MAX_HZ;
        }
    }
    true
}

pub fn load() -> Option<AppState> {
    let path = state_path();
    let state = match read_state_file(&path) {
        Ok(state) => state,
        Err(err) => {
            if path.exists() {
                let kept = preserve_copy(&path, "library.failed");
                if let Some(copy) = kept {
                    log_data(&format!(
                        "library load failed ({}): {err:#}; kept {}",
                        path.display(),
                        copy.display()
                    ));
                } else {
                    log_data(&format!(
                        "library load failed ({}): {err:#}",
                        path.display()
                    ));
                }
            }
            // A crash between the renames in `save`, or a save that wrote a
            // damaged catalog, leaves `.bak` (or `.bak2`) as the newest complete
            // copy; recover from it rather than starting empty.
            let bak = path.with_extension("json.bak");
            let bak2 = path.with_extension("json.bak2");
            match read_state(&bak).or_else(|| read_state(&bak2)) {
                Some(state) => {
                    log_data(&format!("recovered {} from a backup", path.display()));
                    state
                }
                None => {
                    if path.exists() {
                        log_data(&format!("failed to load {}", path.display()));
                    }
                    // No readable catalog. The settings are a separate file
                    // and are kept; the catalog starts empty.
                    let mut settings = read_settings(&settings_path())?;
                    settings.settings_split = true;
                    settings
                }
            }
        }
    };
    // First start after an upgrade from a build without `settings.json`
    // (or after an older build was run in between): write both files once.
    let migrate_settings = !state.settings_split;
    let mut state = with_saved_settings(state, read_settings(&settings_path()));
    state.settings_split = true;
    let settings_dirty = migrate_max_output_rate(&mut state);
    // Do NOT call Path::is_file / exists here — on slow / offline / network
    // volumes a large library can stall startup for a minute+. Missing files
    // are pruned later via `prune_missing_tracks` on a background thread.
    // 0.2.62: exclusive at the source rate becomes the default for everyone,
    // once, so existing configs that predate the flag get it too.
    if !state.exclusive_migrated {
        state.prefer_exclusive = true;
        state.exclusive_migrated = true;
    }
    // Older imports stored SACD/CUE Chinese text decoded as Latin-1; repair it
    // once per load (idempotent, and never touches real Unicode text).
    if repair_library_text(&mut state.library) {
        state.library.note_tracks_changed();
        // Persist once so the repair is not redone on every launch.
        if let Err(e) = save(&state) {
            eprintln!("textfix: could not save repaired library: {e:#}");
        }
    }
    // Older imports left the artist empty when the filename had only a title.
    // The surrounding folders often name the artist, so fill those rows once.
    let filled = crate::library::fill_missing_artists(&mut state.library);
    // Album sidecars (`chifi-album.json`) are NOT applied here: that reads a
    // file in every album folder, which took 36 s for 8,000 folders on a
    // network share and held up the window. The app does it on the
    // background thread that also prunes missing tracks.
    let stripped = crate::library::strip_saved_track_prefixes(&mut state.library);
    if filled || stripped || migrate_settings {
        if let Err(e) = save(&state) {
            eprintln!("folder metadata: could not save library: {e:#}");
        }
    }
    if migrate_settings || settings_dirty {
        if let Err(e) = save_settings(&mut state) {
            eprintln!("could not write settings.json: {e:#}");
        }
    }
    if let Some(session) = load_session() {
        apply_session(&mut state, session);
    }
    Some(state)
}

fn load_session() -> Option<SessionState> {
    let bytes = fs::read(session_path()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn save_session(path: Option<&str>, secs: f64) -> Result<()> {
    let dir = data_dir();
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let session = SessionState {
        last_track_path: path.filter(|s| !s.is_empty()).map(|s| s.to_string()),
        last_position_secs: secs.max(0.0),
    };
    let tmp = dir.join("session.json.tmp");
    let dest = session_path();
    let json = serde_json::to_vec(&session).context("serialize session")?;
    fs::write(&tmp, &json).with_context(|| format!("write {}", tmp.display()))?;
    fs::rename(&tmp, &dest).with_context(|| format!("rename to {}", dest.display()))?;
    Ok(())
}

/// Drop tracks whose files no longer exist. Safe to run off the UI thread; returns
/// the filtered library (caller swaps it in).
pub fn prune_missing_tracks(mut library: crate::library::Library) -> crate::library::Library {
    // A root that is temporarily unreachable (network share, USB drive that
    // mounts late) must not be mistaken for "every file was deleted". Only prune
    // tracks that live under a root which is reachable right now; offline roots
    // are left untouched.
    let roots = library.roots.clone();
    if !roots.iter().any(|r| r.exists()) {
        return library;
    }
    let under_offline_root = |path: &std::path::Path| {
        roots
            .iter()
            .filter(|r| path.starts_with(r))
            .max_by_key(|r| r.as_os_str().len())
            .is_some_and(|r| !r.exists())
    };
    let exists = |t: &crate::library::Track| {
        if under_offline_root(&t.path) {
            return true;
        }
        let s = t.path.to_string_lossy();
        if s.contains("|SACD|") {
            return crate::engine::dsd::parse_sacd_path(&t.path)
                .is_some_and(|(iso, _, _)| iso.is_file());
        }
        t.path.is_file()
    };
    let keep: Vec<bool> = library.tracks.iter().map(exists).collect();
    let kept = keep.iter().filter(|k| **k).count();
    // Second safety net: a mounted root that suddenly reports most of the
    // catalog missing is far more likely a broken mount than real deletions.
    if library.tracks.len() > 1000 && kept * 2 < library.tracks.len() {
        eprintln!(
            "prune skipped: {} of {} tracks missing",
            library.tracks.len() - kept,
            library.tracks.len()
        );
        return library;
    }
    let mut idx = 0usize;
    library.tracks.retain(|_| {
        let k = keep[idx];
        idx += 1;
        k
    });
    // Keep the configured roots even when offline: they are the user's intent.
    library
}

/// Two writers (the background saver and the UI thread on exit) must never
/// share `library.json.tmp`; serialize them.
static SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn save(state: &AppState) -> Result<()> {
    use std::io::Write;
    let _guard = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = data_dir();
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let path = state_path();
    let tmp = dir.join("library.json.tmp");
    // Stream into the temp file: building a 56 MB Vec for every save doubled the
    // peak memory and took longer than the disk needed.
    {
        let file = fs::File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
        let mut writer = std::io::BufWriter::with_capacity(1 << 20, file);
        serde_json::to_writer(&mut writer, state).context("serialize state")?;
        writer.flush().context("flush state")?;
        writer.get_ref().sync_all().context("sync state")?;
    }
    // Keep two complete generations: a single bad save (for example a catalog
    // pruned while a network root was offline) must not destroy the only copy.
    if path.exists() {
        // Never let an empty new catalog rotate away a readable, non-empty old
        // one. Keep it in a separate timestamped recovery file that is not part
        // of the .bak/.bak2 rotation. This also preserves an unreadable file
        // when the app started empty after a load failure.
        if state.library.tracks.is_empty() {
            let keep = match read_state(&path) {
                Some(old) => !old.library.tracks.is_empty(),
                None => true,
            };
            if keep {
                if let Some(copy) = preserve_copy(&path, "library.recovery") {
                    log_data(&format!("preserved previous library as {}", copy.display()));
                }
            }
        }
        let bak = path.with_extension("json.bak");
        let bak2 = path.with_extension("json.bak2");
        if bak.exists() {
            let _ = fs::remove_file(&bak2);
            let _ = fs::rename(&bak, &bak2);
        }
        fs::rename(&path, &bak).with_context(|| format!("backup {}", path.display()))?;
    }
    fs::rename(&tmp, &path).with_context(|| format!("rename to {}", path.display()))?;
    if !state.library.tracks.is_empty() {
        if let Some(copy) = maybe_auto_backup(&dir, &path, SystemTime::now()) {
            log_data(&format!("automatic library backup {}", copy.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_waits_out_a_quiet_gap_unless_edits_keep_coming() {
        let t0 = Instant::now();
        assert!(!library_save_due(
            true,
            false,
            Some(t0),
            Some(t0 + Duration::from_millis(1500)),
            t0
        ));
        assert!(library_save_due(
            true,
            false,
            Some(t0),
            Some(t0 + Duration::from_millis(1500)),
            t0 + Duration::from_millis(1500)
        ));
        assert!(!library_save_due(
            true,
            true,
            Some(t0),
            Some(t0),
            t0 + Duration::from_secs(30)
        ));
        assert!(library_save_due(
            true,
            false,
            Some(t0),
            Some(t0 + Duration::from_secs(30)),
            t0 + Duration::from_secs(8)
        ));
    }

    #[test]
    fn session_position_overrides_the_library_copy() {
        let mut state = AppState {
            library: crate::library::Library::default(),
            lang: LangPersist::default(),
            theme: ThemePersist::default(),
            show_lyrics: true,
            viz_mode: VizModePersist::default(),
            spec_range: SpecRangePersist::default(),
            lyrics_font_size: 15.0,
            typography: crate::typography::TypographySettings::default(),
            dsp: crate::engine::dsp::DspSettings::default(),
            eq_preset: None,
            last_track_path: Some("old.flac".into()),
            last_position_secs: 1.0,
            dsd_mode: crate::engine::dsd_out::DsdModePersist::default(),
            output_device: String::new(),
            lyrics_offsets: HashMap::new(),
            cue_ratings: HashMap::new(),
            prefer_exclusive: false,
            exclusive_migrated: true,
            max_output_rate_384_migrated: true,
            direct: false,
            follow_source_rate: true,
            max_output_rate: 192_000,
            mac_hog_mode: false,
            cast_target: String::new(),
            profiles: Vec::new(),
            active_profile: String::new(),
            f0_min_hz: 80.0,
            f0_max_hz: 1600.0,
            staff_min_hz: 0.0,
            staff_max_hz: 0.0,
            staff_notes: false,
            staff_vibrato: false,
            staff_vibrato_strong: false,
            staff_vibrato_level: None,
            staff_vibrato_scale: None,
            staff_jianpu: false,
            staff_key_override_pc: None,
            staff_key_override_minor: false,
            score_export_cols: 2,
            score_export_secs: None,
            score_export_height: 100,
            score_export_font: None,
            score_export_time_font: None,
            score_export_lyric_font: None,
            staff_ledger: 2,
            staff_ledger_above: None,
            staff_ledger_below: None,
            separator: crate::separate::SepSettings::default(),
            pitch: crate::engine::pitch::PitchParams::default(),
            staff_lyrics: true,
            staff_pinyin_tone: false,
            aligner: crate::align::AlignSettings::default(),
            online: crate::online::OnlineSettings::default(),
            cache_limit_gb: 20,
            settings_split: true,
        };
        apply_session(
            &mut state,
            SessionState {
                last_track_path: Some("live.flac".into()),
                last_position_secs: 42.5,
            },
        );
        assert_eq!(state.last_track_path.as_deref(), Some("live.flac"));
        assert_eq!(state.last_position_secs, 42.5);
    }

    #[test]
    fn old_library_without_exclusive_flag_stays_shared() {
        let state = AppState {
            library: crate::library::Library::default(),
            lang: LangPersist::default(),
            theme: ThemePersist::default(),
            show_lyrics: true,
            viz_mode: VizModePersist::default(),
            spec_range: SpecRangePersist::default(),
            lyrics_font_size: 15.0,
            typography: crate::typography::TypographySettings::default(),
            dsp: crate::engine::dsp::DspSettings::default(),
            eq_preset: None,
            last_track_path: None,
            last_position_secs: 0.0,
            dsd_mode: crate::engine::dsd_out::DsdModePersist::default(),
            output_device: String::new(),
            lyrics_offsets: HashMap::new(),
            cue_ratings: HashMap::new(),
            prefer_exclusive: true,
            exclusive_migrated: true,
            max_output_rate_384_migrated: true,
            direct: false,
            follow_source_rate: true,
            max_output_rate: 192_000,
            mac_hog_mode: false,
            cast_target: String::new(),
            profiles: vec![ListenProfile {
                name: "night".into(),
                dsp: crate::engine::dsp::DspSettings::default(),
                eq_preset: None,
                output_device: String::new(),
                prefer_exclusive: false,
                follow_source_rate: true,
                max_output_rate: 192_000,
                mac_hog_mode: false,
                dsd_mode: crate::engine::dsd_out::DsdModePersist::default(),
            }],
            active_profile: "night".into(),
            f0_min_hz: 80.0,
            f0_max_hz: 1600.0,
            staff_min_hz: 0.0,
            staff_max_hz: 0.0,
            staff_notes: false,
            staff_vibrato: false,
            staff_vibrato_strong: false,
            staff_vibrato_level: None,
            staff_vibrato_scale: None,
            staff_jianpu: false,
            staff_key_override_pc: None,
            staff_key_override_minor: false,
            score_export_cols: 2,
            score_export_secs: None,
            score_export_height: 100,
            score_export_font: None,
            score_export_time_font: None,
            score_export_lyric_font: None,
            staff_ledger: 2,
            staff_ledger_above: None,
            staff_ledger_below: None,
            separator: crate::separate::SepSettings::default(),
            pitch: crate::engine::pitch::PitchParams::default(),
            staff_lyrics: true,
            staff_pinyin_tone: false,
            aligner: crate::align::AlignSettings::default(),
            online: crate::online::OnlineSettings::default(),
            cache_limit_gb: 20,
            settings_split: true,
        };
        let mut value = serde_json::to_value(&state).unwrap();
        let obj = value.as_object_mut().unwrap();
        obj.remove("prefer_exclusive");
        obj.remove("follow_source_rate");
        obj.remove("max_output_rate");
        obj.remove("mac_hog_mode");
        obj.remove("profiles");
        obj.remove("active_profile");
        obj.remove("f0_min_hz");
        obj.remove("f0_max_hz");
        obj.remove("spec_range");
        let back: AppState = serde_json::from_value(value).unwrap();
        assert!(!back.prefer_exclusive);
        assert!(back.follow_source_rate);
        assert_eq!(
            back.max_output_rate,
            crate::engine::mac_rate::MAC_DAC_MAX_HZ
        );
        assert!(!back.mac_hog_mode);
        assert!(back.profiles.is_empty());
        assert!(back.active_profile.is_empty());
        assert_eq!(back.f0_min_hz, 80.0);
        assert_eq!(back.f0_max_hz, 1600.0);
        assert_eq!(back.spec_range, SpecRangePersist::Auto);
    }

    #[test]
    fn old_listen_profile_keeps_windows_exclusive_and_defaults_mac_rate() {
        let profile = ListenProfile {
            name: "desk".into(),
            dsp: crate::engine::dsp::DspSettings::default(),
            eq_preset: None,
            output_device: String::new(),
            prefer_exclusive: true,
            follow_source_rate: true,
            max_output_rate: 192_000,
            mac_hog_mode: false,
            dsd_mode: crate::engine::dsd_out::DsdModePersist::default(),
        };
        let mut value = serde_json::to_value(&profile).unwrap();
        let obj = value.as_object_mut().unwrap();
        obj.remove("follow_source_rate");
        obj.remove("max_output_rate");
        obj.remove("mac_hog_mode");
        let back: ListenProfile = serde_json::from_value(value).unwrap();
        assert!(back.prefer_exclusive);
        assert!(back.follow_source_rate);
        assert_eq!(
            back.max_output_rate,
            crate::engine::mac_rate::MAC_DAC_MAX_HZ
        );
        assert!(!back.mac_hog_mode);
    }

    #[test]
    fn old_192k_cap_is_raised_once_to_384k() {
        let mut state = sample_state(0);
        state.max_output_rate_384_migrated = false;
        state.max_output_rate = 192_000;
        state.profiles = vec![ListenProfile {
            name: "desk".into(),
            dsp: crate::engine::dsp::DspSettings::default(),
            eq_preset: None,
            output_device: String::new(),
            prefer_exclusive: false,
            follow_source_rate: true,
            max_output_rate: 192_000,
            mac_hog_mode: false,
            dsd_mode: crate::engine::dsd_out::DsdModePersist::default(),
        }];

        assert!(migrate_max_output_rate(&mut state));
        assert!(state.max_output_rate_384_migrated);
        assert_eq!(
            state.max_output_rate,
            crate::engine::mac_rate::MAC_DAC_MAX_HZ
        );
        assert_eq!(
            state.profiles[0].max_output_rate,
            crate::engine::mac_rate::MAC_DAC_MAX_HZ
        );

        // A later deliberate 192 kHz choice is not overridden on the next load.
        state.max_output_rate = 192_000;
        state.profiles[0].max_output_rate = 192_000;
        assert!(!migrate_max_output_rate(&mut state));
        assert_eq!(state.max_output_rate, 192_000);
        assert_eq!(state.profiles[0].max_output_rate, 192_000);
    }

    /// The save path streams to a temp file, syncs, then rotates the previous
    /// copy to `.bak`; a crash in between must leave a loadable library.
    #[test]
    fn save_is_atomic_and_recovers_from_backup() {
        let dir = std::env::temp_dir().join(format!("chifi-persist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _data = use_test_data_dir(&dir);

        let lib = crate::library::Library::default();
        let json = format!("{{\"library\":{}}}", serde_json::to_string(&lib).unwrap());
        let state: AppState = serde_json::from_str(&json).unwrap();

        save(&state).unwrap();
        let path = state_path();
        assert!(path.exists(), "library.json missing after save");
        save(&state).unwrap();
        let bak = path.with_extension("json.bak");
        assert!(bak.exists(), "previous copy not rotated to .bak");

        std::fs::write(&path, b"not json").unwrap();
        assert!(load().is_some(), "load must fall back to the .bak copy");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sample_state(tracks: usize) -> AppState {
        let mut state: AppState =
            serde_json::from_str(r#"{"library":{"tracks":[],"roots":[]}}"#).unwrap();
        for i in 0..tracks {
            state
                .library
                .tracks
                .push(crate::library::Track::from_path(PathBuf::from(format!(
                    "D:/music/{i:02}.flac"
                ))));
        }
        state.settings_split = true;
        state
    }

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("chifi-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_settings_change_leaves_the_catalog_file_untouched() {
        let dir = test_dir("settings-split");
        let _data = use_test_data_dir(&dir);
        let mut state = sample_state(3);
        state.output_device = "Speakers".into();
        save(&state).unwrap();
        save_settings(&mut state).unwrap();
        let catalog = state_path();
        let before = fs::read(&catalog).unwrap();
        let written = fs::metadata(&catalog).unwrap().modified().unwrap();

        // What the app does for a settings-only change: no catalog involved.
        let mut settings = sample_state(0);
        settings.output_device = "Headphones".into();
        settings.show_lyrics = false;
        save_settings(&mut settings).unwrap();

        assert_eq!(
            fs::read(&catalog).unwrap(),
            before,
            "library.json was rewritten"
        );
        assert_eq!(fs::metadata(&catalog).unwrap().modified().unwrap(), written);
        assert!(
            !dir.join("library.json.bak").exists(),
            "the catalog was rotated"
        );

        let loaded = load().unwrap();
        assert_eq!(loaded.library.tracks.len(), 3);
        assert_eq!(loaded.output_device, "Headphones");
        assert!(!loaded.show_lyrics);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_settings_file_holds_no_catalog_and_the_catalog_in_memory_is_kept() {
        let dir = test_dir("settings-only");
        let path = dir.join("settings.json");
        let mut state = sample_state(5);
        save_settings_to(&path, &mut state).unwrap();
        assert_eq!(
            state.library.tracks.len(),
            5,
            "the caller's catalog was lost"
        );
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(value.get("library").is_none());
        assert_eq!(value["settings_split"], true);
        assert!(value.get("online").is_some());
        assert!(fs::metadata(&path).unwrap().len() < 64 * 1024);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_catalog_written_by_an_older_build_keeps_its_own_settings() {
        let dir = test_dir("settings-older");
        let _data = use_test_data_dir(&dir);
        // This build ran first and left a settings.json ...
        let mut stale = sample_state(0);
        stale.output_device = "Old choice".into();
        save_settings(&mut stale).unwrap();
        // ... then an older build, which knows nothing about that file,
        // changed a setting and wrote the catalog.
        let mut older = sample_state(2);
        older.output_device = "Chosen in the older build".into();
        let mut value = serde_json::to_value(&older).unwrap();
        value.as_object_mut().unwrap().remove("settings_split");
        fs::write(state_path(), serde_json::to_vec(&value).unwrap()).unwrap();

        let loaded = load().unwrap();
        assert_eq!(loaded.output_device, "Chosen in the older build");
        assert_eq!(loaded.library.tracks.len(), 2);
        // Both files were brought up to date, so the next start agrees.
        assert!(read_state_file(&state_path()).unwrap().settings_split);
        let settings = read_settings(&settings_path()).unwrap();
        assert_eq!(settings.output_device, "Chosen in the older build");
        assert_eq!(load().unwrap().output_device, "Chosen in the older build");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Upgrade of a real catalog: `CHIFI_REAL_CATALOG=<library.json>`.
    /// The file is copied; the original is only read.
    #[test]
    #[ignore]
    fn a_real_catalog_upgrades_without_losing_anything() {
        let Some(source) = std::env::var_os("CHIFI_REAL_CATALOG") else {
            eprintln!("skipped: CHIFI_REAL_CATALOG not set");
            return;
        };
        let dir = test_dir("settings-real");
        let _data = use_test_data_dir(&dir);
        fs::copy(&source, state_path()).unwrap();
        let original = read_state_file(&state_path()).unwrap();
        assert!(
            !original.settings_split,
            "expected a catalog from an older build"
        );

        let started = Instant::now();
        let loaded = load().unwrap();
        eprintln!("first load with upgrade: {:?}", started.elapsed());
        assert_eq!(loaded.library.tracks.len(), original.library.tracks.len());
        assert_eq!(loaded.library.roots, original.library.roots);
        assert_eq!(loaded.output_device, original.output_device);
        assert_eq!(loaded.lyrics_offsets, original.lyrics_offsets);
        assert_eq!(loaded.profiles.len(), original.profiles.len());
        assert_eq!(
            loaded.online,
            crate::online::OnlineSettings::before_switches()
        );

        let settings_len = fs::metadata(settings_path()).unwrap().len();
        let catalog_len = fs::metadata(state_path()).unwrap().len();
        eprintln!("settings.json {settings_len} bytes, library.json {catalog_len} bytes");
        assert!(settings_len < 1024 * 1024);

        let catalog_written = fs::metadata(state_path()).unwrap().modified().unwrap();
        let mut settings = AppState {
            library: Library::default(),
            ..loaded.clone()
        };
        settings.output_device = "changed".into();
        let started = Instant::now();
        save_settings(&mut settings).unwrap();
        eprintln!("settings save: {:?}", started.elapsed());
        assert_eq!(
            fs::metadata(state_path()).unwrap().modified().unwrap(),
            catalog_written
        );
        let started = Instant::now();
        let again = load().unwrap();
        eprintln!("second load: {:?}", started.elapsed());
        assert_eq!(again.output_device, "changed");
        assert_eq!(again.library.tracks.len(), original.library.tracks.len());
        let started = Instant::now();
        save(&again).unwrap();
        eprintln!("catalog save, for comparison: {:?}", started.elapsed());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Where a start spends its time: `CHIFI_REAL_CATALOG=<library.json>`.
    #[test]
    #[ignore]
    fn startup_phases_of_a_real_catalog() {
        let Some(source) = std::env::var_os("CHIFI_REAL_CATALOG") else {
            eprintln!("skipped: CHIFI_REAL_CATALOG not set");
            return;
        };
        let t = Instant::now();
        let mut state = read_state_file(std::path::Path::new(&source)).unwrap();
        eprintln!(
            "parse: {:?} ({} tracks)",
            t.elapsed(),
            state.library.tracks.len()
        );
        let folders: std::collections::HashSet<&str> = state
            .library
            .tracks
            .iter()
            .map(|t| t.folder.as_str())
            .collect();
        eprintln!("distinct folders: {}", folders.len());
        let t = Instant::now();
        repair_library_text(&mut state.library);
        eprintln!("repair_library_text: {:?}", t.elapsed());
        let t = Instant::now();
        crate::library::fill_missing_artists(&mut state.library);
        eprintln!("fill_missing_artists: {:?}", t.elapsed());
        let t = Instant::now();
        crate::album_meta::apply_sidecar_to_library(&mut state.library);
        eprintln!("apply_sidecar_to_library: {:?}", t.elapsed());
        let t = Instant::now();
        crate::library::strip_saved_track_prefixes(&mut state.library);
        eprintln!("strip_saved_track_prefixes: {:?}", t.elapsed());
    }

    #[test]
    fn settings_survive_a_missing_catalog() {
        let dir = test_dir("settings-no-catalog");
        let _data = use_test_data_dir(&dir);
        assert!(
            load().is_none(),
            "an empty data folder is a new installation"
        );
        let mut settings = sample_state(0);
        settings.output_device = "Headphones".into();
        save_settings(&mut settings).unwrap();
        let loaded = load().unwrap();
        assert!(loaded.library.tracks.is_empty());
        assert_eq!(loaded.output_device, "Headphones");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_settings_file_falls_back_to_the_previous_one() {
        let dir = test_dir("settings-bak");
        let _data = use_test_data_dir(&dir);
        let path = dir.join("settings.json");
        let mut state = sample_state(0);
        state.output_device = "first".into();
        save_settings_to(&path, &mut state).unwrap();
        state.output_device = "second".into();
        save_settings_to(&path, &mut state).unwrap();
        assert_eq!(read_settings(&path).unwrap().output_device, "second");
        fs::write(&path, b"{ cut off").unwrap();
        assert_eq!(read_settings(&path).unwrap().output_device, "first");
        fs::remove_file(&path).unwrap();
        assert_eq!(read_settings(&path).unwrap().output_device, "first");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_keeps_tracks_under_offline_roots() {
        let mut lib = crate::library::Library::default();
        let root = std::env::temp_dir().join("chifi-offline-root-not-there");
        lib.roots.push(root.clone());
        lib.tracks
            .push(crate::library::Track::from_path(root.join("a.flac")));
        let pruned = prune_missing_tracks(lib);
        assert_eq!(pruned.tracks.len(), 1, "offline root must not prune");
        assert_eq!(pruned.roots.len(), 1);
    }

    #[test]
    fn prune_refuses_to_drop_most_of_a_large_library() {
        let dir = std::env::temp_dir().join(format!("chifi-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut lib = crate::library::Library::default();
        lib.roots.push(dir.clone());
        for i in 0..1500 {
            lib.tracks.push(crate::library::Track::from_path(
                dir.join(format!("missing{i}.flac")),
            ));
        }
        std::fs::write(dir.join("keep.flac"), b"x").unwrap();
        lib.tracks
            .push(crate::library::Track::from_path(dir.join("keep.flac")));
        let pruned = prune_missing_tracks(lib);
        assert_eq!(
            pruned.tracks.len(),
            1501,
            "mass disappearance must be ignored"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_catalog_missing_new_track_fields_still_loads() {
        let json = r#"{
            "library": {
                "tracks": [{"path": "D:\\music\\old.flac"}],
                "roots": ["D:\\music"]
            }
        }"#;
        let state: AppState = serde_json::from_str(json).unwrap();
        assert_eq!(state.library.tracks.len(), 1);
        assert!(state.library.tracks[0].genre.is_empty());
        assert!(state.library.tracks[0].cover.is_none());
    }

    #[test]
    fn automatic_backups_are_daily_and_capped() {
        let dir = std::env::temp_dir().join(format!("chifi-autobackup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let main = dir.join("library.json");
        fs::write(&main, b"{}").unwrap();
        let t0 = SystemTime::now();
        assert!(maybe_auto_backup(&dir, &main, t0).is_some());
        assert!(maybe_auto_backup(&dir, &main, t0 + Duration::from_secs(3600)).is_none());
        let mut t = t0;
        for _ in 0..3 {
            t += Duration::from_secs(25 * 3600);
            assert!(maybe_auto_backup(&dir, &main, t).is_some());
        }
        assert_eq!(autobackup_paths(&dir).len(), AUTOBACKUP_KEEP);
        let _ = fs::remove_dir_all(&dir);
    }
}
