//! Decode any supported file, including SACD ISO tracks, to stereo f32.

use anyhow::{anyhow, Context, Result};
use dsd2pcm::decimator::Decimator;
use dsd2pcm::decimator::DSD64_RATE;
use dsd2pcm::{Cutoff, PcmRate};
use karbon_audio::decoder::{
    list_audio_tracks_from, open_audio_track_from, AudioDecoder, AudioPlanes, DecoderOptions,
    ReadSeek, SampleFormat, TrackId,
};
use rubato::{FftFixedIn, Resampler};
use std::io::{Read, Seek};

pub struct OpenTrack {
    pub decoder: Box<dyn AudioDecoder>,
    pub sample_rate: u32,
    pub duration_secs: f64,
    pub source_rate: u32,
    pub pcm_rate: u32,
    format: SampleFormat,
    dsd: Option<DsdConvert>,
    resample: Option<ResampleState>,
    pending: Vec<f32>,
    ended: bool,
}

enum DsdConvert {
    Dsd64 {
        left: Decimator,
        right: Decimator,
        channels: usize,
    },
    Average {
        bits_per_sample: usize,
        channels: usize,
        acc_l: i32,
        acc_r: i32,
        filled: usize,
    },
}

struct ResampleState {
    resampler: FftFixedIn<f32>,
    pending_l: Vec<f32>,
    pending_r: Vec<f32>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ListedTrack {
    pub id: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_secs: f64,
    pub dsd: bool,
}

pub fn list_tracks(source: Box<dyn ReadSeek>) -> Result<Vec<ListedTrack>> {
    let source = crate::wavpack::unwrap_embedded(source).map_err(|e| anyhow!("wavpack: {e}"))?;
    let tracks = list_audio_tracks_from(source).map_err(|e| anyhow!("list tracks: {e}"))?;
    Ok(tracks
        .into_iter()
        .map(|t| {
            let dsd = matches!(t.format, SampleFormat::Dsd);
            let rate = if dsd { 88_200 } else { t.sample_rate.max(1) };
            let frames = t.frames.unwrap_or(0);
            let duration = frames as f64 / t.sample_rate.max(1) as f64;
            ListedTrack {
                id: t.id.to_string(),
                sample_rate: rate,
                channels: t.channels,
                duration_secs: duration,
                dsd,
            }
        })
        .collect())
}

pub fn open_track(source: Box<dyn ReadSeek>, track_id: &str, target_sr: u32) -> Result<OpenTrack> {
    let id: TrackId = track_id
        .parse()
        .map_err(|e| anyhow!("track id {track_id}: {e}"))?;
    let source = crate::wavpack::unwrap_embedded(source).map_err(|e| anyhow!("wavpack: {e}"))?;
    let decoder = open_audio_track_from(source, id, DecoderOptions { gapless: true })
        .map_err(|e| anyhow!("open decoder: {e}"))?;
    let spec = decoder.spec();
    let dsd = matches!(spec.format, SampleFormat::Dsd);
    let source_rate = spec.sample_rate.max(1);
    let pcm_rate = if dsd { 88_200 } else { source_rate };
    let out_rate = if target_sr == 0 { pcm_rate } else { target_sr };
    let frames = decoder.total_frames().or(decoder.estimated_total_frames());
    let duration_secs = frames
        .map(|frames| frames as f64 / source_rate as f64)
        .unwrap_or(0.0);
    let dsd_convert = if dsd {
        Some(make_dsd(source_rate, spec.channels.max(1) as usize)?)
    } else {
        None
    };
    let resample = if pcm_rate != out_rate {
        Some(ResampleState {
            resampler: FftFixedIn::<f32>::new(pcm_rate as usize, out_rate as usize, 1024, 2, 2)
                .context("resampler")?,
            pending_l: Vec::new(),
            pending_r: Vec::new(),
        })
    } else {
        None
    };
    Ok(OpenTrack {
        decoder,
        sample_rate: out_rate,
        duration_secs,
        source_rate,
        pcm_rate,
        format: spec.format,
        dsd: dsd_convert,
        resample,
        pending: Vec::new(),
        ended: false,
    })
}

fn make_dsd(source_rate: u32, channels: usize) -> Result<DsdConvert> {
    if source_rate == DSD64_RATE {
        Ok(DsdConvert::Dsd64 {
            left: Decimator::new(PcmRate::Hz88200, Cutoff::Standard)
                .map_err(|e| anyhow!("DSD converter: {e}"))?,
            right: Decimator::new(PcmRate::Hz88200, Cutoff::Standard)
                .map_err(|e| anyhow!("DSD converter: {e}"))?,
            channels,
        })
    } else if source_rate > DSD64_RATE && source_rate % 88_200 == 0 {
        Ok(DsdConvert::Average {
            bits_per_sample: (source_rate / 88_200) as usize,
            channels,
            acc_l: 0,
            acc_r: 0,
            filled: 0,
        })
    } else {
        Err(anyhow!("不支持的 DSD 速率 {source_rate} Hz"))
    }
}

impl OpenTrack {
    pub fn seek_secs(&mut self, secs: f64) -> Result<f64> {
        let secs = secs.max(0.0);
        let frame = (secs * self.source_rate as f64).round() as u64;
        let reached = self.decoder.seek(frame).map_err(|e| anyhow!("seek: {e}"))?;
        self.pending.clear();
        self.ended = false;
        if let Some(dsd) = self.dsd.as_mut() {
            *dsd = make_dsd(
                self.source_rate,
                match dsd {
                    DsdConvert::Dsd64 { channels, .. } | DsdConvert::Average { channels, .. } => {
                        *channels
                    }
                },
            )?;
        }
        if let Some(rs) = self.resample.as_mut() {
            rs.pending_l.clear();
            rs.pending_r.clear();
            rs.resampler.reset();
        }
        Ok(reached as f64 / self.source_rate as f64)
    }

    /// Pull up to `max_frames` stereo frames at the output sample rate.
    pub fn pull(&mut self, max_frames: usize) -> Result<Vec<f32>> {
        let mut out = Vec::new();
        while out.len() / 2 < max_frames {
            if self.pending.len() >= 2 {
                let need = (max_frames - out.len() / 2) * 2;
                let take = need.min(self.pending.len() / 2 * 2);
                out.extend(self.pending.drain(..take));
                continue;
            }
            let Some(pcm) = self.next_pcm()? else {
                break;
            };
            self.pending.extend(pcm);
        }
        Ok(out)
    }

    fn next_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        if self.ended {
            return Ok(None);
        }
        let Some(block) = self
            .decoder
            .next_block()
            .map_err(|e| anyhow!("decode: {e}"))?
        else {
            self.ended = true;
            if let Some(rs) = self.resample.as_mut() {
                let flushed = rs.flush()?;
                if flushed.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(flushed));
            }
            return Ok(None);
        };
        let frames = block.frames;
        let stereo = block_to_stereo(&block.planes, frames, self.format, self.dsd.as_mut())?;
        if let Some(rs) = self.resample.as_mut() {
            Ok(Some(rs.push(&stereo)?))
        } else {
            Ok(Some(stereo))
        }
    }
}

fn block_to_stereo(
    planes: &AudioPlanes<'_>,
    frames: usize,
    format: SampleFormat,
    dsd: Option<&mut DsdConvert>,
) -> Result<Vec<f32>> {
    match (planes, dsd) {
        (AudioPlanes::Dsd(ch), Some(conv)) => dsd_to_stereo(ch, frames, conv),
        (AudioPlanes::Float(ch), _) => Ok(float_stereo(ch, frames)),
        (AudioPlanes::Int(ch), _) => {
            let bits = match format {
                SampleFormat::Int { bits } => bits.max(1),
                _ => 32,
            };
            Ok(int_stereo(ch, frames, bits))
        }
        (AudioPlanes::Dsd(_), None) => Err(anyhow!("DSD block without converter")),
    }
}

fn dsd_to_stereo(ch: &[Vec<u8>], frames: usize, conv: &mut DsdConvert) -> Result<Vec<f32>> {
    match conv {
        DsdConvert::Dsd64 {
            left,
            right,
            channels,
        } => {
            let left_bytes = dsd_bytes(ch, 0, frames);
            let right_bytes = if *channels > 1 {
                dsd_bytes(ch, 1, frames)
            } else {
                left_bytes.clone()
            };
            let mut l = Vec::new();
            let mut r = Vec::new();
            left.push(&left_bytes, &mut l);
            right.push(&right_bytes, &mut r);
            let n = l.len().min(r.len());
            let mut out = Vec::with_capacity(n * 2);
            for i in 0..n {
                out.push((l[i] / 67_108_864.0) as f32);
                out.push((r[i] / 67_108_864.0) as f32);
            }
            Ok(out)
        }
        DsdConvert::Average {
            bits_per_sample,
            channels,
            acc_l,
            acc_r,
            filled,
        } => {
            let left = dsd_bytes(ch, 0, frames);
            let right = if *channels > 1 {
                dsd_bytes(ch, 1, frames)
            } else {
                left.clone()
            };
            let mut out = Vec::new();
            let n = left.len().min(right.len());
            for i in 0..n {
                for bit in (0..8).rev() {
                    *acc_l += if left[i] & (1 << bit) != 0 { 1 } else { -1 };
                    *acc_r += if right[i] & (1 << bit) != 0 { 1 } else { -1 };
                    *filled += 1;
                    if *filled == *bits_per_sample {
                        out.push(*acc_l as f32 / *bits_per_sample as f32);
                        out.push(*acc_r as f32 / *bits_per_sample as f32);
                        *acc_l = 0;
                        *acc_r = 0;
                        *filled = 0;
                    }
                }
            }
            Ok(out)
        }
    }
}

fn dsd_bytes(ch: &[Vec<u8>], index: usize, frames: usize) -> Vec<u8> {
    let bytes = frames.div_ceil(8);
    ch.get(index)
        .map(|plane| plane.iter().copied().take(bytes).collect())
        .unwrap_or_default()
}

fn float_stereo(ch: &[Vec<f32>], frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let l = ch.first().and_then(|p| p.get(i)).copied().unwrap_or(0.0);
        let r = if ch.len() > 1 {
            ch.get(1).and_then(|p| p.get(i)).copied().unwrap_or(0.0)
        } else {
            l
        };
        out.push(l);
        out.push(r);
    }
    out
}

fn int_stereo(ch: &[Vec<i32>], frames: usize, bits: u8) -> Vec<f32> {
    let scale = (1u32 << (bits.saturating_sub(1).min(31))) as f32;
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let l = ch.first().and_then(|p| p.get(i)).copied().unwrap_or(0);
        let r = if ch.len() > 1 {
            ch.get(1).and_then(|p| p.get(i)).copied().unwrap_or(0)
        } else {
            l
        };
        out.push(l as f32 / scale);
        out.push(r as f32 / scale);
    }
    out
}

impl ResampleState {
    fn push(&mut self, interleaved: &[f32]) -> Result<Vec<f32>> {
        for pair in interleaved.chunks_exact(2) {
            self.pending_l.push(pair[0]);
            self.pending_r.push(pair[1]);
        }
        self.drain(false)
    }

    fn flush(&mut self) -> Result<Vec<f32>> {
        self.drain(true)
    }

    fn drain(&mut self, flush: bool) -> Result<Vec<f32>> {
        let mut out = Vec::new();
        loop {
            let need = self.resampler.input_frames_next();
            if self.pending_l.len() < need {
                if !flush || self.pending_l.is_empty() {
                    break;
                }
                self.pending_l.resize(need, 0.0);
                self.pending_r.resize(need, 0.0);
            }
            let left: Vec<f32> = self.pending_l.drain(..need).collect();
            let right: Vec<f32> = self.pending_r.drain(..need).collect();
            let produced = self
                .resampler
                .process(&[left, right], None)
                .context("resample")?;
            let n = produced[0].len().min(produced[1].len());
            for i in 0..n {
                out.push(produced[0][i]);
                out.push(produced[1][i]);
            }
            if flush && self.pending_l.is_empty() {
                break;
            }
        }
        Ok(out)
    }
}

/// Read tags from a seekable source. Failures are left to the caller.
pub fn read_tags<R: Read + Seek + Send + 'static>(
    source: R,
    track_id: &str,
) -> Result<karbon_audio::tags::Tags> {
    let id: TrackId = track_id
        .parse()
        .map_err(|e| anyhow!("track id {track_id}: {e}"))?;
    let source =
        crate::wavpack::unwrap_embedded(Box::new(source)).map_err(|e| anyhow!("wavpack: {e}"))?;
    karbon_audio::tags::read_track_tags_from(source, id).map_err(|e| anyhow!("tags: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::LocalFile;

    const CHRISTMAS: &str = r"Z:\无损音乐\欧美\Nat King Cole\Nat King Cole - 1962 - The Christmas Song (Audio Fidelity AFZ 225) [2.0] (SACD[PS3] - 24bit-88.2kHz).Iso.wv\Nat King Cole - 1962 - The Christmas Song (Audio Fidelity AFZ 225) [2.0] (SACD[PS3] - 24bit-88.2kHz).Iso.wv";

    #[test]
    #[ignore = "needs the Nat King Cole .iso.wv on Z:"]
    fn iso_wv_decodes_and_reads_tags() {
        let file = LocalFile::open(CHRISTMAS).expect("open iso.wv");
        let mut track = open_track(Box::new(file), "1", 48_000).expect("open decoder");
        assert_eq!(track.source_rate, 88_200);
        assert!(
            track.duration_secs > 1800.0,
            "duration {}",
            track.duration_secs
        );
        let tags = read_tags(LocalFile::open(CHRISTMAS).unwrap(), "1").expect("tags");
        assert_eq!(tags.artist(), Some("Nat King Cole"));
        assert_eq!(tags.album(), Some("The Christmas Song"));

        let reached = track.seek_secs(30.0).expect("seek");
        assert!((reached - 30.0).abs() < 0.5, "seek landed at {reached}");
        let mut peak = 0.0f32;
        for _ in 0..5 {
            let pcm = track.pull(48_000).expect("decode after seek");
            peak = peak.max(pcm.iter().copied().map(f32::abs).fold(0.0f32, f32::max));
            if peak > 0.01 {
                break;
            }
        }
        assert!(peak > 0.01, "silent after seek {peak}");
    }
}
