//! Fallback decoding for formats symphonia cannot read (WMA, WavPack, APE, …).
//!
//! The player's native decoders cover the common lossless/lossy set. Anything
//! else is transcoded once with ffmpeg into the app cache and then played as
//! WAV, so seeking and analysis keep working on the converted file.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Extensions symphonia (or the built-in DSD path) already handles.
const NATIVE_EXTS: &[&str] = &[
    "wav", "flac", "mp3", "ogg", "opus", "m4a", "aac", "aiff", "aif", "caf", "mkv", "dsf", "dff",
    "dsdiff",
];

pub fn has_native_decoder(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    NATIVE_EXTS.contains(&ext.as_str())
}

pub fn needs_ffmpeg(path: &Path) -> bool {
    !has_native_decoder(path)
}

fn hidden(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
}

/// Locate ffmpeg: PATH first, then the usual Windows install locations.
///
/// A hit is remembered, because finding it means starting `ffmpeg -version`.
/// A miss is not, so installing ffmpeg while the player runs is picked up.
pub fn find_ffmpeg() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("FFMPEG") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    static FOUND: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
    if let Ok(found) = FOUND.lock() {
        if let Some(path) = found.as_ref() {
            return Some(path.clone());
        }
    }
    let located = locate_ffmpeg();
    if let (Some(path), Ok(mut found)) = (located.as_ref(), FOUND.lock()) {
        *found = Some(path.clone());
    }
    located
}

fn locate_ffmpeg() -> Option<PathBuf> {
    let names = ["ffmpeg", "ffmpeg.exe"];
    for name in names {
        let mut probe = Command::new(name);
        // Without this a console window flashes each time (GUI subsystem app).
        hidden(&mut probe);
        if let Ok(out) = probe
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            if out.success() {
                return Some(PathBuf::from(name));
            }
        }
    }
    for cand in [
        r"C:\ffmpeg\bin\ffmpeg.exe",
        r"C:\Program Files\ffmpeg\bin\ffmpeg.exe",
        r"C:\Program Files (x86)\ffmpeg\bin\ffmpeg.exe",
    ] {
        let p = PathBuf::from(cand);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn cache_file(path: &Path) -> PathBuf {
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    if let Ok(meta) = std::fs::metadata(path) {
        meta.len().hash(&mut h);
        if let Ok(t) = meta.modified() {
            t.hash(&mut h);
        }
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "audio".into());
    let safe: String = stem
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '(' | ')'))
        .take(40)
        .collect();
    crate::cache::located("transcoded").join(format!("{safe}-{:016x}.wav", h.finish()))
}

/// Return a file symphonia can open: the original when native, otherwise a
/// cached WAV transcode.
pub fn ensure_playable(path: &Path) -> Result<PathBuf, String> {
    if has_native_decoder(path) {
        return Ok(path.to_path_buf());
    }
    let out = cache_file(path);
    if out.is_file()
        && std::fs::metadata(&out)
            .map(|m| m.len() > 44)
            .unwrap_or(false)
    {
        // Mark it used so the size limit drops files not played for longest first.
        crate::cache::touch(&out);
        return Ok(out);
    }
    let ffmpeg = find_ffmpeg().ok_or_else(|| {
        format!(
            "{} needs ffmpeg for playback, but ffmpeg was not found (install it or set FFMPEG).",
            path.display()
        )
    })?;
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let tmp = out.with_extension("part.wav");
    // .iso.wv is an ISO image with the WavPack stream stored inside it.
    // ffmpeg only recognises a stream that starts at byte 0, so unwrap it first.
    let input = wavpack_ffmpeg_input(path, &out)?;
    let mut cmd = Command::new(&ffmpeg);
    cmd.arg("-nostdin")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-y")
        .arg("-i")
        .arg(&input)
        .arg("-map")
        .arg("0:a:0")
        .arg("-vn")
        .arg("-ac")
        .arg("2")
        .arg("-c:a")
        .arg("pcm_s24le")
        .arg("-f")
        .arg("wav")
        .arg(&tmp);
    hidden(&mut cmd);
    let status = cmd.status().map_err(|e| format!("run ffmpeg: {e}"));
    if input != path {
        let _ = std::fs::remove_file(&input);
    }
    let status = status?;
    if !status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("ffmpeg could not decode {}", path.display()));
    }
    std::fs::rename(&tmp, &out).map_err(|e| format!("rename transcode: {e}"))?;
    Ok(out)
}

fn is_wv(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wv"))
}

/// Ordinary `.wv` files are passed through. An `.iso.wv` image is copied out
/// to `cache_wav` with a `.embedded.wv` suffix so ffmpeg sees a plain stream.
fn wavpack_ffmpeg_input(path: &Path, cache_wav: &Path) -> Result<PathBuf, String> {
    if !is_wv(path) {
        return Ok(path.to_path_buf());
    }
    let Some((start, len)) = embedded_wavpack_range(path)? else {
        return Ok(path.to_path_buf());
    };
    let extracted = cache_wav.with_extension("embedded.wv");
    extract_range(path, start, len, &extracted)?;
    Ok(extracted)
}

/// `None` when the file already starts with WavPack. Otherwise the byte range
/// of the stream packed inside an ISO image, including a trailing APEv2 tag.
fn embedded_wavpack_range(path: &Path) -> Result<Option<(u64, u64)>, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("stat {}: {e}", path.display()))?
        .len();
    let mut magic = [0u8; 4];
    if file_len >= 4 {
        file.read_exact(&mut magic)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
    }
    if magic == *b"wvpk" {
        return Ok(None);
    }
    let mut offset = 0u64;
    let mut buf = vec![0u8; 1024 * 1024];
    while offset + 32 <= file_len {
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("seek {}: {e}", path.display()))?;
        let want = ((file_len - offset) as usize).min(buf.len());
        let got = file
            .read(&mut buf[..want])
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        if got < 32 {
            break;
        }
        let mut search = 0usize;
        while search + 4 <= got {
            let Some(rel) = buf[search..got].windows(4).position(|w| w == b"wvpk") else {
                break;
            };
            let at = offset + (search + rel) as u64;
            if let Some(len) = wavpack_stream_len(&mut file, at, file_len)? {
                return Ok(Some((at, len)));
            }
            search += rel + 1;
        }
        if got < buf.len() {
            break;
        }
        // Keep a 3-byte overlap so a header split across chunks is not missed.
        offset += (got - 3) as u64;
    }
    Err(format!(
        "{} is not a WavPack stream ffmpeg can read",
        path.display()
    ))
}

fn wavpack_stream_len(
    file: &mut std::fs::File,
    start: u64,
    file_len: u64,
) -> Result<Option<u64>, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut header = [0u8; 32];
    if start + 32 > file_len {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(start))
        .map_err(|e| format!("seek wavpack: {e}"))?;
    file.read_exact(&mut header)
        .map_err(|e| format!("read wavpack: {e}"))?;
    if !wavpack_header_ok(&header, start, file_len, true) {
        return Ok(None);
    }
    let mut pos = start;
    let mut blocks = 0u32;
    // Read ahead so a long album is not one seek per WavPack block.
    let mut ahead = vec![0u8; 8 * 1024 * 1024];
    let mut ahead_at = start;
    let mut ahead_len = 0usize;
    loop {
        if pos + 32 > file_len {
            break;
        }
        let rel = pos.saturating_sub(ahead_at) as usize;
        if ahead_len < 32 || rel + 32 > ahead_len {
            file.seek(SeekFrom::Start(pos))
                .map_err(|e| format!("seek wavpack: {e}"))?;
            ahead_at = pos;
            ahead_len = file
                .read(&mut ahead)
                .map_err(|e| format!("read wavpack: {e}"))?;
            if ahead_len < 32 {
                break;
            }
        }
        let rel = (pos - ahead_at) as usize;
        header.copy_from_slice(&ahead[rel..rel + 32]);
        if &header[0..4] != b"wvpk" {
            break;
        }
        if !wavpack_header_ok(&header, pos, file_len, false) {
            return Ok(None);
        }
        let block_len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as u64 + 8;
        pos += block_len;
        blocks += 1;
    }
    if blocks == 0 || pos <= start {
        return Ok(None);
    }
    if pos + 32 <= file_len {
        file.seek(SeekFrom::Start(pos))
            .map_err(|e| format!("seek wavpack tag: {e}"))?;
        file.read_exact(&mut header)
            .map_err(|e| format!("read wavpack tag: {e}"))?;
        if &header[0..8] == b"APETAGEX" {
            let size = u32::from_le_bytes(header[12..16].try_into().unwrap()) as u64;
            let flags = u32::from_le_bytes(header[20..24].try_into().unwrap());
            let tag_len = if flags & 0x2000_0000 != 0 {
                32 + size
            } else {
                size
            };
            if tag_len >= 32 && pos + tag_len <= file_len {
                pos += tag_len;
            }
        }
    }
    Ok(Some(pos - start))
}

fn wavpack_header_ok(header: &[u8; 32], offset: u64, file_len: u64, first: bool) -> bool {
    if &header[0..4] != b"wvpk" {
        return false;
    }
    let block_len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as u64 + 8;
    if !(32..=16 * 1024 * 1024).contains(&block_len) || offset + block_len > file_len {
        return false;
    }
    let version = u16::from_le_bytes(header[8..10].try_into().unwrap());
    if !(0x0400..=0x0420).contains(&version) {
        return false;
    }
    if first {
        let flags = u32::from_le_bytes(header[24..28].try_into().unwrap());
        let block_samples = u32::from_le_bytes(header[20..24].try_into().unwrap());
        // First block of a stream. A stray "wvpk" inside the ISO is rejected.
        if flags & 0x800 == 0 || block_samples == 0 {
            return false;
        }
    }
    true
}

fn extract_range(path: &Path, start: u64, len: u64, dest: &Path) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let tmp = dest.with_extension("embedded.part");
    let mut src = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    src.seek(SeekFrom::Start(start))
        .map_err(|e| format!("seek {}: {e}", path.display()))?;
    let mut out =
        std::fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
    let mut left = len;
    let mut buf = vec![0u8; 8 * 1024 * 1024];
    while left > 0 {
        let want = (left as usize).min(buf.len());
        let got = src
            .read(&mut buf[..want])
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        if got == 0 {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("truncated WavPack stream in {}", path.display()));
        }
        out.write_all(&buf[..got])
            .map_err(|e| format!("write {}: {e}", tmp.display()))?;
        left -= got as u64;
    }
    out.flush()
        .map_err(|e| format!("flush {}: {e}", tmp.display()))?;
    drop(out);
    std::fs::rename(&tmp, dest).map_err(|e| format!("rename {}: {e}", dest.display()))?;
    Ok(())
}

/// Output container for a playlist conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConvertFormat {
    Flac,
    Wav,
    Mp3,
    M4a,
    Ogg,
}

impl ConvertFormat {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Flac => "flac",
            Self::Wav => "wav",
            Self::Mp3 => "mp3",
            Self::M4a => "m4a",
            Self::Ogg => "ogg",
        }
    }

    pub fn lossy(self) -> bool {
        matches!(self, Self::Mp3 | Self::M4a | Self::Ogg)
    }
}

/// One playlist row to convert. CUE rows carry the track range.
#[derive(Clone, Debug)]
pub struct ConvertSource {
    pub path: PathBuf,
    pub start_secs: Option<f64>,
    pub end_secs: Option<f64>,
    pub artist: String,
    pub title: String,
    pub sample_rate_hz: u32,
}

#[derive(Clone, Debug)]
pub struct ConvertSpec {
    pub format: ConvertFormat,
    /// `None` keeps the source sample rate.
    pub sample_rate: Option<u32>,
    /// `None` keeps the source channel count. DSD and SACD decode to stereo.
    pub channels: Option<u8>,
    /// PCM bit depth for FLAC/WAV: 16, 24 or 32.
    pub bit_depth: u8,
    /// Lossy bitrate in kbps.
    pub bitrate_kbps: u16,
}

/// `title+artist`, the query used for a Google search.
pub fn search_query(title: &str, artist: &str) -> String {
    let title = title.trim();
    let artist = artist.trim();
    match (title.is_empty(), artist.is_empty()) {
        (false, false) => format!("{title}+{artist}"),
        (false, true) => title.to_string(),
        (true, false) => artist.to_string(),
        (true, true) => String::new(),
    }
}

pub fn google_search_url(title: &str, artist: &str) -> String {
    let title = title.trim();
    let artist = artist.trim();
    let query = match (title.is_empty(), artist.is_empty()) {
        (false, false) => format!(
            "{}+{}",
            urlencoding::encode(title),
            urlencoding::encode(artist)
        ),
        (false, true) => urlencoding::encode(title).into_owned(),
        (true, false) => urlencoding::encode(artist).into_owned(),
        (true, true) => String::new(),
    };
    format!("https://www.google.com/search?q={query}")
}

/// File name from the playlist artist and title.
pub fn output_stem(artist: &str, title: &str) -> String {
    let artist = sanitize_name(artist);
    let title = sanitize_name(title);
    let stem = match (artist.is_empty(), title.is_empty()) {
        (false, false) => format!("{artist} - {title}"),
        (false, true) => artist,
        (true, false) => title,
        (true, true) => "track".into(),
    };
    stem.chars().take(120).collect()
}

fn sanitize_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim_matches('.').trim().to_string()
}

/// First free `stem.ext`, then `stem (2).ext`, in `dir`.
pub fn unique_output_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    for n in 2..1000 {
        let path = dir.join(format!("{stem} ({n}).{ext}"));
        if !path.exists() {
            return path;
        }
    }
    dir.join(format!("{stem} ({}).{ext}", std::process::id()))
}

/// Convert one source into `dest`. Uses ffmpeg, and the player decoder for SACD.
pub fn convert_source(
    ffmpeg: &Path,
    source: &ConvertSource,
    spec: &ConvertSpec,
    dest: &Path,
) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let tmp = dest.with_extension(format!("part.{}", spec.format.ext()));
    let _ = std::fs::remove_file(&tmp);
    let decoded_wav = if needs_player_decode(&source.path) {
        Some(decode_to_temp_wav(source, spec)?)
    } else {
        None
    };
    let input = decoded_wav.as_deref().unwrap_or(source.path.as_path());
    let range = if decoded_wav.is_some() {
        (None, None)
    } else {
        (source.start_secs, source.end_secs)
    };
    let result = run_ffmpeg(ffmpeg, input, range, source, spec, &tmp);
    if let Some(wav) = decoded_wav {
        let _ = std::fs::remove_file(wav);
    }
    if let Err(err) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    std::fs::rename(&tmp, dest).map_err(|e| format!("rename {}: {e}", dest.display()))?;
    Ok(())
}

/// The temporary WAV of a SACD track is named after the track title, which
/// may hold characters Windows does not accept (`? : / *`), so it is cleaned
/// and shortened, with a hash to tell two tracks apart.
fn temp_wav_name(pid: u32, title: &str, path: &Path) -> String {
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    let safe = sanitize_name(title);
    format!(
        "sacd-{pid}-{}-{:016x}.wav",
        safe.chars().take(12).collect::<String>(),
        h.finish()
    )
}

fn needs_player_decode(path: &Path) -> bool {
    crate::engine::dsd::parse_sacd_path(path).is_some()
}

fn decode_to_temp_wav(source: &ConvertSource, spec: &ConvertSpec) -> Result<PathBuf, String> {
    let rate = spec
        .sample_rate
        .or((source.sample_rate_hz > 0).then_some(source.sample_rate_hz))
        .unwrap_or(88_200);
    let decoded = crate::engine::decoder::decode_file(&source.path, rate)
        .map_err(|e| format!("decode {}: {e:#}", source.path.display()))?;
    // A temporary file of our own: the title may hold characters Windows
    // does not accept in a name (`? : / *`), so it is cleaned first.
    let dir = crate::cache::located("convert");
    std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let wav = dir.join(temp_wav_name(
        std::process::id(),
        &source.title,
        &source.path,
    ));
    write_stereo_wav(&wav, decoded.sample_rate, &decoded.samples)?;
    Ok(wav)
}

fn run_ffmpeg(
    ffmpeg: &Path,
    input: &Path,
    range: (Option<f64>, Option<f64>),
    source: &ConvertSource,
    spec: &ConvertSpec,
    dest: &Path,
) -> Result<(), String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.arg("-nostdin")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-y")
        .arg("-i")
        .arg(input);
    if let Some(start) = range.0 {
        cmd.arg("-ss").arg(format!("{start:.3}"));
    }
    match range {
        (Some(start), Some(end)) => {
            cmd.arg("-t").arg(format!("{:.3}", (end - start).max(0.0)));
        }
        (None, Some(end)) => {
            cmd.arg("-to").arg(format!("{end:.3}"));
        }
        _ => {}
    }
    cmd.arg("-map").arg("0:a:0").arg("-vn");
    if let Some(rate) = spec.sample_rate {
        cmd.arg("-ar").arg(rate.to_string());
    }
    if let Some(channels) = spec.channels {
        cmd.arg("-ac").arg(channels.to_string());
    }
    match spec.format {
        ConvertFormat::Wav => {
            let codec = match spec.bit_depth {
                16 => "pcm_s16le",
                32 => "pcm_f32le",
                _ => "pcm_s24le",
            };
            cmd.arg("-c:a").arg(codec);
        }
        ConvertFormat::Flac => {
            cmd.arg("-c:a").arg("flac");
            cmd.arg("-sample_fmt")
                .arg(if spec.bit_depth <= 16 { "s16" } else { "s32" });
        }
        ConvertFormat::Mp3 => {
            cmd.arg("-c:a")
                .arg("libmp3lame")
                .arg("-b:a")
                .arg(format!("{}k", spec.bitrate_kbps));
        }
        ConvertFormat::M4a => {
            cmd.arg("-c:a")
                .arg("aac")
                .arg("-b:a")
                .arg(format!("{}k", spec.bitrate_kbps));
        }
        ConvertFormat::Ogg => {
            cmd.arg("-c:a")
                .arg("libvorbis")
                .arg("-b:a")
                .arg(format!("{}k", spec.bitrate_kbps));
        }
    }
    let title = source.title.trim();
    let artist = source.artist.trim();
    if !title.is_empty() {
        cmd.arg("-metadata").arg(format!("title={title}"));
    }
    if !artist.is_empty() {
        cmd.arg("-metadata").arg(format!("artist={artist}"));
    }
    cmd.arg(dest);
    hidden(&mut cmd);
    let output = cmd.output().map_err(|e| format!("run ffmpeg: {e}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let err = err.trim();
        return Err(if err.is_empty() {
            format!("ffmpeg could not convert {}", source.path.display())
        } else {
            err.to_string()
        });
    }
    Ok(())
}

fn write_stereo_wav(path: &Path, sample_rate: u32, samples: &[f32]) -> Result<(), String> {
    let data_bytes = (samples.len() * 4) as u32;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 4);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 8).to_le_bytes());
    bytes.extend_from_slice(&8u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).map_err(|e| format!("write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_track_title_cannot_break_the_temporary_file_name() {
        let path = Path::new("Z:/music/01 - 小城故事.dff");
        let name = super::temp_wav_name(1234, "小城故事? : / * <song>", path);
        assert!(
            !name.contains(['?', ':', '/', '*', '<', '>', '"', '|', '\\']),
            "{name}"
        );
        assert!(name.starts_with("sacd-1234-"), "{name}");
        assert!(name.ends_with(".wav"), "{name}");
        // Two tracks with the same title still get different files.
        let other =
            super::temp_wav_name(1234, "小城故事? : / * <song>", Path::new("Z:/music/02.dff"));
        assert_ne!(name, other);
    }

    use super::*;

    #[test]
    #[ignore = "needs ffmpeg and CHIFI_WMA_TEST=<path to a .wma>"]
    fn wma_transcode_roundtrip() {
        let src = std::env::var("CHIFI_WMA_TEST").expect("CHIFI_WMA_TEST");
        let wav = ensure_playable(Path::new(&src)).expect("transcode");
        assert!(wav.is_file());
        let decoded = crate::engine::decoder::decode_file(&wav, 44_100).expect("decode");
        assert!(decoded.samples.len() > 10_000);
    }

    #[test]
    fn native_formats_are_not_transcoded() {
        for name in ["a.flac", "b.mp3", "c.wav", "d.dsf", "e.m4a"] {
            assert!(has_native_decoder(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn fallback_formats_are_transcoded() {
        for name in ["a.wma", "b.wv", "c.ape", "d.tta"] {
            assert!(!has_native_decoder(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn iso_wv_range_skips_the_disc_header() {
        let dir = std::env::temp_dir().join(format!("chifi-iso-wv-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("album.iso.wv");
        let mut bytes = vec![0u8; 64];
        bytes.extend_from_slice(b"CD001");
        bytes.extend_from_slice(&[0u8; 32]);
        let start = bytes.len() as u64;
        bytes.extend_from_slice(&fake_wv_block(0x800, 44100));
        bytes.extend_from_slice(&fake_wv_block(0x1000, 100));
        // APEv2 header, no items, then the footer. Tag size excludes the header.
        let mut tag = Vec::new();
        tag.extend_from_slice(b"APETAGEX");
        tag.extend_from_slice(&2000u32.to_le_bytes());
        tag.extend_from_slice(&32u32.to_le_bytes());
        tag.extend_from_slice(&0u32.to_le_bytes());
        tag.extend_from_slice(&0xA000_0000u32.to_le_bytes());
        tag.extend_from_slice(&[0u8; 8]);
        tag.extend_from_slice(b"APETAGEX");
        tag.extend_from_slice(&2000u32.to_le_bytes());
        tag.extend_from_slice(&32u32.to_le_bytes());
        tag.extend_from_slice(&0u32.to_le_bytes());
        tag.extend_from_slice(&0x8000_0000u32.to_le_bytes());
        tag.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&tag);
        bytes.extend_from_slice(b"ISO-TRAILER");
        std::fs::write(&path, &bytes).unwrap();
        let range = embedded_wavpack_range(&path).unwrap().expect("embedded");
        assert_eq!(range, (start, 64 + tag.len() as u64));
        let plain = dir.join("plain.wv");
        std::fs::write(&plain, fake_wv_block(0x800, 8)).unwrap();
        assert_eq!(embedded_wavpack_range(&plain).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "needs the Nat King Cole .iso.wv on Z:"]
    fn real_iso_wv_unwraps_to_the_embedded_stream() {
        let path = Path::new(
            r"Z:\无损音乐\欧美\Nat King Cole\Nat King Cole - 1962 - The Christmas Song (Audio Fidelity AFZ 225) [2.0] (SACD[PS3] - 24bit-88.2kHz).Iso.wv\Nat King Cole - 1962 - The Christmas Song (Audio Fidelity AFZ 225) [2.0] (SACD[PS3] - 24bit-88.2kHz).Iso.wv",
        );
        if !path.is_file() {
            return;
        }
        let (start, len) = embedded_wavpack_range(path)
            .expect("range")
            .expect("embedded stream");
        assert_eq!(start, 239616);
        assert_eq!(len, 624261692 - 239616);
        let wav = ensure_playable(path).expect("transcode iso.wv");
        let decoded = crate::engine::decoder::decode_file(&wav, 8_000).expect("decode wav");
        assert!(
            decoded.duration_secs > 1800.0,
            "duration {}",
            decoded.duration_secs
        );
        let peak = decoded
            .samples
            .iter()
            .copied()
            .map(f32::abs)
            .fold(0.0f32, f32::max);
        assert!(peak > 0.01, "silent peak {peak}");
    }

    fn fake_wv_block(flags: u32, samples: u32) -> Vec<u8> {
        let mut block = vec![0u8; 32];
        block[0..4].copy_from_slice(b"wvpk");
        block[4..8].copy_from_slice(&24u32.to_le_bytes());
        block[8..10].copy_from_slice(&0x0407u16.to_le_bytes());
        block[20..24].copy_from_slice(&samples.to_le_bytes());
        block[24..28].copy_from_slice(&flags.to_le_bytes());
        block
    }

    #[test]
    fn cache_keys_follow_the_source() {
        let a = cache_file(Path::new("C:/music/a.wma"));
        let b = cache_file(Path::new("C:/music/b.wma"));
        assert_ne!(a, b);
        assert!(a.extension().is_some_and(|e| e == "wav"));
    }

    #[test]
    fn search_query_is_title_then_artist() {
        assert_eq!(search_query("夜曲", "周杰伦"), "夜曲+周杰伦");
        assert_eq!(search_query(" 夜曲 ", ""), "夜曲");
        let url = google_search_url("夜曲", "周杰伦");
        assert!(url.starts_with("https://www.google.com/search?q="));
        assert!(url.contains('+'));
        assert!(url.contains("%"));
    }

    #[test]
    fn output_name_uses_artist_and_title() {
        assert_eq!(output_stem("周杰伦", "夜曲"), "周杰伦 - 夜曲");
        assert_eq!(output_stem("A/B", "C:D"), "A B - C D");
        assert_eq!(output_stem("", ""), "track");
    }

    #[test]
    fn ffmpeg_converts_and_names_from_tags() {
        let Some(ffmpeg) = find_ffmpeg() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("chifi-convert-run-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("source.wav");
        let samples = vec![0.0f32; 4800 * 2];
        write_stereo_wav(&src, 48_000, &samples).unwrap();
        let source = ConvertSource {
            path: src,
            start_secs: Some(0.01),
            end_secs: Some(0.05),
            artist: "测试艺人".into(),
            title: "测试曲".into(),
            sample_rate_hz: 48_000,
        };
        let spec = ConvertSpec {
            format: ConvertFormat::Flac,
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: 16,
            bitrate_kbps: 192,
        };
        let dest = unique_output_path(&dir, &output_stem(&source.artist, &source.title), "flac");
        convert_source(&ffmpeg, &source, &spec, &dest).expect("convert");
        assert_eq!(
            dest.file_name().and_then(|n| n.to_str()),
            Some("测试艺人 - 测试曲.flac")
        );
        assert!(dest.metadata().unwrap().len() > 100);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_output_adds_a_suffix_when_the_name_exists() {
        let dir = std::env::temp_dir().join(format!("chifi-convert-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let first = unique_output_path(&dir, "Artist - Title", "flac");
        std::fs::write(&first, b"x").unwrap();
        let second = unique_output_path(&dir, "Artist - Title", "flac");
        assert_eq!(
            second.file_name().and_then(|n| n.to_str()),
            Some("Artist - Title (2).flac")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
