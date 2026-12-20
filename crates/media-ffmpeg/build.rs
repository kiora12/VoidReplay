// Module: void-media build script
// Purpose: Generates raw FFmpeg 8.1.4 FFI bindings via bindgen from wrapper.h and links avformat/avcodec/avutil/swresample import libraries.
// Key items: FUNCTIONS, TYPES, CONSTANTS, main.
// Notes: Set VOID_FFMPEG_CHECK_STUB=1 when cross-checking without Windows FFmpeg SDKs; emits cfg(void_ffmpeg_stub) to compile against stub declarations in sys.rs.

use std::{env, error::Error, path::PathBuf};

const FUNCTIONS: &[&str] = &[
    "avformat_alloc_output_context2",
    "avformat_free_context",
    "avformat_new_stream",
    "avformat_write_header",
    "av_write_trailer",
    "av_interleaved_write_frame",
    "avio_open",
    "avio_flush",
    "avio_closep",
    "av_dict_set",
    "av_mallocz",
    "av_opt_set",
    "av_strerror",
    "av_version_info",
    "av_rescale",
    "av_packet_alloc",
    "av_packet_free",
    "av_new_packet",
    "av_packet_unref",
    "av_packet_rescale_ts",
    "av_frame_alloc",
    "av_frame_free",
    "av_frame_get_buffer",
    "av_frame_is_writable",
    "av_frame_make_writable",
    "av_hwdevice_ctx_alloc",
    "av_hwdevice_ctx_init",
    "av_hwframe_ctx_alloc",
    "av_hwframe_ctx_init",
    "av_hwframe_get_buffer",
    "av_hwframe_transfer_data",
    "sws_alloc_context",
    "sws_free_context",
    "sws_scale_frame",
    "av_buffer_unref",
    "avcodec_find_encoder_by_name",
    "avcodec_get_hw_config",
    "avcodec_alloc_context3",
    "avcodec_open2",
    "avcodec_free_context",
    "avcodec_send_frame",
    "avcodec_receive_packet",
    "av_channel_layout_from_mask",
    "av_channel_layout_default",
    "av_channel_layout_copy",
    "av_channel_layout_uninit",
    "swr_alloc_set_opts2",
    "swr_set_matrix",
    "swr_init",
    "swr_close",
    "swr_free",
    "swr_get_delay",
    "swr_set_compensation",
    "swr_convert",
];

const TYPES: &[&str] = &[
    "AVFormatContext",
    "AVStream",
    "AVIOContext",
    "AVCodecContext",
    "AVCodec",
    "AVCodecHWConfig",
    "AVHWDeviceContext",
    "AVD3D11VADeviceContext",
    "AVHWFramesContext",
    "AVD3D11VAFramesContext",
    "AVBufferRef",
    "AVFrame",
    "AVPacket",
    "AVRational",
    "AVChannelLayout",
    "SwrContext",
    "SwsContext",
];

const VARS: &[&str] = &[
    "VR_AVERROR_EAGAIN",
    "VR_AVERROR_EINVAL",
    "VR_AVERROR_EOF",
    "AV_ERROR_MAX_STRING_SIZE",
    "AV_INPUT_BUFFER_PADDING_SIZE",
    "AVIO_FLAG_WRITE",
    "AV_DISPOSITION_DEFAULT",
    "AV_PKT_FLAG_KEY",
    "AV_CODEC_FLAG_GLOBAL_HEADER",
    "AV_CODEC_FLAG_CLOSED_GOP",
    "AV_CODEC_HW_CONFIG_METHOD_HW_FRAMES_CTX",
    "AV_PROFILE_AAC_LOW",
    "AVMEDIA_TYPE_VIDEO",
    "AVMEDIA_TYPE_AUDIO",
    "AV_CODEC_ID_H264",
    "AV_CODEC_ID_AAC",
    "AV_PIX_FMT_YUV420P",
    "AV_PIX_FMT_NV12",
    "AV_PIX_FMT_D3D11",
    "AV_SAMPLE_FMT_NONE",
    "AV_SAMPLE_FMT_S16",
    "AV_SAMPLE_FMT_S32",
    "AV_SAMPLE_FMT_FLT",
    "AV_SAMPLE_FMT_FLTP",
    "AVCOL_RANGE_MPEG",
    "AVCOL_SPC_BT709",
    "AVCOL_PRI_BT709",
    "AVCOL_TRC_BT709",
    "AV_HWDEVICE_TYPE_D3D11VA",
    "AV_PICTURE_TYPE_NONE",
    "AV_PICTURE_TYPE_I",
    "D3D11_BIND_RENDER_TARGET",
];

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rustc-check-cfg=cfg(void_ffmpeg_stub)");
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    println!("cargo:rerun-if-env-changed=VOID_FFMPEG_CHECK_STUB");
    println!("cargo:rerun-if-changed=wrapper.h");

    if env::var("VOID_FFMPEG_CHECK_STUB").as_deref() == Ok("1") {
        println!("cargo:rustc-cfg=void_ffmpeg_stub");
        return Ok(());
    }

    let ff =
        env::var_os("FFMPEG_DIR").map_or_else(|| PathBuf::from("../../deps/ffmpeg"), PathBuf::from);
    let include = ff.join("include");
    if !include.join("libavcodec/avcodec.h").exists() {
        return Err(
            format!("Use build.ps1 to prepare FFmpeg (missing {})", include.display()).into()
        );
    }

    let mut builder = bindgen::Builder::default()
        .header("wrapper.h")
        // Indented formulae and C snippets in FFmpeg headers are not Rust doctests.
        .generate_comments(false)
        .prepend_enum_name(false)
        .opaque_type("ID3D11.*")
        .opaque_type("SwsContext")
        // FFmpeg uses these COM interfaces only by pointer. Never emit their vtables.
        .raw_line("#[derive(Debug)] pub enum ID3D11Device {}")
        .raw_line("#[derive(Debug)] pub enum ID3D11DeviceContext {}")
        .raw_line("#[derive(Debug)] pub enum ID3D11VideoDevice {}")
        .raw_line("#[derive(Debug)] pub enum ID3D11VideoContext {}")
        .raw_line("#[derive(Debug)] pub enum ID3D11Texture2D {}")
        .allowlist_type("D3D11_BIND_FLAG")
        .derive_default(true)
        .wrap_unsafe_ops(true)
        .default_macro_constant_type(bindgen::MacroTypeVariation::Signed)
        .clang_arg(format!("-I{}", include.display()))
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()));
    for name in FUNCTIONS {
        builder = builder.allowlist_function(name);
    }
    for name in TYPES {
        builder = builder.allowlist_type(name);
    }
    for name in VARS {
        builder = builder.allowlist_var(name);
    }
    let bindings = builder.generate().map_err(|err| format!("bindgen failed: {err}"))?;

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("OUT_DIR not set")?);
    bindings.write_to_file(out_dir.join("ffmpeg_bindings.rs"))?;

    println!("cargo:rustc-link-search=native={}", ff.join("lib").display());
    for lib in ["avformat", "avcodec", "avutil", "swresample", "swscale"] {
        println!("cargo:rustc-link-lib={lib}");
    }
    Ok(())
}
