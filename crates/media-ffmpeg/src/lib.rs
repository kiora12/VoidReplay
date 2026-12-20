// Module: void-media
// Purpose: Narrow FFI wrapper crate over FFmpeg 8.1.4 C DLLs for H.264 video, AAC-LC, libswresample, and MP4 muxing.
// Key items: aac, error, mux, video, sys, rescale, version_info.
// Notes: Enforces unsafe_op_in_unsafe_fn, undocumented_unsafe_blocks, and multiple_unsafe_ops_per_block at deny level; all raw pointers are confined behind RAII Drop guards.

pub mod aac;
pub mod error;
pub mod mux;
pub mod sys;
mod video;

use std::ffi::CStr;

pub use aac::{AacEncoder, EncodedAudioPacket, InputSampleFormat, SwrResampler};
pub use error::MediaError;
pub use mux::MuxWriter;
pub use video::{EncodedVideoPacket, VideoEncoder, VideoEncoderConfig, encoder_present};

#[must_use]
pub fn rescale(value: i64, numerator: i64, denominator: i64) -> i64 {
    // SAFETY: `av_rescale` is a pure arithmetic C function with no pointer arguments.
    unsafe { sys::av_rescale(value, numerator, denominator) }
}

#[must_use]
pub fn version_info() -> String {
    // SAFETY: `av_version_info` returns a static NUL-terminated ASCII string.
    let ptr = unsafe { sys::av_version_info() };
    if ptr.is_null() {
        return "unknown".into();
    }
    // SAFETY: `ptr` is non-null and points to a static NUL-terminated string.
    unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
}
