use crate::{
    Settings, Source, US, log,
    native::{self, Msg, now},
    storage::{Job, Results, Write},
};
use crossbeam_channel::{Receiver, Sender, bounded, select};
use serde::Serialize;
use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Clone, Default)]
pub struct Budget(Arc<AtomicUsize>);
const LIMIT: usize = 512 * 1024 * 1024;
// Keep room for incoming packets between the 100 ms sweeps.
const SWEEP_MARGIN: usize = 4_000_000;

fn encoder_reserve(mbps: i32) -> usize {
    // Cover two seconds of in-flight packets and export overlap. This is a
    // memory allowance only. The clip always ends at the original keystroke.
    let rate = usize::try_from(mbps.clamp(5, 80)).unwrap_or(80);
    2 * (rate + 2) * 150_000
}

const MAX_JOBS: usize = 4;
const UPDATE_CAPACITY: usize = 64;

struct JobGuard(Arc<AtomicUsize>);

impl JobGuard {
    fn new(jobs: Arc<AtomicUsize>) -> Self {
        jobs.fetch_add(1, Ordering::AcqRel);
        Self(jobs)
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn publish_result(out: &Results, result: anyhow::Result<String>) {
    if let Err(e) = out.send_timeout(result, Duration::from_secs(1)) {
        match e.into_inner() {
            Ok(text) => log(&text),
            Err(error) => log(&format!("Ошибка сохранения · {error:#}")),
        }
    }
}

fn track_index(stream: i32) -> Option<usize> {
    usize::try_from(stream).ok().filter(|&n| n < 5)
}

impl Budget {
    fn used(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
    pub fn allocate(&self, b: &[u8]) -> Option<Arc<Payload>> {
        let n = b.len();
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                v.checked_add(n).filter(|x| *x <= LIMIT)
            })
            .ok()?;
        Some(Arc::new(Payload {
            bytes: b.into(),
            budget: self.clone(),
        }))
    }
}
pub struct Payload {
    pub bytes: Box<[u8]>,
    budget: Budget,
}
impl Drop for Payload {
    fn drop(&mut self) {
        self.budget.0.fetch_sub(self.bytes.len(), Ordering::AcqRel);
    }
}
#[derive(Clone)]
pub struct Packet {
    pub i: i32,
    pub t: i64,
    pub d: i64,
    pub key: bool,
    pub data: Arc<Payload>,
}
impl Packet {
    pub fn idr(&self) -> bool {
        self.i == 0 && self.key
    }
}
#[derive(Clone)]
pub struct Track {
    pub i: i32,
    pub w: i32,
    pub h: i32,
    pub extra: Vec<u8>,
}
#[derive(Debug, Clone)]
struct Request {
    s: i64,
    e: i64,
}

#[derive(Default)]
struct ClipCooldown {
    accepted_at: i64,
    interval_us: i64,
    logged: bool,
}

impl ClipCooldown {
    fn start(t: i64, before: i64) -> Self {
        Self {
            accepted_at: t,
            interval_us: before.clamp(1, 3) * US,
            logged: false,
        }
    }

    fn remaining_ms(&self, t: i64, video_end: i64) -> u64 {
        // A queued hotkey keeps its original timestamp. Only video can
        // advance the other clock: audio alone must never re-enable a clip.
        let fresh = t.min(video_end).saturating_sub(self.accepted_at).max(0);
        u64::try_from(self.interval_us - fresh)
            .unwrap_or_default()
            .div_ceil(1000)
    }
}

fn trim_history(
    ids: &mut VecDeque<i64>,
    ring: &mut VecDeque<Packet>,
    requests: &VecDeque<Request>,
    budget: &Budget,
    cutoff: i64,
    reserve: usize,
) {
    // The earliest requested IDR stays pinned even under pressure. Payloads
    // still referenced by an export remain charged after leaving the ring.
    let keep = requests.iter().map(|r| r.s).min().unwrap_or(i64::MAX);
    while ids.len() > 1
        && ids[1] <= keep
        && (ids[1] <= cutoff || budget.used() + reserve + SWEEP_MARGIN > LIMIT)
    {
        ids.pop_front();
        let min = ids[0];
        while ring.front().is_some_and(|p| p.t < min) {
            ring.pop_front();
        }
    }
}

impl Request {
    fn mark(ids: &VecDeque<i64>, t: i64, history: i64) -> Option<Self> {
        if t < 0 || !(US..=90 * US).contains(&history) {
            return None;
        }
        let start = ids
            .iter()
            .rev()
            .find(|&&k| k <= t - history)
            .copied()
            .or_else(|| ids.front().copied())?;
        (start >= 0 && start < t && t - start <= 120 * US).then_some(Self { s: start, e: t })
    }

    fn packets(&self, ring: &VecDeque<Packet>, end: i64) -> Vec<Packet> {
        let until = end.min(self.e);
        ring.iter()
            .filter(|p| p.t >= self.s && p.t < until)
            // AAC is packetized in indivisible 1024-sample blocks. The MP4
            // writer preserves that duration, so omit a block straddling
            // the cut instead of exposing sound from after the hotkey.
            .filter(|p| p.i == 0 || p.d <= until - p.t)
            .cloned()
            .map(|mut p| {
                p.d = p.d.min(until - p.t);
                p
            })
            .collect()
    }
}
#[derive(Default, Serialize, Clone)]
pub struct Status {
    // Confirmation belongs to one opening of this session's overlay.
    #[serde(skip)]
    pub overlay_filter: i32,
    pub active: bool,
    pub replay: bool,
    #[serde(rename = "clipCooldownMs")]
    pub clip_cooldown_ms: u64,
    pub recording: bool,
    pub paused: bool,
    pub seconds: f64,
    pub elapsed: f64,
    pub peaks: [i32; 3],
    pub drops: i32,
    pub memory: usize,
}
pub enum Update {
    State(Status),
    Info(String),
    Done,
}
pub struct Session {
    tx: Option<Sender<(String, i64)>>,
    pub rx: Receiver<Update>,
    handle: Option<JoinHandle<()>>,
}
impl Session {
    pub fn start(
        s: Settings,
        source: Source,
        initial: String,
        out: Results,
        budget: Budget,
    ) -> Self {
        let (tx, cmd) = bounded(64);
        let (send, rx) = bounded(UPDATE_CAPACITY);
        let handle = thread::spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(|| {
                Controller::run(s, source, cmd, send.clone(), initial, out, budget);
            }));
            if result.is_err() && send.len() < UPDATE_CAPACITY - 1 {
                let _ = send.try_send(Update::Info(
                    "Захват прерван из-за внутренней ошибки".into(),
                ));
            }
            // The controller is the sole producer and always leaves the last
            // slot free. Cleanup never needs a running UI to drain this queue.
            let _ = send.try_send(Update::Done);
        });
        Self {
            tx: Some(tx),
            rx,
            handle: Some(handle),
        }
    }
    pub fn send(&self, c: &str, t: i64) -> bool {
        self.tx
            .as_ref()
            .is_some_and(|tx| tx.try_send((c.to_owned(), t)).is_ok())
    }
    pub fn stop(&mut self) {
        // Dropping the sole command sender works even when the queue is full.
        // Already accepted commands are dequeued before the disconnection.
        self.tx = None;
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
struct CaptureWorkers {
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

impl Drop for CaptureWorkers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}
struct Controller {
    cfg: Settings,
    game: String,
    status: Status,
    tracks: Vec<Track>,
    budget: Budget,
    updates: Sender<Update>,
    out: Results,
    ring: VecDeque<Packet>,
    ids: VecDeque<i64>,
    requests: VecDeque<Request>,
    clip_cooldown: ClipCooldown,
    last: [i64; 5],
    writer: Option<Sender<Write>>,
    running_from: Option<i64>,
    written: i64,
    rec_start: i64,
    // Audio packets trail their capture timestamp. Drain to this boundary before
    // closing a writer or splicing in a new segment on resume.
    cut: Option<(i64, bool)>,
    pending_audio: VecDeque<Packet>,
    jobs: Arc<AtomicUsize>,
    replay_from: i64,
}
impl Controller {
    fn note(&self, s: impl Into<String>) {
        let s = s.into();
        log(&s);
        if self.updates.len() < UPDATE_CAPACITY - 1 {
            let _ = self.updates.try_send(Update::Info(s));
        }
    }
    fn job(&self) -> Job {
        Job {
            dir: PathBuf::from(&self.cfg.dir),
            game: self.game.clone(),
            fps: self.cfg.fps,
            tracks: self.tracks.clone(),
        }
    }
    fn ready(&self) -> bool {
        let expected = if self.cfg.audio == "off" {
            1
        } else {
            2 + if self.cfg.separate {
                1 + (!self.cfg.mic.is_empty()) as usize + (self.cfg.chat != 0) as usize
            } else {
                0
            }
        };
        self.tracks.len() == expected
    }
    fn start_writer(&mut self) -> bool {
        let (tx, rx) = bounded(768);
        let job = self.job();
        let out = self.out.clone();
        if let Err(e) = thread::Builder::new()
            .name("VOID record".into())
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| job.record(rx)))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("Ошибка потока записи")));
                publish_result(&out, result);
            })
        {
            self.close_writer();
            self.note(format!("Не удалось запустить запись · {e}"));
            return false;
        }
        self.writer = Some(tx);
        true
    }
    fn close_writer(&mut self) {
        self.cut = None;
        self.pending_audio.clear();
        if let Some(tx) = self.writer.take() {
            if tx
                .send_timeout(Write::Finish, Duration::from_secs(2))
                .is_ok()
            {
                self.note("Запись выключена");
            } else {
                self.note("Запись прервана. Проверьте незавершённые файлы");
            }
        }
        self.running_from = None;
        self.status.recording = false;
        self.status.paused = false;
    }
    fn write(&mut self, p: &Packet) {
        if self.cut.is_some_and(|(t, _)| p.t >= t)
            || !self.status.recording
            || self.status.paused
            || p.t < self.rec_start
        {
            return;
        }
        let starting = self.writer.is_none();
        if self.running_from.is_none() {
            if !p.idr() || !self.ready() {
                return;
            }
            if starting && !self.start_writer() {
                return;
            }
            self.rec_start = p.t;
            self.running_from = Some(p.t - self.written);
        }
        let t = p.t - self.running_from.unwrap();
        if t < 0 {
            return;
        }
        if self
            .writer
            .as_ref()
            .is_some_and(|x| x.try_send(Write::Data(p.clone(), t)).is_err())
        {
            self.writer = None;
            self.close_writer();
            self.note("Запись остановлена. Диск не успевает или файл недоступен");
            return;
        }
        if starting {
            self.note("Запись включена");
        }
        self.written = self.written.max(t + p.d);
    }
    fn push(&mut self, p: Packet) {
        let Some(stream) = track_index(p.i) else {
            return;
        };
        let Some(end) = p.t.checked_add(p.d) else {
            return;
        };
        self.last[stream] = end;
        // Never allow a stalled video source to create a long audio-only tail.
        // Normally AAC already trails video. If a render stalls, retain bounded
        // references and release audio only up to the latest video sample.
        if p.i != 0 && p.t >= self.last[0] && self.status.recording && !self.status.paused {
            if self.pending_audio.len() < 1700 {
                self.pending_audio.push_back(p.clone());
            }
        } else {
            self.write(&p);
            if p.i == 0 {
                while self
                    .pending_audio
                    .front()
                    .is_some_and(|x| x.t < self.last[0])
                {
                    if let Some(q) = self.pending_audio.pop_front() {
                        self.write(&q);
                    }
                }
            }
        }
        self.finish_cut(p.t);
        if (!self.status.replay && self.requests.is_empty()) || p.t < self.replay_from {
            return;
        }
        if p.idr() {
            self.ids.push_back(p.t)
        }
        if !self.ids.is_empty() {
            self.ring.push_back(p)
        }
    }
    fn finish_cut(&mut self, now: i64) {
        if let Some((t, pause)) = self.cut {
            if !self.streams_ready(t) && now.saturating_sub(t) < US {
                return;
            }
            self.cut = None;
            if pause {
                self.status.paused = true;
                self.pending_audio.clear();
                self.running_from = None;
                self.note("Запись на паузе");
            } else {
                self.close_writer();
            }
        }
    }
    fn streams_ready(&self, t: i64) -> bool {
        self.tracks
            .iter()
            .all(|s| track_index(s.i).is_some_and(|i| self.last[i] >= t))
    }
    fn sweep(&mut self) {
        let cutoff = if self.status.replay {
            self.last[0] - (self.cfg.before + 1) * US
        } else {
            i64::MAX
        };
        trim_history(
            &mut self.ids,
            &mut self.ring,
            &self.requests,
            &self.budget,
            cutoff,
            encoder_reserve(self.cfg.mbps),
        );
        if !self.status.replay && self.requests.is_empty() {
            self.ring.clear();
            self.ids.clear();
        }
        self.status.seconds = if self.status.replay {
            self.ids
                .front()
                .map_or(0.0, |t| (self.last[0] - t).max(0) as f64 / US as f64)
        } else {
            0.
        };
        self.status.elapsed = self.written as f64 / US as f64;
        self.status.memory = self.budget.used();
    }
    fn publish_state(&mut self, t: i64) {
        self.status.clip_cooldown_ms = self.clip_cooldown.remaining_ms(t, self.last[0]);
        if self.updates.len() < 4 {
            let _ = self.updates.try_send(Update::State(self.status.clone()));
        }
    }
    fn clip(&mut self, t: i64) {
        if !self.status.replay {
            self.note("Сначала включите мгновенный повтор");
            return;
        }
        let wait_ms = self.clip_cooldown.remaining_ms(t, self.last[0]);
        if wait_ms != 0 {
            if !self.clip_cooldown.logged {
                self.clip_cooldown.logged = true;
                log(&format!(
                    "Повторное нажатие пропущено · осталось {wait_ms} мс"
                ));
            }
            return;
        }
        let reserve = encoder_reserve(self.cfg.mbps);
        if self.budget.used() + reserve > LIMIT {
            // A burst can arrive between ticks. Reclaim unpinned GOPs before
            // selecting the start IDR, never after accepting a request.
            self.sweep();
        }
        if self.last[0].saturating_add(2 * US) < t || !self.ready() {
            self.note("Буфер ещё не готов или окно свёрнуто");
            return;
        }
        let Some(r) = Request::mark(&self.ids, t, self.cfg.before * US) else {
            self.note("Буфер ещё не готов");
            return;
        };
        if self.jobs.load(Ordering::Acquire) + self.requests.len() >= MAX_JOBS {
            self.note("Сохраняются четыре клипа. Подождите завершения");
            return;
        }
        if self.budget.used() + reserve > LIMIT {
            self.note("Недостаточно места в буфере для нового запроса");
            return;
        }
        // Never merge requests. Flush packets already in the encoders up to
        // this keystroke (including WASAPI's 100 ms holdback), and no further.
        self.requests.push_back(r);
        self.clip_cooldown = ClipCooldown::start(t, self.cfg.before);
        self.note("Сохраняю клип…");
        let current = now();
        self.publish_state(current);
        self.export(false, current);
    }
    fn export(&mut self, force: bool, t: i64) {
        while self
            .requests
            .front()
            .is_some_and(|r| force || self.streams_ready(r.e) || t.saturating_sub(r.e) > US)
        {
            let r = self.requests.pop_front().unwrap();
            let end = r.e.min(self.last[0]);
            let mut list = r.packets(&self.ring, end);
            let marks = vec![end - r.s];
            let job = self.job();
            let out = self.out.clone();
            let guard = JobGuard::new(self.jobs.clone());
            if let Err(e) = thread::Builder::new()
                .name("VOID clip".into())
                .spawn(move || {
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        list.sort_by_key(|p| (p.t, p.i));
                        job.clip(list, r.s, marks)
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("Ошибка потока сохранения клипа")));
                    drop(guard);
                    publish_result(&out, result);
                })
            {
                self.note(format!("Не удалось запустить сохранение клипа · {e}"));
            }
        }
    }
    fn act(&mut self, c: &str, t: i64) -> bool {
        match c {
            "replay" => {
                self.status.replay = !self.status.replay;
                if !self.status.replay {
                    self.export(true, t);
                    self.ids.clear();
                    self.ring.clear();
                    self.clip_cooldown = ClipCooldown::default();
                    self.note("Повтор выключен")
                } else {
                    self.replay_from = t;
                    self.note("Мгновенный повтор включён")
                }
            }
            "clip" => self.clip(t),
            "record" => {
                if self.status.recording {
                    if self.writer.is_none() {
                        self.close_writer();
                        self.note("Запись отменена до первого ключевого кадра");
                    } else if self.status.paused {
                        self.close_writer()
                    } else {
                        self.cut = Some((t, false));
                    }
                } else {
                    self.rec_start = t;
                    self.written = 0;
                    self.status.recording = true;
                }
            }
            "pause" if self.status.recording => {
                if self.status.paused {
                    self.status.paused = false;
                    self.rec_start = t;
                    self.note("Запись продолжится со следующего ключевого кадра");
                } else if self.cut.is_none() {
                    self.cut = Some((t, true));
                }
            }
            "mark" if self.status.recording && !self.status.paused => {
                if let Some(w) = &self.writer {
                    if w.try_send(Write::Mark(self.written)).is_ok() {
                        self.note("Метка добавлена")
                    } else {
                        self.note("Не удалось поставить метку")
                    }
                }
            }
            "stop" => return true,
            _ => self.note("Сначала начните запись"),
        }
        !self.status.recording && !self.status.replay
    }
    fn run(
        s: Settings,
        source: Source,
        cmd: Receiver<(String, i64)>,
        updates: Sender<Update>,
        init: String,
        out: Results,
        budget: Budget,
    ) {
        // Declare the worker guard before rx so a panic disconnects every
        // worker's send path before Drop asks them to stop and joins them.
        let mut workers = CaptureWorkers::default();
        let (tx, rx) = bounded(1024);
        let mut c = Self {
            cfg: s.clone(),
            game: if source.exe.is_empty() {
                source.name.clone()
            } else {
                source.exe.clone()
            },
            status: Status {
                active: true,
                ..Default::default()
            },
            tracks: vec![],
            budget: budget.clone(),
            updates,
            out,
            ring: VecDeque::new(),
            ids: VecDeque::new(),
            requests: VecDeque::new(),
            clip_cooldown: ClipCooldown::default(),
            last: [0; 5],
            writer: None,
            running_from: None,
            written: 0,
            rec_start: 0,
            cut: None,
            pending_audio: VecDeque::new(),
            jobs: Default::default(),
            replay_from: 0,
        };
        c.act(&init, now());
        for audio in [false, true] {
            if audio && s.audio == "off" {
                continue;
            }
            workers.handles.push(native::spawn(
                source.clone(),
                s.clone(),
                audio,
                tx.clone(),
                workers.stop.clone(),
                budget.clone(),
            ));
        }
        drop(tx);
        let mut stopping = false;
        let mut draining = false;
        let mut commands = cmd;
        let timer = crossbeam_channel::tick(Duration::from_millis(100));
        loop {
            select! {
                recv(commands)->a=>{
                    stopping = match a {
                        Ok((k,t)) => c.act(&k,t),
                        Err(_) => true,
                    };
                },
                recv(rx)->a=>match a{
                    Ok(Msg::Track(tr))=>{
                        if track_index(tr.i).is_none() || c.tracks.iter().any(|s| s.i == tr.i) {
                            c.note("Ошибка номера дорожки");
                            stopping = true;
                        } else {
                            c.tracks.push(tr);
                            c.tracks.sort_by_key(|x|x.i);
                        }
                    }
                    Ok(Msg::Packet(p))=>{
                        c.push(p);
                        if !c.requests.is_empty() {
                            c.export(false,now());
                        }
                    },
                    Ok(Msg::Event(k,v,text))=>match k{
                        -1|1=>{c.note(text);stopping=true;}
                        2=>c.status.drops=c.status.drops.saturating_add(v.max(0)),
                        3..=5=>c.status.peaks[k as usize-3]=v,
                        6 if source.monitor && source.exclude_overlay != 0 && v > 0 => {
                            c.status.overlay_filter = v;
                            log(&text);
                        }
                        _=>log(&text)
                    },
                    Err(_)=>break,
                },
                recv(timer)->_=>{
                    let t=now();
                    c.finish_cut(t);
                    c.export(false,t);
                    c.sweep();
                    if c.last[0]!=0&&t-c.last[0]>8*US&&!stopping{
                        c.note("Окно не отдаёт кадры. Захват остановлен");stopping=true;
                    }
                    if !c.status.recording&&!c.status.replay{stopping=true}
                    c.publish_state(t);
                }
            }
            if !draining && (stopping || workers.stop.load(Ordering::Acquire)) {
                workers.stop.store(true, Ordering::Release);
                commands = crossbeam_channel::never();
                draining = true;
            }
        }
        c.export(true, now());
        c.close_writer();
        drop(workers);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ids() -> VecDeque<i64> {
        (0..=100).map(|t| t * US).collect()
    }
    #[test]
    fn burst_does_not_extend_or_duplicate_a_clip() {
        let ids = ids();
        let mut cooldown = ClipCooldown::default();
        let mut requests = Vec::new();
        for ms in [6000, 6150, 6590, 7000, 8000, 8080, 8999, 9000] {
            let t = ms * 1000;
            if cooldown.remaining_ms(t, t) == 0 {
                let clip = Request::mark(&ids, t, 4 * US).unwrap();
                requests.push((clip.s, clip.e));
                cooldown = ClipCooldown::start(t, 4);
            }
        }
        assert_eq!(requests, [(2 * US, 6 * US), (5 * US, 9 * US)]);
    }
    #[test]
    fn queued_press_and_stalled_video_use_the_slower_clock() {
        let t = 10 * US;
        let cooldown = ClipCooldown::start(t, 90);
        assert_eq!(cooldown.remaining_ms(t, t), 3000);
        assert_eq!(cooldown.remaining_ms(t - 1, t + 5 * US), 3000);
        assert_eq!(cooldown.remaining_ms(t + US, t + 7 * US), 2000);
        assert_eq!(cooldown.remaining_ms(t + 6 * US, t - 1000), 3000);
        assert_eq!(cooldown.remaining_ms(t + 6 * US, t + US), 2000);
        assert_eq!(cooldown.remaining_ms(t + 6 * US, t + 3 * US - 1), 1);
        assert_eq!(cooldown.remaining_ms(t + 6 * US, t + 3 * US), 0);
        assert_eq!(cooldown.remaining_ms(t + 6 * US, t + 6 * US), 0);
    }
    #[test]
    fn cooldown_never_exceeds_the_selected_duration() {
        for seconds in 1..=90 {
            let cooldown = ClipCooldown::start(US, seconds);
            let duration = seconds.min(3);
            let end = US + duration * US;
            assert_eq!(cooldown.remaining_ms(US, 0), duration as u64 * 1000);
            assert_eq!(cooldown.remaining_ms(end - 1, end), 1);
            assert_eq!(cooldown.remaining_ms(end, end), 0);
        }
        let status = Status {
            clip_cooldown_ms: 1234,
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(status).unwrap()["clipCooldownMs"],
            1234
        );
    }
    #[test]
    fn packet_cut_stops_at_the_hotkey() {
        let budget = Budget::default();
        let (ids, packets) = history(&budget);
        let t = 2 * US + US / 2;
        let r = Request::mark(&ids, t, US).unwrap();
        let sent = r.packets(&packets, 5 * US);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].t, US);
        assert_eq!(sent[1].t + sent[1].d, t);
        assert_eq!(packets[2].d, US);
        assert_eq!(r.packets(&packets, 2 * US).len(), 1);
        let mut audio = packets[2].clone();
        audio.i = 1;
        let clipped = r.packets(&VecDeque::from([audio]), t);
        assert!(clipped.is_empty());
    }
    #[test]
    fn incomplete_history_and_invalid_times() {
        let r = Request::mark(&VecDeque::from([88 * US]), 100 * US, 90 * US).unwrap();
        assert_eq!(r.e - r.s, 12 * US);
        assert!(Request::mark(&VecDeque::new(), US, 30 * US).is_none());
        assert!(Request::mark(&ids(), 0, 30 * US).is_none());
        assert!(Request::mark(&ids(), -1, 30 * US).is_none());
        assert!(Request::mark(&ids(), US, i64::MAX).is_none());
    }
    #[test]
    fn invalid_track_indices_are_rejected() {
        assert_eq!(track_index(-1), None);
        assert_eq!(track_index(i32::MAX), None);
        assert_eq!(track_index(4), Some(4));
        assert_eq!(track_index(5), None);
    }
    #[test]
    fn job_counter_survives_unwind() {
        let jobs = Arc::new(AtomicUsize::new(0));
        let result = catch_unwind(|| {
            let _slot = JobGuard::new(jobs.clone());
            assert_eq!(jobs.load(Ordering::Acquire), 1);
            panic!("simulated export failure");
        });
        assert!(result.is_err());
        assert_eq!(jobs.load(Ordering::Acquire), 0);
    }
    #[test]
    fn session_drop_joins_with_both_channels_full() {
        let (tx, cmd) = bounded(1);
        let (send, rx) = bounded(1);
        tx.try_send(("clip".to_owned(), 42)).unwrap();
        assert!(send.try_send(Update::Done).is_ok());
        let joined = Arc::new(AtomicBool::new(false));
        let flag = joined.clone();
        let handle = thread::spawn(move || {
            assert_eq!(cmd.recv().unwrap().1, 42);
            assert!(cmd.recv().is_err());
            flag.store(true, Ordering::Release);
        });
        drop(Session {
            tx: Some(tx),
            rx,
            handle: Some(handle),
        });
        assert!(joined.load(Ordering::Acquire));
    }
    #[test]
    fn capture_guard_joins_workers_on_unwind() {
        let finished = Arc::new(AtomicBool::new(false));
        let flag = finished.clone();
        let res = catch_unwind(move || {
            let mut workers = CaptureWorkers::default();
            let stop = workers.stop.clone();
            workers.handles.push(thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    thread::yield_now();
                }
                flag.store(true, Ordering::Release);
            }));
            panic!("simulated controller failure");
        });
        assert!(res.is_err());
        assert!(finished.load(Ordering::Acquire));
    }
    fn history(budget: &Budget) -> (VecDeque<i64>, VecDeque<Packet>) {
        let ids = VecDeque::from([0, US, 2 * US, 3 * US]);
        let packets = ids
            .iter()
            .map(|&t| Packet {
                i: 0,
                t,
                d: US,
                key: true,
                data: budget.allocate(&[42]).unwrap(),
            })
            .collect();
        (ids, packets)
    }
    #[test]
    fn sweep_and_admission_agree() {
        for (rate, expected) in [(25, 8_100_000), (80, 24_600_000), (-1, 2_100_000)] {
            let reserve = encoder_reserve(rate);
            assert_eq!(reserve, expected);
            let budget = Budget::default();
            // Simulate other holders without allocating hundreds of MiB.
            budget
                .0
                .store(LIMIT - reserve - SWEEP_MARGIN - 2, Ordering::Relaxed);
            let (mut ids, mut ring) = history(&budget);
            trim_history(&mut ids, &mut ring, &VecDeque::new(), &budget, 0, reserve);
            assert_eq!(ids.front(), Some(&(2 * US)));
            assert_eq!(ring.len(), 2);
            assert_eq!(budget.used() + reserve + SWEEP_MARGIN, LIMIT);
            let req = Request::mark(&ids, 3 * US, 30 * US).unwrap();
            assert_eq!(req.s, 2 * US);
            assert_eq!(req.e, 3 * US);
        }
    }
    #[test]
    fn pending_clips_pin_the_earliest_idr() {
        let reserve = encoder_reserve(80);
        let budget = Budget::default();
        budget.0.store(LIMIT - reserve, Ordering::Relaxed);
        let (mut ids, mut ring) = history(&budget);
        let exporting = ring[0].clone();
        let mut pending = VecDeque::from([
            Request::mark(&ids, 2 * US, US).unwrap(),
            Request::mark(&ids, 3 * US, US).unwrap(),
        ]);
        trim_history(&mut ids, &mut ring, &pending, &budget, i64::MAX, reserve);
        assert_eq!(ids.front(), Some(&US));
        assert_eq!(ring[0].t, US);
        assert_eq!(budget.used(), LIMIT - reserve + 4);
        drop(exporting);
        assert_eq!(budget.used(), LIMIT - reserve + 3);
        pending.pop_front();
        trim_history(&mut ids, &mut ring, &pending, &budget, i64::MAX, reserve);
        assert_eq!(ring[0].t, 2 * US);
        assert_eq!(ids.front(), Some(&(2 * US)));
    }
    #[test]
    fn unique_payloads() {
        let b = Budget::default();
        let a = b.allocate(&[42; 1024]).unwrap();
        let c = a.clone();
        drop(a);
        assert_eq!(b.used(), 1024);
        drop(c);
        assert_eq!(b.used(), 0);
        b.0.store(LIMIT, Ordering::Relaxed);
        assert!(b.allocate(&[0]).is_none());
    }
}
