//! Native boundary. Only owned data and messages pass between capture threads.
use crate::{Budget, Packet, Settings, Source, Track};
use crossbeam_channel::Sender;
use serde_json::{Value, json};
use std::{
    ffi::{CStr, c_char, c_void},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
type Ptr = *mut c_void;
#[repr(C)]
struct Sink {
    ctx: Ptr,
    stopped: extern "C" fn(Ptr) -> i32,
    config: extern "C" fn(Ptr, i32, *const u8, i32, i32, i32),
    packet: extern "C" fn(Ptr, i32, i64, i64, i32, *const u8, i32),
    event: extern "C" fn(Ptr, i32, i32, *const c_char),
}
unsafe extern "C" {
    fn vr_video(
        s: Sink,
        hwnd: usize,
        monitor: i32,
        w: i32,
        h: i32,
        fps: i32,
        bitrate: i32,
        fast: i32,
    ) -> i32;
    fn vr_audio(
        s: Sink,
        pid: u32,
        mic: *const u16,
        chat: u32,
        separate: i32,
        mix: i32,
        mic_rate: i32,
        chat_rate: i32,
        game: i32,
        mic_level: i32,
        chat_level: i32,
    ) -> i32;
    fn vr_mics(ctx: Ptr, cb: extern "C" fn(Ptr, *const u16, *const u16));
    fn vr_sources(ctx: Ptr, cb: extern "C" fn(Ptr, usize, u32, i32, *const u16, *const u16));
    fn vr_now() -> i64;
    pub fn vr_desktop(hwnd: usize, diagnostic: i32, wake: extern "C" fn()) -> i32;
    pub fn vr_test_open();
    pub fn vr_test_click(root: usize, x: i32, y: i32, browser_pid: u32) -> i32;
    pub fn vr_activate();
    pub fn vr_monitor(target: usize, display: i32) -> isize;
    pub fn vr_single() -> i32;
    fn vr_free(path: *const u16) -> u64;
    fn vr_front() -> i32;
    fn vr_alive(pid: u32) -> i32;
    pub fn vr_tray(mode: i32);
    pub fn vr_notice(t: *const u16);
    pub fn vr_desktop_end();
    pub fn vr_poll(ts: *mut i64) -> i32;
    pub fn vr_bind(keys: *const u32, hwnd: usize, global: i32, edit: i32, test: i32) -> u32;
}
pub fn now() -> i64 {
    // SAFETY: QPC is process independent and has no pointer inputs.
    unsafe { vr_now() }
}
pub fn free_space(path: &std::path::Path) -> Option<u64> {
    let dir = path.ancestors().find(|f| f.is_dir())?;
    // SAFETY: the OS consumes the NUL-terminated directory in this call only.
    let bytes = unsafe { vr_free(wide(&dir.to_string_lossy()).as_ptr()) };
    (bytes != u64::MAX).then_some(bytes)
}
pub fn foreground() -> bool {
    // SAFETY: called after the panel is created, on its own UI thread.
    unsafe { vr_front() != 0 }
}
pub fn alive(pid: u32) -> bool {
    // SAFETY: process handle is acquired and released within vr_alive.
    unsafe { vr_alive(pid) != 0 }
}
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
unsafe fn string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    // SAFETY: Win32 enumeration callbacks supply a live, NUL-terminated UTF-16 string.
    unsafe {
        while *p.add(len) != 0 {
            len += 1
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}
pub fn sources() -> Vec<Source> {
    extern "C" fn add(p: Ptr, hwnd: usize, pid: u32, m: i32, name: *const u16, path: *const u16) {
        // SAFETY: synchronous enumeration has exclusive access to this vector.
        unsafe {
            let path = string(path);
            let exe = std::path::Path::new(&path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let id = if m == 0 {
                format!("w:{pid}:{hwnd}")
            } else {
                format!("m:{hwnd}")
            };
            (*p.cast::<Vec<Source>>()).push(Source {
                id,
                hwnd,
                pid,
                monitor: m != 0,
                name: string(name),
                path,
                exe,
            });
        }
    }
    let mut v = vec![];
    // SAFETY: callbacks do not outlive this call.
    unsafe { vr_sources((&raw mut v).cast(), add) }
    v
}
pub fn mics() -> Vec<Value> {
    extern "C" fn add(p: Ptr, id: *const u16, n: *const u16) {
        // SAFETY: synchronous enumeration passes two valid UTF-16 strings.
        unsafe { (*p.cast::<Vec<Value>>()).push(json!({"id":string(id),"name":string(n)})) }
    }
    let mut v = vec![];
    // SAFETY: v remains on this stack for the entire call.
    unsafe { vr_mics((&raw mut v).cast(), add) }
    v
}
pub enum Msg {
    Packet(Packet),
    Track(Track),
    Event(i32, i32, String),
    End,
}
struct Context {
    tx: Sender<Msg>,
    stop: Arc<AtomicBool>,
    budget: Budget,
}
impl Context {
    fn emit(&self, v: Msg) {
        if self
            .tx
            .send_timeout(v, std::time::Duration::from_millis(100))
            .is_err()
        {
            self.stop.store(true, Ordering::Release);
        }
    }
    fn sink(&self) -> Sink {
        Sink {
            ctx: std::ptr::from_ref(self).cast_mut().cast(),
            stopped,
            config,
            packet,
            event,
        }
    }
}
// SAFETY: every callback receives &Context from sink() on the blocking worker's stack.
// Both C++ entry points return only after their last callback. No pointer is retained.
extern "C" fn stopped(p: Ptr) -> i32 {
    unsafe { &*p.cast::<Context>() }
        .stop
        .load(Ordering::Acquire) as i32
}
extern "C" fn config(p: Ptr, i: i32, extra: *const u8, n: i32, w: i32, h: i32) {
    let cx = unsafe { &*p.cast::<Context>() };
    if !(0..5).contains(&i) || n <= 0 || n > 1048576 || extra.is_null() {
        cx.emit(Msg::Event(-1, 0, "Нет параметров кодировщика".into()));
        return;
    }
    // SAFETY: encoder extradata is valid for n bytes through the callback.
    let extra = unsafe { std::slice::from_raw_parts(extra, n as usize) }.to_vec();
    cx.emit(Msg::Track(Track { i, w, h, extra }));
}
extern "C" fn packet(p: Ptr, i: i32, t: i64, d: i64, key: i32, bytes: *const u8, n: i32) {
    let cx = unsafe { &*p.cast::<Context>() };
    if bytes.is_null() || !(0..5).contains(&i) || n <= 0 || n > 32 * 1024 * 1024 {
        return;
    }
    // SAFETY: AVPacket.data is readable until callback returns. Copy compressed bytes once.
    let data = unsafe { std::slice::from_raw_parts(bytes, n as usize) };
    if let Some(data) = cx.budget.allocate(data) {
        cx.emit(Msg::Packet(Packet {
            i,
            t,
            d: d.max(1),
            key: key != 0,
            data,
        }));
    } else if !cx.stop.swap(true, Ordering::AcqRel) {
        cx.emit(Msg::Event(
            -1,
            0,
            "Буфер переполнен. Сохранена доступная часть.".into(),
        ));
    }
}
extern "C" fn event(p: Ptr, k: i32, v: i32, s: *const c_char) {
    let cx = unsafe { &*p.cast::<Context>() };
    // SAFETY: adapter sends a NUL-terminated UTF-8 message valid for this call.
    let text = if s.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
    };
    cx.emit(Msg::Event(k, v, text))
}
pub fn spawn(
    source: Source,
    s: Settings,
    audio: bool,
    tx: Sender<Msg>,
    stop: Arc<AtomicBool>,
    budget: Budget,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let ctx = Context { tx, stop, budget };
        let mic = wide(&s.mic);
        // SAFETY: vr.h and repr(C) agree. The strings and context remain live throughout.
        let result = unsafe {
            if audio {
                vr_audio(
                    ctx.sink(),
                    if s.audio == "system" { 0 } else { source.pid },
                    mic.as_ptr(),
                    s.chat,
                    s.separate as i32,
                    s.bitrates[0],
                    s.bitrates[1],
                    s.bitrates[2],
                    s.volumes[0],
                    s.volumes[1],
                    s.volumes[2],
                )
            } else {
                vr_video(
                    ctx.sink(),
                    source.hwnd,
                    source.monitor as i32,
                    s.width,
                    s.height,
                    s.fps,
                    s.mbps * 1_000_000,
                    s.fast_nvenc as i32,
                )
            }
        };
        if result != 0 {
            crate::log(&format!("worker returned {result} audio={audio}"));
        }
        let _ = ctx.tx.send(Msg::End);
    })
}
