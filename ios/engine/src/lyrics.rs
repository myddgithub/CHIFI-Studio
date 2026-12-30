//! LRC lyrics: local sidecar text, parsed into timed lines.
//!
//! Word timestamps (`<mm:ss.xx>` and inline `[mm:ss.xx]`) are kept for
//! karaoke highlight and stripped from every displayed string.

#[derive(Clone, Debug, serde::Serialize)]
pub struct LyricWord {
    pub time: f64,
    pub text: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct LyricLine {
    pub time: f64,
    pub text: String,
    #[serde(default)]
    pub words: Vec<LyricWord>,
}

pub fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let line = strip_lyric_marks(raw);
        if line.is_empty() {
            continue;
        }
        let mut rest = line;
        let mut times = Vec::new();
        let mut metadata = false;
        if line.starts_with('[') {
            while rest.starts_with('[') {
                let Some(end) = rest.find(']') else { break };
                let tag = &rest[1..end];
                rest = strip_lyric_marks(&rest[end + 1..]);
                if let Some(time) = parse_stamp(tag) {
                    times.push(time);
                } else {
                    metadata = true;
                }
            }
            if times.is_empty() && metadata && rest.trim().is_empty() {
                continue;
            }
        }
        if !times.is_empty() {
            let base = times[0];
            let (clean, words) = split_enhanced_words(rest, base);
            if clean.is_empty() && words.is_empty() {
                continue;
            }
            for time in times {
                let mut shifted = words.clone();
                if !shifted.is_empty() && (time - base).abs() > 0.001 {
                    let delta = time - base;
                    for word in &mut shifted {
                        word.time += delta;
                    }
                }
                lines.push(LyricLine {
                    time,
                    text: clean.clone(),
                    words: shifted,
                });
            }
            continue;
        }
        let (clean, words) = split_enhanced_words(rest, 0.0);
        if clean.is_empty() && words.is_empty() {
            continue;
        }
        if !words.is_empty() {
            lines.push(LyricLine {
                time: words[0].time,
                text: clean,
                words,
            });
        }
    }
    lines.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    lines
}

pub fn active_word_index(line: &LyricLine, pos: f64) -> Option<usize> {
    if line.words.is_empty() {
        return None;
    }
    let mut best = 0usize;
    for (i, word) in line.words.iter().enumerate() {
        if word.time <= pos + 0.02 {
            best = i;
        } else {
            break;
        }
    }
    Some(best)
}

fn parse_stamp(tag: &str) -> Option<f64> {
    let tag = tag.trim();
    if tag.is_empty() || tag.chars().any(|c| c.is_alphabetic()) {
        return None;
    }
    let (min, rest) = tag.split_once(':')?;
    if let Some((sec, frac)) = rest.split_once(':') {
        let minutes: f64 = min.parse().ok()?;
        let seconds: f64 = sec.parse().ok()?;
        let centi: f64 = frac.parse().ok()?;
        return Some(minutes * 60.0 + seconds + centi / 100.0);
    }
    let minutes: f64 = min.parse().ok()?;
    let seconds: f64 = rest.parse().ok()?;
    Some(minutes * 60.0 + seconds)
}

fn split_enhanced_words(body: &str, fallback_line_time: f64) -> (String, Vec<LyricWord>) {
    let body = body.trim();
    if body.is_empty() {
        return (String::new(), Vec::new());
    }
    if !body.contains('<') && !body.contains('[') {
        return (strip_residual_tags(body), Vec::new());
    }

    let bytes = body.as_bytes();
    let mut i = 0usize;
    let mut words: Vec<LyricWord> = Vec::new();
    let mut clean = String::new();
    let mut current_time = fallback_line_time;
    let mut has_word_times = false;

    while i < bytes.len() {
        let c = bytes[i];
        if c == b'<' || c == b'[' {
            let close = if c == b'<' { b'>' } else { b']' };
            if let Some(rel) = body[i + 1..].find(close as char) {
                let tag = &body[i + 1..i + 1 + rel];
                let next = i + 2 + rel;
                if parse_stamp(tag).is_some() {
                    current_time = parse_stamp(tag).unwrap_or(current_time);
                    has_word_times = true;
                    i = next;
                    continue;
                }
            }
        }
        let start = i;
        i += 1;
        while i < bytes.len() {
            let c2 = bytes[i];
            if c2 == b'<' || c2 == b'[' {
                let close = if c2 == b'<' { b'>' } else { b']' };
                if let Some(rel) = body[i + 1..].find(close as char) {
                    let tag = &body[i + 1..i + 1 + rel];
                    if parse_stamp(tag).is_some() {
                        break;
                    }
                }
            }
            i += 1;
        }
        let raw_piece = &body[start..i];
        let piece = raw_piece.trim();
        if !piece.is_empty() {
            let source_space = raw_piece.chars().next().is_some_and(char::is_whitespace)
                || clean.chars().last().is_some_and(char::is_whitespace);
            if !clean.is_empty() && (source_space || needs_space_between(&clean, piece)) {
                if !clean.ends_with(|c: char| c.is_whitespace()) {
                    clean.push(' ');
                }
                if let Some(prev) = words.last_mut() {
                    if !prev.text.ends_with(|c: char| c.is_whitespace()) {
                        prev.text.push(' ');
                    }
                }
            }
            clean.push_str(piece);
            let mut word_text = piece.to_string();
            if raw_piece.chars().last().is_some_and(char::is_whitespace) {
                word_text.push(' ');
                clean.push(' ');
            }
            words.push(LyricWord {
                time: current_time,
                text: word_text,
            });
        }
    }

    let clean = strip_residual_tags(clean.trim());
    if !has_word_times {
        return (clean, Vec::new());
    }
    words.retain(|w| !w.text.trim().is_empty());
    (clean, words)
}

fn strip_residual_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'<' || c == b'[' {
            let close = if c == b'<' { b'>' } else { b']' };
            if let Some(rel) = s[i + 1..].find(close as char) {
                let tag = &s[i + 1..i + 1 + rel];
                if parse_stamp(tag).is_some() {
                    i += 2 + rel;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_latin_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '\'' | '\u{2019}' | '-')
}

fn needs_space_between(left: &str, right: &str) -> bool {
    let Some(lc) = left.chars().rev().find(|c| !c.is_whitespace()) else {
        return false;
    };
    let Some(rc) = right.chars().find(|c| !c.is_whitespace()) else {
        return false;
    };
    is_latin_word_char(lc) && is_latin_word_char(rc)
}

fn strip_lyric_marks(text: &str) -> &str {
    text.trim_matches(|ch: char| {
        ch.is_whitespace()
            || matches!(
                ch,
                '\u{feff}' | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}'
            )
    })
}

pub fn sidecar_names(file_name: &str, track_id: &str) -> Vec<String> {
    let stem = file_name
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(file_name);
    let mut names = vec![format!("{stem}.lrc"), format!("{stem}.LRC")];
    if let Some((area, number)) = track_id.split_once('/') {
        let area_no = if area == "multichannel" { 2 } else { 1 };
        if let Ok(n) = number.parse::<u32>() {
            names.insert(0, format!("{stem}.SACD{area_no}.{n:02}.lrc"));
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_timed_lines() {
        let lines = parse_lrc("[00:01.50]hello\n[00:03.00]world\n");
        assert_eq!(lines.len(), 2);
        assert!((lines[0].time - 1.5).abs() < 0.001);
        assert_eq!(lines[1].text, "world");
        assert!(lines[0].words.is_empty());
    }

    #[test]
    fn strips_enhanced_angle_word_tags() {
        let lines = parse_lrc("[00:10.00]<00:10.00>你<00:10.40>好<00:10.80>吗\n");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "你好吗");
        assert!(!lines[0].text.contains('<'));
        assert_eq!(lines[0].words.len(), 3);
        assert!((lines[0].words[1].time - 10.40).abs() < 0.001);
        assert_eq!(active_word_index(&lines[0], 10.50), Some(1));
    }

    #[test]
    fn strips_inline_bracket_word_tags() {
        let lines = parse_lrc("[00:01.00]Hello[00:01.50]World\n");
        assert_eq!(lines[0].text, "Hello World");
        assert!(!lines[0].text.contains('['));
        assert!(lines[0].words.len() >= 2);
        assert_eq!(lines[0].words[0].text.trim(), "Hello");
        assert_eq!(lines[0].words[1].text.trim(), "World");
    }

    #[test]
    fn keeps_spaces_when_source_already_has_them() {
        let lines = parse_lrc("[00:02.00]<00:02.00>Hello <00:02.50>World\n");
        assert_eq!(lines[0].text, "Hello World");
        assert_eq!(lines[0].words.len(), 2);
    }

    #[test]
    fn keeps_spaces_beside_punctuation_and_cjk() {
        let punct = parse_lrc("[00:02.00]<00:02.00>Hello, <00:02.50>world!\n");
        assert_eq!(punct[0].text, "Hello, world!");
        let cjk = parse_lrc("[00:03.00]<00:03.00>你好 <00:03.40>世界\n");
        assert_eq!(cjk[0].text, "你好 世界");
    }

    #[test]
    fn metadata_prefix_keeps_enhanced_body() {
        let lines = parse_lrc("[ar:某人]<00:01.00>你<00:01.40>好\n");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "你好");
        assert_eq!(lines[0].words.len(), 2);
    }

    #[test]
    fn metadata_and_plain_lines_stay_out_of_display() {
        let lines = parse_lrc("[ti:晴天]\n[ar:周杰伦]\n[00:29.26]故事的小黄花\n");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "故事的小黄花");
    }

    #[test]
    fn centisecond_colon_stamps_are_parsed() {
        let lines = parse_lrc("[00:01:50]hello\n");
        assert_eq!(lines.len(), 1);
        assert!((lines[0].time - 1.5).abs() < 0.001);
        assert_eq!(lines[0].text, "hello");
    }
}
