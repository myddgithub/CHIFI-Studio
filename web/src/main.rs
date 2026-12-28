//! CHIFI web player. Serves the NAS music library to a browser and converts
//! DSD and SACD ISO to FLAC, which Jellyfin on this NAS cannot open.

use anyhow::{anyhow, Context, Result};
use dsd2pcm::frames::{Converter, PcmConfig, PcmOut, Run};
use dsd2pcm::{Cutoff, Filter, PcmRate};
use scarletbook::{Disc, Slot};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};
use walkdir::WalkDir;

const AUDIO_EXT: &[&str] = &[
    "mp3", "flac", "wav", "ogg", "opus", "m4a", "aac", "aiff", "aif", "wma", "ape", "wv", "dsf", "dff",
    "dsdiff",
];
/// Formats Safari and Chrome can both play without conversion.
const DIRECT_EXT: &[&str] = &["mp3", "flac", "wav", "m4a", "aac"];

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Track {
    id: String,
    title: String,
    artist: String,
    album: String,
    folder: String,
    format: String,
    duration_secs: f64,
    /// Filesystem path, `iso|SACD|slot|track`, or `audio|CUE|number`.
    source: String,
    #[serde(default)]
    rating: u8,
    #[serde(default)]
    cover: String,
    #[serde(default)]
    genre: String,
    #[serde(default)]
    sample_rate_hz: u32,
    #[serde(default)]
    channels: u8,
    #[serde(default)]
    bit_depth: u8,
    #[serde(default)]
    rg_track_gain_db: Option<f32>,
    #[serde(default)]
    rg_album_gain_db: Option<f32>,
    #[serde(default)]
    rg_track_peak: Option<f32>,
    #[serde(default)]
    rg_album_peak: Option<f32>,
    #[serde(default)]
    cue_start: Option<f64>,
    #[serde(default)]
    cue_end: Option<f64>,
    /// Modification time (Unix seconds) and size of the source file, used by
    /// the incremental library update to detect added, changed and removed files.
    #[serde(default)]
    mtime: u64,
    #[serde(default)]
    size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct Playlist {
    name: String,
    ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct Session {
    #[serde(default)]
    queue: Vec<String>,
    #[serde(default)]
    index: usize,
    #[serde(default)]
    position: f64,
    #[serde(default)]
    volume: f32,
    #[serde(default)]
    eq_on: bool,
    #[serde(default)]
    eq_gains: Vec<f32>,
    #[serde(default)]
    eq_preset: String,
    #[serde(default)]
    replaygain: String,
    #[serde(default)]
    shuffle: bool,
    #[serde(default)]
    repeat: u8,
    #[serde(default)]
    last_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryItem {
    id: String,
    at: u64,
}

struct App {
    music: PathBuf,
    sacd: PathBuf,
    data: PathBuf,
    tracks: RwLock<Vec<Track>>,
    scanning: AtomicBool,
    scanned_files: AtomicUsize,
    scan_error: Mutex<String>,
    convert_lock: Mutex<()>,
    playlists: Mutex<Vec<Playlist>>,
    session: Mutex<Session>,
    history: Mutex<Vec<HistoryItem>>,
    settings: Mutex<serde_json::Value>,
    profiles: Mutex<Vec<serde_json::Value>>,
    last_update: Mutex<serde_json::Value>,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("chifi-web: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let music = PathBuf::from(std::env::var("CHIFI_MUSIC").unwrap_or_else(|_| "/music".into()));
    let sacd = PathBuf::from(std::env::var("CHIFI_SACD").unwrap_or_else(|_| "/sacd".into()));
    let data = PathBuf::from(std::env::var("CHIFI_DATA").unwrap_or_else(|_| "/data".into()));
    let bind = std::env::var("CHIFI_BIND").unwrap_or_else(|_| "0.0.0.0:8788".into());
    fs::create_dir_all(data.join("cache"))?;

    let app = Arc::new(App {
        music,
        sacd,
        data: data.clone(),
        tracks: RwLock::new(Vec::new()),
        scanning: AtomicBool::new(false),
        scanned_files: AtomicUsize::new(0),
        scan_error: Mutex::new(String::new()),
        convert_lock: Mutex::new(()),
        playlists: Mutex::new(load_json(&data.join("playlists.json")).unwrap_or_default()),
        session: Mutex::new(load_json(&data.join("session.json")).unwrap_or_else(|_| desktop_session())),
        history: Mutex::new(load_json(&data.join("history.json")).unwrap_or_default()),
        settings: Mutex::new(load_json(&data.join("settings.json")).unwrap_or_else(|_| desktop_web_settings())),
        profiles: Mutex::new(load_json(&data.join("profiles.json")).unwrap_or_default()),
        last_update: Mutex::new(serde_json::json!({})),
    });
    if let Ok(saved) = load_library(&app.data) {
        eprintln!("loaded {} tracks from cache", saved.len());
        *app.tracks.write().unwrap() = saved;
    } else if let Ok(imported) = import_desktop_library(&app) {
        eprintln!("imported {} tracks from the desktop library", imported.len());
        let _ = save_library(&app.data, &imported);
        *app.tracks.write().unwrap() = imported;
    } else {
        start_scan(Arc::clone(&app));
    }
    expand_cues_later(Arc::clone(&app));
    resolve_session_track(&app);
    if !app.data.join("settings.json").is_file() {
        let settings = app.settings.lock().unwrap().clone();
        let _ = save_json(&app.data.join("settings.json"), &settings);
    }
    if app.profiles.lock().unwrap().is_empty() {
        let imported = desktop_profiles();
        if !imported.is_empty() {
            *app.profiles.lock().unwrap() = imported.clone();
            let _ = save_json(&app.data.join("profiles.json"), &imported);
        }
    }
    trim_cache(&app);

    let addr: SocketAddr = bind.parse().context("CHIFI_BIND")?;
    let server = Server::http(addr).map_err(|e| anyhow!("listen {addr}: {e}"))?;
    eprintln!("CHIFI web listening on http://{addr}");
    for request in server.incoming_requests() {
        let app = Arc::clone(&app);
        thread::spawn(move || {
            if let Err(err) = handle(request, app) {
                eprintln!("request failed: {err:#}");
            }
        });
    }
    Ok(())
}

fn start_scan(app: Arc<App>) {
    if app.scanning.swap(true, Ordering::SeqCst) {
        return;
    }
    thread::spawn(move || {
        app.scanned_files.store(0, Ordering::SeqCst);
        let old_ratings = rating_map(&app.tracks.read().unwrap());
        match scan_library(&app) {
            Ok(tracks) => {
                eprintln!("scan finished: {} tracks", tracks.len());
                if let Err(err) = save_library(&app.data, &tracks) {
                    eprintln!("save library: {err:#}");
                }
                *app.tracks.write().unwrap() = tracks;
                expand_cues(&app);
                let restored = restore_ratings(&mut app.tracks.write().unwrap(), &old_ratings);
                if restored {
                    let snapshot = app.tracks.read().unwrap().clone();
                    let _ = save_library(&app.data, &snapshot);
                }
                *app.scan_error.lock().unwrap() = String::new();
                let total = app.tracks.read().unwrap().len();
                *app.last_update.lock().unwrap() = serde_json::json!({"at": now_secs(), "kind": "rescan", "tracks": total});
            }
            Err(err) => {
                eprintln!("scan failed: {err:#}");
                *app.scan_error.lock().unwrap() = format!("{err:#}");
            }
        }
        app.scanning.store(false, Ordering::SeqCst);
    });
}

/// Incremental update: keep the existing library and only apply files that
/// were added, removed or changed since the last scan.
fn start_update(app: Arc<App>) {
    if app.scanning.swap(true, Ordering::SeqCst) {
        return;
    }
    thread::spawn(move || {
        app.scanned_files.store(0, Ordering::SeqCst);
        match update_library(&app) {
            Ok(summary) => {
                eprintln!("library update: {summary}");
                *app.last_update.lock().unwrap() = summary;
                *app.scan_error.lock().unwrap() = String::new();
            }
            Err(err) => {
                eprintln!("library update failed: {err:#}");
                *app.scan_error.lock().unwrap() = format!("{err:#}");
                *app.last_update.lock().unwrap() = serde_json::json!({"at": now_secs(), "error": format!("{err:#}")});
            }
        }
        app.scanning.store(false, Ordering::SeqCst);
    });
}

fn handle(mut request: Request, app: Arc<App>) -> Result<()> {
    let url = request.url().to_string();
    let (path, query) = split_query(&url);
    match (request.method(), path) {
        (Method::Get, "/") | (Method::Get, "/index.html") => {
            respond_bytes(request, 200, "text/html; charset=utf-8", INDEX_HTML.as_bytes())
        }
        (Method::Get, "/logo.png") => respond_bytes(request, 200, "image/png", LOGO_PNG),
        (Method::Get, "/api/status") => {
            let tracks = app.tracks.read().unwrap();
            let favorites = tracks.iter().filter(|track| track.rating >= 1).count();
            let body = serde_json::json!({
                "tracks": tracks.len(),
                "favorites": favorites,
                "scanning": app.scanning.load(Ordering::SeqCst),
                "scanned": app.scanned_files.load(Ordering::SeqCst),
                "error": app.scan_error.lock().unwrap().clone(),
                "session": app.session.lock().unwrap().clone(),
                "last_update": app.last_update.lock().unwrap().clone(),
            });
            respond_json(request, &body)
        }
        (Method::Get, "/api/settings") => {
            respond_json(request, &serde_json::to_value(app.session.lock().unwrap().clone()).unwrap())
        }
        (Method::Get, "/api/websettings") => {
            respond_json(request, &app.settings.lock().unwrap().clone())
        }
        (Method::Post, "/api/websettings") => {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) {
                *app.settings.lock().unwrap() = value.clone();
                let _ = save_json(&app.data.join("settings.json"), &value);
                trim_cache(&app);
            }
            respond_json(request, &serde_json::json!({"ok": true}))
        }
        (Method::Get, "/api/profiles") => {
            respond_json(request, &serde_json::to_value(app.profiles.lock().unwrap().clone()).unwrap())
        }
        (Method::Post, "/api/profiles") => {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            if let Ok(profile) = serde_json::from_str::<serde_json::Value>(&body) {
                let name = profile.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                if !name.is_empty() {
                    let mut profiles = app.profiles.lock().unwrap();
                    if let Some(existing) = profiles.iter_mut().find(|item| item.get("name").and_then(|v| v.as_str()) == Some(name.as_str())) {
                        *existing = profile;
                    } else {
                        profiles.push(profile);
                    }
                    let snapshot = profiles.clone();
                    drop(profiles);
                    let _ = save_json(&app.data.join("profiles.json"), &snapshot);
                }
            }
            respond_json(request, &serde_json::json!({"ok": true}))
        }
        (Method::Post, "/api/profiles/delete") => {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            let name = body.trim().to_string();
            let mut profiles = app.profiles.lock().unwrap();
            profiles.retain(|item| item.get("name").and_then(|v| v.as_str()) != Some(name.as_str()));
            let snapshot = profiles.clone();
            drop(profiles);
            let _ = save_json(&app.data.join("profiles.json"), &snapshot);
            respond_json(request, &serde_json::json!({"ok": true}))
        }
        (Method::Post, "/api/session") => {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            if let Ok(session) = serde_json::from_str::<Session>(&body) {
                *app.session.lock().unwrap() = session.clone();
                let _ = save_json(&app.data.join("session.json"), &session);
            }
            respond_json(request, &serde_json::json!({"ok": true}))
        }
        (Method::Get, "/api/playlists") => {
            respond_json(request, &serde_json::to_value(app.playlists.lock().unwrap().clone()).unwrap())
        }
        (Method::Post, "/api/playlists") => {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            if let Ok(list) = serde_json::from_str::<Playlist>(&body) {
                let mut playlists = app.playlists.lock().unwrap();
                if let Some(existing) = playlists.iter_mut().find(|item| item.name == list.name) {
                    *existing = list;
                } else if !list.name.trim().is_empty() {
                    playlists.push(list);
                }
                let snapshot = playlists.clone();
                drop(playlists);
                let _ = save_json(&app.data.join("playlists.json"), &snapshot);
            }
            respond_json(request, &serde_json::json!({"ok": true}))
        }
        (Method::Get, "/api/playlist") => {
            let name = query_value(query, "name").unwrap_or_default();
            let ids = app
                .playlists
                .lock()
                .unwrap()
                .iter()
                .find(|item| item.name == name)
                .map(|item| item.ids.clone())
                .unwrap_or_default();
            let tracks = app.tracks.read().unwrap();
            let hits: Vec<&Track> = ids.iter().filter_map(|id| tracks.iter().find(|track| track.id == *id)).collect();
            respond_json(request, &serde_json::to_value(hits).unwrap())
        }
        (Method::Get, "/api/history") => {
            let history = app.history.lock().unwrap().clone();
            let tracks = app.tracks.read().unwrap();
            let hits: Vec<&Track> = history.iter().filter_map(|item| tracks.iter().find(|track| track.id == item.id)).collect();
            respond_json(request, &serde_json::to_value(hits).unwrap())
        }
        (Method::Post, "/api/history") => {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            let id = body.trim().to_string();
            if !id.is_empty() {
                let mut history = app.history.lock().unwrap();
                history.retain(|item| item.id != id);
                history.insert(0, HistoryItem { id, at: now_secs() });
                history.truncate(200);
                let snapshot = history.clone();
                drop(history);
                let _ = save_json(&app.data.join("history.json"), &snapshot);
            }
            respond_json(request, &serde_json::json!({"ok": true}))
        }
        (Method::Get, "/api/genres") => {
            let tracks = app.tracks.read().unwrap();
            respond_json(request, &group_counts(tracks.iter().map(|track| {
                if track.genre.trim().is_empty() { "未分类" } else { track.genre.as_str() }
            })))
        }
        (Method::Get, "/api/cache") => {
            respond_json(request, &cache_stats(&app))
        }
        (Method::Post, "/api/cache/clear") => {
            let kind = query_value(query, "kind").unwrap_or_else(|| "cache".into());
            let dir = match kind.as_str() {
                "covers" => app.data.join("covers"),
                "lyrics" => app.data.join("lyrics"),
                _ => app.data.join("cache"),
            };
            let _ = fs::remove_dir_all(&dir);
            let _ = fs::create_dir_all(&dir);
            respond_json(request, &serde_json::json!({"ok": true}))
        }
        (Method::Post, path) if path.starts_with("/api/playlists/delete/") => {
            let name = url_decode(path.trim_start_matches("/api/playlists/delete/"));
            let mut playlists = app.playlists.lock().unwrap();
            playlists.retain(|item| item.name != name);
            let snapshot = playlists.clone();
            drop(playlists);
            let _ = save_json(&app.data.join("playlists.json"), &snapshot);
            respond_json(request, &serde_json::json!({"ok": true}))
        }
        (Method::Post, "/api/rescan") => {
            start_scan(Arc::clone(&app));
            respond_json(request, &serde_json::json!({"ok": true}))
        }
        (Method::Post, "/api/update") => {
            start_update(Arc::clone(&app));
            respond_json(request, &serde_json::json!({"ok": true}))
        }
        (Method::Get, "/api/foldertree") => {
            let tracks = app.tracks.read().unwrap();
            respond_json(request, &folder_tree(&tracks))
        }
        (Method::Get, "/api/artists") => {
            let tracks = app.tracks.read().unwrap();
            respond_json(request, &group_counts(tracks.iter().map(|t| t.artist.as_str())))
        }
        (Method::Get, "/api/albums") => {
            let tracks = app.tracks.read().unwrap();
            respond_json(request, &album_groups(&tracks))
        }
        (Method::Get, "/api/list") => {
            let tracks = app.tracks.read().unwrap();
            respond_json(request, &filter_tracks(&tracks, query))
        }
        (Method::Get, path) if path.starts_with("/api/cover/") => {
            let id = path.trim_start_matches("/api/cover/");
            serve_cover(request, &app, id)
        }
        (Method::Get, path) if path.starts_with("/api/lyrics/") => {
            let id = path.trim_start_matches("/api/lyrics/");
            let provider = query_value(query, "provider");
            let refresh = query_value(query, "refresh").is_some();
            match lyrics_for(&app, id, provider.as_deref(), refresh) {
                Ok(value) => respond_json(request, &value),
                Err(err) => respond_text(request, 404, &format!("{err:#}")),
            }
        }
        (Method::Get, "/api/albuminfo") => {
            let artist = query_value(query, "artist").unwrap_or_default();
            let album = query_value(query, "album").unwrap_or_default();
            if artist.trim().is_empty() && album.trim().is_empty() {
                respond_json(request, &serde_json::json!({"found": false, "error": "missing album"}))
            } else {
                match album_info_for(&app, &artist, &album) {
                    Ok(value) => respond_json(request, &value),
                    Err(err) => respond_json(request, &serde_json::json!({"found": false, "error": format!("{err:#}")})),
                }
            }
        }
        (Method::Post, path) if path.starts_with("/api/rating/") => {
            let id = path.trim_start_matches("/api/rating/").to_string();
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            let rating = body.trim().parse::<u8>().unwrap_or(0).min(5);
            set_rating(&app, &id, rating);
            respond_json(request, &serde_json::json!({"ok": true, "rating": rating}))
        }
        (Method::Get, "/api/tracks") => {
            let ids = query_value(query, "ids").unwrap_or_default();
            let tracks = app.tracks.read().unwrap();
            let hits: Vec<&Track> = ids
                .split(',')
                .filter(|id| !id.is_empty())
                .filter_map(|id| tracks.iter().find(|track| track.id == id))
                .collect();
            respond_json(request, &serde_json::to_value(hits).unwrap())
        }
        (Method::Get, "/api/search") => {
            let q = query_value(query, "q").unwrap_or_default();
            let tracks = app.tracks.read().unwrap();
            let hits: Vec<&Track> = tracks
                .iter()
                .filter(|track| track_matches(track, &q))
                .take(200)
                .collect();
            respond_json(request, &serde_json::to_value(hits).unwrap_or(serde_json::Value::Null))
        }
        (Method::Get, path) if path.starts_with("/api/prepare/") => {
            let id = path.trim_start_matches("/api/prepare/");
            match prepare_track(&app, id) {
                Ok(info) => respond_json(request, &info),
                Err(err) => respond_text(request, 500, &format!("{err:#}")),
            }
        }
        (Method::Get, path) | (Method::Head, path) if path.starts_with("/stream/") => {
            let id = path.trim_start_matches("/stream/");
            stream_track(request, &app, id)
        }
        _ => respond_text(request, 404, "not found"),
    }
}

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let (mut i, mut j) = (0usize, 0usize);
    while i < ac.len() && j < bc.len() {
        if ac[i].is_ascii_digit() && bc[j].is_ascii_digit() {
            let si = i;
            while i < ac.len() && ac[i].is_ascii_digit() { i += 1; }
            let sj = j;
            while j < bc.len() && bc[j].is_ascii_digit() { j += 1; }
            let an: String = ac[si..i].iter().skip_while(|c| **c == '0').collect();
            let bn: String = bc[sj..j].iter().skip_while(|c| **c == '0').collect();
            let ord = an.len().cmp(&bn.len()).then_with(|| an.cmp(&bn));
            if ord != Ordering::Equal { return ord; }
            let zord = ac[si..i].len().cmp(&bc[sj..j].len());
            if zord != Ordering::Equal { return zord; }
        } else {
            let al = ac[i].to_lowercase().next().unwrap_or(ac[i]);
            let bl = bc[j].to_lowercase().next().unwrap_or(bc[j]);
            let ord = al.cmp(&bl);
            if ord != Ordering::Equal { return ord; }
            i += 1;
            j += 1;
        }
    }
    ac.len().cmp(&bc.len()).then_with(|| a.cmp(b))
}

#[derive(Default)]
struct FolderTreeNode {
    count: usize,
    children: std::collections::BTreeMap<String, FolderTreeNode>,
}

fn insert_folder_node(map: &mut std::collections::BTreeMap<String, FolderTreeNode>, parts: &[&str]) {
    let Some((first, rest)) = parts.split_first() else { return; };
    let node = map.entry((*first).to_string()).or_default();
    node.count += 1;
    if !rest.is_empty() {
        insert_folder_node(&mut node.children, rest);
    }
}

fn folder_tree_json(map: &std::collections::BTreeMap<String, FolderTreeNode>, parent: &str) -> Vec<serde_json::Value> {
    let mut names: Vec<&String> = map.keys().collect();
    names.sort_by(|a, b| natural_cmp(a, b));
    names.into_iter().map(|name| {
        let node = &map[name];
        let path = if parent.is_empty() { name.clone() } else { format!("{parent}/{name}") };
        serde_json::json!({
            "name": name,
            "path": path,
            "count": node.count,
            "children": folder_tree_json(&node.children, &path),
        })
    }).collect()
}

fn folder_tree(tracks: &[Track]) -> serde_json::Value {
    let mut root: std::collections::BTreeMap<String, FolderTreeNode> = std::collections::BTreeMap::new();
    for track in tracks {
        let parts: Vec<&str> = track.folder.split('/').filter(|part| !part.is_empty()).collect();
        if !parts.is_empty() {
            insert_folder_node(&mut root, &parts);
        }
    }
    serde_json::Value::Array(folder_tree_json(&root, ""))
}

fn track_matches(track: &Track, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return false;
    }
    track.title.to_lowercase().contains(&q)
        || track.artist.to_lowercase().contains(&q)
        || track.album.to_lowercase().contains(&q)
}

fn scan_library(app: &App) -> Result<Vec<Track>> {
    let mut tracks = Vec::new();
    for (root, label) in [(&app.music, "Music"), (&app.sacd, "SACD")] {
        if !root.is_dir() {
            continue;
        }
        scan_files(app, root, label, &mut tracks)?;
        scan_isos(app, root, label, &mut tracks)?;
    }
    sort_tracks(&mut tracks);
    Ok(tracks)
}

fn sort_tracks(tracks: &mut [Track]) {
    tracks.sort_by(track_order_cmp);
}

/// Disc order: folder, album, file, then CUE or SACD track number.
/// Title is only the last tiebreaker, so a CUE album is not sorted by song name.
fn track_order_cmp(a: &Track, b: &Track) -> std::cmp::Ordering {
    natural_cmp(&a.folder, &b.folder)
        .then_with(|| natural_cmp(&a.album, &b.album))
        .then_with(|| natural_cmp(source_file(&a.source), source_file(&b.source)))
        .then_with(|| source_disc_order(&a.source).cmp(&source_disc_order(&b.source)))
        .then_with(|| natural_cmp(&a.title, &b.title))
}

fn source_disc_order(source: &str) -> (u32, u32) {
    if let Some((_, number)) = source.split_once("|CUE|") {
        return (0, number.parse().unwrap_or(0));
    }
    if let Some((_, rest)) = source.split_once("|SACD|") {
        let mut parts = rest.split('|');
        let slot = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
        let track = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
        return (slot, track);
    }
    (0, 0)
}

fn scan_files(app: &App, root: &Path, label: &str, tracks: &mut Vec<Track>) -> Result<()> {
    for entry in WalkDir::new(root).into_iter().filter_entry(|e| !skip_entry(e)) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let Some(ext) = extension(path) else {
            continue;
        };
        if !AUDIO_EXT.contains(&ext.as_str()) {
            continue;
        }
        app.scanned_files.fetch_add(1, Ordering::Relaxed);
        tracks.push(audio_track(root, label, path, &ext));
    }
    Ok(())
}

fn audio_track(root: &Path, label: &str, path: &Path, ext: &str) -> Track {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let folder = folder_of(label, rel);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "未命名".into());
    let (artist, title) = split_artist_title(&stem);
    let (mtime, size) = file_stamp(path);
    Track {
        id: track_id(&path.to_string_lossy()),
        title,
        artist,
        album: path
            .parent()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        folder,
        format: ext.to_string(),
        duration_secs: 0.0,
        source: path.to_string_lossy().into_owned(),
        rating: 0,
        cover: String::new(),
        genre: String::new(),
        sample_rate_hz: 0,
        channels: 0,
        bit_depth: 0,
        rg_track_gain_db: None,
        rg_album_gain_db: None,
        rg_track_peak: None,
        rg_album_peak: None,
        cue_start: None,
        cue_end: None,
        mtime,
        size,
    }
}

fn scan_isos(app: &App, root: &Path, label: &str, tracks: &mut Vec<Track>) -> Result<()> {
    for entry in WalkDir::new(root).into_iter().filter_entry(|e| !skip_entry(e)) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        if !entry.file_type().is_file() || extension(entry.path()).as_deref() != Some("iso") {
            continue;
        }
        app.scanned_files.fetch_add(1, Ordering::Relaxed);
        tracks.extend(iso_tracks(root, label, entry.path()));
    }
    Ok(())
}

fn iso_tracks(root: &Path, label: &str, path: &Path) -> Vec<Track> {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let folder = format!("{label}/{}", rel.to_string_lossy().replace('\\', "/"));
    let (mtime, size) = file_stamp(path);
    match list_sacd_tracks(path) {
        Ok(found) => found
            .into_iter()
            .map(|item| {
                let source = format!("{}|SACD|{}|{}", path.display(), item.area_slot, item.track);
                Track {
                    id: track_id(&source),
                    title: item.title,
                    artist: item.artist,
                    album: item.album,
                    folder: folder.clone(),
                    format: if item.area_slot == 1 {
                        "iso-mch".into()
                    } else {
                        "iso".into()
                    },
                    duration_secs: item.duration_secs,
                    source,
                    rating: 0,
                    cover: String::new(),
                    genre: "SACD".into(),
                    sample_rate_hz: 2_822_400,
                    channels: if item.area_slot == 1 { 6 } else { 2 },
                    bit_depth: 1,
                    rg_track_gain_db: None,
                    rg_album_gain_db: None,
                    rg_track_peak: None,
                    rg_album_peak: None,
                    cue_start: None,
                    cue_end: None,
                    mtime,
                    size,
                }
            })
            .collect(),
        Err(err) => {
            eprintln!("skip ISO {}: {err:#}", path.display());
            Vec::new()
        }
    }
}

struct DiskFile {
    key: String,
    path: PathBuf,
    root: PathBuf,
    label: String,
    mtime: u64,
    size: u64,
}

/// Unicode-normalized path key. The desktop library stored macOS-style
/// decomposed names (NFD) while the NAS filesystem uses composed names (NFC),
/// so both sides are compared in NFC form.
fn nfc_key(text: &str) -> String {
    icu_normalizer::ComposingNormalizer::new_nfc().normalize(text).into_owned()
}

fn file_stamp(path: &Path) -> (u64, u64) {
    let Ok(meta) = fs::metadata(path) else {
        return (0, 0);
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (mtime, meta.len())
}

fn base_source_path(source: &str) -> &str {
    let base = source.split("|CUE|").next().unwrap_or(source);
    base.split("|SACD|").next().unwrap_or(base)
}

fn with_base_path(source: &str, new_base: &str) -> String {
    let old_base = base_source_path(source);
    if old_base == source {
        new_base.to_string()
    } else {
        format!("{new_base}{}", &source[old_base.len()..])
    }
}

fn list_disk_files(app: &App) -> Vec<DiskFile> {
    let mut files = Vec::new();
    for (root, label) in [(&app.music, "Music"), (&app.sacd, "SACD")] {
        if !root.is_dir() {
            continue;
        }
        for entry in WalkDir::new(root).into_iter().filter_entry(|e| !skip_entry(e)) {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let Some(ext) = extension(path) else {
                continue;
            };
            if !AUDIO_EXT.contains(&ext.as_str()) && ext != "iso" {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let path_text = path.to_string_lossy().into_owned();
            files.push(DiskFile {
                key: nfc_key(&path_text),
                path: path.to_path_buf(),
                root: root.to_path_buf(),
                label: label.to_string(),
                mtime,
                size: meta.len(),
            });
        }
    }
    files
}

fn scan_disk_file(file: &DiskFile) -> Vec<Track> {
    let is_iso = extension(&file.path).as_deref() == Some("iso");
    if is_iso {
        return iso_tracks(&file.root, &file.label, &file.path);
    }
    let Some(ext) = extension(&file.path) else {
        return Vec::new();
    };
    vec![audio_track(&file.root, &file.label, &file.path, &ext)]
}

fn rating_map(tracks: &[Track]) -> std::collections::HashMap<String, u8> {
    tracks
        .iter()
        .filter(|track| track.rating > 0)
        .map(|track| (track.id.clone(), track.rating))
        .collect()
}

fn restore_ratings(tracks: &mut [Track], ratings: &std::collections::HashMap<String, u8>) -> bool {
    let mut changed = false;
    for track in tracks.iter_mut() {
        if track.rating == 0 {
            if let Some(rating) = ratings.get(&track.id) {
                track.rating = *rating;
                changed = true;
            }
        }
    }
    changed
}

fn update_library(app: &App) -> Result<serde_json::Value> {
    let existing: Vec<Track> = app.tracks.read().unwrap().clone();
    let old_ids: std::collections::HashSet<String> = existing.iter().map(|track| track.id.clone()).collect();
    let old_ratings = rating_map(&existing);
    let mut by_key: std::collections::HashMap<String, Vec<Track>> = std::collections::HashMap::new();
    for track in &existing {
        by_key.entry(nfc_key(base_source_path(&track.source))).or_default().push(track.clone());
    }
    drop(existing);

    let disk = list_disk_files(app);
    let mut disk_keys = std::collections::HashSet::with_capacity(disk.len());
    let mut kept: Vec<Track> = Vec::with_capacity(by_key.values().map(Vec::len).sum());
    let mut fresh: Vec<Track> = Vec::new();
    let mut changed_files = 0usize;
    let mut fixed_files = 0usize;

    for file in &disk {
        app.scanned_files.fetch_add(1, Ordering::Relaxed);
        if !disk_keys.insert(file.key.clone()) {
            continue;
        }
        let path_text = file.path.to_string_lossy().into_owned();
        let Some(group) = by_key.get(&file.key) else {
            fresh.extend(scan_disk_file(file));
            continue;
        };
        let old_base = base_source_path(&group[0].source);
        let path_changed = old_base != path_text;
        let stamp_changed = group[0].mtime != 0
            && (group[0].mtime != file.mtime || group[0].size != file.size);
        if stamp_changed {
            changed_files += 1;
            fresh.extend(scan_disk_file(file));
            continue;
        }
        if path_changed {
            fixed_files += 1;
        }
        let fixed_folder = if path_changed {
            let sample = &group[0].source;
            if sample.contains("|SACD|") {
                folder_from_source(&format!("{path_text}|SACD|"), &app.music, &app.sacd)
            } else {
                folder_from_source(&path_text, &app.music, &app.sacd)
            }
        } else {
            String::new()
        };
        for mut track in group.iter().cloned() {
            track.mtime = file.mtime;
            track.size = file.size;
            if path_changed {
                track.source = with_base_path(&track.source, &path_text);
                track.folder = fixed_folder.clone();
            }
            kept.push(track);
        }
    }

    let mut tracks = kept;
    tracks.extend(fresh);
    if let Some(expanded) = expanded_cues(&tracks) {
        tracks = expanded;
    }
    restore_ratings(&mut tracks, &old_ratings);
    sort_tracks(&mut tracks);
    let new_ids: std::collections::HashSet<&str> = tracks.iter().map(|track| track.id.as_str()).collect();
    let added = new_ids.iter().filter(|id| !old_ids.contains(**id)).count();
    let removed = old_ids.iter().filter(|id| !new_ids.contains(id.as_str())).count();
    save_library(&app.data, &tracks)?;
    *app.tracks.write().unwrap() = tracks.clone();
    Ok(serde_json::json!({
        "at": now_secs(),
        "kind": "update",
        "tracks": tracks.len(),
        "added": added,
        "removed": removed,
        "changed": changed_files,
        "fixed_paths": fixed_files,
    }))
}

fn skip_entry(entry: &walkdir::DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    if name == "#recycle" || name == "@eaDir" || name == "cache" || name == "@Recycle" || name.starts_with("._") {
        return true;
    }
    if name.starts_with('.') {
        // Some albums live in dot-named folders (for example ". 1", ". 2") or
        // start with a dot themselves. Walk folders, and keep hidden files only
        // when they are audio or ISO files.
        if entry.file_type().is_dir() {
            return false;
        }
        return match extension(entry.path()) {
            Some(ext) => !AUDIO_EXT.contains(&ext.as_str()) && ext != "iso",
            None => true,
        };
    }
    false
}

fn folder_of(label: &str, rel: &Path) -> String {
    let parent = rel.parent().map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
    if parent.is_empty() {
        label.to_string()
    } else {
        format!("{label}/{parent}")
    }
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}

fn split_artist_title(stem: &str) -> (String, String) {
    if let Some((artist, title)) = stem.split_once(" - ") {
        (artist.trim().to_string(), title.trim().to_string())
    } else {
        (String::new(), stem.to_string())
    }
}

fn track_id(source: &str) -> String {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

struct SacdItem {
    area_slot: u8,
    track: u8,
    title: String,
    artist: String,
    album: String,
    duration_secs: f64,
}

fn list_sacd_tracks(iso: &Path) -> Result<Vec<SacdItem>> {
    let file = File::open(iso).with_context(|| format!("open {}", iso.display()))?;
    let disc = Disc::open(BufReader::with_capacity(1 << 20, file)).map_err(|e| anyhow!("SACD open: {e}"))?;
    let toc = disc.toc().clone();
    let album = toc
        .master
        .text
        .album_title
        .clone()
        .or_else(|| toc.master.text.disc_title.clone())
        .unwrap_or_else(|| {
            iso.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "SACD".into())
        });
    let disc_artist = toc.master.text.disc_artist.clone().unwrap_or_default();
    let album_artist = toc.master.text.album_artist.clone().unwrap_or_default();
    let mut areas: Vec<_> = toc.areas.iter().collect();
    areas.sort_by_key(|area| match area.slot {
        Slot::TwoChannel => 0u8,
        Slot::Multichannel => 1u8,
    });
    let mut out = Vec::new();
    for area in areas {
        let area_slot = match area.slot {
            Slot::TwoChannel => 0,
            Slot::Multichannel => 1,
        };
        let area_album = if area_slot == 1 {
            format!("{album}（多声道 {} 声道）", area.channel_count)
        } else {
            album.clone()
        };
        for track in &area.tracks {
            let title = track
                .text
                .title
                .clone()
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| format!("Track {}", track.number));
            let artist = track
                .text
                .performer
                .clone()
                .filter(|value| !value.trim().is_empty())
                .or_else(|| {
                    if disc_artist.trim().is_empty() {
                        None
                    } else {
                        Some(disc_artist.clone())
                    }
                })
                .unwrap_or_else(|| album_artist.clone());
            out.push(SacdItem {
                area_slot,
                track: track.number,
                title,
                artist,
                album: area_album.clone(),
                duration_secs: track.duration_frames as f64 / 75.0,
            });
        }
    }
    if out.is_empty() {
        return Err(anyhow!("SACD ISO has no tracks"));
    }
    Ok(out)
}

fn prepare_track(app: &App, id: &str) -> Result<serde_json::Value> {
    let track = find_track(app, id)?;
    let path = playable_path(app, &track)?;
    let mime = mime_for(&path);
    Ok(serde_json::json!({
        "id": track.id,
        "title": track.title,
        "artist": track.artist,
        "album": track.album,
        "format": track.format,
        "mime": mime,
        "url": format!("/stream/{}", track.id),
        // Cue splits of one image share the decoded file, so the player can
        // seek inside it instead of reloading from the start of the disc.
        "media_key": if track.source.contains("|CUE|") {
            track_id(source_file(&track.source))
        } else {
            track.id.clone()
        },
        "cue_start": track.cue_start,
        "cue_end": track.cue_end,
        "sample_rate_hz": track.sample_rate_hz,
        "bit_depth": track.bit_depth,
        "channels": track.channels,
        "rg_track_gain_db": track.rg_track_gain_db,
        "rg_album_gain_db": track.rg_album_gain_db,
        "rg_track_peak": track.rg_track_peak,
        "rg_album_peak": track.rg_album_peak,
    }))
}

fn find_track(app: &App, id: &str) -> Result<Track> {
    app.tracks
        .read()
        .unwrap()
        .iter()
        .find(|track| track.id == id)
        .cloned()
        .ok_or_else(|| anyhow!("track not found"))
}

fn playable_path(app: &App, track: &Track) -> Result<PathBuf> {
    let source_file = source_file(&track.source);
    if track.cue_start.is_some() && DIRECT_EXT.contains(&track.format.as_str()) {
        return Ok(PathBuf::from(source_file));
    }
    if track.cue_start.is_none() && DIRECT_EXT.contains(&track.format.as_str()) {
        return Ok(PathBuf::from(&track.source));
    }
    let cache_key = if track.format.starts_with("iso") {
        track.id.clone()
    } else {
        track_id(source_file)
    };
    let cached = app.data.join("cache").join(format!("{cache_key}.flac"));
    if cached.is_file() {
        return Ok(cached);
    }
    let _guard = app.convert_lock.lock().unwrap();
    if cached.is_file() {
        return Ok(cached);
    }
    fs::create_dir_all(cached.parent().unwrap())?;
    let tmp = cached.with_extension("part.flac");
    if track.format.starts_with("iso") {
        let wav = app.data.join("cache").join(format!("{cache_key}.wav"));
        decode_sacd_to_wav(&track.source, &wav)?;
        ffmpeg_to_flac(&wav, &tmp)?;
        let _ = fs::remove_file(&wav);
    } else {
        ffmpeg_to_flac(Path::new(source_file), &tmp)?;
    }
    fs::rename(&tmp, &cached)?;
    trim_cache(&app);
    Ok(cached)
}

fn ffmpeg_to_flac(input: &Path, output: &Path) -> Result<()> {
    let status = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-i",
            &input.to_string_lossy(),
            "-vn",
            "-ac",
            "2",
            "-ar",
            "88200",
            "-c:a",
            "flac",
            "-f",
            "flac",
        ])
        .arg(output)
        .status()
        .context("start ffmpeg")?;
    if !status.success() {
        return Err(anyhow!("ffmpeg failed for {}", input.display()));
    }
    Ok(())
}

fn decode_sacd_to_wav(source: &str, wav: &Path) -> Result<()> {
    let (iso, area_slot, track) = parse_sacd_source(source)?;
    let file = File::open(&iso).with_context(|| format!("open {}", iso.display()))?;
    let mut disc = Disc::open(BufReader::with_capacity(1 << 20, file)).map_err(|e| anyhow!("SACD open: {e}"))?;
    let slot = if area_slot == 1 {
        Slot::Multichannel
    } else {
        Slot::TwoChannel
    };
    let channels = disc
        .toc()
        .area(slot)
        .map(|area| area.channel_count.clamp(1, 6))
        .ok_or_else(|| anyhow!("SACD area missing"))?;
    let mut conv = Converter::new(
        PcmConfig::new(PcmRate::Hz88200, Cutoff::Standard, channels).with_filter(Filter::Fast),
    )
    .map_err(|e| anyhow!("PCM converter: {e}"))?;
    let spf = conv.samples_per_frame();
    let ch_usize = usize::from(channels);
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut iter = disc
        .track_audio(slot, u32::from(track))
        .map_err(|e| anyhow!("SACD track: {e}"))?;
    let mut prev: Option<Vec<u8>> = None;
    let mut cur = match iter.next() {
        Some(Ok(frame)) => Some(frame.data),
        Some(Err(err)) => return Err(anyhow!("SACD frame: {err}")),
        None => None,
    };
    let mut next = match iter.next() {
        Some(Ok(frame)) => Some(frame.data),
        Some(Err(err)) => return Err(anyhow!("SACD frame: {err}")),
        None => None,
    };
    let mut frame_no = 0u64;
    while let Some(current) = cur.take() {
        let one = [current.as_slice()];
        let run = Run::new(&one[..])
            .with_before(prev.as_deref())
            .with_after(next.as_deref())
            .at_frame(frame_no);
        let mut chunk = vec![0u8; spf * ch_usize * 3];
        conv.convert(run, PcmOut::S24le(&mut chunk), None)
            .map_err(|e| anyhow!("frame PCM: {e}"))?;
        let mut chans: Vec<Vec<f32>> = (0..ch_usize).map(|_| Vec::with_capacity(spf)).collect();
        for i in 0..spf {
            for (c, out) in chans.iter_mut().enumerate() {
                let at = (i * ch_usize + c) * 3;
                out.push(s24_sample(&chunk[at..at + 3]));
            }
        }
        let (l, r) = downmix_to_stereo(&chans);
        left.extend_from_slice(&l);
        right.extend_from_slice(&r);
        prev = Some(current);
        cur = next.take();
        next = match iter.next() {
            Some(Ok(frame)) => Some(frame.data),
            Some(Err(err)) => return Err(anyhow!("SACD frame: {err}")),
            None => None,
        };
        frame_no += 1;
    }
    if left.is_empty() {
        return Err(anyhow!("SACD track produced no audio"));
    }
    write_wav_f32_stereo(wav, 88_200, &left, &right)
}

fn s24_sample(bytes: &[u8]) -> f32 {
    let value = i32::from(bytes[0]) | (i32::from(bytes[1]) << 8) | (i32::from(bytes[2]) << 16);
    let value = if value & 0x80_0000 != 0 {
        value | !0xFF_FFFF
    } else {
        value
    };
    value as f32 / 8_388_608.0
}

fn downmix_to_stereo(chans: &[Vec<f32>]) -> (Vec<f32>, Vec<f32>) {
    if chans.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let frames = chans[0].len();
    if chans.len() == 1 {
        return (chans[0].clone(), chans[0].clone());
    }
    if chans.len() == 2 {
        return (chans[0].clone(), chans[1].clone());
    }
    const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for i in 0..frames {
        let fl = chans[0][i];
        let fr = chans[1][i];
        let c = chans.get(2).map(|ch| ch[i]).unwrap_or(0.0);
        let sl = if chans.len() >= 6 {
            chans[4][i]
        } else {
            chans.get(2).map(|ch| ch[i]).unwrap_or(0.0)
        };
        let sr = if chans.len() >= 6 {
            chans[5][i]
        } else {
            chans.get(3).map(|ch| ch[i]).unwrap_or(0.0)
        };
        left.push((fl + SIDE * c + SIDE * sl).clamp(-1.0, 1.0));
        right.push((fr + SIDE * c + SIDE * sr).clamp(-1.0, 1.0));
    }
    (left, right)
}

fn write_wav_f32_stereo(path: &Path, sample_rate: u32, left: &[f32], right: &[f32]) -> Result<()> {
    let frames = left.len().min(right.len());
    let data_bytes = frames * 2 * 4;
    let mut out = Vec::with_capacity(44 + data_bytes);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2 * 4).to_le_bytes());
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    for i in 0..frames {
        out.extend_from_slice(&left[i].to_le_bytes());
        out.extend_from_slice(&right[i].to_le_bytes());
    }
    fs::write(path, out).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

fn stream_track(request: Request, app: &App, id: &str) -> Result<()> {
    let track = find_track(app, id)?;
    let path = playable_path(app, &track)?;
    let mime = mime_for(&path);
    serve_file(request, &path, mime)
}

fn mime_for(path: &Path) -> &'static str {
    match extension(path).as_deref() {
        Some("flac") => "audio/flac",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("m4a") | Some("aac") => "audio/mp4",
        Some("aiff") | Some("aif") => "audio/aiff",
        _ => "application/octet-stream",
    }
}

fn serve_file(request: Request, path: &Path, mime: &str) -> Result<()> {
    let mut file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let len = file.metadata()?.len();
    let range = request
        .headers()
        .iter()
        .find(|header| header.field.equiv("Range"))
        .map(|header| header.value.as_str().to_string());
    let (status, start, end) = parse_range(range.as_deref(), len);
    let count = end.saturating_sub(start).saturating_add(1);
    file.seek(SeekFrom::Start(start))?;
    let mut headers = vec![
        Header::from_bytes("Content-Type", mime).unwrap(),
        Header::from_bytes("Accept-Ranges", "bytes").unwrap(),
        Header::from_bytes("Content-Length", count.to_string()).unwrap(),
        Header::from_bytes("Cache-Control", "no-store").unwrap(),
    ];
    if status == 206 {
        headers.push(Header::from_bytes("Content-Range", format!("bytes {start}-{end}/{len}")).unwrap());
    }
    if request.method() == &Method::Head {
        let response = Response::new(StatusCode(status), headers, std::io::empty(), Some(0), None);
        request.respond(response)?;
        return Ok(());
    }
    let response = Response::new(
        StatusCode(status),
        headers,
        file.take(count),
        Some(count as usize),
        None,
    );
    request.respond(response)?;
    Ok(())
}

fn parse_range(range: Option<&str>, len: u64) -> (u16, u64, u64) {
    let Some(range) = range.and_then(|value| value.strip_prefix("bytes=")) else {
        return (200, 0, len.saturating_sub(1));
    };
    let (start_text, end_text) = range.split_once('-').unwrap_or((range, ""));
    let start = start_text.parse::<u64>().unwrap_or(0).min(len.saturating_sub(1));
    let end = if end_text.is_empty() {
        len.saturating_sub(1)
    } else {
        end_text.parse::<u64>().unwrap_or(len.saturating_sub(1)).min(len.saturating_sub(1))
    };
    if start > end {
        (200, 0, len.saturating_sub(1))
    } else {
        (206, start, end)
    }
}

fn parse_sacd_source(source: &str) -> Result<(PathBuf, u8, u8)> {
    if let Some((iso, rest)) = source.split_once("|SACD|") {
        let mut parts = rest.split('|');
        let area: u8 = parts.next().ok_or_else(|| anyhow!("bad SACD source"))?.parse()?;
        let track: u8 = parts.next().ok_or_else(|| anyhow!("bad SACD source"))?.parse()?;
        return Ok((PathBuf::from(iso), area, track));
    }
    let mut parts = source.rsplitn(3, '|');
    let track: u8 = parts.next().ok_or_else(|| anyhow!("bad SACD source"))?.parse()?;
    let area: u8 = parts.next().ok_or_else(|| anyhow!("bad SACD source"))?.parse()?;
    let iso = PathBuf::from(parts.next().ok_or_else(|| anyhow!("bad SACD source"))?);
    Ok((iso, area, track))
}

#[derive(Deserialize)]
struct DesktopLibraryFile {
    library: DesktopLibrary,
}

#[derive(Deserialize)]
struct DesktopLibrary {
    tracks: Vec<DesktopTrack>,
}

#[derive(Deserialize)]
struct DesktopTrack {
    path: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    album: String,
    #[serde(default)]
    duration_secs: f64,
    #[serde(default)]
    rating: u8,
    #[serde(default)]
    cover: Option<String>,
    #[serde(default)]
    genre: String,
    #[serde(default)]
    sample_rate_hz: u32,
    #[serde(default)]
    channels: u8,
    #[serde(default)]
    bit_depth: u8,
    #[serde(default)]
    rg_track_gain_db: Option<f32>,
    #[serde(default)]
    rg_album_gain_db: Option<f32>,
    #[serde(default)]
    rg_track_peak: Option<f32>,
    #[serde(default)]
    rg_album_peak: Option<f32>,
}

fn import_desktop_library(app: &App) -> Result<Vec<Track>> {
    let path = std::env::var("CHIFI_DESKTOP_LIBRARY").unwrap_or_default();
    if path.is_empty() {
        return Err(anyhow!("no desktop library"));
    }
    let text = fs::read_to_string(&path).with_context(|| format!("read {path}"))?;
    let file: DesktopLibraryFile = serde_json::from_str(&text)?;
    let mut tracks = Vec::with_capacity(file.library.tracks.len());
    for item in file.library.tracks {
        let source = remap_desktop_path(&item.path, &app.music, &app.sacd);
        let format = if source.contains("|SACD|") {
            if source.ends_with("|1") || source.contains("|SACD|1|") {
                "iso-mch".into()
            } else {
                "iso".into()
            }
        } else {
            extension(Path::new(&source)).unwrap_or_else(|| "audio".into())
        };
        let folder = folder_from_source(&source, &app.music, &app.sacd);
        tracks.push(Track {
            id: track_id(&source),
            title: if item.title.is_empty() { "未命名".into() } else { item.title },
            artist: item.artist,
            album: item.album,
            folder,
            format,
            duration_secs: item.duration_secs,
            source,
            rating: item.rating.min(5),
            cover: item
                .cover
                .map(|cover| remap_fs(&cover, &app.music, &app.sacd))
                .unwrap_or_default(),
            genre: item.genre,
            sample_rate_hz: item.sample_rate_hz,
            channels: item.channels,
            bit_depth: item.bit_depth,
            rg_track_gain_db: item.rg_track_gain_db,
            rg_album_gain_db: item.rg_album_gain_db,
            rg_track_peak: item.rg_track_peak,
            rg_album_peak: item.rg_album_peak,
            cue_start: None,
            cue_end: None,
            mtime: 0,
            size: 0,
        });
    }
    if tracks.is_empty() {
        return Err(anyhow!("desktop library is empty"));
    }
    Ok(tracks)
}

fn remap_desktop_path(path: &str, music: &Path, sacd: &Path) -> String {
    if let Some((iso, rest)) = path.split_once("|SACD|") {
        return format!("{}|SACD|{rest}", remap_fs(iso, music, sacd));
    }
    remap_fs(path, music, sacd)
}

fn remap_fs(path: &str, music: &Path, sacd: &Path) -> String {
    if let Some(rest) = path.strip_prefix("/Volumes/Music/") {
        return music.join(rest).to_string_lossy().into_owned();
    }
    if let Some(rest) = path.strip_prefix("/Volumes/SACD/") {
        return sacd.join(rest).to_string_lossy().into_owned();
    }
    path.to_string()
}

fn folder_from_source(source: &str, music: &Path, sacd: &Path) -> String {
    let file = source.split("|SACD|").next().unwrap_or(source);
    let path = Path::new(file);
    if source.contains("|SACD|") {
        let rel = path
            .strip_prefix(sacd)
            .or_else(|_| path.strip_prefix(music))
            .unwrap_or(path);
        let label = if path.starts_with(sacd) { "SACD" } else { "Music" };
        return format!("{label}/{}", rel.to_string_lossy().replace('\\', "/"));
    }
    let (label, root) = if path.starts_with(sacd) {
        ("SACD", sacd)
    } else {
        ("Music", music)
    };
    let rel = path.strip_prefix(root).unwrap_or(path);
    folder_of(label, rel)
}

fn group_counts<'a>(names: impl Iterator<Item = &'a str>) -> serde_json::Value {
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    for name in names {
        let key = if name.trim().is_empty() { "未知艺人" } else { name };
        *counts.entry(key.to_string()).or_default() += 1;
    }
    let mut items: Vec<_> = counts
        .into_iter()
        .map(|(name, count)| serde_json::json!({"name": name, "count": count}))
        .collect();
    items.sort_by(|a, b| natural_cmp(a.get("name").and_then(|v| v.as_str()).unwrap_or(""), b.get("name").and_then(|v| v.as_str()).unwrap_or("")));
    serde_json::Value::Array(items)
}

fn album_groups(tracks: &[Track]) -> serde_json::Value {
    let mut counts = std::collections::BTreeMap::<(String, String), usize>::new();
    for track in tracks {
        let artist = if track.artist.trim().is_empty() {
            "未知艺人".to_string()
        } else {
            track.artist.clone()
        };
        let album = if track.album.trim().is_empty() {
            "未知专辑".to_string()
        } else {
            track.album.clone()
        };
        *counts.entry((artist, album)).or_default() += 1;
    }
    let mut items: Vec<_> = counts
        .into_iter()
        .map(|((artist, album), count)| serde_json::json!({"artist": artist, "album": album, "count": count}))
        .collect();
    items.sort_by(|a, b| {
        let aa = a.get("artist").and_then(|v| v.as_str()).unwrap_or("");
        let ba = b.get("artist").and_then(|v| v.as_str()).unwrap_or("");
        let al = a.get("album").and_then(|v| v.as_str()).unwrap_or("");
        let bl = b.get("album").and_then(|v| v.as_str()).unwrap_or("");
        natural_cmp(aa, ba).then_with(|| natural_cmp(al, bl))
    });
    serde_json::Value::Array(items)
}

fn filter_tracks(tracks: &[Track], query: &str) -> serde_json::Value {
    let artist = query_value(query, "artist");
    let album = query_value(query, "album");
    let genre = query_value(query, "genre");
    let format = query_value(query, "format");
    let folder_filter = query_value(query, "folder");
    let favorites = query_value(query, "favorites").as_deref() == Some("1");
    let offset = query_value(query, "offset").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
    let limit = query_value(query, "limit").and_then(|v| v.parse::<usize>().ok()).unwrap_or(400).min(2000);
    let mut hits: Vec<&Track> = tracks
        .iter()
        .filter(|track| {
            if favorites && track.rating < 1 {
                return false;
            }
            if let Some(artist) = artist.as_deref() {
                let name = if track.artist.trim().is_empty() { "未知艺人" } else { track.artist.as_str() };
                if name != artist {
                    return false;
                }
            }
            if let Some(album) = album.as_deref() {
                let name = if track.album.trim().is_empty() { "未知专辑" } else { track.album.as_str() };
                if name != album {
                    return false;
                }
            }
            if let Some(genre) = genre.as_deref() {
                let name = if track.genre.trim().is_empty() { "未分类" } else { track.genre.as_str() };
                if name != genre {
                    return false;
                }
            }
            if let Some(folder) = folder_filter.as_deref() {
                let prefix = format!("{folder}/");
                if track.folder != folder && !track.folder.starts_with(&prefix) {
                    return false;
                }
            }
            if let Some(format) = format.as_deref() {
                if !track.format.eq_ignore_ascii_case(format) {
                    return false;
                }
            }
            true
        })
        .collect();
    let sort = query_value(query, "sort");
    if sort.is_none() && (folder_filter.is_some() || album.is_some()) {
        hits.sort_by(|a, b| track_order_cmp(a, b));
    } else {
        match sort.as_deref() {
            Some("artist") => hits.sort_by(|a, b| natural_cmp(&a.artist, &b.artist).then_with(|| track_order_cmp(a, b))),
            Some("album") => hits.sort_by(|a, b| track_order_cmp(a, b)),
            Some("duration") => hits.sort_by(|a, b| a.duration_secs.partial_cmp(&b.duration_secs).unwrap_or(std::cmp::Ordering::Equal)),
            _ => hits.sort_by(|a, b| natural_cmp(&a.title, &b.title)),
        }
    }
    let total = hits.len();
    let page: Vec<&Track> = hits.into_iter().skip(offset).take(limit).collect();
    serde_json::json!({"total": total, "tracks": page})
}

fn set_rating(app: &App, id: &str, rating: u8) {
    let mut tracks = app.tracks.write().unwrap();
    if let Some(track) = tracks.iter_mut().find(|track| track.id == id) {
        track.rating = rating;
    }
    let snapshot = tracks.clone();
    drop(tracks);
    let _ = save_library(&app.data, &snapshot);
}

fn serve_cover(request: Request, app: &App, id: &str) -> Result<()> {
    let track = find_track(app, id)?;
    let path = extracted_cover(app, &track)
        .or_else(|| fetch_online_cover(app, &track))
        .ok_or_else(|| anyhow!("no cover"))?;
    let mime = match extension(&path).as_deref() {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        _ => "image/jpeg",
    };
    serve_file(request, &path, mime)
}

fn find_cover_in_dir(folder: &Path) -> Option<PathBuf> {
    for name in [
        "cover.jpg", "cover.jpeg", "cover.png", "cover.webp", "folder.jpg", "folder.jpeg",
        "folder.png", "folder.webp", "front.jpg", "front.jpeg", "front.png", "album.jpg",
        "albumart.jpg", "artwork.jpg",
    ] {
        let path = folder.join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    let entries = fs::read_dir(folder).ok()?;
    let mut loose: Vec<(u8, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = extension(&path).unwrap_or_default().to_lowercase();
        if !matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp") {
            continue;
        }
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
        let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&name);
        let rank = if matches!(stem, "cover" | "folder" | "front" | "album" | "albumart" | "artwork") {
            0
        } else if stem.contains("cover") || stem.contains("front") || stem.contains("folder") || stem.contains("artwork") || stem.contains("album") {
            1
        } else {
            continue;
        };
        loose.push((rank, path));
    }
    loose.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    loose.into_iter().next().map(|(_, path)| path)
}

fn cover_path(track: &Track) -> Option<PathBuf> {
    if !track.cover.is_empty() {
        let mapped = PathBuf::from(&track.cover);
        if mapped.is_file() {
            return Some(mapped);
        }
    }
    let file = source_file(&track.source);
    let source_folder = Path::new(file).parent();
    if let Some(folder) = source_folder {
        if let Some(path) = find_cover_in_dir(folder) {
            return Some(path);
        }
    }
    if !track.folder.is_empty() {
        let folder = Path::new(&track.folder);
        if folder.is_dir() {
            if let Some(path) = find_cover_in_dir(folder) {
                return Some(path);
            }
        }
    }
    if let Some(parent) = source_folder.and_then(|folder| folder.parent()) {
        if let Some(path) = find_cover_in_dir(parent) {
            return Some(path);
        }
    }
    None
}

fn cover_cache_key(track: &Track) -> String {
    let artist = track.artist.trim().to_lowercase();
    let album = track.album.trim().to_lowercase();
    if album.is_empty() {
        track_id(&format!("onlinecover|track|{}", track.id))
    } else {
        track_id(&format!("onlinecover|{}|{}", artist, album))
    }
}

fn online_cover_cached(app: &App, track: &Track) -> Option<PathBuf> {
    let key = cover_cache_key(track);
    let dir = app.data.join("covers");
    for ext in ["jpg", "jpeg", "png", "webp"] {
        let path = dir.join(format!("{key}.online.{ext}"));
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn extracted_cover(app: &App, track: &Track) -> Option<PathBuf> {
    if let Some(path) = cover_path(track) {
        return Some(path);
    }
    let cached = app.data.join("covers").join(format!("{}.jpg", track_id(source_file(&track.source))));
    if cached.is_file() {
        return Some(cached);
    }
    if let Some(path) = online_cover_cached(app, track) {
        return Some(path);
    }
    let input = source_file(&track.source);
    if !Path::new(input).is_file() {
        return None;
    }
    if track.format.starts_with("iso") || track.source.contains("|SACD|") || extension(Path::new(input)).map(|e| e.eq_ignore_ascii_case("iso")).unwrap_or(false) {
        return None;
    }
    let _ = fs::create_dir_all(app.data.join("covers"));
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i", input, "-an", "-vcodec", "copy"])
        .arg(&cached)
        .status()
        .ok()?;
    if status.success() && cached.is_file() {
        Some(cached)
    } else {
        let _ = fs::remove_file(&cached);
        None
    }
}

fn download_cover_bytes(url: &str) -> Option<Vec<u8>> {
    let response = ureq::get(url)
        .set("User-Agent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 Chrome/120 Safari/537.36")
        .set("Referer", "https://y.qq.com/")
        .timeout(std::time::Duration::from_secs(10))
        .call()
        .ok()?;
    let mut bytes = Vec::new();
    response.into_reader().take(8 * 1024 * 1024).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn is_image_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xff, 0xd8]) || bytes.starts_with(&[0x89, b'P', b'N', b'G'])
        || (bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

fn cover_ext(bytes: &[u8], _url: &str) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        return "png";
    }
    if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "webp";
    }
    "jpg"
}

fn fetch_online_cover(app: &App, track: &Track) -> Option<PathBuf> {
    if let Some(path) = online_cover_cached(app, track) {
        return Some(path);
    }
    let key = cover_cache_key(track);
    let dir = app.data.join("covers");
    let miss = dir.join(format!("{key}.online.miss"));
    if miss.is_file() {
        return None;
    }
    let artist = track.artist.trim();
    let album = track.album.trim();
    let fetchers: [fn(&str, &str) -> Option<String>; 3] = [
        itunes_cover_url,
        qq_cover_url,
        netease_cover_url,
    ];
    for fetcher in fetchers {
        let Some(url) = fetcher(artist, album) else { continue; };
        let Some(bytes) = download_cover_bytes(&url) else { continue; };
        if bytes.len() < 256 || !is_image_bytes(&bytes) {
            continue;
        }
        let _ = fs::create_dir_all(&dir);
        let path = dir.join(format!("{key}.online.{}", cover_ext(&bytes, &url)));
        if fs::write(&path, &bytes).is_ok() {
            let _ = fs::remove_file(&miss);
            return Some(path);
        }
    }
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(&miss, b"0");
    None
}

fn cover_search_queries(artist: &str, album: &str) -> Vec<String> {
    let mut queries = album_search_queries(artist, album);
    if queries.is_empty() {
        let fallback = if album.is_empty() { artist } else { album };
        if !fallback.trim().is_empty() {
            queries.push(fallback.trim().to_string());
        }
    }
    queries.truncate(2);
    queries
}

fn itunes_cover_url(artist: &str, album: &str) -> Option<String> {
    for term in cover_search_queries(artist, album) {
        let url = format!(
            "https://itunes.apple.com/search?term={}&entity=album&limit=8",
            urlencoding_lite(&term)
        );
        let Ok(value) = get_json_timeout(&url, "https://itunes.apple.com/", 3) else { continue; };
        let Some(results) = value.get("results").and_then(|v| v.as_array()) else { continue; };
        let mut best: Option<(i32, String)> = None;
        for item in results {
            let Some(art) = item.get("artworkUrl100").and_then(|v| v.as_str()) else { continue; };
            let name = item.get("collectionName").and_then(|v| v.as_str()).unwrap_or("");
            let singer = item.get("artistName").and_then(|v| v.as_str()).unwrap_or("");
            let score = album_match_score(singer, name, artist, album);
            if score < 70 || best.as_ref().map_or(false, |(best_score, _)| score <= *best_score) {
                continue;
            }
            let hi = art.replace("100x100bb", "600x600bb").replace("100x100", "600x600");
            best = Some((score, hi));
        }
        if let Some((_, url)) = best {
            return Some(url);
        }
    }
    None
}

fn qq_cover_url(artist: &str, album: &str) -> Option<String> {
    for query in cover_search_queries(artist, album) {
        let url = format!(
            "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w={}&t=8&format=json&p=1&n=8&cr=1&new_json=1",
            urlencoding_lite(&query)
        );
        let Ok(search) = get_json_timeout(&url, "https://y.qq.com/", 3) else { continue; };
        let Some(list) = search.pointer("/data/album/list").and_then(|v| v.as_array()) else { continue; };
        let mut best: Option<(i32, String)> = None;
        for item in list {
            let mid = item.get("albumMID").and_then(|v| v.as_str()).unwrap_or("");
            let name = item.get("albumName").and_then(|v| v.as_str()).unwrap_or("");
            let singer = item.get("singerName").and_then(|v| v.as_str()).unwrap_or("");
            if mid.is_empty() {
                continue;
            }
            let score = album_match_score(singer, name, artist, album);
            if score < 70 || best.as_ref().map_or(false, |(best_score, _)| score <= *best_score) {
                continue;
            }
            best = Some((score, mid.to_string()));
        }
        if let Some((_, mid)) = best {
            return Some(format!("https://y.gtimg.cn/music/photo_new/T002R800x800M000{mid}.jpg"));
        }
    }
    None
}

fn netease_cover_url(artist: &str, album: &str) -> Option<String> {
    for query in cover_search_queries(artist, album).into_iter().take(2) {
        let url = format!(
            "https://music.163.com/api/search/get/web?s={}&type=10&offset=0&total=true&limit=8",
            urlencoding_lite(&query)
        );
        let Ok(search) = get_json_timeout(&url, "https://music.163.com/", 3) else { continue; };
        let Some(list) = search.pointer("/result/albums").and_then(|v| v.as_array()) else { continue; };
        let mut best: Option<(i32, i64)> = None;
        for item in list {
            let Some(id) = item.get("id").and_then(|v| v.as_i64()) else { continue; };
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let singer = item.pointer("/artist/name").and_then(|v| v.as_str()).unwrap_or("");
            let score = album_match_score(singer, name, artist, album);
            if score < 70 || best.as_ref().map_or(false, |(best_score, _)| score <= *best_score) {
                continue;
            }
            best = Some((score, id));
        }
        if let Some((_, id)) = best {
            let Ok(detail) = get_json_timeout(&format!("https://music.163.com/api/v1/album/{id}"), "https://music.163.com/", 3) else { continue; };
            if let Some(pic) = detail.pointer("/album/picUrl").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                return Some(pic.replace("http://", "https://"));
            }
        }
    }
    None
}

fn lyrics_for(app: &App, id: &str, provider: Option<&str>, refresh: bool) -> Result<serde_json::Value> {
    let track = find_track(app, id)?;
    let cache = app.data.join("lyrics").join(format!("{id}.json"));
    if !refresh && provider.is_none() {
        if let Ok(text) = fs::read_to_string(&cache) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                return Ok(value);
            }
        }
    }
    if provider.is_none() {
        if let Some(text) = local_lyrics(&track) {
            let value = serde_json::json!({"source": "local", "lines": parse_lrc(&text)});
            let _ = fs::create_dir_all(app.data.join("lyrics"));
            let _ = fs::write(&cache, value.to_string());
            return Ok(value);
        }
    }
    let settings = app.settings.lock().unwrap().clone();
    let lookup = settings.get("lookup").and_then(|v| v.as_bool()).unwrap_or(true);
    if provider.is_none() && !lookup {
        return Err(anyhow!("no lyrics"));
    }
    let enabled = settings
        .get("lyrics_providers")
        .and_then(|v| v.as_array())
        .map(|items| items.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect::<Vec<_>>())
        .unwrap_or_else(|| vec!["lrclib".into(), "netease".into(), "qq".into(), "kugou".into(), "kuwo".into(), "lyrics.ovh".into()]);
    let order = ["lrclib", "netease", "qq", "kugou", "kuwo", "lyrics.ovh"];
    for source in order {
        if let Some(want) = provider {
            if want != source {
                continue;
            }
        } else if !enabled.iter().any(|item| item == source) {
            continue;
        }
        if let Ok(text) = fetch_lyric_source(source, &track) {
            let lines = parse_lrc(&text);
            if lines.is_empty() {
                continue;
            }
            let value = serde_json::json!({"source": source, "lines": lines});
            let _ = fs::create_dir_all(app.data.join("lyrics"));
            let _ = fs::write(&cache, value.to_string());
            return Ok(value);
        }
    }
    Err(anyhow!("no lyrics"))
}

fn itunes_album_info(artist: &str, album: &str) -> Result<serde_json::Value> {
    for term in album_search_queries(artist, album).into_iter().take(5) {
        let url = format!(
            "https://itunes.apple.com/search?term={}&entity=album&limit=12",
            urlencoding_lite(&term)
        );
        let Ok(search) = get_json_timeout(&url, "https://itunes.apple.com/", 5) else { continue; };
        let Some(results) = search.get("results").and_then(|v| v.as_array()) else { continue; };
        let mut best: Option<(i32, &serde_json::Value)> = None;
        for item in results {
            let name = item.get("collectionName").and_then(|v| v.as_str()).unwrap_or("");
            let singer = item.get("artistName").and_then(|v| v.as_str()).unwrap_or("");
            if name.is_empty() {
                continue;
            }
            let score = album_match_score(singer, name, artist, album);
            if score < 70 || best.as_ref().map_or(false, |(best_score, _)| score <= *best_score) {
                continue;
            }
            best = Some((score, item));
        }
        if let Some((_, item)) = best {
            let name = item.get("collectionName").and_then(|v| v.as_str()).unwrap_or(album);
            let singer = item.get("artistName").and_then(|v| v.as_str()).unwrap_or(artist);
            let date = item.get("releaseDate").and_then(|v| v.as_str()).unwrap_or("");
            let year: String = date.chars().take(4).collect();
            let year = if year.len() == 4 && year.chars().all(|c| c.is_ascii_digit()) { year } else { String::new() };
            let genre = clean_album_field(item.get("primaryGenreName").and_then(|v| v.as_str()).unwrap_or(""));
            let company = clean_album_field(item.get("copyright").and_then(|v| v.as_str()).unwrap_or(""));
            return Ok(serde_json::json!({
                "found": true, "source": "itunes", "artist": singer, "album": name,
                "year": year, "genre": genre, "company": company, "desc": ""
            }));
        }
    }
    Err(anyhow!("itunes album miss"))
}

fn album_info_for(app: &App, artist: &str, album: &str) -> Result<serde_json::Value> {
    let artist = artist.trim();
    let album = album.trim();
    let cache_dir = app.data.join("albuminfo");
    let key = track_id(&format!("album|{}|{}", artist.to_lowercase(), album.to_lowercase()));
    let cache = cache_dir.join(format!("{key}.json"));
    if cache.is_file() {
        if let Ok(text) = fs::read_to_string(&cache) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                return Ok(value);
            }
        }
    }
    let mut basic: Option<serde_json::Value> = None;
    let mut errors = Vec::new();
    for result in [qq_album_info(artist, album), netease_album_info(artist, album), itunes_album_info(artist, album)] {
        match result {
            Ok(value) => {
                let has_desc = value.get("desc").and_then(|v| v.as_str()).map(|s| !s.trim().is_empty()).unwrap_or(false);
                if has_desc {
                    let _ = fs::create_dir_all(&cache_dir);
                    let _ = fs::write(&cache, value.to_string());
                    return Ok(value);
                }
                if basic.is_none() {
                    basic = Some(value);
                }
            }
            Err(err) => errors.push(format!("{err:#}")),
        }
    }
    if let Some(value) = basic {
        let _ = fs::create_dir_all(&cache_dir);
        let _ = fs::write(&cache, value.to_string());
        return Ok(value);
    }
    Err(anyhow!("album info not found: {}", errors.join("; ")))
}

fn get_json_timeout(url: &str, referer: &str, secs: u64) -> Result<serde_json::Value> {
    let value = ureq::get(url)
        .set("Referer", referer)
        .set("User-Agent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 Chrome/120 Safari/537.36")
        .timeout(std::time::Duration::from_secs(secs))
        .call()
        .map_err(|e| anyhow!("album info request: {e}"))?
        .into_json()?;
    Ok(value)
}

fn get_json(url: &str, referer: &str) -> Result<serde_json::Value> {
    get_json_timeout(url, referer, 10)
}

fn collapse_spaces(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn artist_variants(artist: &str) -> Vec<String> {
    let raw = collapse_spaces(artist);
    let mut out: Vec<String> = Vec::new();
    let mut add = |value: &str| {
        let value = collapse_spaces(value);
        if !value.is_empty() && !out.contains(&value) {
            out.push(value);
        }
    };
    let primary = raw.split('·').next().unwrap_or(&raw).trim();
    add(primary);
    let no_br = strip_bracketed(primary).trim().to_string();
    add(&no_br);
    if let Some((last, first)) = no_br.split_once(',') {
        add(&format!("{} {}", first.trim(), last.trim()));
        add(last.trim());
        add(first.trim());
    }
    add(&raw);
    out.truncate(4);
    out
}

fn album_search_queries(artist: &str, album: &str) -> Vec<String> {
    let artist = artist.trim();
    let album = album.trim();
    let titles = album_title_candidates(album);
    let artists = artist_variants(artist);
    let compilation = is_compilation_album(album) || is_compilation_artist(artist);
    let mut queries: Vec<String> = Vec::new();
    let mut add_query = |value: String| {
        let value = collapse_spaces(&value);
        if !value.is_empty() && !queries.contains(&value) {
            queries.push(value);
        }
    };
    for (index, title) in titles.iter().enumerate() {
        if compilation || index > 0 {
            add_query(title.clone());
            if let Some(first_artist) = artists.first() {
                if !compilation {
                    add_query(format!("{first_artist} {title}"));
                }
            }
        } else {
            for name in &artists {
                add_query(format!("{name} {title}"));
            }
            add_query(title.clone());
        }
    }
    if is_tas_title(album) || is_tas_title(artist) {
        for year in album_years(album) {
            add_query(format!("The Absolute Sound {year}"));
            add_query(format!("绝对的声音 TAS {year}"));
            add_query(format!("绝对的声音{year}"));
            add_query(format!("TAS {year}"));
        }
    }
    queries.truncate(14);
    queries
}

fn qq_album_info(artist: &str, album: &str) -> Result<serde_json::Value> {
    let mut basic: Option<serde_json::Value> = None;
    let mut tried: Vec<String> = Vec::new();
    for query in album_search_queries(artist, album) {
        let url = format!(
            "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w={}&t=8&format=json&p=1&n=8&cr=1&new_json=1",
            urlencoding_lite(&query)
        );
        let Ok(search) = get_json_timeout(&url, "https://y.qq.com/", 3) else { continue; };
        let list = search.pointer("/data/album/list").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let candidates: Vec<(String, String)> = list
            .iter()
            .map(|item| (
                item.get("singerName").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                item.get("albumName").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            ))
            .collect();
        let mut order: Vec<(usize, i32)> = candidates
            .iter()
            .enumerate()
            .map(|(i, (cand_artist, cand_album))| (i, album_match_score(cand_artist, cand_album, artist, album)))
            .filter(|(_, score)| *score >= 70)
            .collect();
        order.sort_by(|a, b| b.1.cmp(&a.1));
        let Some(top_score) = order.first().map(|(_, score)| *score) else { continue; };
        let near: Vec<(usize, i32)> = order
            .into_iter()
            .filter(|(_, score)| *score >= top_score - 8)
            .take(4)
            .collect();
        let mut query_basic: Option<serde_json::Value> = None;
        for (idx, _) in near {
            let mid = list[idx].get("albumMID").and_then(|v| v.as_str()).unwrap_or("");
            if mid.is_empty() || tried.iter().any(|item| item == mid) {
                continue;
            }
            tried.push(mid.to_string());
            let Ok(detail) = get_json(
                &format!("https://c.y.qq.com/v8/fcg-bin/fcg_v8_album_info_cp.fcg?albummid={}&format=json", urlencoding_lite(mid)),
                "https://y.qq.com/",
            ) else { continue; };
            let Some(data) = detail.get("data") else { continue; };
            let name = data.get("name").and_then(|v| v.as_str()).unwrap_or(&candidates[idx].1);
            let singer = data.get("singername").and_then(|v| v.as_str()).unwrap_or(&candidates[idx].0);
            let date = data.get("aDate").and_then(|v| v.as_str()).unwrap_or("");
            let year: String = date.chars().take(4).collect();
            let year = if year.len() == 4 && year.chars().all(|c| c.is_ascii_digit()) { year } else { String::new() };
            let genre = clean_album_field(data.get("genre").and_then(|v| v.as_str()).unwrap_or(""));
            let company = clean_album_field(data.get("company").and_then(|v| v.as_str()).unwrap_or(""));
            let desc = clean_album_desc(data.get("desc").and_then(|v| v.as_str()).unwrap_or(""));
            let value = serde_json::json!({
                "found": true, "source": "qq", "artist": singer, "album": name,
                "year": year, "genre": genre, "company": company, "desc": desc
            });
            if !desc.is_empty() {
                return Ok(value);
            }
            if query_basic.is_none() {
                query_basic = Some(value);
            }
        }
        if let Some(value) = query_basic {
            if top_score >= 105 {
                return Ok(value);
            }
            if basic.is_none() {
                basic = Some(value);
            }
        }
    }
    basic.ok_or_else(|| anyhow!("qq album miss"))
}

fn netease_album_info(artist: &str, album: &str) -> Result<serde_json::Value> {
    let mut basic: Option<serde_json::Value> = None;
    let mut tried: Vec<i64> = Vec::new();
    for query in album_search_queries(artist, album) {
        let url = format!(
            "https://music.163.com/api/search/get/web?s={}&type=10&offset=0&total=true&limit=8",
            urlencoding_lite(&query)
        );
        let Ok(search) = get_json_timeout(&url, "https://music.163.com/", 3) else { continue; };
        let list = search.pointer("/result/albums").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let candidates: Vec<(String, String)> = list
            .iter()
            .map(|item| (
                item.pointer("/artist/name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                item.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            ))
            .collect();
        let mut order: Vec<(usize, i32)> = candidates
            .iter()
            .enumerate()
            .map(|(i, (cand_artist, cand_album))| (i, album_match_score(cand_artist, cand_album, artist, album)))
            .filter(|(_, score)| *score >= 70)
            .collect();
        order.sort_by(|a, b| b.1.cmp(&a.1));
        for (idx, _) in order.into_iter().take(3) {
            let Some(id) = list[idx].get("id").and_then(|v| v.as_i64()) else { continue; };
            if tried.contains(&id) {
                continue;
            }
            tried.push(id);
            let Ok(detail) = get_json_timeout(&format!("https://music.163.com/api/v1/album/{id}"), "https://music.163.com/", 3) else { continue; };
            let Some(data) = detail.get("album") else { continue; };
            let name = data.get("name").and_then(|v| v.as_str()).unwrap_or(&candidates[idx].1);
            let singer = data.pointer("/artist/name").and_then(|v| v.as_str()).unwrap_or(&candidates[idx].0);
            let desc = clean_album_desc(data.get("description").and_then(|v| v.as_str()).unwrap_or(""));
            let company = clean_album_field(data.get("company").and_then(|v| v.as_str()).unwrap_or(""));
            let genre = clean_album_field(data.get("tags").and_then(|v| v.as_str()).unwrap_or(""));
            let ms = data.get("publishTime").and_then(|v| v.as_i64()).unwrap_or(0);
            let year = if ms > 0 { year_from_unix_ms(ms) } else { String::new() };
            let value = serde_json::json!({
                "found": true, "source": "netease", "artist": singer, "album": name,
                "year": year, "genre": genre, "company": company, "desc": desc
            });
            if !desc.is_empty() {
                return Ok(value);
            }
            if basic.is_none() {
                basic = Some(value);
            }
        }
    }
    basic.ok_or_else(|| anyhow!("netease album miss"))
}

fn looks_garbled_desc(text: &str) -> bool {
    let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    if chars.len() < 8 {
        return false;
    }
    let suspicious = chars
        .iter()
        .filter(|c| {
            let u = **c as u32;
            (0x0370..=0x052F).contains(&u)
                || (0x2500..=0x257F).contains(&u)
                || (0xE000..=0xF8FF).contains(&u)
                || **c == '\u{FFFD}'
        })
        .count();
    suspicious >= 2 && (suspicious as f32 / chars.len() as f32) >= 0.03
}

fn clean_album_desc(text: &str) -> String {
    let mut out = text.replace("\r\n", "\n").replace('\r', "\n").replace("&nbsp;", " ");
    for tag in ["<br/>", "<br />", "<br>", "</p>"] {
        out = out.replace(tag, "\n");
    }
    let out = out.trim().to_string();
    if looks_garbled_desc(&out) {
        String::new()
    } else {
        out
    }
}

fn clean_album_field(text: &str) -> String {
    let text = text.trim();
    if text == "未确定" { String::new() } else { text.to_string() }
}

fn year_from_unix_ms(ms: i64) -> String {
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    year.to_string()
}

fn album_norm(text: &str) -> String {
    text.chars()
        .flat_map(|c| c.to_lowercase())
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn bigram_dice(a: &str, b: &str) -> f64 {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    if ac.len() < 2 || bc.len() < 2 {
        return 0.0;
    }
    let mut bgrams: Vec<String> = bc.windows(2).map(|w| w.iter().collect()).collect();
    let mut matched = 0usize;
    for w in ac.windows(2) {
        let s: String = w.iter().collect();
        if let Some(pos) = bgrams.iter().position(|x| *x == s) {
            matched += 1;
            bgrams.remove(pos);
        }
    }
    (2 * matched) as f64 / ((ac.len() - 1 + bc.len() - 1) as f64)
}

fn strip_bracketed(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for ch in text.chars() {
        match ch {
            '(' | '[' | '（' | '【' => depth += 1,
            ')' | ']' | '）' | '】' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn is_format_segment(segment: &str) -> bool {
    let lower = segment.to_lowercase();
    let starts_digit = lower.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
    lower.contains("khz")
        || lower.contains("hdtrack")
        || lower.contains("24bit")
        || lower.contains("16bit")
        || lower.contains("32bit")
        || (starts_digit && (lower.contains("bit") || lower.contains('k')))
        || matches!(lower.as_str(), "sacd" | "dsd" | "flac" | "wav" | "ape" | "cue" | "hires" | "hi-res" | "mp3")
        || lower.contains("无损")
        || lower.contains("分轨")
        || lower.contains("整轨")
        || lower.contains("镜像")
}

fn strip_format_suffix(text: &str) -> String {
    let normalized = text.replace('／', "/").replace('｜', "|");
    let segments: Vec<&str> = normalized.split(|c| c == '/' || c == '|').collect();
    if segments.len() <= 1 {
        return text.trim().to_string();
    }
    let mut kept: Vec<&str> = Vec::new();
    for segment in segments {
        let segment = segment.trim();
        if segment.is_empty() || is_format_segment(segment) {
            continue;
        }
        kept.push(segment);
    }
    if kept.is_empty() {
        text.trim().to_string()
    } else {
        kept.join(" ")
    }
}

fn album_title_candidates(album: &str) -> Vec<String> {
    let raw = collapse_spaces(album);
    let no_fmt = collapse_spaces(&strip_format_suffix(&raw));
    let no_br = collapse_spaces(&strip_bracketed(&no_fmt));
    let mut out: Vec<String> = Vec::new();
    let mut add = |value: &str| {
        let value = collapse_spaces(value);
        if !value.is_empty() && !out.contains(&value) {
            out.push(value);
        }
    };
    let starts_index = raw.starts_with('#')
        || raw.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
    let folder_style = starts_index
        || raw.matches(" - ").count() >= 2
        || raw.contains("唱片")
        || raw.contains('《');
    if folder_style {
        for base in [raw.as_str(), no_br.as_str()] {
            if let Some(idx) = base.rfind(" - ") {
                let tail = &base[idx + 3..];
                add(&strip_bracketed(tail));
                add(tail);
            }
        }
        if let (Some(start), Some(end)) = (raw.find('《'), raw.rfind('》')) {
            let inner_start = start + '《'.len_utf8();
            if end > inner_start {
                let inner = &raw[inner_start..end];
                add(&strip_bracketed(inner));
                add(inner);
            }
        }
        if starts_index {
            if let Some(idx) = raw.rfind('-') {
                let tail = &raw[idx + 1..];
                add(&strip_bracketed(tail));
                add(tail);
            }
        }
    }
    add(&no_br);
    add(&no_fmt);
    add(&raw);
    if let Some(idx) = raw.rfind('-') {
        let tail = &raw[idx + 1..];
        add(&strip_bracketed(tail));
    }
    out
}

fn album_variants(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for candidate in album_title_candidates(text) {
        let norm = album_norm(&candidate);
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    out
}

fn album_years(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut years = Vec::new();
    let mut i = 0usize;
    while i + 4 <= chars.len() {
        if chars[i].is_ascii_digit() && chars[i..i + 4].iter().all(|c| c.is_ascii_digit()) {
            let prev_digit = i > 0 && chars[i - 1].is_ascii_digit();
            let next_digit = i + 4 < chars.len() && chars[i + 4].is_ascii_digit();
            if !prev_digit && !next_digit {
                let year: String = chars[i..i + 4].iter().collect();
                if let Ok(value) = year.parse::<u32>() {
                    if (1900..=2099).contains(&value) {
                        years.push(year);
                        i += 4;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    years
}

fn is_compilation_artist(name: &str) -> bool {
    let norm = album_norm(name);
    if norm.is_empty() {
        return false;
    }
    if matches!(norm.as_str(), "va" | "various" | "variousartists" | "群星" | "合辑" | "精选" | "未知艺人" | "unknown" | "unknownartist" | "na") {
        return true;
    }
    ["variousartists", "群星", "合辑", "集锦", "典藏", "unknownartist", "群星合唱"]
        .iter()
        .any(|key| norm.contains(key))
}

fn is_compilation_album(album: &str) -> bool {
    let lower = album.to_lowercase();
    if lower.contains("absolute sound") || lower.contains("绝对的声音") || lower.contains("絕對的聲音") {
        return true;
    }
    let cleaned = lower.replace(['（', '(', '【', '['], " ");
    if cleaned.split_whitespace().any(|word| word.trim_matches(|c: char| !c.is_alphanumeric()) == "tas") {
        return true;
    }
    [
        "发烧", "發燒", "天碟", "试音", "試音", "精选", "精選", "示范", "示範",
        "音响", "音響", "监听", "監聽", "audiophile", "hifi", "hi-fi", "sampler",
        "唱片", "雨果", "瑞鸣", "达人", "风林", "妙音", "惠威", "天乐", "柏菲", "雨林",
    ]
    .iter()
    .any(|key| lower.contains(key))
}

fn is_tas_title(text: &str) -> bool {
    let lower = text.to_lowercase();
    if lower.contains("absolute sound") || lower.contains("绝对的声音") || lower.contains("絕對的聲音") {
        return true;
    }
    let cleaned = lower.replace(['（', '(', '【', '['], " ");
    cleaned.split_whitespace().any(|word| word.trim_matches(|c: char| !c.is_alphanumeric()) == "tas")
}

fn album_match_score(cand_artist: &str, cand_album: &str, artist: &str, album: &str) -> i32 {
    let qa = album_norm(album);
    if qa.is_empty() {
        return -1000;
    }
    let q_variants = album_variants(album);
    let c_variants = album_variants(cand_album);
    let mut best_sim = -1000;
    for q in &q_variants {
        for c in &c_variants {
            if q.is_empty() || c.is_empty() {
                continue;
            }
            let numeric = |v: &str| !v.is_empty() && v.chars().all(|ch| ch.is_ascii_digit());
            let contains_ok = q.chars().count() >= 4
                && c.chars().count() >= 4
                && !numeric(q)
                && !numeric(c);
            let sim = if q == c {
                100
            } else if contains_ok && (q.contains(c) || c.contains(q)) {
                85
            } else {
                (bigram_dice(q, c) * 100.0).round() as i32
            };
            if sim > best_sim {
                best_sim = sim;
            }
        }
    }
    if best_sim < -500 {
        return -1000;
    }
    let q_years = album_years(album);
    let c_years = album_years(cand_album);
    let years_overlap = !q_years.is_empty() && !c_years.is_empty() && q_years.iter().any(|y| c_years.contains(y));
    let years_conflict = !q_years.is_empty() && !c_years.is_empty() && !years_overlap;
    // "TAS" and "绝对的声音" are the same compilation series in two languages.
    if is_tas_title(album) && is_tas_title(cand_album) && (years_overlap || (q_years.is_empty() && c_years.is_empty())) {
        best_sim = best_sim.max(if years_overlap { 95 } else { 75 });
    }
    let mut score = best_sim;
    let qr = album_norm(artist);
    let cr = album_norm(cand_artist);
    let compilation = is_compilation_artist(artist) || is_compilation_album(album);
    if years_conflict {
        score -= 120;
    } else if !q_years.is_empty() && c_years.is_empty() && compilation {
        score -= 70;
    }
    if !qr.is_empty() {
        if !cr.is_empty() && (qr == cr || cr.contains(&qr) || qr.contains(&cr)) {
            score += 45;
        } else if compilation {
            score += 5;
        } else {
            let parts: Vec<String> = artist
                .split(|c: char| c.is_whitespace() || matches!(c, '/' | '&' | ',' | ';' | '、' | '·' | '×'))
                .map(album_norm)
                .filter(|s| !s.is_empty())
                .collect();
            if parts.iter().any(|p| !cr.is_empty() && (cr.contains(p) || p.contains(&cr))) {
                score += 30;
            } else if !cr.is_empty() && qa.contains(&cr) {
                // Folder-style album names often embed the artist, e.g.
                // "1963 - The Beatles - Please Please Me".
                score += 25;
            } else {
                score -= 90;
            }
        }
    } else if compilation {
        score += 5;
    }
    score
}

fn fetch_lyric_source(source: &str, track: &Track) -> Result<String> {
    match source {
        "lrclib" => fetch_lrclib(&track.title, &track.artist),
        "netease" => fetch_netease(&track.title, &track.artist),
        "qq" => fetch_qq(&track.title, &track.artist),
        "kugou" => fetch_kugou(&track.title, &track.artist, track.duration_secs),
        "kuwo" => fetch_kuwo(&track.title, &track.artist),
        "lyrics.ovh" => fetch_lyrics_ovh(&track.title, &track.artist),
        _ => Err(anyhow!("unknown lyric source")),
    }
}

fn local_lyrics(track: &Track) -> Option<String> {
    let file = source_file(&track.source);
    let path = Path::new(file);
    let parent = path.parent()?;
    let stem = path.file_stem()?.to_string_lossy();
    let mut names = vec![
        format!("{stem}.lrc"),
        format!("{stem}.LRC"),
        format!("{}.lrc", track.title),
    ];
    if let Some((_, number)) = track.source.split_once("|CUE|") {
        if let Ok(n) = number.parse::<u32>() {
            names.insert(0, format!("{stem}.{n:02}.lrc"));
        }
    }
    if let Some((_, rest)) = track.source.split_once("|SACD|") {
        let mut parts = rest.split('|');
        let area = parts.next().unwrap_or("0");
        let number = parts.next().unwrap_or("1");
        if let Ok(n) = number.parse::<u32>() {
            let area_no = if area == "1" { 2 } else { 1 };
            names.insert(0, format!("{stem}.SACD{area_no}.{n:02}.lrc"));
        }
    }
    for name in names {
        let candidate = parent.join(name);
        if let Ok(text) = fs::read_to_string(candidate) {
            return Some(text);
        }
    }
    None
}

fn fetch_netease(title: &str, artist: &str) -> Result<String> {
    let query = if artist.is_empty() { title.to_string() } else { format!("{artist} {title}") };
    let url = format!(
        "https://music.163.com/api/cloudsearch/pc?s={}&type=1&limit=5&offset=0",
        urlencoding_lite(&query)
    );
    let value: serde_json::Value = ureq::get(&url)
        .set("Referer", "https://music.163.com/")
        .timeout(std::time::Duration::from_secs(8))
        .call()
        .map_err(|e| anyhow!("netease search: {e}"))?
        .into_json()?;
    let id = value
        .pointer("/result/songs/0/id")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| anyhow!("netease miss"))?;
    let lyric: serde_json::Value = ureq::get(&format!(
        "https://music.163.com/api/song/lyric?id={id}&lv=1&kv=1&tv=-1"
    ))
    .set("Referer", "https://music.163.com/")
    .timeout(std::time::Duration::from_secs(8))
    .call()
    .map_err(|e| anyhow!("netease lyric: {e}"))?
    .into_json()?;
    lyric
        .pointer("/lrc/lyric")
        .and_then(|v| v.as_str())
        .filter(|text| !text.trim().is_empty())
        .map(|text| text.to_string())
        .ok_or_else(|| anyhow!("netease empty"))
}

fn fetch_qq(title: &str, artist: &str) -> Result<String> {
    let query = if artist.is_empty() { title.to_string() } else { format!("{artist} {title}") };
    let url = format!(
        "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w={}&format=json&p=1&n=5&cr=1",
        urlencoding_lite(&query)
    );
    let value: serde_json::Value = ureq::get(&url)
        .set("Referer", "https://y.qq.com/")
        .timeout(std::time::Duration::from_secs(8))
        .call()
        .map_err(|e| anyhow!("qq search: {e}"))?
        .into_json()?;
    let mid = value
        .pointer("/data/song/list/0/songmid")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("qq miss"))?;
    let lyric: serde_json::Value = ureq::get(&format!(
        "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={mid}&g_tk=5381&format=json&inCharset=utf8&outCharset=utf-8&nobase64=1"
    ))
    .set("Referer", "https://y.qq.com/")
    .timeout(std::time::Duration::from_secs(8))
    .call()
    .map_err(|e| anyhow!("qq lyric: {e}"))?
    .into_json()?;
    lyric
        .get("lyric")
        .and_then(|v| v.as_str())
        .filter(|text| !text.trim().is_empty())
        .map(|text| text.to_string())
        .ok_or_else(|| anyhow!("qq empty"))
}

fn fetch_kugou(title: &str, artist: &str, duration: f64) -> Result<String> {
    let query = if artist.is_empty() { title.to_string() } else { format!("{artist} {title}") };
    let url = format!(
        "https://songsearch.kugou.com/song_search_v2?keyword={}&page=1&pagesize=8&userid=-1&clientver=&platform=WebFilter&filter=2&iscorrection=1&privilege_filter=0",
        urlencoding_lite(&query)
    );
    let value: serde_json::Value = ureq::get(&url)
        .set("Referer", "https://www.kugou.com/")
        .timeout(std::time::Duration::from_secs(8))
        .call()
        .map_err(|e| anyhow!("kugou search: {e}"))?
        .into_json()?;
    let songs = value.pointer("/data/lists").and_then(|v| v.as_array()).ok_or_else(|| anyhow!("kugou miss"))?;
    for song in songs.iter().take(4) {
        let hash = song.get("FileHash").and_then(|v| v.as_str()).filter(|s| !s.is_empty())
            .or_else(|| song.get("HQFileHash").and_then(|v| v.as_str()))
            .unwrap_or("");
        let song_duration = song.get("Duration").and_then(|v| v.as_f64()).unwrap_or(duration);
        let keyword = if artist.is_empty() { title.to_string() } else { format!("{artist} - {title}") };
        let mut search = format!(
            "https://krcs.kugou.com/search?ver=1&man=yes&client=mobi&keyword={}&duration={}",
            urlencoding_lite(&keyword),
            (song_duration * 1000.0).round() as i64
        );
        if !hash.is_empty() {
            search.push_str(&format!("&hash={}", urlencoding_lite(hash)));
        }
        let found: serde_json::Value = match ureq::get(&search)
            .set("Referer", "https://www.kugou.com/")
            .timeout(std::time::Duration::from_secs(8))
            .call()
        {
            Ok(resp) => resp.into_json().unwrap_or(serde_json::Value::Null),
            Err(_) => continue,
        };
        let Some(candidate) = found.get("candidates").and_then(|v| v.as_array()).and_then(|items| items.first()) else {
            continue;
        };
        let id = candidate.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let accesskey = candidate.get("accesskey").and_then(|v| v.as_str()).unwrap_or("");
        if id.is_empty() || accesskey.is_empty() {
            continue;
        }
        let download = format!(
            "https://lyrics.kugou.com/download?ver=1&client=pc&id={}&accesskey={}&fmt=lrc&charset=utf8",
            urlencoding_lite(id),
            urlencoding_lite(accesskey)
        );
        let lyric: serde_json::Value = match ureq::get(&download)
            .set("Referer", "https://www.kugou.com/")
            .timeout(std::time::Duration::from_secs(8))
            .call()
        {
            Ok(resp) => resp.into_json().unwrap_or(serde_json::Value::Null),
            Err(_) => continue,
        };
        if lyric.get("contenttype").and_then(|v| v.as_i64()) == Some(0) {
            continue;
        }
        let Some(content) = lyric.get("content").and_then(|v| v.as_str()).filter(|text| !text.trim().is_empty()) else {
            continue;
        };
        if let Ok(bytes) = decode_base64(content.trim()) {
            if let Ok(text) = String::from_utf8(bytes) {
                if !text.trim().is_empty() {
                    return Ok(text);
                }
            }
        }
    }
    Err(anyhow!("kugou empty"))
}

fn fetch_kuwo(title: &str, artist: &str) -> Result<String> {
    let query = if artist.is_empty() { title.to_string() } else { format!("{artist} {title}") };
    let url = format!(
        "https://search.kuwo.cn/r.s?client=kt&all={}&pn=0&rn=8&uid=0&ver=kwplayer_ar_9.2.2.1&vipver=1&show_copyright_off=1&newver=1&ft=music&cluster=0&strategy=2012&encoding=utf8&rformat=json&vermerge=1&mobi=1",
        urlencoding_lite(&query)
    );
    let body = ureq::get(&url)
        .timeout(std::time::Duration::from_secs(8))
        .call()
        .map_err(|e| anyhow!("kuwo search: {e}"))?
        .into_string()
        .map_err(|e| anyhow!("kuwo body: {e}"))?;
    let value: serde_json::Value = serde_json::from_str(&body)
        .or_else(|_| serde_json::from_str(&single_quoted_js_to_json(&body)))
        .map_err(|e| anyhow!("kuwo json: {e}"))?;
    let songs = value.get("abslist").and_then(|v| v.as_array()).ok_or_else(|| anyhow!("kuwo miss"))?;
    for song in songs.iter().take(4) {
        let rid = song.get("DC_TARGETID").and_then(|v| v.as_str()).unwrap_or("").trim();
        if rid.is_empty() {
            continue;
        }
        let lyric: serde_json::Value = match ureq::get(&format!("https://m.kuwo.cn/newh5/singles/songinfoandlrc?musicId={rid}"))
            .set("Referer", "https://m.kuwo.cn/")
            .timeout(std::time::Duration::from_secs(8))
            .call()
        {
            Ok(resp) => resp.into_json().unwrap_or(serde_json::Value::Null),
            Err(_) => continue,
        };
        let Some(data) = lyric.get("data") else { continue };
        if let Some(lines) = data.get("lrclist").and_then(|v| v.as_array()) {
            let mut text = String::new();
            for line in lines {
                let stamp = line.get("time").and_then(|v| v.as_str()).unwrap_or("0");
                let lyric_line = line.get("lineLyric").and_then(|v| v.as_str()).unwrap_or("").trim();
                if lyric_line.is_empty() {
                    continue;
                }
                let secs: f64 = stamp.parse().unwrap_or(0.0);
                let min = (secs / 60.0).floor() as i64;
                let rem = secs - (min as f64) * 60.0;
                text.push_str(&format!("[{min:02}:{rem:05.2}]{lyric_line}\n"));
            }
            if !text.trim().is_empty() {
                return Ok(text);
            }
        }
        if let Some(plain) = data.get("lyric").and_then(|v| v.as_str()).filter(|text| !text.trim().is_empty()) {
            return Ok(plain.to_string());
        }
    }
    Err(anyhow!("kuwo empty"))
}

fn fetch_lyrics_ovh(title: &str, artist: &str) -> Result<String> {
    if artist.trim().is_empty() {
        return Err(anyhow!("artist required"));
    }
    let url = format!(
        "https://api.lyrics.ovh/v1/{}/{}",
        urlencoding_lite(artist),
        urlencoding_lite(title)
    );
    let value: serde_json::Value = ureq::get(&url)
        .timeout(std::time::Duration::from_secs(8))
        .call()
        .map_err(|e| anyhow!("lyrics.ovh: {e}"))?
        .into_json()?;
    value
        .get("lyrics")
        .and_then(|v| v.as_str())
        .filter(|text| !text.trim().is_empty())
        .map(|text| text.to_string())
        .ok_or_else(|| anyhow!("lyrics.ovh empty"))
}

fn decode_base64(input: &str) -> Result<Vec<u8>> {
    fn val(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < clean.len() {
        let a = val(clean[i]).ok_or_else(|| anyhow!("base64"))?;
        let b = if i + 1 < clean.len() { val(clean[i + 1]).unwrap_or(0) } else { 0 };
        let c = if i + 2 < clean.len() && clean[i + 2] != b'=' { val(clean[i + 2]).unwrap_or(0) } else { 0 };
        let d = if i + 3 < clean.len() && clean[i + 3] != b'=' { val(clean[i + 3]).unwrap_or(0) } else { 0 };
        out.push((a << 2) | (b >> 4));
        if i + 2 < clean.len() && clean[i + 2] != b'=' {
            out.push((b << 4) | (c >> 2));
        }
        if i + 3 < clean.len() && clean[i + 3] != b'=' {
            out.push((c << 6) | d);
        }
        i += 4;
    }
    Ok(out)
}

fn single_quoted_js_to_json(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len() + 32);
    let mut i = 0usize;
    let mut in_string = false;
    while i < chars.len() {
        let c = chars[i];
        if !in_string {
            if c == '\'' {
                in_string = true;
                out.push('"');
            } else {
                out.push(c);
            }
            i += 1;
            continue;
        }
        if c == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == '\'' {
                out.push('\'');
            } else {
                out.push('\\');
                out.push(next);
            }
            i += 2;
        } else if c == '\'' {
            let mut next = i + 1;
            while next < chars.len() && chars[next].is_whitespace() {
                next += 1;
            }
            let closes = next >= chars.len() || matches!(chars[next], ',' | '}' | ']' | ':');
            if closes {
                in_string = false;
                out.push('"');
            } else {
                out.push('\'');
            }
            i += 1;
        } else if c == '"' {
            out.push('\\');
            out.push('"');
            i += 1;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

fn fetch_lrclib(title: &str, artist: &str) -> Result<String> {
    let url = format!(
        "https://lrclib.net/api/get?track_name={}&artist_name={}",
        urlencoding_lite(title),
        urlencoding_lite(artist)
    );
    let value: serde_json::Value = ureq::get(&url)
        .timeout(std::time::Duration::from_secs(8))
        .call()
        .map_err(|e| anyhow!("lyrics: {e}"))?
        .into_json()?;
    value
        .get("syncedLyrics")
        .and_then(|v| v.as_str())
        .filter(|text| !text.trim().is_empty())
        .or_else(|| value.get("plainLyrics").and_then(|v| v.as_str()))
        .map(|text| text.to_string())
        .ok_or_else(|| anyhow!("no lyrics"))
}

fn parse_lrc(text: &str) -> Vec<serde_json::Value> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let line = strip_lyric_marks(raw);
        if line.is_empty() {
            continue;
        }
        let mut body = line;
        if line.starts_with('[') {
            let mut rest = line;
            let mut times = Vec::new();
            let mut metadata = false;
            while rest.starts_with('[') {
                let Some(end) = rest.find(']') else { break; };
                let tag = &rest[1..end];
                rest = strip_lyric_marks(&rest[end + 1..]);
                if let Some(time) = parse_lrc_time(tag) {
                    times.push(time);
                } else {
                    metadata = true;
                }
            }
            if !times.is_empty() {
                let (clean, _) = split_enhanced_text(rest);
                if clean.is_empty() {
                    continue;
                }
                for time in times {
                    lines.push(serde_json::json!({"time": time, "text": clean}));
                }
                continue;
            }
            if metadata {
                let text = rest.trim();
                if text.is_empty() {
                    continue;
                }
                body = text;
            } else {
                body = rest.trim();
            }
        }
        let (clean, first) = split_enhanced_text(body);
        if clean.is_empty() {
            continue;
        }
        lines.push(serde_json::json!({"time": first.unwrap_or(0.0), "text": clean}));
    }
    lines.sort_by(|a, b| {
        let at = a.get("time").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let bt = b.get("time").and_then(|v| v.as_f64()).unwrap_or(0.0);
        at.partial_cmp(&bt).unwrap_or(std::cmp::Ordering::Equal)
    });
    lines
}

fn strip_lyric_marks(text: &str) -> &str {
    text.trim_matches(|ch: char| {
        ch.is_whitespace()
            || matches!(ch, '\u{feff}' | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}')
    })
}

fn parse_lrc_time(tag: &str) -> Option<f64> {
    let tag = tag.trim();
    if tag.is_empty() || tag.contains(char::is_alphabetic) {
        return None;
    }
    let (mm, ss) = tag.split_once(':')?;
    if let Some((sec, frac)) = ss.split_once(':') {
        let minutes: f64 = mm.parse().ok()?;
        let seconds: f64 = sec.parse().ok()?;
        let centi: f64 = frac.parse().ok()?;
        return Some(minutes * 60.0 + seconds + centi / 100.0);
    }
    let minutes: f64 = mm.parse().ok()?;
    let seconds: f64 = ss.parse().ok()?;
    Some(minutes * 60.0 + seconds)
}

fn is_latin_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '\'' | '\u{2019}' | '-')
}

fn needs_space_between(left: &str, right: &str) -> bool {
    let Some(lc) = left.chars().rev().find(|c| !c.is_whitespace()) else { return false; };
    let Some(rc) = right.chars().find(|c| !c.is_whitespace()) else { return false; };
    is_latin_word_char(lc) && is_latin_word_char(rc)
}

/// Strip enhanced-LRC word timestamps (`<mm:ss.xx>`, inline `[mm:ss.xx]`) from
/// a lyric line, returning the clean text plus the first word time if any.
fn split_enhanced_text(body: &str) -> (String, Option<f64>) {
    let body = strip_lyric_marks(body);
    if body.is_empty() {
        return (String::new(), None);
    }
    if !body.contains('<') && !body.contains('[') {
        return (body.to_string(), None);
    }
    let bytes = body.as_bytes();
    let mut i = 0usize;
    let mut clean = String::new();
    let mut first_time: Option<f64> = None;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'<' || c == b'[' {
            let close = if c == b'<' { b'>' } else { b']' };
            if let Some(rel) = body[i + 1..].find(close as char) {
                let tag = &body[i + 1..i + 1 + rel];
                if let Some(time) = parse_lrc_time(tag) {
                    if first_time.is_none() {
                        first_time = Some(time);
                    }
                    i += 2 + rel;
                    continue;
                }
            }
        }
        let start = i;
        i += 1;
        while i < bytes.len() {
            let next = bytes[i];
            if next == b'<' || next == b'[' {
                let close = if next == b'<' { b'>' } else { b']' };
                if let Some(rel) = body[i + 1..].find(close as char) {
                    if parse_lrc_time(&body[i + 1..i + 1 + rel]).is_some() {
                        break;
                    }
                }
            }
            i += 1;
        }
        let piece = body[start..i].trim();
        if !piece.is_empty() {
            if needs_space_between(&clean, piece) {
                clean.push(' ');
            }
            clean.push_str(piece);
        }
    }
    (clean.trim().to_string(), first_time)
}

fn urlencoding_lite(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn load_library(data: &Path) -> Result<Vec<Track>> {
    let text = fs::read_to_string(data.join("library.json"))?;
    Ok(serde_json::from_str(&text)?)
}

fn save_library(data: &Path, tracks: &[Track]) -> Result<()> {
    let tmp = data.join("library.json.part");
    fs::write(&tmp, serde_json::to_vec(tracks)?)?;
    fs::rename(tmp, data.join("library.json"))?;
    Ok(())
}

fn split_query(url: &str) -> (&str, &str) {
    url.split_once('?').unwrap_or((url, ""))
}

fn query_value(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if name == key {
            return Some(url_decode(value));
        }
    }
    None
}

fn url_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = &value[i + 1..i + 3];
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn respond_json(request: Request, value: &serde_json::Value) -> Result<()> {
    let body = serde_json::to_vec(value)?;
    respond_bytes(request, 200, "application/json; charset=utf-8", &body)
}

fn respond_text(request: Request, status: u16, text: &str) -> Result<()> {
    respond_bytes(request, status, "text/plain; charset=utf-8", text.as_bytes())
}

fn respond_bytes(request: Request, status: u16, mime: &str, body: &[u8]) -> Result<()> {
    let mut response = Response::from_data(body.to_vec()).with_status_code(StatusCode(status));
    response.add_header(Header::from_bytes("Content-Type", mime).unwrap());
    response.add_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
    request.respond(response)?;
    Ok(())
}

fn source_file(source: &str) -> &str {
    source.split("|SACD|").next().unwrap_or(source).split("|CUE|").next().unwrap_or(source)
}

fn load_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let text = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let tmp = path.with_extension("part");
    fs::write(&tmp, serde_json::to_vec(value)?)?;
    fs::rename(tmp, path)?;
    Ok(())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn desktop_library_json() -> Option<serde_json::Value> {
    let path = std::env::var("CHIFI_DESKTOP_LIBRARY").unwrap_or_default();
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn desktop_web_settings() -> serde_json::Value {
    let mut settings = serde_json::json!({
        "lang": "zh",
        "theme": "black",
        "show_lyrics": true,
        "lyrics_font": 15,
        "lyric_offset": 0,
        "lookup": true,
        "lyrics_providers": ["lrclib", "netease", "qq", "kugou", "kuwo", "lyrics.ovh"],
        "cache_limit_gb": 20,
        "preamp_db": 0.0,
        "balance": 0.0,
        "crossfeed": false,
        "crossfeed_mix": 0.35,
        "surround": false,
        "surround_amount": 0.35,
        "compressor": false,
        "alc": false,
        "mono": false,
        "phase_invert": false,
        "swap_lr": false,
        "subsonic": true,
        "ultrasonic": true
    });
    let Some(value) = desktop_library_json() else { return settings };
    if let Some(lang) = value.get("lang") {
        let name = lang.as_str().or_else(|| lang.get("id").and_then(|v| v.as_str())).unwrap_or("zh");
        settings["lang"] = serde_json::json!(if name.starts_with("en") { "en" } else { "zh" });
    }
    if let Some(theme) = value.get("theme") {
        let name = theme.as_str().or_else(|| theme.get("id").and_then(|v| v.as_str())).unwrap_or("black");
        settings["theme"] = serde_json::json!(name);
    }
    if let Some(show) = value.get("show_lyrics") {
        settings["show_lyrics"] = show.clone();
    }
    if let Some(font) = value.get("lyrics_font_size") {
        settings["lyrics_font"] = font.clone();
    }
    if let Some(limit) = value.get("cache_limit_gb") {
        settings["cache_limit_gb"] = limit.clone();
    }
    if let Some(online) = value.get("online") {
        if let Some(lookup) = online.get("lookup") {
            settings["lookup"] = lookup.clone();
        }
        if let Some(providers) = online.get("lyrics_providers") {
            settings["lyrics_providers"] = providers.clone();
        }
    }
    if let Some(dsp) = value.get("dsp") {
        for key in [
            "preamp_db", "balance", "crossfeed", "crossfeed_mix", "surround", "surround_amount",
            "compressor", "alc", "mono", "phase_invert", "swap_lr", "subsonic", "ultrasonic",
        ] {
            if let Some(item) = dsp.get(key) {
                settings[key] = item.clone();
            }
        }
    }
    settings
}

fn desktop_profiles() -> Vec<serde_json::Value> {
    desktop_library_json()
        .and_then(|value| value.get("profiles").cloned())
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

fn desktop_session() -> Session {
    let path = std::env::var("CHIFI_DESKTOP_LIBRARY").unwrap_or_default();
    let Ok(text) = fs::read_to_string(path) else {
        return Session {
            volume: 0.8,
            eq_on: true,
            replaygain: "off".into(),
            ..Session::default()
        };
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Session::default();
    };
    let dsp = value.get("dsp").cloned().unwrap_or(serde_json::Value::Null);
    Session {
        volume: dsp.get("volume").and_then(|v| v.as_f64()).unwrap_or(0.8) as f32,
        eq_on: dsp.get("eq_on").and_then(|v| v.as_bool()).unwrap_or(true),
        eq_gains: dsp
            .get("eq_gains_db")
            .and_then(|v| v.as_array())
            .map(|items| items.iter().filter_map(|v| v.as_f64().map(|n| n as f32)).collect())
            .unwrap_or_default(),
        eq_preset: value.get("eq_preset").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        replaygain: dsp
            .get("replaygain_mode")
            .and_then(|v| v.as_str())
            .unwrap_or("off")
            .to_string(),
        last_id: value
            .get("last_track_path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        position: value.get("last_position_secs").and_then(|v| v.as_f64()).unwrap_or(0.0),
        ..Session::default()
    }
}

fn resolve_session_track(app: &App) {
    let mut session = app.session.lock().unwrap();
    if session.last_id.is_empty() || session.last_id.len() == 16 && session.last_id.chars().all(|c| c.is_ascii_hexdigit()) {
        return;
    }
    let music = std::env::var("CHIFI_MUSIC").unwrap_or_else(|_| "/music".into());
    let sacd = std::env::var("CHIFI_SACD").unwrap_or_else(|_| "/sacd".into());
    let remapped = remap_desktop_path(&session.last_id, Path::new(&music), Path::new(&sacd));
    let id = track_id(&remapped);
    if app.tracks.read().unwrap().iter().any(|track| track.id == id) {
        session.last_id = id;
    }
}

fn expand_cues_later(app: Arc<App>) {
    thread::spawn(move || {
        for _ in 0..120 {
            if !app.tracks.read().unwrap().is_empty() {
                break;
            }
            thread::sleep(std::time::Duration::from_secs(1));
        }
        expand_cues(&app);
    });
}

fn expand_cues(app: &App) {
    let snapshot = app.tracks.read().unwrap().clone();
    if snapshot.iter().any(|track| track.source.contains("|CUE|")) {
        return;
    }
    let Some(expanded) = expanded_cues(&snapshot) else {
        return;
    };
    *app.tracks.write().unwrap() = expanded.clone();
    let _ = save_library(&app.data, &expanded);
}

/// Replaces audio files that have a CUE sheet (2+ tracks) with one track per
/// CUE entry. Returns the expanded list, or `None` when nothing was expanded.
fn expanded_cues(snapshot: &[Track]) -> Option<Vec<Track>> {
    let mut extra = Vec::new();
    let mut hide = std::collections::HashSet::new();
    let mut cues_by_dir = std::collections::HashMap::<PathBuf, Vec<PathBuf>>::new();
    let mut sheets = std::collections::HashMap::<PathBuf, Option<Vec<CueItem>>>::new();
    for track in snapshot {
        if track.source.contains("|SACD|") || track.source.contains("|CUE|") {
            continue;
        }
        let audio = Path::new(&track.source);
        let Some(dir) = audio.parent() else { continue };
        let cues = cues_by_dir.entry(dir.to_path_buf()).or_insert_with(|| cue_files(dir));
        let Some(cue_path) = pick_cue(audio, cues) else { continue };
        let sheet = sheets.entry(cue_path.clone()).or_insert_with(|| parse_cue_file(&cue_path).ok());
        let Some(sheet) = sheet else { continue };
        let matched: Vec<_> = sheet.iter().filter(|item| same_file(&item.audio, audio)).cloned().collect();
        if matched.len() < 2 {
            continue;
        }
        hide.insert(track.id.clone());
        for item in matched {
            let source = format!("{}|CUE|{}", track.source, item.number);
            let mut cue_track = track.clone();
            cue_track.id = track_id(&source);
            cue_track.title = item.title;
            if !item.performer.is_empty() {
                cue_track.artist = item.performer;
            }
            if !item.album.is_empty() {
                cue_track.album = item.album;
            }
            cue_track.source = source;
            cue_track.cue_start = Some(item.start);
            cue_track.cue_end = item.end;
            cue_track.duration_secs = item.end.map(|end| (end - item.start).max(0.0)).unwrap_or(track.duration_secs);
            extra.push(cue_track);
        }
    }
    if extra.is_empty() {
        return None;
    }
    eprintln!("expanded {} cue tracks", extra.len());
    let mut tracks: Vec<Track> = snapshot.iter().filter(|track| !hide.contains(&track.id)).cloned().collect();
    tracks.extend(extra);
    Some(tracks)
}

#[derive(Clone)]
struct CueItem {
    number: u32,
    audio: PathBuf,
    title: String,
    performer: String,
    album: String,
    start: f64,
    end: Option<f64>,
}

fn cue_files(dir: &Path) -> Vec<PathBuf> {
    let mut cues: Vec<PathBuf> = fs::read_dir(dir).map(|entries| entries.flatten().map(|e| e.path()).filter(|p| {
        p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("cue"))
    }).collect()).unwrap_or_default();
    cues.sort();
    cues
}

/// Prefers the cue sheet named after the audio file, falling back to the
/// first cue sheet in the folder.
fn pick_cue(audio: &Path, cues: &[PathBuf]) -> Option<PathBuf> {
    let stem = audio.file_stem()?.to_string_lossy().to_ascii_lowercase();
    let mut fallback = None;
    for path in cues {
        let same = path.file_stem().is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(&stem));
        if same {
            return Some(path.clone());
        }
        if fallback.is_none() {
            fallback = Some(path.clone());
        }
    }
    fallback
}

fn parse_cue_file(path: &Path) -> Result<Vec<CueItem>> {
    let text = fs::read_to_string(path).or_else(|_| {
        fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    })?;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let mut album = String::new();
    let mut album_performer = String::new();
    let mut file: Option<PathBuf> = None;
    let mut raw: Vec<(u32, PathBuf, String, String, Option<f64>)> = Vec::new();
    let mut current: Option<(u32, PathBuf, String, String, Option<f64>)> = None;
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        let Some((cmd, rest)) = line.split_once(char::is_whitespace) else { continue };
        let rest = rest.trim();
        match cmd.to_ascii_uppercase().as_str() {
            "TITLE" => {
                let value = unquote(rest);
                if let Some(track) = current.as_mut() {
                    if track.2.is_empty() { track.2 = value; }
                } else if album.is_empty() {
                    album = value;
                }
            }
            "PERFORMER" => {
                let value = unquote(rest);
                if let Some(track) = current.as_mut() {
                    if track.3.is_empty() { track.3 = value; }
                } else if album_performer.is_empty() {
                    album_performer = value;
                }
            }
            "FILE" => {
                if let Some(track) = current.take() { raw.push(track); }
                let name = unquote(rest.split(" WAVE").next().unwrap_or(rest).split(" MP3").next().unwrap_or(rest));
                let path = PathBuf::from(&name);
                file = Some(if path.is_absolute() { path } else { base.join(path) });
            }
            "TRACK" => {
                if let Some(track) = current.take() { raw.push(track); }
                let Some(audio) = file.clone() else { continue };
                let number = rest.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(raw.len() as u32 + 1);
                current = Some((number, audio, String::new(), String::new(), None));
            }
            "INDEX" => {
                let Some(track) = current.as_mut() else { continue };
                let mut parts = rest.split_whitespace();
                let which = parts.next().unwrap_or("");
                let when = parts.next().unwrap_or("");
                if which == "01" || (which == "00" && track.4.is_none()) {
                    track.4 = parse_cue_time(when);
                }
            }
            _ => {}
        }
    }
    if let Some(track) = current.take() { raw.push(track); }
    let mut out = Vec::new();
    for (i, track) in raw.iter().enumerate() {
        let Some(start) = track.4 else { continue };
        let end = raw[i + 1..].iter().find_map(|next| {
            if same_file(&next.1, &track.1) { next.4.filter(|secs| *secs > start + 0.001) } else { None }
        });
        out.push(CueItem {
            number: track.0,
            audio: track.1.clone(),
            title: if track.2.trim().is_empty() { format!("Track {:02}", track.0) } else { track.2.clone() },
            performer: if track.3.trim().is_empty() { album_performer.clone() } else { track.3.clone() },
            album: album.clone(),
            start,
            end,
        });
    }
    if out.is_empty() { Err(anyhow!("empty cue")) } else { Ok(out) }
}

fn unquote(raw: &str) -> String {
    let raw = raw.trim();
    if let Some(body) = raw.strip_prefix('"') {
        body.split('"').next().unwrap_or(body).to_string()
    } else {
        raw.to_string()
    }
}

fn parse_cue_time(raw: &str) -> Option<f64> {
    let mut parts = raw.split(':');
    let mm: f64 = parts.next()?.parse().ok()?;
    let ss: f64 = parts.next()?.parse().ok()?;
    let ff: f64 = parts.next().unwrap_or("0").parse().ok()?;
    Some(mm * 60.0 + ss + ff / 75.0)
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || a.file_name() == b.file_name()
}

fn dir_stats(dir: &Path) -> (usize, u64) {
    let mut files = 0usize;
    let mut bytes = 0u64;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    files += 1;
                    bytes += meta.len();
                }
            }
        }
    }
    (files, bytes)
}

fn cache_stats(app: &App) -> serde_json::Value {
    let (files, bytes) = dir_stats(&app.data.join("cache"));
    let (cover_files, cover_bytes) = dir_stats(&app.data.join("covers"));
    let (lyric_files, lyric_bytes) = dir_stats(&app.data.join("lyrics"));
    let limit = app.settings.lock().unwrap().get("cache_limit_gb").and_then(|v| v.as_u64()).unwrap_or(20);
    serde_json::json!({
        "files": files,
        "bytes": bytes,
        "covers": {"files": cover_files, "bytes": cover_bytes},
        "lyrics": {"files": lyric_files, "bytes": lyric_bytes},
        "limit_gb": limit
    })
}

fn trim_cache(app: &App) {
    let limit_gb = app.settings.lock().unwrap().get("cache_limit_gb").and_then(|v| v.as_u64()).unwrap_or(20);
    if limit_gb == 0 {
        return;
    }
    let limit = limit_gb.saturating_mul(1024 * 1024 * 1024);
    let dir = app.data.join("cache");
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    total += meta.len();
                    files.push((meta.modified().unwrap_or(std::time::UNIX_EPOCH), meta.len(), path));
                }
            }
        }
    }
    if total <= limit {
        return;
    }
    files.sort_by_key(|item| item.0);
    for (_, size, path) in files {
        if total <= limit {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
        }
    }
}

const LOGO_PNG: &[u8] = include_bytes!("../static/logo.png");
const INDEX_HTML: &str = include_str!("../static/index.html");
