//! What the player may do without being asked each time: look up missing
//! lyrics and covers online, and save what it finds into the music folders.
//!
//! A manual action (picking a lyric source from the right-click menu, the
//! album information search) is a request in itself and is not governed by
//! these switches.

use serde::{Deserialize, Serialize};

use crate::lyrics::LyricsProvider;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct OnlineSettings {
    /// Look up lyrics and covers online when there is no local copy.
    pub lookup: bool,
    /// Lyric sources the automatic lookup asks, by `LyricsProvider::id`.
    pub lyrics_providers: Vec<String>,
    /// Save found lyrics as `.lrc` next to the audio file and found covers as
    /// `cover.jpg` in the album folder. Off: both stay in the player's own
    /// data directory and the music folders are left untouched.
    pub save_to_music_folders: bool,
    /// The user has seen these choices and confirmed them. Nothing is looked
    /// up automatically before that.
    pub notice_seen: bool,
}

impl Default for OnlineSettings {
    /// A new installation: only the one open lyric database, and nothing is
    /// written into the music folders.
    fn default() -> Self {
        Self {
            lookup: true,
            lyrics_providers: vec![LyricsProvider::Lrclib.id().to_string()],
            save_to_music_folders: false,
            notice_seen: false,
        }
    }
}

impl OnlineSettings {
    /// Settings saved by a version that had no switches: that version asked
    /// every source and saved into the music folders, so an upgrade keeps
    /// doing what the user is used to until they choose otherwise.
    pub fn before_switches() -> Self {
        Self {
            lookup: true,
            lyrics_providers: LyricsProvider::ALL
                .iter()
                .map(|provider| provider.id().to_string())
                .collect(),
            save_to_music_folders: true,
            notice_seen: false,
        }
    }

    /// Automatic lookups may run.
    pub fn auto_lookup(&self) -> bool {
        self.notice_seen && self.lookup
    }

    pub fn uses(&self, provider: LyricsProvider) -> bool {
        self.lyrics_providers.iter().any(|id| id == provider.id())
    }

    pub fn set_provider(&mut self, provider: LyricsProvider, on: bool) {
        self.lyrics_providers.retain(|id| id != provider.id());
        if on {
            self.lyrics_providers.push(provider.id().to_string());
        }
    }

    /// Sources for an automatic lyric lookup, in the fixed menu order. Empty
    /// when lookups are off or not yet confirmed.
    pub fn auto_lyrics_providers(&self) -> Vec<LyricsProvider> {
        if !self.auto_lookup() {
            return Vec::new();
        }
        LyricsProvider::ALL
            .into_iter()
            .filter(|provider| self.uses(*provider))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_installation_asks_one_open_source_and_leaves_music_folders_alone() {
        let settings = OnlineSettings::default();
        assert_eq!(settings.lyrics_providers, ["lrclib"]);
        assert!(!settings.save_to_music_folders);
    }

    #[test]
    fn nothing_is_looked_up_before_the_choices_are_confirmed() {
        for mut settings in [OnlineSettings::default(), OnlineSettings::before_switches()] {
            assert!(!settings.auto_lookup());
            assert!(settings.auto_lyrics_providers().is_empty());
            settings.notice_seen = true;
            assert!(settings.auto_lookup());
            assert!(!settings.auto_lyrics_providers().is_empty());
            settings.lookup = false;
            assert!(settings.auto_lyrics_providers().is_empty());
        }
    }

    #[test]
    fn an_upgrade_keeps_the_sources_and_saving_it_had() {
        // A catalog written before the switches existed has no `online` key.
        let state: crate::persist::AppState =
            serde_json::from_str(r#"{"library":{"tracks":[],"roots":[]}}"#).unwrap();
        assert_eq!(state.online, OnlineSettings::before_switches());
        let mut confirmed = state.online.clone();
        confirmed.notice_seen = true;
        assert_eq!(confirmed.auto_lyrics_providers(), LyricsProvider::ALL);
        assert!(confirmed.save_to_music_folders);
    }

    #[test]
    fn providers_are_switched_one_at_a_time_and_unknown_ids_are_ignored() {
        let mut settings = OnlineSettings {
            notice_seen: true,
            lyrics_providers: vec!["kuwo".into(), "gone-service".into(), "lrclib".into()],
            ..OnlineSettings::default()
        };
        assert_eq!(
            settings.auto_lyrics_providers(),
            [LyricsProvider::Lrclib, LyricsProvider::Kuwo]
        );
        settings.set_provider(LyricsProvider::Kuwo, false);
        settings.set_provider(LyricsProvider::Qq, true);
        settings.set_provider(LyricsProvider::Qq, true);
        assert_eq!(
            settings.auto_lyrics_providers(),
            [LyricsProvider::Lrclib, LyricsProvider::Qq]
        );
    }
}
