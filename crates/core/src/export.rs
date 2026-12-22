//! Options for a user-initiated local transcode. Never persisted as playback settings.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Soundtrack {
    Silent,
    Track(u32),
    /// Percent by audio-stream index. A zero volume omits that input entirely.
    Mix([u8; 4]),
}

impl Soundtrack {
    #[must_use]
    pub fn valid(self) -> bool {
        match self {
            Self::Mix(levels) => levels.iter().any(|&v| v > 0) && levels.iter().all(|&v| v <= 100),
            Self::Silent | Self::Track(_) => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    /// None uses the quality preset. Some(n) requests a hard decimal MB cap.
    pub limit_mb: Option<u32>,
    pub audio: Soundtrack,
    /// Some(0..=100) crops to 9:16 along the axis with excess image.
    /// 0 is left (top), 50 is centered, 100 is right (bottom).
    pub portrait: Option<u8>,
    /// Start/end set via the current-frame button, rather than a typed time.
    #[serde(default)]
    pub at_frames: [bool; 2],
}

impl Edit {
    #[must_use]
    pub fn valid(self) -> bool {
        self.limit_mb.is_none_or(|n| (1..=500).contains(&n))
            && self.audio.valid()
            && self.portrait.is_none_or(|v| v <= 100)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_silence_or_nonempty_mix_crosses_the_export_boundary() {
        let edit = Edit {
            limit_mb: None,
            audio: Soundtrack::Silent,
            portrait: Some(100),
            at_frames: [true, false],
        };
        assert!(edit.valid());
        assert!(!Edit { portrait: Some(101), ..edit }.valid());
        assert!(!Edit { limit_mb: Some(0), ..edit }.valid());
        for levels in [[0; 4], [101, 20, 0, 0]] {
            assert!(!Edit { audio: Soundtrack::Mix(levels), ..edit }.valid());
        }
        let mix = Edit { audio: Soundtrack::Mix([0, 100, 25, 0]), ..edit };
        assert!(mix.valid());
        let encoded = serde_json::to_string(&mix).unwrap();
        assert_eq!(serde_json::from_str::<Edit>(&encoded).unwrap(), mix);
    }
}
