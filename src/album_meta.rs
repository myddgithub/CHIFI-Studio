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
    apply_sidecar_matching(library, |_| true)
}

/// Apply saved album files only to tracks inside `folder`.
pub fn apply_sidecar_under(library: &mut crate::library::Library, folder: &Path) -> bool {
    apply_sidecar_matching(library, |track| {
        crate::library::folder_contains(Path::new(&track.folder), folder)
            || crate::library::folder_contains(&track.path, folder)
    })
}

fn apply_sidecar_matching(
    library: &mut crate::library::Library,
    keep: impl Fn(&crate::library::Track) -> bool,
) -> bool {
    let mut changed = false;
    let folders: Vec<PathBuf> = library
        .tracks
        .iter()
        .map(|track| PathBuf::from(&track.folder))
        .collect();
    let mut cache: std::collections::HashMap<PathBuf, Option<AlbumSidecar>> =
        std::collections::HashMap::new();
    for (track, folder) in library.tracks.iter_mut().zip(folders) {
        if !keep(track) {
            continue;
        }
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
        if (track.album.trim().is_empty() || track.album == folder_name(&folder))
            && !sidecar.album.is_empty()
            && track.album != sidecar.album
        {
            track.album = sidecar.album.clone();
            changed = true;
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

/// Album information shown in the lyrics panel while an album is activated:
/// the same fields the web player shows in its album preview.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AlbumInfo {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub year: String,
    #[serde(default)]
    pub genre: String,
    #[serde(default)]
    pub company: String,
    #[serde(default)]
    pub desc: String,
}

fn album_info_cache_path(artist: &str, album: &str) -> PathBuf {
    // FNV-1a: stable across builds, like the lyrics cache.
    let key = format!(
        "album|{}|{}",
        artist.trim().to_lowercase(),
        album.trim().to_lowercase()
    );
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    crate::persist::cache_base()
        .join("albuminfo")
        .join(format!("{hash:016x}.json"))
}

fn write_album_info_cache(path: &Path, info: &AlbumInfo) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string(info) {
        let _ = fs::write(path, text);
    }
}

/// Look up an album's name, artist, year, genre, label and introduction.
///
/// This mirrors the web player's `/api/albuminfo`: QQ Music and NetEase give a
/// written introduction, iTunes is used when neither answers. The first answer
/// with an introduction wins; otherwise the first basic answer is kept. The
/// result is cached in the player's data directory, never in the music folder.
pub fn lookup_album_info(artist: &str, album: &str) -> Result<AlbumInfo, String> {
    let artist = artist.trim();
    let album = album.trim();
    if artist.is_empty() && album.is_empty() {
        return Err("empty query".into());
    }
    let cache = album_info_cache_path(artist, album);
    if cache.is_file() {
        if let Ok(bytes) = fs::read(&cache) {
            if let Ok(info) = serde_json::from_slice::<AlbumInfo>(&bytes) {
                return Ok(info);
            }
        }
    }
    let mut basic: Option<AlbumInfo> = None;
    let mut errors = Vec::new();
    for result in [
        qq_album_info(artist, album),
        netease_album_info(artist, album),
        itunes_album_info(artist, album),
    ] {
        match result {
            Ok(info) => {
                if !info.desc.trim().is_empty() {
                    write_album_info_cache(&cache, &info);
                    return Ok(info);
                }
                if basic.is_none() {
                    basic = Some(info);
                }
            }
            Err(err) => errors.push(err),
        }
    }
    if let Some(info) = basic {
        write_album_info_cache(&cache, &info);
        return Ok(info);
    }
    Err(format!("album info not found: {}", errors.join("; ")))
}

fn get_json_timeout(url: &str, referer: &str, secs: u64) -> Result<serde_json::Value, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(secs))
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 Chrome/120 Safari/537.36")
        .build();
    let resp = agent
        .get(url)
        .set("Referer", referer)
        .call()
        .map_err(|e| format!("album info request: {e}"))?;
    resp.into_json::<serde_json::Value>()
        .map_err(|e| format!("album info json: {e}"))
}

fn collapse_spaces(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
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

pub(crate) fn album_search_queries(artist: &str, album: &str) -> Vec<String> {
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

fn itunes_album_info(artist: &str, album: &str) -> Result<AlbumInfo, String> {
    for term in album_search_queries(artist, album).into_iter().take(5) {
        let url = format!(
            "https://itunes.apple.com/search?term={}&entity=album&limit=12",
            urlencoding::encode(&term)
        );
        let Ok(search) = get_json_timeout(&url, "https://itunes.apple.com/", 5) else {
            continue;
        };
        let Some(results) = search.get("results").and_then(|v| v.as_array()) else {
            continue;
        };
        let mut best: Option<(i32, &serde_json::Value)> = None;
        for item in results {
            let name = item
                .get("collectionName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let singer = item
                .get("artistName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if name.is_empty() {
                continue;
            }
            let score = album_match_score(singer, name, artist, album);
            if score < 70
                || best
                    .as_ref()
                    .is_some_and(|(best_score, _)| score <= *best_score)
            {
                continue;
            }
            best = Some((score, item));
        }
        if let Some((_, item)) = best {
            let name = item
                .get("collectionName")
                .and_then(|v| v.as_str())
                .unwrap_or(album);
            let singer = item
                .get("artistName")
                .and_then(|v| v.as_str())
                .unwrap_or(artist);
            let date = item
                .get("releaseDate")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let year: String = date.chars().take(4).collect();
            let year = if year.len() == 4 && year.chars().all(|c| c.is_ascii_digit()) {
                year
            } else {
                String::new()
            };
            let genre = clean_album_field(
                item.get("primaryGenreName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
            );
            let company =
                clean_album_field(item.get("copyright").and_then(|v| v.as_str()).unwrap_or(""));
            return Ok(AlbumInfo {
                source: "itunes".into(),
                artist: singer.into(),
                album: name.into(),
                year,
                genre,
                company,
                desc: String::new(),
            });
        }
    }
    Err("itunes album miss".into())
}

fn qq_album_info(artist: &str, album: &str) -> Result<AlbumInfo, String> {
    let mut basic: Option<AlbumInfo> = None;
    let mut tried: Vec<String> = Vec::new();
    for query in album_search_queries(artist, album) {
        let url = format!(
            "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w={}&t=8&format=json&p=1&n=8&cr=1&new_json=1",
            urlencoding::encode(&query)
        );
        let Ok(search) = get_json_timeout(&url, "https://y.qq.com/", 3) else {
            continue;
        };
        let list = search
            .pointer("/data/album/list")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let candidates: Vec<(String, String)> = list
            .iter()
            .map(|item| {
                (
                    item.get("singerName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    item.get("albumName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                )
            })
            .collect();
        let mut order: Vec<(usize, i32)> = candidates
            .iter()
            .enumerate()
            .map(|(i, (cand_artist, cand_album))| {
                (i, album_match_score(cand_artist, cand_album, artist, album))
            })
            .filter(|(_, score)| *score >= 70)
            .collect();
        order.sort_by_key(|entry| std::cmp::Reverse(entry.1));
        let Some(top_score) = order.first().map(|(_, score)| *score) else {
            continue;
        };
        let near: Vec<(usize, i32)> = order
            .into_iter()
            .filter(|(_, score)| *score >= top_score - 8)
            .take(4)
            .collect();
        let mut query_basic: Option<AlbumInfo> = None;
        for (idx, _) in near {
            let mid = list[idx]
                .get("albumMID")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if mid.is_empty() || tried.iter().any(|item| item == mid) {
                continue;
            }
            tried.push(mid.to_string());
            let Ok(detail) = get_json_timeout(
                &format!(
                    "https://c.y.qq.com/v8/fcg-bin/fcg_v8_album_info_cp.fcg?albummid={}&format=json",
                    urlencoding::encode(mid)
                ),
                "https://y.qq.com/",
                10,
            ) else {
                continue;
            };
            let Some(data) = detail.get("data") else {
                continue;
            };
            let name = data
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(&candidates[idx].1);
            let singer = data
                .get("singername")
                .and_then(|v| v.as_str())
                .unwrap_or(&candidates[idx].0);
            let date = data.get("aDate").and_then(|v| v.as_str()).unwrap_or("");
            let year: String = date.chars().take(4).collect();
            let year = if year.len() == 4 && year.chars().all(|c| c.is_ascii_digit()) {
                year
            } else {
                String::new()
            };
            let genre = clean_album_field(data.get("genre").and_then(|v| v.as_str()).unwrap_or(""));
            let company =
                clean_album_field(data.get("company").and_then(|v| v.as_str()).unwrap_or(""));
            let desc = clean_album_desc(data.get("desc").and_then(|v| v.as_str()).unwrap_or(""));
            let value = AlbumInfo {
                source: "qq".into(),
                artist: singer.into(),
                album: name.into(),
                year,
                genre,
                company,
                desc,
            };
            if !value.desc.is_empty() {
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
    basic.ok_or_else(|| "qq album miss".to_string())
}

fn netease_album_info(artist: &str, album: &str) -> Result<AlbumInfo, String> {
    let mut basic: Option<AlbumInfo> = None;
    let mut tried: Vec<i64> = Vec::new();
    for query in album_search_queries(artist, album) {
        let url = format!(
            "https://music.163.com/api/search/get/web?s={}&type=10&offset=0&total=true&limit=8",
            urlencoding::encode(&query)
        );
        let Ok(search) = get_json_timeout(&url, "https://music.163.com/", 3) else {
            continue;
        };
        let list = search
            .pointer("/result/albums")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let candidates: Vec<(String, String)> = list
            .iter()
            .map(|item| {
                (
                    item.pointer("/artist/name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    item.get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                )
            })
            .collect();
        let mut order: Vec<(usize, i32)> = candidates
            .iter()
            .enumerate()
            .map(|(i, (cand_artist, cand_album))| {
                (i, album_match_score(cand_artist, cand_album, artist, album))
            })
            .filter(|(_, score)| *score >= 70)
            .collect();
        order.sort_by_key(|entry| std::cmp::Reverse(entry.1));
        for (idx, _) in order.into_iter().take(3) {
            let Some(id) = list[idx].get("id").and_then(|v| v.as_i64()) else {
                continue;
            };
            if tried.contains(&id) {
                continue;
            }
            tried.push(id);
            let Ok(detail) = get_json_timeout(
                &format!("https://music.163.com/api/v1/album/{id}"),
                "https://music.163.com/",
                3,
            ) else {
                continue;
            };
            let Some(data) = detail.get("album") else {
                continue;
            };
            let name = data
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(&candidates[idx].1);
            let singer = data
                .pointer("/artist/name")
                .and_then(|v| v.as_str())
                .unwrap_or(&candidates[idx].0);
            let desc = clean_album_desc(
                data.get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
            );
            let company =
                clean_album_field(data.get("company").and_then(|v| v.as_str()).unwrap_or(""));
            let genre = clean_album_field(data.get("tags").and_then(|v| v.as_str()).unwrap_or(""));
            let ms = data
                .get("publishTime")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let year = if ms > 0 {
                year_from_unix_ms(ms)
            } else {
                String::new()
            };
            let value = AlbumInfo {
                source: "netease".into(),
                artist: singer.into(),
                album: name.into(),
                year,
                genre,
                company,
                desc,
            };
            if !value.desc.is_empty() {
                return Ok(value);
            }
            if basic.is_none() {
                basic = Some(value);
            }
        }
    }
    basic.ok_or_else(|| "netease album miss".to_string())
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
    let mut out = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace("&nbsp;", " ");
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
    if text == "未确定" {
        String::new()
    } else {
        text.to_string()
    }
}

fn year_from_unix_ms(ms: i64) -> String {
    // Civil year of the UTC date (Howard Hinnant's algorithm).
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

fn is_format_segment(segment: &str) -> bool {
    let lower = segment.to_lowercase();
    let starts_digit = lower
        .chars()
        .next()
        .map(|c| c.is_ascii_digit())
        .unwrap_or(false);
    lower.contains("khz")
        || lower.contains("hdtrack")
        || lower.contains("24bit")
        || lower.contains("16bit")
        || lower.contains("32bit")
        || (starts_digit && (lower.contains("bit") || lower.contains('k')))
        || matches!(
            lower.as_str(),
            "sacd" | "dsd" | "flac" | "wav" | "ape" | "cue" | "hires" | "hi-res" | "mp3"
        )
        || lower.contains("无损")
        || lower.contains("分轨")
        || lower.contains("整轨")
        || lower.contains("镜像")
}

fn strip_format_suffix(text: &str) -> String {
    let normalized = text.replace('／', "/").replace('｜', "|");
    let segments: Vec<&str> = normalized.split(['/', '|']).collect();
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

pub(crate) fn album_title_candidates(album: &str) -> Vec<String> {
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
        || raw
            .chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false);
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
    if matches!(
        norm.as_str(),
        "va" | "various"
            | "variousartists"
            | "群星"
            | "合辑"
            | "精选"
            | "未知艺人"
            | "unknown"
            | "unknownartist"
            | "na"
    ) {
        return true;
    }
    [
        "variousartists",
        "群星",
        "合辑",
        "集锦",
        "典藏",
        "unknownartist",
        "群星合唱",
    ]
    .iter()
    .any(|key| norm.contains(key))
}

fn is_compilation_album(album: &str) -> bool {
    let lower = album.to_lowercase();
    if lower.contains("absolute sound")
        || lower.contains("绝对的声音")
        || lower.contains("絕對的聲音")
    {
        return true;
    }
    let cleaned = lower.replace(['（', '(', '【', '['], " ");
    if cleaned
        .split_whitespace()
        .any(|word| word.trim_matches(|c: char| !c.is_alphanumeric()) == "tas")
    {
        return true;
    }
    [
        "发烧",
        "發燒",
        "天碟",
        "试音",
        "試音",
        "精选",
        "精選",
        "示范",
        "示範",
        "音响",
        "音響",
        "监听",
        "監聽",
        "audiophile",
        "hifi",
        "hi-fi",
        "sampler",
        "唱片",
        "雨果",
        "瑞鸣",
        "达人",
        "风林",
        "妙音",
        "惠威",
        "天乐",
        "柏菲",
        "雨林",
    ]
    .iter()
    .any(|key| lower.contains(key))
}

fn is_tas_title(text: &str) -> bool {
    let lower = text.to_lowercase();
    if lower.contains("absolute sound")
        || lower.contains("绝对的声音")
        || lower.contains("絕對的聲音")
    {
        return true;
    }
    let cleaned = lower.replace(['（', '(', '【', '['], " ");
    cleaned
        .split_whitespace()
        .any(|word| word.trim_matches(|c: char| !c.is_alphanumeric()) == "tas")
}

pub(crate) fn album_match_score(
    cand_artist: &str,
    cand_album: &str,
    artist: &str,
    album: &str,
) -> i32 {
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
            let contains_ok =
                q.chars().count() >= 4 && c.chars().count() >= 4 && !numeric(q) && !numeric(c);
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
    let years_overlap =
        !q_years.is_empty() && !c_years.is_empty() && q_years.iter().any(|y| c_years.contains(y));
    let years_conflict = !q_years.is_empty() && !c_years.is_empty() && !years_overlap;
    // "TAS" and "绝对的声音" are the same compilation series in two languages.
    if is_tas_title(album)
        && is_tas_title(cand_album)
        && (years_overlap || (q_years.is_empty() && c_years.is_empty()))
    {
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
                .split(|c: char| {
                    c.is_whitespace() || matches!(c, '/' | '&' | ',' | ';' | '、' | '·' | '×')
                })
                .map(album_norm)
                .filter(|s| !s.is_empty())
                .collect();
            if parts
                .iter()
                .any(|p| !cr.is_empty() && (cr.contains(p) || p.contains(&cr)))
            {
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

/// MD5 over the audio packets of a file, as ffmpeg reads them without
/// decoding. Two files with the same value carry the same audio, whatever
/// their tags, padding or cover art look like.
fn audio_fingerprint(ffmpeg: &Path, path: &Path) -> Result<String, String> {
    let mut cmd = crate::separate::hidden(Command::new(ffmpeg));
    let out = cmd
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-map", "0:a", "-c", "copy", "-f", "md5", "-"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let value = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("MD5="))
        .unwrap_or("")
        .to_string();
    if !out.status.success() || value.len() != 32 {
        return Err(format!("cannot read the audio of {}", path.display()));
    }
    Ok(value)
}

/// The retagged copy must hold exactly the audio of the original.
fn same_audio(ffmpeg: &Path, original: &Path, copy: &Path) -> Result<(), String> {
    let want = audio_fingerprint(ffmpeg, original)?;
    let got = audio_fingerprint(ffmpeg, copy)?;
    if want != got {
        return Err("retagged copy does not match the original audio".into());
    }
    Ok(())
}

fn tag_sibling(path: &Path, kind: &str) -> PathBuf {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("bin");
    path.with_extension(format!("chifi-{kind}.{ext}"))
}

/// Put `copy` in the place of `path`.
///
/// `check` runs first, while the original is still where it was; when it
/// fails the copy is deleted and nothing else changes. The original is then
/// moved aside, the copy moved in, and only after the new file is seen in
/// place with the copy's size is the original deleted. Any failure on the way
/// puts the original back.
fn replace_checked(
    path: &Path,
    copy: &Path,
    check: impl FnOnce(&Path, &Path) -> Result<(), String>,
) -> Result<(), String> {
    let copy_len = fs::metadata(copy).map(|m| m.len()).unwrap_or(0);
    if copy_len == 0 {
        let _ = fs::remove_file(copy);
        return Err("retagged copy is empty".into());
    }
    if let Err(err) = check(path, copy) {
        let _ = fs::remove_file(copy);
        return Err(err);
    }
    let backup = tag_sibling(path, "bak");
    if backup.exists() {
        // Left by an interrupted run. It may be the only good copy of some
        // earlier state, so it is never deleted blindly.
        let _ = fs::remove_file(copy);
        return Err(format!("backup already exists: {}", backup.display()));
    }
    fs::rename(path, &backup).map_err(|e| {
        let _ = fs::remove_file(copy);
        e.to_string()
    })?;
    if let Err(err) = fs::rename(copy, path) {
        let _ = fs::rename(&backup, path);
        let _ = fs::remove_file(copy);
        return Err(err.to_string());
    }
    let in_place = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if in_place != copy_len {
        let _ = fs::remove_file(path);
        let _ = fs::rename(&backup, path);
        return Err("retagged file did not arrive intact; original restored".into());
    }
    let _ = fs::remove_file(&backup);
    Ok(())
}

/// A run that stopped between the two renames leaves the audio only under its
/// backup name. Put it back before anything else touches the folder.
fn restore_interrupted(path: &Path) {
    let backup = tag_sibling(path, "bak");
    if !path.exists() && backup.is_file() {
        let _ = fs::rename(&backup, path);
    }
}

/// Remux tags into a temporary file, check it, then replace the original. DSD
/// and ISO stay untouched; their metadata lives in the sidecar and the playlist.
pub fn write_file_tags(path: &Path, title: &str, artist: &str, album: &str) -> Result<(), String> {
    if path.to_string_lossy().contains("|SACD|") || !taggable(path) {
        return Err("tags skipped".into());
    }
    let Some(ffmpeg) = crate::transcode::find_ffmpeg() else {
        return Err("ffmpeg missing".into());
    };
    restore_interrupted(path);
    let tmp = tag_sibling(path, "tag");
    let mut cmd = crate::separate::hidden(Command::new(&ffmpeg));
    let status = cmd
        .args(["-y", "-nostdin", "-i"])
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
    replace_checked(path, &tmp, |original, copy| {
        same_audio(&ffmpeg, original, copy)
    })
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

    #[test]
    fn album_queries_split_folder_style_names() {
        let titles = album_title_candidates("1963 - The Beatles - Please Please Me");
        assert!(
            titles.iter().any(|title| title == "Please Please Me"),
            "candidates: {titles:?}"
        );
        let queries = album_search_queries("邓丽君", "邓丽君 - 小城故事");
        assert!(
            queries.iter().any(|query| query == "小城故事"),
            "queries: {queries:?}"
        );
    }

    #[test]
    fn album_match_prefers_the_right_artist_and_rejects_another_album() {
        let right = album_match_score("邓丽君", "小城故事", "邓丽君", "小城故事");
        let wrong = album_match_score("Someone Else", "Another Album", "邓丽君", "小城故事");
        assert!(right >= 70, "score {right}");
        assert!(wrong < 70, "score {wrong}");
    }

    #[test]
    fn album_description_is_cleaned_and_garbled_text_is_dropped() {
        let cleaned = clean_album_desc("Line one<br>Line two&nbsp;!");
        assert_eq!(cleaned, "Line one\nLine two !");
        let garbled = "αβγδεζηθικλμνξοπρστυφχψωαβγδε";
        assert_eq!(clean_album_desc(garbled), "");
    }

    #[test]
    fn album_match_accepts_tas_series_names() {
        let score = album_match_score("Various Artists", "TAS 2015", "群星", "绝对的声音2015");
        assert!(score >= 70, "score {score}");
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("chifi-tag-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_copy_that_fails_the_check_never_replaces_the_original() {
        let dir = temp_dir("reject");
        let path = dir.join("song.flac");
        let copy = tag_sibling(&path, "tag");
        fs::write(&path, b"original audio").unwrap();
        fs::write(&copy, b"broken").unwrap();
        let err = replace_checked(&path, &copy, |_, _| Err("different audio".into())).unwrap_err();
        assert_eq!(err, "different audio");
        assert_eq!(fs::read(&path).unwrap(), b"original audio");
        assert_eq!(
            names(&dir),
            ["song.flac"],
            "no temporary or backup file is left"
        );

        // An empty copy is refused before the check even runs.
        fs::write(&copy, b"").unwrap();
        assert!(replace_checked(&path, &copy, |_, _| Ok(())).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"original audio");
        assert_eq!(names(&dir), ["song.flac"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_checked_copy_replaces_the_original_and_the_backup_goes() {
        let dir = temp_dir("accept");
        let path = dir.join("song.flac");
        let copy = tag_sibling(&path, "tag");
        fs::write(&path, b"original audio").unwrap();
        fs::write(&copy, b"retagged audio").unwrap();
        replace_checked(&path, &copy, |original, copy| {
            // The original is still in place while the check runs.
            assert_eq!(fs::read(original).unwrap(), b"original audio");
            assert_eq!(fs::read(copy).unwrap(), b"retagged audio");
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"retagged audio");
        assert_eq!(names(&dir), ["song.flac"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_older_backup_is_never_deleted_and_an_interrupted_run_is_undone() {
        let dir = temp_dir("backup");
        let path = dir.join("song.flac");
        let copy = tag_sibling(&path, "tag");
        let backup = tag_sibling(&path, "bak");
        fs::write(&path, b"current").unwrap();
        fs::write(&backup, b"older state").unwrap();
        fs::write(&copy, b"retagged").unwrap();
        assert!(replace_checked(&path, &copy, |_, _| Ok(())).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"current");
        assert_eq!(fs::read(&backup).unwrap(), b"older state");

        // The audio exists only under the backup name: put it back.
        fs::remove_file(&path).unwrap();
        restore_interrupted(&path);
        assert_eq!(fs::read(&path).unwrap(), b"older state");
        assert!(!backup.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Real ffmpeg: tags are written and the audio is bit-identical afterwards.
    #[test]
    fn tags_are_written_and_the_audio_is_unchanged() {
        let Some(ffmpeg) = crate::transcode::find_ffmpeg() else {
            eprintln!("skipped: ffmpeg not found");
            return;
        };
        let dir = temp_dir("ffmpeg");
        let wav = dir.join("tone.wav");
        let samples: Vec<f32> = (0..44_100 * 2)
            .flat_map(|i| {
                let v = (i as f32 * 0.05).sin() * 0.5;
                [v, v]
            })
            .collect();
        crate::separate::write_wav_pcm16(&wav, &samples, 44_100).unwrap();
        let flac = dir.join("01 - 小城故事 & more.flac");
        let made = crate::separate::hidden(Command::new(&ffmpeg))
            .args(["-v", "error", "-y", "-i"])
            .arg(&wav)
            .arg(&flac)
            .status()
            .unwrap();
        assert!(made.success());
        let before = audio_fingerprint(&ffmpeg, &flac).unwrap();
        let pcm_before = crate::engine::decoder::decode_file(&flac, 44_100)
            .unwrap()
            .samples;

        write_file_tags(&flac, "小城故事", "邓丽君", "岛国之情歌").unwrap();

        assert_eq!(audio_fingerprint(&ffmpeg, &flac).unwrap(), before);
        let pcm_after = crate::engine::decoder::decode_file(&flac, 44_100)
            .unwrap()
            .samples;
        assert_eq!(pcm_before, pcm_after, "decoded audio changed");
        let tags = crate::engine::decoder::probe_info(&flac).expect("probe");
        assert_eq!(tags.title, "小城故事");
        assert_eq!(tags.artist, "邓丽君");
        assert_eq!(tags.album, "岛国之情歌");
        assert_eq!(
            names(&dir),
            ["01 - 小城故事 & more.flac", "tone.wav"],
            "no temporary or backup file is left"
        );

        // A different file is told apart.
        let other = dir.join("other.flac");
        let quiet: Vec<f32> = samples.iter().map(|v| v * 0.5).collect();
        crate::separate::write_wav_pcm16(&wav, &quiet, 44_100).unwrap();
        crate::separate::hidden(Command::new(&ffmpeg))
            .args(["-v", "error", "-y", "-i"])
            .arg(&wav)
            .arg(&other)
            .status()
            .unwrap();
        assert!(same_audio(&ffmpeg, &flac, &other).is_err());
        assert!(same_audio(&ffmpeg, &flac, &flac).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}
