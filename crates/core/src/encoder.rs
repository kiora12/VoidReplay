//! A persisted choice of H.264 implementation, independent of the export container.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Encoder {
    #[default]
    Auto,
    Nvenc,
    Amf,
    Qsv,
    Cpu,
}

impl Encoder {
    pub const ALL: [Self; 5] = [Self::Auto, Self::Nvenc, Self::Amf, Self::Qsv, Self::Cpu];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Nvenc => "nvenc",
            Self::Amf => "amf",
            Self::Qsv => "qsv",
            Self::Cpu => "cpu",
        }
    }

    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.id().eq_ignore_ascii_case(id))
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Авто",
            Self::Nvenc => "NVENC",
            Self::Amf => "AMF",
            Self::Qsv => "QSV",
            Self::Cpu => "CPU",
        }
    }

    #[must_use]
    pub const fn preset(self, fast: bool) -> &'static str {
        match (self, fast) {
            (Self::Auto, false) => "Баланс",
            (Self::Auto, true) => "Быстро",
            (Self::Nvenc, false) => "P4",
            (Self::Nvenc, true) => "P2",
            (Self::Amf, false) => "Balanced",
            (Self::Amf, true) => "Speed",
            (Self::Qsv, false) => "Medium",
            (Self::Qsv, true) => "Faster",
            (Self::Cpu, false) => "CABAC",
            (Self::Cpu, true) => "CAVLC",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    #[test]
    fn encoders_and_profiles_roundtrip() {
        let (old, _) = Settings::from_profile(br#"{"fastNvenc":true,"mbps":25}"#).unwrap();
        assert_eq!(old.encoder, Encoder::Auto);
        assert!(old.fast_nvenc);
        for encoder in Encoder::ALL {
            let profile = Settings { encoder, potato: true, ..old.clone() };
            let json = serde_json::to_value(&profile).unwrap();
            assert_eq!(json.get("encoder").unwrap(), encoder.id());
            let (cfg, _) = Settings::from_profile(&serde_json::to_vec(&json).unwrap()).unwrap();
            assert_eq!(cfg.effective_capture().encoder, encoder);
            assert_eq!(Encoder::from_id(encoder.id()), Some(encoder));
            assert_ne!(encoder.preset(true), encoder.preset(false));
        }
        assert_eq!(Encoder::from_id("unsupported"), None);
        let (migrated, changed) =
            Settings::from_profile(br#"{"encoder":"unknown","mbps":33,"notifications":true}"#)
                .unwrap();
        assert!(changed);
        assert_eq!(migrated.encoder, Encoder::Auto);
        assert_eq!(migrated.mbps, 33);
    }
}
