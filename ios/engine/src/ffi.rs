//! C ABI for the SwiftUI player.

use crate::library::ScanProgress;
use crate::player::{Player, Shared};
use crate::smb::NasConfig;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

static SCAN: ScanProgress = ScanProgress {
    folders: std::sync::atomic::AtomicU64::new(0),
    tracks: std::sync::atomic::AtomicU64::new(0),
    skipped: std::sync::atomic::AtomicU64::new(0),
    cancel: std::sync::atomic::AtomicBool::new(false),
};

static PLAYER: Mutex<Option<Player>> = Mutex::new(None);
static SHARED: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

fn with_player<T>(f: impl FnOnce(&mut Player) -> T) -> Option<T> {
    let mut guard = PLAYER.lock().ok()?;
    if guard.is_none() {
        let player = Player::new();
        if let Ok(mut shared) = SHARED.lock() {
            *shared = Some(player.shared());
        }
        *guard = Some(player);
    }
    guard.as_mut().map(f)
}

fn cstr(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .unwrap_or("")
        .to_string()
}

fn out_string(text: String) -> *mut c_char {
    CString::new(text.replace('\0', ""))
        .unwrap_or_else(|_| CString::new("").unwrap())
        .into_raw()
}

#[no_mangle]
pub extern "C" fn chifi_string_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe {
            drop(CString::from_raw(ptr));
        }
    }
}

#[no_mangle]
pub extern "C" fn chifi_connect(
    host: *const c_char,
    share: *const c_char,
    user: *const c_char,
    password: *const c_char,
    root: *const c_char,
) -> *mut c_char {
    let cfg = NasConfig {
        host: cstr(host),
        share: cstr(share),
        username: cstr(user),
        password: cstr(password),
        root: cstr(root),
    };
    let result = with_player(|player| player.connect(cfg));
    match result {
        Some(Ok(())) => out_string("ok".into()),
        Some(Err(e)) => out_string(format!("error: {e:#}")),
        None => out_string("error: player lock".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_remember_source(
    host: *const c_char,
    share: *const c_char,
    user: *const c_char,
    password: *const c_char,
    root: *const c_char,
) {
    let cfg = NasConfig {
        host: cstr(host),
        share: cstr(share),
        username: cstr(user),
        password: cstr(password),
        root: cstr(root),
    };
    let _ = with_player(|player| player.remember_source(cfg));
}

#[no_mangle]
pub extern "C" fn chifi_list(path: *const c_char) -> *mut c_char {
    let path = cstr(path);
    match with_player(|player| player.list_json(&path)) {
        Some(Ok(json)) => out_string(json),
        Some(Err(e)) => out_string(format!("{{\"error\":\"{e:#}\"}}")),
        None => out_string("{\"error\":\"player lock\"}".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_scan(folder: *const c_char) -> *mut c_char {
    let folder = cstr(folder);
    let Some(nas) = with_player(|player| player.nas()).flatten() else {
        return out_string("{\"error\":\"尚未连接 NAS\"}".into());
    };
    SCAN.reset();
    match crate::library::scan(&nas, &folder, &SCAN) {
        Ok(mut tracks) => {
            let json = with_player(|player| {
                player.stamp_tracks(&mut tracks);
                player.merge_library(tracks);
                player.library_json()
            })
            .unwrap_or_else(|| "[]".into());
            out_string(json)
        }
        Err(e) => out_string(format!("{{\"error\":\"{e:#}\"}}")),
    }
}

#[no_mangle]
pub extern "C" fn chifi_refresh_folder(
    folder: *const c_char,
    host: *const c_char,
    share: *const c_char,
) -> *mut c_char {
    let folder = cstr(folder);
    let host = cstr(host);
    let share = cstr(share);
    let nas = match with_player(|player| player.nas_for_source(&host, &share)) {
        Some(Ok(nas)) => nas,
        Some(Err(e)) => return out_string(format!("{{\"error\":\"{e:#}\"}}")),
        None => return out_string("{\"error\":\"player lock\"}".into()),
    };
    SCAN.reset();
    match crate::library::scan_share(&nas, &folder, &SCAN) {
        Ok(tracks) => {
            let drop_missing = !SCAN.cancel.load(Ordering::SeqCst);
            let json = with_player(|player| {
                player.apply_folder_refresh(&folder, &nas, tracks, drop_missing)
            })
            .unwrap_or_else(|| "[]".into());
            out_string(json)
        }
        Err(e) => out_string(format!("{{\"error\":\"{e:#}\"}}")),
    }
}

#[no_mangle]
pub extern "C" fn chifi_scan_progress(folders: *mut u32, tracks: *mut u32, skipped: *mut u32) -> bool {
    if !folders.is_null() {
        unsafe { *folders = SCAN.folders.load(Ordering::SeqCst) as u32 };
    }
    if !tracks.is_null() {
        unsafe { *tracks = SCAN.tracks.load(Ordering::SeqCst) as u32 };
    }
    if !skipped.is_null() {
        unsafe { *skipped = SCAN.skipped.load(Ordering::SeqCst) as u32 };
    }
    !SCAN.cancel.load(Ordering::SeqCst)
}

#[no_mangle]
pub extern "C" fn chifi_scan_cancel() {
    SCAN.cancel.store(true, Ordering::SeqCst);
}

#[no_mangle]
pub extern "C" fn chifi_library() -> *mut c_char {
    out_string(with_player(|player| player.library_json()).unwrap_or_else(|| "[]".into()))
}

#[no_mangle]
pub extern "C" fn chifi_restore_library(json: *const c_char) -> *mut c_char {
    let json = cstr(json);
    match with_player(|player| player.restore_library(&json)) {
        Some(Ok(())) => out_string("ok".into()),
        Some(Err(e)) => out_string(format!("error: {e:#}")),
        None => out_string("error: player lock".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_play_queue(indexes: *const u32, count: u32, start: u32) -> *mut c_char {
    if indexes.is_null() || count == 0 {
        return out_string("error: 没有这首".into());
    }
    let slice = unsafe { std::slice::from_raw_parts(indexes, count as usize) };
    let indexes: Vec<usize> = slice.iter().map(|index| *index as usize).collect();
    match with_player(|player| player.play_queue(&indexes, start as usize)) {
        Some(Ok(())) => out_string("ok".into()),
        Some(Err(e)) => out_string(format!("error: {e:#}")),
        None => out_string("error: player lock".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_set_shuffle(enabled: bool) {
    let _ = with_player(|player| player.set_shuffle(enabled));
}

#[no_mangle]
pub extern "C" fn chifi_set_repeat(mode: u32) {
    let _ = with_player(|player| player.set_repeat(mode.min(2) as u8));
}

#[no_mangle]
pub extern "C" fn chifi_cover() -> *mut c_char {
    out_string(with_player(|player| player.cover_base64()).unwrap_or_default())
}

#[no_mangle]
pub extern "C" fn chifi_queue() -> *mut c_char {
    out_string(with_player(|player| player.queue_json()).unwrap_or_else(|| "[]".into()))
}

#[no_mangle]
pub extern "C" fn chifi_queue_play_next(index: u32) -> *mut c_char {
    match with_player(|player| player.queue_play_next(index as usize)) {
        Some(Ok(())) => out_string("ok".into()),
        Some(Err(e)) => out_string(format!("error: {e:#}")),
        None => out_string("error: player lock".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_queue_append(index: u32) -> *mut c_char {
    match with_player(|player| player.queue_append(index as usize)) {
        Some(Ok(())) => out_string("ok".into()),
        Some(Err(e)) => out_string(format!("error: {e:#}")),
        None => out_string("error: player lock".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_queue_remove(pos: u32) -> *mut c_char {
    match with_player(|player| player.queue_remove(pos as usize)) {
        Some(Ok(())) => out_string("ok".into()),
        Some(Err(e)) => out_string(format!("error: {e:#}")),
        None => out_string("error: player lock".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_queue_clear() {
    let _ = with_player(|player| player.queue_clear());
}

#[no_mangle]
pub extern "C" fn chifi_remove_tracks(indexes: *const u32, count: u32) -> *mut c_char {
    if indexes.is_null() || count == 0 {
        return out_string(with_player(|player| player.library_json()).unwrap_or_else(|| "[]".into()));
    }
    let slice = unsafe { std::slice::from_raw_parts(indexes, count as usize) };
    let indexes: Vec<usize> = slice.iter().map(|index| *index as usize).collect();
    out_string(
        with_player(|player| player.remove_tracks(&indexes)).unwrap_or_else(|| "[]".into()),
    )
}

#[no_mangle]
pub extern "C" fn chifi_update_tracks_meta(
    indexes: *const u32,
    count: u32,
    title: *const c_char,
    artist: *const c_char,
    album: *const c_char,
) -> *mut c_char {
    if indexes.is_null() || count == 0 {
        return out_string(with_player(|player| player.library_json()).unwrap_or_else(|| "[]".into()));
    }
    let slice = unsafe { std::slice::from_raw_parts(indexes, count as usize) };
    let indexes: Vec<usize> = slice.iter().map(|index| *index as usize).collect();
    let title = cstr(title);
    let artist = cstr(artist);
    let album = cstr(album);
    out_string(
        with_player(|player| player.update_tracks_meta(&indexes, &title, &artist, &album))
            .unwrap_or_else(|| "[]".into()),
    )
}

#[no_mangle]
pub extern "C" fn chifi_read_text(path: *const c_char) -> *mut c_char {
    let path = cstr(path);
    match with_player(|player| player.read_text_file(&path)) {
        Some(Ok(text)) => out_string(text),
        Some(Err(e)) => out_string(format!("error: {e:#}")),
        None => out_string("error: player lock".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_set_sleep_end_track(enabled: bool) {
    let _ = with_player(|player| player.set_sleep_end_track(enabled));
}

#[no_mangle]
pub extern "C" fn chifi_play(index: u32) -> *mut c_char {
    match with_player(|player| player.play_index(index as usize)) {
        Some(Ok(())) => out_string("ok".into()),
        Some(Err(e)) => out_string(format!("error: {e:#}")),
        None => out_string("error: player lock".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_pause() {
    let _ = with_player(|player| player.pause());
}

#[no_mangle]
pub extern "C" fn chifi_resume() {
    let _ = with_player(|player| player.resume());
}

#[no_mangle]
pub extern "C" fn chifi_is_playing() -> bool {
    if SHARED.lock().ok().and_then(|guard| guard.clone()).is_none() {
        let _ = with_player(|_| ());
    }
    SHARED
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|shared| shared.is_playing()))
        .unwrap_or(false)
}

#[no_mangle]
pub extern "C" fn chifi_stop() {
    let _ = with_player(|player| player.stop());
}

#[no_mangle]
pub extern "C" fn chifi_next() -> *mut c_char {
    match with_player(|player| player.next()) {
        Some(Ok(())) => out_string("ok".into()),
        Some(Err(e)) => out_string(format!("error: {e:#}")),
        None => out_string("error: player lock".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_previous() -> *mut c_char {
    match with_player(|player| player.previous()) {
        Some(Ok(())) => out_string("ok".into()),
        Some(Err(e)) => out_string(format!("error: {e:#}")),
        None => out_string("error: player lock".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_seek(secs: f64) -> *mut c_char {
    match with_player(|player| player.seek(secs)) {
        Some(Ok(())) => out_string("ok".into()),
        Some(Err(e)) => out_string(format!("error: {e:#}")),
        None => out_string("error: player lock".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_status() -> *mut c_char {
    let status = with_player(|player| {
        player.poll_advance();
        player.status()
    });
    out_string(serde_json::to_string(&status).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub extern "C" fn chifi_lyrics() -> *mut c_char {
    out_string(with_player(|player| player.lyrics_json()).unwrap_or_else(|| "[]".into()))
}

#[no_mangle]
pub extern "C" fn chifi_parse_lrc(text: *const c_char) -> *mut c_char {
    let parsed = crate::lyrics::parse_lrc(&cstr(text));
    out_string(serde_json::to_string(&parsed).unwrap_or_else(|_| "[]".into()))
}

#[no_mangle]
pub extern "C" fn chifi_refresh_tags() {
    let _ = with_player(|player| player.refresh_current_tags());
}

#[no_mangle]
pub extern "C" fn chifi_set_volume(volume: f32) {
    let _ = with_player(|player| player.set_volume(volume));
}

#[no_mangle]
pub extern "C" fn chifi_set_eq(enabled: bool, gains: *const f32) {
    let mut bands = [0.0f32; 10];
    if !gains.is_null() {
        unsafe {
            for (i, slot) in bands.iter_mut().enumerate() {
                *slot = *gains.add(i);
            }
        }
    }
    let _ = with_player(|player| player.set_eq(enabled, bands));
}

#[no_mangle]
pub extern "C" fn chifi_set_replaygain(enabled: bool) {
    let _ = with_player(|player| player.set_replaygain(enabled));
}

#[no_mangle]
pub extern "C" fn chifi_prepare(index: u32) -> *mut c_char {
    match with_player(|player| player.prepare(index as usize)) {
        Some(Ok(json)) => out_string(json),
        Some(Err(e)) => out_string(format!("{{\"error\":\"{e:#}\"}}")),
        None => out_string("{\"error\":\"player lock\"}".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_set_follow_source_rate(follow: bool) {
    let _ = with_player(|player| player.set_follow_source_rate(follow));
}

#[no_mangle]
pub extern "C" fn chifi_ensure_output(preferred_rate: u32) -> u32 {
    with_player(|player| player.ensure_output(preferred_rate).unwrap_or(0)).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn chifi_set_output_rate(rate: u32) -> u32 {
    with_player(|player| player.set_output_rate(rate).unwrap_or(0)).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn chifi_set_output_rate_deferred(rate: u32) -> u32 {
    with_player(|player| player.set_output_rate_deferred(rate).unwrap_or(0)).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn chifi_requested_output_rate(
    usb_audio: bool,
    source_pcm_rate: u32,
    session_rate: u32,
    follow_source: bool,
    fixed_rate: u32,
    max_rate: u32,
) -> u32 {
    crate::rate::requested_rate(crate::rate::OutputRequest {
        usb_audio,
        source_pcm_rate,
        session_rate,
        policy: if follow_source {
            crate::rate::RatePolicy::FollowSource
        } else {
            crate::rate::RatePolicy::Fixed
        },
        fixed_rate,
        max_rate,
    })
}

#[no_mangle]
pub extern "C" fn chifi_render(out: *mut f32, frames: u32) {
    if out.is_null() || frames == 0 {
        return;
    }
    // Render must not wait on the player lock. Status, scan and track changes
    // can hold that lock while they talk to the NAS.
    if SHARED.lock().ok().and_then(|guard| guard.clone()).is_none() {
        let _ = with_player(|_| ());
    }
    let shared = SHARED.lock().ok().and_then(|guard| guard.clone());
    let samples = unsafe { std::slice::from_raw_parts_mut(out, frames as usize * 2) };
    if let Some(shared) = shared {
        crate::player::fill(samples, &shared);
    } else {
        samples.fill(0.0);
    }
}
