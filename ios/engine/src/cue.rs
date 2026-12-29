//! Minimal CUE sheet reader: one audio image split into tracks.

#[derive(Clone, Debug, serde::Serialize)]
pub struct CueTrack {
    pub number: u32,
    pub title: String,
    pub performer: String,
    pub audio: String,
    pub start_secs: f64,
    pub end_secs: Option<f64>,
}

pub fn parse_cue(text: &str) -> Vec<CueTrack> {
    let mut tracks = Vec::new();
    let mut audio = String::new();
    let mut current: Option<CueTrack> = None;
    for raw in text.lines() {
        let line = raw.trim();
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("FILE ") {
            audio = cue_file_name(line);
        } else if upper.starts_with("TRACK ") {
            if let Some(track) = current.take() {
                tracks.push(track);
            }
            let number = line
                .split_whitespace()
                .nth(1)
                .and_then(|n| n.parse().ok())
                .unwrap_or(tracks.len() as u32 + 1);
            current = Some(CueTrack {
                number,
                title: String::new(),
                performer: String::new(),
                audio: audio.clone(),
                start_secs: 0.0,
                end_secs: None,
            });
        } else if let Some(track) = current.as_mut() {
            if upper.starts_with("TITLE ") {
                track.title = unquote(line[6..].trim());
            } else if upper.starts_with("PERFORMER ") {
                track.performer = unquote(line[10..].trim());
            } else if upper.starts_with("INDEX 01 ") {
                track.start_secs = cue_time(line.split_whitespace().nth(2).unwrap_or(""));
            }
        }
    }
    if let Some(track) = current.take() {
        tracks.push(track);
    }
    for i in 0..tracks.len() {
        let end = tracks.get(i + 1).map(|t| t.start_secs);
        tracks[i].end_secs = end;
    }
    tracks
}

fn cue_file_name(line: &str) -> String {
    let rest = line[5..].trim();
    if let Some(start) = rest.find('"') {
        let rest = &rest[start + 1..];
        if let Some(end) = rest.find('"') {
            return rest[..end].to_string();
        }
    }
    rest.split_whitespace().next().unwrap_or("").to_string()
}

fn unquote(text: &str) -> String {
    text.trim().trim_matches('"').to_string()
}

fn cue_time(stamp: &str) -> f64 {
    let mut parts = stamp.split(':');
    let m: f64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let s: f64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let f: f64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    m * 60.0 + s + f / 75.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_two_tracks() {
        let sheet = parse_cue(
            "FILE \"album.flac\" WAVE\nTRACK 01 AUDIO\nTITLE \"One\"\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nTITLE \"Two\"\nINDEX 01 03:00:00\n",
        );
        assert_eq!(sheet.len(), 2);
        assert_eq!(sheet[0].title, "One");
        assert!((sheet[1].start_secs - 180.0).abs() < 0.01);
        assert_eq!(sheet[0].end_secs, Some(180.0));
    }

    #[test]
    fn christmas_song_cue_names_the_iso_wv() {
        let text = "FILE \"Nat King Cole - 1962 - The Christmas Song (Audio Fidelity AFZ 225) [2.0] (SACD[PS3] - 24bit-88.2kHz).Iso.wv\" WAVE\nTRACK 01 AUDIO\nTITLE \"The Christmas Song (Merry Christmas To You)\"\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nTITLE \"Deck The Halls\"\nINDEX 01 03:12:60\n";
        let sheet = parse_cue(text);
        assert_eq!(sheet.len(), 2);
        assert!(sheet[0].audio.ends_with(".Iso.wv"));
        assert!((sheet[1].start_secs - (3.0 * 60.0 + 12.0 + 60.0 / 75.0)).abs() < 0.001);
    }
}
