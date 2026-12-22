//! Optional motion check in a bounded window around the playhead.
use anyhow::{Context, Result, ensure};
use std::{path::Path, sync::atomic::AtomicBool, time::Duration};
use void_storage::{INPUT_FORMATS, process::run_cancellable, tool};
use void_ui::ImageCheck;

const PIXELS: usize = 80 * 46;
const SAMPLES: u32 = 8;
const WINDOW: u32 = 32;

pub(super) fn origin(position: f64, duration: f64) -> f64 {
    if !position.is_finite() || !duration.is_finite() {
        return 0.;
    }
    // Center on the playhead. Always include the whole clip if it fits.
    let span = f64::from(WINDOW);
    (position - span / 2.).clamp(0., (duration - span).max(0.))
}

fn summarize(data: &[u8], from: f64) -> Result<ImageCheck> {
    let (frames, remainder) = data.as_chunks::<PIXELS>();
    let count = u32::try_from(frames.len())?;
    ensure!(
        remainder.is_empty() && (2..=SAMPLES * WINDOW).contains(&count),
        "Мало кадров для проверки движения"
    );
    let mut first = frames.first().context("Нет видеокадров")?;
    let mut start = 0;
    let mut longest = 0;
    let mut still = 0;
    for (i, frame) in (0_u32..).zip(frames) {
        // Compare against the start of a run so a slow pan cannot accumulate
        // indefinitely as a series of tiny sub-threshold differences.
        let difference: u32 =
            frame.iter().zip(first).map(|(&a, &b)| u32::from(a.abs_diff(b))).sum();
        if difference > u32::try_from(PIXELS / 3)? {
            first = frame;
            start = i;
        }
        if i - start > longest {
            longest = i - start;
            still = start;
        }
    }
    let time = |n| f64::from(n) / f64::from(SAMPLES);
    Ok(ImageCheck::Ready {
        from,
        to: from + time(count),
        still_at: from + time(still),
        // Measure between observations. One sample alone is not a freeze.
        still_secs: time(longest),
    })
}

pub(super) fn measure(path: &Path, from: f64, stop: &AtomicBool) -> Result<ImageCheck> {
    let raw = run_cancellable(
        tool("ffmpeg")?
            .args([
                "-nostdin",
                "-v",
                "error",
                "-xerror",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                INPUT_FORMATS,
                "-threads",
                "2",
                "-filter_threads",
                "1",
                "-ss",
                &format!("{from:.6}"),
                "-i",
            ])
            .arg(path)
            .args([
                "-map",
                "0:V:0",
                "-an",
                "-sn",
                "-dn",
                "-t",
                &WINDOW.to_string(),
                "-vf",
                &format!("fps={SAMPLES},scale=80:46:flags=area,format=gray"),
                "-frames:v",
                &(WINDOW * SAMPLES).to_string(),
                "-threads:v",
                "1",
                "-pix_fmt",
                "gray",
                "-f",
                "rawvideo",
                "-",
            ]),
        Duration::from_secs(20),
        stop,
    )?;
    summarize(&raw, from)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::{path::PathBuf, sync::atomic::Ordering};

    #[test]
    fn window_follows_the_playhead_but_never_exceeds_the_clip() {
        for (at, total, want) in
            [(20., 30., 0.), (35., 100., 19.), (99., 100., 68.), (f64::NAN, 10., 0.)]
        {
            assert!((origin(at, total) - want).abs() < 1e-9);
        }
    }

    #[test]
    fn static_region_and_slow_movement_are_distinct() -> Result<()> {
        let mut data = Vec::new();
        for level in (0..8).chain([8; 17]).chain(9..16) {
            data.extend([level; PIXELS]);
        }
        let ImageCheck::Ready { still_at, still_secs, from, to } = summarize(&data, 20.)? else {
            anyhow::bail!("No result from picture comparison")
        };
        assert!((from - 20.).abs() < 1e-9 && (to - 24.).abs() < 1e-9);
        assert!((still_at - 21.).abs() < 1e-9 && (still_secs - 2.).abs() < 1e-9);
        let mut slow = [0; PIXELS];
        data.clear();
        for i in 0..40 {
            slow[i * 10..i * 10 + 10].fill(64);
            data.extend(slow);
        }
        let ImageCheck::Ready { still_secs, .. } = summarize(&data, 0.)? else {
            anyhow::bail!("No result from picture comparison")
        };
        assert!(still_secs < 0.5);
        assert!(summarize(&data[1..], 0.).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg and VOID_TEST_MEDIA"]
    fn motion_scan_decodes_a_real_file_and_respects_cancellation() -> Result<()> {
        let path = PathBuf::from(std::env::var_os("VOID_TEST_MEDIA").context("VOID_TEST_MEDIA")?);
        let stop = AtomicBool::new(false);
        let result = measure(&path, 0., &stop)?;
        eprintln!("motion check {result:?}");
        let ImageCheck::Ready { to, still_secs, .. } = result else {
            anyhow::bail!("No result from picture comparison")
        };
        assert!((1.0..=32.).contains(&to));
        assert!(still_secs < to);
        stop.store(true, Ordering::Release);
        assert!(measure(&path, 0., &stop).is_err());
        Ok(())
    }
}
