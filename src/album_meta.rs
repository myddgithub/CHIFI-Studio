//! Album metadata lookup and local save.
//!
//! Search uses the public iTunes and Deezer album APIs. A chosen result is
//! written to the playlist, to `chifi-album.json` in the album folder, and,
//! when ffmpeg can remux the file, into the audio tags.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlbumTrackMeta {
    pub number: u32,
    pub title: String,
    pub artist: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlbumHit {
    pub source: String,
    pub artist: String,
    pub album: String,
    pub year: String,
    pub tracks: Vec<AlbumTrackMeta>,
    #[serde(default)]
    lookup: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlbumSidecar {
    pub artist: String,
    pub album: String,
    pub year: String,
    pub source: String,
    pub tracks: Vec<SidecarTrack>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SidecarTrack {
    pub file: String,
    pub title: String,
    pub artist: String,
    pub album: String,
}

#[derive(Clone, Debug)]
pub struct ApplyReport {
    pub playlist: usize,
    pub tagged: usize,
    pub sidecar: PathBuf,
    pub tag_errors: usize,
}

pub fn sidecar_path(folder: &Path) -> PathBuf {
    if folder.is_file()
        || folder
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("iso"))
    {
        let stem = folder
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "album".into());
        folder
            .parent()
            .unwrap_or(folder)
            .join(format!("{stem}.chifi-album.json"))
    } else {
        folder.join("chifi-album.json")
    }
}

pub fn read_sidecar(folder: &Path) -> Option<AlbumSidecar> {
    let bytes = fs::read(sidecar_path(folder)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn write_sidecar(folder: &Path, sidecar: &AlbumSidecar) -> Result<PathBuf, String> {
    let path = sidecar_path(folder);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(sidecar).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Apply a saved sidecar to library rows whose artist, title, or album is still
/// the filename fallback. Does not replace a value that already differs.
pub fn apply_sidecar_to_library(library: &mut crate::library::Library) -> bool {
    let mut changed = false;
    let folders: Vec<PathBuf> = library
        .tracks
        .iter()
        .map(|track| PathBuf::from(&track.folder))
        .collect();
    let mut cache: std::collections::HashMap<PathBuf, Option<AlbumSidecar>> =
        std::collections::HashMap::new();
    for (track, folder) in library.tracks.iter_mut().zip(folders) {
        let sidecar = cache
            .entry(folder.clone())
            .or_insert_with(|| read_sidecar(&folder));
        let Some(sidecar) = sidecar.as_ref() else {
            continue;
        };
        let file_name = track
            .path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let matched = sidecar.tracks.iter().find(|item| item.file == file_name);
        if track.album.trim().is_empty() || track.album == folder_name(&folder) {
            if !sidecar.album.is_empty() && track.album != sidecar.album {
                track.album = sidecar.album.clone();
                changed = true;
            }
        }
        if track.artist.trim().is_empty() {
            let artist = matched
                .map(|item| item.artist.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(sidecar.artist.as_str());
            if !artist.is_empty() {
                track.artist = artist.to_string();
                changed = true;
            }
        }
        if let Some(item) = matched {
            if !item.title.is_empty() && track.title != item.title {
                // Only replace a title that still matches the file stem.
                let stem = track
                    .path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if track.title == stem || stem.ends_with(&track.title) {
                    track.title = item.title.clone();
                    changed = true;
                }
            }
        }
    }
    if changed {
        library.note_tracks_changed();
    }
    changed
}

fn folder_name(folder: &Path) -> String {
    folder
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(12))
        .user_agent("CHIFI-Studio album metadata")
        .build()
}

pub fn search_albums(artist: &str, album: &str) -> Result<Vec<AlbumHit>, String> {
    let artist = artist.trim();
    let album = album.trim();
    if artist.is_empty() && album.is_empty() {
        return Err("empty query".into());
    }
    let agent = http_agent();
    let mut hits = itunes_albums(&agent, artist, album);
    if hits.len() < 4 {
        for hit in deezer_albums(&agent, artist, album) {
            if hits.iter().any(|old| same_album(old, &hit)) {
                continue;
            }
            hits.push(hit);
        }
    }
    hits.truncate(8);
    if hits.is_empty() {
        Err("no album hits".into())
    } else {
        Ok(hits)
    }
}

pub fn load_tracks(hit: &AlbumHit) -> Result<Vec<AlbumTrackMeta>, String> {
    if !hit.tracks.is_empty() {
        return Ok(hit.tracks.clone());
    }
    let agent = http_agent();
    if let Some(id) = hit.lookup.strip_prefix("itunes:") {
        return itunes_tracks(&agent, id);
    }
    if let Some(id) = hit.lookup.strip_prefix("deezer:") {
        return deezer_tracks(&agent, id);
    }
    Err("no track list".into())
}

fn same_album(a: &AlbumHit, b: &AlbumHit) -> bool {
    a.album.eq_ignore_ascii_case(&b.album) && a.artist.eq_ignore_ascii_case(&b.artist)
}

#[derive(Deserialize)]
struct ItunesSearch {
    #[serde(default)]
    results: Vec<ItunesAlbum>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItunesAlbum {
    #[serde(default)]
    collection_id: Option<i64>,
    #[serde(default)]
    collection_name: String,
    #[serde(default)]
    artist_name: String,
    #[serde(default)]
    release_date: String,
}

fn itunes_albums(agent: &ureq::Agent, artist: &str, album: &str) -> Vec<AlbumHit> {
    let term = join_query(artist, album);
    let url = format!(
        "https://itunes.apple.com/search?term={}&entity=album&limit=8",
        urlencoding::encode(&term)
    );
    let Ok(resp) = agent.get(&url).call() else {
        return Vec::new();
    };
    let Ok(parsed) = resp.into_json::<ItunesSearch>() else {
        return Vec::new();
    };
    parsed
        .results
        .into_iter()
        .filter(|row| !row.collection_name.trim().is_empty())
        .map(|row| AlbumHit {
            source: "iTunes".into(),
            artist: row.artist_name,
            album: row.collection_name,
            year: row.release_date.chars().take(4).collect(),
            tracks: Vec::new(),
            lookup: row
                .collection_id
                .map(|id| format!("itunes:{id}"))
                .unwrap_or_default(),
        })
        .collect()
}

#[derive(Deserialize)]
struct ItunesLookup {
    #[serde(default)]
    results: Vec<ItunesSong>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItunesSong {
    #[serde(default)]
    wrapper_type: String,
    #[serde(default)]
    track_number: Option<u32>,
    #[serde(default)]
    track_name: String,
    #[serde(default)]
    artist_name: String,
}

fn itunes_tracks(agent: &ureq::Agent, id: &str) -> Result<Vec<AlbumTrackMeta>, String> {
    let url = format!(
        "https://itunes.apple.com/lookup?id={}&entity=song&limit=200",
        urlencoding::encode(id)
    );
    let parsed: ItunesLookup = agent
        .get(&url)
        .call()
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;
    let tracks = parsed
        .results
        .into_iter()
        .filter(|row| row.wrapper_type == "track" && !row.track_name.trim().is_empty())
        .map(|row| AlbumTrackMeta {
            number: row.track_number.unwrap_or(0),
            title: row.track_name,
            artist: row.artist_name,
        })
        .collect::<Vec<_>>();
    if tracks.is_empty() {
        Err("no iTunes tracks".into())
    } else {
        Ok(tracks)
    }
}

#[derive(Deserialize)]
struct DeezerSearch {
    #[serde(default)]
    data: Vec<DeezerAlbum>,
}

#[derive(Deserialize)]
struct DeezerAlbum {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: Option<DeezerArtist>,
}

#[derive(Deserialize)]
struct DeezerArtist {
    #[serde(default)]
    name: String,
}

fn deezer_albums(agent: &ureq::Agent, artist: &str, album: &str) -> Vec<AlbumHit> {
    let q = if artist.is_empty() {
        album.to_string()
    } else if album.is_empty() {
        artist.to_string()
    } else {
        format!("artist:\"{artist}\" album:\"{album}\"")
    };
    let url = format!(
        "https://api.deezer.com/search/album?q={}&limit=8",
        urlencoding::encode(&q)
    );
    let Ok(resp) = agent.get(&url).call() else {
        return Vec::new();
    };
    let Ok(parsed) = resp.into_json::<DeezerSearch>() else {
        return Vec::new();
    };
    parsed
        .data
        .into_iter()
        .filter(|row| !row.title.trim().is_empty())
        .map(|row| AlbumHit {
            source: "Deezer".into(),
            artist: row.artist.map(|a| a.name).unwrap_or_default(),
            album: row.title,
            year: String::new(),
            tracks: Vec::new(),
            lookup: row.id.map(|id| format!("deezer:{id}")).unwrap_or_default(),
        })
        .collect()
}

#[derive(Deserialize)]
struct DeezerTrackPage {
    #[serde(default)]
    data: Vec<DeezerTrack>,
}

#[derive(Deserialize)]
struct DeezerTrack {
    #[serde(default)]
    title: String,
    #[serde(default)]
    track_position: Option<u32>,
    #[serde(default)]
    artist: Option<DeezerArtist>,
}

fn deezer_tracks(agent: &ureq::Agent, id: &str) -> Result<Vec<AlbumTrackMeta>, String> {
    let url = format!(
        "https://api.deezer.com/album/{}/tracks?limit=200",
        urlencoding::encode(id)
    );
    let parsed: DeezerTrackPage = agent
        .get(&url)
        .call()
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;
    let tracks = parsed
        .data
        .into_iter()
        .filter(|row| !row.title.trim().is_empty())
        .map(|row| AlbumTrackMeta {
            number: row.track_position.unwrap_or(0),
            title: row.title,
            artist: row.artist.map(|a| a.name).unwrap_or_default(),
        })
        .collect::<Vec<_>>();
    if tracks.is_empty() {
        Err("no Deezer tracks".into())
    } else {
        Ok(tracks)
    }
}

fn join_query(artist: &str, album: &str) -> String {
    match (artist.is_empty(), album.is_empty()) {
        (false, false) => format!("{artist} {album}"),
        (false, true) => artist.to_string(),
        (true, false) => album.to_string(),
        (true, true) => String::new(),
    }
}

pub fn track_number_from_path(path: &Path) -> Option<u32> {
    let stem = path.file_stem()?.to_string_lossy();
    let digits: String = stem.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    digits.parse().ok()
}

fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .collect()
}

pub fn match_track<'a>(
    path: &Path,
    title: &str,
    tracks: &'a [AlbumTrackMeta],
) -> Option<&'a AlbumTrackMeta> {
    if let Some(number) = track_number_from_path(path) {
        if let Some(hit) = tracks.iter().find(|track| track.number == number) {
            return Some(hit);
        }
    }
    let want = fold(title);
    if want.is_empty() {
        return None;
    }
    tracks.iter().find(|track| {
        let got = fold(&track.title);
        !got.is_empty() && (got == want || got.contains(&want) || want.contains(&got))
    })
}

fn taggable(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "mp3" | "flac" | "m4a" | "ogg" | "opus" | "wav" | "aiff" | "aif"
            )
        })
        .unwrap_or(false)
}

/// Remux tags into a temporary file, then replace the original. DSD and ISO
/// stay untouched; their metadata lives in the sidecar and the playlist.
pub fn write_file_tags(path: &Path, title: &str, artist: &str, album: &str) -> Result<(), String> {
    if path.to_string_lossy().contains("|SACD|") || !taggable(path) {
        return Err("tags skipped".into());
    }
    let Some(ffmpeg) = crate::transcode::find_ffmpeg() else {
        return Err("ffmpeg missing".into());
    };
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("bin");
    let tmp = path.with_extension(format!("chifi-tag.{ext}"));
    let status = Command::new(ffmpeg)
        .args(["-y", "-i"])
        .arg(path)
        .args(["-map", "0", "-c", "copy", "-metadata"])
        .arg(format!("title={title}"))
        .arg("-metadata")
        .arg(format!("artist={artist}"))
        .arg("-metadata")
        .arg(format!("album={album}"))
        .arg(&tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() || !tmp.is_file() {
        let _ = fs::remove_file(&tmp);
        return Err("ffmpeg tag write failed".into());
    }
    let backup = path.with_extension(format!("chifi-bak.{ext}"));
    let _ = fs::remove_file(&backup);
    fs::rename(path, &backup).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::rename(&backup, path);
        let _ = fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    let _ = fs::remove_file(&backup);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_number_reads_leading_index() {
        assert_eq!(
            track_number_from_path(Path::new("01 - 小城故事.dff")),
            Some(1)
        );
        assert_eq!(track_number_from_path(Path::new("小城故事.flac")), None);
    }

    #[test]
    fn match_prefers_track_number_then_title() {
        let tracks = vec![
            AlbumTrackMeta {
                number: 1,
                title: "小城故事".into(),
                artist: "邓丽君".into(),
            },
            AlbumTrackMeta {
                number: 2,
                title: "甜蜜蜜".into(),
                artist: "邓丽君".into(),
            },
        ];
        let by_number = match_track(Path::new("01 - other.flac"), "other", &tracks).unwrap();
        assert_eq!(by_number.title, "小城故事");
        let by_title = match_track(Path::new("甜蜜蜜.flac"), "甜蜜蜜", &tracks).unwrap();
        assert_eq!(by_title.number, 2);
    }
}
