//! Native boundary. Only owned data and messages pass between capture threads.
use crate::{Budget, Packet, Settings, Source, Track};
use crossbeam_channel::Sender;
use serde_json::{Value, json};
use std::{
    ffi::{c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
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
        exclude_overlay: usize,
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
    pub fn vr_single(show_overlay: i32) -> i32;
    fn vr_free(path: *const u16) -> u64;
    fn vr_front() -> i32;
    fn vr_alive(pid: u32) -> i32;
    pub fn vr_tray(mode: i32);
    pub fn vr_notice_target(target: usize, display: i32);
    pub fn vr_notice(t: *const u16) -> i32;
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
    let path = wide(&dir.to_string_lossy());
    // SAFETY: the OS consumes the NUL-terminated directory in this call only.
    let bytes = unsafe { vr_free(path.as_ptr()) };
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
const MAX_WIDE: usize = 32_768;
const MAX_MESSAGE: usize = 16_384;

// SAFETY: A non-null pointer must remain valid for reads through its first
// NUL or MAX_WIDE code units. A cap cannot validate arbitrary foreign memory.
unsafe fn string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    for len in 0..MAX_WIDE {
        // SAFETY: The enumeration contract keeps the string alive for this call.
        if unsafe { *p.add(len) } == 0 {
            // SAFETY: All len UTF-16 code units have been read above.
            return String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) });
        }
    }
    String::new()
}

unsafe fn message(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    let bytes = p.cast::<u8>();
    for len in 0..MAX_MESSAGE {
        // SAFETY: The adapter provides a live, NUL-terminated UTF-8 message.
        if unsafe { *bytes.add(len) } == 0 {
            // SAFETY: The prefix was just scanned. Return an owned copy.
            return String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(bytes, len) })
                .into_owned();
        }
    }
    "Слишком длинное сообщение устройства".into()
}
pub fn sources() -> Vec<Source> {
    extern "C" fn add(p: Ptr, hwnd: usize, pid: u32, m: i32, name: *const u16, path: *const u16) {
        if p.is_null() || name.is_null() {
            return;
        }
        // SAFETY: Synchronous enumeration has exclusive access to the vector
        // supplied below. The adapter owns the strings until add returns.
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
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
                exclude_overlay: 0,
                pid,
                monitor: m != 0,
                name: string(name),
                path,
                exe,
            });
        }));
    }
    let mut v = vec![];
    // SAFETY: callbacks do not outlive this call.
    unsafe { vr_sources((&raw mut v).cast(), add) }
    v
}
pub fn mics() -> Vec<Value> {
    extern "C" fn add(p: Ptr, id: *const u16, n: *const u16) {
        if p.is_null() || id.is_null() || n.is_null() {
            return;
        }
        // SAFETY: Synchronous enumeration has exclusive access to the vector.
        // Both UTF-16 strings live through this invocation.
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
            let id = string(id);
            if !id.is_empty() {
                (*p.cast::<Vec<Value>>()).push(json!({"id":id,"name":string(n)}));
            }
        }));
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
}
struct Context {
    tx: Sender<Msg>,
    stop: Arc<AtomicBool>,
    budget: Budget,
}
impl Drop for Context {
    fn drop(&mut self) {
        // Stop sibling capture workers even on unwind. Dropping the last
        // sender ends the controller's receive loop after queued media drains.
        self.stop.store(true, Ordering::Release);
    }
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
// The only non-null context is the address passed by Context::sink. Both
// C++ entry points return only after their last callback. No pointer escapes.
fn callback(p: Ptr, f: impl FnOnce(&Context)) {
    if p.is_null() {
        return;
    }
    // SAFETY: synchronous calls borrow the live Context on the worker stack.
    let cx = unsafe { &*p.cast::<Context>() };
    if catch_unwind(AssertUnwindSafe(|| f(cx))).is_err() {
        cx.stop.store(true, Ordering::Release);
    }
}
extern "C" fn stopped(p: Ptr) -> i32 {
    if p.is_null() {
        return 1;
    }
    // SAFETY: Context::sink supplies its own address to the blocking call.
    unsafe { &*p.cast::<Context>() }
        .stop
        .load(Ordering::Acquire) as i32
}
extern "C" fn config(p: Ptr, i: i32, extra: *const u8, n: i32, w: i32, h: i32) {
    callback(p, |cx| {
        if !(0..5).contains(&i) || n <= 0 || n > 1048576 || extra.is_null() || w <= 0 || h <= 0 {
            cx.emit(Msg::Event(-1, 0, "Нет параметров кодировщика".into()));
            return;
        }
        // SAFETY: encoder extradata is valid for n bytes through the callback.
        let extra = unsafe { std::slice::from_raw_parts(extra, n as usize) }.to_vec();
        cx.emit(Msg::Track(Track { i, w, h, extra }));
    });
}
extern "C" fn packet(p: Ptr, i: i32, t: i64, d: i64, key: i32, bytes: *const u8, n: i32) {
    callback(p, |cx| {
        if bytes.is_null()
            || !(0..5).contains(&i)
            || n <= 0
            || n > 32 * 1024 * 1024
            || t < 0
            || t.checked_add(d.max(1)).is_none()
        {
            if !cx.stop.swap(true, Ordering::AcqRel) {
                cx.emit(Msg::Event(-1, 0, "Некорректный пакет кодировщика".into()));
            }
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
    });
}
extern "C" fn event(p: Ptr, k: i32, v: i32, s: *const c_char) {
    callback(p, |cx| {
        // SAFETY: the adapter keeps the NUL-terminated message alive until return.
        let text = unsafe { message(s) };
        cx.emit(Msg::Event(k, v, text))
    });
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
                    source.exclude_overlay,
                )
            }
        };
        if result != 0 {
            crate::log(&format!("worker returned {result} audio={audio}"));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_callbacks_stop_without_dereferencing() {
        let p = std::ptr::null_mut();
        assert_eq!(stopped(p), 1);
        config(p, 0, std::ptr::null(), 3, 10, 10);
        packet(p, 0, 0, 1, 0, std::ptr::null(), 1);
        event(p, -1, 0, std::ptr::null());
    }

    #[test]
    fn string_limits_reject_unterminated_input() {
        let valid = wide("Окно");
        let long = vec![65_u16; MAX_WIDE];
        let msg = vec![65 as c_char; MAX_MESSAGE];
        // SAFETY: valid is terminated, long and msg span the exact scan limits.
        unsafe {
            assert_eq!(string(valid.as_ptr()), "Окно");
            assert!(string(long.as_ptr()).is_empty());
            assert!(string(std::ptr::null()).is_empty());
            assert!(message(msg.as_ptr()).len() < MAX_MESSAGE);
            assert!(message(std::ptr::null()).is_empty());
        }
    }

    #[test]
    fn packet_errors_stop_workers_and_release_senders() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let stop = Arc::new(AtomicBool::new(false));
        let ctx = Context {
            tx,
            stop: stop.clone(),
            budget: Budget::default(),
        };
        let sink = ctx.sink();
        let bytes = [1_u8];
        (sink.packet)(sink.ctx, -1, 1, 10, 0, bytes.as_ptr(), 1);
        assert!(stop.load(Ordering::Acquire));
        assert!(matches!(rx.try_recv(), Ok(Msg::Event(-1, _, _))));
        drop(ctx);
        assert!(rx.recv().is_err());
    }
}
