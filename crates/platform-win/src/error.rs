// Module: void-platform-win::error
// Purpose: Typed error enum for Win32, WinRT, DXGI/D3D11, and WASAPI operations.
// Key items: PlatformError, PlatformError::msg.
// Notes: Reports UnsupportedPlatform cleanly when called from non-Windows stubs.

#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("Поверхность захвата ещё не соответствует новому размеру кадра.")]
    StaleSurface,
    #[error("{0}")]
    Message(String),
    #[error("Ошибка Windows API ({action}): {detail}")]
    Win32 { action: &'static str, detail: String },
    #[error("Ошибка медиа-движка: {0}")]
    Media(#[from] void_media::MediaError),
    #[error("Операция поддерживается только на Windows")]
    UnsupportedPlatform,
}

impl PlatformError {
    #[must_use]
    pub fn msg(text: impl Into<String>) -> Self {
        Self::Message(text.into())
    }
}
