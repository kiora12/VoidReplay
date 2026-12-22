//! Snapshot shared by the tray, native settings and the overlay.
//! The renderer cannot supply an executable, download URL or install command.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Action {
    Check,
    Local(PathBuf),
    Download,
    Install,
    Cancel,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    Current,
    Available,
    Downloading(u64),
    Verifying,
    Ready,
    Preparing,
    Cancelling,
    Failed(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct View {
    pub phase: Phase,
    pub installer: bool,
    pub local: bool,
    pub version: String,
    pub notes: String,
    pub size: u64,
    pub last_checked: String,
}

impl View {
    #[must_use]
    pub const fn badge(&self) -> bool {
        matches!(self.phase, Phase::Available | Phase::Ready)
    }
}
