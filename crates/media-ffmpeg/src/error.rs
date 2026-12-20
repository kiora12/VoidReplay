// Module: void-media::error
// Purpose: Typed MediaError enum and FFmpeg negative error-code formatting helpers.
// Key items: MediaError, ff_strerror, ff_check.
// Notes: Translates FFmpeg status codes through av_strerror into UTF-8 messages for higher layers.

use std::ffi::CStr;

use crate::sys;

#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("{action}. FFmpeg: {message} ({code})")]
    Ffmpeg { action: &'static str, code: i32, message: String },
    #[error("Не удалось выделить объект FFmpeg: {0}")]
    AllocationFailed(&'static str),
    #[error("Не удалось открыть файл. Проверьте папку и место на диске")]
    OpenOutputFailed,
    #[error("Недопустимый путь к файлу: {0}")]
    InvalidPath(String),
    #[error("Ошибка настройки дорожки {0}")]
    InvalidTrack(i32),
    #[error("Ошибка записи {code} · дорожка {track} · {pts_us} мкс")]
    WritePacket { code: i32, track: i32, pts_us: i64 },
    #[error("Не удалось завершить MP4 ({0})")]
    CloseFailed(i32),
    #[error("{0}")]
    InvalidConfig(&'static str),
}

#[must_use]
pub fn ff_strerror(code: i32) -> String {
    let mut buf = [0_u8; sys::AV_ERROR_MAX_STRING_SIZE as usize];
    // SAFETY: `buf` is a valid writable buffer of `buf.len()` bytes for `av_strerror`.
    let rc = unsafe { sys::av_strerror(code, buf.as_mut_ptr().cast(), buf.len()) };
    if rc < 0 {
        return format!("code {code}");
    }
    CStr::from_bytes_until_nul(&buf)
        .map_or_else(|_| format!("code {code}"), |s| s.to_string_lossy().into_owned())
}

pub fn ff_check(code: i32, action: &'static str) -> Result<(), MediaError> {
    if code >= 0 {
        return Ok(());
    }
    Err(MediaError::Ffmpeg { action, code, message: ff_strerror(code) })
}
