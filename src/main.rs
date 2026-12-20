#![windows_subsystem = "windows"]
mod engine;
mod native;
mod storage;
mod ui;
use anyhow::{Context, Result, bail, ensure};
use engine::*;
use serde::{Deserialize, Serialize};
use std::{io::Write, path::PathBuf, time::Duration};
const US: i64 = 1_000_000;
#[derive(Clone, Serialize)]
struct Source {
    id: String,
    pid: u32,
    name: String,
    monitor: bool,
    exe: String,
    #[serde(skip)]
    path: String,
    #[serde(skip)]
    hwnd: usize,
    // Supplied by the UI thread, never taken from preferences or IPC.
    #[serde(skip)]
    exclude_overlay: usize,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    source: String,
    audio: String,
    mic: String,
    chat: u32,
    separate: bool,
    volumes: [i32; 3],
    bitrates: [i32; 3],
    width: i32,
    height: i32,
    fps: i32,
    mbps: i32,
    fast_nvenc: bool,
    before: i64,
    notifications: bool,
    dir: String,
    keys: [String; 5],
    global: bool,
    share_overlay: bool,
    theme: String,
    layout: String,
    accent: String,
    position: String,
    primary: String,
    order: Vec<String>,
    auto: bool,
    auto_exe: String,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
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
            before: 30,
            notifications: true,
            dir: dirs::video_dir()
                .unwrap_or_else(data)
                .join("VoidReplay")
                .to_string_lossy()
                .to_string(),
            keys: ["PgDn", "F9", "Shift+F9", "F10", "Ctrl+Alt+V"].map(String::from),
            global: false,
            share_overlay: false,
            theme: "void".into(),
            layout: "compact".into(),
            accent: "violet".into(),
            position: "right".into(),
            primary: "replay".into(),
            order: ["replay", "clip", "record", "pause", "mark"]
                .map(String::from)
                .to_vec(),
            auto: false,
            auto_exe: String::new(),
            other: Default::default(),
        }
    }
}
impl Settings {
    // Migrate only the retired shortcut, preserving the user's key for every
    // other action, including a custom overlay shortcut and the clip length.
    fn from_profile(bytes: &[u8]) -> Result<(Self, bool)> {
        let mut value: serde_json::Value = serde_json::from_slice(bytes)?;
        let obj = value
            .as_object_mut()
            .context("Настройки должны быть объектом")?;
        let mut changed = obj.remove("long").is_some();
        changed |= obj.remove("after").is_some();
        changed |= !obj.contains_key("notifications");
        if let Some(keys) = obj.get_mut("keys").and_then(|v| v.as_array_mut())
            && keys.len() == 6
        {
            keys.remove(1);
            changed = true;
        }
        if let Some(order) = obj.get_mut("order").and_then(|v| v.as_array_mut()) {
            let prev = order.len();
            order.retain(|v| v != "long");
            changed |= prev != order.len();
        }
        if let Some(primary) = obj.get_mut("primary")
            && primary == "long"
        {
            *primary = "clip".into();
            changed = true;
        }
        Ok((serde_json::from_value(value)?, changed))
    }

    fn validate(&self, src: &Source) -> Result<()> {
        ensure!(
            matches!((self.width, self.height), (1920, 1080) | (1280, 720))
                && matches!(self.fps, 30 | 60)
                && (5..=80).contains(&self.mbps),
            "Неподдерживаемый профиль видео"
        );
        ensure!(
            (1..=90).contains(&self.before),
            "Проверьте длительность клипа"
        );
        ensure!(
            matches!(self.audio.as_str(), "game" | "system" | "off"),
            "Проверьте источник звука"
        );
        ensure!(
            src.pid != 0 || self.audio != "game",
            "Для монитора выберите звук системы или выключите звук"
        );
        ensure!(
            self.audio != "system" || self.chat == 0,
            "Звук Windows уже включает чат"
        );
        ensure!(
            self.bitrates.iter().all(|n| (64..=320).contains(n))
                && self.volumes.iter().all(|n| (0..=150).contains(n)),
            "Проверьте громкость и битрейт"
        );
        ensure!(
            std::path::Path::new(&self.dir).is_absolute(),
            "Укажите папку сохранения"
        );
        if self.chat != 0 && self.audio == "game" {
            ensure!(
                native::sources().iter().any(|x| x.pid == self.chat),
                "Заново выберите окно голосового чата"
            );
        }
        Ok(())
    }
}
static TEST_DATA: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
fn data() -> PathBuf {
    if let Some(d) = TEST_DATA.get() {
        return d.clone();
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("VoidReplay")
}
fn log(text: &str) {
    let dir = data();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("void.log"))
    {
        let _ = writeln!(f, "{} {text}", chrono::Local::now().format("%F %T%.3f"));
    }
}
fn fixture(pid: u32) -> Result<Source> {
    native::sources()
        .into_iter()
        .find(|x| {
            x.pid == pid
                && x.name == "VOID Test Pattern"
                && x.exe.eq_ignore_ascii_case("fixture.exe")
        })
        .context("Тестовое окно не найдено")
}
fn self_test(args: &[String]) -> Result<()> {
    let dir = PathBuf::from(args.get(2).context("Укажите папку теста")?).canonicalize()?;
    let _ = TEST_DATA.set(dir.join(".void-test"));
    let pid = args
        .get(3)
        .context("Нужен PID fixture.exe")?
        .parse::<u32>()?;
    let src = fixture(pid)?;
    let mut s = Settings {
        dir: dir.to_string_lossy().to_string(),
        source: src.id.clone(),
        separate: true,
        before: 4,
        ..Default::default()
    };
    let mode = args.get(4).map(String::as_str).unwrap_or("normal");
    let stress = mode == "stress";
    let standard = mode == "default";
    let long_fast = mode == "fast60-long";
    let render_bench = matches!(mode, "bench-p4" | "bench-p2");
    if mode == "eco" {
        s.fps = 30;
    }
    if matches!(mode, "fast60" | "fast60-long" | "bench-p2") {
        s.mbps = 25;
        s.fast_nvenc = true;
    }
    if standard || long_fast || render_bench {
        s.before = 30;
        s.separate = false;
    }
    s.validate(&src)?;
    let (rtx, results) = crossbeam_channel::bounded(64);
    let mut session = Session::start(s, src, "replay".into(), rtx.clone(), Budget::default());
    let start = native::now();
    let mut done = 0;
    let mut status = Status::default();
    let mut actions = if render_bench {
        vec![]
    } else if long_fast {
        vec![(32, "clip"), (94, "clip")]
    } else if standard {
        vec![(32, "clip")]
    } else if stress {
        let mut v = vec![(2, "record")];
        v.extend((0..20).map(|i| (6 + 4 * i, "clip")));
        v
    } else {
        vec![
            (2, "record"),
            (6, "clip"),
            (7, "clip"),
            (8, "clip"),
            (9, "mark"),
            (11, "pause"),
            (13, "pause"),
            (16, "record"),
            (17, "clip"),
        ]
    };
    let mut final_at = if render_bench {
        13
    } else if long_fast {
        102
    } else if standard {
        40
    } else if stress {
        87
    } else {
        21
    };
    let mut count = if render_bench {
        0
    } else if long_fast {
        2
    } else if standard {
        1
    } else if stress {
        21
    } else {
        3
    };
    if !render_bench
        && !long_fast
        && let Some(t) = args
            .get(5)
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|t| *t > final_at + 4)
    {
        final_at = t;
        count += 1;
        actions.push((t - 4, "clip"));
    }
    while native::now() - start < final_at * US {
        if let Ok(u) = session.rx.recv_timeout(Duration::from_millis(100)) {
            match u {
                Update::State(st) => status = st,
                Update::Done => break,
                Update::Info(_) => (),
            }
        }
        if actions
            .first()
            .is_some_and(|a| native::now() - start >= a.0 * US)
        {
            let (_, a) = actions.remove(0);
            log(&format!(
                "TEST {a} history={:.2} memory={} dropped={}",
                status.seconds, status.memory, status.drops
            ));
            ensure!(session.send(a, native::now()), "Не передана команда {a}");
        }
        while let Ok(r) = results.try_recv() {
            match r {
                Ok(m) => {
                    log(&m);
                    done += 1
                }
                Err(e) => log(&format!("TEST export: {e:#}")),
            }
        }
    }
    session.stop();
    log(&format!(
        "TEST replay {:.3}s, {} bytes, {} drops",
        status.seconds, status.memory, status.drops
    ));
    if render_bench {
        ensure!(status.seconds >= 10.0, "Тест не накопил 10 секунд повтора");
    }
    drop(rtx);
    while let Ok(r) = results.recv_timeout(Duration::from_secs(60)) {
        match r {
            Ok(m) => {
                log(&m);
                done += 1
            }
            Err(e) => log(&format!("TEST export: {e:#}")),
        }
    }
    if done != count {
        bail!("Готово {done} из {count} файлов")
    };
    log(&format!("TEST passed: {done}"));
    Ok(())
}
fn main() {
    std::panic::set_hook(Box::new(|x| log(&format!("Ошибка: {x}"))));
    let args: Vec<_> = std::env::args().collect();
    let result = if args.get(1).is_some_and(|s| s == "--test-fixture") {
        self_test(&args)
    } else {
        ui::launch()
    };
    if let Err(e) = result {
        log(&format!("Ошибка запуска: {e:#}"));
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_legacy_clip_settings_and_custom_keys() {
        let bytes = br#"{"after":5,"before":28,"long":70,"widgetScale":110,
            "shareOverlay":true,"order":["record","clip","long","pause","mark","replay"],
            "keys":["F8","Shift+F8","F7","Shift+F7","F10","Ctrl+Alt+V"],"primary":"long"}"#;
        let (s, changed) = Settings::from_profile(bytes).unwrap();
        assert!(changed && s.notifications && s.share_overlay);
        assert_eq!(s.keys, ["F8", "F7", "Shift+F7", "F10", "Ctrl+Alt+V"]);
        assert_eq!(s.before, 28);
        assert_eq!(s.primary, "clip");
        assert_eq!(s.order, ["record", "clip", "pause", "mark", "replay"]);
        let saved = serde_json::to_value(&s).unwrap();
        assert!(saved.get("after").is_none() && saved.get("long").is_none());
        assert_eq!(saved["widgetScale"], 110);
        let mut disabled = s;
        disabled.notifications = false;
        let (loaded, changed) =
            Settings::from_profile(&serde_json::to_vec(&disabled).unwrap()).unwrap();
        assert!(!changed && !loaded.notifications);
        assert_eq!(loaded.keys, disabled.keys);
    }

    #[test]
    fn default_notifications_and_one_clip_key() {
        let (s, _) = Settings::from_profile(b"{}").unwrap();
        assert!(s.notifications);
        assert_eq!(s.keys, ["PgDn", "F9", "Shift+F9", "F10", "Ctrl+Alt+V"]);
        assert_eq!(s.before, 30);
        assert!(Settings::from_profile(br#"{"keys":["F7"]}"#).is_err());
    }
}
