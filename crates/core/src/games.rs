//! Video overrides for a single executable. Never persist window titles or process IDs.
use crate::{Settings, Source};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Detection {
    #[default]
    Default,
    Include,
    Exclude,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameVideo {
    pub height: i32,
    pub fps: i32,
    pub mbps: i32,
    pub before: i64,
    pub fast: bool,
}

impl From<&Settings> for GameVideo {
    fn from(s: &Settings) -> Self {
        Self { height: s.height, fps: s.fps, mbps: s.mbps, before: s.before, fast: s.fast_nvenc }
    }
}

impl GameVideo {
    #[must_use]
    pub fn valid(self) -> bool {
        matches!(self.height, 720 | 1080)
            && matches!(self.fps, 30 | 60 | 120)
            && (5..=80).contains(&self.mbps)
            && (1..=90).contains(&self.before)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameProfile {
    pub path: String,
    #[serde(default)]
    pub detection: Detection,
    pub video: Option<GameVideo>,
}

impl GameProfile {
    pub const LIMIT: usize = 128;

    #[must_use]
    pub fn matches(&self, path: &str) -> bool {
        !self.path.is_empty() && self.path.eq_ignore_ascii_case(path)
    }

    #[must_use]
    pub fn policy(profiles: &[Self], path: &str) -> Detection {
        profiles.iter().find(|p| p.matches(path)).map_or(Detection::Default, |p| p.detection)
    }
}

impl Settings {
    /// Apply to a transient session only. Display capture must never inherit
    /// settings from an unrelated foreground program. Potato remains global.
    pub fn apply_game_video(&mut self, src: &Source) {
        if self.potato || src.monitor {
            return;
        }
        if let Some(video) = self
            .game_profiles
            .iter()
            .find(|p| p.matches(&src.path))
            .and_then(|p| p.video)
            .filter(|v| v.valid())
        {
            self.height = video.height;
            self.width = if video.height == 1080 { 1920 } else { 1280 };
            self.fps = video.fps;
            self.mbps = video.mbps;
            self.before = video.before;
            self.fast_nvenc = video.fast;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source(path: &str) -> Source {
        Source {
            id: "w:42:55".into(),
            name: "Game".into(),
            pid: 42,
            hwnd: 55,
            monitor: false,
            exe: "game.exe".into(),
            path: path.into(),
        }
    }
    #[test]
    fn exact_path_overrides_only_video_and_survives_reload() {
        let mut cfg = Settings::default();
        let game = source(r"D:\Games\game.exe");
        let p = GameProfile {
            path: game.path.to_ascii_uppercase(),
            detection: Detection::Include,
            video: Some(GameVideo { height: 720, fps: 120, mbps: 35, before: 45, fast: true }),
        };
        cfg.game_profiles.push(p.clone());
        let (saved, _) = Settings::from_profile(&serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert_eq!(GameProfile::policy(&saved.game_profiles, &game.path), Detection::Include);
        let mut running = saved.effective_capture();
        running.apply_game_video(&source(r"D:\Unrelated\game.exe"));
        assert_eq!(running.fps, 60);
        running.apply_game_video(&game);
        assert_eq!(GameVideo::from(&running), p.video.unwrap());
        assert_eq!((running.width, running.audio.as_str(), saved.fps), (1280, "game", 60));
        let mut monitor = game.clone();
        monitor.monitor = true;
        cfg.apply_game_video(&monitor);
        assert_eq!(cfg.fps, 60);
        cfg.potato = true;
        let mut low = cfg.effective_capture();
        low.apply_game_video(&game);
        assert_eq!((low.fps, low.mbps), (30, 8));
    }
    #[test]
    fn invalid_video_does_not_break_other_preferences() {
        let (cfg, _) = Settings::from_profile(
            br#"{"fps":30,"gameProfiles":[{"path":"D:\\a.exe","video":3}]}"#,
        )
        .unwrap();
        assert_eq!(cfg.game_profiles, Vec::<GameProfile>::new());
        assert_eq!(cfg.fps, 30);
    }
}
