// Module: void-core::settings
// Purpose: Serializable application configuration schema (camelCase settings.json) and validation rules.
// Key items: SettingsError, Settings, Settings::with_default_dir, Settings::validate, Settings::expected_track_count.
// Notes: Preserves unknown keys in `other` (e.g., overlayLayout), migrates legacy shortcuts, and blocks invalid monitor/system-audio/chat combinations.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::types::Source;

#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    #[error("Неподдерживаемый профиль видео")]
    UnsupportedVideoProfile,
    #[error("Выберите формат MP4, MKV, MOV или WebM")]
    UnsupportedContainer,
    #[error("Проверьте длительность клипа")]
    InvalidClipDuration,
    #[error("Проверьте источник звука")]
    InvalidAudioSource,
    #[error("Для монитора выберите звук системы или выключите звук")]
    MonitorRequiresSystemOrOffAudio,
    #[error("Звук Windows уже включает чат")]
    SystemAudioIncludesChat,
    #[error("Проверьте громкость и битрейт")]
    InvalidAudioLevels,
    #[error("Укажите папку сохранения")]
    OutputDirNotAbsolute,
    #[error("Заново выберите окно голосового чата")]
    ChatProcessNotFound,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub language: String,
    pub source: String,
    pub audio: String,
    pub mic: String,
    pub chat: u32,
    pub separate: bool,
    pub volumes: [i32; 3],
    pub bitrates: [i32; 3],
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    pub mbps: i32,
    /// Stored as fastNvenc for compatibility with existing quality profiles.
    pub fast_nvenc: bool,
    pub encoder: crate::Encoder,
    pub format: String,
    pub potato: bool,
    pub before: i64,
    pub notifications: bool,
    /// Only an explicit opt-in permits periodic requests to GitHub.
    pub check_updates: bool,
    pub dir: String,
    pub keys: [String; 5],
    pub global: bool,
    pub share_overlay: bool,
    pub theme: String,
    pub layout: String,
    pub accent: String,
    pub position: String,
    pub primary: String,
    pub order: Vec<String>,
    pub auto: bool,
    pub auto_exe: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub game_profiles: Vec<crate::games::GameProfile>,
    pub indicator: bool,
    pub indicator_corner: u8,
    pub indicator_opacity: u8,
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self::with_default_dir(String::new())
    }
}

impl Settings {
    /// Selection mode only. A capture session always receives a concrete window ID.
    pub const AUTO_GAME: &'static str = "auto:game";

    #[must_use]
    pub fn with_default_dir(dir: String) -> Self {
        Self {
            language: "ru".into(),
            source: String::new(),
            audio: "game".into(),
            mic: String::new(),
            chat: 0,
            separate: false,
            volumes: [100; 3],
            bitrates: [320, 128, 192],
            width: 1920,
            height: 1080,
            fps: 60,
            mbps: 20,
            fast_nvenc: false,
            encoder: crate::Encoder::Auto,
            format: "mp4".into(),
            potato: false,
            before: 30,
            notifications: true,
            check_updates: false,
            dir,
            keys: ["PgDn", "F9", "Shift+F9", "F10", "Ctrl+Alt+V"].map(String::from),
            global: false,
            share_overlay: false,
            theme: "void".into(),
            layout: "compact".into(),
            accent: "violet".into(),
            position: "right".into(),
            primary: "replay".into(),
            order: ["replay", "clip", "record", "pause", "mark"].map(String::from).to_vec(),
            auto: false,
            auto_exe: String::new(),
            game_profiles: Vec::new(),
            indicator: false,
            indicator_corner: 1,
            indicator_opacity: 80,
            other: serde_json::Map::new(),
        }
    }

    /// Returns migrated preferences and whether the on-disk profile needs rewriting.
    /// Slot 1 in the six-action format was the removed extended clip shortcut.
    pub fn from_profile(bytes: &[u8]) -> serde_json::Result<(Self, bool)> {
        use serde_json::{Map, Value};

        let mut obj: Map<String, Value> = serde_json::from_slice(bytes)?;
        let invalid = obj
            .get("encoder")
            .is_some_and(|v| !crate::Encoder::ALL.iter().any(|e| Some(e.id()) == v.as_str()));
        if invalid {
            obj.remove("encoder");
        }
        let invalid_language = obj.get("language").is_some_and(|v| {
            !crate::locale::Language::OPTIONS.iter().any(|(code, _)| v.as_str() == Some(*code))
        });
        if invalid_language {
            obj.remove("language");
        }
        let mut changed = obj.remove("long").is_some() || invalid || invalid_language;
        if let Some(raw) = obj.get_mut("gameProfiles") {
            use crate::games::GameProfile;
            let mut profiles = Vec::new();
            if let Some(items) = raw.as_array() {
                for item in items.iter().take(GameProfile::LIMIT) {
                    if let Ok(p) = serde_json::from_value::<GameProfile>(item.clone())
                        && !p.path.is_empty()
                        && p.path.len() <= 8192
                        && !profiles.iter().any(|other: &GameProfile| other.matches(&p.path))
                    {
                        profiles.push(p);
                    }
                }
            }
            *raw = serde_json::to_value(profiles)?;
        }
        changed |= obj.remove("after").is_some();
        changed |= !obj.contains_key("notifications");
        if let Some(hide) = obj.remove("hideFromCapture") {
            changed = true;
            if let Some(hidden) = hide.as_bool() {
                obj.entry("shareOverlay").or_insert(Value::Bool(!hidden));
            }
        }
        if let Some(Value::Array(keys)) = obj.get_mut("keys")
            && keys.len() == 6
        {
            keys.remove(1);
            changed = true;
        }
        if let Some(Value::Array(order)) = obj.get_mut("order") {
            let old_len = order.len();
            order.retain(|action| action != "long");
            changed |= old_len != order.len();
        }
        if let Some(primary) = obj.get_mut("primary")
            && primary == "long"
        {
            *primary = "clip".into();
            changed = true;
        }
        Ok((serde_json::from_value(Value::Object(obj))?, changed))
    }

    /// Compute the session profile without overwriting the user's saved video or audio choices.
    #[must_use]
    pub fn effective_capture(&self) -> Self {
        let mut cfg = self.clone();
        if self.potato {
            cfg.width = 1280;
            cfg.height = 720;
            cfg.fps = 30;
            cfg.mbps = 8;
            cfg.fast_nvenc = true;
            cfg.auto = false;
        }
        cfg
    }

    pub fn validate(
        &self,
        src: &Source,
        chat_process_exists: impl Fn(u32) -> bool,
    ) -> Result<(), SettingsError> {
        if !matches!((self.width, self.height), (1920, 1080) | (1280, 720))
            || !matches!(self.fps, 30 | 60 | 120)
            || !(5..=80).contains(&self.mbps)
        {
            return Err(SettingsError::UnsupportedVideoProfile);
        }
        if !matches!(self.format.as_str(), "mp4" | "mkv" | "mov" | "webm") {
            return Err(SettingsError::UnsupportedContainer);
        }
        if !(1..=90).contains(&self.before) {
            return Err(SettingsError::InvalidClipDuration);
        }
        if !matches!(self.audio.as_str(), "game" | "system" | "off") {
            return Err(SettingsError::InvalidAudioSource);
        }
        if src.pid == 0 && self.audio == "game" {
            return Err(SettingsError::MonitorRequiresSystemOrOffAudio);
        }
        if self.audio == "system" && self.chat != 0 {
            return Err(SettingsError::SystemAudioIncludesChat);
        }
        if !self.bitrates.iter().all(|n| (64..=320).contains(n))
            || !self.volumes.iter().all(|n| (0..=150).contains(n))
        {
            return Err(SettingsError::InvalidAudioLevels);
        }
        if !Path::new(&self.dir).is_absolute() {
            return Err(SettingsError::OutputDirNotAbsolute);
        }
        if self.chat != 0 && self.audio == "game" && !chat_process_exists(self.chat) {
            return Err(SettingsError::ChatProcessNotFound);
        }
        Ok(())
    }

    #[must_use]
    pub fn expected_track_count(&self) -> usize {
        if self.audio == "off" {
            1
        } else if self.separate {
            3 + usize::from(self.mic_enabled()) + usize::from(self.chat != 0)
        } else {
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sample_source(pid: u32) -> Source {
        Source {
            id: format!("w:{pid}:1"),
            pid,
            name: "Game".into(),
            monitor: pid == 0,
            exe: "game.exe".into(),
            path: String::new(),
            hwnd: 1,
        }
    }

    #[test]
    fn potato_is_reversible_and_does_not_change_sound_or_duration() {
        let mut saved = Settings {
            mbps: 35,
            separate: true,
            before: 75,
            auto: true,
            potato: true,
            format: "mkv".into(),
            ..Settings::default()
        };
        let live = saved.effective_capture();
        assert_eq!((live.width, live.height, live.fps, live.mbps), (1280, 720, 30, 8));
        assert!(live.fast_nvenc && !live.auto && live.separate);
        assert_eq!(live.bitrates, saved.bitrates);
        assert_eq!(live.before, 75);
        assert_eq!(live.format, "mkv");
        saved.potato = false;
        let restored = saved.effective_capture();
        assert!(restored.auto && !restored.fast_nvenc);
        assert_eq!((restored.height, restored.fps, restored.mbps), (1080, 60, 35));
    }

    #[test]
    fn existing_settings_keep_p4_until_selected() {
        let old: Settings = serde_json::from_value(
            json!({"mbps": 20, "fps": 60, "overlayLayout": {"audio": {"hidden": true}}}),
        )
        .unwrap();
        assert!(!old.fast_nvenc);
        assert!(!old.potato);
        assert_eq!(old.format, "mp4");
        assert!(!old.share_overlay);
        assert!(old.notifications);
        assert_eq!((old.width, old.height, old.fps, old.mbps), (1920, 1080, 60, 20));
        let mut next = serde_json::to_value(&old).unwrap();
        next["fastNvenc"] = json!(true);
        next["shareOverlay"] = json!(true);
        next["mbps"] = json!(25);
        let new: Settings = serde_json::from_value(next).unwrap();
        assert!(new.fast_nvenc);
        assert!(new.share_overlay);
        assert_eq!(new.mbps, 25);
        assert_eq!(old.other, new.other);
        assert_eq!(old.keys, new.keys);
        assert_eq!(old.bitrates, new.bitrates);
        assert_eq!(old.before, new.before);
    }

    #[test]
    fn migrate_six_keys_once_preserving_user_preferences() {
        let legacy = json!({
            "keys":["PgDn","Shift+PgDn","Ctrl+1","Ctrl+2","F11","Alt+Z"],
            "order":["long","clip","mark","replay","pause","record"],
            "before":72, "after":30, "long":90, "primary":"long",
            "hideFromCapture":false, "overlayLayout":{"audio":{"hidden":true}}
        });
        let (cfg, changed) = Settings::from_profile(&serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert!(changed && cfg.notifications && cfg.share_overlay);
        assert_eq!(cfg.keys, ["PgDn", "Ctrl+1", "Ctrl+2", "F11", "Alt+Z"]);
        assert_eq!(cfg.order, ["clip", "mark", "replay", "pause", "record"]);
        assert_eq!(cfg.primary, "clip");
        assert_eq!(cfg.before, 72);
        assert_eq!(cfg.other.get("overlayLayout"), legacy.get("overlayLayout"));
        let saved = serde_json::to_value(&cfg).unwrap();
        for obsolete in ["after", "long", "hideFromCapture"] {
            assert!(saved.get(obsolete).is_none());
        }
        let (restored, changed) =
            Settings::from_profile(&serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert!(!changed);
        assert_eq!(saved, serde_json::to_value(restored).unwrap());
    }

    #[test]
    fn modern_profile_keeps_explicit_choices() {
        let modern = br#"{"keys":["Alt+X","F9","Shift+F9","F10","Alt+Z"],"shareOverlay":false,"notifications":false}"#;
        let (cfg, changed) = Settings::from_profile(modern).unwrap();
        assert!(!changed && !cfg.notifications && !cfg.share_overlay);
        assert_eq!(cfg.keys, ["Alt+X", "F9", "Shift+F9", "F10", "Alt+Z"]);
        let combined = br#"{"shareOverlay":false,"hideFromCapture":false,"notifications":false}"#;
        let (cfg, changed) = Settings::from_profile(combined).unwrap();
        assert!(changed && !cfg.notifications && !cfg.share_overlay);
        assert!(Settings::from_profile(br#"{"keys":["F8"]}"#).is_err());
        assert!(Settings::from_profile(br"[]").is_err());
    }

    #[test]
    fn validate_accepts_valid_and_rejects_invalid() {
        let dir = std::env::temp_dir().to_string_lossy().to_string();
        let mut s = Settings::with_default_dir(dir);
        let window = sample_source(1234);
        assert!(s.validate(&window, |_| false).is_ok());

        let monitor = sample_source(0);
        assert_eq!(
            s.validate(&monitor, |_| false),
            Err(SettingsError::MonitorRequiresSystemOrOffAudio)
        );

        s.audio = "system".into();
        s.chat = 42;
        assert_eq!(s.validate(&monitor, |_| true), Err(SettingsError::SystemAudioIncludesChat));

        s.audio = "game".into();
        assert_eq!(s.validate(&window, |_| false), Err(SettingsError::ChatProcessNotFound));
        assert!(s.validate(&window, |pid| pid == 42).is_ok());

        s.dir = "relative/path".into();
        assert_eq!(s.validate(&window, |_| true), Err(SettingsError::OutputDirNotAbsolute));

        s.dir = std::env::temp_dir().to_string_lossy().to_string();
        s.mbps = 100;
        assert_eq!(s.validate(&window, |_| true), Err(SettingsError::UnsupportedVideoProfile));
    }

    #[test]
    fn expected_track_count_matches_modes() {
        let mut s = Settings::default();
        assert_eq!(s.expected_track_count(), 2);
        s.separate = true;
        assert_eq!(s.expected_track_count(), 3);
        s.mic = "mic-id".into();
        assert_eq!(s.expected_track_count(), 4);
        s.chat = 99;
        assert_eq!(s.expected_track_count(), 5);
        s.audio = "off".into();
        assert_eq!(s.expected_track_count(), 1);
    }
}
