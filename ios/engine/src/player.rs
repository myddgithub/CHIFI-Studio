//! Playback: decode on a worker thread, play through the default output.

use crate::decode::{open_track, read_tags, OpenTrack};
use crate::dsp::{DspChain, DspSettings};
use crate::library::LibraryTrack;
use crate::lyrics::{parse_lrc, sidecar_names, LyricLine};
use crate::output::Output;
use crate::smb::{Nas, NasConfig};
use crate::source::{LocalFile, SmbFile};
use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub struct Player {
    nas: Option<Arc<Nas>>,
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
    current_duration: f64,
    manual_output: bool,
    /// Saved track position (seconds from cue start) when a rate change
    /// stopped the decoder but the restart itself failed. The next resume
    /// reopens the current track at this position instead of playing silence.
    restart_position: Option<f64>,
    lyrics_cache: Mutex<(String, Vec<LyricLine>)>,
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
    pub position_secs: f64,
    pub duration_secs: f64,
    pub output_rate: u32,
    pub source_rate: u32,
    /// Decoded PCM rate. DSD is converted to 88.2 kHz, so this is not the bit rate.
    pub pcm_rate: u32,
    pub message: String,
    pub lyric: String,
}

impl Player {
    pub fn new() -> Self {
        Self {
            nas: None,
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
            current_duration: 0.0,
            manual_output: false,
            restart_position: None,
            lyrics_cache: Mutex::new((String::new(), Vec::new())),
        }
    }

    /// Host tests pull PCM themselves and must not open CoreAudio.
    pub fn use_manual_output(&mut self, rate: u32) {
        self.manual_output = true;
        self.output_rate = if rate == 0 { 48_000 } else { rate };
    }

    pub fn connect(&mut self, cfg: NasConfig) -> Result<()> {
        let nas = Nas::connect(&cfg)?;
        self.nas = Some(Arc::new(nas));
        self.status = "已连接".into();
        Ok(())
    }

    pub fn list_json(&self, path: &str) -> Result<String> {
        let nas = self.nas.as_ref().ok_or_else(|| anyhow!("尚未连接 NAS"))?;
        Ok(serde_json::to_string(&nas.list(path)?)?)
    }

    pub fn scan(&mut self, folder: &str) -> Result<String> {
        let nas = self.nas.as_ref().ok_or_else(|| anyhow!("尚未连接 NAS"))?;
        self.library = crate::library::scan(nas, folder)?;
        self.queue = (0..self.library.len()).collect();
        self.status = format!("{} 首", self.library.len());
        Ok(serde_json::to_string(&self.library)?)
    }

    pub fn library_json(&self) -> String {
        serde_json::to_string(&self.library).unwrap_or_else(|_| "[]".into())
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
        let rate = self.output.open(preferred_rate, Arc::clone(&self.shared))?;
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
}

impl Shared {
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::SeqCst)
    }
}

impl Player {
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
        self.queue_pos = self.queue.iter().position(|i| *i == index).unwrap_or(0);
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
        if self.queue.is_empty() {
            return Ok(());
        }
        self.queue_pos = (self.queue_pos + 1) % self.queue.len();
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
            .map(|t| current_lyric(&self.cached_lyrics(t), pos))
            .unwrap_or_default();
        Status {
            playing: self.shared.playing.load(Ordering::SeqCst),
            title: track.map(|t| t.title.clone()).unwrap_or_default(),
            artist: track.map(|t| t.artist.clone()).unwrap_or_default(),
            album: track.map(|t| t.album.clone()).unwrap_or_default(),
            path: track.map(|t| t.path.clone()).unwrap_or_default(),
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
        if !self.shared.finished.load(Ordering::SeqCst)
            || !self.shared.playing.load(Ordering::SeqCst)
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
        let _ = self.next();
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

    fn open_smb(&self, track: &LibraryTrack, target_sr: u32) -> Result<OpenTrack> {
        let nas = self.nas.clone().ok_or_else(|| anyhow!("尚未连接 NAS"))?;
        let reader = nas.open_reader(&track.path)?;
        let file = SmbFile::new(reader, nas.runtime().handle().clone());
        open_track(Box::new(file), &track.track_id, target_sr)
    }

    fn start_track(&mut self, track: &LibraryTrack, start_secs: f64) -> Result<()> {
        self.halt_decode();
        self.refresh_tags(track);
        let track = self.current_track()?.clone();
        let probe = self.open_smb(&track, 0)?;
        self.source_rate = probe.source_rate;
        self.pcm_rate = probe.pcm_rate;
        let preferred = if self.follow_source_rate {
            probe.pcm_rate.min(crate::rate::USB_MAX_RATE)
        } else {
            48_000
        };
        drop(probe);
        let actual = if cfg!(target_os = "ios") || self.manual_output {
            if self.output_rate == 0 {
                48_000
            } else {
                self.output_rate
            }
        } else {
            self.output.open(preferred, Arc::clone(&self.shared))?
        };
        let mut opened = self.open_smb(&track, actual)?;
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
        let _ = self.cached_lyrics(&track);
        self.status = "正在播放".into();
        Ok(())
    }

    fn refresh_tags(&mut self, track: &LibraryTrack) {
        let Some(nas) = self.nas.as_ref() else {
            return;
        };
        let Ok(reader) = nas.open_reader(&track.path) else {
            return;
        };
        let file = SmbFile::new(reader, nas.runtime().handle().clone());
        let Ok(tags) = read_tags(file, &track.track_id) else {
            return;
        };
        let Some(index) = self
            .library
            .iter()
            .position(|item| item.path == track.path && item.track_id == track.track_id)
        else {
            return;
        };
        let item = &mut self.library[index];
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

    fn cached_lyrics(&self, track: &LibraryTrack) -> Vec<LyricLine> {
        let key = format!("{}#{}#{:?}", track.path, track.track_id, track.cue_start);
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
        let Some(nas) = self.nas.as_ref() else {
            return Vec::new();
        };
        let parent = track
            .path
            .rsplit_once('/')
            .map(|(p, _)| p.to_string())
            .unwrap_or_default();
        let name = track.path.rsplit('/').next().unwrap_or(&track.path);
        for sidecar in sidecar_names(name, &track.track_id) {
            let path = if parent.is_empty() {
                sidecar
            } else {
                format!("{parent}/{sidecar}")
            };
            if let Ok(bytes) = nas.read_all(&path) {
                let text = String::from_utf8_lossy(&bytes);
                let mut lines = parse_lrc(&text);
                if let Some(start) = track.cue_start {
                    for line in &mut lines {
                        line.time -= start;
                        for word in &mut line.words {
                            word.time -= start;
                        }
                    }
                    lines.retain(|line| line.time >= -0.05);
                }
                return lines;
            }
        }
        Vec::new()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playing_flag_is_readable_without_status_json() {
        let mut player = Player::new();
        let shared = player.shared();
        assert!(!shared.is_playing());
        shared.playing.store(true, Ordering::SeqCst);
        assert!(shared.is_playing());
        player.pause();
        assert!(!shared.is_playing());
    }
}
