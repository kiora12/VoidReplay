// Module: void-platform-win::video
// Purpose: Windows.Graphics.Capture (WGC) frame acquisition, DXGI SDR/HDR check, D3D11 VideoProcessor BGRA-to-NV12 scaling, and NVENC encoding loop.
// Key items: run_video.
// Notes: Uses RAII guards for WinRT apartment, event handles, and D3D11 VideoProcessor stream arrays; handles window resize recreation and emits compressed H.264 packets with monotonic QPC timestamps.

use void_core::{Settings, Source, WindowHandle};

use crate::{capture::WorkerSink, error::PlatformError};

#[cfg(windows)]
mod imp {
    use std::{
        ffi::c_void,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    use void_core::{CaptureEvent, FrameClock, Settings, Source, Track, TrackId, WindowHandle};
    use void_media::{NvencEncoder, VideoEncoderConfig, version_info};
    use windows::{
        Foundation::TypedEventHandler,
        Graphics::{
            Capture::{
                Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
                GraphicsCaptureSession,
            },
            DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
            SizeInt32,
        },
        System::Profile::AnalyticsInfo,
        UI::WindowId,
        Win32::{
            Foundation::{CloseHandle, HANDLE, HMODULE, HWND, RECT, WAIT_FAILED},
            Graphics::{
                Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
                Direct3D11::{
                    D3D11_BIND_RENDER_TARGET, D3D11_BOX, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                    D3D11_USAGE_DEFAULT, D3D11_VIDEO_COLOR, D3D11_VIDEO_COLOR_0,
                    D3D11_VIDEO_COLOR_RGBA, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
                    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
                    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
                    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
                    D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
                    D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11CreateDevice, ID3D11Device,
                    ID3D11DeviceContext, ID3D11Multithread, ID3D11Resource, ID3D11Texture2D,
                    ID3D11VideoContext1, ID3D11VideoDevice, ID3D11VideoProcessor,
                    ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorEnumerator1,
                    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
                },
                Dwm::DwmFlush,
                Dxgi::{
                    Common::{
                        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                        DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
                        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
                    },
                    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIDevice, IDXGIFactory1,
                    IDXGIOutput6,
                },
                Gdi::{HMONITOR, MONITOR_DEFAULTTONULL, MonitorFromWindow},
            },
            System::{
                SystemInformation::GetTickCount64,
                Threading::{CreateEventW, SetEvent, WaitForSingleObject},
                WinRT::{
                    Direct3D11::{
                        CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
                    },
                    Graphics::Capture::IGraphicsCaptureItemInterop,
                    RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
                },
            },
            UI::WindowsAndMessaging::{
                GA_ROOT, GetAncestor, GetDesktopWindow, GetShellWindow, GetWindowThreadProcessId,
                IsWindow,
            },
        },
        core::{BOOL, GUID, HRESULT, IInspectable_Vtbl, IUnknown, Interface, factory},
    };
    use windows_collections::{IIterable, IVectorView};

    use crate::{capture::WorkerSink, error::PlatformError};

    // Windows.Graphics.winmd, UniversalApiContract 19. These two optional
    // interfaces are newer than the windows 0.62 projections. Query the actual
    // session and frame, so older Windows builds retain display affinity.
    #[repr(transparent)]
    #[derive(Clone)]
    struct DisplaySession(IUnknown);

    #[repr(C)]
    struct DisplaySessionVtable {
        base: IInspectable_Vtbl,
        set_exclusions: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut u64) -> HRESULT,
        get_exclusions: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    }

    // SAFETY: transparent COM pointer, IID and methods in metadata order for
    // IDisplayGraphicsCaptureSession with IIterable/IVectorView<WindowId>.
    unsafe impl Interface for DisplaySession {
        type Vtable = DisplaySessionVtable;
        const IID: GUID = GUID::from_u128(0xbb91f61b_218a_587d_8580_2701a74c0525);
    }

    #[repr(transparent)]
    #[derive(Clone)]
    struct Frame3(IUnknown);

    #[repr(C)]
    struct Frame3Vtable {
        base: IInspectable_Vtbl,
        configuration_iteration: unsafe extern "system" fn(*mut c_void, *mut u64) -> HRESULT,
    }

    // SAFETY: IDirect3D11CaptureFrame3 adds one UInt64 property to IInspectable.
    unsafe impl Interface for Frame3 {
        type Vtable = Frame3Vtable;
        const IID: GUID = GUID::from_u128(0x71616dc8_fea5_5741_a3d8_591acc39a9ee);
    }

    fn exclude_overlay(session: &GraphicsCaptureSession, windows: &[WindowHandle]) -> Option<u64> {
        let display = session.cast::<DisplaySession>().ok()?;
        let wanted = windows
            .iter()
            .map(|w| u64::try_from(w.0).ok().map(|value| WindowId { Value: value }))
            .collect::<Option<Vec<_>>>()?;
        let ids = IIterable::<WindowId>::from(wanted.clone());
        let mut iteration = 0_u64;
        // SAFETY: `display` and `ids` own both COM references throughout the call.
        // The output is a writable UInt64, as declared by SetWindowExclusionList.
        unsafe {
            (display.vtable().set_exclusions)(display.as_raw(), ids.as_raw(), &mut iteration)
        }
        .ok()
        .ok()?;
        let mut list = std::ptr::null_mut();
        // SAFETY: writable, initially null IVectorView<WindowId> out pointer.
        unsafe { (display.vtable().get_exclusions)(display.as_raw(), &mut list) }.ok().ok()?;
        if list.is_null() {
            return None;
        }
        // SAFETY: a successful GetWindowExclusionList transfers one owned
        // IVectorView<WindowId> reference. The wrapper releases it on all exits.
        let actual = unsafe { IVectorView::<WindowId>::from_raw(list) };
        let count = actual.Size().ok()?;
        if usize::try_from(count).ok()? != wanted.len() {
            return None;
        }
        let confirmed = (0..count).map(|i| actual.GetAt(i).ok()).collect::<Option<Vec<_>>>()?;
        wanted.iter().all(|id| confirmed.contains(id)).then_some(iteration)
    }

    fn frame_iteration(frame: &Direct3D11CaptureFrame) -> Option<u64> {
        let frame = frame.cast::<Frame3>().ok()?;
        let mut iteration = 0_u64;
        // SAFETY: QueryInterface succeeded and iteration points to a live UInt64.
        unsafe { (frame.vtable().configuration_iteration)(frame.as_raw(), &mut iteration) }
            .ok()
            .ok()?;
        Some(iteration)
    }

    #[derive(Clone, Default, PartialEq, Eq)]
    struct FilterRequest {
        generation: i32,
        windows: Arc<[WindowHandle]>,
    }
    impl FilterRequest {
        fn replace(&mut self, windows: &[WindowHandle]) -> i32 {
            self.generation = self.generation.checked_add(1).unwrap_or(1);
            self.windows = windows.into();
            if windows.is_empty() { 0 } else { self.generation }
        }
        fn valid(&self) -> bool {
            !self.windows.is_empty()
                && self.windows.iter().all(|w| {
                    let hwnd = HWND(w.0 as *mut c_void);
                    let mut pid = 0_u32;
                    // SAFETY: HWND ownership is queried without dereferencing it.
                    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
                    pid == std::process::id()
                    // SAFETY: hidden windows (toast and the inactive viewport)
                    // must be excluded before they can become visible.
                    && unsafe { GetAncestor(hwnd, GA_ROOT) } == hwnd
                })
        }
    }

    static FILTER: std::sync::LazyLock<Mutex<FilterRequest>> =
        std::sync::LazyLock::new(|| Mutex::new(FilterRequest::default()));

    pub(super) fn request_overlay_filter(windows: &[WindowHandle]) -> i32 {
        // SAFETY: synchronize the compositor once when the list changes.
        let windows =
            if !windows.is_empty() && unsafe { DwmFlush() }.is_err() { &[] } else { windows };
        FILTER.lock().map_or(0, |mut state| state.replace(windows))
    }

    #[derive(Default)]
    struct MonitorFilter {
        current: FilterRequest,
        pending: Option<u64>,
    }

    impl MonitorFilter {
        fn update(
            &mut self,
            sink: &WorkerSink,
            session: &GraphicsCaptureSession,
            frame: &Direct3D11CaptureFrame,
        ) {
            // Take a snapshot without holding a lock across Windows calls,
            // message delivery or another frame. Retry contention next frame.
            let Some(request) = FILTER.try_lock().ok().map(|guard| guard.clone()) else {
                return;
            };
            if request != self.current {
                self.current = request.clone();
                self.pending = None;
                if request.windows.is_empty() {
                    return;
                }
                if request.valid() {
                    self.pending = exclude_overlay(session, &request.windows);
                }
                if self.pending.is_some() {
                    // This frame predates the SetWindowExclusionList call.
                    return;
                }
            } else if let Some(needed) = self.pending.take() {
                if let Some(applied) = frame_iteration(frame) {
                    if applied < needed {
                        self.pending = Some(needed);
                        return;
                    }
                    if request.valid() {
                        // Never confirm a stale request if the overlay was
                        // hidden or recreated while WGC applied the filter.
                        if FILTER.try_lock().is_ok_and(|state| *state == request) {
                            sink.emit_event(CaptureEvent::OverlayFilter(request.generation));
                        }
                        return;
                    }
                }
            } else {
                return;
            }
            sink.emit_event(CaptureEvent::Log(
                "WGC · окна VOID защищены от захвата до подтверждения фильтра".into(),
            ));
        }
    }

    #[cfg(test)]
    mod overlay_tests {
        use super::{FilterRequest, WindowHandle};

        #[test]
        fn reopening_rejects_a_previous_confirmation_even_with_the_same_hwnd() {
            let mut request = FilterRequest::default();
            let first = request.replace(&[WindowHandle(42)]);
            assert!(first > 0);
            assert_eq!(request.replace(&[]), 0);
            let second = request.replace(&[WindowHandle(42)]);
            assert!(second > 0);
            assert_ne!(first, second);
            assert_ne!(request.replace(&[WindowHandle(42), WindowHandle(73)]), second);
            request.generation = i32::MAX;
            assert_eq!(request.replace(&[WindowHandle(42)]), 1);
        }
    }

    struct WinRtApartment;

    impl WinRtApartment {
        fn init() -> Result<Self, PlatformError> {
            // SAFETY: initializes WinRT MTA on this dedicated capture worker thread.
            unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|e| PlatformError::Win32 {
                action: "RoInitialize",
                detail: e.to_string(),
            })?;
            Ok(Self)
        }
    }

    impl Drop for WinRtApartment {
        fn drop(&mut self) {
            // SAFETY: balances `RoInitialize` on the same worker thread.
            unsafe { RoUninitialize() };
        }
    }

    struct WakeEvent {
        handle: HANDLE,
        closed: AtomicBool,
    }

    // SAFETY: Win32 event HANDLE is safe to signal across threads via `SetEvent`.
    unsafe impl Send for WakeEvent {}
    // SAFETY: Win32 event HANDLE is safe to signal concurrently via `SetEvent`.
    unsafe impl Sync for WakeEvent {}

    impl WakeEvent {
        fn new() -> Result<Self, PlatformError> {
            // SAFETY: creates an unnamed auto-reset event.
            let handle = unsafe { CreateEventW(None, false, false, None) }.map_err(|e| {
                PlatformError::Win32 { action: "CreateEventW", detail: e.to_string() }
            })?;
            Ok(Self { handle, closed: AtomicBool::new(false) })
        }

        fn signal(&self) {
            // SAFETY: `self.handle` stays live until `WakeEvent` drops after event handlers revoke.
            let _ = unsafe { SetEvent(self.handle) };
        }
    }

    impl Drop for WakeEvent {
        fn drop(&mut self) {
            if !self.handle.is_invalid() {
                // SAFETY: uniquely owned event handle.
                let _ = unsafe { CloseHandle(self.handle) };
            }
        }
    }

    struct Gpu {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        video: ID3D11VideoDevice,
        processor: ID3D11VideoContext1,
    }

    impl Gpu {
        fn init(dxgi: &IDXGIFactory1, sink: Option<&WorkerSink>) -> Result<Self, PlatformError> {
            let mut chosen = None;
            let mut desc = windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1::default();
            for idx in 0_u32.. {
                // SAFETY: enumerates DXGI adapters starting at 0.
                let Ok(adapter) = (unsafe { dxgi.EnumAdapters1(idx) }) else {
                    break;
                };
                // SAFETY: reads adapter description.
                desc = unsafe { adapter.GetDesc1() }.map_err(|e| PlatformError::Win32 {
                    action: "IDXGIAdapter1::GetDesc1",
                    detail: e.to_string(),
                })?;
                if desc.VendorId == 0x10de
                    && (desc.Flags & u32::try_from(DXGI_ADAPTER_FLAG_SOFTWARE.0).unwrap_or(0)) == 0
                {
                    chosen = Some(adapter);
                    break;
                }
            }
            let Some(adapter) = chosen else {
                return Err(PlatformError::msg(
                    "Адаптер NVIDIA не найден. Для захвата требуется GeForce с NVENC и актуальный драйвер.",
                ));
            };
            let len =
                desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(desc.Description.get(..len).unwrap_or(&[]));
            // SAFETY: checks driver version via `IDXGIDevice` support query.
            let umd_res = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) };
            let (known, umd) = umd_res.map_or((false, 0), |v| (true, v));
            let hi = u32::try_from((umd >> 32) & 0xFFFF_FFFF).unwrap_or(0);
            let lo = u32::try_from(umd & 0xFFFF_FFFF).unwrap_or(0);
            let info = format!(
                "{name}, LUID {:08X}:{:08X}, DXGI UMD {}{}.{}.{}.{}, FFmpeg {}",
                desc.AdapterLuid.HighPart,
                desc.AdapterLuid.LowPart,
                if known { "" } else { "н/д " },
                hi >> 16,
                hi & 0xFFFF,
                lo >> 16,
                lo & 0xFFFF,
                version_info()
            );
            if let Some(sink) = sink {
                sink.emit_event(CaptureEvent::Log(info));
            }

            let mut device = None;
            let mut context = None;
            // SAFETY: creates D3D11 device with BGRA and video processor support on the NVIDIA adapter.
            unsafe {
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&raw mut device),
                    None,
                    Some(&raw mut context),
                )
            }
            .map_err(|e| PlatformError::Win32 {
                action: "D3D11CreateDevice",
                detail: e.to_string(),
            })?;
            let (Some(device), Some(context)) = (device, context) else {
                return Err(PlatformError::msg("Не удалось создать устройство D3D11"));
            };
            let multithread: ID3D11Multithread = context.cast().map_err(|e| {
                PlatformError::Win32 { action: "ID3D11Multithread", detail: e.to_string() }
            })?;
            // SAFETY: enables thread-safe D3D11 immediate context access shared with NVENC.
            let _ = unsafe { multithread.SetMultithreadProtected(true) };
            let video: ID3D11VideoDevice = device.cast().map_err(|e| PlatformError::Win32 {
                action: "ID3D11VideoDevice",
                detail: e.to_string(),
            })?;
            let processor: ID3D11VideoContext1 = context.cast().map_err(|e| {
                PlatformError::Win32 { action: "ID3D11VideoContext1", detail: e.to_string() }
            })?;
            Ok(Self { device, context, video, processor })
        }

        fn wgc_device(&self) -> Result<IDirect3DDevice, PlatformError> {
            let dxgi: IDXGIDevice = self.device.cast().map_err(|e| PlatformError::Win32 {
                action: "IDXGIDevice",
                detail: e.to_string(),
            })?;
            // SAFETY: wraps our DXGI device into a WinRT `IDirect3DDevice`.
            let inspectable =
                unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }.map_err(|e| {
                    PlatformError::Win32 {
                        action: "CreateDirect3D11DeviceFromDXGIDevice",
                        detail: e.to_string(),
                    }
                })?;
            inspectable.cast().map_err(|e| PlatformError::Win32 {
                action: "IDirect3DDevice",
                detail: e.to_string(),
            })
        }
    }

    fn create_factory() -> Result<IDXGIFactory1, PlatformError> {
        // SAFETY: creates a DXGI factory for adapter and HDR enumeration.
        unsafe { CreateDXGIFactory1() }.map_err(|e| PlatformError::Win32 {
            action: "CreateDXGIFactory1",
            detail: e.to_string(),
        })
    }

    fn check_sdr(dxgi: &IDXGIFactory1, display: HMONITOR) -> Result<(), PlatformError> {
        if display.is_invalid() {
            return Ok(());
        }
        for adapter_idx in 0_u32.. {
            // SAFETY: enumerates adapters.
            let Ok(adapter) = (unsafe { dxgi.EnumAdapters1(adapter_idx) }) else {
                return Ok(());
            };
            for out_idx in 0_u32.. {
                // SAFETY: enumerates outputs per adapter.
                let Ok(output) = (unsafe { adapter.EnumOutputs(out_idx) }) else {
                    break;
                };
                let Ok(out6) = output.cast::<IDXGIOutput6>() else {
                    continue;
                };
                // SAFETY: queries output HDR color space.
                let Ok(desc) = (unsafe { out6.GetDesc1() }) else {
                    continue;
                };
                if desc.Monitor != display {
                    continue;
                }
                if desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
                    return Err(PlatformError::msg(
                        "Дисплей работает в HDR. Включите SDR в параметрах экрана и повторите захват.",
                    ));
                }
                return Ok(());
            }
        }
        Ok(())
    }

    struct StreamGuard([D3D11_VIDEO_PROCESSOR_STREAM; 1]);

    impl StreamGuard {
        fn new(frame_index: u32, input: &ID3D11VideoProcessorInputView) -> Self {
            Self([D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: BOOL(1),
                InputFrameOrField: frame_index,
                pInputSurface: std::mem::ManuallyDrop::new(Some(input.clone())),
                ..Default::default()
            }])
        }
    }

    impl Drop for StreamGuard {
        fn drop(&mut self) {
            if let Some(slot) = self.0.first_mut() {
                // SAFETY: `StreamGuard` uniquely owns the cloned COM reference stored in `pInputSurface`.
                unsafe { std::mem::ManuallyDrop::drop(&mut slot.pInputSurface) };
            }
        }
    }

    struct Converter {
        formats: Option<ID3D11VideoProcessorEnumerator>,
        processor: Option<ID3D11VideoProcessor>,
        input_tex: Option<ID3D11Texture2D>,
        input_view: Option<ID3D11VideoProcessorInputView>,
        output_views: [Option<ID3D11VideoProcessorOutputView>; 8],
        size: SizeInt32,
        frame_index: u32,
        try_direct: bool,
        width: i32,
        height: i32,
        fps: i32,
    }

    impl Converter {
        const fn new(width: i32, height: i32, fps: i32) -> Self {
            Self {
                formats: None,
                processor: None,
                input_tex: None,
                input_view: None,
                output_views: [const { None }; 8],
                size: SizeInt32 { Width: 0, Height: 0 },
                frame_index: 0,
                try_direct: false,
                width,
                height,
                fps,
            }
        }

        #[allow(clippy::too_many_lines)]
        fn resize(&mut self, gpu: &Gpu, src: SizeInt32) -> Result<(), PlatformError> {
            self.output_views = [const { None }; 8];
            self.input_view = None;
            self.input_tex = None;
            self.processor = None;
            self.formats = None;
            self.frame_index = 0;
            self.size = src;

            let fps_u32 = u32::try_from(self.fps.max(1)).unwrap_or(60);
            let src_w = u32::try_from((src.Width + 1) & !1).unwrap_or(2);
            let src_h = u32::try_from((src.Height + 1) & !1).unwrap_or(2);
            let dst_w = u32::try_from(self.width).unwrap_or(1920);
            let dst_h = u32::try_from(self.height).unwrap_or(1080);

            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: fps_u32, Denominator: 1 },
                InputWidth: src_w,
                InputHeight: src_h,
                OutputFrameRate: DXGI_RATIONAL { Numerator: fps_u32, Denominator: 1 },
                OutputWidth: dst_w,
                OutputHeight: dst_h,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };
            // SAFETY: creates video processor enumerator on `gpu.video`.
            let formats = unsafe { gpu.video.CreateVideoProcessorEnumerator(&raw const desc) }
                .map_err(|e| PlatformError::Win32 {
                    action: "CreateVideoProcessorEnumerator",
                    detail: e.to_string(),
                })?;
            let enum1: ID3D11VideoProcessorEnumerator1 =
                formats.cast().map_err(|e| PlatformError::Win32 {
                    action: "ID3D11VideoProcessorEnumerator1",
                    detail: e.to_string(),
                })?;
            let src_space = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
            let dst_space = DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
            // SAFETY: checks driver BGRA -> NV12 BT.709 support.
            let supported = unsafe {
                enum1.CheckVideoProcessorFormatConversion(
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    src_space,
                    DXGI_FORMAT_NV12,
                    dst_space,
                )
            }
            .map_err(|e| PlatformError::Win32 {
                action: "CheckVideoProcessorFormatConversion",
                detail: e.to_string(),
            })?;
            if !supported.as_bool() {
                return Err(PlatformError::msg(
                    "Драйвер D3D11 не поддерживает BGRA → NV12 BT.709.",
                ));
            }
            // SAFETY: creates video processor instance.
            let vp = unsafe { gpu.video.CreateVideoProcessor(&formats, 0) }.map_err(|e| {
                PlatformError::Win32 { action: "CreateVideoProcessor", detail: e.to_string() }
            })?;

            self.try_direct = (src.Width & 1) == 0 && (src.Height & 1) == 0;
            let scale = (f64::from(self.width) / f64::from(src.Width))
                .min(f64::from(self.height) / f64::from(src.Height));
            #[allow(clippy::cast_possible_truncation)]
            let fit_w =
                ((f64::from(src.Width).mul_add(scale, 0.5)) as i32 & !1).clamp(2, self.width);
            #[allow(clippy::cast_possible_truncation)]
            let fit_h =
                ((f64::from(src.Height).mul_add(scale, 0.5)) as i32 & !1).clamp(2, self.height);
            let off_x = ((self.width - fit_w) / 2) & !1;
            let off_y = ((self.height - fit_h) / 2) & !1;
            let area = RECT { left: 0, top: 0, right: src.Width, bottom: src.Height };
            let fit = RECT { left: off_x, top: off_y, right: off_x + fit_w, bottom: off_y + fit_h };
            let full = RECT { left: 0, top: 0, right: self.width, bottom: self.height };
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 },
                },
            };
            // SAFETY: configures color spaces, letterboxing, and frame format on `vp`.
            unsafe {
                gpu.processor.VideoProcessorSetStreamFrameFormat(
                    &vp,
                    0,
                    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                );
            }
            // SAFETY: disables automatic driver processing.
            unsafe { gpu.processor.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false) };
            // SAFETY: sets input RGB BT.709 color space.
            unsafe { gpu.processor.VideoProcessorSetStreamColorSpace1(&vp, 0, src_space) };
            // SAFETY: sets output YCbCr BT.709 studio-range color space.
            unsafe { gpu.processor.VideoProcessorSetOutputColorSpace1(&vp, dst_space) };
            // SAFETY: sets source crop rect.
            unsafe {
                gpu.processor.VideoProcessorSetStreamSourceRect(
                    &vp,
                    0,
                    true,
                    Some(&raw const area),
                );
            }
            // SAFETY: sets aspect-preserving destination rect.
            unsafe {
                gpu.processor.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&raw const fit));
            }
            // SAFETY: sets full output target rect.
            unsafe {
                gpu.processor.VideoProcessorSetOutputTargetRect(&vp, true, Some(&raw const full));
            }
            // SAFETY: sets solid black letterbox background.
            unsafe {
                gpu.processor.VideoProcessorSetOutputBackgroundColor(&vp, false, &raw const black);
            }

            self.formats = Some(formats);
            self.processor = Some(vp);
            Ok(())
        }

        #[allow(clippy::too_many_lines)]
        fn convert(
            &mut self,
            gpu: &Gpu,
            frame: &Direct3D11CaptureFrame,
            slot: usize,
            target_tex_raw: *mut c_void,
        ) -> Result<(), PlatformError> {
            let src = frame.ContentSize().map_err(|e| PlatformError::Win32 {
                action: "ContentSize",
                detail: e.to_string(),
            })?;
            if src.Width != self.size.Width || src.Height != self.size.Height {
                self.resize(gpu, src)?;
            }
            let (Some(formats), Some(vp)) = (self.formats.as_ref(), self.processor.as_ref()) else {
                return Err(PlatformError::msg("Видеопроцессор D3D11 не инициализирован"));
            };
            let surface = frame
                .Surface()
                .map_err(|e| PlatformError::Win32 { action: "Surface", detail: e.to_string() })?;
            let access: IDirect3DDxgiInterfaceAccess =
                surface.cast().map_err(|e| PlatformError::Win32 {
                    action: "IDirect3DDxgiInterfaceAccess",
                    detail: e.to_string(),
                })?;
            // SAFETY: extracts the underlying `ID3D11Texture2D` from the checked-out WGC surface.
            let texture: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(|e| {
                PlatformError::Win32 { action: "GetInterface", detail: e.to_string() }
            })?;

            if self.output_views.get(slot).is_some_and(Option::is_none) {
                if target_tex_raw.is_null() {
                    return Err(PlatformError::msg("Пустая выходная текстура NV12"));
                }
                // SAFETY: `target_tex_raw` is a live borrowed `ID3D11Texture2D*` from FFmpeg's frame pool.
                let out_res = unsafe { ID3D11Resource::from_raw_borrowed(&target_tex_raw) };
                let Some(out_res) = out_res else {
                    return Err(PlatformError::msg("Не удалось получить ID3D11Resource для NV12"));
                };
                let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: windows::Win32::Graphics::Direct3D11::D3D11_TEX2D_VPOV {
                            MipSlice: 0,
                        },
                    },
                };
                let mut view_out = None;
                // SAFETY: creates output view targeting the NVENC texture.
                unsafe {
                    gpu.video.CreateVideoProcessorOutputView(
                        out_res,
                        formats,
                        &raw const out_desc,
                        Some(&raw mut view_out),
                    )
                }
                .map_err(|e| PlatformError::Win32 {
                    action: "CreateVideoProcessorOutputView",
                    detail: e.to_string(),
                })?;
                if let Some(cell) = self.output_views.get_mut(slot) {
                    *cell = view_out;
                }
            }
            let Some(out_view) = self.output_views.get(slot).and_then(Option::as_ref) else {
                return Err(PlatformError::msg("Нет выходного view NV12"));
            };

            let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: windows::Win32::Graphics::Direct3D11::D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };

            if self.try_direct {
                let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
                // SAFETY: reads WGC texture dimensions and format.
                unsafe { texture.GetDesc(&raw mut tex_desc) };
                if tex_desc.Width == u32::try_from(self.size.Width).unwrap_or(0)
                    && tex_desc.Height == u32::try_from(self.size.Height).unwrap_or(0)
                    && tex_desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM
                    && tex_desc.ArraySize == 1
                    && tex_desc.SampleDesc.Count == 1
                {
                    let mut borrowed_view = None;
                    // SAFETY: attempts zero-copy video processor input view on the live WGC texture.
                    let ok = unsafe {
                        gpu.video.CreateVideoProcessorInputView(
                            &texture,
                            formats,
                            &raw const in_desc,
                            Some(&raw mut borrowed_view),
                        )
                    }
                    .is_ok();
                    if ok && let Some(bv) = borrowed_view {
                        let stream = StreamGuard::new(self.frame_index, &bv);
                        // SAFETY: converts BGRA -> NV12 directly on GPU without an intermediate copy.
                        let blt_ok = unsafe {
                            gpu.processor.VideoProcessorBlt(
                                vp,
                                out_view,
                                self.frame_index,
                                &stream.0,
                            )
                        }
                        .is_ok();
                        drop(stream);
                        drop(bv);
                        if blt_ok {
                            self.frame_index = self.frame_index.wrapping_add(1);
                            return Ok(());
                        }
                    }
                }
                self.try_direct = false;
            }

            if self.input_tex.is_none() {
                let tex_desc = D3D11_TEXTURE2D_DESC {
                    Width: u32::try_from((self.size.Width + 1) & !1).unwrap_or(2),
                    Height: u32::try_from((self.size.Height + 1) & !1).unwrap_or(2),
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: u32::try_from(D3D11_BIND_RENDER_TARGET.0).unwrap_or(0),
                    ..Default::default()
                };
                let mut created = None;
                // SAFETY: creates reusable BGRA staging texture for incompatible/odd-sized surfaces.
                unsafe {
                    gpu.device.CreateTexture2D(&raw const tex_desc, None, Some(&raw mut created))
                }
                .map_err(|e| PlatformError::Win32 {
                    action: "CreateTexture2D",
                    detail: e.to_string(),
                })?;
                let Some(tex) = created else {
                    return Err(PlatformError::msg("Не удалось создать текстуру BGRA"));
                };
                let mut view = None;
                // SAFETY: creates input view bound to our reusable BGRA texture.
                unsafe {
                    gpu.video.CreateVideoProcessorInputView(
                        &tex,
                        formats,
                        &raw const in_desc,
                        Some(&raw mut view),
                    )
                }
                .map_err(|e| PlatformError::Win32 {
                    action: "CreateVideoProcessorInputView",
                    detail: e.to_string(),
                })?;
                self.input_tex = Some(tex);
                self.input_view = view;
            }

            let (Some(in_tex), Some(in_view)) = (self.input_tex.as_ref(), self.input_view.as_ref())
            else {
                return Err(PlatformError::msg("Нет входной текстуры BGRA"));
            };
            let region = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: u32::try_from(self.size.Width).unwrap_or(0),
                bottom: u32::try_from(self.size.Height).unwrap_or(0),
                back: 1,
            };
            // SAFETY: copies WGC surface region into our reusable even-sized BGRA texture.
            unsafe {
                gpu.context.CopySubresourceRegion(
                    in_tex,
                    0,
                    0,
                    0,
                    0,
                    &texture,
                    0,
                    Some(&raw const region),
                );
            };
            let stream = StreamGuard::new(self.frame_index, in_view);
            // SAFETY: converts BGRA -> NV12 on GPU into `out_view`.
            let blt_res = unsafe {
                gpu.processor.VideoProcessorBlt(vp, out_view, self.frame_index, &stream.0)
            };
            drop(stream);
            self.frame_index = self.frame_index.wrapping_add(1);
            blt_res.map_err(|e| PlatformError::Win32 {
                action: "VideoProcessorBlt",
                detail: e.to_string(),
            })
        }
    }

    struct CaptureGuard {
        pool: Option<Direct3D11CaptureFramePool>,
        session: Option<GraphicsCaptureSession>,
    }

    impl Drop for CaptureGuard {
        fn drop(&mut self) {
            if let Some(session) = self.session.take() {
                let _ = session.Close();
            }
            if let Some(pool) = self.pool.take() {
                let _ = pool.Close();
            }
        }
    }

    /// Optional diagnostic. Read only the frame configuration number. This
    /// code never requests the pixel surface and has no encoder or audio path.
    pub(super) fn probe_exclusions(windows: &[WindowHandle]) -> Option<(bool, bool)> {
        let _apartment = WinRtApartment::init().ok()?;
        if !(FilterRequest { generation: 1, windows: windows.into() }).valid() {
            return None;
        }
        let panel = HWND(windows.first()?.0 as *mut c_void);
        // SAFETY: the target belongs to this process and was validated above.
        let display = unsafe {
            MonitorFromWindow(panel, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST)
        };
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ok()?;
        // SAFETY: display is a borrowed HMONITOR on the same desktop.
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(display) }.ok()?;
        let gpu = Gpu::init(&create_factory().ok()?, None).ok()?;
        let dev = gpu.wgc_device().ok()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &dev,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            item.Size().ok()?,
        )
        .ok()?;
        let session = pool.CreateCaptureSession(&item).ok()?;
        let _guard = CaptureGuard { pool: Some(pool.clone()), session: Some(session.clone()) };
        let _ = session.SetIsBorderRequired(false);
        session.StartCapture().ok()?;
        let borderless = matches!(session.IsBorderRequired(), Ok(false));
        let Some(expected) = exclude_overlay(&session, windows) else {
            return Some((borderless, false));
        };
        for _ in 0..100 {
            if let Ok(frame) = pool.TryGetNextFrame() {
                let applied = frame_iteration(&frame).is_some_and(|n| n >= expected);
                let _ = frame.Close();
                if applied {
                    return Some((borderless, true));
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(6));
        }
        Some((borderless, false))
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn run_video(
        sink: &WorkerSink,
        source: &Source,
        settings: &Settings,
    ) -> Result<(), PlatformError> {
        let _apartment = WinRtApartment::init()?;
        if let Ok(info) = AnalyticsInfo::VersionInfo()
            && let Ok(ver_str) = info.DeviceFamilyVersion()
            && let Ok(v) = ver_str.to_string_lossy().parse::<u64>()
        {
            sink.emit_event(CaptureEvent::Log(format!(
                "Windows, сборка {}.{}",
                (v >> 16) & 0xFFFF,
                v & 0xFFFF
            )));
        }

        let target = source.hwnd;
        let width = settings.width;
        let height = settings.height;
        let fps = settings.fps;
        let bitrate = settings.mbps.saturating_mul(1_000_000);
        let fast = settings.fast_nvenc;
        if target == 0 || width < 2 || height < 2 || (width & 1) != 0 || (height & 1) != 0 {
            return Err(PlatformError::msg(
                "Проверьте выбранное окно, размер видео, частоту и битрейт.",
            ));
        }
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err(PlatformError::msg(
                "Захват Windows Graphics Capture недоступен. Проверьте параметры конфиденциальности.",
            ));
        }

        let window = HWND(target as *mut c_void);
        if !source.monitor {
            // SAFETY: validates that target HWND is a real application window.
            let invalid = !unsafe { IsWindow(Some(window)) }.as_bool()
                // SAFETY: rejects desktop window.
                || window == unsafe { GetDesktopWindow() }
                // SAFETY: rejects shell window.
                || window == unsafe { GetShellWindow() };
            if invalid {
                return Err(PlatformError::msg(
                    "Выберите доступное окно игры. Для записи экрана выберите монитор явно.",
                ));
            }
        }
        let get_display = || {
            if source.monitor {
                HMONITOR(target as *mut c_void)
            } else {
                // SAFETY: queries monitor hosting the captured window.
                unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONULL) }
            }
        };

        let mut dxgi = create_factory()?;
        let mut current_display = get_display();
        check_sdr(&dxgi, current_display)?;

        let interop: IGraphicsCaptureItemInterop =
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|e| {
                PlatformError::Win32 {
                    action: "IGraphicsCaptureItemInterop",
                    detail: e.to_string(),
                }
            })?;
        let item: GraphicsCaptureItem = if source.monitor {
            // SAFETY: creates a WGC item for the selected monitor.
            unsafe { interop.CreateForMonitor(current_display) }.map_err(|e| {
                PlatformError::Win32 { action: "CreateForMonitor", detail: e.to_string() }
            })?
        } else {
            // SAFETY: creates a WGC item for the selected window.
            unsafe { interop.CreateForWindow(window) }.map_err(|e| PlatformError::Win32 {
                action: "CreateForWindow",
                detail: e.to_string(),
            })?
        };

        let wake = Arc::new(WakeEvent::new()?);
        let wake_close = Arc::clone(&wake);
        let close_token = item
            .Closed(&TypedEventHandler::new(move |_, _| {
                wake_close.closed.store(true, Ordering::Release);
                wake_close.signal();
                Ok(())
            }))
            .map_err(|e| PlatformError::Win32 {
                action: "GraphicsCaptureItem::Closed",
                detail: e.to_string(),
            })?;

        let gpu = Gpu::init(&dxgi, Some(sink))?;
        let addref_dev = gpu.device.clone().into_raw();
        // SAFETY: `into_raw()` transfers one live `AddRef` of `ID3D11Device*` to `NvencEncoder`.
        let mut encoder = unsafe {
            NvencEncoder::new(addref_dev, VideoEncoderConfig { width, height, fps, bitrate, fast })
        }?;
        sink.emit_track(Track {
            id: TrackId::Video,
            width_or_rate: width,
            height_or_channels: height,
            extra: encoder.extradata().to_vec(),
        });
        sink.emit_event(CaptureEvent::Log(format!(
            "NVENC H.264 {} {}x{} {} fps {} kbps",
            if fast { "P2" } else { "P4" },
            width,
            height,
            fps,
            bitrate / 1000
        )));

        let mut converter = Converter::new(width, height, fps);
        let wgc_device = gpu.wgc_device()?;
        let mut pool_size = item.Size().map_err(|e| PlatformError::Win32 {
            action: "GraphicsCaptureItem::Size",
            detail: e.to_string(),
        })?;
        if pool_size.Width <= 0 || pool_size.Height <= 0 {
            let _ = item.RemoveClosed(close_token);
            return Err(PlatformError::msg("Разверните окно игры перед началом захвата."));
        }
        let format = DirectXPixelFormat::B8G8R8A8UIntNormalized;
        let depth = 4_i32;
        let pool =
            Direct3D11CaptureFramePool::CreateFreeThreaded(&wgc_device, format, depth, pool_size)
                .map_err(|e| PlatformError::Win32 {
                action: "CreateFreeThreaded",
                detail: e.to_string(),
            })?;
        let wake_frame = Arc::clone(&wake);
        let frame_token = pool
            .FrameArrived(&TypedEventHandler::new(move |_, _| {
                wake_frame.signal();
                Ok(())
            }))
            .map_err(|e| PlatformError::Win32 { action: "FrameArrived", detail: e.to_string() })?;
        let session = pool.CreateCaptureSession(&item).map_err(|e| PlatformError::Win32 {
            action: "CreateCaptureSession",
            detail: e.to_string(),
        })?;
        let _capture_guard =
            CaptureGuard { pool: Some(pool.clone()), session: Some(session.clone()) };
        if sink.is_stopped() {
            let _ = pool.RemoveFrameArrived(frame_token);
            let _ = item.RemoveClosed(close_token);
            return Ok(());
        }
        // This is a per-session preference. Windows retains control if
        // borderless access isn't available or another capturer needs the border.
        let requested = session.SetIsBorderRequired(false).is_ok();
        session
            .StartCapture()
            .map_err(|e| PlatformError::Win32 { action: "StartCapture", detail: e.to_string() })?;

        let borderless = requested && matches!(session.IsBorderRequired(), Ok(false));
        sink.emit_event(CaptureEvent::Log(if borderless {
            "WGC · сеанс без системной рамки".into()
        } else {
            "WGC · Windows сохранила рамку захвата".into()
        }));

        // SAFETY: reads monotonic tick count for device health checks.
        let started = unsafe { GetTickCount64() };
        let mut next_check = started.saturating_add(1000);
        let mut clock = FrameClock::new(i64::from(fps));
        let mut captured = 0_u64;
        let mut submitted = 0_u64;
        let mut filter = MonitorFilter::default();

        while !sink.is_stopped() && !wake.closed.load(Ordering::Acquire) {
            // SAFETY: reads monotonic tick count.
            let now_ms = unsafe { GetTickCount64() };
            if now_ms >= next_check {
                // SAFETY: verifies captured window still exists.
                if !source.monitor && !unsafe { IsWindow(Some(window)) }.as_bool() {
                    wake.closed.store(true, Ordering::Release);
                    break;
                }
                // SAFETY: checks whether the D3D11 device was removed/reset.
                unsafe { gpu.device.GetDeviceRemovedReason() }.map_err(|e| {
                    PlatformError::Win32 {
                        action: "Видеоустройство потеряно. Запустите повтор заново",
                        detail: e.to_string(),
                    }
                })?;
                if !encoder.has_output() && now_ms.saturating_sub(started) > 8000 {
                    return Err(PlatformError::msg(
                        "Нет видеопакетов. Разверните игру и проверьте захват и NVENC.",
                    ));
                }
                let screen = get_display();
                // SAFETY: checks whether DXGI factory still matches monitor topology.
                if screen != current_display || !unsafe { dxgi.IsCurrent() }.as_bool() {
                    dxgi = create_factory()?;
                    current_display = screen;
                    check_sdr(&dxgi, current_display)?;
                }
                next_check = now_ms.saturating_add(1000);
            }

            let Ok(frame) = pool.TryGetNextFrame() else {
                // SAFETY: waits for next frame notification or 80ms health-check deadline.
                if unsafe { WaitForSingleObject(wake.handle, 80) } == WAIT_FAILED {
                    return Err(PlatformError::msg("Сбой ожидания кадра WGC"));
                }
                continue;
            };
            captured = captured.saturating_add(1);
            if source.monitor {
                filter.update(sink, &session, &frame);
            }
            let Ok(size) = frame.ContentSize() else {
                let _ = frame.Close();
                continue;
            };
            if size.Width <= 0 || size.Height <= 0 {
                let _ = frame.Close();
                continue;
            }
            if size.Width != pool_size.Width || size.Height != pool_size.Height {
                let _ = frame.Close();
                pool_size = size;
                let _ = pool.Recreate(&wgc_device, format, depth, pool_size);
                sink.emit_event(CaptureEvent::VideoDrops(1));
                continue;
            }
            let pts_us = frame.SystemRelativeTime().map_or(-1, |ts| ts.Duration / 10);
            if !clock.ready(pts_us) {
                let _ = frame.Close();
                continue;
            }
            let Some((slot, tex_raw)) = encoder.acquire_surface() else {
                let _ = frame.Close();
                sink.emit_event(CaptureEvent::VideoDrops(1));
                continue;
            };
            converter.convert(&gpu, &frame, slot, tex_raw)?;
            let _ = frame.Close();
            encoder.submit(slot, pts_us, &mut |pkt| {
                sink.emit_packet(TrackId::Video, pkt.pts_us, pkt.duration_us, pkt.is_idr, pkt.data);
            })?;
            clock.submit(pts_us);
            submitted = submitted.saturating_add(1);
        }

        let _ = pool.RemoveFrameArrived(frame_token);
        let _ = item.RemoveClosed(close_token);
        encoder.finish(&mut |pkt| {
            sink.emit_packet(TrackId::Video, pkt.pts_us, pkt.duration_us, pkt.is_idr, pkt.data);
        })?;
        sink.emit_event(CaptureEvent::Log(format!("WGC {captured}, NVENC {submitted}")));
        if wake.closed.load(Ordering::Acquire) {
            sink.emit_event(CaptureEvent::SourceClosed("Источник видео закрыт".into()));
        }
        Ok(())
    }
}

/// All owned top-level windows stay protected until WGC confirms the monitor
/// session. Only a matching positive `CaptureEvent::OverlayFilter` authorizes
/// relaxing display affinity for this group. An empty slice cancels the request.
#[must_use]
pub fn request_overlay_filter(overlay: &[WindowHandle]) -> i32 {
    #[cfg(windows)]
    {
        imp::request_overlay_filter(overlay)
    }
    #[cfg(not(windows))]
    {
        let _ = overlay;
        0
    }
}

#[cfg(not(windows))]
mod imp {
    use void_core::{Settings, Source};

    use crate::{capture::WorkerSink, error::PlatformError};

    pub(super) const fn run_video(
        _sink: &WorkerSink,
        _source: &Source,
        _settings: &Settings,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedPlatform)
    }
}

#[allow(clippy::missing_const_for_fn)]
pub(crate) fn run_video(
    sink: &WorkerSink,
    source: &Source,
    settings: &Settings,
) -> Result<(), PlatformError> {
    imp::run_video(sink, source, settings)
}

/// Called by an explicit settings action. Do not block the UI thread on consent.
#[cfg(windows)]
pub fn request_borderless() -> Result<impl FnOnce() -> bool + Send, PlatformError> {
    use windows::Graphics::Capture::{GraphicsCaptureAccess, GraphicsCaptureAccessKind};
    use windows::Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus;
    let op = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
        .map_err(|e| PlatformError::Win32 {
            action: "Разрешение захвата без рамки",
            detail: e.to_string(),
        })?;
    Ok(move || op.join().is_ok_and(|status| status == AppCapabilityAccessStatus::Allowed))
}
#[cfg(not(windows))]
pub fn request_borderless() -> Result<fn() -> bool, PlatformError> {
    Err(PlatformError::UnsupportedPlatform)
}

/// Diagnostic flag only. No surfaces are mapped or stored.
#[cfg(windows)]
#[must_use]
pub fn probe_exclusions(windows: &[WindowHandle]) -> Option<(bool, bool)> {
    imp::probe_exclusions(windows)
}
