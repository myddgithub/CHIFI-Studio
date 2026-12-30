//! C ABI for the SwiftUI player.

use crate::player::{Player, Shared};
use crate::smb::NasConfig;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::sync::{Arc, Mutex};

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
    match with_player(|player| player.scan(&folder)) {
        Some(Ok(json)) => out_string(json),
        Some(Err(e)) => out_string(format!("{{\"error\":\"{e:#}\"}}")),
        None => out_string("{\"error\":\"player lock\"}".into()),
    }
}

#[no_mangle]
pub extern "C" fn chifi_library() -> *mut c_char {
    out_string(with_player(|player| player.library_json()).unwrap_or_else(|| "[]".into()))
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

/// Decoder play flag, read without waiting on a status snapshot.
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
pub extern "C" fn chifi_resume() {
    let _ = with_player(|player| player.resume());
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
