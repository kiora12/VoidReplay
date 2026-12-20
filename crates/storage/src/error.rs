// Module: void-storage::error
// Purpose: Typed StorageError enum covering I/O, muxing, JSON, subprocess timeout, and validation failures.
// Key items: StorageError, StorageError::msg.
// Notes: Shared error type for void-storage and export result channels in void-engine and void-replay.

use std::io;

#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("{0}")]
    Message(String),
    #[error("Ошибка ввода-вывода: {0}")]
    Io(#[from] io::Error),
    #[error("Ошибка JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Ошибка медиаконтейнера: {0}")]
    Media(#[from] void_media::MediaError),
    #[error("Ошибка платформы: {0}")]
    Platform(#[from] void_platform_win::PlatformError),
    #[error("Ошибка разбора MP4: {0}")]
    Mp4Prefix(#[from] void_core::Mp4PrefixError),
    #[error("Не удалось разобрать число: {0}")]
    ParseFloat(#[from] std::num::ParseFloatError),
}

impl StorageError {
    #[must_use]
    pub fn msg(text: impl Into<String>) -> Self {
        Self::Message(text.into())
    }
}
