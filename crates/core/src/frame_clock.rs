// Module: void-core::frame_clock
// Purpose: Rational microsecond frame-rate pacer preventing cumulative rounding drift.
// Key items: FrameClock, FrameClock::ready.
// Notes: Rejects non-monotonic timestamps and burst frames within half a frame interval while locking cadence cleanly to target fps (e.g., 30 or 60).

#[derive(Debug, Clone, Copy)]
pub struct FrameClock {
    fps: i64,
    next: i64,
    previous: Option<i64>,
}

impl FrameClock {
    const PERIOD: i64 = 1_000_000;

    #[must_use]
    pub const fn new(fps: i64) -> Self {
        Self { fps: if fps > 0 { fps } else { 1 }, next: 0, previous: None }
    }

    #[must_use]
    pub const fn started(&self) -> bool {
        self.previous.is_some()
    }

    #[must_use]
    pub fn ready(&self, pts_us: i64) -> bool {
        if pts_us < 0 {
            return false;
        }
        let Some(prev) = self.previous else {
            return true;
        };
        if pts_us <= prev {
            return false;
        }
        let scaled = i128::from(pts_us).saturating_mul(i128::from(self.fps));
        let delta_scaled =
            i128::from(pts_us.saturating_sub(prev)).saturating_mul(i128::from(self.fps));
        let period = i128::from(Self::PERIOD);
        // Choose the closest output time slot. A source at 60 Hz with ±3 ms
        // jitter must not lose every early frame and fall to 30 Hz.
        scaled.saturating_add(period / 2) >= i128::from(self.next) && delta_scaled >= period / 2
    }

    pub const fn submit(&mut self, pts_us: i64) {
        let now = pts_us.saturating_mul(self.fps);
        if !self.started() || now.saturating_sub(self.next) >= Self::PERIOD {
            self.next = now;
        }
        self.next = self.next.saturating_add(Self::PERIOD);
        self.previous = Some(pts_us);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixty_fps_has_no_cumulative_drift() {
        let mut clock = FrameClock::new(60);
        let mut accepted = 0;
        for step in 0..72_000_i64 {
            let pts_us = step * 1_000_000 / 120;
            if clock.ready(pts_us) {
                clock.submit(pts_us);
                accepted += 1;
            }
        }
        assert!((35_999..=36_001).contains(&accepted), "accepted={accepted}");
    }

    #[test]
    fn rejects_non_monotonic_and_bursts() {
        let mut clock = FrameClock::new(60);
        assert!(clock.ready(0));
        clock.submit(0);
        assert!(!clock.ready(-1));
        assert!(!clock.ready(0));
        assert!(!clock.ready(4_000));
        assert!(clock.ready(100_000));
        clock.submit(100_000);
        assert!(!clock.ready(105_000));
        assert!(clock.ready(116_700));
    }

    #[test]
    fn keeps_jittered_vsync_and_paces_fast_displays() {
        for hz in [60, 120, 144, 165, 240] {
            let mut clock = FrameClock::new(60);
            let mut accepted = 0;
            for step in 0..hz * 30 {
                let jitter = if hz == 60 { (step * 5 % 7 - 3) * 1000 } else { 0 };
                let pts = 10_000 + step * 1_000_000 / hz + jitter;
                if clock.ready(pts) {
                    clock.submit(pts);
                    accepted += 1;
                }
            }
            assert!((1799..=1801).contains(&accepted), "{hz} Hz gave {accepted}");
        }
    }
}
