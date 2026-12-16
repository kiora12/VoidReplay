use crate::{
    Settings, Source, US, log,
    native::{self, Msg, now},
    storage::{Job, Results, Write},
};
use crossbeam_channel::{Receiver, Sender, bounded, select};
use serde::Serialize;
use std::{
    collections::VecDeque,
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

fn tail_reserve(mbps: i32, after: i64) -> usize {
    // Two seconds for encoder lag, 2 Mbps for audio, 20% above nominal.
    // A long tail at 80 Mbps legitimately needs more than half the budget.
    (after as usize + 2) * (mbps as usize + 2) * 150_000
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
    marks: Vec<i64>,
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
    fn mark(
        last: Option<&Request>,
        ids: &VecDeque<i64>,
        t: i64,
        history: i64,
        tail: i64,
        long: bool,
    ) -> Option<Self> {
        let prev = last.filter(|r| t < r.e);
        let mut end = prev.map_or(t + tail, |r| r.e.max(t + tail).min(r.s + 120 * US));
        let base = ids
            .iter()
            .rev()
            .find(|&&k| k <= t - history)
            .copied()
            .or_else(|| ids.front().copied())?;
        let mut start = match prev {
            Some(r) if long => base.min(r.s),
            Some(r) => r.s,
            None => base,
        };
        if end > start + 120 * US {
            start = ids
                .iter()
                .copied()
                .find(|&k| k >= end - 120 * US && k <= t)
                .or_else(|| ids.back().copied())?;
            end = end.min(start + 120 * US);
        }
        if start > t || end < t || start >= end {
            return None;
        }
        let mut marks = prev.map(|r| r.marks.clone()).unwrap_or_default();
        marks.push(t);
        Some(Self {
            s: start,
            e: end,
            marks,
        })
    }
}
#[derive(Default, Serialize, Clone)]
pub struct Status {
    pub active: bool,
    pub replay: bool,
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
    pub tx: Sender<(String, i64)>,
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
        let (send, rx) = crossbeam_channel::unbounded();
        let handle = thread::spawn(move || {
            Controller::run(s, source, cmd, send.clone(), initial, out, budget);
            let _ = send.send(Update::Done);
        });
        Self {
            tx,
            rx,
            handle: Some(handle),
        }
    }
    pub fn send(&self, c: &str, t: i64) {
        let _ = self.tx.try_send((c.to_owned(), t));
    }
    pub fn stop(&mut self) {
        let _ = self.tx.send(("stop".into(), now()));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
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
        let _ = self.updates.send(Update::Info(s));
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
    fn start_writer(&mut self) {
        let (tx, rx) = bounded(768);
        self.writer = Some(tx);
        let job = self.job();
        let out = self.out.clone();
        thread::spawn(move || {
            let _ = out.send(job.record(rx));
        });
    }
    fn close_writer(&mut self) {
        self.cut = None;
        self.pending_audio.clear();
        if let Some(tx) = self.writer.take() {
            let _ = tx.send_timeout(Write::Finish, Duration::from_secs(2));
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
        if self.running_from.is_none() {
            if !p.idr() || !self.ready() {
                return;
            }
            if self.writer.is_none() {
                self.start_writer()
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
        self.written = self.written.max(t + p.d);
    }
    fn push(&mut self, p: Packet) {
        self.last[p.i as usize] = p.t + p.d;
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
            if self.tracks.iter().any(|s| self.last[s.i as usize] < t) && now < t + US {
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
    fn sweep(&mut self) {
        let cutoff = if self.status.replay {
            self.last[0] - (self.cfg.before.max(self.cfg.long) + 1) * US
        } else {
            i64::MAX
        };
        trim_history(
            &mut self.ids,
            &mut self.ring,
            &self.requests,
            &self.budget,
            cutoff,
            tail_reserve(self.cfg.mbps, self.cfg.after),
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
    fn mark(&mut self, t: i64, long: bool) {
        if !self.status.replay {
            self.note("Сначала включите мгновенный повтор");
            return;
        }
        let before = if long { self.cfg.long } else { self.cfg.before };
        let tail = self.cfg.after;
        let reserve = tail_reserve(self.cfg.mbps, tail);
        if self.budget.used() + reserve > LIMIT {
            // A burst can arrive between ticks. Reclaim unpinned GOPs before
            // selecting the start IDR, never after accepting a request.
            self.sweep();
        }
        let last = self.requests.back();
        let merge = last.is_some_and(|r| t < r.e);
        if self.last[0] + 2 * US < t || !self.ready() {
            self.note("Буфер ещё не готов или окно свёрнуто");
            return;
        }
        let Some(r) = Request::mark(last, &self.ids, t, before * US, tail * US, long) else {
            self.note("Буфер ещё не готов");
            return;
        };
        if self.budget.used() + reserve > LIMIT
            || (!merge && self.jobs.load(Ordering::Acquire) + self.requests.len() >= 4)
        {
            self.note("Недостаточно места в буфере для нового запроса");
            return;
        }
        let short = if t - r.s + 100_000 < before * US {
            format!(" · история {} с", (t - r.s) / US)
        } else {
            String::new()
        };
        let wait = (r.e - t + US - 1) / US;
        if merge {
            self.requests.pop_back();
        }
        self.requests.push_back(r);
        if wait == 0 {
            self.note(format!("Сохраняю клип{short}"))
        } else {
            self.note(format!("Момент отмечен · ещё {wait} с{short}"))
        }
    }
    fn export(&mut self, force: bool, t: i64) {
        let limit = self
            .tracks
            .iter()
            .map(|x| self.last[x.i as usize])
            .min()
            .unwrap_or_default();
        while self
            .requests
            .front()
            .is_some_and(|r| force || r.e <= limit || t > r.e + 3 * US)
        {
            let r = self.requests.pop_front().unwrap();
            let end = r.e.min(self.last[0]);
            let mut list = self
                .ring
                .iter()
                .filter(|p| p.t >= r.s && p.t < end && p.t + p.d <= r.s + 120 * US)
                .cloned()
                .collect::<Vec<_>>();
            let marks = r.marks.into_iter().map(|t| t - r.s).collect();
            let job = self.job();
            let out = self.out.clone();
            let jobs = self.jobs.clone();
            jobs.fetch_add(1, Ordering::AcqRel);
            thread::spawn(move || {
                list.sort_by_key(|p| (p.t, p.i));
                let result = job.clip(list, r.s, marks);
                jobs.fetch_sub(1, Ordering::AcqRel);
                let _ = out.send(result);
            });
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
                    self.note("Повтор выключен")
                } else {
                    self.replay_from = t;
                    self.note("Мгновенный повтор включён")
                }
            }
            "clip" | "long" => self.mark(t, c == "long"),
            "record" => {
                if self.status.recording {
                    if self.writer.is_none() {
                        self.close_writer();
                        self.note("Запись отменена до первого ключевого кадра");
                    } else {
                        if self.status.paused {
                            self.close_writer()
                        } else {
                            self.cut = Some((t, false));
                        }
                        self.note("Завершаю запись")
                    }
                } else {
                    self.rec_start = t;
                    self.written = 0;
                    self.status.recording = true;
                    self.note("Запись включена")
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
                    let _ = w.try_send(Write::Mark(self.written));
                    self.note("Метка добавлена")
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
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = bounded(1024);
        let mut threads = vec![];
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
            threads.push(native::spawn(
                source.clone(),
                s.clone(),
                audio,
                tx.clone(),
                stop.clone(),
                budget.clone(),
            ));
        }
        drop(tx);
        let mut ends = threads.len();
        let mut stopping = false;
        let timer = crossbeam_channel::tick(Duration::from_millis(100));
        while ends > 0 {
            select! {
                recv(cmd)->a=>if !stopping{
                    if let Ok((k,t))=a{stopping=c.act(&k,t)}else{stopping=true}
                },
                recv(rx)->a=>match a{
                    Ok(Msg::Track(tr))=>{c.tracks.push(tr);c.tracks.sort_by_key(|x|x.i);}
                    Ok(Msg::Packet(p))=>c.push(p),
                    Ok(Msg::Event(k,v,text))=>match k{
                        -1|1=>{c.note(text);stopping=true;}
                        2=>c.status.drops+=v,
                        3..=5=>c.status.peaks[k as usize-3]=v,
                        _=>log(&text)
                    },
                    Ok(Msg::End)=>{ends-=1;stopping=true}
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
                    let _=c.updates.send(Update::State(c.status.clone()));
                }
            }
            if stopping {
                stop.store(true, Ordering::Release)
            }
        }
        c.export(true, now());
        c.close_writer();
        for t in threads {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ids() -> VecDeque<i64> {
        (0..=100).map(|t| t * US).collect()
    }
    fn mark(r: Option<&Request>, t: i64, history: i64) -> Request {
        Request::mark(r, &ids(), t * US, history * US, 5 * US, history > 30).unwrap()
    }
    #[test]
    fn chain() {
        let a = mark(None, 100, 30);
        let b = mark(Some(&a), 103, 30);
        let c = mark(Some(&b), 107, 30);
        assert_eq!((c.s, c.e), (70 * US, 112 * US));
        assert_eq!(c.marks.len(), 3);
        assert_eq!(mark(Some(&a), 105, 30).s, 75 * US);
    }
    #[test]
    fn extended() {
        let b = mark(Some(&mark(None, 100, 30)), 103, 90);
        assert_eq!((b.s, b.e), (13 * US, 108 * US));
    }
    #[test]
    fn cap_and_zero() {
        let a = Request {
            s: 69400000,
            e: 189 * US,
            marks: vec![100 * US],
        };
        assert_eq!(mark(Some(&a), 188, 30).e, 189400000);
        assert_eq!(
            Request::mark(None, &ids(), 100 * US, 30 * US, 0, false)
                .unwrap()
                .e,
            100 * US
        );
        assert!(Request::mark(None, &VecDeque::new(), US, 30 * US, 0, false).is_none());
    }
    #[test]
    fn incomplete() {
        let r = Request::mark(
            None,
            &VecDeque::from([88 * US]),
            100 * US,
            90 * US,
            5 * US,
            true,
        )
        .unwrap();
        assert_eq!(r.e - r.s, 17 * US);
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
        for (rate, tail, expected) in [(25, 5, 28_350_000), (80, 30, 393_600_000)] {
            let reserve = tail_reserve(rate, tail);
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
            let req = Request::mark(None, &ids, 3 * US, 30 * US, tail * US, false).unwrap();
            assert_eq!(req.s, 2 * US);
            assert_eq!(req.e, (3 + tail) * US);
        }
    }
    #[test]
    fn pending_clips_pin_the_earliest_idr() {
        let reserve = tail_reserve(80, 30);
        let budget = Budget::default();
        budget.0.store(LIMIT - reserve, Ordering::Relaxed);
        let (mut ids, mut ring) = history(&budget);
        let exporting = ring[0].clone();
        let mut pending = VecDeque::from([
            Request::mark(None, &ids, 2 * US, US, 0, false).unwrap(),
            Request::mark(None, &ids, 3 * US, US, 0, false).unwrap(),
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
