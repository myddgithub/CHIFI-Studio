//! The folders where the player keeps files it can produce again: where they
//! are, how much they hold, emptying them, and keeping the large ones under a
//! size limit.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Default for the size limit setting, in GB, applied to each cache that is
/// trimmed automatically. 0 means no limit.
pub const DEFAULT_LIMIT_GB: u32 = 20;

/// A file written or used this recently is never trimmed: it may be the one
/// being played, or still being written.
const TRIM_SPARES_NEWER_THAN: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheKind {
    /// DSD / SACD tracks converted to PCM for playback.
    DsdPcm,
    /// Formats the decoder cannot read, converted to WAV by ffmpeg.
    Transcoded,
    /// Vocal / instrumental stems and their lyric alignment.
    Stems,
    /// Files downloaded from UPnP servers. The catalog lists them.
    Upnp,
    /// Covers taken out of audio files or found online.
    Covers,
    /// Lyrics found online and not saved into the music folder.
    Lyrics,
}

impl CacheKind {
    pub const ALL: [Self; 6] = [
        Self::DsdPcm,
        Self::Transcoded,
        Self::Stems,
        Self::Upnp,
        Self::Covers,
        Self::Lyrics,
    ];

    pub fn label_key(self) -> &'static str {
        match self {
            Self::DsdPcm => "cache_dsd_pcm",
            Self::Transcoded => "cache_transcoded",
            Self::Stems => "cache_stems",
            Self::Upnp => "cache_upnp",
            Self::Covers => "cache_covers",
            Self::Lyrics => "cache_lyrics",
        }
    }

    /// What emptying this cache costs, shown on its "clear" button.
    pub fn tip_key(self) -> &'static str {
        match self {
            Self::DsdPcm => "cache_dsd_pcm_tip",
            Self::Transcoded => "cache_transcoded_tip",
            Self::Stems => "cache_stems_tip",
            Self::Upnp => "cache_upnp_tip",
            Self::Covers => "cache_covers_tip",
            Self::Lyrics => "cache_lyrics_tip",
        }
    }

    pub fn dir(self) -> PathBuf {
        match self {
            Self::DsdPcm => crate::engine::dsd::pcm_cache_dir(),
            Self::Transcoded => located("transcoded"),
            Self::Stems => crate::separate::cache_root(),
            Self::Upnp => located("upnp-cache"),
            Self::Covers => crate::cover::cache_root(),
            Self::Lyrics => located("lyrics-cache"),
        }
    }

    /// Kept under the size limit by deleting the files unused for longest.
    /// Only caches that are rebuilt by simply playing the track again:
    /// stems take minutes of computing each, and the catalog points at the
    /// UPnP downloads.
    pub fn auto_trim(self) -> bool {
        matches!(self, Self::DsdPcm | Self::Transcoded)
    }
}

/// The folder for one named cache. An installation that already has it in
/// the data directory (where older versions put everything) keeps using it
/// there; otherwise it goes under `persist::cache_base()`.
pub fn located(name: &str) -> PathBuf {
    located_in(&crate::persist::data_dir(), &crate::persist::cache_base(), name)
}

fn located_in(data_dir: &Path, cache_base: &Path, name: &str) -> PathBuf {
    let legacy = data_dir.join(name);
    if legacy.is_dir() {
        legacy
    } else {
        cache_base.join(name)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub bytes: u64,
    pub files: usize,
}

struct Entry {
    path: PathBuf,
    bytes: u64,
    used: SystemTime,
}

fn walk(dir: &Path, out: &mut Vec<Entry>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        // `file_type` does not follow links: a link inside a cache is
        // counted (and removed) as the link, never as what it points to.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            walk(&path, out);
        } else if let Ok(meta) = entry.metadata() {
            out.push(Entry {
                path,
                bytes: meta.len(),
                used: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            });
        }
    }
}

/// Size and number of files under `dir` (0 when it does not exist).
pub fn usage(dir: &Path) -> Usage {
    let mut entries = Vec::new();
    walk(dir, &mut entries);
    Usage {
        bytes: entries.iter().map(|e| e.bytes).sum(),
        files: entries.len(),
    }
}

/// Delete everything under `dir`, keeping `dir` itself. A file that is in
/// use and cannot be deleted is left. Returns what was removed.
pub fn clear(dir: &Path) -> Usage {
    let mut entries = Vec::new();
    walk(dir, &mut entries);
    let mut removed = Usage::default();
    for entry in &entries {
        if fs::remove_file(&entry.path).is_ok() {
            removed.bytes += entry.bytes;
            removed.files += 1;
        }
    }
    remove_empty_dirs(dir, false);
    removed
}

fn remove_empty_dirs(dir: &Path, remove_self: bool) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            remove_empty_dirs(&entry.path(), true);
        }
    }
    if remove_self {
        // Fails, as intended, when something is still inside.
        let _ = fs::remove_dir(dir);
    }
}

/// Bring `dir` down to `max_bytes` by deleting the files that have gone
/// unused for longest. Returns what was removed.
pub fn trim(dir: &Path, max_bytes: u64) -> Usage {
    trim_at(dir, max_bytes, SystemTime::now())
}

/// The files to delete to bring `dir` down to `max_bytes`: longest unused
/// first, never one used in the last few minutes.
fn to_trim(dir: &Path, max_bytes: u64, now: SystemTime) -> Vec<Entry> {
    let mut entries = Vec::new();
    walk(dir, &mut entries);
    let mut total: u64 = entries.iter().map(|e| e.bytes).sum();
    entries.sort_by_key(|e| e.used);
    let mut chosen = Vec::new();
    for entry in entries {
        if total <= max_bytes {
            break;
        }
        let recent = now
            .duration_since(entry.used)
            .map(|age| age < TRIM_SPARES_NEWER_THAN)
            .unwrap_or(true);
        if recent {
            continue;
        }
        total -= entry.bytes;
        chosen.push(entry);
    }
    chosen
}

fn trim_at(dir: &Path, max_bytes: u64, now: SystemTime) -> Usage {
    let mut removed = Usage::default();
    for entry in to_trim(dir, max_bytes, now) {
        // Playback may have picked the file up since it was listed.
        let still_unused = fs::metadata(&entry.path)
            .and_then(|meta| meta.modified())
            .map(|used| used == entry.used)
            .unwrap_or(false);
        if still_unused && fs::remove_file(&entry.path).is_ok() {
            removed.bytes += entry.bytes;
            removed.files += 1;
        }
    }
    removed
}

/// Record that a cached file was used now, so trimming keeps it longer.
/// (Windows does not reliably update the last-access time.)
pub fn touch(path: &Path) {
    if let Ok(file) = fs::OpenOptions::new().append(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// Apply the size limit (GB, 0 = none) to every automatically trimmed cache.
/// Returns what was removed in total.
pub fn trim_all(limit_gb: u32) -> Usage {
    let mut removed = Usage::default();
    if limit_gb == 0 {
        return removed;
    }
    let max_bytes = u64::from(limit_gb) * 1024 * 1024 * 1024;
    for kind in CacheKind::ALL.into_iter().filter(|kind| kind.auto_trim()) {
        let part = trim(&kind.dir(), max_bytes);
        removed.bytes += part.bytes;
        removed.files += part.files;
    }
    removed
}

/// Caches that older versions created in the roaming data directory and that
/// can be moved to the local cache folder: name and where each one is now.
/// The UPnP downloads are not offered: the catalog stores their paths.
pub fn movable_legacy() -> Vec<(CacheKind, PathBuf, PathBuf)> {
    let data = crate::persist::data_dir();
    let base = crate::persist::cache_base();
    if data == base {
        return Vec::new();
    }
    [(CacheKind::Stems, "stems"), (CacheKind::Transcoded, "transcoded")]
        .into_iter()
        .filter_map(|(kind, name)| {
            let from = data.join(name);
            let to = base.join(name);
            (from.is_dir() && !to.exists()).then_some((kind, from, to))
        })
        .collect()
}

/// Move one cache folder. This is a rename, so it is immediate and either
/// happens completely or not at all; it fails when a file inside is in use
/// or the two folders are on different drives.
pub fn move_dir(from: &Path, to: &Path) -> Result<(), String> {
    if to.exists() {
        return Err(format!("{} already exists", to.display()));
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    fs::rename(from, to).map_err(|e| format!("{}: {e}", from.display()))
}

/// "1.2 GB", "340 MB", "12 KB".
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= KB * KB * KB {
        format!("{:.1} GB", b / (KB * KB * KB))
    } else if b >= KB * KB {
        format!("{:.0} MB", b / (KB * KB))
    } else if bytes == 0 {
        "0".into()
    } else {
        format!("{:.0} KB", (b / KB).max(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hifi-cache-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A file of `kb` kilobytes last used `age_mins` minutes before `now`.
    fn file(dir: &Path, name: &str, kb: usize, now: SystemTime, age_mins: u64) -> PathBuf {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, vec![0u8; kb * 1024]).unwrap();
        let handle = fs::OpenOptions::new().append(true).open(&path).unwrap();
        handle
            .set_modified(now - Duration::from_secs(age_mins * 60))
            .unwrap();
        path
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut entries = Vec::new();
        walk(dir, &mut entries);
        let mut names: Vec<String> = entries
            .iter()
            .map(|e| {
                e.path
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn usage_counts_files_in_subfolders_and_a_missing_folder_is_empty() {
        let dir = temp_dir("usage");
        let now = SystemTime::now();
        file(&dir, "a.wav", 3, now, 60);
        file(&dir, "track-1/vocals.wav", 5, now, 60);
        assert_eq!(usage(&dir), Usage { bytes: 8 * 1024, files: 2 });
        assert_eq!(usage(&dir.join("not-there")), Usage::default());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn trimming_deletes_the_longest_unused_files_first_and_stops_at_the_limit() {
        let dir = temp_dir("trim");
        let now = SystemTime::now();
        file(&dir, "oldest.wav", 40, now, 600);
        file(&dir, "old.wav", 40, now, 300);
        file(&dir, "newer.wav", 40, now, 120);
        file(&dir, "newest.wav", 40, now, 30);

        // Under the limit: nothing happens.
        assert_eq!(trim_at(&dir, 200 * 1024, now), Usage::default());
        assert_eq!(names(&dir).len(), 4);

        // 160 KB down to at most 100 KB: the two oldest go, no more.
        let removed = trim_at(&dir, 100 * 1024, now);
        assert_eq!(removed, Usage { bytes: 80 * 1024, files: 2 });
        assert_eq!(names(&dir), ["newer.wav", "newest.wav"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_used_again_is_kept_over_one_that_was_not() {
        let dir = temp_dir("touch");
        let now = SystemTime::now();
        let played = file(&dir, "played-again.wav", 40, now, 600);
        file(&dir, "not-played.wav", 40, now, 300);
        touch(&played);
        // `touch` stamps the real clock; look from 20 minutes later so the
        // file is past the "just used" protection.
        let later = SystemTime::now() + Duration::from_secs(20 * 60);
        trim_at(&dir, 50 * 1024, later);
        assert_eq!(names(&dir), ["played-again.wav"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_in_use_right_now_is_never_trimmed() {
        let dir = temp_dir("recent");
        let now = SystemTime::now();
        file(&dir, "being-written.wav", 40, now, 1);
        file(&dir, "just-played.wav", 40, now, 5);
        assert_eq!(trim_at(&dir, 0, now), Usage::default());
        assert_eq!(names(&dir).len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clearing_empties_the_folder_but_keeps_it() {
        let dir = temp_dir("clear");
        let now = SystemTime::now();
        file(&dir, "a.wav", 2, now, 1);
        file(&dir, "track-1/vocals.wav", 2, now, 1);
        file(&dir, "track-1/deep/meta.json", 1, now, 1);
        let outside = temp_dir("clear-outside");
        fs::write(outside.join("keep.txt"), b"keep").unwrap();

        assert_eq!(clear(&dir), Usage { bytes: 5 * 1024, files: 3 });
        assert!(dir.is_dir());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "subfolders were left");
        assert!(outside.join("keep.txt").is_file());
        assert_eq!(clear(&dir.join("not-there")), Usage::default());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn an_existing_installation_keeps_its_cache_where_it_is() {
        let root = temp_dir("located");
        let data = root.join("roaming");
        let base = root.join("local");
        fs::create_dir_all(data.join("stems")).unwrap();
        assert_eq!(located_in(&data, &base, "stems"), data.join("stems"));
        assert_eq!(located_in(&data, &base, "transcoded"), base.join("transcoded"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_cache_folder_moves_whole_or_not_at_all() {
        let root = temp_dir("move");
        let from = root.join("roaming").join("stems");
        let to = root.join("local").join("stems");
        let now = SystemTime::now();
        file(&from, "track-1/vocals.wav", 2, now, 60);
        move_dir(&from, &to).unwrap();
        assert!(!from.exists());
        assert!(to.join("track-1").join("vocals.wav").is_file());
        // A second folder may not be merged into an existing one.
        file(&from, "track-2/vocals.wav", 2, now, 60);
        assert!(move_dir(&from, &to).is_err());
        assert!(from.join("track-2").join("vocals.wav").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    /// Read-only look at a real cache folder: its size, and what a limit
    /// would delete. `CHIFI_REAL_CACHE=<folder>`, `CHIFI_REAL_CACHE_GB=<n>`.
    #[test]
    #[ignore]
    fn what_a_limit_would_remove_from_a_real_cache() {
        let Some(dir) = std::env::var_os("CHIFI_REAL_CACHE").map(PathBuf::from) else {
            return;
        };
        let gb: u64 = std::env::var("CHIFI_REAL_CACHE_GB")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(u64::from(DEFAULT_LIMIT_GB));
        let before = usage(&dir);
        let chosen = to_trim(&dir, gb * 1024 * 1024 * 1024, SystemTime::now());
        let bytes: u64 = chosen.iter().map(|e| e.bytes).sum();
        println!(
            "{}: {} in {} files; a {gb} GB limit would delete {} files, {}",
            dir.display(),
            format_bytes(before.bytes),
            before.files,
            chosen.len(),
            format_bytes(bytes)
        );
        let day = |t: SystemTime| {
            t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() / 86_400).unwrap_or(0)
        };
        let today = day(SystemTime::now());
        if let (Some(first), Some(last)) = (chosen.first(), chosen.last()) {
            println!(
                "  last used between {} and {} days ago",
                today - day(last.used),
                today - day(first.used)
            );
        }
        assert_eq!(usage(&dir), before, "looking must not change the folder");
    }

    #[test]
    fn sizes_are_shown_in_the_largest_fitting_unit() {
        assert_eq!(format_bytes(0), "0");
        assert_eq!(format_bytes(300), "1 KB");
        assert_eq!(format_bytes(340 * 1024 * 1024), "340 MB");
        assert_eq!(format_bytes(23_661 * 1024 * 1024), "23.1 GB");
    }
}
