//! What AirTandem remembers between runs, kept as JSON in its settings folder.

use std::{collections::BTreeMap, fs, path::Path};

use airtandem_audio::Adjustments;
use serde::{Deserialize, Serialize};

const FILE: &str = "settings.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeakerSettings {
    /// From 0 to 100, for speakers on this computer. Network speakers keep their own.
    pub volume: u8,
    /// An AirPlay speaker's volume, from 0 to 100, once someone has set it in AirTandem. Until
    /// then the speaker keeps whatever volume it has, since AirPlay can't say what that is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub airplay_volume: Option<u8>,
    /// How long to hold this speaker back, to line it up with slower ones.
    pub delay_ms: u32,
}

impl Default for SpeakerSettings {
    fn default() -> Self {
        Self { volume: 100, airplay_volume: None, delay_ms: 0 }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The chosen source: `system`, `app:<program name>` or `input:<device id>`.
    pub source: String,
    /// Whether an app being sent is silent on this computer.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub silence_source: bool,
    /// Whether the app being sent is paused when the last speaker goes off.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pause_source: bool,
    /// By speaker id.
    pub speakers: BTreeMap<String, SpeakerSettings>,
    /// AirPlay passwords, by speaker id. Saved encrypted for this Windows account.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", with = "crate::protect::passwords")]
    pub passwords: BTreeMap<String, String>,
    /// What lets AirTandem play to AirPlay speakers it has paired with, by speaker id. Saved
    /// encrypted too.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", with = "crate::protect::passwords")]
    pub pairings: BTreeMap<String, String>,
    pub window: Option<[i32; 4]>,
    pub maximized: bool,
    /// Whether the system-wide shortcuts are turned off.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hotkeys_off: bool,
    /// The speakers that were on when AirTandem last closed, by id.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reconnect: Vec<String>,
    /// Whether speakers are left off at the start, rather than turned back on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reconnect_off: bool,
    /// Each equaliser band's gain in decibels, lowest band first.
    pub equaliser: [i8; 10],
    /// From -100, left only, to 100, right only.
    pub balance: i8,
    /// Whether other computers can play through this one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub receiver_on: bool,
    /// What other computers know this one by, made the first time the receiver is turned on.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub receiver_id: String,
    /// The volume another computer last set, from 0 to 100.
    pub receiver_volume: Option<u8>,
    /// Whether AirTandem doesn't look for a new version when it starts.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub updates_off: bool,
}

impl Settings {
    pub fn adjustments(&self) -> Adjustments {
        Adjustments { gains: self.equaliser, balance: self.balance }
    }
}

impl Settings {
    /// The saved settings, or the defaults if there are none or they can't be read.
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let text = match fs::read(&path) {
            Ok(text) => text,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(%error, "the settings couldn't be opened, so the defaults are used");
                }
                return Self::default();
            }
        };
        serde_json::from_slice(&text).unwrap_or_else(|error| {
            tracing::warn!(%error, "the settings couldn't be read, so the defaults are used");
            // Kept, so a damaged file isn't simply lost.
            let _ = fs::rename(&path, dir.join("settings.damaged.json"));
            Self::default()
        })
    }

    /// Saves through a temporary file, so a crash never leaves half a file.
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let temporary = dir.join("settings.json.new");
        fs::write(&temporary, text)?;
        fs::rename(temporary, dir.join(FILE))
    }

    pub fn speaker(&self, id: &str) -> SpeakerSettings {
        self.speakers.get(id).copied().unwrap_or_default()
    }

    pub fn speaker_mut(&mut self, id: &str) -> &mut SpeakerSettings {
        self.speakers.entry(id.to_owned()).or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_save_and_load() {
        let dir = std::env::temp_dir().join(format!("airtandem-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut settings = Settings { source: "app:Spotify".into(), ..Settings::default() };
        settings.speaker_mut("uuid:abc").delay_ms = 250;
        settings.passwords.insert("AA:BB".into(), "secret".into());
        settings.pairings.insert("CC:DD".into(), "secret keys".into());
        settings.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir), settings);
        #[cfg(windows)]
        assert!(!fs::read_to_string(dir.join(FILE)).unwrap().contains("secret"));
        fs::write(dir.join(FILE), "not json").unwrap();
        assert_eq!(Settings::load(&dir), Settings::default());
        assert!(dir.join("settings.damaged.json").exists());
        // A damaged file may not even be text.
        fs::write(dir.join(FILE), b"{\"source\": \"\xff\xfe\"}").unwrap();
        assert_eq!(Settings::load(&dir), Settings::default());
        assert!(!dir.join(FILE).exists());
        assert!(fs::read(dir.join("settings.damaged.json")).unwrap().contains(&0xff));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unknown_speakers_get_the_defaults() {
        let settings = Settings::default();
        assert_eq!(settings.speaker("nothing"), SpeakerSettings { volume: 100, airplay_volume: None, delay_ms: 0 });
    }
}
