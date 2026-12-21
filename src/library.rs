use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::cover;
use crate::engine::dsd;

const AUDIO_EXT: &[&str] = &[
    "mp3", "flac", "wav", "ogg", "opus", "m4a", "aac", "aiff", "aif", "wma", "wv", "ape", "tta",
    "mpc", "dsf", "dff", "dsdiff",
];

const ISO_EXT: &[&str] = &["iso"];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Track {
    pub path: PathBuf,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub genre: String,
    #[serde(default)]
    pub folder: String,
    /// Absolute path to cover image (sidecar or extracted cache).
    #[serde(default)]
    pub cover: Option<PathBuf>,
    /// Preference / rating 0–5 (0 = unrated). Stars in the playlist UI.
    #[serde(default)]
    pub rating: u8,
    /// Cached duration in seconds (0 = unknown). Filled by probe or after play.
    #[serde(default)]
    pub duration_secs: f64,
    /// Original source sample rate (0 = unknown).
    #[serde(default)]
    pub sample_rate_hz: u32,
    /// Source channel count (0 = unknown).
    #[serde(default)]
    pub channels: u8,
    /// Bits per sample (1 = DSD, 16/24/32 = PCM). 0 = unknown.
    #[serde(default)]
    pub bit_depth: u8,
    /// ReplayGain track gain (dB). `None` = absent / not yet known.
    #[serde(default)]
    pub rg_track_gain_db: Option<f32>,
    #[serde(default)]
    pub rg_album_gain_db: Option<f32>,
    #[serde(default)]
    pub rg_track_peak: Option<f32>,
    #[serde(default)]
    pub rg_album_peak: Option<f32>,
    /// Metadata probe has inspected ReplayGain tags for this track.
    #[serde(default)]
    pub rg_probed: bool,
    /// Embedded title/artist/album tags have been checked once.
    #[serde(default)]
    pub tags_probed: bool,
}

impl Track {
    pub fn from_path(path: PathBuf) -> Self {
        let file_name = os_to_string(path.file_stem());
        let (mut artist, title) = split_artist_title(&file_name);
        let parent = path.parent();
        let folder = parent
            .map(|p| p.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_default();
        // Use parent folder name as a reasonable album default when tags are absent.
        let album = parent
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_default();
        // Filename artist wins. Otherwise the folder, and its parent, often
        // carry the artist: `邓丽君/邓丽君极品之选/01 - 小城故事`.
        if artist.trim().is_empty() {
            artist = artist_hint_from_path(&path);
        }
        Self {
            path,
            title,
            artist,
            album,
            genre: String::new(),
            folder,
            cover: None,
            rating: 0,
            duration_secs: 0.0,
            sample_rate_hz: 0,
            channels: 0,
            bit_depth: 0,
            rg_track_gain_db: None,
            rg_album_gain_db: None,
            rg_track_peak: None,
            rg_album_peak: None,
            rg_probed: false,
            tags_probed: false,
        }
    }

    pub fn set_rating(&mut self, stars: u8) {
        self.rating = stars.min(5);
    }

    pub fn format_label(&self) -> String {
        let ext = self
            .path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_uppercase();
        if self.path.to_string_lossy().contains("|SACD|") {
            "SACD".into()
        } else if ext.is_empty() {
            "—".into()
        } else {
            ext
        }
    }

    pub fn channel_label(&self) -> String {
        match self.channels {
            0 => "— ch".into(),
            1 => "Mono".into(),
            2 => "Stereo".into(),
            n => format!("{n} ch"),
        }
    }

    pub fn bit_depth_label(&self) -> String {
        match self.bit_depth {
            0 => String::new(),
            1 => "1-bit DSD".into(),
            n => format!("{n}-bit"),
        }
    }

    /// Key used to group tracks into an "album" for bulk rating.
    pub fn album_key(&self) -> String {
        if !self.album.is_empty() {
            format!("a:{}", self.album)
        } else {
            format!("f:{}", self.folder)
        }
    }

    pub fn display_artist(&self, unknown: &str) -> String {
        if self.artist.is_empty() {
            unknown.to_string()
        } else {
            self.artist.clone()
        }
    }

    /// Artist for search: the playlist tag, or the filename fallback.
    pub fn search_artist(&self) -> String {
        if !self.artist.trim().is_empty() {
            return self.artist.trim().to_string();
        }
        let name = self
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        split_artist_title(&name).0
    }

    pub fn display_album(&self, unknown: &str) -> String {
        if self.album.is_empty() {
            unknown.to_string()
        } else {
            self.album.clone()
        }
    }
}

/// Artist guessed from the folders around a track. Empty when the folders
/// look like a library category, a disc, or an album rather than a person.
pub fn artist_hint_from_path(path: &Path) -> String {
    let Some(folder) = path.parent() else {
        return String::new();
    };
    let folder_name = folder
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Folder names carry the same leading index as titles: `01.邓丽君`,
    // `02-周杰伦`. Strip it before the name is judged or stored as the artist.
    let folder_name = clean_artist_name(&folder_name);
    if let Some(artist) = artist_from_album_folder(&folder_name) {
        return artist;
    }
    if let Some(parent) = folder.parent().and_then(|p| p.file_name()) {
        let parent = clean_artist_name(&parent.to_string_lossy());
        if usable_artist_name(&parent) {
            return parent;
        }
    }
    if usable_artist_name(&folder_name) && !albumish_folder(&folder_name) {
        return folder_name;
    }
    String::new()
}

/// Fill an empty playlist artist from the title, then from the surrounding
/// folders. A folder name already stored as the artist is replaced when the
/// title names the performer. A different tag or filename artist stays.
/// Returns true when anything changed.
pub fn fill_missing_artists(library: &mut Library) -> bool {
    fill_missing_artists_where(library, |_| true)
}

fn fill_missing_artists_where(library: &mut Library, keep: impl Fn(&Track) -> bool) -> bool {
    let mut changed = false;
    for track in &mut library.tracks {
        if !keep(track) {
            continue;
        }
        let mut row = repair_numeric_artist_split(track);
        row |= repair_title_cut_by_false_prefix(track);
        row |= repair_split_inside_brackets(track);
        if let Some(unwrapped) = artist_wrapped_in_brackets(&track.artist) {
            if track.artist != unwrapped {
                track.artist = unwrapped;
                row = true;
            }
        } else if let Some(from_title) = artist_from_title(&track.title) {
            if (track.artist.trim().is_empty() || artist_matches_folder(track))
                && track.artist != from_title
            {
                track.artist = from_title;
                row = true;
            }
        } else if track.artist.trim().is_empty() {
            let hint = artist_hint_from_path(&track.path);
            if !hint.is_empty() {
                track.artist = hint;
                row = true;
            }
        }
        // The bracketed name moved to the artist column, so the title
        // should not repeat it.
        if drop_extracted_artist_from_title(track) {
            row = true;
        }
        if row {
            changed = true;
        }
    }
    if changed {
        library.note_tracks_changed();
    }
    changed
}

/// Query text for a folder Google search: parent artist plus the folder name.
pub fn folder_search_query(folder: &Path) -> String {
    let name = folder
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| folder.to_string_lossy().into_owned());
    let name = clean_artist_name(&name);
    let parent = folder
        .parent()
        .and_then(|p| p.file_name())
        .map(|s| clean_artist_name(&s.to_string_lossy()))
        .unwrap_or_default();
    if usable_artist_name(&parent) && !name.contains(parent.as_str()) {
        format!("{parent} {name}")
    } else {
        name
    }
}

/// Prefill for an album metadata search: `(artist, album)`.
pub fn folder_album_guess(folder: &Path) -> (String, String) {
    let name = folder
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(artist) = artist_from_album_folder(&name) {
        let album = name
            .split_once(" - ")
            .or_else(|| name.split_once(" – "))
            .or_else(|| name.split_once(" — "))
            .map(|(_, album)| album.trim().to_string())
            .unwrap_or_else(|| name.clone());
        return (artist, album);
    }
    let parent = folder
        .parent()
        .and_then(|p| p.file_name())
        .map(|s| clean_artist_name(&s.to_string_lossy()))
        .unwrap_or_default();
    let folder_artist = clean_artist_name(&name);
    let artist = if usable_artist_name(&parent) {
        parent
    } else if usable_artist_name(&folder_artist) && !albumish_folder(&folder_artist) {
        folder_artist
    } else {
        String::new()
    };
    (artist, name)
}

fn artist_from_album_folder(folder_name: &str) -> Option<String> {
    let cleaned = clean_artist_name(folder_name);
    for sep in [" - ", " – ", " — "] {
        if let Some((artist, album)) = cleaned.split_once(sep) {
            let artist = clean_artist_name(artist);
            let album = album.trim();
            if usable_artist_name(&artist) && !album.is_empty() {
                return Some(artist);
            }
        }
    }
    // `张杏月-《望春风》` and `薰妮-《精选18首》`: the hyphen has no spaces.
    for sep in ["-《", "－《", "-「", "－「"] {
        if let Some((artist, album)) = cleaned.split_once(sep) {
            let artist = artist.trim();
            if usable_artist_name(artist) && !album.trim().is_empty() && !artist.ends_with("唱片")
            {
                return Some(artist.to_string());
            }
        }
    }
    // `張德蘭 精選18首`, `張信哲 精選`, `容祖儿 新曲+精选`.
    // A name glued to the mark, such as `娛樂千禧精選`, stays unsplit.
    for mark in ["精選", "精选", "COLLECTION", "Collection"] {
        let Some(at) = cleaned.find(mark) else {
            continue;
        };
        if at == 0 {
            continue;
        }
        let left = cleaned[..at].trim();
        let separated = cleaned[..at]
            .chars()
            .last()
            .is_some_and(char::is_whitespace);
        if !separated {
            continue;
        }
        let artist = left.split_whitespace().next().unwrap_or("");
        // Only a leading Chinese name is taken this way. `The Dance Collection`
        // must not become artist `The`.
        if artist.chars().any(is_cjk) && usable_artist_name(artist) && artist.chars().count() <= 12
        {
            return Some(artist.to_string());
        }
    }
    None
}

/// Artist text with the same leading index removed that titles already drop.
fn clean_artist_name(name: &str) -> String {
    strip_track_prefix(name.trim()).trim().to_string()
}

fn usable_artist_name(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 40 {
        return false;
    }
    // A track index, disc number, or `192` from `24-192` is not an artist.
    if artist_is_numeric_index(name) {
        return false;
    }
    // `192`, `24-192`, `2.0` and `5.1` are folder fragments, not artists.
    if name.chars().all(|c| {
        c.is_ascii_digit() || c.is_whitespace() || matches!(c, '.' | '-' | '_' | '/' | '．')
    }) {
        return false;
    }
    let lower = name.to_lowercase();
    const GENERIC: &[&str] = &[
        "music",
        "songs",
        "audio",
        "download",
        "downloads",
        "flac",
        "wav",
        "mp3",
        "dsd",
        "dsf",
        "dff",
        "ape",
        "cd",
        "disc",
        "album",
        "albums",
        "various",
        "various artists",
        "va",
        "unknown",
        "new folder",
        "音乐",
        "无损",
        "无损音乐",
        "华语",
        "国语",
        "粤语",
        "欧美",
        "日语",
        "韩语",
        "古典",
        "流行",
        "专辑",
        "新建文件夹",
        "下载",
    ];
    if GENERIC.iter().any(|item| lower == *item) {
        return false;
    }
    if lower.starts_with("cd") && lower[2..].chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if lower.starts_with("disc") && lower[4..].trim().chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    true
}

fn albumish_folder(name: &str) -> bool {
    let lower = name.to_lowercase();
    if name.contains('(') || name.contains('（') || name.contains('[') {
        return true;
    }
    if name.chars().any(|c| c.is_ascii_digit()) && name.chars().count() > 8 {
        return true;
    }
    const MARKS: &[&str] = &[
        "sacd",
        "album",
        "live",
        "greatest",
        "best",
        "collection",
        "精选",
        "全集",
        "演唱会",
        "专辑",
        "周年",
    ];
    MARKS.iter().any(|mark| lower.contains(mark))
}

fn split_artist_title(file_name: &str) -> (String, String) {
    // A leading track number is not an artist: "01 - Wildfire" must not become
    // artist "01". Embedded tags are preferred when present; this is the
    // filename fallback for untagged files.
    let cleaned = strip_filename_track_index(file_name.trim());
    if let Some((artist, title)) = leading_bracket_split(cleaned) {
        return (artist, title);
    }
    if let Some((artist, title)) = artist_beside_dash(cleaned) {
        return (artist, title);
    }
    if let Some(artist) = artist_in_trailing_parens(cleaned) {
        let title = title_without_trailing_artist(cleaned, &artist)
            .unwrap_or_else(|| cleaned.trim().to_string());
        return (artist, title);
    }
    (String::new(), cleaned.trim().to_string())
}

/// Performer written in the title: `[Bela Fleck & The Flecktones] Turtle Rock`,
/// `HERO（林忆莲）`, or beside a dash such as `HERO-林忆莲` / `林忆莲 - HERO`.
fn artist_from_title(title: &str) -> Option<String> {
    if let Some(artist) = artist_in_leading_brackets(title) {
        return Some(artist);
    }
    if let Some(artist) = artist_in_trailing_parens(title) {
        return Some(artist);
    }
    artist_beside_dash(title).map(|(artist, _)| artist)
}

/// `[Bela Fleck & The Flecktones] Turtle Rock` or `【林忆莲】HERO`.
/// A bracketed track number is already removed before this runs.
fn artist_in_leading_brackets(title: &str) -> Option<String> {
    let title = title.trim();
    let (open, close) = match title.chars().next()? {
        '[' => ('[', ']'),
        '【' => ('【', '】'),
        _ => return None,
    };
    let close_at = title.find(close)?;
    let inner = title[open.len_utf8()..close_at].trim();
    let rest = title[close_at + close.len_utf8()..].trim();
    if rest.is_empty() {
        return None;
    }
    plausible_artist_list(inner).then(|| inner.to_string())
}

/// The artist field itself is sometimes the bracketed name, optionally after
/// a track index: `(01) [Bela Fleck & The Flecktones]`.
fn artist_wrapped_in_brackets(name: &str) -> Option<String> {
    let cleaned = strip_track_prefix(name.trim()).trim();
    let (open, close) = match (cleaned.chars().next()?, cleaned.chars().last()?) {
        ('[', ']') => ('[', ']'),
        ('【', '】') => ('【', '】'),
        ('(', ')') => ('(', ')'),
        ('（', '）') => ('（', '）'),
        _ => return None,
    };
    if cleaned.len() < open.len_utf8() + close.len_utf8() {
        return None;
    }
    let inner = cleaned[open.len_utf8()..cleaned.len() - close.len_utf8()].trim();
    if inner.contains(close) {
        return None;
    }
    plausible_artist_list(inner).then(|| inner.to_string())
}

/// When the title names the performer and the stored artist is only the folder
/// or album, use the title. A different tag artist stays. Brackets that only
/// repeated that artist are removed from the title. Returns true when the
/// artist or the title changed.
pub fn prefer_title_artist(track: &mut Track) -> bool {
    let mut changed = repair_split_inside_brackets(track);
    if let Some(unwrapped) = artist_wrapped_in_brackets(&track.artist) {
        if track.artist != unwrapped {
            track.artist = unwrapped;
            changed = true;
        }
    } else if let Some(from_title) = artist_from_title(&track.title) {
        if (track.artist.trim().is_empty() || artist_matches_folder(track))
            && track.artist != from_title
        {
            track.artist = from_title;
            changed = true;
        }
    }
    if drop_extracted_artist_from_title(track) {
        changed = true;
    }
    changed
}

/// Artist text with a leading index and wrapping brackets or parentheses removed.
pub fn clean_artist_label(name: &str) -> String {
    if let Some(inner) = artist_wrapped_in_brackets(name) {
        return inner;
    }
    let cleaned = clean_artist_name(name);
    if artist_is_numeric_index(&cleaned) {
        return String::new();
    }
    cleaned
}

/// `[Artist] Song` or `【Artist】Song`. Returns the artist and the remaining song text.
fn leading_bracket_split(title: &str) -> Option<(String, String)> {
    let artist = artist_in_leading_brackets(title)?;
    let title = title.trim();
    let close = if title.starts_with('[') { ']' } else { '】' };
    let close_at = title.find(close)?;
    let song = title[close_at + close.len_utf8()..].trim();
    if song.is_empty() {
        return None;
    }
    Some((artist, song.to_string()))
}

/// Remove a leading or trailing bracket group when it only repeats `artist`.
/// `[Sittin' On] The Dock` stays: those brackets are not the artist.
fn title_without_artist_brackets(title: &str, artist: &str) -> Option<String> {
    let artist = artist.trim();
    if artist.is_empty() {
        return None;
    }
    let title = title.trim();
    if let Some((inner, song)) = leading_bracket_split(title) {
        if same_artist_text(&inner, artist) {
            return Some(song);
        }
    }
    title_without_trailing_artist(title, artist)
}

fn title_without_trailing_artist(title: &str, artist: &str) -> Option<String> {
    let title = title.trim();
    let artist = artist.trim();
    if artist.is_empty() {
        return None;
    }
    let pairs = [('（', '）'), ('(', ')'), ('【', '】'), ('[', ']')];
    let close = title.chars().last()?;
    let open = pairs.iter().find(|(_, end)| *end == close)?.0;
    let open_at = title.rfind(open)?;
    let inner = title[open_at + open.len_utf8()..title.len() - close.len_utf8()].trim();
    if !same_artist_text(inner, artist) {
        return None;
    }
    let song = title[..open_at].trim();
    if song.is_empty() {
        return None;
    }
    Some(song.to_string())
}

fn same_artist_text(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

fn drop_extracted_artist_from_title(track: &mut Track) -> bool {
    if let Some(song) = title_without_artist_brackets(&track.title, &track.artist) {
        if !song.is_empty() && song != track.title {
            track.title = song;
            return true;
        }
    }
    // The previous local build left the extracted artist words in the title.
    let stem = track
        .path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cleaned = strip_filename_track_index(stem.trim());
    let Some(song) = title_without_artist_brackets(cleaned, &track.artist) else {
        return false;
    };
    let artist = track.artist.trim();
    let duplicated_leading = format!("{artist} {song}");
    let duplicated_trailing = format!("{song} {artist}");
    if track.title.trim() != duplicated_leading && track.title.trim() != duplicated_trailing {
        return false;
    }
    if song.is_empty() || song == track.title {
        return false;
    }
    track.title = song;
    true
}

/// Older imports split on the first hyphen, including a hyphen inside the
/// bracketed artist: `[Bill Berry and His Ellington All-Stars] Take the 'A' Train`
/// became artist `[Bill Berry and His Ellington All` and title `Stars] Take…`.
fn repair_split_inside_brackets(track: &mut Track) -> bool {
    let stem = track
        .path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cleaned = strip_filename_track_index(stem.trim());
    if !dash_inside_leading_brackets(cleaned) {
        return false;
    }
    let Some((artist, song)) = leading_bracket_split(cleaned) else {
        return false;
    };
    let Some((legacy_artist, legacy_title)) = legacy_dash_split(cleaned) else {
        return false;
    };
    if track.artist.trim() != legacy_artist || track.title.trim() != legacy_title {
        return false;
    }
    track.artist = artist;
    track.title = song;
    true
}

fn dash_inside_leading_brackets(title: &str) -> bool {
    let title = title.trim();
    let close = match title.chars().next() {
        Some('[') => ']',
        Some('【') => '】',
        _ => return false,
    };
    let Some(close_at) = title.find(close) else {
        return false;
    };
    title[..close_at].contains(['-', '－', '–', '—'])
}

/// The filename split used before bracketed artists were recognised.
fn legacy_dash_split(cleaned: &str) -> Option<(String, String)> {
    for sep in [" - ", " – ", " — ", "-", "－"] {
        if let Some((artist, title)) = cleaned.split_once(sep) {
            let artist = artist.trim();
            let title = title.trim();
            if !artist.is_empty() && !title.is_empty() {
                return Some((artist.to_string(), title.to_string()));
            }
        }
    }
    None
}

fn artist_in_trailing_parens(title: &str) -> Option<String> {
    let title = title.trim();
    let pairs = [('（', '）'), ('(', ')'), ('【', '】'), ('[', ']')];
    let close = title.chars().last()?;
    let open = pairs.iter().find(|(_, end)| *end == close)?.0;
    let open_at = title.rfind(open)?;
    let inner = title[open_at + open.len_utf8()..title.len() - close.len_utf8()].trim();
    if looks_like_work_title(inner) || looks_like_movement(inner) {
        return None;
    }
    plausible_artist_list(inner).then(|| inner.to_string())
}

fn artist_beside_dash(title: &str) -> Option<(String, String)> {
    for sep in [" - ", " – ", " — ", "-", "－"] {
        let Some((left, right)) = split_once_outside_brackets(title, sep) else {
            continue;
        };
        let left = left.trim();
        let right = right.trim();
        if left.is_empty() || right.is_empty() {
            continue;
        }
        if let Some(artist) = cjk_artist_side(left, right) {
            let song = if artist == left { right } else { left };
            return Some((artist.to_string(), song.to_string()));
        }
        let spaced = sep.starts_with(' ') || sep.ends_with(' ');
        // `Sonata ... - I Grave` and `Adagio - Allegro` are one work title.
        if spaced
            && plausible_artist_list(left)
            && !looks_like_work_title(left)
            && !looks_like_movement(left)
            && !looks_like_movement(right)
        {
            return Some((clean_artist_name(left), right.to_string()));
        }
    }
    None
}

/// Split on the first separator that is not inside `()`, `[]`, `（）` or `【】`.
fn split_once_outside_brackets<'a>(title: &'a str, sep: &str) -> Option<(&'a str, &'a str)> {
    let mut depth = 0i32;
    let mut index = 0usize;
    while index < title.len() {
        let rest = &title[index..];
        let ch = rest.chars().next()?;
        match ch {
            '(' | '[' | '（' | '【' => depth += 1,
            ')' | ']' | '）' | '】' => depth = (depth - 1).max(0),
            _ => {}
        }
        if depth == 0 && rest.starts_with(sep) {
            let right = &title[index + sep.len()..];
            return Some((&title[..index], right));
        }
        index += ch.len_utf8();
    }
    None
}

fn looks_like_movement(name: &str) -> bool {
    let lower = name.to_lowercase();
    const WORDS: &[&str] = &[
        "allegro",
        "adagio",
        "andante",
        "presto",
        "largo",
        "vivace",
        "moderato",
        "allegretto",
        "menuetto",
        "scherzo",
    ];
    if WORDS.iter().any(|word| contains_word(&lower, word)) {
        return true;
    }
    let roman: String = lower
        .chars()
        .take_while(|ch| matches!(ch, 'i' | 'v' | 'x'))
        .collect();
    if !matches!(
        roman.as_str(),
        "i" | "ii" | "iii" | "iv" | "v" | "vi" | "vii" | "viii" | "ix" | "x" | "xi" | "xii"
    ) {
        return false;
    }
    let rest = lower[roman.len()..].trim_start_matches(['.', ' ']);
    // `I Will Survive` is a song. `I Grave` and `II. Adagio` are movements.
    roman.len() >= 2
        || rest.is_empty()
        || WORDS.iter().any(|word| contains_word(rest, word))
        || rest.starts_with("grave")
}

fn cjk_artist_side<'a>(left: &'a str, right: &'a str) -> Option<&'a str> {
    let left_cjk = name_script(left) == NameScript::Cjk;
    let right_cjk = name_script(right) == NameScript::Cjk;
    let left_latin = name_script(left) == NameScript::Latin;
    let right_latin = name_script(right) == NameScript::Latin;
    if left_cjk && right_latin {
        return Some(left);
    }
    if right_cjk && left_latin {
        return Some(right);
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NameScript {
    Cjk,
    Latin,
    Mixed,
}

fn name_script(name: &str) -> NameScript {
    let mut cjk = false;
    let mut latin = false;
    for ch in name.chars() {
        if ch.is_whitespace() || matches!(ch, '、' | '/' | '&' | '＆' | '·' | '・' | ',' | '，')
        {
            continue;
        }
        if is_cjk(ch) {
            cjk = true;
        } else if ch.is_ascii_alphabetic() {
            latin = true;
        }
    }
    match (cjk, latin) {
        (true, false) => NameScript::Cjk,
        (false, true) => NameScript::Latin,
        _ => NameScript::Mixed,
    }
}

fn is_cjk(ch: char) -> bool {
    matches!(ch, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}')
}

fn plausible_artist_list(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 48 {
        return false;
    }
    if name
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_whitespace() || c == '.' || c == '-')
    {
        return false;
    }
    let lower = name.to_lowercase();
    const MARKS: &[&str] = &[
        "live",
        "remix",
        "remaster",
        "instrumental",
        "acoustic",
        "karaoke",
        "version",
        "radio edit",
        "explicit",
        "bonus",
        "demo",
        "伴奏",
        "现场",
        "演唱会",
        "纯音乐",
        "翻唱",
        "重制",
        "修复版",
    ];
    if MARKS.iter().any(|mark| lower.contains(mark)) {
        return false;
    }
    matches!(name_script(name), NameScript::Cjk | NameScript::Latin)
}

fn artist_matches_folder(track: &Track) -> bool {
    let artist = track.artist.trim();
    if artist.is_empty() {
        return true;
    }
    let cleaned = clean_artist_name(artist);
    let mut names = Vec::new();
    if let Some(parent) = track.path.parent() {
        if let Some(name) = parent.file_name() {
            names.push(name.to_string_lossy().into_owned());
        }
        if let Some(name) = parent.parent().and_then(|p| p.file_name()) {
            names.push(name.to_string_lossy().into_owned());
        }
    }
    if !track.album.trim().is_empty() {
        names.push(track.album.clone());
    }
    names.iter().any(|name| {
        let name = name.trim();
        !name.is_empty() && (name == artist || clean_artist_name(name) == cleaned)
    })
}

/// Drop a leading track index such as `01 - `, `1. `, `01、`, `01.` or `01 `.
/// Disc and track together are removed as well: `1.01 - Po Lazarus`,
/// `1-02 Temporary Secretary`. Only strips when the number is followed by
/// punctuation or (for a zero-padded number) whitespace, so titles like
/// `7 Years` / `24K Magic` keep their leading number. Returns the original
/// string when unsure.
pub fn strip_track_prefix(name: &str) -> &str {
    let first = strip_one_track_prefix(name);
    if first == name || first == name.trim() {
        return first;
    }
    // `1.01 - Po Lazarus` and `01-02-Eric` leave a second index. `32-20 Blues`
    // does not: the dash is followed by another digit, so it stays.
    if second_index_then_title(first) {
        let second = strip_one_track_prefix(first);
        if second != first {
            return second;
        }
    }
    first
}

/// True when `name` starts with a track number, a separator, and then a title
/// rather than another number. `01 - Po Lazarus` and `02-Eric` match.
/// `32-20 Blues` does not.
fn second_index_then_title(name: &str) -> bool {
    let name = name.trim();
    let mut chars = name.char_indices();
    let mut digits = 0usize;
    let mut end = 0usize;
    for (at, ch) in chars.by_ref() {
        if track_digit(ch).is_some() {
            digits += 1;
            end = at + ch.len_utf8();
        } else {
            break;
        }
    }
    if digits == 0 || digits > 3 {
        return false;
    }
    let rest = &name[end..];
    let trimmed_rest = rest.trim_start();
    let Some(next) = trimmed_rest.chars().next() else {
        return false;
    };
    if is_track_punct(next) {
        return trimmed_rest
            .chars()
            .skip(1)
            .find(|ch| !ch.is_whitespace())
            .is_some_and(|ch| track_digit(ch).is_none());
    }
    // `02 Temporary Secretary`: a zero-padded index may be followed by a space.
    let zero_padded = name.chars().next().and_then(track_digit) == Some(0) && digits >= 2;
    zero_padded
        && rest.chars().next().is_some_and(char::is_whitespace)
        && track_digit(next).is_none()
}

/// `21st Century Blues`: a number glued to a letter is a song title, so a
/// leading track index in front of it can still be removed.
fn number_then_letter(rest: &str) -> bool {
    let mut seen = false;
    for ch in rest.chars() {
        if track_digit(ch).is_some() {
            seen = true;
            continue;
        }
        return seen && ch.is_alphabetic();
    }
    false
}

/// After a disc number, the rest begins with a track number and then a title.
/// `01 - Po Lazarus`, `02 Temporary Secretary` and `10 - Song` match.
/// `58 Blues` and `20 Blues` do not.
fn disc_track_remainder(rest: &str) -> bool {
    let rest = rest.trim_start();
    let mut digits = 0usize;
    let mut padded = false;
    let mut end = 0usize;
    for (at, ch) in rest.char_indices() {
        if let Some(digit) = track_digit(ch) {
            if digits == 0 {
                padded = digit == 0;
            }
            digits += 1;
            end = at + ch.len_utf8();
            if digits > 2 {
                return false;
            }
        } else {
            break;
        }
    }
    if digits == 0 || digits > 2 {
        return false;
    }
    if digits == 1 {
        padded = false;
    }
    let after = rest[end..].trim_start();
    let Some(next) = after.chars().next() else {
        return padded && digits == 2;
    };
    if track_digit(next).is_some() {
        return false;
    }
    if is_track_punct(next) {
        return true;
    }
    padded && digits == 2
}

fn strip_one_track_prefix(name: &str) -> &str {
    let trimmed = name.trim();
    let mut chars = trimmed.char_indices().peekable();
    let mut opened = None;
    if let Some((_, ch)) = chars.peek().copied() {
        opened = match ch {
            '(' => Some(')'),
            '[' => Some(']'),
            '（' => Some('）'),
            '【' => Some('】'),
            _ => None,
        };
        if opened.is_some() {
            chars.next();
        }
    }
    let mut digits = 0usize;
    let mut zero_padded = false;
    let mut saw_digit = false;
    while let Some((_, ch)) = chars.peek().copied() {
        if let Some(digit) = track_digit(ch) {
            if !saw_digit {
                zero_padded = digit == 0;
                saw_digit = true;
            }
            digits += 1;
            chars.next();
        } else {
            break;
        }
    }
    if digits == 0 || digits > 3 {
        return name;
    }
    if zero_padded && digits < 2 {
        zero_padded = false;
    }
    while chars.peek().is_some_and(|(_, ch)| ch.is_whitespace()) {
        chars.next();
    }
    let Some((punct_at, punct)) = chars.peek().copied() else {
        return name;
    };
    if let Some(close) = opened {
        if punct != close {
            return name;
        }
        chars.next();
        while chars.peek().is_some_and(|(_, ch)| ch.is_whitespace()) {
            chars.next();
        }
        let rest_at = chars.peek().map(|(at, _)| *at).unwrap_or(trimmed.len());
        if rest_at >= trimmed.len() {
            return name;
        }
        return trimmed[rest_at..].trim();
    }
    if is_track_punct(punct) {
        let rest = trimmed[punct_at + punct.len_utf8()..].trim();
        if rest.is_empty() {
            return name;
        }
        // `32-20 Blues` and `8-58 Blues` start with a number, a dash, and
        // another number. That dash is part of the song title.
        // `07 - 4 Broken Hearts` and `11-21st Century Blues` are track indexes.
        if rest
            .chars()
            .next()
            .is_some_and(|ch| track_digit(ch).is_some())
        {
            let spaced = trimmed[..punct_at]
                .chars()
                .last()
                .is_some_and(char::is_whitespace);
            let disc = digits <= 2
                && matches!(punct, '.' | '．' | '-' | '－')
                && disc_track_remainder(rest);
            if !zero_padded && !spaced && !disc && !number_then_letter(rest) {
                return name;
            }
        } else if digits == 1
            && !zero_padded
            && matches!(punct, '-' | '－' | '–' | '—')
            && rest
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_lowercase())
        {
            // `3-minute Rule` is a song title, not track 3.
            return name;
        }
        return rest;
    }
    if zero_padded
        && punct_at > 0
        && trimmed[..punct_at]
            .chars()
            .last()
            .is_some_and(char::is_whitespace)
    {
        return trimmed[punct_at..].trim();
    }
    name
}

fn artist_is_numeric_index(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && name.chars().all(|c| c.is_ascii_digit())
}

/// Classical work titles use a dash before the movement. That dash is not an artist.
/// `No Doubt` is a band name: `no` counts only when a catalog number follows.
fn looks_like_work_title(name: &str) -> bool {
    let lower = name.to_lowercase();
    const WORDS: &[&str] = &[
        "sonata",
        "concerto",
        "suite",
        "symphony",
        "symphonie",
        "prelude",
        "preludes",
        "partita",
        "cantata",
        "oratorio",
        "variations",
        "quartet",
        "quintet",
        "trio",
        "fugue",
        "nocturne",
        "overture",
        "bwv",
    ];
    if WORDS.iter().any(|word| contains_word(&lower, word)) {
        return true;
    }
    lower.contains("hob.") || has_catalog_number(&lower, "op") || has_catalog_number(&lower, "no")
}

fn contains_word(haystack: &str, word: &str) -> bool {
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(word) {
        let at = start + rel;
        let before_ok = haystack[..at]
            .chars()
            .next_back()
            .is_none_or(|ch| !ch.is_alphanumeric());
        let end = at + word.len();
        let after_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|ch| !ch.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        start = end;
        if start >= haystack.len() {
            break;
        }
    }
    false
}

fn has_catalog_number(lower: &str, mark: &str) -> bool {
    let mut start = 0usize;
    while let Some(rel) = lower[start..].find(mark) {
        let at = start + rel;
        let before_ok = lower[..at]
            .chars()
            .next_back()
            .is_none_or(|ch| !ch.is_alphanumeric());
        let mut rest = &lower[at + mark.len()..];
        if let Some(stripped) = rest.strip_prefix('.') {
            rest = stripped;
        }
        let numbered = rest
            .trim_start()
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_digit());
        if before_ok && numbered {
            return true;
        }
        start = at + mark.len();
        if start >= lower.len() {
            break;
        }
    }
    false
}

/// Old imports split on the first dash, so `01 - Jenny - Struggle` became
/// artist `01` and title `Jenny - Struggle`. A numeric artist is discarded and
/// the filename is read again with the current rules.
fn repair_numeric_artist_split(track: &mut Track) -> bool {
    if !artist_is_numeric_index(&track.artist) {
        return false;
    }
    let sacd = track.path.to_string_lossy().contains("|SACD|");
    if sacd {
        track.artist.clear();
        let hint = artist_hint_from_path(&track.path);
        if !hint.is_empty() {
            track.artist = hint;
        }
        return true;
    }
    let stem = track
        .path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (parsed_artist, parsed_title) = split_artist_title(stem.trim());
    let title = if parsed_title.is_empty() {
        track.title.clone()
    } else {
        parsed_title
    };
    let artist = if !parsed_artist.is_empty() {
        parsed_artist
    } else {
        artist_hint_from_path(&track.path)
    };
    track.title = title;
    track.artist = artist;
    // The saved row may have been marked probed without the file tags being applied.
    track.tags_probed = false;
    true
}

/// Old prefix stripping treated `32-20 Blues` as track 32, leaving `20 Blues`.
/// The filename still has the song, so put that title back.
fn repair_title_cut_by_false_prefix(track: &mut Track) -> bool {
    if track.path.to_string_lossy().contains("|SACD|") {
        return false;
    }
    let Some(stem) = track
        .path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
    else {
        return false;
    };
    let song = song_title_from_filename(stem.trim());
    let saved = track.title.trim();
    if song.is_empty() || saved.is_empty() || saved == song || !song.ends_with(saved) {
        return false;
    }
    let prefix = song[..song.len() - saved.len()].trim();
    if !false_track_prefix(prefix) {
        return false;
    }
    track.title = song;
    true
}

fn false_track_prefix(prefix: &str) -> bool {
    let prefix = prefix.trim();
    let mut digits = 0usize;
    let mut rest = prefix;
    for (at, ch) in prefix.char_indices() {
        if track_digit(ch).is_some() {
            digits += 1;
            rest = &prefix[at + ch.len_utf8()..];
        } else {
            break;
        }
    }
    if digits == 0 || digits > 3 {
        return false;
    }
    let rest = rest.trim();
    let mut chars = rest.chars();
    matches!(chars.next(), Some(ch) if is_track_punct(ch)) && chars.next().is_none()
}

/// Track index written in a filename with only a space after it: `1 望春风`,
/// `10 雙雙結伴去`, `13 Cabaret`. `01 網中人` is already removed by
/// [`strip_track_prefix`]. Song titles that start with a number stay, including
/// `7 Years` and `4 Broken Hearts`. Call this for a filename, not for a tag title.
pub fn strip_filename_track_index(name: &str) -> &str {
    let trimmed = name.trim();
    let conservative = strip_track_prefix(trimmed);
    if conservative != trimmed {
        return conservative;
    }
    let Some((number, rest)) = leading_number_and_space_rest(trimmed) else {
        return conservative;
    };
    let starts_cjk = rest.chars().next().is_some_and(is_cjk);
    if starts_cjk || number >= 10 {
        rest
    } else {
        conservative
    }
}

fn leading_number_and_space_rest(name: &str) -> Option<(u32, &str)> {
    let mut end = 0usize;
    let mut digits = 0usize;
    let mut value = 0u32;
    for (at, ch) in name.char_indices() {
        let Some(digit) = track_digit(ch) else {
            break;
        };
        digits += 1;
        if digits > 3 {
            return None;
        }
        value = value * 10 + u32::from(digit);
        end = at + ch.len_utf8();
    }
    if digits == 0 || end >= name.len() {
        return None;
    }
    let rest = &name[end..];
    if !rest.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    Some((value, rest))
}

/// Saved title still equal to the filename, including a space-separated index.
fn repair_title_copied_from_filename(track: &mut Track) -> bool {
    let path = track.path.to_string_lossy();
    if path.contains("|SACD|") {
        return false;
    }
    let Some(stem) = track
        .path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
    else {
        return false;
    };
    if track.title.trim() != stem.trim() {
        return false;
    }
    let song = split_artist_title(stem.trim()).1;
    if song.is_empty() || song == track.title {
        return false;
    }
    track.title = song;
    true
}

/// Song title stored in a filename, after the track index and any artist prefix.
pub fn song_title_from_filename(file_name: &str) -> String {
    split_artist_title(file_name).1
}

fn track_digit(ch: char) -> Option<u8> {
    if ch.is_ascii_digit() {
        return Some(ch as u8 - b'0');
    }
    // Fullwidth digits, common in Chinese filenames.
    if ('０'..='９').contains(&ch) {
        return Some((ch as u32 - '０' as u32) as u8);
    }
    None
}

fn is_track_punct(ch: char) -> bool {
    matches!(
        ch,
        '.' | '．'
            | '。'
            | '、'
            | '､'
            | ','
            | '，'
            | ':'
            | '：'
            | ')'
            | ']'
            | '）'
            | '】'
            | '_'
            | '-'
            | '–'
            | '—'
            | '－'
    )
}

/// Remove a leading track number from playlist titles and artists that still
/// carry one. Titles such as `7 Years` stay unchanged. Returns true when
/// anything changed.
pub fn strip_saved_track_prefixes(library: &mut Library) -> bool {
    let mut changed = false;
    for track in &mut library.tracks {
        if repair_title_copied_from_filename(track) {
            changed = true;
        }
        let cleaned = strip_track_prefix(&track.title).to_string();
        if cleaned != track.title && !cleaned.is_empty() {
            track.title = cleaned;
            changed = true;
        }
        let artist = clean_artist_name(&track.artist);
        if artist != track.artist && !artist.is_empty() {
            track.artist = artist;
            changed = true;
        }
    }
    if changed {
        library.note_tracks_changed();
    }
    changed
}

fn os_to_string(s: Option<&OsStr>) -> String {
    s.map(|v| v.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown".into())
}

#[derive(Clone, Debug, Default)]
pub struct FolderNode {
    pub name: String,
    pub path: PathBuf,
    pub children: BTreeMap<String, FolderNode>,
    pub track_count: usize,
}

impl FolderNode {
    fn ensure_child(&mut self, name: &str, path: PathBuf) -> &mut FolderNode {
        self.children
            .entry(name.to_string())
            .or_insert_with(|| FolderNode {
                name: name.to_string(),
                path,
                children: BTreeMap::new(),
                track_count: 0,
            })
    }

    /// Children in natural numeric order (`1`…`9`…`10`, not lexicographic).
    pub fn children_natural(&self) -> Vec<&FolderNode> {
        let mut v: Vec<&FolderNode> = self.children.values().collect();
        v.sort_by(|a, b| natural_cmp(&a.name, &b.name));
        v
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub tracks: Vec<Track>,
    /// Import roots used to build relative folder trees.
    pub roots: Vec<PathBuf>,
    /// Cached folder tree — rebuilt only when the library mutates.
    #[serde(skip)]
    tree_cache: Option<Vec<FolderNode>>,
    /// Bumps when tracks are added, removed, reordered, or ratings change.
    /// Not persisted. List and folder-tree views cache against this.
    #[serde(skip)]
    generation: u64,
}

impl Library {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Drop cached views. Call after a mutation that changes what the list shows.
    /// Forget covers kept under `dir` (the cover cache, after it was
    /// emptied), so they are looked up again when next shown. Returns how
    /// many tracks were affected.
    pub fn forget_covers_under(&mut self, dir: &Path) -> usize {
        let mut changed = 0usize;
        for track in &mut self.tracks {
            if track
                .cover
                .as_ref()
                .is_some_and(|cover| cover.starts_with(dir))
            {
                track.cover = None;
                changed += 1;
            }
        }
        if changed > 0 {
            self.note_tracks_changed();
        }
        changed
    }

    pub fn note_tracks_changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.tree_cache = None;
    }

    pub fn add_files<I: IntoIterator<Item = PathBuf>>(&mut self, paths: I) -> usize {
        let mut existing: HashSet<PathBuf> = self.tracks.iter().map(|t| t.path.clone()).collect();
        let mut n = 0;
        let mut new_idxs = Vec::new();
        let mut parent_roots: HashSet<PathBuf> = HashSet::new();
        for p in paths {
            if is_iso(&p) {
                n += self.add_iso_inner(&p, &mut existing, &mut new_idxs, &mut parent_roots);
                continue;
            }
            if !is_audio(&p) || existing.contains(&p) {
                continue;
            }
            if let Some(parent) = p.parent() {
                parent_roots.insert(parent.to_path_buf());
            }
            existing.insert(p.clone());
            self.tracks.push(Track::from_path(p));
            new_idxs.push(self.tracks.len() - 1);
            n += 1;
        }
        for r in parent_roots {
            self.ensure_root(r);
        }
        self.assign_covers_fast(&new_idxs);
        self.sort_tracks();
        if n > 0 {
            self.note_tracks_changed();
        }
        n
    }

    pub fn add_folder(&mut self, root: &Path) -> usize {
        self.ensure_root(root.to_path_buf());
        let mut existing: HashSet<PathBuf> = self.tracks.iter().map(|t| t.path.clone()).collect();
        let mut n = 0;
        let start = self.tracks.len();
        let mut new_idxs = Vec::new();
        let mut parent_roots: HashSet<PathBuf> = HashSet::new();
        for entry in WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.into_path();
            if is_iso(&p) {
                n += self.add_iso_inner(&p, &mut existing, &mut new_idxs, &mut parent_roots);
                continue;
            }
            if !is_audio(&p) || existing.contains(&p) {
                continue;
            }
            existing.insert(p.clone());
            self.tracks.push(Track::from_path(p));
            new_idxs.push(self.tracks.len() - 1);
            n += 1;
        }
        for r in parent_roots {
            self.ensure_root(r);
        }
        let _ = start;
        // Import: only fast sidecar filenames — no embedded probe (that was the bottleneck).
        self.assign_covers_fast(&new_idxs);
        self.sort_tracks();
        self.note_tracks_changed();
        n
    }

    /// Rescan one library folder. New audio files are added, tracks whose files
    /// are gone are removed, and title, artist and album are read again with the
    /// current filename rules. Ratings stay. `None` means the folder could not
    /// be read, and the library is left unchanged.
    pub fn refresh_folder(&mut self, folder: &Path) -> Option<FolderRefresh> {
        let found = collect_folder_media(folder)?;
        let mut expected: HashSet<PathBuf> = HashSet::new();
        let mut unread_iso: HashSet<PathBuf> = HashSet::new();
        let mut sacd_info: Vec<(PathBuf, crate::engine::dsd::SacdTrackInfo)> = Vec::new();
        for path in &found {
            if is_iso(path) {
                match dsd::list_sacd_tracks(path) {
                    Ok(tracks) => {
                        for track in tracks {
                            let virtual_path =
                                dsd::encode_sacd_path(path, track.area_slot, track.track);
                            expected.insert(virtual_path.clone());
                            sacd_info.push((virtual_path, track));
                        }
                    }
                    Err(_) => {
                        unread_iso.insert(path.clone());
                    }
                }
            } else {
                expected.insert(path.clone());
            }
        }

        let before = self.tracks.len();
        self.tracks.retain(|track| {
            if !track_in_folder(track, folder) {
                return true;
            }
            if expected.iter().any(|path| paths_equal(path, &track.path)) {
                return true;
            }
            // An ISO that failed to open keeps the tracks already in the library.
            dsd::parse_sacd_path(&track.path)
                .is_some_and(|(iso, _, _)| unread_iso.iter().any(|kept| paths_equal(kept, &iso)))
        });
        let removed = before - self.tracks.len();

        let mut existing: HashSet<PathBuf> = self.tracks.iter().map(|t| t.path.clone()).collect();
        let mut added = 0usize;
        let mut new_idxs = Vec::new();
        let mut parent_roots: HashSet<PathBuf> = HashSet::new();
        for path in &found {
            if is_iso(path) {
                if unread_iso.iter().any(|kept| paths_equal(kept, path)) {
                    continue;
                }
                added += self.add_iso_inner(path, &mut existing, &mut new_idxs, &mut parent_roots);
            } else if !existing.iter().any(|have| paths_equal(have, path)) {
                if let Some(parent) = path.parent() {
                    parent_roots.insert(parent.to_path_buf());
                }
                existing.insert(path.clone());
                self.tracks.push(Track::from_path(path.clone()));
                new_idxs.push(self.tracks.len() - 1);
                added += 1;
            }
        }
        for root in parent_roots {
            self.ensure_root(root);
        }

        let mut updated = 0usize;
        for track in &mut self.tracks {
            if !track_in_folder(track, folder) {
                continue;
            }
            if let Some((_, info)) = sacd_info
                .iter()
                .find(|(path, _)| paths_equal(path, &track.path))
            {
                let changed = track.title != info.title
                    || track.artist != info.artist
                    || track.album != info.album;
                track.title = info.title.clone();
                track.artist = info.artist.clone();
                track.album = info.album.clone();
                track.duration_secs = info.duration_secs;
                track.channels = info.channels;
                updated += usize::from(changed);
                continue;
            }
            if track.path.to_string_lossy().contains("|SACD|") {
                continue;
            }
            let fresh = Track::from_path(track.path.clone());
            let changed = track.title != fresh.title
                || track.artist != fresh.artist
                || track.album != fresh.album
                || track.tags_probed;
            track.title = fresh.title;
            track.artist = fresh.artist;
            track.album = fresh.album;
            track.folder = fresh.folder;
            // Read the file tags again. A rating stays with the track.
            track.tags_probed = false;
            updated += usize::from(changed);
        }

        let under: Vec<usize> = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| track_in_folder(track, folder))
            .map(|(idx, _)| idx)
            .collect();
        for &idx in &under {
            if self.tracks[idx]
                .cover
                .as_ref()
                .is_some_and(|cover| !cover.is_file())
            {
                self.tracks[idx].cover = None;
            }
        }
        self.assign_covers_fast(&under);
        let folder_owned = folder.to_path_buf();
        let _ = fill_missing_artists_where(self, |track| track_in_folder(track, &folder_owned));
        crate::album_meta::apply_sidecar_under(self, folder);
        self.sort_tracks();
        if added > 0 || removed > 0 || updated > 0 {
            self.note_tracks_changed();
        }
        Some(FolderRefresh {
            added,
            removed,
            updated,
        })
    }

    /// Merge a restored/imported catalog: add tracks and import roots that are
    /// not already present. Existing metadata (ratings, cached covers, tags)
    /// wins; the file on disk is never rescanned. Returns `(tracks, roots)`.
    pub fn merge_imported(&mut self, other: Library) -> (usize, usize) {
        fn key(path: &Path) -> String {
            let s = path.to_string_lossy();
            if cfg!(windows) {
                s.replace('/', "\\").to_lowercase()
            } else {
                s.into_owned()
            }
        }
        let mut seen: HashSet<String> = self.tracks.iter().map(|t| key(&t.path)).collect();
        let mut added_tracks = 0usize;
        for track in other.tracks {
            if seen.insert(key(&track.path)) {
                self.tracks.push(track);
                added_tracks += 1;
            }
        }
        let mut added_roots = 0usize;
        for root in other.roots {
            let covered = self
                .roots
                .iter()
                .any(|r| paths_equal(r, &root) || is_subpath(&root, r));
            if !covered {
                self.ensure_root(root);
                added_roots += 1;
            }
        }
        if added_tracks > 0 {
            self.sort_tracks();
        }
        if added_tracks > 0 || added_roots > 0 {
            self.note_tracks_changed();
        }
        (added_tracks, added_roots)
    }

    fn add_iso_inner(
        &mut self,
        iso: &Path,
        existing: &mut HashSet<PathBuf>,
        new_idxs: &mut Vec<usize>,
        parent_roots: &mut HashSet<PathBuf>,
    ) -> usize {
        let Ok(tracks) = dsd::list_sacd_tracks(iso) else {
            eprintln!("skip non-SACD or unreadable ISO: {}", iso.display());
            return 0;
        };
        if let Some(parent) = iso.parent() {
            parent_roots.insert(parent.to_path_buf());
        }
        let folder = iso.to_string_lossy().into_owned();
        let mut n = 0;
        for t in tracks {
            let path = dsd::encode_sacd_path(iso, t.area_slot, t.track);
            if existing.contains(&path) {
                continue;
            }
            existing.insert(path.clone());
            self.tracks.push(Track {
                path,
                title: t.title,
                artist: t.artist,
                album: t.album,
                genre: "SACD".into(),
                folder: folder.clone(),
                cover: None,
                rating: 0,
                duration_secs: t.duration_secs,
                sample_rate_hz: 0,
                channels: t.channels,
                bit_depth: 1,
                rg_track_gain_db: None,
                rg_album_gain_db: None,
                rg_track_peak: None,
                rg_album_peak: None,
                rg_probed: true,
                tags_probed: true,
            });
            new_idxs.push(self.tracks.len() - 1);
            n += 1;
        }
        n
    }

    /// Fast cover assign: known sidecar names only (`cover.jpg` etc.), once per folder.
    fn assign_covers_fast(&mut self, idxs: &[usize]) {
        let mut folder_cover: BTreeMap<String, Option<PathBuf>> = BTreeMap::new();
        for &i in idxs {
            let folder = self.tracks[i].folder.clone();
            if folder_cover.contains_key(&folder) {
                continue;
            }
            let cover = cover::find_sidecar_fast(Path::new(&folder));
            folder_cover.insert(folder, cover);
        }
        for &i in idxs {
            let folder = self.tracks[i].folder.clone();
            if let Some(c) = folder_cover.get(&folder).cloned().flatten() {
                self.tracks[i].cover = Some(c);
            }
        }
    }

    /// Re-scan folders for sidecar covers (`Cover.jpg` etc.) on tracks that still lack art.
    /// Safe to call after restoring a persisted library (covers may have been added later).
    pub fn refresh_missing_sidecar_covers(&mut self) -> usize {
        let idxs: Vec<usize> = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.cover.as_ref().map(|p| !p.is_file()).unwrap_or(true))
            .map(|(i, _)| i)
            .collect();
        for &i in &idxs {
            if self.tracks[i]
                .cover
                .as_ref()
                .map(|p| !p.is_file())
                .unwrap_or(false)
            {
                self.tracks[i].cover = None;
            }
        }
        self.assign_covers_fast(&idxs);
        // Parent-folder fallback for multi-disc layouts (Cover.jpg in album root).
        let mut folder_cover: BTreeMap<String, Option<PathBuf>> = BTreeMap::new();
        let mut gained = 0usize;
        for &i in &idxs {
            let had = self.tracks[i].cover.is_some();
            if !had {
                let folder = self.tracks[i].folder.clone();
                if !folder_cover.contains_key(&folder) {
                    let cover = cover::find_sidecar(Path::new(&folder));
                    folder_cover.insert(folder.clone(), cover);
                }
                if let Some(c) = folder_cover.get(&folder).cloned().flatten() {
                    self.tracks[i].cover = Some(c);
                }
            }
            if self.tracks[i].cover.is_some() {
                gained += 1;
            }
        }
        gained
    }

    /// Cache a lazily resolved cover onto all tracks in the same folder.
    /// Apply what a background check found to the catalog as it is now.
    /// The check worked on a copy taken earlier; tracks added since then are
    /// kept, and a cover or name the user changed meanwhile is not put back.
    /// Returns `(tracks removed, tracks updated)`.
    pub fn apply_scan(&mut self, changes: &ScanChanges) -> (usize, usize) {
        use std::collections::{HashMap, HashSet};
        if changes.is_empty() {
            return (0, 0);
        }
        let missing: HashSet<&Path> = changes.missing.iter().map(PathBuf::as_path).collect();
        let before = self.tracks.len();
        if !missing.is_empty() {
            self.tracks
                .retain(|track| !missing.contains(track.path.as_path()));
        }
        let removed = before - self.tracks.len();

        let covers: HashMap<&Path, &CoverChange> = changes
            .covers
            .iter()
            .map(|change| (change.track.as_path(), change))
            .collect();
        let names: HashMap<&Path, &NameChange> = changes
            .names
            .iter()
            .map(|change| (change.track.as_path(), change))
            .collect();
        let mut updated = 0usize;
        for track in &mut self.tracks {
            let mut touched = false;
            if let Some(change) = covers.get(track.path.as_path()) {
                if track.cover == change.before && track.cover != change.after {
                    track.cover = change.after.clone();
                    touched = true;
                }
            }
            if let Some(change) = names.get(track.path.as_path()) {
                let [title, artist, album] = &change.before;
                if track.title == *title && track.artist == *artist && track.album == *album {
                    let [title, artist, album] = &change.after;
                    track.title = title.clone();
                    track.artist = artist.clone();
                    track.album = album.clone();
                    touched = true;
                }
            }
            updated += usize::from(touched);
        }
        if removed > 0 || updated > 0 {
            self.note_tracks_changed();
        }
        (removed, updated)
    }

    pub fn set_folder_cover(&mut self, folder: &str, cover: PathBuf) {
        for t in &mut self.tracks {
            if t.folder == folder {
                t.cover = Some(cover.clone());
            }
        }
    }

    fn ensure_root(&mut self, root: PathBuf) {
        // Avoid canonicalize during bulk import (can be slow on network / large trees).
        if self.roots.iter().any(|r| paths_equal(r, &root)) {
            return;
        }
        // Drop roots that are children of the new root
        self.roots
            .retain(|r| !is_subpath(r, &root) || paths_equal(r, &root));
        // Skip if new root is under an existing root
        if self.roots.iter().any(|r| is_subpath(&root, r)) {
            return;
        }
        self.roots.push(root);
        self.roots.sort();
    }

    /// Re-apply natural order (also used after restoring a persisted library).
    /// Already-ordered libraries are left untouched so startup does not reshuffle.
    pub fn sort_tracks(&mut self) {
        if self.tracks.is_sorted_by(|a, b| track_ord(a, b).is_le()) {
            return;
        }
        self.tracks.sort_by(track_ord);
        self.note_tracks_changed();
    }

    /// `blobs` is `search_text` for each track, already lowercased.
    /// Passing it avoids building that string again for every track.
    pub fn filtered_with(
        &self,
        query: &str,
        folder_filter: Option<&Path>,
        favorites_only: bool,
        blobs: Option<&[String]>,
    ) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        // Albums that contain at least one starred track (for favorites view).
        let fav_albums: HashSet<String> = if favorites_only {
            self.tracks
                .iter()
                .filter(|t| t.rating >= 1)
                .map(|t| t.album_key())
                .collect()
        } else {
            HashSet::new()
        };
        self.tracks
            .iter()
            .enumerate()
            .filter(|(i, t)| {
                if favorites_only && t.rating < 1 && !fav_albums.contains(&t.album_key()) {
                    return false;
                }
                if let Some(folder) = folder_filter {
                    let tp = Path::new(&t.folder);
                    if !paths_equal(tp, folder) && !is_subpath(tp, folder) {
                        return false;
                    }
                }
                if q.is_empty() {
                    true
                } else if let Some(blobs) = blobs {
                    blobs.get(*i).is_some_and(|blob| blob.contains(&q))
                } else {
                    search_text(t).contains(&q)
                }
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Set rating for every track sharing the same album key as `idx`.
    pub fn set_album_rating(&mut self, idx: usize, stars: u8) -> usize {
        let Some(key) = self.tracks.get(idx).map(|t| t.album_key()) else {
            return 0;
        };
        let stars = stars.min(5);
        let mut n = 0;
        for t in &mut self.tracks {
            if t.album_key() == key {
                t.rating = stars;
                n += 1;
            }
        }
        if n > 0 {
            self.note_tracks_changed();
        }
        n
    }

    /// Folder tree under import roots (cached across frames).
    pub fn folder_tree(&mut self) -> &Vec<FolderNode> {
        if self.tree_cache.is_none() {
            self.tree_cache = Some(self.build_folder_tree());
        }
        self.tree_cache.as_ref().unwrap()
    }

    fn build_folder_tree(&self) -> Vec<FolderNode> {
        let mut roots_out: Vec<FolderNode> = self
            .roots
            .iter()
            .map(|r| FolderNode {
                name: r
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| r.to_string_lossy().into_owned()),
                path: r.clone(),
                children: BTreeMap::new(),
                track_count: 0,
            })
            .collect();

        for track in &self.tracks {
            let folder = PathBuf::from(&track.folder);
            let root_idx = self
                .roots
                .iter()
                .position(|r| paths_equal(r, &folder) || is_subpath(&folder, r));

            if let Some(ri) = root_idx {
                let root = &self.roots[ri];
                let rel = relative_components(&folder, root);
                let node = &mut roots_out[ri];
                node.track_count += 1;
                let mut cur = node;
                let mut acc = root.clone();
                for comp in rel {
                    acc = acc.join(&comp);
                    cur = cur.ensure_child(&comp, acc.clone());
                    cur.track_count += 1;
                }
            } else {
                let name = folder
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| folder.to_string_lossy().into_owned());
                if let Some(existing) = roots_out.iter_mut().find(|n| paths_equal(&n.path, &folder))
                {
                    existing.track_count += 1;
                } else {
                    roots_out.push(FolderNode {
                        name,
                        path: folder,
                        children: BTreeMap::new(),
                        track_count: 1,
                    });
                }
            }
        }

        roots_out.retain(|n| n.track_count > 0 || !n.children.is_empty());
        roots_out.sort_by(|a, b| natural_cmp(&a.name, &b.name));
        roots_out
    }
}

pub(crate) fn is_audio_path(path: &Path) -> bool {
    is_audio(path)
}

fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXT.iter().any(|x| x.eq_ignore_ascii_case(e)))
        .unwrap_or(false)
}

fn is_iso(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| ISO_EXT.iter().any(|x| x.eq_ignore_ascii_case(e)))
        .unwrap_or(false)
}

/// Counts from [`Library::refresh_folder`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FolderRefresh {
    pub added: usize,
    pub removed: usize,
    pub updated: usize,
}

fn collect_folder_media(folder: &Path) -> Option<Vec<PathBuf>> {
    if folder.is_file() && is_iso(folder) {
        return Some(vec![folder.to_path_buf()]);
    }
    if !folder.is_dir() {
        return None;
    }
    let mut found = Vec::new();
    for entry in WalkDir::new(folder)
        .follow_links(false)
        .into_iter()
        .filter_map(|entry| entry.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.into_path();
        if is_audio(&path) || is_iso(&path) {
            found.push(path);
        }
    }
    Some(found)
}

fn track_in_folder(track: &Track, folder: &Path) -> bool {
    path_under_folder(Path::new(&track.folder), folder) || path_under_folder(&track.path, folder)
}

fn path_under_folder(path: &Path, folder: &Path) -> bool {
    let norm = |path: &Path| {
        let mut text = path.to_string_lossy().replace('/', "\\");
        if cfg!(windows) {
            text = text.to_lowercase();
        }
        while text.ends_with('\\') {
            text.pop();
        }
        text
    };
    let path = norm(path);
    let folder = norm(folder);
    path == folder
        || path.starts_with(&(folder.clone() + "\\"))
        || path.starts_with(&(folder + "|"))
}

/// Fast path equality — string only, never touches the filesystem.
/// (`canonicalize` per call made every UI frame freeze on large libraries.)
fn paths_equal(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let a = a.to_string_lossy();
    let b = b.to_string_lossy();
    if a == b {
        return true;
    }
    // Windows paths are case-insensitive; also normalize slash style lightly.
    let norm = |s: &str| s.replace('/', "\\").to_lowercase();
    if cfg!(windows) {
        norm(&a) == norm(&b)
    } else {
        false
    }
}

/// True when `child` is `parent` or a folder inside it.
pub fn folder_contains(child: &Path, parent: &Path) -> bool {
    paths_equal(child, parent) || is_subpath(child, parent)
}

fn is_subpath(child: &Path, parent: &Path) -> bool {
    let child_s = child.to_string_lossy();
    let parent_s = parent.to_string_lossy();
    if child_s == parent_s {
        return true;
    }
    let prefix = if parent_s.ends_with(['/', '\\']) {
        parent_s.to_string()
    } else {
        format!("{parent_s}{}", std::path::MAIN_SEPARATOR)
    };
    child_s.starts_with(&prefix) || child_s.to_lowercase().starts_with(&prefix.to_lowercase())
}

/// Lowercased `title artist album folder`, same text the playlist search has always used.
pub fn search_text(track: &Track) -> String {
    format!(
        "{} {} {} {}",
        track.title, track.artist, track.album, track.folder
    )
    .to_lowercase()
}

fn track_ord(a: &Track, b: &Track) -> std::cmp::Ordering {
    natural_cmp(&a.folder, &b.folder)
        // ISO tracks carry real titles, so sorting by title would be
        // alphabetical. Order them by (area, track number) instead, which also
        // keeps the stereo area ahead of the multichannel one.
        .then_with(|| match (sacd_pos(&a.path), sacd_pos(&b.path)) {
            (Some(x), Some(y)) => x.cmp(&y),
            _ => std::cmp::Ordering::Equal,
        })
        // Within a folder, keep the album's filename track order. Embedded
        // tags are applied later asynchronously; sorting by artist/title would
        // scramble a compilation or an album whose titles are arbitrary.
        .then_with(|| {
            let af = a.path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let bf = b.path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            natural_cmp(af, bf)
        })
        .then_with(|| natural_cmp(&a.artist, &b.artist))
        .then_with(|| natural_cmp(&a.title, &b.title))
        .then_with(|| a.path.cmp(&b.path))
}

/// `(area_slot, track)` for a `…iso|SACD|area|track` encoded path.
fn sacd_pos(path: &std::path::Path) -> Option<(u8, u8)> {
    let s = path.to_string_lossy();
    let (_, tail) = s.split_once("|SACD|")?;
    let mut it = tail.split('|');
    let area = it.next()?.parse().ok()?;
    let track = it.next()?.parse().ok()?;
    Some((area, track))
}

/// Natural order: `"track2"` < `"track10"`, not lexicographic `"track10"` < `"track2"`.
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let mut a_chars = a.chars().peekable();
    let mut b_chars = b.chars().peekable();
    loop {
        match (a_chars.peek().copied(), b_chars.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(ac), Some(bc)) if ac.is_ascii_digit() && bc.is_ascii_digit() => {
                // Consume full digit runs and compare as integers (leading zeros ignored for value).
                let mut anum: u64 = 0;
                let mut alen: usize = 0;
                while let Some(c) = a_chars.peek().copied() {
                    if !c.is_ascii_digit() {
                        break;
                    }
                    anum = anum
                        .saturating_mul(10)
                        .saturating_add((c as u8 - b'0') as u64);
                    alen += 1;
                    a_chars.next();
                }
                let mut bnum: u64 = 0;
                let mut blen: usize = 0;
                while let Some(c) = b_chars.peek().copied() {
                    if !c.is_ascii_digit() {
                        break;
                    }
                    bnum = bnum
                        .saturating_mul(10)
                        .saturating_add((c as u8 - b'0') as u64);
                    blen += 1;
                    b_chars.next();
                }
                match anum.cmp(&bnum) {
                    std::cmp::Ordering::Equal => {
                        // Same value: shorter digit run (fewer leading zeros) first.
                        match alen.cmp(&blen) {
                            std::cmp::Ordering::Equal => {}
                            o => return o,
                        }
                    }
                    o => return o,
                }
            }
            (Some(ac), Some(bc)) => {
                let ao = ac.to_lowercase().cmp(bc.to_lowercase());
                a_chars.next();
                b_chars.next();
                if ao != std::cmp::Ordering::Equal {
                    return ao;
                }
            }
        }
    }
}

fn relative_components(folder: &Path, root: &Path) -> Vec<String> {
    let folder_s = folder.to_string_lossy();
    let root_s = root.to_string_lossy();
    if folder_s == root_s {
        return Vec::new();
    }
    let rest = if let Ok(r) = folder.strip_prefix(root) {
        r.to_path_buf()
    } else {
        // fallback string strip
        let prefix = if root_s.ends_with(['/', '\\']) {
            root_s.to_string()
        } else {
            format!("{root_s}{}", std::path::MAIN_SEPARATOR)
        };
        let s = folder_s
            .strip_prefix(&prefix)
            .or_else(|| {
                folder_s
                    .to_lowercase()
                    .strip_prefix(&prefix.to_lowercase())
                    .map(|_| &folder_s[prefix.len()..])
            })
            .unwrap_or("");
        PathBuf::from(s)
    };
    rest.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

/// The difference between a catalog and a checked copy of it, keyed by track
/// path so it can be applied to a catalog that has changed in the meantime.
#[derive(Debug, Default)]
pub struct ScanChanges {
    /// Tracks whose files are gone.
    pub missing: Vec<PathBuf>,
    pub covers: Vec<CoverChange>,
    pub names: Vec<NameChange>,
}

#[derive(Debug)]
pub struct CoverChange {
    pub track: PathBuf,
    pub before: Option<PathBuf>,
    pub after: Option<PathBuf>,
}

/// Title, artist and album, in that order.
#[derive(Debug)]
pub struct NameChange {
    pub track: PathBuf,
    pub before: [String; 3],
    pub after: [String; 3],
}

impl ScanChanges {
    /// What turned `before` into `after`. `after` must be `before` with
    /// tracks removed and fields updated, as the startup check produces.
    pub fn between(before: &Library, after: &Library) -> Self {
        let checked: std::collections::HashMap<&Path, &Track> = after
            .tracks
            .iter()
            .map(|track| (track.path.as_path(), track))
            .collect();
        let mut changes = Self::default();
        for old in &before.tracks {
            let Some(new) = checked.get(old.path.as_path()) else {
                changes.missing.push(old.path.clone());
                continue;
            };
            if old.cover != new.cover {
                changes.covers.push(CoverChange {
                    track: old.path.clone(),
                    before: old.cover.clone(),
                    after: new.cover.clone(),
                });
            }
            if old.title != new.title || old.artist != new.artist || old.album != new.album {
                changes.names.push(NameChange {
                    track: old.path.clone(),
                    before: [old.title.clone(), old.artist.clone(), old.album.clone()],
                    after: [new.title.clone(), new.artist.clone(), new.album.clone()],
                });
            }
        }
        changes
    }

    pub fn is_empty(&self) -> bool {
        self.missing.is_empty() && self.covers.is_empty() && self.names.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_background_check_does_not_undo_what_happened_while_it_ran() {
        let mut lib = Library::default();
        for title in ["gone", "keeps", "gets cover", "gets names", "edited"] {
            lib.tracks.push(named("D:/a", title, "", "a"));
        }
        // The check works on a copy ...
        let before = lib.clone();
        let mut checked = lib.clone();
        checked.tracks.remove(0);
        checked.tracks[1].cover = Some(PathBuf::from("D:/a/cover.jpg"));
        checked.tracks[2].artist = "From sidecar".into();
        checked.tracks[2].album = "Album".into();
        checked.tracks[3].title = "Sidecar title".into();
        let changes = ScanChanges::between(&before, &checked);
        assert_eq!(changes.missing, [PathBuf::from("D:/a/gone.flac")]);
        assert_eq!((changes.covers.len(), changes.names.len()), (1, 2));

        // ... while the user imports a folder, rates a track and renames one.
        lib.tracks
            .push(named("D:/new", "imported meanwhile", "x", "y"));
        lib.tracks[1].rating = 5;
        lib.tracks[4].title = "My own title".into();
        let generation = lib.generation();

        assert_eq!(lib.apply_scan(&changes), (1, 2));
        assert_ne!(lib.generation(), generation);
        let titles: Vec<&str> = lib.tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "keeps",
                "gets cover",
                "gets names",
                "My own title",
                "imported meanwhile"
            ]
        );
        assert_eq!(lib.tracks[0].rating, 5);
        assert_eq!(lib.tracks[1].cover, Some(PathBuf::from("D:/a/cover.jpg")));
        assert_eq!(lib.tracks[2].artist, "From sidecar");
        assert_eq!(lib.tracks[2].album, "Album");

        // Nothing found: nothing touched, not even the generation counter.
        let generation = lib.generation();
        let same = lib.clone();
        assert_eq!(lib.apply_scan(&ScanChanges::between(&same, &same)), (0, 0));
        assert_eq!(lib.generation(), generation);
    }

    fn named(folder: &str, title: &str, artist: &str, album: &str) -> Track {
        let mut track = Track::from_path(PathBuf::from(format!("{folder}/{title}.flac")));
        track.folder = folder.to_string();
        track.title = title.to_string();
        track.artist = artist.to_string();
        track.album = album.to_string();
        track
    }

    #[test]
    fn search_text_spans_artist_and_album() {
        let track = named("D:/a", "Come Together", "The Beatles", "Abbey Road");
        assert!(search_text(&track).contains("beatles abbey"));
    }

    #[test]
    fn filtered_with_uses_cached_blob() {
        let mut lib = Library::default();
        lib.tracks
            .push(named("D:/a", "Come Together", "The Beatles", "Abbey Road"));
        lib.tracks.push(named("D:/b", "Other", "Someone", "Else"));
        let blobs: Vec<String> = lib.tracks.iter().map(search_text).collect();
        let hit = lib.filtered_with("BEATLES", None, false, Some(&blobs));
        assert_eq!(hit, vec![0]);
        assert!(lib
            .filtered_with("no-such-track", None, false, Some(&blobs))
            .is_empty());
    }

    #[test]
    fn sort_leaves_an_ordered_library_alone() {
        let mut lib = Library::default();
        lib.tracks.push(named("D:/a", "Track 10", "X", "Y"));
        lib.tracks.push(named("D:/a", "Track 2", "X", "Y"));
        lib.sort_tracks();
        assert_eq!(lib.tracks[0].title, "Track 2");
        let gen = lib.generation();
        lib.sort_tracks();
        assert_eq!(lib.generation(), gen);
        assert_eq!(lib.tracks[0].title, "Track 2");
        assert_eq!(lib.tracks[1].title, "Track 10");
    }

    #[test]
    fn sacd_pos_keeps_numeric_track_order() {
        use std::path::Path;
        assert_eq!(sacd_pos(Path::new("X.iso|SACD|0|2")), Some((0, 2)));
        assert_eq!(sacd_pos(Path::new("X.iso|SACD|0|10")), Some((0, 10)));
        assert_eq!(sacd_pos(Path::new("X.iso|SACD|1|3")), Some((1, 3)));
        assert_eq!(sacd_pos(Path::new("song.flac")), None);
        // Track 10 must sort after track 2, and stereo before multichannel.
        assert!(sacd_pos(Path::new("X.iso|SACD|0|2")) < sacd_pos(Path::new("X.iso|SACD|0|10")));
        assert!(sacd_pos(Path::new("X.iso|SACD|0|10")) < sacd_pos(Path::new("X.iso|SACD|1|1")));
    }

    #[test]
    fn folder_parent_supplies_artist_when_filename_has_none() {
        let track = Track::from_path(PathBuf::from(
            "Z:/无损音乐/华语/邓丽君/邓丽君极品之选2(环球SACD天碟) dsf/01 - 小城故事.dff",
        ));
        assert_eq!(track.title, "小城故事");
        assert_eq!(track.artist, "邓丽君");
    }

    #[test]
    fn filename_artist_beats_folder_hint() {
        let track = Track::from_path(PathBuf::from("D:/Music/邓丽君/John Mayer - Wildfire.flac"));
        assert_eq!(track.artist, "John Mayer");
        assert_eq!(track.title, "Wildfire");
    }

    #[test]
    fn category_folder_is_not_treated_as_artist() {
        assert_eq!(
            artist_hint_from_path(Path::new("D:/无损音乐/华语/01 - 小城故事.flac")),
            ""
        );
        assert_eq!(
            folder_album_guess(Path::new("D:/Music/邓丽君/Abbey")),
            ("邓丽君".into(), "Abbey".into())
        );
    }

    #[test]
    fn folder_index_is_not_kept_in_the_artist() {
        let dotted = Track::from_path(PathBuf::from("D:/Music/01.邓丽君/小城故事.flac"));
        assert_eq!(dotted.artist, "邓丽君");
        let dashed = Track::from_path(PathBuf::from("D:/Music/02-周杰伦/晴天.flac"));
        assert_eq!(dashed.artist, "周杰伦");
        let album = Track::from_path(PathBuf::from(
            "D:/Music/01. 邓丽君 - 淡淡幽情/01 - 小城故事.flac",
        ));
        assert_eq!(album.artist, "邓丽君");
        let parent = Track::from_path(PathBuf::from(
            "D:/Music/02-周杰伦/叶惠美 (SACD)/01 - 晴天.flac",
        ));
        assert_eq!(parent.artist, "周杰伦");
        // A name that only starts with a number is not an index.
        assert_eq!(strip_track_prefix("2 Unlimited"), "2 Unlimited");
        let kept = Track::from_path(PathBuf::from("D:/Music/50 Cent/In Da Club.flac"));
        assert_eq!(kept.artist, "50 Cent");
    }

    #[test]
    fn saved_artist_drops_the_same_index_as_the_title() {
        let mut lib = Library::default();
        lib.tracks
            .push(named("D:/a", "01.小城故事", "01.邓丽君", "Album"));
        lib.tracks.push(named("D:/a", "晴天", "02-周杰伦", "Album"));
        lib.tracks
            .push(named("D:/a", "Get Ready", "2 Unlimited", "Album"));
        assert!(strip_saved_track_prefixes(&mut lib));
        assert_eq!(lib.tracks[0].title, "小城故事");
        assert_eq!(lib.tracks[0].artist, "邓丽君");
        assert_eq!(lib.tracks[1].artist, "周杰伦");
        assert_eq!(lib.tracks[2].artist, "2 Unlimited");
    }

    #[test]
    fn title_parentheses_and_dash_name_the_artist() {
        let paren = Track::from_path(PathBuf::from("D:/Music/06. 滚石30周年/HERO（林忆莲）.flac"));
        assert_eq!(paren.artist, "林忆莲");
        assert_eq!(paren.title, "HERO");
        let several = Track::from_path(PathBuf::from(
            "D:/Music/06. 滚石30周年/I SWEAR（林忆莲 齐豫 刘美君）.flac",
        ));
        assert_eq!(several.artist, "林忆莲 齐豫 刘美君");
        assert_eq!(several.title, "I SWEAR");
        let dashed = Track::from_path(PathBuf::from("D:/Music/Album/HERO-林忆莲.flac"));
        assert_eq!(dashed.artist, "林忆莲");
        assert_eq!(dashed.title, "HERO");
        let leading = Track::from_path(PathBuf::from("D:/Music/Album/林忆莲-HERO.flac"));
        assert_eq!(leading.artist, "林忆莲");
        assert_eq!(leading.title, "HERO");
        assert_eq!(artist_from_title("LEMON TREE（Live）"), None);
        let trailing_square = Track::from_path(PathBuf::from(
            "D:/Music/Album/Turtle Rock [Bela Fleck].flac",
        ));
        assert_eq!(trailing_square.artist, "Bela Fleck");
        assert_eq!(trailing_square.title, "Turtle Rock");
        assert_eq!(clean_artist_label("（林忆莲）"), "林忆莲");
        assert_eq!(clean_artist_label("(Bela Fleck)"), "Bela Fleck");
        assert_eq!(clean_artist_label("[Bela Fleck]"), "Bela Fleck");
        assert_eq!(clean_artist_label("SACD-S(01-26)"), "SACD-S(01-26)");

        let mut lib = Library::default();
        let mut saved = named(
            "D:/Music/06. 滚石30周年",
            "Tears 齐豫",
            "齐豫",
            "06. 滚石30周年",
        );
        saved.path = PathBuf::from("D:/Music/06. 滚石30周年/Tears（齐豫）.flac");
        lib.tracks.push(saved);
        lib.tracks
            .push(named("D:/a", "Wildfire", "John Mayer", "Album"));
        assert!(fill_missing_artists(&mut lib));
        assert_eq!(lib.tracks[0].artist, "齐豫");
        assert_eq!(lib.tracks[0].title, "Tears");
        assert_eq!(lib.tracks[1].artist, "John Mayer");

        let mut wrapped = Library::default();
        let mut still_bracketed = named(
            "D:/Music/06. 滚石30周年",
            "HERO（林忆莲）",
            "（林忆莲）",
            "06. 滚石30周年",
        );
        still_bracketed.path = PathBuf::from("D:/Music/06. 滚石30周年/HERO（林忆莲）.flac");
        wrapped.tracks.push(still_bracketed);
        let mut folder_like = named("D:/Music/Album", "Song", "SACD-S(01-26)", "Album");
        folder_like.path = PathBuf::from("D:/Music/Album/Song.flac");
        wrapped.tracks.push(folder_like);
        assert!(fill_missing_artists(&mut wrapped));
        assert_eq!(wrapped.tracks[0].artist, "林忆莲");
        assert_eq!(wrapped.tracks[0].title, "HERO");
        assert_eq!(wrapped.tracks[1].artist, "SACD-S(01-26)");
    }

    #[test]
    fn square_brackets_in_the_title_name_the_artist() {
        let track = Track::from_path(PathBuf::from(
            "D:/Music/10. 刘汉盛榜单100/[Bela Fleck & The Flecktones] Turtle Rock.flac",
        ));
        assert_eq!(track.artist, "Bela Fleck & The Flecktones");
        assert_eq!(track.title, "Turtle Rock");
        let wide = Track::from_path(PathBuf::from("D:/Music/Album/【林忆莲】HERO.flac"));
        assert_eq!(wide.artist, "林忆莲");
        assert_eq!(wide.title, "HERO");
        let hyphen = Track::from_path(PathBuf::from(
            "D:/Music/Album/(01) [Bill Berry and His Ellington All-Stars] Take the 'A' Train.wav",
        ));
        assert_eq!(hyphen.artist, "Bill Berry and His Ellington All-Stars");
        assert_eq!(hyphen.title, "Take the 'A' Train");
        let mut lib = Library::default();
        let mut saved = named(
            "D:/Music/10. 刘汉盛榜单100",
            "[Bela Fleck & The Flecktones] Michelle",
            "10. 刘汉盛榜单100",
            "10. 刘汉盛榜单100",
        );
        saved.path =
            PathBuf::from("D:/Music/10. 刘汉盛榜单100/[Bela Fleck & The Flecktones] Michelle.flac");
        lib.tracks.push(saved);
        let mut wrapped = named(
            "D:/Music/Album",
            "bop",
            "(01) [Bela Fleck & The Flecktones]",
            "Album",
        );
        wrapped.path = PathBuf::from("D:/Music/Album/bop.flac");
        lib.tracks.push(wrapped);
        assert!(fill_missing_artists(&mut lib));
        assert_eq!(lib.tracks[0].artist, "Bela Fleck & The Flecktones");
        assert_eq!(lib.tracks[0].title, "Michelle");
        assert_eq!(lib.tracks[1].artist, "Bela Fleck & The Flecktones");

        let mut broken = named(
            "D:/Music/Album",
            "Stars] Take the 'A' Train",
            "[Bill Berry and His Ellington All",
            "Album",
        );
        broken.path = PathBuf::from(
            "D:/Music/Album/(01) [Bill Berry and His Ellington All-Stars] Take the 'A' Train.wav",
        );
        let mut dock = named(
            "D:/Music/Album",
            "[Sittin' On] The Dock Of The Bay",
            "Otis Redding",
            "Album",
        );
        dock.path = PathBuf::from("D:/Music/Album/[Sittin' On] The Dock Of The Bay.flac");
        let mut lib = Library::default();
        lib.tracks.push(broken);
        lib.tracks.push(dock);
        assert!(fill_missing_artists(&mut lib));
        assert_eq!(
            lib.tracks[0].artist,
            "Bill Berry and His Ellington All-Stars"
        );
        assert_eq!(lib.tracks[0].title, "Take the 'A' Train");
        assert_eq!(lib.tracks[1].title, "[Sittin' On] The Dock Of The Bay");
        assert_eq!(lib.tracks[1].artist, "Otis Redding");

        let mut tagged = named(
            "D:/Music/10. 刘汉盛榜单100",
            "[Bela Fleck & The Flecktones] Turtle Rock",
            "10. 刘汉盛榜单100",
            "10. 刘汉盛榜单100",
        );
        tagged.path = PathBuf::from(
            "D:/Music/10. 刘汉盛榜单100/[Bela Fleck & The Flecktones] Turtle Rock.flac",
        );
        assert!(prefer_title_artist(&mut tagged));
        assert_eq!(tagged.artist, "Bela Fleck & The Flecktones");
        assert_eq!(tagged.title, "Turtle Rock");
        tagged.artist = "Béla Fleck".into();
        tagged.title = "[Bela Fleck & The Flecktones] Turtle Rock".into();
        assert!(!prefer_title_artist(&mut tagged));
        assert_eq!(tagged.artist, "Béla Fleck");
        assert_eq!(tagged.title, "[Bela Fleck & The Flecktones] Turtle Rock");
    }

    #[test]
    fn filename_track_prefix_is_not_an_artist() {
        assert_eq!(
            split_artist_title("01 - Wildfire"),
            ("".into(), "Wildfire".into())
        );
        assert_eq!(
            split_artist_title("1-Paper Airplane"),
            ("".into(), "Paper Airplane".into())
        );
        assert_eq!(
            split_artist_title("05-Soldiers"),
            ("".into(), "Soldiers".into())
        );
        assert_eq!(
            split_artist_title("01. Song Title"),
            ("".into(), "Song Title".into())
        );
        assert_eq!(
            split_artist_title("01.小城故事"),
            ("".into(), "小城故事".into())
        );
        assert_eq!(
            split_artist_title("02.甜蜜蜜"),
            ("".into(), "甜蜜蜜".into())
        );
        assert_eq!(
            split_artist_title("01、小城故事"),
            ("".into(), "小城故事".into())
        );
        assert_eq!(
            split_artist_title("02、甜蜜蜜"),
            ("".into(), "甜蜜蜜".into())
        );
        assert_eq!(
            split_artist_title("01．夜来香"),
            ("".into(), "夜来香".into())
        );
        assert_eq!(
            split_artist_title("０１、小城故事"),
            ("".into(), "小城故事".into())
        );
        assert_eq!(
            split_artist_title("(01) Song Title"),
            ("".into(), "Song Title".into())
        );
        assert_eq!(split_artist_title("7 Years"), ("".into(), "7 Years".into()));
        assert_eq!(
            split_artist_title("24K Magic"),
            ("".into(), "24K Magic".into())
        );
        assert_eq!(split_artist_title("1 望春风"), ("".into(), "望春风".into()));
        assert_eq!(
            split_artist_title("10 雙雙結伴去"),
            ("".into(), "雙雙結伴去".into())
        );
        assert_eq!(
            split_artist_title("13 Cabaret"),
            ("".into(), "Cabaret".into())
        );
        assert_eq!(
            split_artist_title("01 網中人"),
            ("".into(), "網中人".into())
        );
        assert_eq!(
            split_artist_title("4 Broken Hearts"),
            ("".into(), "4 Broken Hearts".into())
        );
        assert_eq!(
            split_artist_title("05 10 Or A 2-Way"),
            ("".into(), "10 Or A 2-Way".into())
        );
        assert_eq!(
            strip_track_prefix("29 Short Preludes, Nr. 1"),
            "29 Short Preludes, Nr. 1"
        );
    }

    #[test]
    fn album_folder_supplies_artist_before_the_album_title() {
        let spaced = Track::from_path(PathBuf::from(
            "Z:/无损音乐/华语/张杏月-《望春风》(雨果唱片) DSD DFF/1 望春风.dff",
        ));
        assert_eq!(spaced.artist, "张杏月");
        assert_eq!(spaced.title, "望春风");
        let latin = Track::from_path(PathBuf::from(
            "Z:/无损音乐/华语/张杏月-《望春风》(雨果唱片) DSD DFF/13 Cabaret.dff",
        ));
        assert_eq!(latin.artist, "张杏月");
        assert_eq!(latin.title, "Cabaret");
        let best = Track::from_path(PathBuf::from(
            "Z:/无损音乐/华语/張德蘭 精選18首(DSF)/10 雙雙結伴去.dsf",
        ));
        assert_eq!(best.artist, "張德蘭");
        assert_eq!(best.title, "雙雙結伴去");
        let padded = Track::from_path(PathBuf::from(
            "Z:/无损音乐/华语/張德蘭 精選18首(DSF)/01 網中人.dsf",
        ));
        assert_eq!(padded.artist, "張德蘭");
        assert_eq!(padded.title, "網中人");

        let mut lib = Library::default();
        let mut saved = named(
            "Z:/无损音乐/华语/张杏月-《望春风》(雨果唱片) DSD DFF",
            "1 望春风",
            "",
            "张杏月-《望春风》(雨果唱片) DSD DFF",
        );
        saved.path =
            PathBuf::from("Z:/无损音乐/华语/张杏月-《望春风》(雨果唱片) DSD DFF/1 望春风.dff");
        lib.tracks.push(saved);
        let mut later = named(
            "Z:/无损音乐/华语/張德蘭 精選18首(DSF)",
            "10 雙雙結伴去",
            "",
            "張德蘭 精選18首(DSF)",
        );
        later.path = PathBuf::from("Z:/无损音乐/华语/張德蘭 精選18首(DSF)/10 雙雙結伴去.dsf");
        lib.tracks.push(later);
        let mut kept = named("D:/Music/Album", "4 Broken Hearts", "Norah Jones", "Album");
        kept.path = PathBuf::from("D:/Music/Album/07 - 4 Broken Hearts.flac");
        lib.tracks.push(kept);
        assert!(fill_missing_artists(&mut lib));
        assert!(strip_saved_track_prefixes(&mut lib));
        assert_eq!(lib.tracks[0].artist, "张杏月");
        assert_eq!(lib.tracks[0].title, "望春风");
        assert_eq!(lib.tracks[1].artist, "張德蘭");
        assert_eq!(lib.tracks[1].title, "雙雙結伴去");
        assert_eq!(lib.tracks[2].title, "4 Broken Hearts");
        assert_eq!(lib.tracks[2].artist, "Norah Jones");
    }

    #[test]
    fn artist_title_filename_separator_still_works() {
        assert_eq!(
            split_artist_title("John Mayer - Wildfire"),
            ("John Mayer".into(), "Wildfire".into())
        );
        assert_eq!(
            split_artist_title("01 - John Mayer - Wildfire"),
            ("John Mayer".into(), "Wildfire".into())
        );
        assert_eq!(
            split_artist_title("01 - Jenny - Struggle"),
            ("Jenny".into(), "Struggle".into())
        );
        assert_eq!(
            split_artist_title("1.01 - Po Lazarus"),
            ("".into(), "Po Lazarus".into())
        );
        assert_eq!(
            split_artist_title("14 - 32-20 Blues"),
            ("".into(), "32-20 Blues".into())
        );
        assert_eq!(
            split_artist_title("01 - Sonata da chiesa a tre in F Major No 1 - I Grave"),
            (
                "".into(),
                "Sonata da chiesa a tre in F Major No 1 - I Grave".into()
            )
        );
        assert_eq!(
            split_artist_title("No Doubt - Don't Speak"),
            ("No Doubt".into(), "Don't Speak".into())
        );
        assert_eq!(
            split_artist_title("04 - Finale (Adagio - Allegro molto e vivace)"),
            ("".into(), "Finale (Adagio - Allegro molto e vivace)".into())
        );
        assert_eq!(
            split_artist_title("Artist - I Will Survive"),
            ("Artist".into(), "I Will Survive".into())
        );
        assert_eq!(
            split_artist_title("07 - 3-minute Rule"),
            ("".into(), "3-minute Rule".into())
        );
        assert_eq!(
            split_artist_title("1-02 Temporary Secretary"),
            ("".into(), "Temporary Secretary".into())
        );
        assert_eq!(strip_track_prefix("32-20 Blues"), "32-20 Blues");
        assert_eq!(strip_track_prefix("8-58 Blues"), "8-58 Blues");
        assert_eq!(strip_track_prefix("06-Bad Girls"), "Bad Girls");
        assert_eq!(
            strip_track_prefix("07 - 4 Broken Hearts"),
            "4 Broken Hearts"
        );
        assert_eq!(
            strip_track_prefix("11-21st Century Blues"),
            "21st Century Blues"
        );
    }

    #[test]
    fn numeric_artist_from_an_old_dash_split_is_repaired() {
        let mut lib = Library::default();
        let mut jenny = named(
            "Z:/无损音乐/华语/甄妮/甄妮-《经典金曲21首珍藏版》 DSD DFF",
            "Jenny - Struggle",
            "01",
            "甄妮-《经典金曲21首珍藏版》 DSD DFF",
        );
        jenny.path = PathBuf::from(
            "Z:/无损音乐/华语/甄妮/甄妮-《经典金曲21首珍藏版》 DSD DFF/01 - Jenny - Struggle.dff",
        );
        jenny.tags_probed = true;
        lib.tracks.push(jenny);

        let mut bad = named(
            "Z:/原厂母带/其它类/Summer, Donna · 桑玛, 唐娜/The Dance Collection",
            "Bad Girls",
            "06",
            "The Dance Collection",
        );
        bad.path = PathBuf::from(
            "Z:/原厂母带/其它类/Summer, Donna · 桑玛, 唐娜/The Dance Collection/06-Bad Girls.flac",
        );
        bad.tags_probed = true;
        lib.tracks.push(bad);

        let mut classical = named(
            "Z:/原厂母带/古典类/Corelli, Arcangelo · 科莱里/Opus 1",
            "Sonata da chiesa a tre in F Major No 1 - I Grave",
            "01",
            "Opus 1",
        );
        classical.path = PathBuf::from(
            "Z:/原厂母带/古典类/Corelli, Arcangelo · 科莱里/Opus 1/01 - Sonata da chiesa a tre in F Major No 1 - I Grave.flac",
        );
        lib.tracks.push(classical);

        let mut rate = named(
            "Z:/原厂母带/试音类/24-192/24bit192khzAlfie Boe-Love was a dream",
            "Just believe it's true",
            "192",
            "24bit192khzAlfie Boe-Love was a dream",
        );
        rate.path = PathBuf::from(
            "Z:/原厂母带/试音类/24-192/24bit192khzAlfie Boe-Love was a dream/01 Just believe it's true.flac",
        );
        lib.tracks.push(rate);

        let mut kept = named("D:/Music/50 Cent", "In Da Club", "50 Cent", "Get Rich");
        kept.path = PathBuf::from("D:/Music/50 Cent/In Da Club.flac");
        lib.tracks.push(kept);

        assert!(fill_missing_artists(&mut lib));
        assert_eq!(lib.tracks[0].artist, "Jenny");
        assert_eq!(lib.tracks[0].title, "Struggle");
        assert!(!lib.tracks[0].tags_probed);
        assert_eq!(lib.tracks[1].artist, "Summer, Donna · 桑玛, 唐娜");
        assert_eq!(lib.tracks[1].title, "Bad Girls");
        assert_eq!(lib.tracks[2].artist, "Corelli, Arcangelo · 科莱里");
        assert_eq!(
            lib.tracks[2].title,
            "Sonata da chiesa a tre in F Major No 1 - I Grave"
        );
        assert_ne!(lib.tracks[3].artist, "192");
        assert_ne!(lib.tracks[3].artist, "24-192");
        assert_eq!(lib.tracks[4].artist, "50 Cent");
        assert_eq!(clean_artist_label("01"), "");

        let mut blues = named(
            "Z:/经典收藏/Robert Johnson",
            "20 Blues",
            "Robert Johnson",
            "King of the Delta Blues Singers",
        );
        blues.path = PathBuf::from("Z:/经典收藏/Robert Johnson/14 - 32-20 Blues.flac");
        let mut lib = Library::default();
        lib.tracks.push(blues);
        assert!(fill_missing_artists(&mut lib));
        assert_eq!(lib.tracks[0].artist, "Robert Johnson");
        assert_eq!(lib.tracks[0].title, "32-20 Blues");
    }

    #[test]
    fn sort_keeps_filename_order_after_tag_titles_arrive() {
        let a = Track {
            title: "Zeta".into(),
            artist: "Same Artist".into(),
            folder: "D:/a".into(),
            ..Track::from_path(PathBuf::from("D:/a/01 - Zeta.flac"))
        };
        let b = Track {
            title: "Alpha".into(),
            artist: "Same Artist".into(),
            folder: "D:/a".into(),
            ..Track::from_path(PathBuf::from("D:/a/02 - Alpha.flac"))
        };
        let mut lib = Library {
            tracks: vec![b, a],
            ..Library::default()
        };
        lib.sort_tracks();
        assert_eq!(lib.tracks[0].title, "Zeta");
        assert_eq!(lib.tracks[1].title, "Alpha");
    }

    #[test]
    fn merge_imported_skips_existing_and_adds_roots() {
        let mut lib = Library::default();
        lib.roots.push(PathBuf::from("D:/music"));
        lib.tracks.push(named("D:/music", "One", "A", "B"));
        let mut incoming = Library::default();
        incoming.roots.push(PathBuf::from("D:/music"));
        incoming.roots.push(PathBuf::from("E:/more"));
        incoming.tracks.push(named("D:/music", "One", "A", "B"));
        incoming.tracks.push(named("E:/more", "Two", "A", "B"));
        let (tracks, roots) = lib.merge_imported(incoming);
        assert_eq!(tracks, 1);
        assert_eq!(roots, 1);
        assert_eq!(lib.tracks.len(), 2);
        assert_eq!(
            lib.roots,
            vec![PathBuf::from("D:/music"), PathBuf::from("E:/more")]
        );
    }

    #[test]
    fn refresh_folder_rewrites_playlist_info_and_rescans_files() {
        let dir = std::env::temp_dir().join(format!("chifi-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let kept = dir.join("01 - Jenny - Struggle.flac");
        let gone = dir.join("02 - Gone.flac");
        let added = dir.join("03 - New Song.flac");
        std::fs::write(&kept, []).unwrap();
        std::fs::write(&gone, []).unwrap();

        let mut stale = Track::from_path(kept.clone());
        stale.title = "Jenny - Struggle".into();
        stale.artist = "01".into();
        stale.rating = 4;
        stale.tags_probed = true;
        let mut missing = Track::from_path(gone.clone());
        missing.rating = 2;
        let mut outside = Track::from_path(PathBuf::from("D:/other/Keep Me.flac"));
        outside.artist = "Outside".into();
        outside.title = "Keep Me".into();

        let mut lib = Library::default();
        lib.tracks.push(stale);
        lib.tracks.push(missing);
        lib.tracks.push(outside);
        std::fs::remove_file(&gone).unwrap();
        std::fs::write(&added, []).unwrap();

        let result = lib.refresh_folder(&dir).unwrap();
        assert_eq!(result.added, 1);
        assert_eq!(result.removed, 1);
        let jenny = lib.tracks.iter().find(|track| track.path == kept).unwrap();
        assert_eq!(jenny.artist, "Jenny");
        assert_eq!(jenny.title, "Struggle");
        assert_eq!(jenny.rating, 4);
        assert!(!jenny.tags_probed);
        assert!(lib.tracks.iter().any(|track| track.path == added));
        assert!(!lib.tracks.iter().any(|track| track.path == gone));
        assert!(lib
            .tracks
            .iter()
            .any(|track| track.artist == "Outside" && track.title == "Keep Me"));

        let missing_dir = dir.join("not-here");
        let before = lib.tracks.len();
        assert!(lib.refresh_folder(&missing_dir).is_none());
        assert_eq!(lib.tracks.len(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
