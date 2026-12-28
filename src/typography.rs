//! Page and font preferences: one proportional interface size, plus line
//! spacing and a typeface for each reading area.
//!
//! Defaults reproduce the previous look: small interface text, medium line
//! spacing for the library, playlist and lyrics, and a slightly looser album
//! information panel (like the web player's album introduction).

use serde::{Deserialize, Serialize};

/// Interface size. The steps follow the web player's UI sizes
/// (15 / 17 / 20 / 23 px); small is the original desktop size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UiFontSize {
    #[default]
    Small,
    Medium,
    Large,
    XLarge,
}

impl UiFontSize {
    pub const ALL: [Self; 4] = [Self::Small, Self::Medium, Self::Large, Self::XLarge];

    pub fn scale(self) -> f32 {
        match self {
            Self::Small => 1.0,
            Self::Medium => 17.0 / 15.0,
            Self::Large => 20.0 / 15.0,
            Self::XLarge => 23.0 / 15.0,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Small => "ui_size_small",
            Self::Medium => "ui_size_medium",
            Self::Large => "ui_size_large",
            Self::XLarge => "ui_size_xlarge",
        }
    }
}

/// Line spacing for the reading areas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineSpacing {
    Compact,
    #[default]
    Medium,
    Relaxed,
}

impl LineSpacing {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Medium, Self::Relaxed];

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Compact => "spacing_compact",
            Self::Medium => "spacing_medium",
            Self::Relaxed => "spacing_relaxed",
        }
    }

    /// Row height factor for the playlist and the favorites list. Medium is
    /// the height those lists have always used.
    pub fn row_factor(self) -> f32 {
        match self {
            Self::Compact => 0.78,
            Self::Medium => 1.0,
            Self::Relaxed => 1.32,
        }
    }

    /// Vertical gap between folder-tree rows in the library. Medium is the
    /// previous default spacing.
    pub fn library_gap(self) -> f32 {
        match self {
            Self::Compact => 2.0,
            Self::Medium => 5.0,
            Self::Relaxed => 10.0,
        }
    }

    /// Vertical gap between lyric lines. Medium is the previous spacing.
    pub fn lyrics_gap(self) -> f32 {
        match self {
            Self::Compact => 1.0,
            Self::Medium => 5.0,
            Self::Relaxed => 12.0,
        }
    }

    /// Explicit line height for album information. `Medium` is the spacing
    /// the album information panel had before this setting existed; both
    /// other steps sit around that reference.
    pub fn album_line_height(self, size: f32) -> Option<f32> {
        match self {
            Self::Compact => Some(size * 1.3),
            Self::Medium => Some(size * 1.55),
            Self::Relaxed => Some(size * 1.85),
        }
    }

    /// Multiplier for the gaps between the album information blocks.
    /// `Medium` is the previous spacing.
    pub fn album_gap_factor(self) -> f32 {
        match self {
            Self::Compact => 1.0,
            Self::Medium => 1.5,
            Self::Relaxed => 2.0,
        }
    }
}

/// Reading areas that can have their own font and line spacing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextArea {
    Library,
    Playlist,
    AlbumInfo,
    Lyrics,
}

impl TextArea {
    pub const ALL: [Self; 4] = [Self::Library, Self::Playlist, Self::AlbumInfo, Self::Lyrics];

    pub fn id(self) -> &'static str {
        match self {
            Self::Library => "library",
            Self::Playlist => "playlist",
            Self::AlbumInfo => "album",
            Self::Lyrics => "lyrics",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Library => "area_library",
            Self::Playlist => "area_playlist",
            Self::AlbumInfo => "area_album_info",
            Self::Lyrics => "area_lyrics",
        }
    }
}

/// Font choice value that keeps the font the app has always used.
pub const DEFAULT_FONT: &str = "default";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TypographySettings {
    pub ui_size: UiFontSize,
    pub spacing_library: LineSpacing,
    pub spacing_playlist: LineSpacing,
    pub spacing_album_info: LineSpacing,
    pub spacing_lyrics: LineSpacing,
    pub font_library: String,
    pub font_playlist: String,
    pub font_album_info: String,
    pub font_lyrics: String,
}

impl Default for TypographySettings {
    fn default() -> Self {
        Self {
            ui_size: UiFontSize::Small,
            spacing_library: LineSpacing::Medium,
            spacing_playlist: LineSpacing::Medium,
            // The album introduction's previous look is the middle step.
            spacing_album_info: LineSpacing::Medium,
            spacing_lyrics: LineSpacing::Medium,
            font_library: DEFAULT_FONT.into(),
            font_playlist: DEFAULT_FONT.into(),
            font_album_info: DEFAULT_FONT.into(),
            font_lyrics: DEFAULT_FONT.into(),
        }
    }
}

impl TypographySettings {
    pub fn spacing(&self, area: TextArea) -> LineSpacing {
        match area {
            TextArea::Library => self.spacing_library,
            TextArea::Playlist => self.spacing_playlist,
            TextArea::AlbumInfo => self.spacing_album_info,
            TextArea::Lyrics => self.spacing_lyrics,
        }
    }

    pub fn spacing_mut(&mut self, area: TextArea) -> &mut LineSpacing {
        match area {
            TextArea::Library => &mut self.spacing_library,
            TextArea::Playlist => &mut self.spacing_playlist,
            TextArea::AlbumInfo => &mut self.spacing_album_info,
            TextArea::Lyrics => &mut self.spacing_lyrics,
        }
    }

    pub fn font(&self, area: TextArea) -> &str {
        match area {
            TextArea::Library => &self.font_library,
            TextArea::Playlist => &self.font_playlist,
            TextArea::AlbumInfo => &self.font_album_info,
            TextArea::Lyrics => &self.font_lyrics,
        }
    }

    pub fn font_mut(&mut self, area: TextArea) -> &mut String {
        match area {
            TextArea::Library => &mut self.font_library,
            TextArea::Playlist => &mut self.font_playlist,
            TextArea::AlbumInfo => &mut self.font_album_info,
            TextArea::Lyrics => &mut self.font_lyrics,
        }
    }

    /// True when at least one area uses a font other than the default.
    pub fn uses_custom_font(&self) -> bool {
        TextArea::ALL.iter().any(|area| {
            let choice = self.font(*area);
            !choice.is_empty() && choice != DEFAULT_FONT
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_keep_the_previous_look() {
        let defaults = TypographySettings::default();
        assert_eq!(defaults.ui_size, UiFontSize::Small);
        assert_eq!(defaults.ui_size.scale(), 1.0);
        assert_eq!(defaults.spacing(TextArea::Library), LineSpacing::Medium);
        assert_eq!(defaults.spacing(TextArea::Playlist), LineSpacing::Medium);
        assert_eq!(defaults.spacing(TextArea::Lyrics), LineSpacing::Medium);
        assert_eq!(defaults.spacing(TextArea::AlbumInfo), LineSpacing::Medium);
        let compact = LineSpacing::Compact.album_line_height(14.0).unwrap();
        let medium = LineSpacing::Medium.album_line_height(14.0).unwrap();
        let relaxed = LineSpacing::Relaxed.album_line_height(14.0).unwrap();
        assert!(compact < medium && medium < relaxed);
        assert!(LineSpacing::Compact.album_gap_factor() < LineSpacing::Medium.album_gap_factor());
        assert!(LineSpacing::Medium.album_gap_factor() < LineSpacing::Relaxed.album_gap_factor());
        for area in TextArea::ALL {
            assert_eq!(defaults.font(area), DEFAULT_FONT);
        }
        assert!(!defaults.uses_custom_font());
    }

    #[test]
    fn interface_sizes_grow_in_order() {
        let scales: Vec<f32> = UiFontSize::ALL.iter().map(|size| size.scale()).collect();
        for pair in scales.windows(2) {
            assert!(pair[1] > pair[0], "scales: {scales:?}");
        }
        assert!((UiFontSize::XLarge.scale() - 23.0 / 15.0).abs() < 1e-6);
    }

    #[test]
    fn an_older_settings_file_gets_the_new_defaults() {
        let settings: TypographySettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, TypographySettings::default());
        let partial: TypographySettings =
            serde_json::from_str(r#"{"ui_size":"large","font_lyrics":"simsun"}"#).unwrap();
        assert_eq!(partial.ui_size, UiFontSize::Large);
        assert_eq!(partial.font(TextArea::Lyrics), "simsun");
        assert_eq!(partial.spacing(TextArea::AlbumInfo), LineSpacing::Medium);
        assert!(partial.uses_custom_font());
    }

    #[test]
    fn settings_round_trip() {
        let mut settings = TypographySettings {
            ui_size: UiFontSize::XLarge,
            ..TypographySettings::default()
        };
        *settings.spacing_mut(TextArea::Lyrics) = LineSpacing::Compact;
        *settings.font_mut(TextArea::Playlist) = "songti_sc".into();
        let json = serde_json::to_string(&settings).unwrap();
        let back: TypographySettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, settings);
    }
}
