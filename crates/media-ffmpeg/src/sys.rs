// Module: void-media::sys
// Purpose: Raw C ABI declarations for FFmpeg 8.1.4 included from bindgen output or minimal check-only stubs under cfg(void_ffmpeg_stub).
// Key items: AVRational, AVChannelLayout, AVFormatContext, AVCodecContext, AVStream, AVPacket, AVFrame, SwrContext, extern FFmpeg functions.
// Notes: Only compiles the stub module when VOID_FFMPEG_CHECK_STUB=1 is set during non-Windows or SDK-less clippy/test runs.

#[cfg(not(void_ffmpeg_stub))]
#[allow(
    dead_code,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    unnecessary_transmutes,
    missing_debug_implementations,
    unused_qualifications,
    clippy::all,
    clippy::pedantic,
    clippy::nursery,
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    // bindgen emits indexed field-offset checks for the C layout.
    clippy::indexing_slicing
)]
mod inner {
    include!(concat!(env!("OUT_DIR"), "/ffmpeg_bindings.rs"));
}

#[cfg(void_ffmpeg_stub)]
#[allow(
    dead_code,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    missing_debug_implementations,
    clippy::all,
    clippy::pedantic,
    clippy::nursery
)]
mod inner {
    use std::ffi::{c_char, c_int, c_void};

    pub const VR_AVERROR_EAGAIN: c_int = -11;
    pub const VR_AVERROR_EINVAL: c_int = -22;
    pub const VR_AVERROR_EOF: c_int = -541_478_725;
    pub const AV_ERROR_MAX_STRING_SIZE: c_int = 64;
    pub const AV_INPUT_BUFFER_PADDING_SIZE: c_int = 64;
    pub const AVIO_FLAG_WRITE: c_int = 2;
    pub const AV_DISPOSITION_DEFAULT: c_int = 1;
    pub const AV_PKT_FLAG_KEY: c_int = 1;
    pub const AV_CODEC_FLAG_GLOBAL_HEADER: c_int = 1 << 22;
    pub const AV_CODEC_FLAG_CLOSED_GOP: i64 = 1 << 31;
    pub const AV_CODEC_HW_CONFIG_METHOD_HW_FRAMES_CTX: c_int = 2;
    pub const AV_PROFILE_AAC_LOW: c_int = 1;
    pub const AVMEDIA_TYPE_VIDEO: c_int = 0;
    pub const AVMEDIA_TYPE_AUDIO: c_int = 1;
    pub const AV_CODEC_ID_H264: c_int = 27;
    pub const AV_CODEC_ID_AAC: c_int = 86018;
    pub const AV_PIX_FMT_YUV420P: c_int = 0;
    pub const AV_PIX_FMT_NV12: c_int = 23;
    pub const AV_PIX_FMT_D3D11: c_int = 174;
    pub const AV_SAMPLE_FMT_NONE: c_int = -1;
    pub const AV_SAMPLE_FMT_S16: c_int = 1;
    pub const AV_SAMPLE_FMT_S32: c_int = 2;
    pub const AV_SAMPLE_FMT_FLT: c_int = 3;
    pub const AV_SAMPLE_FMT_FLTP: c_int = 8;
    pub const AVCOL_RANGE_MPEG: c_int = 1;
    pub const AVCOL_SPC_BT709: c_int = 1;
    pub const AVCOL_PRI_BT709: c_int = 1;
    pub const AVCOL_TRC_BT709: c_int = 1;
    pub const AV_HWDEVICE_TYPE_D3D11VA: c_int = 7;
    pub const AV_PICTURE_TYPE_NONE: c_int = 0;
    pub const AV_PICTURE_TYPE_I: c_int = 1;
    pub const D3D11_BIND_RENDER_TARGET: c_int = 32;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct AVRational {
        pub num: c_int,
        pub den: c_int,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct AVChannelLayout {
        pub order: c_int,
        pub nb_channels: c_int,
        pub u: u64,
        pub opaque: *mut c_void,
    }

    #[repr(C)]
    pub struct AVDictionary {
        _opaque: [u8; 0],
    }

    #[repr(C)]
    pub struct AVOutputFormat {
        _opaque: [u8; 0],
    }

    #[repr(C)]
    pub struct AVCodec {
        _opaque: [u8; 0],
    }

    #[repr(C)]
    pub struct SwrContext {
        _opaque: [u8; 0],
    }

    #[repr(C)]
    pub struct AVIOContext {
        pub error: c_int,
    }

    #[repr(C)]
    pub struct AVCodecParameters {
        pub codec_type: c_int,
        pub codec_id: c_int,
        pub extradata: *mut u8,
        pub extradata_size: c_int,
        pub format: c_int,
        pub width: c_int,
        pub height: c_int,
        pub color_range: c_int,
        pub color_primaries: c_int,
        pub color_trc: c_int,
        pub color_space: c_int,
        pub ch_layout: AVChannelLayout,
        pub sample_rate: c_int,
        pub frame_size: c_int,
    }

    #[repr(C)]
    pub struct AVStream {
        pub index: c_int,
        pub codecpar: *mut AVCodecParameters,
        pub time_base: AVRational,
        pub avg_frame_rate: AVRational,
        pub disposition: c_int,
        pub metadata: *mut AVDictionary,
    }

    #[repr(C)]
    pub struct AVFormatContext {
        pub priv_data: *mut c_void,
        pub pb: *mut AVIOContext,
        pub max_interleave_delta: i64,
    }

    #[repr(C)]
    pub struct AVPacket {
        pub pts: i64,
        pub dts: i64,
        pub data: *mut u8,
        pub size: c_int,
        pub stream_index: c_int,
        pub flags: c_int,
        pub duration: i64,
    }

    #[repr(C)]
    pub struct AVFrame {
        pub width: c_int,
        pub height: c_int,
        pub data: [*mut u8; 8],
        pub nb_samples: c_int,
        pub format: c_int,
        pub pict_type: c_int,
        pub pts: i64,
        pub duration: i64,
        pub sample_rate: c_int,
        pub ch_layout: AVChannelLayout,
    }

    #[repr(C)]
    pub struct AVBufferRef {
        pub data: *mut u8,
    }

    #[repr(C)]
    pub struct AVHWDeviceContext {
        pub hwctx: *mut c_void,
    }

    #[repr(C)]
    pub struct AVD3D11VADeviceContext {
        pub device: *mut c_void,
    }

    #[repr(C)]
    pub struct AVHWFramesContext {
        pub hwctx: *mut c_void,
        pub format: c_int,
        pub sw_format: c_int,
        pub width: c_int,
        pub height: c_int,
        pub initial_pool_size: c_int,
    }

    #[repr(C)]
    pub struct AVD3D11VAFramesContext {
        pub BindFlags: c_int,
    }

    #[repr(C)]
    pub struct AVCodecHWConfig {
        pub pix_fmt: c_int,
        pub methods: c_int,
    }

    #[repr(C)]
    pub struct AVCodecContext {
        pub thread_count: c_int,
        pub priv_data: *mut c_void,
        pub bit_rate: i64,
        pub width: c_int,
        pub height: c_int,
        pub gop_size: c_int,
        pub max_b_frames: c_int,
        pub pix_fmt: c_int,
        pub time_base: AVRational,
        pub framerate: AVRational,
        pub sample_aspect_ratio: AVRational,
        pub color_primaries: c_int,
        pub color_trc: c_int,
        pub colorspace: c_int,
        pub color_range: c_int,
        pub flags: c_int,
        pub extradata: *mut u8,
        pub extradata_size: c_int,
        pub sample_rate: c_int,
        pub sample_fmt: c_int,
        pub frame_size: c_int,
        pub ch_layout: AVChannelLayout,
        pub rc_max_rate: i64,
        pub rc_buffer_size: c_int,
        pub profile: c_int,
        pub hw_frames_ctx: *mut AVBufferRef,
    }

    pub unsafe fn avformat_alloc_output_context2(
        _ctx: *mut *mut AVFormatContext,
        _oformat: *const AVOutputFormat,
        _format_name: *const c_char,
        _filename: *const c_char,
    ) -> c_int {
        -1
    }
    pub unsafe fn avformat_free_context(_s: *mut AVFormatContext) {}
    pub unsafe fn avformat_new_stream(
        _s: *mut AVFormatContext,
        _c: *const AVCodec,
    ) -> *mut AVStream {
        std::ptr::null_mut()
    }
    pub unsafe fn avformat_write_header(
        _s: *mut AVFormatContext,
        _options: *mut *mut AVDictionary,
    ) -> c_int {
        -1
    }
    pub unsafe fn av_write_trailer(_s: *mut AVFormatContext) -> c_int {
        -1
    }
    pub unsafe fn av_interleaved_write_frame(
        _s: *mut AVFormatContext,
        _pkt: *mut AVPacket,
    ) -> c_int {
        -1
    }
    pub unsafe fn avio_open(
        _s: *mut *mut AVIOContext,
        _url: *const c_char,
        _flags: c_int,
    ) -> c_int {
        -1
    }
    pub unsafe fn avio_flush(_s: *mut AVIOContext) {}
    pub unsafe fn avio_closep(_s: *mut *mut AVIOContext) -> c_int {
        0
    }
    pub unsafe fn av_dict_set(
        _pm: *mut *mut AVDictionary,
        _key: *const c_char,
        _value: *const c_char,
        _flags: c_int,
    ) -> c_int {
        0
    }
    pub unsafe fn av_mallocz(_size: usize) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub unsafe fn av_opt_set(
        _obj: *mut c_void,
        _name: *const c_char,
        _val: *const c_char,
        _search_flags: c_int,
    ) -> c_int {
        0
    }
    pub unsafe fn av_strerror(_errnum: c_int, _errbuf: *mut c_char, _errbuf_size: usize) -> c_int {
        0
    }
    pub unsafe fn av_version_info() -> *const c_char {
        c"stub".as_ptr()
    }
    pub unsafe fn av_rescale(a: i64, b: i64, c: i64) -> i64 {
        if c == 0 { 0 } else { (i128::from(a) * i128::from(b) / i128::from(c)) as i64 }
    }
    pub unsafe fn av_packet_alloc() -> *mut AVPacket {
        std::ptr::null_mut()
    }
    pub unsafe fn av_packet_free(_pkt: *mut *mut AVPacket) {}
    pub unsafe fn av_new_packet(_pkt: *mut AVPacket, _size: c_int) -> c_int {
        -1
    }
    pub unsafe fn av_packet_unref(_pkt: *mut AVPacket) {}
    pub unsafe fn av_packet_rescale_ts(
        _pkt: *mut AVPacket,
        _tb_src: AVRational,
        _tb_dst: AVRational,
    ) {
    }
    pub unsafe fn av_frame_alloc() -> *mut AVFrame {
        std::ptr::null_mut()
    }
    pub unsafe fn av_frame_free(_frame: *mut *mut AVFrame) {}
    pub unsafe fn av_frame_get_buffer(_frame: *mut AVFrame, _align: c_int) -> c_int {
        -1
    }
    pub unsafe fn av_frame_is_writable(_frame: *mut AVFrame) -> c_int {
        0
    }
    pub unsafe fn av_frame_make_writable(_frame: *mut AVFrame) -> c_int {
        -1
    }
    pub unsafe fn av_hwdevice_ctx_alloc(_type: c_int) -> *mut AVBufferRef {
        std::ptr::null_mut()
    }
    pub unsafe fn av_hwdevice_ctx_init(_ref: *mut AVBufferRef) -> c_int {
        -1
    }
    pub unsafe fn av_hwframe_ctx_alloc(_device_ctx: *mut AVBufferRef) -> *mut AVBufferRef {
        std::ptr::null_mut()
    }
    pub unsafe fn av_hwframe_ctx_init(_ref: *mut AVBufferRef) -> c_int {
        -1
    }
    pub unsafe fn av_hwframe_transfer_data(_: *mut AVFrame, _: *const AVFrame, _: c_int) -> c_int {
        -1
    }
    pub enum SwsContext {}
    pub unsafe fn sws_alloc_context() -> *mut SwsContext {
        std::ptr::null_mut()
    }
    pub unsafe fn sws_free_context(_: *mut *mut SwsContext) {}
    pub unsafe fn sws_scale_frame(_: *mut SwsContext, _: *mut AVFrame, _: *const AVFrame) -> c_int {
        -1
    }
    pub unsafe fn av_hwframe_get_buffer(
        _hwframe_ctx: *mut AVBufferRef,
        _frame: *mut AVFrame,
        _flags: c_int,
    ) -> c_int {
        -1
    }
    pub unsafe fn av_buffer_unref(_buf: *mut *mut AVBufferRef) {}
    pub unsafe fn avcodec_find_encoder_by_name(_name: *const c_char) -> *const AVCodec {
        std::ptr::null()
    }
    pub unsafe fn avcodec_get_hw_config(
        _codec: *const AVCodec,
        _index: c_int,
    ) -> *const AVCodecHWConfig {
        std::ptr::null()
    }
    pub unsafe fn avcodec_alloc_context3(_codec: *const AVCodec) -> *mut AVCodecContext {
        std::ptr::null_mut()
    }
    pub unsafe fn avcodec_open2(
        _avctx: *mut AVCodecContext,
        _codec: *const AVCodec,
        _options: *mut *mut AVDictionary,
    ) -> c_int {
        -1
    }
    pub unsafe fn avcodec_free_context(_avctx: *mut *mut AVCodecContext) {}
    pub unsafe fn avcodec_send_frame(_avctx: *mut AVCodecContext, _frame: *const AVFrame) -> c_int {
        -1
    }
    pub unsafe fn avcodec_receive_packet(
        _avctx: *mut AVCodecContext,
        _avpkt: *mut AVPacket,
    ) -> c_int {
        VR_AVERROR_EAGAIN
    }
    pub unsafe fn av_channel_layout_from_mask(
        _channel_layout: *mut AVChannelLayout,
        _mask: u64,
    ) -> c_int {
        0
    }
    pub unsafe fn av_channel_layout_default(_ch_layout: *mut AVChannelLayout, _nb_channels: c_int) {
    }
    pub unsafe fn av_channel_layout_copy(
        _dst: *mut AVChannelLayout,
        _src: *const AVChannelLayout,
    ) -> c_int {
        0
    }
    pub unsafe fn av_channel_layout_uninit(_channel_layout: *mut AVChannelLayout) {}
    pub unsafe fn swr_alloc_set_opts2(
        _ps: *mut *mut SwrContext,
        _out_ch_layout: *const AVChannelLayout,
        _out_sample_fmt: c_int,
        _out_sample_rate: c_int,
        _in_ch_layout: *const AVChannelLayout,
        _in_sample_fmt: c_int,
        _in_sample_rate: c_int,
        _log_offset: c_int,
        _log_ctx: *mut c_void,
    ) -> c_int {
        -1
    }
    pub unsafe fn swr_set_matrix(
        _s: *mut SwrContext,
        _matrix: *const f64,
        _stride: c_int,
    ) -> c_int {
        0
    }
    pub unsafe fn swr_init(_s: *mut SwrContext) -> c_int {
        0
    }
    pub unsafe fn swr_close(_s: *mut SwrContext) {}
    pub unsafe fn swr_free(_s: *mut *mut SwrContext) {}
    pub unsafe fn swr_get_delay(_s: *mut SwrContext, _base: i64) -> i64 {
        0
    }
    pub unsafe fn swr_set_compensation(
        _s: *mut SwrContext,
        _sample_delta: c_int,
        _compensation_distance: c_int,
    ) -> c_int {
        0
    }
    pub unsafe fn swr_convert(
        _s: *mut SwrContext,
        _out: *const *mut u8,
        _out_count: c_int,
        _in: *const *const u8,
        _in_count: c_int,
    ) -> c_int {
        0
    }
}

pub use inner::*;
