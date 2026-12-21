//! 48 kHz microphone DSP. Hold at most 20 ms inside the existing 100 ms mixer
//! window. Timestamp the `RNNoise` synthesis output against its original input.
use nnnoiseless::DenoiseState;
use void_core::{PcmAlignmentWindow, StereoFrame, microphone::MicProcessing};

const N: usize = DenoiseState::FRAME_SIZE;
const PCM: f32 = 32768.0;

pub(super) struct Voice {
    model: Option<Box<DenoiseState<'static>>>,
    gate: Option<f32>,
    compressor: Option<f32>,
    limiter: Option<f32>,
    hold: u8,
    gate_gain: f32,
    compression: f32,
    limit_gain: f32,
    previous: Option<(i64, usize)>,
    block: [StereoFrame; N],
    next: usize,
    first: i64,
}

fn linear(db: i32) -> f32 {
    10.0_f32.powf(f32::from(i16::try_from(db).unwrap_or_default()) / 20.)
}

impl Voice {
    pub(super) fn new(filters: MicProcessing) -> Option<Box<Self>> {
        let cfg = filters.bounded();
        if !cfg.active() || cfg.muted {
            return None;
        }
        Some(Box::new(Self {
            model: cfg.denoise.then(DenoiseState::new),
            gate: cfg.gate.then(|| linear(cfg.gate_db)),
            compressor: cfg.compressor.then(|| linear(cfg.compressor_db)),
            limiter: cfg.limiter.then(|| linear(cfg.ceiling_db)),
            hold: 0,
            gate_gain: if cfg.gate { 0. } else { 1. },
            compression: 1.,
            limit_gain: 1.,
            previous: None,
            block: [[0.; 2]; N],
            next: 0,
            first: 0,
        }))
    }

    /// Discard history across mute, standby or an input discontinuity.
    pub(super) fn reset(&mut self) {
        self.previous = None;
        self.next = 0;
        self.block.fill([0.; 2]);
        self.hold = 0;
        self.gate_gain = if self.gate.is_some() { 0. } else { 1. };
        self.compression = 1.;
        self.limit_gain = 1.;
        if self.model.is_some() {
            self.model = Some(DenoiseState::new());
        }
    }

    pub(super) fn push(&mut self, tick: i64, pair: StereoFrame, out: &mut PcmAlignmentWindow) {
        if self.next == 0 {
            self.first = tick;
        }
        if let Some(frame) = self.block.get_mut(self.next) {
            *frame = pair.map(|x| if x.is_finite() { x.clamp(-4., 4.) } else { 0. });
            self.next += 1;
        }
        if self.next == N {
            self.render(out, N);
            self.next = 0;
        }
    }

    pub(super) fn finish(&mut self, out: &mut PcmAlignmentWindow) {
        if self.next != 0 {
            if let Some(tail) = self.block.get_mut(self.next..) {
                tail.fill([0.; 2]);
            }
            self.render(out, self.next);
            self.next = 0;
        }
        if self.previous.is_some() {
            self.block.fill([0.; 2]);
            self.render(out, 0);
            self.previous = None;
        }
    }

    fn render(&mut self, out: &mut PcmAlignmentWindow, count: usize) {
        let (base, count) = if let Some(model) = self.model.as_mut() {
            // Voice suppression uses a single mono model, without altering game or chat.
            let input = self.block.map(|[l, r]| ((l + r) * (PCM * 0.5)).clamp(-PCM, PCM - 1.));
            let mut clean = [0.; N];
            model.process_frame(&mut clean, &input);
            let Some(previous) = self.previous.replace((self.first, count)) else {
                return;
            };
            for (dst, x) in self.block.iter_mut().zip(clean) {
                *dst = [if x.is_finite() { x / PCM } else { 0. }; 2];
            }
            previous
        } else {
            (self.first, count)
        };
        let peak = self.block.iter().flatten().fold(0.0_f32, |p, &x| p.max(x.abs()));
        let open = if let Some(threshold) = self.gate {
            if peak >= threshold {
                self.hold = 12; // Keep word endings for 120 ms before fading.
            } else {
                self.hold = self.hold.saturating_sub(1);
            }
            self.hold > 0
        } else {
            true
        };
        // Linked stereo peak detector, 3:1 ratio above the threshold.
        let gain = self
            .compressor
            .filter(|&knee| peak > knee)
            .map_or(1., |knee| (knee / peak).powf(2. / 3.));
        let target = self.limiter.map_or(1., |ceiling| {
            (ceiling / (peak * gain.max(self.compression)).max(ceiling)).min(1.)
        });
        self.limit_gain = self.limit_gain.min(target);
        // 48 kHz one-pole attack/release. Smooth the gate (1/40 ms) and
        // compressor (3/120 ms). The limiter only smooths its 60 ms recovery.
        for (frame, tick) in self.block.iter().take(count).zip(base..) {
            if self.gate.is_some() {
                self.gate_gain = if open {
                    (1. - self.gate_gain).mul_add(0.02062, self.gate_gain)
                } else {
                    self.gate_gain * 0.999_479_3
                };
                if self.gate_gain < 1e-8 {
                    self.gate_gain = 0.;
                }
            }
            if self.compressor.is_some() {
                let rate = if gain < self.compression { 0.00692 } else { 0.000_173_6 };
                self.compression = (gain - self.compression).mul_add(rate, self.compression);
            }
            if self.limiter.is_some() {
                self.limit_gain = (target - self.limit_gain).mul_add(0.000_347_2, self.limit_gain);
            }
            let scale = self.gate_gain * self.compression * self.limit_gain;
            out.put(tick, [frame[0] * scale, frame[1] * scale]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_filters_do_not_create_a_processor() {
        assert!(Voice::new(MicProcessing::default()).is_none());
    }

    #[test]
    fn limiter_never_exceeds_ceiling_and_preserves_partial_block_ticks() {
        let mut processor = Voice::new(MicProcessing {
            limiter: true,
            compressor: true,
            ..MicProcessing::default()
        })
        .unwrap();
        let mut pcm = PcmAlignmentWindow::new();
        for tick in 17..1009 {
            processor.push(tick, [3., -1.5], &mut pcm);
        }
        processor.finish(&mut pcm);
        assert!(pcm.get(16)[0].abs() < f32::EPSILON);
        assert!(pcm.get(1009)[0].abs() < f32::EPSILON);
        for tick in 17..1009 {
            let [l, r] = pcm.get(tick);
            assert!(l > 0.0 && l <= linear(-2) + 1e-5);
            assert!(r.mul_add(2., l).abs() < 1e-5);
        }
    }

    #[test]
    fn compressor_reduces_loud_passages_and_recovers_gradually() {
        let mut processor = Voice::new(MicProcessing {
            compressor: true,
            compressor_db: -18,
            ..MicProcessing::default()
        })
        .unwrap();
        let mut pcm = PcmAlignmentWindow::new();
        for tick in 0..48_000 {
            let level = if (4800..9600).contains(&tick) { 1. } else { 0.1 };
            processor.push(tick, [level; 2], &mut pcm);
        }
        assert!((pcm.get(4500)[0] - 0.1).abs() < 0.0001);
        assert!((pcm.get(9500)[0] - linear(-12)).abs() < 0.001);
        assert!(pcm.get(9601)[0] < 0.035);
        assert!(pcm.get(47_990)[0] > 0.099);
    }

    #[test]
    fn gate_opens_on_voice_and_discards_history_at_mute() {
        let mut processor =
            Voice::new(MicProcessing { gate: true, ..MicProcessing::default() }).unwrap();
        let mut pcm = PcmAlignmentWindow::new();
        for tick in 0..960 {
            let level = if tick < 480 { 0.001 } else { 0.1 };
            processor.push(tick, [level; 2], &mut pcm);
        }
        assert!(pcm.get(75)[0].abs() < f32::EPSILON);
        assert!(pcm.get(940)[0] > 0.099);
        processor.push(960, [0.8; 2], &mut pcm);
        processor.reset();
        processor.push(2000, [0.001; 2], &mut pcm);
        processor.finish(&mut pcm);
        assert!(pcm.get(960)[0].abs() < f32::EPSILON);
        assert!(pcm.get(2000)[0].abs() < f32::EPSILON);
    }

    #[test]
    fn rnnoise_reduces_stationary_noise_without_leaking_samples_on_reset() {
        let mut processor =
            Voice::new(MicProcessing { denoise: true, ..MicProcessing::default() }).unwrap();
        let mut pcm = PcmAlignmentWindow::new();
        let mut seed = 123_u32;
        let mut energy = 0.;
        let start = std::time::Instant::now();
        for tick in 0..48_000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let value = (f32::from(seed.to_ne_bytes()[3]) - 128.) / 4096.;
            energy = value.mul_add(value, energy);
            processor.push(tick, [value; 2], &mut pcm);
        }
        processor.finish(&mut pcm);
        let clean: f32 = (0..48_000).map(|t| pcm.get(t)[0].powi(2)).sum();
        eprintln!("RNNoise 1 s · {:?} · power {:.3}", start.elapsed(), clean / energy);
        assert!(clean.is_finite() && clean > 0. && clean < energy * 0.4);
        processor.reset();
        for tick in 48_000..48_725 {
            processor.push(tick, [0.; 2], &mut pcm);
        }
        processor.finish(&mut pcm);
        assert!((48_000..48_725).all(|t| pcm.get(t)[0].abs() < f32::EPSILON));
    }
}
