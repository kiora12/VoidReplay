//! Optional, independently controlled voice filters and explicit all-track mute.
use crate::Settings;
use serde::{Deserialize, Serialize};

const MIC_KEY: &str = "micProcessing";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
#[serde(default, rename_all = "camelCase")]
pub struct MicProcessing {
    pub muted: bool,
    pub denoise: bool,
    pub gate: bool,
    pub gate_db: i32,
    pub compressor: bool,
    pub compressor_db: i32,
    pub limiter: bool,
    pub ceiling_db: i32,
}

impl Default for MicProcessing {
    fn default() -> Self {
        Self {
            muted: false,
            denoise: false,
            gate: false,
            gate_db: -45,
            compressor: false,
            compressor_db: -16,
            limiter: false,
            ceiling_db: -2,
        }
    }
}

impl MicProcessing {
    #[must_use]
    pub const fn active(self) -> bool {
        self.denoise || self.gate || self.compressor || self.limiter
    }

    #[must_use]
    pub fn bounded(mut self) -> Self {
        self.gate_db = self.gate_db.clamp(-70, -20);
        self.compressor_db = self.compressor_db.clamp(-36, -6);
        self.ceiling_db = self.ceiling_db.clamp(-12, -1);
        self
    }
}

impl Settings {
    #[must_use]
    pub fn mic_processing(&self) -> MicProcessing {
        self.other.get(MIC_KEY).map_or_else(MicProcessing::default, |value| {
            MicProcessing::deserialize(value)
                .unwrap_or_else(|_| MicProcessing { muted: true, ..MicProcessing::default() })
                .bounded()
        })
    }

    pub fn set_mic_processing(&mut self, filters: MicProcessing) {
        self.other.insert(MIC_KEY.into(), serde_json::json!(filters.bounded()));
    }

    /// The microphone is never opened on a muted or zero-volume session start.
    #[must_use]
    pub fn mic_enabled(&self) -> bool {
        self.audio != "off"
            && !self.mic.is_empty()
            && self.volumes[1] > 0
            && !self.mic_processing().muted
    }

    /// Never unmute a different device from the one selected at capture start.
    #[must_use]
    pub fn live_mic_enabled(&self, live: &Self) -> bool {
        self.mic == live.mic && self.mic_enabled() && live.mic_enabled()
    }

    #[must_use]
    pub fn mic_restart_needed(&self, live: &Self) -> bool {
        let next = MicProcessing { muted: false, ..self.mic_processing() };
        let active = MicProcessing { muted: false, ..live.mic_processing() };
        self.mic_enabled() && (!self.live_mic_enabled(live) || next != active)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MicTestStatus {
    Listening { input: i32 },
    Playback { input: i32, output: i32 },
    Done { input: i32, output: i32 },
    Failed(String),
}

impl MicTestStatus {
    #[must_use]
    pub const fn busy(&self) -> bool {
        matches!(self, Self::Listening { .. } | Self::Playback { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_profiles_bypass_processing_and_bad_filters_fail_closed() {
        let mut cfg = Settings { mic: "a".into(), separate: true, ..Settings::default() };
        assert!(!cfg.mic_processing().active());
        assert_eq!(cfg.expected_track_count(), 4);
        cfg.other.insert(MIC_KEY.into(), serde_json::json!({"muted":"bad"}));
        assert!(!cfg.mic_enabled());
        assert_eq!(cfg.expected_track_count(), 3);
    }

    #[test]
    fn mute_is_persistent_and_zero_volume_disables_the_separate_track() {
        let mut cfg = Settings { mic: "a".into(), separate: true, ..Settings::default() };
        let live = cfg.clone();
        let mut fx =
            MicProcessing { denoise: true, gate_db: -200, muted: true, ..MicProcessing::default() };
        cfg.set_mic_processing(fx);
        let (restored, _) = Settings::from_profile(&serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert_eq!(restored.mic_processing().gate_db, -70);
        assert!(restored.mic_processing().denoise);
        assert!(!restored.live_mic_enabled(&live));
        assert_eq!(restored.expected_track_count(), 3);
        fx.muted = false;
        cfg.set_mic_processing(fx);
        assert!(cfg.live_mic_enabled(&live));
        assert!(!cfg.live_mic_enabled(&restored));
        cfg.volumes[1] = 0;
        assert!(!cfg.live_mic_enabled(&live));
        assert_eq!(cfg.expected_track_count(), 3);
        cfg.volumes[1] = 100;
        "b".clone_into(&mut cfg.mic);
        assert!(!cfg.live_mic_enabled(&live));
    }
}
