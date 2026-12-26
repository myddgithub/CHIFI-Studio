//! LRC lyrics: local sidecar text, parsed into timed lines.

#[derive(Clone, Debug, serde::Serialize)]
pub struct LyricLine {
    pub time: f64,
    pub text: String,
}

pub fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let mut rest = raw;
        let mut times = Vec::new();
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else { break };
            let tag = &rest[1..end];
            if let Some(time) = parse_stamp(tag) {
                times.push(time);
            }
            rest = rest[end + 1..].trim_start();
        }
        let text = strip_word_tags(rest);
        if text.is_empty() || times.is_empty() {
            continue;
        }
        for time in times {
            lines.push(LyricLine {
                time,
                text: text.clone(),
            });
        }
    }
    lines.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
    lines
}

fn parse_stamp(tag: &str) -> Option<f64> {
    let (min, rest) = tag.split_once(':')?;
    let minutes: f64 = min.parse().ok()?;
    let seconds: f64 = rest.parse().ok()?;
    Some(minutes * 60.0 + seconds)
}

fn strip_word_tags(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            for n in chars.by_ref() {
                if n == '>' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out.trim().to_string()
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
    }
}
