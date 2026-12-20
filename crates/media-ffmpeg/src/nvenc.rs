// Module: void-media::nvenc
// Purpose: Hardware H.264 NVENC encoder bound to a caller-supplied D3D11 device via FFmpeg AVHWFramesContext.
// Key items: VideoEncoderConfig, EncodedVideoPacket, NvencEncoder.
// Notes: Manages a bounded pool of D3D11 AVFrame surfaces, extracts SPS/PPS extradata, enforces periodic closed-GOP IDR cadence, and releases all FFmpeg contexts via RAII guards.

use std::{
    ffi::{CString, c_void},
    ptr::{self, NonNull},
    slice,
};

use void_core::has_nal;

use crate::{
    error::{MediaError, ff_check},
    sys,
};

const SURFACE_COUNT: usize = 8;

#[derive(Debug, Clone, Copy)]
pub struct VideoEncoderConfig {
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    pub bitrate: i32,
    pub fast: bool,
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

#[derive(Debug)]
pub struct NvencEncoder {
    surfaces: [OwnedFrame; SURFACE_COUNT],
    packet: OwnedPacket,
    codec: OwnedCodec,
    fps: i32,
    last_idr: i64,
    last_pts: i64,
    requested_idr: i64,
    cursor: usize,
}

impl NvencEncoder {
    /// Creates an NVENC encoder bound to a caller-supplied D3D11 device.
    ///
    /// # Safety
    /// `addref_d3d11_device` must be a valid non-null `ID3D11Device*` that has already been
    /// `AddRef`'d for transfer to FFmpeg's `AVD3D11VADeviceContext`.
    pub unsafe fn new(
        addref_d3d11_device: *mut c_void,
        config: VideoEncoderConfig,
    ) -> Result<Self, MediaError> {
        if addref_d3d11_device.is_null() {
            return Err(MediaError::InvalidConfig("Отсутствует устройство D3D11"));
        }
        // SAFETY: static NUL-terminated encoder name.
        let encoder = unsafe { sys::avcodec_find_encoder_by_name(c"h264_nvenc".as_ptr()) };
        if encoder.is_null() {
            return Err(MediaError::InvalidConfig("В этой сборке FFmpeg отсутствует h264_nvenc."));
        }
        if !supports_d3d11_hw_frames(encoder) {
            return Err(MediaError::InvalidConfig(
                "В этой сборке FFmpeg нет входа D3D11 у h264_nvenc.",
            ));
        }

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
        // SAFETY: caller transferred one `AddRef` of `ID3D11Device*` to FFmpeg.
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

        let surfaces = allocate_surfaces(pool.0)?;
        let packet = OwnedPacket::alloc()?;

        // SAFETY: `encoder` is non-null.
        let codec_raw = unsafe { sys::avcodec_alloc_context3(encoder) };
        let codec = NonNull::new(codec_raw)
            .map(OwnedCodec)
            .ok_or(MediaError::AllocationFailed("AVCodecContext"))?;
        configure_codec(codec.0, pool, config)?;
        // SAFETY: opens `h264_nvenc` with the configured parameters.
        let open_rc = unsafe { sys::avcodec_open2(codec.0.as_ptr(), encoder, ptr::null_mut()) };
        ff_check(
            open_rc,
            "Не удалось запустить NVENC. Проверьте драйвер NVIDIA и закройте другие программы записи",
        )?;

        let self_enc = Self {
            surfaces,
            packet,
            codec,
            fps: config.fps,
            last_idr: -1,
            last_pts: -1,
            requested_idr: -1,
            cursor: 0,
        };
        let extra = self_enc.extradata();
        if !has_nal(extra, 7) || !has_nal(extra, 8) {
            return Err(MediaError::InvalidConfig(
                "Отсутствуют SPS/PPS для H.264. Проверьте версию FFmpeg.",
            ));
        }
        Ok(self_enc)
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
            // SAFETY: checks whether NVENC still holds a reference to this frame.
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
        {
            // SAFETY: `frame` is writable and uniquely owned by `self`.
            let f = unsafe { frame.0.as_mut() };
            f.pts = pts_us;
            f.duration = period;
            f.pict_type = if force { sys::AV_PICTURE_TYPE_I } else { sys::AV_PICTURE_TYPE_NONE };
        }
        // SAFETY: submits the hardware frame to NVENC.
        let send_rc = unsafe { sys::avcodec_send_frame(self.codec.0.as_ptr(), frame.0.as_ptr()) };
        ff_check(send_rc, "Ошибка передачи текстуры NV12 в NVENC")?;
        if force {
            self.requested_idr = pts_us;
        }
        self.receive(on_packet)
    }

    pub fn finish(
        &mut self,
        on_packet: &mut impl FnMut(EncodedVideoPacket<'_>),
    ) -> Result<(), MediaError> {
        // SAFETY: null frame drains delayed packets from NVENC.
        let send_rc = unsafe { sys::avcodec_send_frame(self.codec.0.as_ptr(), ptr::null()) };
        ff_check(send_rc, "Ошибка завершения кодирования NVENC")?;
        self.receive(on_packet)
    }

    fn receive(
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
            ff_check(rc, "Ошибка чтения потока NVENC")?;

            let (pts, dts, flags, duration, data_ptr, size) = {
                // SAFETY: `avcodec_receive_packet` succeeded so packet fields are initialized.
                let pkt = unsafe { self.packet.0.as_ref() };
                (pkt.pts, pkt.dts, pkt.flags, pkt.duration, pkt.data, pkt.size)
            };

            if pts <= self.last_pts || dts != pts {
                // SAFETY: release packet reference before returning error.
                unsafe { sys::av_packet_unref(self.packet.0.as_ptr()) };
                return Err(MediaError::InvalidConfig(
                    "NVENC вернул неожиданные временные метки H.264.",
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
                    "NVENC не выдаёт пригодные кадры IDR. Проверьте драйвер NVIDIA.",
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

fn configure_codec(
    mut codec: NonNull<sys::AVCodecContext>,
    pool: OwnedBuffer,
    config: VideoEncoderConfig,
) -> Result<(), MediaError> {
    let bitrate_i64 = i64::from(config.bitrate);
    let priv_data = {
        // SAFETY: `codec` is uniquely owned before `avcodec_open2`.
        let ctx = unsafe { codec.as_mut() };
        ctx.hw_frames_ctx = pool.into_raw();
        ctx.width = config.width;
        ctx.height = config.height;
        ctx.pix_fmt = sys::AV_PIX_FMT_D3D11;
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

    let preset = if config.fast { "p2" } else { "p4" };
    let delay = if config.fast && config.fps == 60 { "3" } else { "0" };
    let options = [
        ("preset", preset),
        ("tune", "ll"),
        ("profile", "high"),
        ("rc", "cbr"),
        ("forced-idr", "1"),
        ("rc-lookahead", "0"),
        ("zerolatency", "1"),
        ("surfaces", "6"),
        ("delay", delay),
    ];
    for (name, value) in options {
        let c_name = CString::new(name).map_err(|_| MediaError::InvalidConfig("NVENC option"))?;
        let c_val = CString::new(value).map_err(|_| MediaError::InvalidConfig("NVENC value"))?;
        // SAFETY: sets option on `h264_nvenc` private context.
        let rc = unsafe { sys::av_opt_set(priv_data, c_name.as_ptr(), c_val.as_ptr(), 0) };
        ff_check(rc, "Ошибка опции NVENC")?;
    }
    Ok(())
}
