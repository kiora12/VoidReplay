// Module: void-media::mux
// Purpose: Safe RAII fragmented MP4 muxer writing compressed video/audio packets via libavformat without re-encoding.
// Key items: MuxWriter, MuxWriter::new, MuxWriter::write_packet, MuxWriter::close.
// Notes: Configures stream parameters and metadata titles, writes header/trailer with interleaved packet rescaling, and frees AVFormatContext/AVIOContext reliably on drop.

use std::{
    ffi::CString,
    path::Path,
    ptr::{self, NonNull},
};

use void_core::{Packet, Track, TrackId};

use crate::{error::MediaError, sys};

const MAX_EXTRADATA_LEN: usize = 1024 * 1024;

struct AvPacketGuard(NonNull<sys::AVPacket>);

impl AvPacketGuard {
    fn alloc() -> Result<Self, MediaError> {
        // SAFETY: `av_packet_alloc` has no preconditions and returns an owned pointer or null.
        let raw = unsafe { sys::av_packet_alloc() };
        NonNull::new(raw).map(Self).ok_or(MediaError::AllocationFailed("AVPacket"))
    }
}

impl Drop for AvPacketGuard {
    fn drop(&mut self) {
        let mut raw = self.0.as_ptr();
        // SAFETY: `raw` is uniquely owned by this guard and freed exactly once.
        unsafe { sys::av_packet_free(&raw mut raw) };
    }
}

#[derive(Debug)]
pub struct MuxWriter {
    ctx: Option<NonNull<sys::AVFormatContext>>,
    tracks: [Option<NonNull<sys::AVStream>>; TrackId::COUNT],
    previous_dts: [i64; TrackId::COUNT],
    fps: i32,
    open: bool,
    fragmented: bool,
}

impl MuxWriter {
    pub fn new(
        path: &Path,
        tracks: &[Track],
        fps: i32,
        fragmented: bool,
    ) -> Result<Self, MediaError> {
        let path_str = path.to_string_lossy();
        let c_path = CString::new(path_str.as_bytes())
            .map_err(|_| MediaError::InvalidPath(path_str.into_owned()))?;
        let mut out_ptr: *mut sys::AVFormatContext = ptr::null_mut();
        // SAFETY: `out_ptr` is a valid out-pointer; `c_path` and `c"mp4"` are NUL-terminated.
        let alloc_rc = unsafe {
            sys::avformat_alloc_output_context2(
                &raw mut out_ptr,
                ptr::null(),
                c"mp4".as_ptr(),
                c_path.as_ptr(),
            )
        };
        let Some(ctx) = NonNull::new(out_ptr) else {
            return Err(MediaError::OpenOutputFailed);
        };
        if alloc_rc < 0 {
            // SAFETY: `ctx` was just allocated by FFmpeg and is not aliased.
            unsafe { sys::avformat_free_context(ctx.as_ptr()) };
            return Err(MediaError::OpenOutputFailed);
        }

        let mut writer = Self {
            ctx: Some(ctx),
            tracks: [None; TrackId::COUNT],
            previous_dts: [-1; TrackId::COUNT],
            fps,
            open: false,
            fragmented,
        };

        // SAFETY: `ctx` is uniquely owned and `pb` is a valid `*mut *mut AVIOContext` field.
        let pb_slot = unsafe { &raw mut (*ctx.as_ptr()).pb };
        // SAFETY: opens the output MP4 file for writing.
        let open_rc = unsafe { sys::avio_open(pb_slot, c_path.as_ptr(), sys::AVIO_FLAG_WRITE) };
        if open_rc < 0 {
            return Err(MediaError::OpenOutputFailed);
        }

        for track in tracks {
            writer.add_track(track)?;
        }
        writer.write_header()?;
        Ok(writer)
    }

    fn add_track(&mut self, track: &Track) -> Result<(), MediaError> {
        let idx = track.id.as_index();
        let raw_id = track.id.as_raw();
        let Some(ctx) = self.ctx else {
            return Err(MediaError::InvalidTrack(raw_id));
        };
        if self.tracks.get(idx).is_some_and(Option::is_some)
            || track.extra.len() > MAX_EXTRADATA_LEN
        {
            return Err(MediaError::InvalidTrack(raw_id));
        }

        // SAFETY: `ctx` is uniquely owned and valid for adding a stream.
        let stream_ptr = unsafe { sys::avformat_new_stream(ctx.as_ptr(), ptr::null()) };
        let Some(stream) = NonNull::new(stream_ptr) else {
            return Err(MediaError::InvalidTrack(raw_id));
        };
        if let Some(slot) = self.tracks.get_mut(idx) {
            *slot = Some(stream);
        }

        // SAFETY: `stream` was just returned by `avformat_new_stream` and is valid.
        let params_ptr = unsafe { (*stream.as_ptr()).codecpar };
        let Some(params) = NonNull::new(params_ptr) else {
            return Err(MediaError::InvalidTrack(raw_id));
        };

        let is_audio = track.id.is_audio();
        let time_base =
            sys::AVRational { num: 1, den: if is_audio { track.width_or_rate } else { 90_000 } };
        // SAFETY: `stream` is uniquely owned through `self`.
        unsafe { (*stream.as_ptr()).time_base = time_base };
        // SAFETY: `params` is valid and owned by `stream`.
        unsafe {
            (*params.as_ptr()).codec_type =
                if is_audio { sys::AVMEDIA_TYPE_AUDIO } else { sys::AVMEDIA_TYPE_VIDEO };
        };
        // SAFETY: `params` is valid and owned by `stream`.
        unsafe {
            (*params.as_ptr()).codec_id =
                if is_audio { sys::AV_CODEC_ID_AAC } else { sys::AV_CODEC_ID_H264 };
        };

        if is_audio {
            self.configure_audio_stream(stream, params, track)?;
        } else {
            self.configure_video_stream(stream, params, track);
        }

        if !track.extra.is_empty() {
            let extra_len =
                i32::try_from(track.extra.len()).map_err(|_| MediaError::InvalidTrack(raw_id))?;
            let padded = track
                .extra
                .len()
                .checked_add(sys::AV_INPUT_BUFFER_PADDING_SIZE as usize)
                .ok_or(MediaError::InvalidTrack(raw_id))?;
            // SAFETY: `av_mallocz` allocates zero-padded bytes compatible with FFmpeg free.
            let buf = unsafe { sys::av_mallocz(padded) }.cast::<u8>();
            if buf.is_null() {
                return Err(MediaError::AllocationFailed("extradata"));
            }
            // SAFETY: `track.extra` is non-empty and `buf` has at least `track.extra.len()` bytes.
            unsafe { ptr::copy_nonoverlapping(track.extra.as_ptr(), buf, track.extra.len()) };
            // SAFETY: `params` takes ownership of the `av_mallocz` buffer.
            unsafe { (*params.as_ptr()).extradata = buf };
            // SAFETY: matches the copied length.
            unsafe { (*params.as_ptr()).extradata_size = extra_len };
        }
        Ok(())
    }

    const fn configure_video_stream(
        &self,
        mut stream: NonNull<sys::AVStream>,
        mut params: NonNull<sys::AVCodecParameters>,
        track: &Track,
    ) {
        // SAFETY: `params` is a valid stream codec parameters struct owned by `self`.
        let p = unsafe { params.as_mut() };
        p.width = track.width_or_rate;
        p.height = track.height_or_channels;
        p.format = sys::AV_PIX_FMT_YUV420P;
        p.color_range = sys::AVCOL_RANGE_MPEG;
        p.color_space = sys::AVCOL_SPC_BT709;
        p.color_primaries = sys::AVCOL_PRI_BT709;
        p.color_trc = sys::AVCOL_TRC_BT709;
        // SAFETY: `stream` is uniquely owned through `self`.
        let s = unsafe { stream.as_mut() };
        s.avg_frame_rate = sys::AVRational { num: self.fps, den: 1 };
    }

    fn configure_audio_stream(
        &self,
        mut stream: NonNull<sys::AVStream>,
        mut params: NonNull<sys::AVCodecParameters>,
        track: &Track,
    ) -> Result<(), MediaError> {
        let _ = self;
        {
            // SAFETY: `params` is owned by `stream`.
            let p = unsafe { params.as_mut() };
            p.sample_rate = track.width_or_rate;
            p.frame_size = 1024;
            // SAFETY: `ch_layout` is a valid field inside `AVCodecParameters`.
            unsafe {
                sys::av_channel_layout_default(&raw mut p.ch_layout, track.height_or_channels);
            }
        }
        let handler = CString::new(track.id.handler_name())
            .map_err(|_| MediaError::InvalidTrack(track.id.as_raw()))?;
        // SAFETY: `stream` is uniquely owned by `self`.
        let s = unsafe { stream.as_mut() };
        s.disposition =
            if matches!(track.id, TrackId::Mix) { sys::AV_DISPOSITION_DEFAULT } else { 0 };
        // SAFETY: `metadata` dict is updated by FFmpeg and owned by `stream`.
        unsafe {
            sys::av_dict_set(&raw mut s.metadata, c"handler_name".as_ptr(), handler.as_ptr(), 0);
        };
        Ok(())
    }

    fn write_header(&mut self) -> Result<(), MediaError> {
        if self.tracks.first().copied().flatten().is_none() {
            return Err(MediaError::InvalidConfig("Отсутствует видеодорожка"));
        }
        let Some(ctx) = self.ctx else {
            return Err(MediaError::InvalidConfig("Контекст MP4 закрыт"));
        };
        let movflags = if self.fragmented {
            c"frag_keyframe+empty_moov+default_base_moof"
        } else {
            c"frag_keyframe+hybrid_fragmented"
        };
        // SAFETY: `ctx` is uniquely owned by `self`.
        let priv_data = unsafe { (*ctx.as_ptr()).priv_data };
        // SAFETY: `priv_data` is allocated for the MP4 muxer by `avformat_alloc_output_context2`.
        let opt_rc =
            unsafe { sys::av_opt_set(priv_data, c"movflags".as_ptr(), movflags.as_ptr(), 0) };
        if opt_rc < 0 {
            return Err(MediaError::Ffmpeg {
                action: "Ошибка параметров MP4",
                code: opt_rc,
                message: crate::error::ff_strerror(opt_rc),
            });
        }
        // SAFETY: `ctx` is uniquely owned.
        unsafe { (*ctx.as_ptr()).max_interleave_delta = 500_000 };
        // SAFETY: `ctx` is fully configured and ready for header output.
        let hdr_rc = unsafe { sys::avformat_write_header(ctx.as_ptr(), ptr::null_mut()) };
        if hdr_rc < 0 {
            return Err(MediaError::Ffmpeg {
                action: "Ошибка заголовка MP4",
                code: hdr_rc,
                message: crate::error::ff_strerror(hdr_rc),
            });
        }
        self.open = true;
        Ok(())
    }

    pub fn write_packet(
        &mut self,
        packet: &Packet,
        relative_pts_us: i64,
    ) -> Result<(), MediaError> {
        let track_raw = packet.track.as_raw();
        let idx = packet.track.as_index();
        let bytes = &packet.data.bytes;
        let Some(ctx) = self.ctx else {
            return Err(MediaError::WritePacket {
                code: -1,
                track: track_raw,
                pts_us: relative_pts_us,
            });
        };
        let Some(stream) = self.tracks.get(idx).copied().flatten() else {
            return Err(MediaError::WritePacket {
                code: -1,
                track: track_raw,
                pts_us: relative_pts_us,
            });
        };
        if !self.open || bytes.is_empty() || relative_pts_us < 0 {
            return Err(MediaError::WritePacket {
                code: -1,
                track: track_raw,
                pts_us: relative_pts_us,
            });
        }
        let len_i32 = i32::try_from(bytes.len()).map_err(|_| MediaError::WritePacket {
            code: -1,
            track: track_raw,
            pts_us: relative_pts_us,
        })?;

        let mut pkt = AvPacketGuard::alloc()?;
        // SAFETY: `pkt.0` is freshly allocated and `len_i32 > 0`.
        let alloc_rc = unsafe { sys::av_new_packet(pkt.0.as_ptr(), len_i32) };
        if alloc_rc < 0 {
            return Err(MediaError::WritePacket {
                code: alloc_rc,
                track: track_raw,
                pts_us: relative_pts_us,
            });
        }
        // SAFETY: `stream` is valid and owned by `ctx`.
        let stream_ref = unsafe { stream.as_ref() };
        let (stream_index, stream_tb) = (stream_ref.index, stream_ref.time_base);
        {
            // SAFETY: `pkt.0` is uniquely owned and `data` was allocated by `av_new_packet`.
            let p = unsafe { pkt.0.as_mut() };
            // SAFETY: `av_new_packet` succeeded so `p.data` points to `bytes.len()` writable bytes.
            unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), p.data, bytes.len()) };
            p.stream_index = stream_index;
            p.pts = relative_pts_us;
            p.dts = relative_pts_us;
            p.duration = packet.duration_us;
            if packet.key {
                p.flags |= sys::AV_PKT_FLAG_KEY;
            }
        }
        // SAFETY: rescales PTS/DTS/duration from microseconds to the output stream time base.
        unsafe {
            sys::av_packet_rescale_ts(
                pkt.0.as_ptr(),
                sys::AVRational { num: 1, den: 1_000_000 },
                stream_tb,
            );
        };
        if packet.track.is_audio() {
            // SAFETY: fixed AAC-LC frame duration.
            unsafe { (*pkt.0.as_ptr()).duration = 1024 };
        }
        // SAFETY: `pkt.0` is uniquely owned.
        let rescaled_dts = unsafe { (*pkt.0.as_ptr()).dts };
        let Some(prev_slot) = self.previous_dts.get_mut(idx) else {
            return Err(MediaError::WritePacket {
                code: -1,
                track: track_raw,
                pts_us: relative_pts_us,
            });
        };
        if rescaled_dts <= *prev_slot {
            return Err(MediaError::WritePacket {
                code: sys::VR_AVERROR_EINVAL,
                track: track_raw,
                pts_us: relative_pts_us,
            });
        }
        *prev_slot = rescaled_dts;
        // SAFETY: `ctx` and `pkt.0` are valid; `av_interleaved_write_frame` unrefs `pkt.0`.
        let mut rc = unsafe { sys::av_interleaved_write_frame(ctx.as_ptr(), pkt.0.as_ptr()) };
        if rc >= 0 {
            // SAFETY: `ctx` is uniquely owned; guard against null `pb`.
            let pb = unsafe { (*ctx.as_ptr()).pb };
            if !pb.is_null() {
                // SAFETY: `pb` was just checked non-null.
                rc = unsafe { (*pb).error };
            }
        }
        if rc < 0 {
            return Err(MediaError::WritePacket {
                code: rc,
                track: track_raw,
                pts_us: relative_pts_us,
            });
        }
        Ok(())
    }

    pub fn close(mut self) -> Result<(), MediaError> {
        let rc = self.close_inner();
        if rc < 0 {
            return Err(MediaError::CloseFailed(rc));
        }
        Ok(())
    }

    fn close_inner(&mut self) -> i32 {
        let Some(ctx) = self.ctx.take() else {
            return 0;
        };
        let trailer_rc = if self.open {
            self.open = false;
            // SAFETY: `ctx` is uniquely owned and `avformat_write_header` previously succeeded.
            unsafe { sys::av_write_trailer(ctx.as_ptr()) }
        } else {
            -1
        };
        // SAFETY: `ctx` is uniquely owned.
        let pb = unsafe { (*ctx.as_ptr()).pb };
        let (io_err, close_err) = if pb.is_null() {
            (0, 0)
        } else {
            // SAFETY: `pb` is non-null and uniquely owned by `ctx`.
            unsafe { sys::avio_flush(pb) };
            // SAFETY: `pb` is non-null.
            let io_e = unsafe { (*pb).error };
            // SAFETY: `ctx` is uniquely owned.
            let pb_slot = unsafe { &raw mut (*ctx.as_ptr()).pb };
            // SAFETY: `avio_closep` closes `pb` and sets it to null.
            let close_e = unsafe { sys::avio_closep(pb_slot) };
            (io_e, close_e)
        };
        // SAFETY: `ctx` was taken out of `self.ctx`, so it is freed exactly once.
        unsafe { sys::avformat_free_context(ctx.as_ptr()) };
        if trailer_rc < 0 {
            trailer_rc
        } else if io_err < 0 {
            io_err
        } else {
            close_err
        }
    }
}

impl Drop for MuxWriter {
    fn drop(&mut self) {
        let _ = self.close_inner();
    }
}
