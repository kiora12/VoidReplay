//! One WGC session owns both event registrations and its own wake event.
//! A late notification from a retired display mode cannot stop its successor.
use super::{
    Arc, CaptureEvent, CaptureGuard, Direct3D11CaptureFrame, Direct3D11CaptureFramePool,
    DirectXPixelFormat, GraphicsCaptureItem, GraphicsCaptureSession, ID3D11Texture2D,
    IDirect3DDevice, IDirect3DDxgiInterfaceAccess, Interface, MonitorFilter, Ordering,
    PlatformError, SizeInt32, TypedEventHandler, WAIT_FAILED, WaitForSingleObject, WakeEvent,
    WorkerSink,
};

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
const DEPTH: i32 = 4;
// Request at most two source updates per output frame. A full-period cap
// would round 144 Hz down to 48 fps on a 60 fps target. FrameClock remains
// authoritative and we can use the existing path on older versions of WGC.
fn update_interval(fps: i32) -> windows::Foundation::TimeSpan {
    windows::Foundation::TimeSpan { Duration: 5_000_000 / i64::from(fps.clamp(30, 120)) }
}
fn failed(action: &'static str) -> impl FnOnce(windows::core::Error) -> PlatformError {
    move |err| PlatformError::Win32 { action, detail: err.to_string() }
}

// windows-rs represents a successful null WinRT object as Error::empty().
// A real HRESULT failure must reach the monitor's recovery path instead of
// waiting forever on an event from an invalidated pool.
fn poll<T>(result: windows::core::Result<T>) -> Result<Option<T>, PlatformError> {
    match result {
        Ok(frame) => Ok(Some(frame)),
        Err(error) if error.code() == windows::core::Error::empty().code() => Ok(None),
        Err(error) => Err(failed("WGC TryGetNextFrame")(error)),
    }
}

pub(super) struct Frame(Direct3D11CaptureFrame);
impl Drop for Frame {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

impl Frame {
    pub(super) fn texture(&self) -> Result<ID3D11Texture2D, PlatformError> {
        let surface = self.0.Surface().map_err(failed("Surface"))?;
        let access: IDirect3DDxgiInterfaceAccess =
            surface.cast().map_err(failed("IDirect3DDxgiInterfaceAccess"))?;
        // SAFETY: the frame stays checked out throughout conversion.
        unsafe { access.GetInterface() }.map_err(failed("GetInterface"))
    }
    pub(super) fn timestamp(&self) -> i64 {
        self.0.SystemRelativeTime().map_or(-1, |ts| ts.Duration / 10)
    }
}

pub(super) struct Reader {
    item: GraphicsCaptureItem,
    wake: Arc<WakeEvent>,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    _guard: CaptureGuard,
    close_token: Option<i64>,
    frame_token: Option<i64>,
    pub(super) size: SizeInt32,
    pub(super) filter: MonitorFilter,
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(token) = self.frame_token.take() {
            let _ = self.pool.RemoveFrameArrived(token);
        }
        if let Some(token) = self.close_token.take() {
            let _ = self.item.RemoveClosed(token);
        }
    }
}

impl Reader {
    pub(super) fn start(
        item: GraphicsCaptureItem,
        device: &IDirect3DDevice,
        fps: i32,
        sink: &WorkerSink,
    ) -> Result<Self, PlatformError> {
        let size = item.Size().map_err(failed("GraphicsCaptureItem::Size"))?;
        if size.Width <= 0 || size.Height <= 0 {
            return Err(PlatformError::msg("Разверните окно игры перед началом захвата."));
        }
        let wake = Arc::new(WakeEvent::new()?);
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(device, FORMAT, DEPTH, size)
            .map_err(failed("CreateFreeThreaded"))?;
        let mut guard = CaptureGuard { pool: Some(pool.clone()), session: None };
        let session = pool.CreateCaptureSession(&item).map_err(failed("CreateCaptureSession"))?;
        guard.session = Some(session.clone());
        let mut reader = Self {
            item,
            wake,
            pool,
            session,
            _guard: guard,
            close_token: None,
            frame_token: None,
            size,
            filter: MonitorFilter::default(),
        };
        let close = Arc::clone(&reader.wake);
        reader.close_token = Some(
            reader
                .item
                .Closed(&TypedEventHandler::new(move |_, _| {
                    close.closed.store(true, Ordering::Release);
                    close.signal();
                    Ok(())
                }))
                .map_err(failed("GraphicsCaptureItem::Closed"))?,
        );
        let frame = Arc::clone(&reader.wake);
        reader.frame_token = Some(
            reader
                .pool
                .FrameArrived(&TypedEventHandler::new(move |_, _| {
                    frame.signal();
                    Ok(())
                }))
                .map_err(failed("FrameArrived"))?,
        );
        let requested = reader.session.SetIsBorderRequired(false).is_ok();
        let _ = reader.session.SetMinUpdateInterval(update_interval(fps));
        reader.session.StartCapture().map_err(failed("StartCapture"))?;
        let borderless = requested && matches!(reader.session.IsBorderRequired(), Ok(false));
        let label = if borderless {
            "сеанс без системной рамки"
        } else {
            "Windows сохранила рамку захвата"
        };
        sink.emit_event(CaptureEvent::Log(format!(
            "WGC · {label} · {}×{}",
            size.Width, size.Height
        )));
        Ok(reader)
    }

    pub(super) fn closed(&self) -> bool {
        self.wake.closed.load(Ordering::Acquire)
    }

    pub(super) fn recreate(
        &mut self,
        device: &IDirect3DDevice,
        size: SizeInt32,
        sink: &WorkerSink,
    ) -> Result<(), PlatformError> {
        self.pool.Recreate(device, FORMAT, DEPTH, size).map_err(failed("WGC Recreate"))?;
        self.size = size;
        sink.emit_event(CaptureEvent::Log(format!(
            "WGC · обновлён пул кадров · {}×{}",
            size.Width, size.Height
        )));
        Ok(())
    }

    pub(super) fn next(
        &mut self,
        device: &IDirect3DDevice,
        monitor: bool,
        sink: &WorkerSink,
    ) -> Result<Option<Frame>, PlatformError> {
        let Some(raw) = poll(self.pool.TryGetNextFrame())? else {
            // SAFETY: the registered callback retains a reference to this event.
            if unsafe { WaitForSingleObject(self.wake.handle, 60) } == WAIT_FAILED {
                return Err(PlatformError::msg("Сбой ожидания кадра WGC"));
            }
            return Ok(None);
        };
        let frame = Frame(raw);
        if monitor {
            self.filter.update(sink, &self.session, &frame.0);
        }
        let size = frame.0.ContentSize().map_err(failed("ContentSize"))?;
        if size.Width <= 0 || size.Height <= 0 {
            return Ok(None);
        }
        if size != self.size {
            drop(frame);
            self.recreate(device, size, sink)?;
            sink.emit_event(CaptureEvent::VideoResize);
            return Ok(None);
        }
        Ok(Some(frame))
    }
}

#[cfg(test)]
mod tests {
    use super::{PlatformError, poll};
    use windows::{Win32::Foundation::RO_E_CLOSED, core::Error};

    #[test]
    fn update_hint_allows_half_interval_and_high_refresh() {
        assert_eq!(super::update_interval(30).Duration, 166_666);
        assert_eq!(super::update_interval(60).Duration, 83_333);
        assert_eq!(super::update_interval(120).Duration, 41_666);
    }

    #[test]
    fn empty_pool_waits_but_closed_pool_reports_a_capture_failure() {
        assert!(matches!(poll(Ok(7)), Ok(Some(7))));
        assert!(matches!(poll::<u8>(Err(Error::empty())), Ok(None)));
        assert!(matches!(
            poll::<u8>(Err(Error::from_hresult(RO_E_CLOSED))),
            Err(PlatformError::Win32 { action: "WGC TryGetNextFrame", .. })
        ));
    }
}
