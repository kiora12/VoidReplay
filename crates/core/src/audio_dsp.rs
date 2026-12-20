// Module: void-core::audio_dsp
// Purpose: Fixed-size PCM tick alignment ring buffer and stereo lookahead peak limiter for audio mixing.
// Key items: StereoFrame, PcmAlignmentWindow, StereoLookaheadLimiter.
// Notes: Uses circular indexing relative to frame tick numbers, returns silence for missing/out-of-window ticks, and applies smooth release peak attenuation.

pub const AUDIO_SAMPLE_RATE: usize = 48_000;
pub const AUDIO_BLOCK_FRAMES: usize = 1024;

pub type StereoFrame = [f32; 2];

#[derive(Debug, Clone, Copy)]
struct AlignmentCell {
    tick: i64,
    value: StereoFrame,
}

impl Default for AlignmentCell {
    fn default() -> Self {
        Self { tick: -1, value: [0.0, 0.0] }
    }
}

#[derive(Debug, Clone)]
pub struct PcmAlignmentWindow {
    ring: Vec<AlignmentCell>,
}

impl Default for PcmAlignmentWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl PcmAlignmentWindow {
    #[must_use]
    pub fn new() -> Self {
        Self { ring: vec![AlignmentCell::default(); AUDIO_SAMPLE_RATE] }
    }

    fn slot_index(&self, tick: i64) -> Option<usize> {
        if tick < 0 || self.ring.is_empty() {
            return None;
        }
        let len = i64::try_from(self.ring.len()).ok()?;
        usize::try_from(tick % len).ok()
    }

    pub fn put(&mut self, tick: i64, frame: StereoFrame) {
        if let Some(idx) = self.slot_index(tick)
            && let Some(cell) = self.ring.get_mut(idx)
        {
            *cell = AlignmentCell { tick, value: frame };
        }
    }

    #[must_use]
    pub fn get(&self, tick: i64) -> StereoFrame {
        self.slot_index(tick)
            .and_then(|idx| self.ring.get(idx))
            .filter(|cell| cell.tick == tick)
            .map_or([0.0, 0.0], |cell| cell.value)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct StereoLookaheadLimiter {
    gain: f32,
}

impl Default for StereoLookaheadLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl StereoLookaheadLimiter {
    const CEILING: f32 = 0.88;
    const RELEASE_STEP: f32 = 0.075;

    #[must_use]
    pub const fn new() -> Self {
        Self { gain: 1.0 }
    }

    #[must_use]
    pub const fn current_gain(&self) -> f32 {
        self.gain
    }

    #[must_use]
    fn block_ceiling(frames: &[StereoFrame]) -> f32 {
        let mut peak = 1.0_f32;
        for frame in frames {
            peak = peak.max(frame[0].abs()).max(frame[1].abs());
        }
        Self::CEILING / peak
    }

    pub fn process_block(&mut self, current: &mut [StereoFrame], lookahead: &[StereoFrame]) {
        if current.is_empty() {
            return;
        }
        let safe = Self::block_ceiling(current);
        let next_safe = Self::block_ceiling(lookahead);
        let from = self.gain.min(safe);
        let to = safe.min(next_safe).min(from + Self::RELEASE_STEP);
        #[allow(clippy::cast_precision_loss)]
        let len_f32 = current.len() as f32;
        for (idx, frame) in current.iter_mut().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let progress = (idx as f32 + 1.0) / len_f32;
            let scale = (to - from).mul_add(progress, from);
            frame[0] *= scale;
            frame[1] *= scale;
        }
        self.gain = to;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alignment_window_returns_silence_on_missing_or_negative_tick() {
        let mut win = PcmAlignmentWindow::new();
        let bits = |pair: StereoFrame| [pair[0].to_bits(), pair[1].to_bits()];
        assert_eq!(bits(win.get(-1)), bits([0.0, 0.0]));
        assert_eq!(bits(win.get(42)), bits([0.0, 0.0]));
        win.put(42, [0.5, -0.5]);
        assert_eq!(bits(win.get(42)), bits([0.5, -0.5]));
        assert_eq!(bits(win.get(42 + 48_000)), bits([0.0, 0.0]));
        win.put(42 + 48_000, [0.25, 0.75]);
        assert_eq!(bits(win.get(42)), bits([0.0, 0.0]));
        assert_eq!(bits(win.get(42 + 48_000)), bits([0.25, 0.75]));
    }

    #[test]
    fn limiter_attenuates_hot_peaks_and_releases_smoothly() {
        let mut limiter = StereoLookaheadLimiter::new();
        let mut hot = [[2.0_f32, -2.0_f32]; 16];
        let quiet = [[0.0_f32, 0.0_f32]; 16];
        limiter.process_block(&mut hot, &quiet);
        assert!(hot.iter().all(|s| s[0].abs() <= 0.89 && s[1].abs() <= 0.89));
        let attenuated = limiter.current_gain();
        assert!(attenuated < 0.5);

        let mut silence = [[0.0_f32, 0.0_f32]; 16];
        limiter.process_block(&mut silence, &quiet);
        assert!(limiter.current_gain() > attenuated);
        assert!(limiter.current_gain() <= attenuated + 0.076);
    }
}
