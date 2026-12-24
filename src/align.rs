//! Syllable alignment sidecars: `title.align.json`, plus Praat TextGrid import.
//!
//! Files sit next to the audio, using the same stem rules as scores and lyrics.
//! A TextGrid dropped in the stem cache (`vocals.TextGrid`) is also accepted.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const ALIGN_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct AlignedPhone {
    pub label: String,
    pub start_secs: f64,
    pub end_secs: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct AlignedSyllable {
    pub index: usize,
    pub line_idx: usize,
    pub text: String,
    pub pinyin: String,
    /// 1–4, neutral tone 5, or missing when the syllable is not Chinese.
    pub tone: Option<u8>,
    pub start_secs: f64,
    pub end_secs: f64,
    #[serde(default)]
    pub confidence: Option<f32>,
    #[serde(default)]
    pub phones: Vec<AlignedPhone>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AlignFile {
    pub version: u32,
    #[serde(default = "default_source_stem")]
    pub source_stem: String,
    #[serde(default = "default_aligner")]
    pub aligner: String,
    #[serde(default)]
    pub offset_secs: f64,
    #[serde(default)]
    pub syllables: Vec<AlignedSyllable>,
}

fn default_source_stem() -> String {
    "vocals".into()
}

fn default_aligner() -> String {
    "textgrid_import".into()
}

impl Default for AlignFile {
    fn default() -> Self {
        Self {
            version: ALIGN_VERSION,
            source_stem: default_source_stem(),
            aligner: default_aligner(),
            offset_secs: 0.0,
            syllables: Vec::new(),
        }
    }
}

impl AlignFile {
    pub fn has_syllables(&self) -> bool {
        !self.syllables.is_empty()
    }

    pub fn syllable_time(&self, syllable: &AlignedSyllable) -> (f64, f64) {
        (
            syllable.start_secs + self.offset_secs,
            syllable.end_secs + self.offset_secs,
        )
    }

    pub fn phone_time(&self, phone: &AlignedPhone) -> (f64, f64) {
        (
            phone.start_secs + self.offset_secs,
            phone.end_secs + self.offset_secs,
        )
    }

    /// English words keep their phoneme times. Chinese syllables use the pinyin row instead.
    pub fn has_english_phones(&self) -> bool {
        self.syllables.iter().any(|syllable| {
            !syllable.shows_pinyin()
                && syllable
                    .phones
                    .iter()
                    .any(|phone| !phone.label.trim().is_empty())
        })
    }
}

/// SOFA sometimes collapses a syllable to a few milliseconds, so the next
/// character is painted on top of it. Give each character a minimum span by
/// borrowing time from the following syllable, without moving later lines.
pub fn repair_collapsed_syllables(syllables: &mut [AlignedSyllable]) {
    const MIN_SECS: f64 = 0.14;
    const KEEP_SECS: f64 = 0.04;
    for i in 0..syllables.len() {
        let start = syllables[i].start_secs;
        let mut end = syllables[i].end_secs.max(start);
        let next_start = syllables.get(i + 1).map(|next| next.start_secs);
        let too_short = end - start < MIN_SECS;
        let next_too_close = next_start.is_some_and(|next| next + 1e-6 < start + MIN_SECS);
        if !too_short && !next_too_close {
            syllables[i].end_secs = end;
            continue;
        }
        if i + 1 < syllables.len() {
            let limit = syllables[i + 1].end_secs.max(syllables[i + 1].start_secs);
            let room = (limit - start).max(0.0);
            let take = MIN_SECS.min((room - KEEP_SECS).max(KEEP_SECS));
            let boundary = (start + take).min(limit - KEEP_SECS).max(start);
            end = boundary.max(start);
            if syllables[i + 1].start_secs < boundary {
                syllables[i + 1].start_secs = boundary;
            }
            if syllables[i + 1].end_secs < syllables[i + 1].start_secs {
                syllables[i + 1].end_secs = syllables[i + 1].start_secs;
            }
        } else if too_short {
            end = start + MIN_SECS;
        }
        syllables[i].end_secs = end.max(start);
    }
}

impl AlignedSyllable {
    pub fn pinyin_tone(&self) -> String {
        match self.tone {
            Some(tone) if !self.pinyin.is_empty() => format!("{}{tone}", self.pinyin),
            _ if !self.pinyin.is_empty() => self.pinyin.clone(),
            _ => self.text.clone(),
        }
    }

    /// Chinese syllables can show a pinyin row. English words already are the lyric.
    pub fn shows_pinyin(&self) -> bool {
        self.tone.is_some()
            || self
                .text
                .chars()
                .any(|ch| ('\u{3400}'..='\u{9fff}').contains(&ch))
    }
}

/// Width of one staff lyric label. Chinese characters stay about one em; English words grow with the letters.
pub fn lyric_label_width(text: &str, font: f32) -> f32 {
    let mut width = 0.0;
    for ch in text.chars() {
        width += if ch.is_ascii() {
            font * 0.62
        } else {
            font * 1.05
        };
    }
    width.max(font * 0.7)
}

pub fn align_path(audio_path: &Path, sidecar_stem: Option<&str>) -> Option<PathBuf> {
    sidecar_with_suffix(audio_path, sidecar_stem, "align.json")
}

pub fn study_path(audio_path: &Path, sidecar_stem: Option<&str>, suffix: &str) -> Option<PathBuf> {
    sidecar_with_suffix(audio_path, sidecar_stem, suffix)
}

fn sidecar_with_suffix(
    audio_path: &Path,
    sidecar_stem: Option<&str>,
    suffix: &str,
) -> Option<PathBuf> {
    let parent = audio_path.parent()?;
    let stem = sidecar_stem
        .map(str::trim)
        .filter(|stem| !stem.is_empty())
        .map(str::to_string)
        .or_else(|| {
            audio_path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })?;
    if stem.trim().is_empty() {
        return None;
    }
    Some(parent.join(format!("{stem}.{suffix}")))
}

pub fn load(path: &Path) -> Result<Option<AlignFile>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut align: AlignFile =
        serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
    if align.version != ALIGN_VERSION {
        return Err(format!("unsupported align version {}", align.version));
    }
    repair_collapsed_syllables(&mut align.syllables);
    drop_credit_syllables(&mut align.syllables);
    Ok(Some(align))
}

pub fn save(path: &Path, align: &AlignFile) -> Result<(), String> {
    let text = serde_json::to_string_pretty(align).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Load `.align.json` or a Praat TextGrid. TextGrid imports become align files.
pub fn load_any(path: &Path) -> Result<AlignFile, String> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name.ends_with(".json") {
        return load(path)?.ok_or_else(|| format!("missing {}", path.display()));
    }
    let text = read_text_file(path)?;
    parse_textgrid(&text)
}

pub fn read_text_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    decode_text(&bytes).ok_or_else(|| format!("decode {}: not UTF-8 or UTF-16", path.display()))
}

fn decode_text(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return utf16_to_string(&bytes[2..], true);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return utf16_to_string(&bytes[2..], false);
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Some(text.trim_start_matches('\u{feff}').to_string());
    }
    None
}

fn utf16_to_string(bytes: &[u8], little: bool) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    String::from_utf16(&units).ok()
}

/// Prefer a sidecar align file, then a sidecar TextGrid, then one in the stem cache.
pub fn find_align_source(
    audio_path: &Path,
    sidecar_stem: Option<&str>,
    stem_dir: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(path) = align_path(audio_path, sidecar_stem) {
        if path.is_file() {
            return Some(path);
        }
        if let Some(parent) = path.parent() {
            let stem = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".align.json"))
                .unwrap_or("");
            for ext in ["TextGrid", "textgrid", "TEXTGRID"] {
                let candidate = parent.join(format!("{stem}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    let dir = stem_dir?;
    let stem = sidecar_stem
        .map(str::trim)
        .filter(|stem| !stem.is_empty())
        .map(str::to_string)
        .or_else(|| {
            audio_path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    let mut names = vec![
        "vocals.TextGrid".to_string(),
        "vocals.textgrid".to_string(),
        format!("{stem}.TextGrid"),
        format!("{stem}.textgrid"),
        "vocals.align.json".to_string(),
    ];
    names.dedup();
    for name in names {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[derive(Clone, Debug)]
struct Interval {
    start: f64,
    end: f64,
    text: String,
}

#[derive(Clone, Debug)]
struct Tier {
    name: String,
    intervals: Vec<Interval>,
}

/// Parse a Praat TextGrid and keep syllable intervals that carry words or pinyin.
pub fn parse_textgrid(text: &str) -> Result<AlignFile, String> {
    let tiers = parse_tiers(text)?;
    if tiers.is_empty() {
        return Err("TextGrid has no IntervalTier".into());
    }
    let word_tier = pick_tier(&tiers, TierKind::Words);
    let pinyin_tier = pick_tier(&tiers, TierKind::Pinyin);
    let phone_tier = pick_tier(&tiers, TierKind::Phones);
    let line_tier = pick_tier(&tiers, TierKind::Lines);
    let source = word_tier.or(pinyin_tier).ok_or_else(|| {
        "TextGrid needs a words, syllables, WD, or pinyin tier with syllable labels".to_string()
    })?;

    let mut syllables = Vec::new();
    for interval in &source.intervals {
        let label = interval.text.trim();
        if is_silence(label) {
            continue;
        }
        let (text, pinyin, tone) = split_label(label);
        if text.is_empty() && pinyin.is_empty() {
            continue;
        }
        let mut syllable = AlignedSyllable {
            index: syllables.len(),
            line_idx: 0,
            text,
            pinyin,
            tone,
            start_secs: interval.start,
            end_secs: interval.end.max(interval.start),
            confidence: None,
            phones: Vec::new(),
        };
        if let Some(pinyin_tier) = pinyin_tier {
            if let Some(py) = overlapping_label(pinyin_tier, interval) {
                let (py_text, py_plain, py_tone) = split_label(&py);
                if syllable.pinyin.is_empty() {
                    syllable.pinyin = if py_plain.is_empty() {
                        py_text
                    } else {
                        py_plain
                    };
                }
                if syllable.tone.is_none() {
                    syllable.tone = py_tone;
                }
            }
        }
        if syllable.text.is_empty() {
            syllable.text = syllable.pinyin_tone();
        }
        if let Some(phone_tier) = phone_tier {
            syllable.phones = phones_inside(phone_tier, interval);
        }
        syllables.push(syllable);
    }
    if syllables.is_empty() {
        return Err("TextGrid syllable tier has no labeled intervals".into());
    }
    assign_lines(&mut syllables, line_tier);
    repair_collapsed_syllables(&mut syllables);
    drop_credit_syllables(&mut syllables);
    Ok(AlignFile {
        version: ALIGN_VERSION,
        source_stem: "vocals".into(),
        aligner: "textgrid_import".into(),
        offset_secs: 0.0,
        syllables,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TierKind {
    Words,
    Pinyin,
    Phones,
    Lines,
}

fn pick_tier(tiers: &[Tier], kind: TierKind) -> Option<&Tier> {
    tiers
        .iter()
        .find(|tier| tier_kind(&tier.name) == Some(kind))
}

fn tier_kind(name: &str) -> Option<TierKind> {
    let key = name.trim().to_ascii_lowercase();
    match key.as_str() {
        "wd" | "word" | "words" | "syllable" | "syllables" | "hanzi" | "汉字" | "字" | "chars"
        | "characters" => Some(TierKind::Words),
        "py" | "pinyin" | "phones_py" => Some(TierKind::Pinyin),
        "phone" | "phones" | "phoneme" | "phonemes" => Some(TierKind::Phones),
        "sg" | "line" | "lines" | "sentence" | "sentences" | "utt" => Some(TierKind::Lines),
        _ => None,
    }
}

fn is_silence(label: &str) -> bool {
    let key = label.trim();
    key.is_empty()
        || matches!(
            key.to_ascii_lowercase().as_str(),
            "sp" | "ap" | "sil" | "pau" | "nsn" | "<eps>" | "eps" | "silence"
        )
}

fn split_label(label: &str) -> (String, String, Option<u8>) {
    let label = label.trim();
    if label.chars().any(is_cjk) {
        return (label.to_string(), String::new(), None);
    }
    if let Some((pinyin, tone)) = split_pinyin_tone(label) {
        return (String::new(), pinyin, tone);
    }
    (label.to_string(), String::new(), None)
}

fn split_pinyin_tone(label: &str) -> Option<(String, Option<u8>)> {
    let label = label.trim();
    if label.is_empty()
        || !label
            .chars()
            .all(|ch| ch.is_ascii_alphabetic() || ch.is_ascii_digit())
    {
        return None;
    }
    let digits: String = label
        .chars()
        .rev()
        .take_while(|ch| ch.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if digits.is_empty() {
        if label.chars().all(|ch| ch.is_ascii_alphabetic()) {
            return Some((label.to_ascii_lowercase(), None));
        }
        return None;
    }
    let pinyin = label[..label.len() - digits.len()].to_ascii_lowercase();
    if pinyin.is_empty() || !pinyin.chars().all(|ch| ch.is_ascii_alphabetic()) {
        return None;
    }
    let tone = match digits.as_str() {
        "1" | "2" | "3" | "4" => digits.parse().ok(),
        "0" | "5" => Some(5),
        _ => None,
    };
    Some((pinyin, tone))
}

fn is_cjk(ch: char) -> bool {
    matches!(ch,
        '\u{3400}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{20000}'..='\u{2CEAF}'
    )
}

fn overlapping_label(tier: &Tier, interval: &Interval) -> Option<String> {
    let mid = (interval.start + interval.end) * 0.5;
    tier.intervals.iter().find_map(|other| {
        if mid >= other.start && mid < other.end && !is_silence(&other.text) {
            Some(other.text.trim().to_string())
        } else {
            None
        }
    })
}

fn phones_inside(tier: &Tier, interval: &Interval) -> Vec<AlignedPhone> {
    tier.intervals
        .iter()
        .filter(|phone| {
            let mid = (phone.start + phone.end) * 0.5;
            mid >= interval.start && mid < interval.end && !is_silence(&phone.text)
        })
        .map(|phone| AlignedPhone {
            label: phone.text.trim().to_string(),
            start_secs: phone.start,
            end_secs: phone.end,
        })
        .collect()
}

fn assign_lines(syllables: &mut [AlignedSyllable], line_tier: Option<&Tier>) {
    if let Some(tier) = line_tier {
        let mut line_idx = 0usize;
        let mut seen = false;
        for interval in &tier.intervals {
            if is_silence(&interval.text) {
                if seen {
                    line_idx += 1;
                    seen = false;
                }
                continue;
            }
            for syllable in syllables.iter_mut() {
                let mid = (syllable.start_secs + syllable.end_secs) * 0.5;
                if mid >= interval.start && mid < interval.end {
                    syllable.line_idx = line_idx;
                    seen = true;
                }
            }
        }
        return;
    }
    let mut line_idx = 0usize;
    for i in 1..syllables.len() {
        if syllables[i].start_secs - syllables[i - 1].end_secs > 0.45 {
            line_idx += 1;
        }
        syllables[i].line_idx = line_idx;
    }
}

fn parse_tiers(text: &str) -> Result<Vec<Tier>, String> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.iter().any(|line| line.starts_with("item [")) {
        parse_long_tiers(&lines)
    } else {
        parse_short_tiers(&lines)
    }
}

fn parse_long_tiers(lines: &[&str]) -> Result<Vec<Tier>, String> {
    let mut tiers = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if !lines[i].starts_with("item [") {
            i += 1;
            continue;
        }
        i += 1;
        let mut class = String::new();
        let mut name = String::new();
        let mut intervals = Vec::new();
        while i < lines.len() && !lines[i].starts_with("item [") {
            if let Some(value) = field_value(lines[i], "class") {
                class = value;
            } else if let Some(value) = field_value(lines[i], "name") {
                name = value;
            } else if lines[i].starts_with("intervals [") {
                i += 1;
                let mut start = None;
                let mut end = None;
                let mut label = String::new();
                while i < lines.len()
                    && !lines[i].starts_with("intervals [")
                    && !lines[i].starts_with("item [")
                {
                    if let Some(value) = field_number(lines[i], "xmin") {
                        start = Some(value);
                    } else if let Some(value) = field_number(lines[i], "xmax") {
                        end = Some(value);
                    } else if let Some(value) = field_value(lines[i], "text") {
                        label = value;
                    }
                    i += 1;
                }
                if let (Some(start), Some(end)) = (start, end) {
                    intervals.push(Interval {
                        start,
                        end,
                        text: label,
                    });
                }
                continue;
            }
            i += 1;
        }
        if class.eq_ignore_ascii_case("IntervalTier") || class.is_empty() {
            tiers.push(Tier { name, intervals });
        }
    }
    Ok(tiers)
}

fn parse_short_tiers(lines: &[&str]) -> Result<Vec<Tier>, String> {
    let mut tiers = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let class = unquote(lines[i]);
        if class != "IntervalTier" {
            i += 1;
            continue;
        }
        if i + 3 >= lines.len() {
            break;
        }
        let name = unquote(lines[i + 1]);
        i += 4; // class, name, xmin, xmax
        if i >= lines.len() {
            break;
        }
        let count: usize = lines[i]
            .parse()
            .map_err(|_| format!("bad TextGrid interval count {}", lines[i]))?;
        i += 1;
        let mut intervals = Vec::new();
        for _ in 0..count {
            if i + 2 >= lines.len() {
                return Err("truncated short TextGrid".into());
            }
            let start = lines[i]
                .parse()
                .map_err(|_| format!("bad TextGrid xmin {}", lines[i]))?;
            let end = lines[i + 1]
                .parse()
                .map_err(|_| format!("bad TextGrid xmax {}", lines[i + 1]))?;
            let text = unquote(lines[i + 2]);
            intervals.push(Interval { start, end, text });
            i += 3;
        }
        tiers.push(Tier { name, intervals });
    }
    Ok(tiers)
}

fn field_value(line: &str, key: &str) -> Option<String> {
    let line = line.trim();
    let prefix = format!("{key} = ");
    let rest = line.strip_prefix(&prefix)?;
    Some(unquote(rest))
}

fn field_number(line: &str, key: &str) -> Option<f64> {
    field_value(line, key)?.parse().ok()
}

fn unquote(text: &str) -> String {
    let text = text.trim();
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        text[1..text.len() - 1].replace("\"\"", "\"")
    } else {
        text.to_string()
    }
}

/// Praat long-text TextGrid with one IntervalTier per supplied layer.
pub fn write_textgrid(
    path: &Path,
    xmax: f64,
    tiers: &[(&str, &[(f64, f64, String)])],
) -> Result<(), String> {
    let mut out = String::from("File type = \"ooTextFile\"\nObject class = \"TextGrid\"\n\n");
    out.push_str("xmin = 0\n");
    out.push_str(&format!("xmax = {xmax}\n"));
    out.push_str("tiers? <exists>\n");
    out.push_str(&format!("size = {}\n", tiers.len()));
    out.push_str("item []:\n");
    for (index, (name, intervals)) in tiers.iter().enumerate() {
        out.push_str(&format!("    item [{}]:\n", index + 1));
        out.push_str("        class = \"IntervalTier\"\n");
        out.push_str(&format!("        name = \"{name}\"\n"));
        out.push_str("        xmin = 0\n");
        out.push_str(&format!("        xmax = {xmax}\n"));
        out.push_str(&format!("        intervals: size = {}\n", intervals.len()));
        for (i, (start, end, text)) in intervals.iter().enumerate() {
            out.push_str(&format!("        intervals [{}]:\n", i + 1));
            out.push_str(&format!("            xmin = {start}\n"));
            out.push_str(&format!("            xmax = {end}\n"));
            out.push_str(&format!(
                "            text = \"{}\"\n",
                text.replace('"', "\"\"")
            ));
        }
    }
    std::fs::write(path, out).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Fill gaps so a Praat tier covers `[0, xmax]`.
pub fn cover_intervals(xmax: f64, spans: &[(f64, f64, String)]) -> Vec<(f64, f64, String)> {
    let mut out = Vec::new();
    let mut cursor = 0.0;
    for (start, end, text) in spans {
        let start = start.max(0.0);
        let end = end.max(start);
        if start > cursor + 1e-4 {
            out.push((cursor, start, String::new()));
        }
        out.push((start.max(cursor), end, text.clone()));
        cursor = end.max(cursor);
    }
    if xmax > cursor + 1e-4 {
        out.push((cursor, xmax, String::new()));
    }
    if out.is_empty() {
        out.push((0.0, xmax.max(0.0), String::new()));
    }
    out
}

const SOFA_SCRIPT: &str = include_str!("../scripts/sofa_align.py");

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct AlignSettings {
    #[serde(default)]
    pub python_path: Option<PathBuf>,
    #[serde(default)]
    pub sofa_dir: PathBuf,
    #[serde(default)]
    pub model_path: PathBuf,
    #[serde(default)]
    pub dictionary_path: PathBuf,
}

impl AlignSettings {
    pub fn dictionary(&self) -> PathBuf {
        if self.dictionary_path.as_os_str().is_empty() {
            self.sofa_dir
                .join("dictionary")
                .join("opencpop-extension.txt")
        } else {
            self.dictionary_path.clone()
        }
    }

    pub fn python(&self) -> PathBuf {
        if let Some(path) = self.python_path.as_ref().filter(|path| path.is_file()) {
            return path.clone();
        }
        if let Some(path) = crate::separate::venv_python() {
            return path;
        }
        PathBuf::from("python")
    }

    /// Fill empty SOFA paths from the app data folder when a local install is present.
    pub fn discover(&mut self) {
        if self.sofa_dir.as_os_str().is_empty()
            || (!self.sofa_dir.join("infer.py").is_file()
                && !self.sofa_dir.join("onnx_infer.py").is_file())
        {
            let bundled = crate::persist::data_dir().join("SOFA");
            if bundled.join("infer.py").is_file() || bundled.join("onnx_infer.py").is_file() {
                self.sofa_dir = bundled;
            }
        }
        if !self.model_path.is_file() || is_english_model(&self.model_path) {
            if let Some(model) = find_sofa_model(&self.sofa_dir) {
                self.model_path = model;
            }
        }
        if self.dictionary_path.as_os_str().is_empty() || !self.dictionary_path.is_file() {
            let dictionary = self
                .sofa_dir
                .join("dictionary")
                .join("opencpop-extension.txt");
            if dictionary.is_file() {
                self.dictionary_path = dictionary;
            }
        }
    }

    pub fn ready(&self) -> Result<(), String> {
        if !self.sofa_dir.join("infer.py").is_file()
            && !self.sofa_dir.join("onnx_infer.py").is_file()
        {
            return Err("SOFA folder is missing infer.py".into());
        }
        if !self.model_path.is_file() {
            return Err("SOFA model file is missing".into());
        }
        if !self.dictionary().is_file() {
            return Err("SOFA dictionary is missing".into());
        }
        Ok(())
    }
}

fn is_sofa_model(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ckpt") || ext.eq_ignore_ascii_case("onnx"))
}

fn is_english_model(path: &Path) -> bool {
    path.to_string_lossy()
        .to_ascii_lowercase()
        .contains("tgm_en")
}

pub fn english_model_path(sofa_dir: &Path) -> PathBuf {
    sofa_dir.join("ckpt").join("tgm_en_v100").join("model.ckpt")
}

pub fn english_dictionary_path(sofa_dir: &Path) -> PathBuf {
    sofa_dir.join("dictionary").join("english.txt")
}

/// The English model and dictionary are installed into the app data folder, so
/// a custom SOFA folder still finds them there. Returns the first complete pair.
pub fn english_paths(sofa_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let bundled = crate::persist::data_dir().join("SOFA");
    let mut dirs = vec![sofa_dir.to_path_buf()];
    if bundled != sofa_dir {
        dirs.push(bundled);
    }
    dirs.into_iter()
        .map(|dir| (english_model_path(&dir), english_dictionary_path(&dir)))
        .find(|(model, dictionary)| model.is_file() && dictionary.is_file())
}

pub fn english_ready(sofa_dir: &Path) -> bool {
    english_paths(sofa_dir).is_some()
}

/// Credit heads such as "written by" or "lyrics:". Kept in sync with
/// `EN_CREDIT_HEADS` in `scripts/sofa_align.py`.
const EN_CREDIT_HEADS: &[&str] = &[
    "lyric",
    "lyrics",
    "music",
    "composed",
    "composer",
    "written",
    "arranged",
    "arrangement",
    "produced",
    "producer",
    "singer",
    "artist",
    "album",
    "vocal",
    "vocals",
];

/// Longest roles first, so 制作人 is not read as 制作.
const ZH_CREDIT_ROLES: &[&str] = &[
    "制作统筹",
    "制作人",
    "录音室",
    "电贝斯",
    "发行人",
    "出品人",
    "作词",
    "作曲",
    "编曲",
    "演唱",
    "歌手",
    "专辑",
    "监制",
    "出品",
    "录音",
    "混音",
    "母带",
    "合声",
    "和声",
    "和音",
    "伴唱",
    "配器",
    "统筹",
    "混缩",
    "后期",
    "企划",
    "唢呐",
    "贝斯",
    "吉他",
    "钢琴",
    "弦乐",
    "鼓手",
    "发行",
    "演奏",
    "制作",
    "词",
    "曲",
];

fn role_rest_is_credit(rest: &str) -> bool {
    let rest = rest.trim_start();
    let Some(next) = rest.chars().next() else {
        return true;
    };
    next == ':' || next == '：' || next.is_ascii_alphabetic()
}

/// Bilingual or Chinese credit lines, including truncated alignment text
/// such as "词Ly" or "发行人Pub".
fn is_zh_credit_line(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    let upper = text.to_ascii_uppercase();
    for tag in ["OP", "SP", "ISRC"] {
        if let Some(rest) = upper.strip_prefix(tag) {
            let next = rest.chars().next();
            let token = next.is_none_or(|ch| !ch.is_ascii_alphabetic());
            if token && (text.chars().count() <= 16 || text.contains(':') || text.contains('：')) {
                return true;
            }
        }
    }
    ZH_CREDIT_ROLES
        .iter()
        .any(|role| text.strip_prefix(role).is_some_and(role_rest_is_credit))
}

fn is_title_line(text: &str) -> bool {
    let text = text.trim();
    [" - ", " – ", " — "].iter().any(|sep| {
        text.split_once(sep)
            .is_some_and(|(left, right)| !left.trim().is_empty() && !right.trim().is_empty())
    })
}

/// Drop leading title and credit lines, and credit lines anywhere else.
/// Those lines are not sung. Leaving them in takes time from the first lyric
/// and piles the glyphs on top of each other under the staff.
pub fn drop_credit_syllables(syllables: &mut Vec<AlignedSyllable>) {
    if syllables.is_empty() {
        return;
    }
    let mut order = Vec::new();
    let mut lines = std::collections::HashMap::<usize, String>::new();
    for syllable in syllables.iter() {
        if !lines.contains_key(&syllable.line_idx) {
            order.push(syllable.line_idx);
        }
        lines
            .entry(syllable.line_idx)
            .or_default()
            .push_str(syllable.text.trim());
    }
    let mut drop = std::collections::HashSet::new();
    let mut seen_sung = false;
    for line_idx in order {
        let text = lines.get(&line_idx).map(String::as_str).unwrap_or("");
        let credit = is_credit_line(text);
        if credit || (!seen_sung && is_title_line(text)) {
            drop.insert(line_idx);
            continue;
        }
        seen_sung = true;
    }
    if drop.is_empty() {
        return;
    }
    syllables.retain(|syllable| !drop.contains(&syllable.line_idx));
}

/// True when a lyric line is a credit rather than something that is sung.
fn is_credit_line(text: &str) -> bool {
    if is_zh_credit_line(text) {
        return true;
    }
    let lower = text.trim().to_lowercase();
    let head: String = lower
        .chars()
        .take_while(|ch| ch.is_ascii_alphabetic())
        .collect();
    if head.is_empty() || !EN_CREDIT_HEADS.contains(&head.as_str()) {
        return false;
    }
    let mut rest = lower[head.len()..].trim_start();
    if rest.starts_with(':') || rest.starts_with('：') {
        return true;
    }
    loop {
        let trimmed = rest.trim_start();
        if let Some(after) = trimmed.strip_prefix("by") {
            if after.is_empty() || !after.starts_with(|ch: char| ch.is_ascii_alphanumeric()) {
                return true;
            }
        }
        // "Music and Lyrics by ..." keeps adding words before the "by".
        let Some(after_and) = trimmed.strip_prefix("and") else {
            return false;
        };
        let after_and = after_and.trim_start();
        let word: String = after_and
            .chars()
            .take_while(|ch| ch.is_ascii_alphabetic())
            .collect();
        if word.is_empty() {
            return false;
        }
        rest = &after_and[word.len()..];
    }
}

/// True when any kept lyric line is English rather than Chinese.
pub fn lyrics_need_english(path: &Path) -> bool {
    let Ok(text) = read_text_file(path) else {
        return false;
    };
    text.lines().any(|line| {
        let body: String = line
            .chars()
            .filter(|ch| *ch != '\u{feff}')
            .collect::<String>();
        let mut rest = body.as_str();
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else {
                break;
            };
            rest = rest[end + 1..].trim_start();
        }
        if is_credit_line(rest) || is_title_line(rest) {
            return false;
        }
        let has_latin = rest.chars().any(|ch| ch.is_ascii_alphabetic());
        let has_cjk = rest
            .chars()
            .any(|ch| ('\u{3400}'..='\u{9fff}').contains(&ch));
        has_latin && !has_cjk
    })
}

fn find_sofa_model(sofa_dir: &Path) -> Option<PathBuf> {
    let mut dirs = vec![sofa_dir.to_path_buf(), sofa_dir.join("ckpt")];
    if let Some(parent) = sofa_dir.parent() {
        dirs.push(parent.join("SOFA-model"));
    }
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut models = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if is_sofa_model(&path) && !is_english_model(&path) {
                models.push(path);
            } else if path.is_dir() {
                if let Ok(children) = std::fs::read_dir(&path) {
                    models.extend(
                        children
                            .flatten()
                            .map(|child| child.path())
                            .filter(|child| is_sofa_model(child) && !is_english_model(child)),
                    );
                }
            }
        }
        models.sort();
        if let Some(path) = models.into_iter().next() {
            return Some(path);
        }
    }
    None
}

pub struct AlignRequest {
    pub vocals: PathBuf,
    pub lyrics: PathBuf,
    pub out_align: PathBuf,
    pub out_textgrid: PathBuf,
    pub work_dir: PathBuf,
    pub log_path: PathBuf,
    pub time_shift: f64,
    pub settings: AlignSettings,
}

/// The last complete line of a file that grows while it is read (the log of
/// a child process), without reading the whole file again each time.
#[derive(Default)]
struct LogTail {
    read: u64,
    tail: String,
}

impl LogTail {
    /// The last complete line written since the previous call, if any.
    fn poll(&mut self, path: &Path) -> Option<String> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(path).ok()?;
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if len < self.read {
            // Truncated or replaced: start from the beginning.
            self.read = 0;
            self.tail.clear();
        }
        if len == self.read {
            return None;
        }
        file.seek(SeekFrom::Start(self.read)).ok()?;
        let mut chunk = Vec::new();
        file.take(len - self.read).read_to_end(&mut chunk).ok()?;
        self.read += chunk.len() as u64;
        let text = std::mem::take(&mut self.tail) + &String::from_utf8_lossy(&chunk);
        let (complete, tail) = match text.rfind('\n') {
            Some(cut) => (&text[..cut], &text[cut + 1..]),
            None => ("", text.as_str()),
        };
        self.tail = tail.to_string();
        complete
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map(|line| line.trim().to_string())
    }
}

pub struct RunningAlign {
    pub last_line: String,
    pub log_path: PathBuf,
    child: Arc<Mutex<Option<std::process::Child>>>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<PathBuf, String>>,
    finished: Option<Result<PathBuf, String>>,
    completed: bool,
    /// The child's log, read only as it grows. A long alignment writes tens
    /// of megabytes; reading the whole file on every frame made the window
    /// stutter.
    log: LogTail,
}

impl RunningAlign {
    pub fn start(request: AlignRequest) -> Result<Self, String> {
        request.settings.ready()?;
        let script = crate::persist::data_dir().join("sofa_align.py");
        std::fs::write(&script, SOFA_SCRIPT)
            .map_err(|e| format!("write {}: {e}", script.display()))?;
        if let Some(parent) = request.log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let log = std::fs::File::create(&request.log_path)
            .map_err(|e| format!("log {}: {e}", request.log_path.display()))?;
        let log_err = log
            .try_clone()
            .map_err(|e| format!("log {}: {e}", request.log_path.display()))?;
        let mut command = Command::new(request.settings.python());
        command
            .arg(&script)
            .arg("--vocals")
            .arg(&request.vocals)
            .arg("--lyrics")
            .arg(&request.lyrics)
            .arg("--sofa-dir")
            .arg(&request.settings.sofa_dir)
            .arg("--model")
            .arg(&request.settings.model_path)
            .arg("--dictionary")
            .arg(request.settings.dictionary())
            .arg("--english-model")
            .arg(
                english_paths(&request.settings.sofa_dir)
                    .map(|(model, _)| model)
                    .unwrap_or_else(|| english_model_path(&request.settings.sofa_dir)),
            )
            .arg("--english-dictionary")
            .arg(
                english_paths(&request.settings.sofa_dir)
                    .map(|(_, dictionary)| dictionary)
                    .unwrap_or_else(|| english_dictionary_path(&request.settings.sofa_dir)),
            )
            .arg("--out-align")
            .arg(&request.out_align)
            .arg("--out-textgrid")
            .arg(&request.out_textgrid)
            .arg("--work-dir")
            .arg(&request.work_dir)
            .arg("--time-shift")
            .arg(format!("{:.3}", request.time_shift))
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log_err));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let child = command.spawn().map_err(|e| format!("start SOFA: {e}"))?;
        let child = Arc::new(Mutex::new(Some(child)));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let worker_child = child.clone();
        let worker_cancel = cancel.clone();
        let out_align = request.out_align.clone();
        let log_path = request.log_path.clone();
        std::thread::Builder::new()
            .name("hifi-sofa".into())
            .spawn(move || {
                let result = loop {
                    if worker_cancel.load(Ordering::SeqCst) {
                        break Err("cancelled".into());
                    }
                    let status = {
                        let mut guard = worker_child.lock().unwrap();
                        match guard.as_mut() {
                            Some(child) => child.try_wait(),
                            None => break Err("cancelled".into()),
                        }
                    };
                    match status {
                        Ok(Some(status)) if status.success() => {
                            break if out_align.is_file() {
                                Ok(out_align.clone())
                            } else {
                                Err(format!("SOFA finished without {}", out_align.display()))
                            };
                        }
                        Ok(Some(status)) => {
                            let tail = std::fs::read_to_string(&log_path).unwrap_or_default();
                            let tail = tail.lines().rev().take(8).collect::<Vec<_>>();
                            let tail = tail.into_iter().rev().collect::<Vec<_>>().join(" | ");
                            break Err(format!("SOFA failed ({status}): {tail}"));
                        }
                        Ok(None) => std::thread::sleep(Duration::from_millis(200)),
                        Err(err) => break Err(format!("SOFA wait: {err}")),
                    }
                };
                let _ = tx.send(result);
            })
            .map_err(|e| format!("start SOFA thread: {e}"))?;
        Ok(Self {
            last_line: String::new(),
            log_path: request.log_path,
            child,
            cancel,
            rx,
            finished: None,
            completed: false,
            log: LogTail::default(),
        })
    }

    pub fn poll(&mut self) -> Option<Result<PathBuf, String>> {
        if let Some(line) = self.log.poll(&self.log_path) {
            self.last_line = line;
        }
        if self.finished.is_none() {
            if let Ok(result) = self.rx.try_recv() {
                self.finished = Some(result);
            }
        }
        let done = self.finished.take();
        if done.is_some() {
            self.completed = true;
        }
        done
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        let mut guard = self.child.lock().unwrap();
        if let Some(child) = guard.as_mut() {
            crate::separate::kill_tree(child);
        }
    }
}

impl Drop for RunningAlign {
    fn drop(&mut self) {
        if !self.completed {
            self.cancel();
        }
    }
}

const SOFA_FETCH: &str = include_str!("../scripts/fetch_sofa.py");
/// Everything the SOFA installer downloads is run afterwards: the source is
/// Python, and a `.ckpt` model is a pickle, which executes code when loaded.
/// Each download is therefore tied to one exact content by SHA-256, and
/// `fetch_sofa.py` installs nothing that does not match.
///
/// To move to a newer SOFA commit: change the commit in the URL, unpack that
/// archive and run `fetch_sofa.py --kind tree-digest --sofa-dir <unpacked>`
/// for the new digest.
const SOFA_SOURCE_URL: &str =
    "https://github.com/qiuqiao/SOFA/archive/9549c6a86d16019c817eefe4bb8183405da524cc.zip";
/// Digest of the unpacked source tree (GitHub does not promise identical
/// archive bytes for a commit, but the files in it cannot change).
const SOFA_SOURCE_TREE_SHA256: &str =
    "4b7575aadd6d70329d3b7fae6e8d162fb1a7a9553d914510766e24d5ab498590";
const SOFA_MODEL_URL: &str =
    "https://github.com/qiuqiao/SOFA/releases/download/v1.0.1/pretrained_mandarin_singing.zip";
const SOFA_MODEL_SHA256: &str = "63a8c6191fe6bdf29ac40af2955ef96816b8391596d94a4340e0f58dcf47f26e";
const SOFA_ENGLISH_URL: &str =
    "https://github.com/spicytigermeat/LabelMakr/releases/download/tgm_en_v100/tgm_en_v100.zip";
const SOFA_ENGLISH_SHA256: &str =
    "78a928ba737a72a0ad1dca10c7738a7073681df680edde122bea83f9daa8de48";

/// Python packages SOFA inference needs. Every package that holds code has an
/// upper bound, so a future incompatible major release is not picked up
/// silently. These are ranges rather than exact versions because one exact
/// version does not have builds for every Python the user may have.
/// `certifi` is only the list of trusted certificate authorities and is
/// meant to be current.
const SOFA_REQUIREMENTS: &[&str] = &[
    "click>=8,<9",
    "einops>=0.6,<1",
    "h5py>=3.8,<4",
    "librosa>=0.9.2,<0.10",
    "lightning>=2.0,<3",
    "matplotlib>=3.7,<4",
    "numpy>=1.23,<2",
    "PyYAML>=6,<7",
    "tqdm>=4.60,<5",
    "textgrid>=1.5,<2",
    "chardet>=5,<6",
    "numba>=0.57,<1",
    "pandas>=2,<3",
    "pypinyin>=0.49,<1",
    // librosa 0.9 imports `pkg_resources`, which setuptools 81 no longer
    // ships. The app's environment sees the system Python's packages, but a
    // Python without setuptools must get one that still has it.
    "setuptools>=65,<81",
    "certifi",
];
const SOFA_IMPORTS: &str = "import click,einops,h5py,librosa,lightning,matplotlib,numpy,yaml,tqdm,textgrid,chardet,numba,pandas,pypinyin,torch,pkg_resources";

/// True when the chosen Python can import the packages SOFA inference needs.
pub fn deps_ready(python: &Path) -> bool {
    python_code_ok(python, SOFA_IMPORTS) && crate::separate::numpy_torch_ok(python)
}

fn python_code_ok(python: &Path, code: &str) -> bool {
    let mut cmd = crate::separate::hidden(Command::new(python));
    cmd.args(["-c", code])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.status().map(|status| status.success()).unwrap_or(false)
}

fn python_cuda_ok(python: &Path) -> bool {
    python_code_ok(
        python,
        "import torch,sys; sys.exit(0 if torch.cuda.is_available() else 1)",
    )
}

/// One-click installer for SOFA: reuse the app venv, download the code and
/// Mandarin model, and install missing Python packages. CUDA PyTorch is reused
/// when Demucs already installed it.
pub struct SofaInstaller {
    /// 0 = venv, 1 = PyTorch, 2 = packages, 3 = SOFA source, 4 = Mandarin model, 5 = English model.
    pub step: u8,
    pub last_line: String,
    child: Arc<Mutex<Option<std::process::Child>>>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<SofaInstallEvent>,
    done: Option<Result<(), String>>,
    completed: bool,
}

enum SofaInstallEvent {
    Step(u8),
    Line(String),
    Done(Result<(), String>),
}

impl SofaInstaller {
    pub fn poll(&mut self) -> Option<Result<(), String>> {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                SofaInstallEvent::Step(step) => {
                    self.step = step;
                    self.last_line.clear();
                }
                SofaInstallEvent::Line(line) => {
                    if !line.trim().is_empty() {
                        self.last_line = line;
                    }
                }
                SofaInstallEvent::Done(result) => self.done = Some(result),
            }
        }
        let done = self.done.take();
        if done.is_some() {
            self.completed = true;
        }
        done
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        let mut guard = self.child.lock().unwrap();
        if let Some(child) = guard.as_mut() {
            crate::separate::kill_tree(child);
        }
    }
}

impl Drop for SofaInstaller {
    fn drop(&mut self) {
        if !self.completed {
            self.cancel();
        }
    }
}

/// Start the SOFA installer. `gpu` installs CUDA PyTorch only when CUDA is missing.
pub fn install_sofa(gpu: bool) -> Result<SofaInstaller, String> {
    let (tx, rx) = channel();
    let slot: Arc<Mutex<Option<std::process::Child>>> = Arc::new(Mutex::new(None));
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let slot = slot.clone();
        let cancel = cancel.clone();
        std::thread::Builder::new()
            .name("hifi-sofa-install".into())
            .spawn(move || {
                let result = install_sofa_steps(gpu, &slot, &cancel, &tx);
                let _ = tx.send(SofaInstallEvent::Done(result));
            })
            .map_err(|e| format!("spawn SOFA installer: {e}"))?;
    }
    Ok(SofaInstaller {
        step: 0,
        last_line: String::new(),
        child: slot,
        cancel,
        rx,
        done: None,
        completed: false,
    })
}

fn install_sofa_steps(
    gpu: bool,
    slot: &Arc<Mutex<Option<std::process::Child>>>,
    cancel: &Arc<AtomicBool>,
    tx: &Sender<SofaInstallEvent>,
) -> Result<(), String> {
    let data = crate::persist::data_dir();
    let venv = data.join("venv");
    let sofa_dir = data.join("SOFA");
    let work = data.join("sofa-install");
    std::fs::create_dir_all(&data).map_err(|e| format!("create {}: {e}", data.display()))?;
    std::fs::create_dir_all(&work).map_err(|e| format!("create {}: {e}", work.display()))?;

    let _ = tx.send(SofaInstallEvent::Step(0));
    let py = crate::separate::ensure_venv(&venv, slot, cancel, tx, SofaInstallEvent::Line)?;

    let _ = tx.send(SofaInstallEvent::Step(1));
    // PyTorch before the other packages: lightning and Demucs pull in the
    // newest one when it is missing, and the alignment cannot use it.
    let has_torch = crate::separate::torch_usable(&py);
    let has_cuda = has_torch && python_cuda_ok(&py);
    if !has_torch || (gpu && !has_cuda) {
        crate::separate::install_torch(&py, gpu, slot, cancel, tx, SofaInstallEvent::Line)
            .map_err(|e| format!("PyTorch: {e}"))?;
    }
    if has_cuda && gpu {
        let _ = tx.send(SofaInstallEvent::Line(
            "CUDA PyTorch already available; skip GPU download".into(),
        ));
    }
    let _ = tx.send(SofaInstallEvent::Step(2));
    if !deps_ready(&py) {
        let mut cmd = crate::separate::hidden(Command::new(&py));
        cmd.args(["-m", "pip", "install", "--disable-pip-version-check"])
            .args(SOFA_REQUIREMENTS);
        crate::separate::run_child(cmd, slot, cancel, tx, SofaInstallEvent::Line)?;
    } else {
        let _ = tx.send(SofaInstallEvent::Line(
            "SOFA packages already installed".into(),
        ));
    }
    crate::separate::ensure_numpy(&py, slot, cancel, tx, SofaInstallEvent::Line)?;

    let script = data.join("fetch_sofa.py");
    std::fs::write(&script, SOFA_FETCH).map_err(|e| format!("write {}: {e}", script.display()))?;

    let _ = tx.send(SofaInstallEvent::Step(3));
    let mut cmd = crate::separate::hidden(Command::new(&py));
    cmd.arg(&script)
        .args(["--kind", "source", "--url", SOFA_SOURCE_URL])
        .args(["--sha256", SOFA_SOURCE_TREE_SHA256, "--sofa-dir"])
        .arg(&sofa_dir)
        .arg("--work-dir")
        .arg(&work);
    crate::separate::run_child(cmd, slot, cancel, tx, SofaInstallEvent::Line)?;

    let _ = tx.send(SofaInstallEvent::Step(4));
    let mut cmd = crate::separate::hidden(Command::new(&py));
    cmd.arg(&script)
        .args(["--kind", "model", "--url", SOFA_MODEL_URL])
        .args(["--sha256", SOFA_MODEL_SHA256, "--sofa-dir"])
        .arg(&sofa_dir)
        .arg("--work-dir")
        .arg(&work);
    crate::separate::run_child(cmd, slot, cancel, tx, SofaInstallEvent::Line)?;

    let _ = tx.send(SofaInstallEvent::Step(5));
    let mut cmd = crate::separate::hidden(Command::new(&py));
    cmd.arg(&script)
        .args(["--kind", "english", "--url", SOFA_ENGLISH_URL])
        .args(["--sha256", SOFA_ENGLISH_SHA256, "--sofa-dir"])
        .arg(&sofa_dir)
        .arg("--work-dir")
        .arg(&work);
    crate::separate::run_child(cmd, slot, cancel, tx, SofaInstallEvent::Line)?;

    let mut settings = AlignSettings::default();
    settings.discover();
    settings.ready()?;
    if !english_ready(&sofa_dir) {
        return Err("English SOFA model is still missing after install".into());
    }
    if !deps_ready(&settings.python()) {
        return Err("SOFA Python packages are still missing after install".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
File type = "ooTextFile"
Object class = "TextGrid"
xmin = 0
xmax = 2
tiers? <exists>
size = 2
item []:
    item [1]:
        class = "IntervalTier"
        name = "PY"
        xmin = 0
        xmax = 2
        intervals: size = 3
        intervals [1]:
            xmin = 0
            xmax = 0.4
            text = ""
        intervals [2]:
            xmin = 0.4
            xmax = 1.1
            text = "xiao3"
        intervals [3]:
            xmin = 1.1
            xmax = 2
            text = "cheng2"
    item [2]:
        class = "IntervalTier"
        name = "WD"
        xmin = 0
        xmax = 2
        intervals: size = 3
        intervals [1]:
            xmin = 0
            xmax = 0.4
            text = ""
        intervals [2]:
            xmin = 0.4
            xmax = 1.1
            text = "小"
        intervals [3]:
            xmin = 1.1
            xmax = 2
            text = "城"
"#;

    fn is_sha256(text: &str) -> bool {
        text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
    }

    #[test]
    fn every_sofa_download_is_tied_to_one_content() {
        for digest in [
            SOFA_SOURCE_TREE_SHA256,
            SOFA_MODEL_SHA256,
            SOFA_ENGLISH_SHA256,
        ] {
            assert!(is_sha256(digest), "not a SHA-256: {digest}");
        }
        // A branch name would follow whatever is pushed next; a commit cannot move.
        let commit = SOFA_SOURCE_URL
            .rsplit('/')
            .next()
            .and_then(|name| name.strip_suffix(".zip"))
            .unwrap();
        assert!(
            commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()),
            "source URL is not a commit: {SOFA_SOURCE_URL}"
        );
        for url in [SOFA_MODEL_URL, SOFA_ENGLISH_URL] {
            assert!(url.contains("/releases/download/"), "{url}");
        }
    }

    #[test]
    fn python_packages_have_an_upper_bound() {
        let all = SOFA_REQUIREMENTS
            .iter()
            .chain(crate::separate::TORCH_REQUIREMENTS)
            .chain(std::iter::once(&crate::separate::DEMUCS_REQUIREMENT));
        for requirement in all {
            if *requirement == "certifi" {
                continue;
            }
            assert!(requirement.contains('<'), "no upper bound: {requirement}");
        }
        // torchaudio 2.9 cannot read the wav files SOFA gives it.
        for requirement in crate::separate::TORCH_REQUIREMENTS {
            assert!(requirement.ends_with("<2.9"), "{requirement}");
        }
        assert!(crate::separate::NUMPY_REQUIREMENT.contains("<2"));
    }

    #[test]
    fn mac_alignment_forces_sofa_onto_cpu() {
        assert!(SOFA_SCRIPT.contains("MAC_CPU_LAUNCHER"));
        assert!(SOFA_SCRIPT.contains("sys.platform == \"darwin\""));
        assert!(SOFA_SCRIPT.contains("accelerator"));
        assert!(SOFA_SCRIPT.contains("Placeholder storage has not been allocated on MPS device"));
    }

    #[test]
    fn the_log_is_read_only_as_it_grows() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("hifi-logtail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("align.log");
        let mut file = std::fs::File::create(&path).unwrap();
        let mut tail = LogTail::default();
        assert_eq!(tail.poll(&path), None, "empty file");

        // A half-written line is not reported until it ends.
        file.write_all(b"zh line000 0.000-1.000 xiao").unwrap();
        file.flush().unwrap();
        assert_eq!(tail.poll(&path), None);
        writeln!(file, " cheng").unwrap();
        file.flush().unwrap();
        assert_eq!(
            tail.poll(&path).as_deref(),
            Some("zh line000 0.000-1.000 xiao cheng")
        );

        // Several lines at once: the last one wins.
        file.write_all(b"Predicting 1/8\r\nPredicting 8/8\r\n")
            .unwrap();
        file.flush().unwrap();
        assert_eq!(tail.poll(&path).as_deref(), Some("Predicting 8/8"));
        assert_eq!(tail.poll(&path), None, "nothing new");

        // A log that is rewritten from the start is read again.
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(file, "wrote 44 syllables").unwrap();
        file.flush().unwrap();
        assert_eq!(tail.poll(&path).as_deref(), Some("wrote 44 syllables"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Runs the real `fetch_sofa.py` against local archives: a download that
    /// does not match its digest must leave nothing behind, a matching one
    /// must install.
    #[test]
    fn the_fetch_script_installs_only_what_matches_its_digest() {
        let Ok(python) = crate::separate::system_python() else {
            eprintln!("skipped: Python not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("hifi-fetch-sofa-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let script = dir.join("fetch_sofa.py");
        let tree = dir.join("pack").join("SOFA-test");
        std::fs::create_dir_all(tree.join("dictionary")).unwrap();
        std::fs::write(&script, SOFA_FETCH).unwrap();
        std::fs::write(tree.join("infer.py"), "print('infer')\n").unwrap();
        std::fs::write(
            tree.join("dictionary").join("opencpop-extension.txt"),
            "a\ta\n",
        )
        .unwrap();
        let model_tree = dir.join("pack").join("pretrained");
        std::fs::create_dir_all(&model_tree).unwrap();
        std::fs::write(model_tree.join("m.ckpt"), b"not really a model").unwrap();

        let run = |args: &[&std::ffi::OsStr]| {
            let out = Command::new(&python).args(args).output().unwrap();
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).trim().to_string(),
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            )
        };
        let os = |text: &str| std::ffi::OsString::from(text);
        let zip = |name: &str, what: &Path| {
            let path = dir.join(name);
            let (ok, _, err) = run(&[
                &os("-m"),
                &os("zipfile"),
                &os("-c"),
                path.as_os_str(),
                what.as_os_str(),
            ]);
            assert!(ok, "zip: {err}");
            path
        };
        let url =
            |path: &Path| format!("file:///{}", path.display().to_string().replace('\\', "/"));
        let source_zip = zip("source.zip", &tree);
        let model_zip = zip("model.zip", &model_tree);

        let (ok, tree_digest, err) = run(&[
            script.as_os_str(),
            &os("--kind"),
            &os("tree-digest"),
            &os("--sofa-dir"),
            tree.as_os_str(),
        ]);
        assert!(
            ok && is_sha256(&tree_digest),
            "tree digest: {tree_digest} {err}"
        );
        let (ok, model_digest, err) = run(&[
            &os("-c"),
            &os("import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],'rb').read()).hexdigest())"),
            model_zip.as_os_str(),
        ]);
        assert!(
            ok && is_sha256(&model_digest),
            "zip digest: {model_digest} {err}"
        );

        let sofa = dir.join("SOFA");
        let work = dir.join("work");
        let install = |kind: &str, archive: &Path, digest: &str| {
            run(&[
                script.as_os_str(),
                &os("--kind"),
                &os(kind),
                &os("--url"),
                &os(&url(archive)),
                &os("--sha256"),
                &os(digest),
                &os("--sofa-dir"),
                sofa.as_os_str(),
                &os("--work-dir"),
                work.as_os_str(),
            ])
        };
        let leftovers = || {
            std::fs::read_dir(&work)
                .map(|entries| entries.flatten().map(|e| e.file_name()).collect::<Vec<_>>())
                .unwrap_or_default()
        };

        let wrong = "0".repeat(64);
        let (ok, _, err) = install("source", &source_zip, &wrong);
        assert!(!ok && err.contains("nothing was installed"), "{err}");
        assert!(!sofa.exists(), "source installed despite a wrong digest");
        assert!(leftovers().is_empty(), "left behind: {:?}", leftovers());

        let (ok, _, err) = install("model", &model_zip, &wrong);
        assert!(!ok && err.contains("nothing was installed"), "{err}");
        assert!(!sofa.exists(), "model installed despite a wrong digest");
        assert!(leftovers().is_empty(), "left behind: {:?}", leftovers());

        let (ok, _, err) = install("source", &source_zip, &tree_digest);
        assert!(ok, "{err}");
        assert!(sofa.join("infer.py").is_file());
        let (ok, _, err) = install("model", &model_zip, &model_digest);
        assert!(ok, "{err}");
        assert!(sofa
            .join("ckpt")
            .join("pretrained")
            .join("m.ckpt")
            .is_file());
        assert!(leftovers().is_empty(), "left behind: {:?}", leftovers());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_textgrid_reads_words_and_pinyin() {
        let align = parse_textgrid(SAMPLE).unwrap();
        assert_eq!(align.syllables.len(), 2);
        assert_eq!(align.syllables[0].text, "小");
        assert_eq!(align.syllables[0].pinyin, "xiao");
        assert_eq!(align.syllables[0].tone, Some(3));
        assert_eq!(align.syllables[1].text, "城");
        assert_eq!(align.syllables[1].tone, Some(2));
    }

    #[test]
    fn english_lyric_lines_are_detected() {
        let dir = std::env::temp_dir().join("chifi-english-lyrics-test.lrc");
        std::fs::write(
            &dir,
            "[00:13.39]When I find myself\n[00:17.35]Mother Mary comes to me\n",
        )
        .unwrap();
        assert!(lyrics_need_english(&dir));
        std::fs::write(&dir, "[00:21.89]好花不常开\n").unwrap();
        assert!(!lyrics_need_english(&dir));
        let _ = std::fs::remove_file(&dir);
    }

    #[test]
    fn english_words_are_wider_than_one_chinese_character() {
        assert!(lyric_label_width("myself", 11.0) > lyric_label_width("好", 11.0));
    }

    #[test]
    fn credit_lines_match_the_align_script() {
        for text in [
            "Written by John Lennon",
            "Singer: Adele",
            "Music and Lyrics by Mel Torme and Robert Wells",
            "Produced by George Martin",
            "Vocals: Adele",
        ] {
            assert!(is_credit_line(text), "{text} should be a credit");
        }
        for text in [
            "Written in the stars",
            "Music sounds better with you",
            "Music and you",
            "Music~~~",
        ] {
            assert!(!is_credit_line(text), "{text} should be sung");
        }
        for text in [
            "词Lyrics by：刀郎",
            "曲Composed by：刀郎",
            "编曲Music Arranged by：刀郎",
            "制作人Producer：刀郎",
            "制作统筹Musical Co-ordination：张旖旎Judy",
            "录音Recorded by：刀郎",
            "混音Mixed by：刀郎",
            "母带Mastered by：刀郎",
            "唢呐Suona：郑福兵",
            "电贝斯Bass：李军",
            "合声Backing Vocal：刀郎",
            "录音室Recording Studio：Soundquake Studio",
            "OP：刀郎",
            "SP：旭润音乐",
            "发行人Publisher：赵旭",
            "作词：刀郎",
            "词Ly",
            "发行人Pub",
            "OP刀",
            "SP旭润",
        ] {
            assert!(is_credit_line(text), "{text} should be a credit");
        }
        for text in ["罗刹国向东两万六千里", "曲终人散", "词不达意", "合声响起"]
        {
            assert!(!is_credit_line(text), "{text} should be sung");
        }
    }

    #[test]
    fn leading_credits_are_dropped_before_the_first_lyric() {
        let mut syllables = vec![
            AlignedSyllable {
                line_idx: 0,
                text: "词Ly".into(),
                start_secs: 0.63,
                end_secs: 1.77,
                ..AlignedSyllable::default()
            },
            AlignedSyllable {
                line_idx: 1,
                text: "发行人Pub".into(),
                start_secs: 14.29,
                end_secs: 14.67,
                ..AlignedSyllable::default()
            },
            AlignedSyllable {
                line_idx: 2,
                text: "罗".into(),
                start_secs: 14.67,
                end_secs: 15.10,
                ..AlignedSyllable::default()
            },
            AlignedSyllable {
                line_idx: 2,
                text: "刹".into(),
                start_secs: 15.10,
                end_secs: 15.40,
                ..AlignedSyllable::default()
            },
        ];
        drop_credit_syllables(&mut syllables);
        let kept: String = syllables
            .iter()
            .map(|syllable| syllable.text.as_str())
            .collect();
        assert_eq!(kept, "罗刹");
        assert_eq!(syllables[0].start_secs, 14.67);
    }

    #[test]
    fn english_credit_does_not_ask_for_the_english_model() {
        let path = std::env::temp_dir().join("chifi-credit-english-test.lrc");
        std::fs::write(
            &path,
            "[00:01.00]好花不常开\n[00:04.00]Written by John Lennon\n",
        )
        .unwrap();
        assert!(!lyrics_need_english(&path));
        std::fs::write(
            &path,
            "[00:01.00]好花不常开\n[00:04.00]Written in the stars\n",
        )
        .unwrap();
        assert!(lyrics_need_english(&path));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn collapsed_syllable_is_separated_from_the_next_character() {
        let mut syllables = vec![
            AlignedSyllable {
                text: "喝".into(),
                start_secs: 53.15,
                end_secs: 53.165,
                ..AlignedSyllable::default()
            },
            AlignedSyllable {
                text: "完".into(),
                start_secs: 53.165,
                end_secs: 53.867,
                ..AlignedSyllable::default()
            },
        ];
        repair_collapsed_syllables(&mut syllables);
        assert!(syllables[0].end_secs - syllables[0].start_secs >= 0.12);
        assert!(syllables[1].start_secs - syllables[0].start_secs >= 0.12);
        assert!((syllables[1].end_secs - 53.867).abs() < 1e-9);
        assert!(syllables[1].end_secs > syllables[1].start_secs);
    }

    #[test]
    fn phones_only_textgrid_is_rejected() {
        let text = SAMPLE
            .replace("name = \"WD\"", "name = \"phones\"")
            .replace("text = \"小\"", "text = \"x\"")
            .replace("text = \"城\"", "text = \"ch\"")
            .replace("name = \"PY\"", "name = \"tone\"");
        let err = parse_textgrid(&text).unwrap_err();
        assert!(err.contains("words"));
    }

    #[test]
    fn xiaocheng_stem_cache_holds_the_textgrid() {
        let audio = Path::new(
            r"Z:\无损音乐\华语\邓丽君\邓丽君极品之选2(环球SACD天碟) dsf\01 - 小城故事.dff",
        );
        if !audio.is_file() {
            return;
        }
        let dir = crate::separate::cache_dir(audio);
        let found = find_align_source(audio, None, Some(&dir));
        assert!(
            found.as_ref().is_some_and(|path| path.is_file()),
            "expected TextGrid in {}",
            dir.display()
        );
    }

    #[test]
    fn xiaocheng_textgrid_reads_opening_line() {
        let path = Path::new(
            r"C:\Users\edwar\AppData\Roaming\HiFiPlayer\stems\01 - 小城故事-98489edc\vocals.TextGrid",
        );
        if !path.is_file() {
            return;
        }
        let text = read_text_file(path).unwrap();
        let align = parse_textgrid(&text).unwrap();
        assert!(align.syllables.len() >= 5);
        assert_eq!(align.syllables[0].text, "小");
        assert_eq!(align.syllables[0].pinyin, "xiao");
        assert_eq!(align.syllables[0].tone, Some(3));
        assert_eq!(align.syllables[1].text, "城");
        assert_eq!(align.syllables[4].text, "多");
        assert_eq!(align.syllables[0].line_idx, align.syllables[4].line_idx);
    }

    #[test]
    fn short_textgrid_reads_syllables() {
        let text = "File type = \"ooTextFile\"\nObject class = \"TextGrid\"\n\n0\n1\n<exists>\n1\n\"IntervalTier\"\n\"words\"\n0\n1\n1\n0.2\n0.8\n\"ni3\"\n";
        let align = parse_textgrid(text).unwrap();
        assert_eq!(align.syllables.len(), 1);
        assert_eq!(align.syllables[0].pinyin, "ni");
        assert_eq!(align.syllables[0].tone, Some(3));
    }
}
