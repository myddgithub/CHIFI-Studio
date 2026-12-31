//! Build a playable track list from an SMB folder.

use crate::cue::parse_cue;
use crate::decode::{list_tracks, ListedTrack};
use crate::smb::Nas;
use crate::source::SmbFile;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const AUDIO_EXT: &[&str] = &[
    "mp3", "flac", "wav", "ogg", "opus", "m4a", "aac", "aiff", "aif", "wma", "wv", "ape", "tta",
    "mpc", "dsf", "dff", "dsdiff", "iso",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LibraryTrack {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub share: String,
    pub path: String,
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: f64,
    pub cue_start: Option<f64>,
    pub cue_end: Option<f64>,
    pub rg_gain_db: Option<f32>,
    pub rg_peak: Option<f32>,
    /// True after the user edits the displayed title, artist, or album.
    #[serde(default)]
    pub edited: bool,
}

#[derive(Default)]
pub struct ScanProgress {
    pub folders: AtomicU64,
    pub tracks: AtomicU64,
    pub skipped: AtomicU64,
    pub cancel: AtomicBool,
}

impl ScanProgress {
    pub fn reset(&self) {
        self.folders.store(0, Ordering::SeqCst);
        self.tracks.store(0, Ordering::SeqCst);
        self.skipped.store(0, Ordering::SeqCst);
        self.cancel.store(false, Ordering::SeqCst);
    }
}

pub fn scan(nas: &Nas, folder: &str, progress: &ScanProgress) -> Result<Vec<LibraryTrack>> {
    scan_inner(nas, folder, progress, false)
}

/// Scan a share-root folder, ignoring the browse start folder.
pub fn scan_share(nas: &Nas, folder: &str, progress: &ScanProgress) -> Result<Vec<LibraryTrack>> {
    scan_inner(nas, folder, progress, true)
}

fn scan_inner(
    nas: &Nas,
    folder: &str,
    progress: &ScanProgress,
    share_paths: bool,
) -> Result<Vec<LibraryTrack>> {
    let mut files = Vec::new();
    walk(nas, folder, &mut files, progress, true, share_paths)?;
    let mut tracks = Vec::new();
    let mut cue_cache: HashMap<String, Vec<crate::cue::CueTrack>> = HashMap::new();
    let cues: Vec<String> = files
        .iter()
        .filter(|p| ext(p) == "cue")
        .cloned()
        .collect();
    for path in &files {
        if progress.cancel.load(Ordering::SeqCst) {
            break;
        }
        let kind = ext(path);
        if kind == "cue" || !AUDIO_EXT.contains(&kind.as_str()) {
            continue;
        }
        if kind == "iso" {
            match iso_tracks(nas, path, share_paths) {
                Ok(found) if !found.is_empty() => tracks.extend(found),
                // A music share can contain video or data ISOs. Only SACD
                // ISOs have audio tracks; skip anything else instead of
                // adding an unplayable file and failing the scan.
                _ => {
                    progress.skipped.fetch_add(1, Ordering::SeqCst);
                }
            }
            progress.tracks.store(tracks.len() as u64, Ordering::SeqCst);
            continue;
        }
        match cue_for(nas, path, &cues, &mut cue_cache, share_paths) {
            Ok(Some(cue_tracks)) => tracks.extend(cue_tracks),
            Ok(None) => tracks.push(plain_track(path)),
            Err(_) => {
                progress.skipped.fetch_add(1, Ordering::SeqCst);
                tracks.push(plain_track(path));
            }
        }
        progress.tracks.store(tracks.len() as u64, Ordering::SeqCst);
    }
    Ok(tracks)
}

/// Keep tracks already in the library and add or refresh the newly scanned ones.
pub fn merge_tracks(existing: &mut Vec<LibraryTrack>, incoming: Vec<LibraryTrack>) -> usize {
    let mut added = 0;
    for track in incoming {
        if let Some(slot) = existing.iter_mut().find(|item| same_track(item, &track)) {
            refresh_track(slot, track);
        } else {
            existing.push(track);
            added += 1;
        }
    }
    added
}

fn source_compatible(left: &str, right: &str) -> bool {
    left.is_empty() || right.is_empty() || left == right
}

fn same_track(left: &LibraryTrack, right: &LibraryTrack) -> bool {
    source_compatible(&left.host, &right.host)
        && source_compatible(&left.share, &right.share)
        && left.path == right.path
        && left.track_id == right.track_id
        && left.cue_start == right.cue_start
}

/// Store share-root paths and the NAS that owns them, so later logins can still play the track.
pub fn stamp_source(tracks: &mut [LibraryTrack], nas: &Nas) {
    let root = nas.root();
    for track in tracks {
        track.host = nas.host().to_string();
        track.share = nas.share_name().to_string();
        track.path = join_root(root, &track.path);
    }
}

/// If a relative library path sits under exactly one share root, return that share.
pub fn unique_share_for_path(
    path: &str,
    roots: &[(String, String, Vec<String>)],
) -> Option<(String, String)> {
    let top = path.split('/').next().unwrap_or("").trim();
    if top.is_empty() {
        return None;
    }
    let mut found = None;
    for (host, share, names) in roots {
        if names.iter().any(|name| name.eq_ignore_ascii_case(top)) {
            if found.is_some() {
                return None;
            }
            found = Some((host.clone(), share.clone()));
        }
    }
    found
}

pub fn join_root(root: &str, path: &str) -> String {
    let root = root.trim().trim_matches('/');
    let path = path.trim().trim_matches('/');
    if root.is_empty() {
        path.to_string()
    } else if path.is_empty() {
        root.to_string()
    } else if path == root || path.starts_with(&format!("{root}/")) {
        path.to_string()
    } else {
        format!("{root}/{path}")
    }
}

fn refresh_track(slot: &mut LibraryTrack, incoming: LibraryTrack) {
    if slot.host.is_empty() && !incoming.host.is_empty() {
        slot.host = incoming.host;
    }
    if slot.share.is_empty() && !incoming.share.is_empty() {
        slot.share = incoming.share;
    }
    if !incoming.path.is_empty() {
        slot.path = incoming.path;
    }
    if !slot.edited {
        if !incoming.title.is_empty() {
            slot.title = incoming.title;
        }
        if !incoming.artist.is_empty() {
            slot.artist = incoming.artist;
        }
        if !incoming.album.is_empty() {
            slot.album = incoming.album;
        }
    }
    if incoming.duration_secs > 0.0 {
        slot.duration_secs = incoming.duration_secs;
    }
    if incoming.cue_end.is_some() {
        slot.cue_end = incoming.cue_end;
    }
    if incoming.rg_gain_db.is_some() {
        slot.rg_gain_db = incoming.rg_gain_db;
    }
    if incoming.rg_peak.is_some() {
        slot.rg_peak = incoming.rg_peak;
    }
}

fn plain_track(path: &str) -> LibraryTrack {
    let name = file_name(path);
    let (artist, title) = artist_title(&stem(&name), path);
    LibraryTrack {
        host: String::new(),
        share: String::new(),
        path: path.to_string(),
        track_id: "1".into(),
        title,
        artist,
        album: parent_name(path),
        duration_secs: 0.0,
        cue_start: None,
        cue_end: None,
        rg_gain_db: None,
        rg_peak: None,
        edited: false,
    }
}

fn iso_tracks(nas: &Nas, path: &str, share_paths: bool) -> Result<Vec<LibraryTrack>> {
    let reader = if share_paths {
        nas.open_share_reader(path)?
    } else {
        nas.open_reader(path)?
    };
    let file = SmbFile::new(reader, nas.runtime().handle().clone());
    let listed: Vec<ListedTrack> = list_tracks(Box::new(file))?;
    let album = stem(&file_name(path));
    Ok(listed
        .into_iter()
        .enumerate()
        .map(|(i, t)| LibraryTrack {
            host: String::new(),
            share: String::new(),
            path: path.to_string(),
            track_id: t.id,
            title: format!("{album} · {}", i + 1),
            artist: parent_name(&parent(path)),
            album: album.clone(),
            duration_secs: t.duration_secs,
            cue_start: None,
            cue_end: None,
            rg_gain_db: None,
            rg_peak: None,
            edited: false,
        })
        .collect())
}

fn cue_for(
    nas: &Nas,
    audio: &str,
    cues: &[String],
    cache: &mut HashMap<String, Vec<crate::cue::CueTrack>>,
    share_paths: bool,
) -> Result<Option<Vec<LibraryTrack>>> {
    let audio_name = file_name(audio);
    let folder = parent(audio);
    for cue_path in cues {
        if parent(cue_path) != folder {
            continue;
        }
        if !cache.contains_key(cue_path) {
            let bytes = if share_paths {
                nas.read_share(cue_path)?
            } else {
                nas.read_all(cue_path)?
            };
            let text = String::from_utf8_lossy(&bytes);
            cache.insert(cue_path.clone(), parse_cue(&text));
        }
        let sheet = cache.get(cue_path).cloned().unwrap_or_default();
        let matched: Vec<_> = sheet
            .into_iter()
            .filter(|t| t.audio.eq_ignore_ascii_case(&audio_name))
            .collect();
        if matched.len() < 2 {
            continue;
        }
        let album = stem(&file_name(cue_path));
        return Ok(Some(
            matched
                .into_iter()
                .map(|t| LibraryTrack {
                    host: String::new(),
                    share: String::new(),
                    path: audio.to_string(),
                    track_id: "1".into(),
                    title: if t.title.is_empty() {
                        format!("Track {}", t.number)
                    } else {
                        t.title
                    },
                    artist: t.performer,
                    album: album.clone(),
                    duration_secs: t
                        .end_secs
                        .map(|end| (end - t.start_secs).max(0.0))
                        .unwrap_or(0.0),
                    cue_start: Some(t.start_secs),
                    cue_end: t.end_secs,
                    rg_gain_db: None,
                    rg_peak: None,
                    edited: false,
                })
                .collect(),
        ));
    }
    Ok(None)
}

fn walk(
    nas: &Nas,
    folder: &str,
    out: &mut Vec<String>,
    progress: &ScanProgress,
    required: bool,
    share_paths: bool,
) -> Result<()> {
    if progress.cancel.load(Ordering::SeqCst) {
        return Ok(());
    }
    let listed = if share_paths {
        nas.list_share(folder)
    } else {
        nas.list(folder)
    };
    let items = match listed {
        Ok(items) => items,
        Err(err) if required => return Err(err),
        Err(_) => {
            progress.skipped.fetch_add(1, Ordering::SeqCst);
            return Ok(());
        }
    };
    progress.folders.fetch_add(1, Ordering::SeqCst);
    for item in items {
        if progress.cancel.load(Ordering::SeqCst) {
            return Ok(());
        }
        if item.is_dir {
            if skip_dir(&item.name) {
                continue;
            }
            walk(nas, &item.path, out, progress, false, share_paths)?;
        } else {
            let kind = ext(&item.path);
            if kind == "cue" || AUDIO_EXT.contains(&kind.as_str()) {
                out.push(item.path);
            }
        }
    }
    Ok(())
}

fn skip_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.starts_with('.')
        || name.starts_with('#')
        || name.starts_with('@')
        || matches!(
            lower.as_str(),
            "cache" | "transcoding" | "backgrounds" | "images" | "_rename_backup" | "attachments"
        )
}

fn ext(path: &str) -> String {
    file_name(path)
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

fn stem(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(s, _)| s.to_string())
        .unwrap_or_else(|| name.to_string())
}

fn parent(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(p, _)| p.to_string())
        .unwrap_or_default()
}

fn parent_name(path: &str) -> String {
    let parent = parent(path);
    parent.rsplit('/').next().unwrap_or("").to_string()
}

/// Filename and folder fallback used before tags are read at play time.
fn artist_title(stem: &str, path: &str) -> (String, String) {
    let cleaned = strip_track_index(stem);
    if let Some((left, right)) = cleaned.split_once(" - ") {
        let left = left.trim();
        let right = right.trim();
        if !left.is_empty() && !right.is_empty() && !left.chars().all(|c| c.is_ascii_digit()) {
            return (left.to_string(), right.to_string());
        }
    }
    let artist = parent_name(&parent(path));
    let artist = if artist.is_empty() {
        parent_name(path)
    } else {
        artist
    };
    (artist, cleaned.to_string())
}

fn strip_track_index(name: &str) -> &str {
    let trimmed = name.trim();
    let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 3 {
        return trimmed;
    }
    let rest = trimmed[digits..].trim_start_matches([' ', '.', '-', '_']);
    if rest.is_empty() { trimmed } else { rest }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_artist_and_title() {
        let (artist, title) = artist_title("01. Artist - Song", "share/Album/01. Artist - Song.flac");
        assert_eq!(artist, "Artist");
        assert_eq!(title, "Song");
    }

    #[test]
    fn folder_artist_when_filename_has_no_dash() {
        let (artist, title) = artist_title("01 Song", "share/Artist/Album/01 Song.flac");
        assert_eq!(artist, "Artist");
        assert_eq!(title, "Song");
    }

    #[test]
    fn skips_cache_and_recycle_folders() {
        assert!(skip_dir("cache"));
        assert!(skip_dir("#recycle"));
        assert!(skip_dir("@eaDir"));
        assert!(!skip_dir("经典收藏"));
    }

    #[test]
    fn merge_keeps_old_tracks_and_adds_new_ones() {
        let mut library = vec![plain_track("经典收藏/a.flac")];
        let added = merge_tracks(
            &mut library,
            vec![plain_track("经典收藏/a.flac"), plain_track("无损音乐/b.flac")],
        );
        assert_eq!(added, 1);
        assert_eq!(library.len(), 2);
        assert_eq!(library[0].path, "经典收藏/a.flac");
        assert_eq!(library[1].path, "无损音乐/b.flac");
    }

    #[test]
    fn merge_fills_source_on_old_tracks() {
        let mut library = vec![plain_track("Album/a.flac")];
        let mut incoming = plain_track("Album/a.flac");
        incoming.host = "192.168.1.2".into();
        incoming.share = "Music".into();
        let added = merge_tracks(&mut library, vec![incoming]);
        assert_eq!(added, 0);
        assert_eq!(library.len(), 1);
        assert_eq!(library[0].share, "Music");
    }

    #[test]
    fn merge_keeps_same_path_on_different_shares() {
        let mut first = plain_track("Album/a.flac");
        first.host = "192.168.1.2".into();
        first.share = "Music".into();
        let mut second = plain_track("Album/a.flac");
        second.host = "192.168.1.2".into();
        second.share = "HiRes".into();
        let mut library = vec![first];
        let added = merge_tracks(&mut library, vec![second]);
        assert_eq!(added, 1);
        assert_eq!(library.len(), 2);
    }

    #[test]
    fn unique_share_matches_sacd_root() {
        let roots = vec![
            (
                "192.168.1.2".into(),
                "music".into(),
                vec!["原厂母带".into(), "无损音乐".into(), "经典收藏".into()],
            ),
            ("192.168.1.2".into(), "sacd".into(), vec!["SACD".into()]),
        ];
        assert_eq!(
            unique_share_for_path("SACD/华语/卫兰 SACD/a.iso", &roots),
            Some(("192.168.1.2".into(), "sacd".into()))
        );
        assert_eq!(
            unique_share_for_path("经典收藏/a.flac", &roots),
            Some(("192.168.1.2".into(), "music".into()))
        );
    }

    #[test]
    fn join_root_makes_share_paths() {
        assert_eq!(join_root("", "Album/a.flac"), "Album/a.flac");
        assert_eq!(join_root("无损音乐", "Album/a.flac"), "无损音乐/Album/a.flac");
        assert_eq!(join_root("无损音乐", "无损音乐/Album/a.flac"), "无损音乐/Album/a.flac");
    }
}
