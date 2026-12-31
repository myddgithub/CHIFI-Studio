//! Playback: decode on a worker thread, play through the default output.

use crate::decode::{open_track, read_tags, OpenTrack};
use crate::dsp::{DspChain, DspSettings};
use crate::library::LibraryTrack;
use crate::lyrics::{parse_lrc, sidecar_names, LyricLine};
use crate::output::Output;
use crate::smb::{same_endpoint, Nas, NasConfig};
use crate::source::{LocalFile, SmbFile};
use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub struct Player {
    nas: Option<Arc<Nas>>,
    sessions: Mutex<HashMap<String, Arc<Nas>>>,
    credentials: Mutex<Vec<NasConfig>>,
    active_login: Option<NasConfig>,
    library: Vec<LibraryTrack>,
    queue: Vec<usize>,
    queue_pos: usize,
    dsp: DspSettings,
    shared: Arc<Shared>,
    output: Output,
    decode_stop: Arc<AtomicBool>,
    status: String,
    output_rate: u32,
    source_rate: u32,
    pcm_rate: u32,
    follow_source_rate: bool,
    restart_position: Option<f64>,
    current_duration: f64,
    manual_output: bool,
    lyrics_cache: Mutex<(String, Vec<LyricLine>)>,
    shuffle: bool,
    /// 0 = stop at the end, 1 = repeat the queue, 2 = repeat one track.
    repeat: u8,
    shuffle_state: u64,
    cover_cache: Mutex<Option<(String, String)>>,
    folder_cache: Mutex<Option<(String, Vec<crate::smb::DirItem>)>>,
    sleep_end_track: bool,
}

pub struct Shared {
    samples: Mutex<Vec<f32>>,
    cursor: Mutex<usize>,
    playing: AtomicBool,
    finished: AtomicBool,
    position_frames: AtomicU64,
    sample_rate: AtomicU64,
    dsp: Mutex<DspChain>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Status {
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub path: String,
    pub host: String,
    pub share: String,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub output_rate: u32,
    pub source_rate: u32,
    pub pcm_rate: u32,
    pub message: String,
    pub lyric: String,
}

impl Shared {
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::SeqCst)
    }
}

impl Player {
    pub fn new() -> Self {
        Self {
            nas: None,
            sessions: Mutex::new(HashMap::new()),
            credentials: Mutex::new(Vec::new()),
            active_login: None,
            library: Vec::new(),
            queue: Vec::new(),
            queue_pos: 0,
            dsp: DspSettings::default(),
            shared: Arc::new(Shared {
                samples: Mutex::new(Vec::new()),
                cursor: Mutex::new(0),
                playing: AtomicBool::new(false),
                finished: AtomicBool::new(false),
                position_frames: AtomicU64::new(0),
                sample_rate: AtomicU64::new(48_000),
                dsp: Mutex::new(DspChain::new(48_000.0)),
            }),
            output: Output::new(),
            decode_stop: Arc::new(AtomicBool::new(false)),
            status: String::new(),
            output_rate: 48_000,
            source_rate: 0,
            pcm_rate: 0,
            follow_source_rate: true,
            restart_position: None,
            current_duration: 0.0,
            manual_output: false,
            lyrics_cache: Mutex::new((String::new(), Vec::new())),
            shuffle: false,
            repeat: 1,
            shuffle_state: 0x9E37_79B9_7F4A_7C15,
            cover_cache: Mutex::new(None),
            folder_cache: Mutex::new(None),
            sleep_end_track: false,
        }
    }

    /// Host tests pull PCM themselves and must not open CoreAudio.
    pub fn use_manual_output(&mut self, rate: u32) {
        self.manual_output = true;
        self.output_rate = if rate == 0 { 48_000 } else { rate };
    }

    pub fn remember_source(&mut self, mut cfg: NasConfig) {
        if cfg.password.is_empty() {
            if let Some(password) = self.password_for(&cfg.host, &cfg.username) {
                cfg.password = password;
            }
        }
        let mut credentials = self.credentials.lock();
        if let Some(slot) = credentials.iter_mut().find(|item| {
            same_endpoint(&item.host, &item.share, &cfg.host, &cfg.share)
                && item.username.trim().eq_ignore_ascii_case(cfg.username.trim())
        }) {
            if !cfg.password.is_empty() {
                slot.password = cfg.password;
            }
            slot.root = cfg.root;
            slot.username = cfg.username;
            slot.host = cfg.host;
            slot.share = cfg.share;
        } else {
            credentials.push(cfg);
        }
    }

    fn password_for(&self, host: &str, username: &str) -> Option<String> {
        if let Some(login) = &self.active_login {
            if login.host.trim().eq_ignore_ascii_case(host.trim())
                && login.username.trim().eq_ignore_ascii_case(username.trim())
                && !login.password.is_empty()
            {
                return Some(login.password.clone());
            }
        }
        self.credentials.lock().iter().find_map(|cfg| {
            if cfg.host.trim().eq_ignore_ascii_case(host.trim())
                && cfg.username.trim().eq_ignore_ascii_case(username.trim())
                && !cfg.password.is_empty()
            {
                Some(cfg.password.clone())
            } else {
                None
            }
        })
    }

    pub fn connect(&mut self, cfg: NasConfig) -> Result<()> {
        self.remember_source(cfg.clone());
        let cfg = self
            .credentials
            .lock()
            .iter()
            .find(|item| {
                same_endpoint(&item.host, &item.share, &cfg.host, &cfg.share)
                    && item.username.trim().eq_ignore_ascii_case(cfg.username.trim())
            })
            .cloned()
            .unwrap_or(cfg);
        let nas = Arc::new(Nas::connect(&cfg)?);
        self.sessions.lock().insert(nas.source_key(), Arc::clone(&nas));
        self.active_login = Some(cfg);
        self.nas = Some(nas);
        self.bind_unsourced_tracks();
        self.status = "已连接".into();
        Ok(())
    }

    fn filled_credentials(&self) -> Vec<NasConfig> {
        let mut credentials = self.credentials.lock().clone();
        for cfg in &mut credentials {
            if cfg.password.is_empty() {
                if let Some(password) = self.password_for(&cfg.host, &cfg.username) {
                    cfg.password = password;
                }
            }
        }
        credentials
    }

    fn session_for(&self, cfg: &NasConfig) -> Result<Arc<Nas>> {
        if let Some(nas) = self.nas.as_ref() {
            if same_endpoint(nas.host(), nas.share_name(), &cfg.host, &cfg.share) {
                return Ok(Arc::clone(nas));
            }
        }
        if let Some(nas) = self.sessions.lock().values().find(|nas| {
            same_endpoint(nas.host(), nas.share_name(), &cfg.host, &cfg.share)
        }).cloned() {
            return Ok(nas);
        }
        let mut cfg = cfg.clone();
        if cfg.password.is_empty() {
            if let Some(password) = self.password_for(&cfg.host, &cfg.username) {
                cfg.password = password;
            }
        }
        let nas = Arc::new(Nas::connect(&cfg)?);
        self.sessions
            .lock()
            .insert(nas.source_key(), Arc::clone(&nas));
        Ok(nas)
    }

    fn bind_unsourced_tracks(&mut self) {
        if !self
            .library
            .iter()
            .any(|track| track.host.is_empty() || track.share.is_empty())
        {
            return;
        }
        let mut roots = Vec::new();
        for cfg in self.filled_credentials() {
            let Ok(nas) = self.session_for(&cfg) else {
                continue;
            };
            let Ok(items) = nas.list_share("") else {
                continue;
            };
            roots.push((
                nas.host().to_string(),
                nas.share_name().to_string(),
                items.into_iter().map(|item| item.name).collect::<Vec<_>>(),
            ));
        }
        if roots.is_empty() {
            return;
        }
        for track in &mut self.library {
            if track.host.is_empty() || track.share.is_empty() {
                if let Some((host, share)) = crate::library::unique_share_for_path(&track.path, &roots)
                {
                    track.host = host;
                    track.share = share;
                }
            }
        }
    }

    pub fn stamp_tracks(&self, tracks: &mut [LibraryTrack]) {
        if let Some(nas) = self.nas.as_ref() {
            crate::library::stamp_source(tracks, nas);
        }
    }

    fn nas_for_track(&self, track: &LibraryTrack) -> Result<Arc<Nas>> {
        if track.host.is_empty() || track.share.is_empty() {
            return self
                .nas
                .clone()
                .ok_or_else(|| anyhow!("尚未连接 NAS"));
        }
        if let Some(nas) = self.nas.as_ref() {
            if same_endpoint(nas.host(), nas.share_name(), &track.host, &track.share) {
                return Ok(Arc::clone(nas));
            }
        }
        if let Some(nas) = self
            .sessions
            .lock()
            .values()
            .find(|nas| same_endpoint(nas.host(), nas.share_name(), &track.host, &track.share))
            .cloned()
        {
            return Ok(nas);
        }
        let cfg = self
            .filled_credentials()
            .into_iter()
            .find(|cfg| same_endpoint(&cfg.host, &cfg.share, &track.host, &track.share))
            .ok_or_else(|| anyhow!("还没有登录 {} / {}", track.host, track.share))?;
        self.session_for(&cfg)
    }

    pub fn list_json(&self, path: &str) -> Result<String> {
        let nas = self.nas.as_ref().ok_or_else(|| anyhow!("尚未连接 NAS"))?;
        Ok(serde_json::to_string(&nas.list(path)?)?)
    }

    pub fn nas(&self) -> Option<Arc<Nas>> {
        self.nas.clone()
    }

    pub fn merge_library(&mut self, tracks: Vec<LibraryTrack>) -> usize {
        let current = self.current_track().ok().map(|track| {
            (
                track.host.clone(),
                track.share.clone(),
                track.path.clone(),
                track.track_id.clone(),
                track.cue_start,
            )
        });
        let added = crate::library::merge_tracks(&mut self.library, tracks);
        self.queue = (0..self.library.len()).collect();
        if let Some((host, share, path, track_id, cue_start)) = current {
            if let Some(index) = self.library.iter().position(|track| {
                track.host == host
                    && track.share == share
                    && track.path == path
                    && track.track_id == track_id
                    && track.cue_start == cue_start
            }) {
                self.queue_pos = index;
            }
        } else {
            self.queue_pos = 0;
        }
        self.status = format!("{} 首", self.library.len());
        added
    }

    pub fn scan(&mut self, folder: &str) -> Result<String> {
        let nas = self.nas.as_ref().ok_or_else(|| anyhow!("尚未连接 NAS"))?;
        let progress = crate::library::ScanProgress::default();
        let mut tracks = crate::library::scan(nas, folder, &progress)?;
        crate::library::stamp_source(&mut tracks, nas);
        self.merge_library(tracks);
        Ok(serde_json::to_string(&self.library)?)
    }

    pub fn library_json(&self) -> String {
        serde_json::to_string(&self.library).unwrap_or_else(|_| "[]".into())
    }

    pub fn restore_library(&mut self, json: &str) -> Result<()> {
        let tracks: Vec<LibraryTrack> = serde_json::from_str(json)?;
        self.library = tracks;
        self.queue = (0..self.library.len()).collect();
        self.queue_pos = 0;
        *self.cover_cache.lock() = None;
        *self.folder_cache.lock() = None;
        *self.lyrics_cache.lock() = (String::new(), Vec::new());
        Ok(())
    }

    pub fn queue_json(&self) -> String {
        serde_json::to_string(&self.queue).unwrap_or_else(|_| "[]".into())
    }

    pub fn queue_play_next(&mut self, index: usize) -> Result<()> {
        if index >= self.library.len() {
            return Err(anyhow!("没有这首"));
        }
        if self.queue.is_empty() {
            self.queue.push(index);
            self.queue_pos = 0;
            return Ok(());
        }
        let insert_at = (self.queue_pos + 1).min(self.queue.len());
        self.queue.insert(insert_at, index);
        Ok(())
    }

    pub fn queue_append(&mut self, index: usize) -> Result<()> {
        if index >= self.library.len() {
            return Err(anyhow!("没有这首"));
        }
        self.queue.push(index);
        Ok(())
    }

    pub fn queue_remove(&mut self, pos: usize) -> Result<()> {
        if pos >= self.queue.len() {
            return Err(anyhow!("队列里没有这首"));
        }
        let removing_current = pos == self.queue_pos;
        self.queue.remove(pos);
        if self.queue.is_empty() {
            self.queue_pos = 0;
            self.stop();
            return Ok(());
        }
        if pos < self.queue_pos {
            self.queue_pos -= 1;
        } else if removing_current {
            if self.queue_pos >= self.queue.len() {
                self.queue_pos = self.queue.len() - 1;
            }
            self.start_current()?;
        }
        Ok(())
    }

    pub fn queue_clear(&mut self) {
        self.queue.clear();
        self.queue_pos = 0;
        self.stop();
    }

    pub fn remove_tracks(&mut self, indexes: &[usize]) -> String {
        let mut drop: Vec<usize> = indexes
            .iter()
            .copied()
            .filter(|index| *index < self.library.len())
            .collect();
        drop.sort_unstable();
        drop.dedup();
        if drop.is_empty() {
            return self.library_json();
        }
        let current = self.current_track().ok().map(|track| {
            (
                track.host.clone(),
                track.share.clone(),
                track.path.clone(),
                track.track_id.clone(),
                track.cue_start,
            )
        });
        for index in drop.iter().rev() {
            self.library.remove(*index);
        }
        self.queue = self
            .queue
            .iter()
            .filter_map(|index| {
                if drop.binary_search(index).is_ok() {
                    None
                } else {
                    Some(index - drop.iter().filter(|removed| *removed < index).count())
                }
            })
            .collect();
        if let Some((host, share, path, track_id, cue_start)) = current {
            if let Some(index) = self.library.iter().position(|track| {
                track.host == host
                    && track.share == share
                    && track.path == path
                    && track.track_id == track_id
                    && track.cue_start == cue_start
            }) {
                if let Some(pos) = self.queue.iter().position(|item| *item == index) {
                    self.queue_pos = pos;
                } else {
                    self.queue_pos = 0;
                }
            } else {
                self.stop();
                self.queue_pos = 0;
            }
        } else {
            self.queue_pos = 0;
        }
        self.library_json()
    }

    pub fn nas_for_source(&mut self, host: &str, share: &str) -> Result<Arc<Nas>> {
        if host.trim().is_empty() || share.trim().is_empty() {
            return self
                .nas
                .clone()
                .ok_or_else(|| anyhow!("尚未连接 NAS"));
        }
        let probe = LibraryTrack {
            host: host.to_string(),
            share: share.to_string(),
            path: String::new(),
            track_id: String::new(),
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            duration_secs: 0.0,
            cue_start: None,
            cue_end: None,
            rg_gain_db: None,
            rg_peak: None,
            edited: false,
        };
        self.nas_for_track(&probe)
    }

    pub fn apply_folder_refresh(
        &mut self,
        folder: &str,
        nas: &Nas,
        mut tracks: Vec<LibraryTrack>,
        drop_missing: bool,
    ) -> String {
        crate::library::stamp_source(&mut tracks, nas);
        let found: Vec<(String, String, Option<f64>)> = tracks
            .iter()
            .map(|track| (track.path.clone(), track.track_id.clone(), track.cue_start))
            .collect();
        self.merge_library(tracks);
        if drop_missing {
            let host = nas.host().to_string();
            let share = nas.share_name().to_string();
            let drop: Vec<usize> = self
                .library
                .iter()
                .enumerate()
                .filter(|(_, track)| {
                    same_endpoint(&track.host, &track.share, &host, &share)
                        && Self::track_in_folder(&track.path, folder)
                        && !found.iter().any(|(path, track_id, cue_start)| {
                            path == &track.path
                                && track_id == &track.track_id
                                && cue_start == &track.cue_start
                        })
                })
                .map(|(index, _)| index)
                .collect();
            if !drop.is_empty() {
                return self.remove_tracks(&drop);
            }
        }
        self.library_json()
    }

    pub fn update_tracks_meta(
        &mut self,
        indexes: &[usize],
        title: &str,
        artist: &str,
        album: &str,
    ) -> String {
        let title = title.trim();
        let artist = artist.trim();
        let album = album.trim();
        for index in indexes {
            let Some(track) = self.library.get_mut(*index) else {
                continue;
            };
            let mut changed = false;
            if !title.is_empty() && track.title != title {
                track.title = title.to_string();
                changed = true;
            }
            if !artist.is_empty() && track.artist != artist {
                track.artist = artist.to_string();
                changed = true;
            }
            if !album.is_empty() && track.album != album {
                track.album = album.to_string();
                changed = true;
            }
            if changed {
                track.edited = true;
            }
        }
        self.library_json()
    }

    pub fn read_text_file(&self, path: &str) -> Result<String> {
        let nas = self.nas.as_ref().ok_or_else(|| anyhow!("尚未连接 NAS"))?;
        let bytes = nas
            .read_all(path)
            .or_else(|_| nas.read_share(path))?;
        Ok(decode_playlist_bytes(&bytes))
    }

    pub fn set_sleep_end_track(&mut self, enabled: bool) {
        self.sleep_end_track = enabled;
    }

    pub fn set_shuffle(&mut self, shuffle: bool) {
        self.shuffle = shuffle;
    }

    pub fn set_repeat(&mut self, mode: u8) {
        self.repeat = mode.min(2);
    }

    pub fn play_queue(&mut self, indexes: &[usize], start: usize) -> Result<()> {
        if indexes.is_empty() || start >= indexes.len() {
            return Err(anyhow!("没有这首"));
        }
        if indexes.iter().any(|index| *index >= self.library.len()) {
            return Err(anyhow!("曲目不在曲库里"));
        }
        self.bind_unsourced_tracks();
        self.queue = indexes.to_vec();
        self.queue_pos = start;
        self.start_current()
    }

    pub fn set_dsp(&mut self, settings: DspSettings) {
        self.dsp = settings.clone();
        self.shared.dsp.lock().set_settings(settings);
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.dsp.volume = volume.clamp(0.0, 1.0);
        self.shared.dsp.lock().set_settings(self.dsp.clone());
    }

    pub fn set_eq(&mut self, enabled: bool, gains: [f32; 10]) {
        self.dsp.eq_on = enabled;
        self.dsp.eq_gains_db = gains;
        self.shared.dsp.lock().set_settings(self.dsp.clone());
    }

    pub fn set_replaygain(&mut self, enabled: bool) {
        self.dsp.replaygain = enabled;
        self.apply_track_gain();
    }

    pub fn set_follow_source_rate(&mut self, follow: bool) {
        self.follow_source_rate = follow;
    }

    pub fn ensure_output(&mut self, preferred_rate: u32) -> Result<u32> {
        if cfg!(target_os = "ios") || self.manual_output {
            // Same path as a later rate change: store the rate and restart
            // the current track so the decoder matches the opened output.
            return self.set_output_rate(preferred_rate);
        }
        let rate = self
            .output
            .open(preferred_rate, Arc::clone(&self.shared))?;
        self.output_rate = rate;
        Ok(rate)
    }

    /// Apply the rate iOS actually opened. If a track is already decoding,
    /// restart it at the current position so the resampler matches.
    pub fn set_output_rate(&mut self, rate: u32) -> Result<u32> {
        self.set_output_rate_with_restart(rate, true)
    }

    /// Apply a new rate without restarting the current track. Used right
    /// before `play`/`next` opens a different track; the old buffer is
    /// silenced so it can never be rendered at the new rate.
    pub fn set_output_rate_deferred(&mut self, rate: u32) -> Result<u32> {
        self.set_output_rate_with_restart(rate, false)
    }

    fn set_output_rate_with_restart(&mut self, rate: u32, restart: bool) -> Result<u32> {
        let rate = if rate == 0 { 48_000 } else { rate };
        if self.output_rate == rate {
            return Ok(self.output_rate);
        }
        let playing = self.shared.playing.load(Ordering::SeqCst);
        let track = self.current_track().ok().cloned();
        let position = self.restart_position.unwrap_or_else(|| {
            let old_rate = self.shared.sample_rate.load(Ordering::SeqCst).max(1);
            let absolute =
                self.shared.position_frames.load(Ordering::SeqCst) as f64 / old_rate as f64;
            let cue_start = track.as_ref().and_then(|t| t.cue_start).unwrap_or(0.0);
            (absolute - cue_start).max(0.0)
        });
        // Silence the renderer before the hardware has a chance to pull
        // samples that were decoded at the previous rate.
        self.shared.playing.store(false, Ordering::SeqCst);
        self.shared.samples.lock().clear();
        *self.shared.cursor.lock() = 0;
        self.output_rate = rate;
        self.shared.sample_rate.store(rate as u64, Ordering::SeqCst);
        self.restart_position = None;
        if let Some(track) = track {
            let should_restart = restart && (playing || self.current_duration > 0.0);
            if should_restart {
                let start = track.cue_start.unwrap_or(0.0) + position.max(0.0);
                if let Err(err) = self.start_track(&track, start) {
                    self.shared.playing.store(false, Ordering::SeqCst);
                    self.shared.samples.lock().clear();
                    *self.shared.cursor.lock() = 0;
                    self.restart_position = Some(position);
                    return Err(err);
                }
                if !playing {
                    self.pause();
                }
            } else if playing || self.current_duration > 0.0 {
                // `play`/`next` will open a track next and clear this on
                // success. Keep it so a failed new start can still recover
                // the track that was playing before the rate change.
                self.restart_position = Some(position);
            }
        }
        Ok(self.output_rate)
    }

    pub fn shared(&self) -> Arc<Shared> {
        Arc::clone(&self.shared)
    }

    pub fn prepare(&mut self, index: usize) -> Result<String> {
        let track = self
            .library
            .get(index)
            .cloned()
            .ok_or_else(|| anyhow!("没有这首"))?;
        let opened = self.open_smb(&track, 0)?;
        Ok(serde_json::json!({
            "source_rate": opened.source_rate,
            "pcm_rate": opened.pcm_rate,
            "duration_secs": opened.duration_secs,
        })
        .to_string())
    }

    pub fn play_index(&mut self, index: usize) -> Result<()> {
        if index >= self.library.len() {
            return Err(anyhow!("没有这首"));
        }
        if let Some(pos) = self.queue.iter().position(|i| *i == index) {
            self.queue_pos = pos;
        } else {
            self.queue = (0..self.library.len()).collect();
            self.queue_pos = index;
        }
        self.start_current()
    }

    pub fn pause(&mut self) {
        self.shared.playing.store(false, Ordering::SeqCst);
    }

    pub fn resume(&mut self) {
        if let Some(position) = self.restart_position {
            let Ok(track) = self.current_track().cloned() else {
                self.shared.playing.store(false, Ordering::SeqCst);
                return;
            };
            let start = track.cue_start.unwrap_or(0.0) + position.max(0.0);
            if let Err(err) = self.start_track(&track, start) {
                self.shared.playing.store(false, Ordering::SeqCst);
                self.shared.samples.lock().clear();
                *self.shared.cursor.lock() = 0;
                self.restart_position = Some(position);
                self.status = format!("恢复播放失败: {err:#}");
            }
            return;
        }
        if !self.shared.samples.lock().is_empty() || self.current_duration > 0.0 {
            self.shared.playing.store(true, Ordering::SeqCst);
        }
    }

    pub fn stop(&mut self) {
        self.halt_decode();
        self.shared.playing.store(false, Ordering::SeqCst);
        self.restart_position = None;
        self.shared.samples.lock().clear();
        *self.shared.cursor.lock() = 0;
    }

    pub fn seek(&mut self, secs: f64) -> Result<()> {
        let track = self.current_track()?.clone();
        let start = track.cue_start.unwrap_or(0.0) + secs.max(0.0);
        self.start_track(&track, start)
    }

    pub fn next(&mut self) -> Result<()> {
        self.advance(false)
    }

    fn advance(&mut self, from_end: bool) -> Result<()> {
        if self.queue.is_empty() {
            return Ok(());
        }
        if from_end && self.sleep_end_track {
            self.sleep_end_track = false;
            self.shared.playing.store(false, Ordering::SeqCst);
            return Ok(());
        }
        if from_end && self.repeat == 2 {
            return self.start_current();
        }
        if from_end && self.repeat == 0 && self.queue_pos + 1 >= self.queue.len() && !self.shuffle {
            self.shared.playing.store(false, Ordering::SeqCst);
            return Ok(());
        }
        if self.shuffle && self.queue.len() > 1 {
            self.shuffle_state = self
                .shuffle_state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1);
            let mut next = (self.shuffle_state as usize) % self.queue.len();
            if next == self.queue_pos {
                next = (next + 1) % self.queue.len();
            }
            self.queue_pos = next;
        } else {
            self.queue_pos = (self.queue_pos + 1) % self.queue.len();
        }
        self.start_current()
    }

    pub fn previous(&mut self) -> Result<()> {
        if self.queue.is_empty() {
            return Ok(());
        }
        self.queue_pos = if self.queue_pos == 0 {
            self.queue.len() - 1
        } else {
            self.queue_pos - 1
        };
        self.start_current()
    }

    pub fn lyrics_json(&self) -> String {
        let Ok(track) = self.current_track() else {
            return "[]".into();
        };
        serde_json::to_string(&self.cached_lyrics(track)).unwrap_or_else(|_| "[]".into())
    }

    pub fn status(&self) -> Status {
        let rate = self.shared.sample_rate.load(Ordering::SeqCst).max(1);
        let absolute = self.shared.position_frames.load(Ordering::SeqCst) as f64 / rate as f64;
        let track = self.current_track().ok();
        let cue_start = track.and_then(|t| t.cue_start).unwrap_or(0.0);
        let pos = (absolute - cue_start).max(0.0);
        let duration = if self.current_duration > 0.0 {
            self.current_duration
        } else {
            track
                .map(|t| cue_duration(t.cue_start, t.cue_end, t.duration_secs))
                .unwrap_or(0.0)
        };
        let lyric = track
            .map(|t| current_lyric(&self.lyrics_if_cached(t), pos))
            .unwrap_or_default();
        Status {
            playing: self.shared.playing.load(Ordering::SeqCst),
            title: track.map(|t| t.title.clone()).unwrap_or_default(),
            artist: track.map(|t| t.artist.clone()).unwrap_or_default(),
            album: track.map(|t| t.album.clone()).unwrap_or_default(),
            path: track.map(|t| t.path.clone()).unwrap_or_default(),
            host: track.map(|t| t.host.clone()).unwrap_or_default(),
            share: track.map(|t| t.share.clone()).unwrap_or_default(),
            position_secs: pos,
            duration_secs: duration,
            output_rate: self.output_rate,
            source_rate: self.source_rate,
            pcm_rate: self.pcm_rate,
            message: self.status.clone(),
            lyric,
        }
    }

    pub fn poll_advance(&mut self) {
        if !self.shared.finished.load(Ordering::SeqCst) || !self.shared.playing.load(Ordering::SeqCst)
        {
            return;
        }
        // Decode finishes before the output has played the buffered tail.
        // Advance only after that tail has been rendered.
        let drained = {
            let samples = self.shared.samples.lock();
            let cursor = *self.shared.cursor.lock();
            cursor + 1 >= samples.len()
        };
        if !drained {
            return;
        }
        self.shared.finished.store(false, Ordering::SeqCst);
        let _ = self.advance(true);
    }

    pub fn cover_base64(&self) -> String {
        let Ok(track) = self.current_track() else {
            return String::new();
        };
        let parent = track
            .path
            .rsplit_once('/')
            .map(|(folder, _)| folder.to_string())
            .unwrap_or_default();
        let cache_key = format!(
            "{}#{}#{}#{}",
            track.host, track.share, track.path, track.track_id
        );
        {
            let cache = self.cover_cache.lock();
            if let Some((cached_parent, encoded)) = cache.as_ref() {
                if cached_parent == &cache_key {
                    return encoded.clone();
                }
            }
        }
        let encoded = self
            .load_cover(track, &parent)
            .or_else(|| self.load_embedded_cover(track))
            .unwrap_or_default();
        *self.cover_cache.lock() = Some((cache_key, encoded.clone()));
        encoded
    }

    fn folder_items(&self, track: &LibraryTrack, parent: &str) -> Vec<crate::smb::DirItem> {
        let cache_key = format!("{}#{}#{}", track.host, track.share, parent);
        {
            let cache = self.folder_cache.lock();
            if let Some((cached_parent, items)) = cache.as_ref() {
                if cached_parent == &cache_key {
                    return items.clone();
                }
            }
        }
        let Ok(nas) = self.nas_for_track(track) else {
            return Vec::new();
        };
        let listed = if track.host.is_empty() {
            nas.list(parent)
        } else {
            nas.list_share(parent)
        };
        let Ok(items) = listed else {
            return Vec::new();
        };
        *self.folder_cache.lock() = Some((cache_key, items.clone()));
        items
    }

    fn load_cover(&self, track: &LibraryTrack, parent: &str) -> Option<String> {
        let nas = self.nas_for_track(track).ok()?;
        let cover = self.folder_items(track, parent).into_iter().find(|item| {
            !item.is_dir
                && matches!(
                    item.name.to_ascii_lowercase().as_str(),
                    "cover.jpg" | "cover.png" | "folder.jpg" | "front.jpg"
                )
        })?;
        let bytes = if track.host.is_empty() {
            nas.read_all(&cover.path).ok()?
        } else {
            nas.read_share(&cover.path).ok()?
        };
        if bytes.is_empty() || bytes.len() > 6_000_000 {
            return None;
        }
        Some(base64_encode(&bytes))
    }

    fn load_embedded_cover(&self, track: &LibraryTrack) -> Option<String> {
        let tags_file = self.open_track_file_for_cover(track).ok()?;
        let tags = crate::decode::read_tags(tags_file, &track.track_id).ok()?;
        let picture = tags.front_cover()?;
        let mut file = self.open_track_file_for_cover(track).ok()?;
        let bytes = karbon_audio::tags::load_picture(&mut file, picture).ok()?;
        if bytes.is_empty() || bytes.len() > 6_000_000 {
            return None;
        }
        Some(base64_encode(&bytes))
    }

    fn open_track_file_for_cover(&self, track: &LibraryTrack) -> Result<SmbFile> {
        let nas = self.nas_for_track(track)?;
        Self::open_on_nas(&nas, track)
    }

    fn open_on_nas(nas: &Nas, track: &LibraryTrack) -> Result<SmbFile> {
        let reader = if track.host.is_empty() {
            nas.open_reader(&track.path)
                .or_else(|_| nas.open_share_reader(&track.path))?
        } else {
            nas.open_share_reader(&track.path)?
        };
        Ok(SmbFile::new(reader, nas.runtime().handle().clone()))
    }

    fn open_track_file(&mut self, track: &LibraryTrack) -> Result<SmbFile> {
        if let Ok(nas) = self.nas_for_track(track) {
            if let Ok(file) = Self::open_on_nas(&nas, track) {
                self.stamp_track_source(track, &nas);
                return Ok(file);
            }
        }
        let mut last_error = anyhow!("找不到 {}", track.path);
        for cfg in self.filled_credentials() {
            let Ok(nas) = self.session_for(&cfg) else {
                continue;
            };
            match nas.open_share_reader(&track.path) {
                Ok(reader) => {
                    self.stamp_track_source(track, &nas);
                    return Ok(SmbFile::new(reader, nas.runtime().handle().clone()));
                }
                Err(err) => last_error = err,
            }
        }
        Err(last_error)
    }

    fn stamp_track_source(&mut self, track: &LibraryTrack, nas: &Nas) {
        if let Some(item) = self.library.iter_mut().find(|item| {
            item.path == track.path && item.track_id == track.track_id && item.cue_start == track.cue_start
        }) {
            if item.host.is_empty() || item.share.is_empty() {
                item.host = nas.host().to_string();
                item.share = nas.share_name().to_string();
            }
        }
    }

    fn track_in_folder(path: &str, folder: &str) -> bool {
        let folder = folder.trim().trim_matches('/');
        folder.is_empty() || path == folder || path.starts_with(&format!("{folder}/"))
    }

    fn current_track(&self) -> Result<&LibraryTrack> {
        let index = *self
            .queue
            .get(self.queue_pos)
            .ok_or_else(|| anyhow!("队列是空的"))?;
        self.library
            .get(index)
            .ok_or_else(|| anyhow!("曲目不在曲库里"))
    }

    fn start_current(&mut self) -> Result<()> {
        let track = self.current_track()?.clone();
        let start = track.cue_start.unwrap_or(0.0);
        self.start_track(&track, start)
    }

    fn open_smb(&mut self, track: &LibraryTrack, target_sr: u32) -> Result<OpenTrack> {
        let file = self.open_track_file(track)?;
        open_track(Box::new(file), &track.track_id, target_sr)
    }

    fn start_track(&mut self, _track: &LibraryTrack, start_secs: f64) -> Result<()> {
        self.halt_decode();
        self.bind_unsourced_tracks();
        let track = self.current_track()?.clone();
        let actual = if cfg!(target_os = "ios") || self.manual_output {
            if self.output_rate == 0 { 48_000 } else { self.output_rate }
        } else {
            let probe = self.open_smb(&track, 0)?;
            let preferred = if self.follow_source_rate {
                probe.pcm_rate.min(crate::rate::USB_MAX_RATE)
            } else {
                48_000
            };
            drop(probe);
            self.output.open(preferred, Arc::clone(&self.shared))?
        };
        let mut opened = self.open_smb(&track, actual)?;
        self.source_rate = opened.source_rate;
        self.pcm_rate = opened.pcm_rate;
        if start_secs > 0.0 {
            let _ = opened.seek_secs(start_secs)?;
        }
        self.output_rate = actual;
        let file_duration = if opened.duration_secs > 0.0 {
            opened.duration_secs
        } else {
            track.duration_secs
        };
        self.current_duration = cue_duration(track.cue_start, track.cue_end, file_duration);
        if let Some(index) = self.queue.get(self.queue_pos).copied() {
            if let Some(item) = self.library.get_mut(index) {
                if item.duration_secs <= 0.0 {
                    item.duration_secs = cue_duration(item.cue_start, item.cue_end, file_duration);
                }
            }
        }
        self.shared
            .sample_rate
            .store(actual as u64, Ordering::SeqCst);
        *self.shared.dsp.lock() = DspChain::new(actual as f32);
        self.apply_track_gain();
        self.shared.samples.lock().clear();
        *self.shared.cursor.lock() = 0;
        self.shared
            .position_frames
            .store((start_secs * actual as f64) as u64, Ordering::SeqCst);
        self.shared.finished.store(false, Ordering::SeqCst);
        self.shared.playing.store(true, Ordering::SeqCst);
        self.restart_position = None;
        self.spawn_decode(opened, track.cue_end, start_secs);
        self.status = "正在播放".into();
        Ok(())
    }

    pub fn refresh_current_tags(&mut self) {
        if !self.dsp.replaygain {
            return;
        }
        let Ok(track) = self.current_track().cloned() else {
            return;
        };
        self.refresh_tags(&track);
        self.apply_track_gain();
    }

    fn refresh_tags(&mut self, track: &LibraryTrack) {
        let Ok(file) = self.open_track_file(track) else {
            return;
        };
        let Ok(tags) = read_tags(file, &track.track_id) else {
            return;
        };
        let Some(index) = self.library.iter().position(|item| {
            item.host == track.host
                && item.share == track.share
                && item.path == track.path
                && item.track_id == track.track_id
        })
        else {
            return;
        };
        let item = &mut self.library[index];
        if !item.edited {
            if track.cue_start.is_none() {
                if let Some(title) = tags.title() {
                    if !title.is_empty() {
                        item.title = title.to_string();
                    }
                }
            }
            if let Some(artist) = tags.artist() {
                if !artist.is_empty() {
                    item.artist = artist.to_string();
                }
            }
            if let Some(album) = tags.album() {
                if !album.is_empty() {
                    item.album = album.to_string();
                }
            }
        }
        let rg = tags.replay_gain();
        item.rg_gain_db = rg.track_gain.or(rg.album_gain);
        item.rg_peak = rg.track_peak.or(rg.album_peak);
    }

    fn apply_track_gain(&mut self) {
        let (gain, peak) = self
            .current_track()
            .map(|track| {
                (
                    track.rg_gain_db.unwrap_or(0.0),
                    track.rg_peak.unwrap_or(1.0).max(0.01),
                )
            })
            .unwrap_or((0.0, 1.0));
        self.dsp.rg_gain_db = gain;
        self.dsp.rg_peak = peak;
        self.shared.dsp.lock().set_settings(self.dsp.clone());
    }

    fn spawn_decode(&mut self, mut opened: OpenTrack, cue_end: Option<f64>, start_secs: f64) {
        let stop = Arc::new(AtomicBool::new(false));
        self.decode_stop = Arc::clone(&stop);
        let shared = Arc::clone(&self.shared);
        let rate = opened.sample_rate.max(1) as f64;
        thread::spawn(move || {
            let limit_frames = cue_end.map(|end| ((end - start_secs).max(0.0) * rate) as u64);
            let mut produced = 0u64;
            while !stop.load(Ordering::SeqCst) {
                let buffered = {
                    let samples = shared.samples.lock();
                    let cursor = *shared.cursor.lock();
                    samples.len().saturating_sub(cursor) / 2
                };
                if buffered > opened.sample_rate as usize * 2 {
                    thread::sleep(Duration::from_millis(20));
                    continue;
                }
                match opened.pull(2048) {
                    Ok(chunk) if chunk.is_empty() => {
                        shared.finished.store(true, Ordering::SeqCst);
                        break;
                    }
                    Ok(mut chunk) => {
                        if let Some(limit) = limit_frames {
                            let remain = limit.saturating_sub(produced) as usize;
                            if chunk.len() / 2 > remain {
                                chunk.truncate(remain * 2);
                            }
                        }
                        produced += (chunk.len() / 2) as u64;
                        shared.samples.lock().extend(chunk);
                        if limit_frames.is_some_and(|limit| produced >= limit) {
                            shared.finished.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                    Err(_) => {
                        shared.finished.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            }
        });
    }

    fn halt_decode(&mut self) {
        self.decode_stop.store(true, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(30));
    }

    fn lyrics_key(track: &LibraryTrack) -> String {
        format!(
            "{}#{}#{}#{}#{:?}",
            track.host, track.share, track.path, track.track_id, track.cue_start
        )
    }

    fn lyrics_if_cached(&self, track: &LibraryTrack) -> Vec<LyricLine> {
        let key = Self::lyrics_key(track);
        let cache = self.lyrics_cache.lock();
        if cache.0 == key {
            cache.1.clone()
        } else {
            Vec::new()
        }
    }

    fn cached_lyrics(&self, track: &LibraryTrack) -> Vec<LyricLine> {
        let key = Self::lyrics_key(track);
        {
            let cache = self.lyrics_cache.lock();
            if cache.0 == key {
                return cache.1.clone();
            }
        }
        let lines = self.load_lyrics(track);
        *self.lyrics_cache.lock() = (key, lines.clone());
        lines
    }

    fn load_lyrics(&self, track: &LibraryTrack) -> Vec<LyricLine> {
        let Ok(nas) = self.nas_for_track(track) else {
            return Vec::new();
        };
        let parent = track
            .path
            .rsplit_once('/')
            .map(|(p, _)| p.to_string())
            .unwrap_or_default();
        let name = track.path.rsplit('/').next().unwrap_or(&track.path);
        let wanted = sidecar_names(name, &track.track_id);
        let items = self.folder_items(track, &parent);
        let Some(sidecar) = wanted.iter().find_map(|want| {
            items.iter().find(|item| !item.is_dir && item.name.eq_ignore_ascii_case(want))
        }) else {
            return Vec::new();
        };
        let bytes = if track.host.is_empty() {
            nas.read_all(&sidecar.path)
        } else {
            nas.read_share(&sidecar.path)
        };
        let Ok(bytes) = bytes else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut lines = parse_lrc(&text);
        if let Some(start) = track.cue_start {
            for line in &mut lines {
                line.time -= start;
            }
            lines.retain(|line| line.time >= -0.05);
        }
        lines
    }
}

pub fn fill(data: &mut [f32], shared: &Shared) {
    if !shared.playing.load(Ordering::SeqCst) {
        data.fill(0.0);
        return;
    }
    let mut samples = shared.samples.lock();
    let mut cursor = shared.cursor.lock();
    let mut dsp = shared.dsp.lock();
    let channels = if data.len() >= 2 { 2 } else { 1 };
    let mut i = 0;
    while i + 1 < data.len() {
        if *cursor + 1 >= samples.len() {
            data[i..].fill(0.0);
            break;
        }
        data[i] = samples[*cursor];
        data[i + 1] = samples[*cursor + 1];
        *cursor += 2;
        i += 2;
        shared.position_frames.fetch_add(1, Ordering::SeqCst);
    }
    if channels == 2 {
        dsp.process_interleaved(&mut data[..i]);
    }
    if *cursor > 48_000 * 8 {
        samples.drain(..*cursor);
        *cursor = 0;
    }
}

fn cue_duration(start: Option<f64>, end: Option<f64>, file_duration: f64) -> f64 {
    match (start, end) {
        (Some(start), Some(end)) => (end - start).max(0.0),
        (Some(start), None) => (file_duration - start).max(0.0),
        _ => file_duration.max(0.0),
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn current_lyric(lines: &[LyricLine], pos: f64) -> String {
    lines
        .iter()
        .rev()
        .find(|line| line.time <= pos + 0.05)
        .map(|line| line.text.clone())
        .unwrap_or_default()
}

/// Decode a local file without audio output. Used by host tests.
pub fn decode_local_preview(path: &str, track_id: &str) -> Result<(u32, usize)> {
    let file = LocalFile::open(path)?;
    let mut track = open_track(Box::new(file), track_id, 48_000)?;
    let mut frames = 0usize;
    loop {
        let chunk = track.pull(4096)?;
        if chunk.is_empty() {
            break;
        }
        frames += chunk.len() / 2;
        if frames > 48_000 * 2 {
            break;
        }
    }
    Ok((track.sample_rate, frames))
}

fn decode_playlist_bytes(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    String::from_utf8_lossy(bytes).into_owned()
}
