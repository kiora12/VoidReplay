//! H.264 backends share one D3D11 surface pool and one Annex B packet path.
//! NVENC and AMF consume GPU frames. QSV receives NV12 system frames, and
//! `OpenH264` receives planar 4:2:0 via the FFmpeg scaler (no pixel resizing).

use std::{
    ffi::{CStr, CString, c_void},
    ptr::{self, NonNull},
    slice,
};

use crate::{
    error::{MediaError, ff_check},
    sys,
};
use void_core::{Encoder, has_nal};

const fn codec_name(encoder: Encoder) -> Option<&'static CStr> {
    match encoder {
        Encoder::Auto => None,
        Encoder::Nvenc => Some(c"h264_nvenc"),
        Encoder::Amf => Some(c"h264_amf"),
        Encoder::Qsv => Some(c"h264_qsv"),
        Encoder::Cpu => Some(c"libopenh264"),
    }
}

fn lookup(encoder: Encoder) -> Option<*const sys::AVCodec> {
    let name = codec_name(encoder)?;
    // SAFETY: name is a static NUL-terminated constant. FFmpeg owns the codec descriptor.
    let codec = unsafe { sys::avcodec_find_encoder_by_name(name.as_ptr()) };
    if codec.is_null() || (direct(encoder) && !supports_d3d11_hw_frames(codec)) {
        None
    } else {
        Some(codec)
    }
}

/// Checks the linked libraries without creating any encoder, context or thread.
/// A driver can still refuse a particular profile when the session is opened.
#[must_use]
pub fn encoder_present(encoder: Encoder) -> bool {
    lookup(encoder).is_some()
}

const fn direct(encoder: Encoder) -> bool {
    matches!(encoder, Encoder::Nvenc | Encoder::Amf)
}

const SURFACE_COUNT: usize = 8;

#[derive(Debug, Clone, Copy)]
pub struct VideoEncoderConfig {
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    pub bitrate: i32,
    pub fast: bool,
    pub encoder: Encoder,
}

#[derive(Debug, Clone, Copy)]
pub struct EncodedVideoPacket<'a> {
    pub pts_us: i64,
    pub duration_us: i64,
    pub is_idr: bool,
    pub data: &'a [u8],
}

#[derive(Debug)]
struct OwnedFrame(NonNull<sys::AVFrame>);

impl OwnedFrame {
    fn alloc() -> Result<Self, MediaError> {
        // SAFETY: `av_frame_alloc` has no preconditions.
        let raw = unsafe { sys::av_frame_alloc() };
        NonNull::new(raw).map(Self).ok_or(MediaError::AllocationFailed("AVFrame"))
    }
}

impl Drop for OwnedFrame {
    fn drop(&mut self) {
        let mut raw = self.0.as_ptr();
        // SAFETY: uniquely owned `AVFrame`, freed once.
        unsafe { sys::av_frame_free(&raw mut raw) };
    }
}

#[derive(Debug)]
struct OwnedPacket(NonNull<sys::AVPacket>);

impl OwnedPacket {
    fn alloc() -> Result<Self, MediaError> {
        // SAFETY: `av_packet_alloc` has no preconditions.
        let raw = unsafe { sys::av_packet_alloc() };
        NonNull::new(raw).map(Self).ok_or(MediaError::AllocationFailed("AVPacket"))
    }
}

impl Drop for OwnedPacket {
    fn drop(&mut self) {
        let mut raw = self.0.as_ptr();
        // SAFETY: uniquely owned `AVPacket`, freed once.
        unsafe { sys::av_packet_free(&raw mut raw) };
    }
}

#[derive(Debug)]
struct OwnedBuffer(NonNull<sys::AVBufferRef>);

impl OwnedBuffer {
    const fn into_raw(self) -> *mut sys::AVBufferRef {
        let ptr = self.0.as_ptr();
        let _ = std::mem::ManuallyDrop::new(self);
        ptr
    }
}

impl Drop for OwnedBuffer {
    fn drop(&mut self) {
        let mut raw = self.0.as_ptr();
        // SAFETY: uniquely owned `AVBufferRef`, unreferenced once.
        unsafe { sys::av_buffer_unref(&raw mut raw) };
    }
}

#[derive(Debug)]
struct OwnedCodec(NonNull<sys::AVCodecContext>);

impl Drop for OwnedCodec {
    fn drop(&mut self) {
        let mut raw = self.0.as_ptr();
        // SAFETY: uniquely owned `AVCodecContext`, freed once.
        unsafe { sys::avcodec_free_context(&raw mut raw) };
    }
}

impl OwnedFrame {
    fn software(config: VideoEncoderConfig, format: i32) -> Result<Self, MediaError> {
        let mut frame = Self::alloc()?;
        // SAFETY: av_frame_alloc returned a unique, initialized frame descriptor.
        let f = unsafe { frame.0.as_mut() };
        f.width = config.width;
        f.height = config.height;
        f.format = format;
        // SAFETY: positive, even dimensions and a supported 4:2:0 software format.
        let rc = unsafe { sys::av_frame_get_buffer(f, 32) };
        ff_check(rc, "Выделение буфера видеокадра")?;
        Ok(frame)
    }
    fn writable(&mut self) -> Result<(), MediaError> {
        // SAFETY: the encoder may still hold references to the *buffers*, never this descriptor.
        let rc = unsafe { sys::av_frame_make_writable(self.0.as_ptr()) };
        ff_check(rc, "Подготовка буфера видео")
    }
}

#[derive(Debug)]
struct Scaler(NonNull<sys::SwsContext>);
impl Drop for Scaler {
    fn drop(&mut self) {
        let mut ctx = self.0.as_ptr();
        // SAFETY: exactly one scaler owner; all synchronous conversions have returned.
        unsafe { sys::sws_free_context(&raw mut ctx) };
    }
}

#[derive(Debug)]
struct Download {
    nv12: OwnedFrame,
    planar: Option<(OwnedFrame, Scaler)>,
}

impl Download {
    fn new(config: VideoEncoderConfig) -> Result<Option<Self>, MediaError> {
        if direct(config.encoder) {
            return Ok(None);
        }
        let nv12 = OwnedFrame::software(config, sys::AV_PIX_FMT_NV12)?;
        let planar = if config.encoder == Encoder::Cpu {
            let frame = OwnedFrame::software(config, sys::AV_PIX_FMT_YUV420P)?;
            // SAFETY: no preconditions; the non-null pointer is immediately owned by Scaler.
            let scaler = NonNull::new(unsafe { sys::sws_alloc_context() })
                .map(Scaler)
                .ok_or(MediaError::AllocationFailed("SwsContext"))?;
            Some((frame, scaler))
        } else {
            None
        };
        Ok(Some(Self { nv12, planar }))
    }

    fn transfer(&mut self, source: &OwnedFrame) -> Result<&mut OwnedFrame, MediaError> {
        self.nv12.writable()?;
        // SAFETY: the hardware frame and the matching writable NV12 destination have
        // identical dimensions. Their buffers are independent and live for the entire call.
        let rc =
            unsafe { sys::av_hwframe_transfer_data(self.nv12.0.as_ptr(), source.0.as_ptr(), 0) };
        ff_check(rc, "Чтение кадра D3D11 для кодирования")?;
        let Some((frame, scaler)) = &mut self.planar else { return Ok(&mut self.nv12) };
        frame.writable()?;
        // SAFETY: both ref-counted system frames have allocated, non-overlapping buffers;
        // swscale takes their sizes, pixel formats and pitches from the AVFrame descriptors.
        let rc = unsafe {
            sys::sws_scale_frame(scaler.0.as_ptr(), frame.0.as_ptr(), self.nv12.0.as_ptr())
        };
        ff_check(rc, "Преобразование NV12 в YUV420P для процессора")?;
        Ok(frame)
    }
}
#[derive(Debug)]
pub struct VideoEncoder {
    surfaces: [OwnedFrame; SURFACE_COUNT],
    packet: OwnedPacket,
    codec: OwnedCodec,
    download: Option<Download>,
    fps: i32,
    last_idr: i64,
    last_pts: i64,
    requested_idr: i64,
    cursor: usize,
}

impl VideoEncoder {
    /// Open a concrete backend. Auto selection belongs to the DXGI adapter loop.
    ///
    /// # Safety
    /// The caller must keep a live, multithread-protected `ID3D11Device` borrowed
    /// through the call. FFmpeg receives its own COM reference, never the caller's.
    pub unsafe fn new(device: *mut c_void, config: VideoEncoderConfig) -> Result<Self, MediaError> {
        if device.is_null()
            || config.width <= 0
            || config.height <= 0
            || config.width % 2 != 0
            || config.height % 2 != 0
            || config.bitrate <= 0
            || config.fps <= 0
        {
            return Err(MediaError::InvalidConfig("Некорректное устройство или профиль видео"));
        }
        let encoder = lookup(config.encoder).ok_or(MediaError::InvalidConfig(
            "В сборке FFmpeg нет нужного кодировщика или поддерживаемого входного формата.",
        ))?;
        // SAFETY: device is borrowed exactly as required by the constructor contract.
        let pool = unsafe { create_pool(device, config) }?;
        let surfaces = allocate_surfaces(pool.0)?;
        let download = Download::new(config)?;
        let packet = OwnedPacket::alloc()?;
        let mut codec = OwnedCodec::new(encoder, config, Some(pool))?;
        codec.open(encoder, config.encoder)?;
        let this = Self {
            surfaces,
            packet,
            codec,
            download,
            fps: config.fps,
            last_idr: -1,
            last_pts: -1,
            requested_idr: -1,
            cursor: 0,
        };
        let extra = this.extradata();
        if !has_nal(extra, 7) || !has_nal(extra, 8) {
            return Err(MediaError::InvalidConfig("Кодировщик не вернул SPS/PPS для H.264."));
        }
        Ok(this)
    }

    #[must_use]
    pub fn extradata(&self) -> &[u8] {
        // SAFETY: `codec` is open and initialized.
        let ctx = unsafe { self.codec.0.as_ref() };
        let (ptr, size) = (ctx.extradata, ctx.extradata_size);
        if ptr.is_null() || size <= 0 {
            return &[];
        }
        let Ok(len) = usize::try_from(size) else {
            return &[];
        };
        // SAFETY: FFmpeg guarantees `extradata` is readable for `extradata_size` bytes.
        unsafe { slice::from_raw_parts(ptr, len) }
    }

    #[must_use]
    pub fn frame_period_us(&self) -> i64 {
        let fps = i64::from(self.fps.max(1));
        (1_000_000 + fps / 2) / fps
    }

    #[must_use]
    pub const fn has_output(&self) -> bool {
        self.last_pts >= 0
    }

    #[must_use]
    pub fn acquire_surface(&mut self) -> Option<(usize, *mut c_void)> {
        for _ in 0..SURFACE_COUNT {
            let slot = self.cursor;
            self.cursor = (self.cursor + 1) % SURFACE_COUNT;
            let frame = self.surfaces.get(slot)?;
            // SAFETY: checks whether the codec still holds a reference to this frame.
            let writable = unsafe { sys::av_frame_is_writable(frame.0.as_ptr()) } != 0;
            if writable {
                // SAFETY: D3D11VA hardware frames store `ID3D11Texture2D*` in `data[0]`.
                let tex = unsafe { (*frame.0.as_ptr()).data[0] }.cast::<c_void>();
                return Some((slot, tex));
            }
        }
        None
    }

    pub fn submit(
        &mut self,
        slot: usize,
        pts_us: i64,
        on_packet: &mut impl FnMut(EncodedVideoPacket<'_>),
    ) -> Result<(), MediaError> {
        let force =
            self.requested_idr < 0 || pts_us.saturating_sub(self.requested_idr) >= 1_000_000;
        let period = self.frame_period_us();
        let frame = self
            .surfaces
            .get_mut(slot)
            .ok_or(MediaError::InvalidConfig("Неверный слот поверхности NV12"))?;
        let frame =
            if let Some(download) = &mut self.download { download.transfer(frame)? } else { frame };
        {
            // SAFETY: `frame` is writable and uniquely owned by `self`.
            let f = unsafe { frame.0.as_mut() };
            f.pts = pts_us;
            f.duration = period;
            f.pict_type = if force { sys::AV_PICTURE_TYPE_I } else { sys::AV_PICTURE_TYPE_NONE };
        }
        // SAFETY: the writable frame matches the codec input format; FFmpeg retains any needed buffer references.
        let send_rc = unsafe { sys::avcodec_send_frame(self.codec.0.as_ptr(), frame.0.as_ptr()) };
        ff_check(send_rc, "Ошибка передачи кадра в кодировщик H.264")?;
        if force {
            self.requested_idr = pts_us;
        }
        self.receive(on_packet)
    }

    pub fn finish(
        &mut self,
        on_packet: &mut impl FnMut(EncodedVideoPacket<'_>),
    ) -> Result<(), MediaError> {
        // SAFETY: null frame drains delayed packets from the encoder.
        let send_rc = unsafe { sys::avcodec_send_frame(self.codec.0.as_ptr(), ptr::null()) };
        ff_check(send_rc, "Ошибка завершения кодирования H.264")?;
        self.receive(on_packet)
    }

    /// Poll ready packets without sending a flush frame. A delayed hardware
    /// encoder may have completed work since our last submission.
    pub fn receive(
        &mut self,
        on_packet: &mut impl FnMut(EncodedVideoPacket<'_>),
    ) -> Result<(), MediaError> {
        loop {
            // SAFETY: reads the next encoded packet into `self.packet`.
            let rc = unsafe {
                sys::avcodec_receive_packet(self.codec.0.as_ptr(), self.packet.0.as_ptr())
            };
            if rc == sys::VR_AVERROR_EAGAIN || rc == sys::VR_AVERROR_EOF {
                return Ok(());
            }
            ff_check(rc, "Ошибка чтения потока H.264")?;

            let (pts, dts, flags, duration, data_ptr, size) = {
                // SAFETY: `avcodec_receive_packet` succeeded so packet fields are initialized.
                let pkt = unsafe { self.packet.0.as_ref() };
                (pkt.pts, pkt.dts, pkt.flags, pkt.duration, pkt.data, pkt.size)
            };

            if pts <= self.last_pts || dts != pts {
                // SAFETY: release packet reference before returning error.
                unsafe { sys::av_packet_unref(self.packet.0.as_ptr()) };
                return Err(MediaError::InvalidConfig(
                    "Кодировщик вернул неожиданные временные метки H.264.",
                ));
            }
            let len = usize::try_from(size).unwrap_or(0);
            let bytes = if data_ptr.is_null() || len == 0 {
                &[]
            } else {
                // SAFETY: `avcodec_receive_packet` guarantees `data_ptr` is readable for `size`.
                unsafe { slice::from_raw_parts(data_ptr, len) }
            };
            let is_idr = (flags & sys::AV_PKT_FLAG_KEY) != 0 && has_nal(bytes, 5);
            if is_idr {
                self.last_idr = pts;
                self.requested_idr = self.requested_idr.max(self.last_idr);
            }
            if self.last_idr < 0 || pts.saturating_sub(self.last_idr) > 2_000_000 {
                // SAFETY: release packet reference before returning error.
                unsafe { sys::av_packet_unref(self.packet.0.as_ptr()) };
                return Err(MediaError::InvalidConfig(
                    "Кодировщик не выдаёт пригодные кадры IDR. Попробуйте другой режим.",
                ));
            }
            self.last_pts = pts;
            on_packet(EncodedVideoPacket {
                pts_us: pts,
                duration_us: if duration > 0 { duration } else { self.frame_period_us() },
                is_idr,
                data: bytes,
            });
            // SAFETY: releases packet buffer after synchronous callback finishes.
            unsafe { sys::av_packet_unref(self.packet.0.as_ptr()) };
        }
    }
}

fn supports_d3d11_hw_frames(encoder: *const sys::AVCodec) -> bool {
    for idx in 0..64 {
        // SAFETY: queries hw config entry `idx`; returns null at end of list.
        let cfg = unsafe { sys::avcodec_get_hw_config(encoder, idx) };
        if cfg.is_null() {
            return false;
        }
        // SAFETY: `cfg` was just checked non-null.
        let pix_fmt = unsafe { (*cfg).pix_fmt };
        // SAFETY: `cfg` was just checked non-null.
        let methods = unsafe { (*cfg).methods };
        if pix_fmt == sys::AV_PIX_FMT_D3D11
            && (methods & sys::AV_CODEC_HW_CONFIG_METHOD_HW_FRAMES_CTX) != 0
        {
            return true;
        }
    }
    false
}

fn allocate_surfaces(
    pool: NonNull<sys::AVBufferRef>,
) -> Result<[OwnedFrame; SURFACE_COUNT], MediaError> {
    let mut frames = Vec::with_capacity(SURFACE_COUNT);
    for _ in 0..SURFACE_COUNT {
        let frame = OwnedFrame::alloc()?;
        // SAFETY: allocates a backing D3D11 NV12 texture for `frame`.
        let buf_rc = unsafe { sys::av_hwframe_get_buffer(pool.as_ptr(), frame.0.as_ptr(), 0) };
        ff_check(buf_rc, "Недостаточно памяти для текстур NV12")?;
        frames.push(frame);
    }
    frames.try_into().map_err(|_| MediaError::AllocationFailed("NV12 surface pool"))
}

impl OwnedCodec {
    fn new(
        encoder: *const sys::AVCodec,
        config: VideoEncoderConfig,
        pool: Option<OwnedBuffer>,
    ) -> Result<Self, MediaError> {
        // SAFETY: only static, non-null FFmpeg codec descriptors returned by lookup reach here.
        let raw = unsafe { sys::avcodec_alloc_context3(encoder) };
        let codec = Self(NonNull::new(raw).ok_or(MediaError::AllocationFailed("AVCodecContext"))?);
        configure_codec(codec.0, pool, config)?;
        Ok(codec)
    }
    fn open(&mut self, encoder: *const sys::AVCodec, backend: Encoder) -> Result<(), MediaError> {
        // SAFETY: the private context belongs to this descriptor and is not open yet.
        let rc = unsafe { sys::avcodec_open2(self.0.as_ptr(), encoder, ptr::null_mut()) };
        ff_check(
            rc,
            match backend {
                Encoder::Nvenc => {
                    "Не удалось запустить NVENC. Проверьте драйвер NVIDIA и другие программы записи"
                }
                Encoder::Amf => {
                    "Не удалось запустить AMD AMF. Проверьте поддержку H.264 и драйвер AMD Radeon"
                }
                Encoder::Qsv => {
                    "Не удалось запустить Quick Sync. Проверьте, включена ли графика Intel и установлен ли драйвер"
                }
                Encoder::Cpu => "Не удалось запустить программный кодировщик OpenH264",
                Encoder::Auto => "Не выбран кодировщик",
            },
        )
    }
}

#[cfg(windows)]
unsafe fn retain_device(device: *mut c_void) -> Result<*mut c_void, MediaError> {
    use windows_core::{IUnknown, Interface};
    // SAFETY: all ID3D11Device implementations expose IUnknown at the start
    // of their vtable. This wrapper borrows the caller's live reference only here.
    let borrowed = unsafe { IUnknown::from_raw_borrowed(&device) }
        .ok_or(MediaError::InvalidConfig("Устройство D3D11 недоступно"))?;
    Ok(borrowed.clone().into_raw())
}

#[cfg(not(windows))]
unsafe fn retain_device(_: *mut c_void) -> Result<*mut c_void, MediaError> {
    Err(MediaError::InvalidConfig("Требуется Windows"))
}

unsafe fn create_pool(
    device: *mut c_void,
    config: VideoEncoderConfig,
) -> Result<OwnedBuffer, MediaError> {
    // SAFETY: allocates a new D3D11VA hardware device context buffer.
    let hw_raw = unsafe { sys::av_hwdevice_ctx_alloc(sys::AV_HWDEVICE_TYPE_D3D11VA) };
    let hw = NonNull::new(hw_raw)
        .map(OwnedBuffer)
        .ok_or(MediaError::AllocationFailed("AVHWDeviceContext"))?;
    // SAFETY: `hw` is a freshly allocated D3D11VA device context (`av_malloc` aligned).
    #[allow(clippy::cast_ptr_alignment)]
    let device_ctx_ptr = unsafe { (*hw.0.as_ptr()).data }.cast::<sys::AVHWDeviceContext>();
    // SAFETY: `device_ctx_ptr->hwctx` points to `AVD3D11VADeviceContext`.
    let d3d_ptr = unsafe { (*device_ctx_ptr).hwctx }.cast::<sys::AVD3D11VADeviceContext>();
    // SAFETY: only retain once the FFmpeg owner exists. There are no fallible
    // operations between retaining and assigning the COM reference.
    let addref_d3d11_device = unsafe { retain_device(device) }?;
    // SAFETY: the freshly allocated D3D context now owns this one reference.
    unsafe { (*d3d_ptr).device = addref_d3d11_device.cast() };
    // SAFETY: `hw` is populated and ready for initialization.
    let init_rc = unsafe { sys::av_hwdevice_ctx_init(hw.0.as_ptr()) };
    ff_check(init_rc, "Ошибка настройки устройства FFmpeg D3D11")?;

    // SAFETY: allocates a hardware frame pool attached to `hw`.
    let pool_raw = unsafe { sys::av_hwframe_ctx_alloc(hw.0.as_ptr()) };
    let pool = NonNull::new(pool_raw)
        .map(OwnedBuffer)
        .ok_or(MediaError::AllocationFailed("AVHWFramesContext"))?;
    // SAFETY: `pool->data` holds an `AVHWFramesContext` (`av_malloc` aligned).
    #[allow(clippy::cast_ptr_alignment)]
    let frames_ptr = unsafe { (*pool.0.as_ptr()).data }.cast::<sys::AVHWFramesContext>();
    {
        // SAFETY: `frames_ptr` is uniquely owned before `av_hwframe_ctx_init`.
        let frames = unsafe { &mut *frames_ptr };
        frames.format = sys::AV_PIX_FMT_D3D11;
        frames.sw_format = sys::AV_PIX_FMT_NV12;
        frames.width = config.width;
        frames.height = config.height;
        frames.initial_pool_size = 0;
        // SAFETY: `frames.hwctx` points to `AVD3D11VAFramesContext`.
        unsafe {
            (*frames.hwctx.cast::<sys::AVD3D11VAFramesContext>()).BindFlags =
                sys::D3D11_BIND_RENDER_TARGET as _;
        }
    }
    // SAFETY: initialize NV12 hardware frame pool.
    let pool_rc = unsafe { sys::av_hwframe_ctx_init(pool.0.as_ptr()) };
    ff_check(pool_rc, "Ошибка настройки пула NV12")?;

    Ok(pool)
}

fn configure_codec(
    mut codec: NonNull<sys::AVCodecContext>,
    pool: Option<OwnedBuffer>,
    config: VideoEncoderConfig,
) -> Result<(), MediaError> {
    let bitrate_i64 = i64::from(config.bitrate);
    let priv_data = {
        // SAFETY: `codec` is uniquely owned before `avcodec_open2`.
        let ctx = unsafe { codec.as_mut() };
        if direct(config.encoder)
            && let Some(pool) = pool
        {
            ctx.hw_frames_ctx = pool.into_raw();
        }
        ctx.width = config.width;
        ctx.height = config.height;
        ctx.pix_fmt = match config.encoder {
            Encoder::Cpu => {
                ctx.thread_count = if config.height <= 720 { 2 } else { 4 };
                sys::AV_PIX_FMT_YUV420P
            }
            Encoder::Qsv => sys::AV_PIX_FMT_NV12,
            _ => sys::AV_PIX_FMT_D3D11,
        };
        ctx.time_base = sys::AVRational { num: 1, den: 1_000_000 };
        ctx.framerate = sys::AVRational { num: config.fps, den: 1 };
        ctx.sample_aspect_ratio = sys::AVRational { num: 1, den: 1 };
        ctx.color_range = sys::AVCOL_RANGE_MPEG;
        ctx.colorspace = sys::AVCOL_SPC_BT709;
        ctx.color_primaries = sys::AVCOL_PRI_BT709;
        ctx.color_trc = sys::AVCOL_TRC_BT709;
        ctx.bit_rate = bitrate_i64;
        ctx.rc_max_rate = bitrate_i64;
        ctx.rc_buffer_size = config.bitrate;
        ctx.max_b_frames = 0;
        ctx.gop_size = config.fps;
        // bindgen represents the closed-GOP bit as a positive i64, but flags is a C int.
        let closed_gop = u32::try_from(sys::AV_CODEC_FLAG_CLOSED_GOP)
            .map_err(|_| MediaError::InvalidConfig("AV_CODEC_FLAG_CLOSED_GOP"))?;
        ctx.flags |=
            sys::AV_CODEC_FLAG_GLOBAL_HEADER | i32::from_ne_bytes(closed_gop.to_ne_bytes());
        ctx.priv_data
    };

    if priv_data.is_null() {
        return Err(MediaError::InvalidConfig("Кодировщик не предоставил параметры FFmpeg"));
    }
    let fast = config.fast;
    let options: &[(&str, &str)] = match config.encoder {
        Encoder::Auto => return Err(MediaError::InvalidConfig("Не выбран кодировщик")),
        Encoder::Nvenc => &[
            ("preset", if fast { "p2" } else { "p4" }),
            ("tune", "ll"),
            ("profile", "high"),
            ("rc", "cbr"),
            ("forced-idr", "1"),
            ("rc-lookahead", "0"),
            ("zerolatency", "1"),
            ("surfaces", "6"),
            // Let the hardware finish prior submissions while we acquire
            // the next image. No B-frames, lookahead or change in quality.
            ("delay", if config.fps >= 60 { "3" } else { "0" }),
        ],
        Encoder::Amf => &[
            ("usage", "lowlatency"),
            ("quality", if fast { "speed" } else { "balanced" }),
            ("profile", "high"),
            ("rc", "cbr"),
            ("bf", "0"),
            ("forced_idr", "1"),
            ("frame_skipping", "0"),
            ("async_depth", "2"),
        ],
        Encoder::Qsv => &[
            ("preset", if fast { "faster" } else { "medium" }),
            ("profile", "high"),
            ("async_depth", "2"),
            ("forced_idr", "1"),
            ("look_ahead", "0"),
            ("idr_interval", "0"),
        ],
        Encoder::Cpu => &[
            ("rc_mode", "bitrate"),
            // OpenH264 needs frame skipping for rate control to enforce a bitrate target.
            ("allow_skip_frames", "1"),
            ("profile", "high"),
            ("coder", if fast { "cavlc" } else { "cabac" }),
        ],
    };
    for &(name, value) in options {
        let c_name = CString::new(name).map_err(|_| MediaError::InvalidConfig("Параметр H.264"))?;
        let c_val = CString::new(value).map_err(|_| MediaError::InvalidConfig("Значение H.264"))?;
        // SAFETY: this is the codec's live AVOptions context. FFmpeg reads or copies
        // both NUL-terminated strings before returning.
        let rc = unsafe { sys::av_opt_set(priv_data, c_name.as_ptr(), c_val.as_ptr(), 0) };
        ff_check(rc, "Настройка параметров кодировщика H.264")?;
    }
    Ok(())
}

#[cfg(all(test, windows, not(void_ffmpeg_stub)))]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires the Windows release FFmpeg DLLs"]
    fn all_packaged_encoder_options_are_accepted() {
        assert!(!encoder_present(Encoder::Auto));
        for encoder in [Encoder::Nvenc, Encoder::Amf, Encoder::Qsv, Encoder::Cpu] {
            for fast in [false, true] {
                let config = VideoEncoderConfig {
                    encoder,
                    width: 1920,
                    height: 1080,
                    fps: 60,
                    bitrate: 20_000_000,
                    fast,
                };
                let descriptor = lookup(encoder).unwrap();
                // Parsing the options is device independent; actual opening requires hardware.
                let mut codec = OwnedCodec::new(descriptor, config, None).unwrap();
                if encoder == Encoder::Cpu {
                    codec.open(descriptor, encoder).unwrap();
                }
            }
        }
    }
}
