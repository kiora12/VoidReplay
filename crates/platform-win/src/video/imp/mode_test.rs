//! Opt-in GPU test. No files, audio, hooks, user configuration or display changes.
//! Simulate the fullscreen predicate, never the source APIs or encoder.
use super::{Arc, CaptureEvent, Ordering, Settings, WorkerSink, monitor::Presentation, run_with};
use crate::capture::CaptureMsg;
use std::time::{Duration, Instant};

thread_local! {
    static OLD_WIDTH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub(super) fn count_desktop_read() {
    READS.set(READS.get().saturating_add(1));
}

// One stale descriptor on the test capture thread, never a real display change.
// Only report a smaller allocation so the actual bounds check rejects it.
pub(super) fn simulate_old_width(desc: &mut super::D3D11_TEXTURE2D_DESC) {
    if OLD_WIDTH.replace(false) {
        desc.Width = desc.Width.saturating_mul(3) / 4;
    }
}

#[test]
#[ignore = "requires an explicitly chosen, moving SDR display"]
fn switch_monitor_backends() -> Result<(), Box<dyn std::error::Error>> {
    let Ok(chosen) = std::env::var("VOID_TEST_OUTPUT") else { return Ok(()) };
    let monitor = crate::desktop::sources()
        .into_iter()
        .find(|s| s.monitor && s.id == chosen)
        .ok_or("Select a connected monitor by its source ID")?;
    let settings = Settings {
        audio: "off".into(),
        width: 1920,
        height: 1080,
        fps: 60,
        share_overlay: true,
        source: chosen,
        ..Settings::default()
    };
    let (tx, rx) = crossbeam_channel::bounded(64);
    let stop = Arc::default();
    let sink = WorkerSink::for_test(tx, Arc::clone(&stop));
    let benchmark = std::env::var("VOID_TEST_DXGI_BENCH").as_deref() == Ok("1");
    let worker = std::thread::spawn(move || {
        let mut start = None;
        let mut injected = false;
        let result = run_with(&sink, &monitor, &settings, |_| {
            if benchmark {
                return Presentation::Exclusive;
            }
            let time = start.get_or_insert_with(Instant::now).elapsed().as_millis();
            if time >= 4250 && !injected {
                OLD_WIDTH.set(true);
                injected = true;
            }
            match time {
                0..800 => Presentation::Desktop,
                1600..3600 => Presentation::Exclusive,
                _ => Presentation::Borderless,
            }
        });
        println!("DXGI reads {}", READS.get());
        result
    });
    let started = Instant::now();
    let mut pts: Option<i64> = None;
    let mut intervals = Vec::new();
    let mut monotonic = true;
    let mut counts = vec![];
    let mut modes = vec![];
    let mut tracks = 0;
    while started.elapsed() < Duration::from_secs(6) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(CaptureMsg::Packet(packet)) => {
                monotonic &= pts.is_none_or(|t| t < packet.pts_us);
                if let Some(last) = pts {
                    intervals.push(packet.pts_us.saturating_sub(last));
                }
                pts = Some(packet.pts_us);
                if let Some(count) = counts.last_mut() {
                    *count += 1;
                }
            }
            Ok(CaptureMsg::Track(_)) => tracks += 1,
            Ok(CaptureMsg::Event(CaptureEvent::Log(log))) => {
                let dxgi = log.starts_with("DXGI · полноэкранный захват");
                if dxgi || log.starts_with("WGC · сеанс") || log.starts_with("WGC · Windows")
                {
                    modes.push(dxgi);
                    counts.push(0);
                }
                println!("{log}");
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            _ => {}
        }
    }
    stop.store(true, Ordering::Release);
    worker.join().map_err(|_| "capture thread failed")??;
    println!("video packets per session {counts:?}");
    if benchmark {
        assert_eq!(modes, [true]);
        intervals.sort_unstable();
        println!(
            "DXGI P99 {:?} us, max {:?} us",
            intervals.get(intervals.len() * 99 / 100),
            intervals.last()
        );
    } else {
        assert_eq!(modes, [false, true, false, false]);
    }
    assert!(counts.iter().all(|count| *count >= 3));
    assert!(monotonic);
    assert_eq!(tracks, 1);
    Ok(())
}
