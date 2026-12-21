//! Persist the user's replay switch, never a live window handle or process ID.
//! The key is host-owned so a late settings snapshot from egui cannot undo a toggle.
use super::{CaptureCommand, Deserialize, Serialize, Settings, Source, win};

const KEY: &str = "resumeReplay";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Target {
    Monitor(String),
    Program(String),
    AutoGame,
}

impl Target {
    fn identify(src: &Source) -> Option<Self> {
        if src.monitor {
            win::video::monitor_identity(src.window_handle()).map(Self::Monitor)
        } else {
            (!src.path.is_empty() && std::path::Path::new(&src.path).is_absolute())
                .then(|| Self::Program(src.path.clone()))
        }
    }

    fn matches(&self, src: &Source) -> bool {
        match self {
            Self::AutoGame => false, // Selection is made against the entire list.
            Self::Program(path) => {
                !src.monitor && !path.is_empty() && path.eq_ignore_ascii_case(&src.path)
            }
            Self::Monitor(key) => {
                src.monitor
                    && !key.is_empty()
                    && win::video::monitor_identity(src.window_handle())
                        .is_some_and(|id| id == *key)
            }
        }
    }
}

#[derive(Default, Debug, Clone)]
pub(super) struct Replay {
    saved: Option<Target>,
    session: Option<Target>,
    pub(super) waiting: bool,
    enabled: bool,
    previous_source: Option<String>,
    monitor_retries: u8,
}

impl Replay {
    pub(super) fn load(cfg: &mut Settings) -> Self {
        let saved = cfg.other.remove(KEY).and_then(|v| serde_json::from_value(v).ok());
        if matches!(saved, Some(Target::AutoGame)) {
            cfg.source = Settings::AUTO_GAME.into();
        } else if saved.is_some() && cfg.source == Settings::AUTO_GAME {
            // Never reopen a stale manual source under the automatic label.
            return Self::default();
        }
        Self { waiting: saved.is_some(), saved, ..Self::default() }
    }

    pub(super) fn arm_game(&mut self) {
        *self = Self { saved: Some(Target::AutoGame), waiting: true, ..Self::default() };
    }

    pub(super) fn session_ended(&mut self, live: Option<&Settings>) {
        if self.saved.is_some() {
            // A monitor can change mode without changing its handle. Allow
            // two reopens via the normal scan and identity checks. Never
            // retry user stop or spin forever on an unusable encoder.
            if matches!(self.saved, Some(Target::Monitor(_))) && self.monitor_retries < 2 {
                self.monitor_retries += 1;
                self.previous_source = None;
                self.waiting = true;
                return;
            }
            // Wait for a new instance. A broken encoder must not trigger
            // an endless two-second restart loop on the same game.
            self.previous_source = live.map(|cfg| cfg.source.clone());
            self.waiting = true;
        }
    }

    pub(super) const fn confirmed_stream(&mut self) {
        self.monitor_retries = 0;
    }

    pub(super) fn store(&self, cfg: &mut Settings) {
        cfg.other.remove(KEY);
        if let Some(target) = &self.saved {
            cfg.other.insert(KEY.into(), serde_json::json!(target));
        }
    }

    #[cfg(test)]
    fn find<'a>(&self, list: &'a [Source]) -> Option<&'a Source> {
        self.find_profiled(list, &[])
    }

    pub(super) fn find_profiled<'a>(
        &self,
        list: &'a [Source],
        profiles: &[void_core::games::GameProfile],
    ) -> Option<&'a Source> {
        let target = self.saved.as_ref()?;
        let candidate = if matches!(target, Target::AutoGame) {
            win::game::detect_with_profiles(list, profiles)
        } else {
            let mut matches = list.iter().filter(|s| target.matches(s));
            let first = matches.next()?;
            matches.next().is_none().then_some(first)
        };
        candidate.filter(|s| self.previous_source.as_ref() != Some(&s.id))
    }

    pub(super) fn begin(&mut self, src: &Source, cmd: CaptureCommand, automatic: bool) {
        if !self.waiting {
            self.monitor_retries = 0;
        }
        self.waiting = false;
        self.previous_source = None;
        self.session = if automatic { Some(Target::AutoGame) } else { Target::identify(src) };
        self.enabled = cmd == CaptureCommand::Replay;
        if self.enabled {
            self.saved.clone_from(&self.session);
        }
    }

    pub(super) fn toggle(&mut self) {
        self.enabled = !self.enabled;
        self.saved = if self.enabled { self.session.clone() } else { None };
    }

    pub(super) const fn missing_key(&self) -> bool {
        self.enabled && self.saved.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(id: &str, path: &str) -> Source {
        Source {
            id: id.into(),
            name: "Game".into(),
            monitor: false,
            pid: 101,
            hwnd: 42,
            path: path.into(),
            exe: "game.exe".into(),
        }
    }

    fn restart(replay: &Replay) -> Replay {
        let mut cfg = Settings::default();
        replay.store(&mut cfg);
        let bytes = serde_json::to_vec(&cfg).unwrap();
        let (mut prefs, _) = Settings::from_profile(&bytes).unwrap();
        Replay::load(&mut prefs)
    }

    #[test]
    fn monitor_recovers_on_the_same_handle_without_unbounded_restarts() {
        let live = Settings { source: "m:65537".into(), ..Settings::default() };
        let mut replay =
            Replay { saved: Some(Target::Monitor("display".into())), ..Replay::default() };
        for _ in 0..2 {
            replay.session_ended(Some(&live));
            assert!(replay.waiting && replay.previous_source.is_none());
        }
        replay.session_ended(Some(&live));
        assert_eq!(replay.previous_source.as_ref(), Some(&live.source));
        replay.confirmed_stream();
        replay.session_ended(Some(&live));
        assert!(replay.previous_source.is_none());
    }

    #[test]
    fn only_a_unique_game_at_the_same_path_can_resume_after_reboot() {
        let path = std::env::temp_dir().join("game.exe");
        let path = path.to_string_lossy();
        let first = game("w:1:2", &path);
        let mut replay = Replay::default();
        replay.begin(&first, CaptureCommand::Replay, false);
        let mut restored = restart(&replay);
        let mut next = game("w:4:5", &path);
        next.pid = 333;
        next.hwnd = 5;
        let other = game("w:1:2", "another/game.exe");
        assert!(restored.waiting);
        assert!(restored.find(&[]).is_none());
        assert!(restored.find(std::slice::from_ref(&other)).is_none());
        assert!(restored.find(&[first, next.clone()]).is_none());
        assert_eq!(restored.find(&[other, next.clone()]).unwrap().id, next.id);
        restored.begin(&next, CaptureCommand::Replay, false);
        restored.toggle();
        assert!(!restart(&restored).waiting);
    }

    #[test]
    fn manual_video_never_arms_replay_and_unknown_paths_are_not_reused() {
        let mut replay = Replay::default();
        let path = std::env::temp_dir().join("game.exe");
        replay.begin(&game("w:1:2", &path.to_string_lossy()), CaptureCommand::Record, false);
        assert!(!restart(&replay).waiting);
        replay.toggle();
        assert!(restart(&replay).waiting);
        replay.begin(&game("w:1:2", ""), CaptureCommand::Replay, false);
        assert!(replay.missing_key());
        assert!(!restart(&replay).waiting);
    }

    #[test]
    fn auto_game_waits_across_restarts_until_explicitly_disabled() {
        let mut replay = Replay::default();
        replay.arm_game();
        let mut restored = restart(&replay);
        assert!(restored.waiting && restored.find(&[]).is_none());
        let target = game("w:4:5", "game.exe");
        restored.begin(&target, CaptureCommand::Replay, true);
        assert!(!restored.waiting);
        let live = Settings { source: target.id.clone(), ..Settings::default() };
        restored.session_ended(Some(&live));
        assert!(restored.waiting);
        assert_eq!(restored.previous_source.as_ref(), Some(&target.id));
        restored.begin(&target, CaptureCommand::Replay, true);
        restored.toggle();
        restored.session_ended(Some(&live));
        assert!(!restored.waiting);
        assert!(!restart(&restored).waiting);
    }

    #[test]
    fn closed_manual_game_waits_for_a_new_window_and_can_be_disarmed() {
        let path = std::env::temp_dir().join("game.exe");
        let original = game("w:1:2", &path.to_string_lossy());
        let next = game("w:2:3", &path.to_string_lossy());
        let live = Settings { source: original.id.clone(), ..Settings::default() };
        let mut replay = Replay::default();
        replay.begin(&original, CaptureCommand::Replay, false);
        replay.session_ended(Some(&live));
        assert!(replay.waiting && replay.find(&[original]).is_none());
        assert!(replay.find(std::slice::from_ref(&next)).is_some());
        replay.begin(&next, CaptureCommand::Replay, false);
        replay.toggle();
        replay.session_ended(Some(&live));
        assert!(!replay.waiting);
        assert!(!restart(&replay).waiting);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "opt-in in-memory game selection with a running test window"]
    fn auto_game_starts_only_for_the_detected_test_window() -> anyhow::Result<()> {
        use super::super::{DesktopGuard, Duration, Host, Instant, TEST_DATA};
        use anyhow::{Context, ensure};
        let pid = std::env::var("VOID_TEST_FIXTURE_PID")?.parse::<u32>()?;
        let inputs = win::sources();
        let game = win::game::detect(&inputs).context("No test window detected")?;
        ensure!(game.pid == pid && game.exe.eq_ignore_ascii_case("fixture.exe"));
        let folder = std::env::temp_dir().join(format!("void-game-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        TEST_DATA.set(folder.clone()).map_err(|_| anyhow::anyhow!("Profile already set"))?;
        let _runtime = win::video::recorder_runtime()?;
        let mut host = Host::new(DesktopGuard::background(true)?, true);
        host.settings.audio = "off".into();
        host.settings.notifications = false;
        Settings::AUTO_GAME.clone_into(&mut host.settings.source);
        host.replay.arm_game();
        let mut others = inputs.clone();
        others.retain(|s| s.pid != pid);
        ensure!(host.replay.find(&others).is_none());
        host.restore_replay(&inputs, false);
        ensure!(host.live.as_ref().is_some_and(|cfg| cfg.source == game.id));
        ensure!(host.settings.source == Settings::AUTO_GAME);
        let start = Instant::now();
        loop {
            host.tick();
            if host.status.seconds >= 0.3 {
                break;
            }
            ensure!(host.session.is_some() && start.elapsed() < Duration::from_secs(8));
            ensure!(win::desktop::pump_background(20));
        }
        ensure!(host.status.replay && !host.status.recording);
        host.capture(CaptureCommand::Replay, win::now())?;
        ensure!(!restart(&host.replay).waiting);
        host.shutdown();
        ensure!(std::fs::read_dir(folder.join("media"))?.next().is_none());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "opt-in in-memory capture of VOID_TEST_OUTPUT without audio or clip export"]
    fn resume_monitor_after_profile_reload() -> anyhow::Result<()> {
        use super::super::{DesktopGuard, Duration, Host, Instant, TEST_DATA};
        use anyhow::{Context, ensure};
        let output = std::env::var("VOID_TEST_OUTPUT")?;
        let folder = std::env::temp_dir().join(format!("void-resume-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        TEST_DATA.set(folder.clone()).map_err(|_| anyhow::anyhow!("Profile already set"))?;
        let _runtime = win::video::recorder_runtime()?;
        let mut saved = Replay::default();
        let target = win::sources()
            .into_iter()
            .find(|s| s.monitor && s.id == output)
            .context("No selected test display")?;
        saved.begin(&target, CaptureCommand::Replay, false);
        let mut host = Host::new(DesktopGuard::background(true)?, true);
        host.settings.audio = "off".into();
        host.settings.notifications = false;
        host.replay = restart(&saved);
        ensure!(host.replay.waiting);
        host.restore_replay(&[], false);
        ensure!(host.session.is_none());
        host.restore_replay(&win::sources(), false);
        ensure!(host.session.is_some() && host.settings.source == output);
        let mut change = host.settings.clone();
        "w:1:2".clone_into(&mut change.source);
        ensure!(host.change(change, false).is_err());
        ensure!(host.settings.source == output);
        let start = Instant::now();
        loop {
            host.tick();
            if host.status.seconds >= 0.3 {
                break;
            }
            ensure!(
                host.session.is_some() && start.elapsed() < Duration::from_secs(8),
                "missing frames"
            );
            ensure!(win::desktop::pump_background(20));
        }
        ensure!(host.status.replay && !host.status.recording);
        ensure!(restart(&host.replay).waiting);
        host.capture(CaptureCommand::Replay, win::now())?;
        ensure!(!restart(&host.replay).waiting);
        host.replay = restart(&saved);
        host.cancel_wait();
        ensure!(!host.replay.waiting && !restart(&host.replay).waiting);
        host.shutdown();
        ensure!(std::fs::read_dir(folder.join("media"))?.next().is_none());
        Ok(())
    }
}
