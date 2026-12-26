//! Build a playable track list from an SMB folder.

use crate::cue::parse_cue;
use crate::decode::{list_tracks, ListedTrack};
use crate::smb::Nas;
use crate::source::SmbFile;
use anyhow::Result;
use serde::Serialize;

const AUDIO_EXT: &[&str] = &[
    "mp3", "flac", "wav", "ogg", "opus", "m4a", "aac", "aiff", "aif", "wma", "wv", "ape", "tta",
    "mpc", "dsf", "dff", "dsdiff", "iso",
];

#[derive(Clone, Debug, Serialize)]
pub struct LibraryTrack {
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
}

pub fn scan(nas: &Nas, folder: &str) -> Result<Vec<LibraryTrack>> {
    let mut files = Vec::new();
    walk(nas, folder, &mut files)?;
    let mut tracks = Vec::new();
    let cues: Vec<String> = files
        .iter()
        .filter(|p| ext(p) == "cue")
        .cloned()
        .collect();
    for path in &files {
        let kind = ext(path);
        if kind == "cue" || !AUDIO_EXT.contains(&kind.as_str()) {
            continue;
        }
        if kind == "iso" {
            tracks.extend(iso_tracks(nas, path)?);
            continue;
        }
        if let Some(cue_tracks) = cue_for(nas, path, &cues)? {
            tracks.extend(cue_tracks);
            continue;
        }
        let name = file_name(path);
        tracks.push(LibraryTrack {
            path: path.clone(),
            track_id: "1".into(),
            title: stem(&name),
            artist: String::new(),
            album: parent_name(path),
            duration_secs: 0.0,
            cue_start: None,
            cue_end: None,
            rg_gain_db: None,
            rg_peak: None,
        });
    }
    Ok(tracks)
}

fn iso_tracks(nas: &Nas, path: &str) -> Result<Vec<LibraryTrack>> {
    let reader = nas.open_reader(path)?;
    let file = SmbFile::new(reader, nas.runtime().handle().clone());
    let listed: Vec<ListedTrack> = list_tracks(Box::new(file))?;
    let album = stem(&file_name(path));
    Ok(listed
        .into_iter()
        .enumerate()
        .map(|(i, t)| LibraryTrack {
            path: path.to_string(),
            track_id: t.id,
            title: format!("{album} · {}", i + 1),
            artist: String::new(),
            album: album.clone(),
            duration_secs: t.duration_secs,
            cue_start: None,
            cue_end: None,
            rg_gain_db: None,
            rg_peak: None,
        })
        .collect())
}

fn cue_for(nas: &Nas, audio: &str, cues: &[String]) -> Result<Option<Vec<LibraryTrack>>> {
    let audio_name = file_name(audio);
    for cue_path in cues {
        if parent(cue_path) != parent(audio) {
            continue;
        }
        let bytes = nas.read_all(cue_path)?;
        let text = String::from_utf8_lossy(&bytes);
        let sheet = parse_cue(&text);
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
                })
                .collect(),
        ));
    }
    Ok(None)
}

fn walk(nas: &Nas, folder: &str, out: &mut Vec<String>) -> Result<()> {
    for item in nas.list(folder)? {
        if item.is_dir {
            walk(nas, &item.path, out)?;
        } else {
            out.push(item.path);
        }
    }
    Ok(())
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
