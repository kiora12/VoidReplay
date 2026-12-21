//! GPU-only capture of an explicitly selected, unrotated desktop output.
//! Never substitute another monitor or adapter when a display mode changes.
use windows::{
    Graphics::SizeInt32,
    Win32::{
        Graphics::{
            Direct3D11::{D3D11_TEXTURE2D_DESC, ID3D11Device, ID3D11Texture2D},
            Dxgi::{
                Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY},
                DXGI_ERROR_NOT_FOUND, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
                IDXGIAdapter, IDXGIDevice, IDXGIFactory1, IDXGIFactory4, IDXGIOutput1,
                IDXGIOutputDuplication,
            },
            Gdi::HMONITOR,
        },
        System::Performance::QueryPerformanceFrequency,
    },
    core::{Error, Interface},
};

use crate::error::PlatformError;

pub(super) struct Duplication {
    output: IDXGIOutputDuplication,
    frequency: i64,
    last_present: i64,
    release_error: Option<Error>,
}

/// Submit all GPU reads before dropping this frame. Its texture belongs to
/// DXGI and must not be cached for use after `ReleaseFrame`.
pub(super) struct DesktopFrame<'a> {
    pub(super) texture: ID3D11Texture2D,
    pub(super) pts_us: i64,
    pub(super) size: SizeInt32,
    // Fields drop in declaration order. Release the texture reference first.
    _lease: FrameLease<'a>,
}

struct FrameLease<'a>(&'a mut Duplication);

impl Drop for FrameLease<'_> {
    fn drop(&mut self) {
        // SAFETY: only a successful AcquireNextFrame constructs this unique
        // lease. Its mutable borrow prevents another acquire until release.
        self.0.release_error = unsafe { self.0.output.ReleaseFrame() }.err();
    }
}

fn failed(action: &'static str) -> impl FnOnce(Error) -> PlatformError {
    move |err| PlatformError::Win32 { action, detail: err.to_string() }
}

fn present_us(ticks: i64, frequency: i64) -> Option<i64> {
    if ticks <= 0 || frequency <= 0 {
        return None;
    }
    // LastPresentTime uses the same QPC epoch as the audio and WGC clocks.
    // Multiplying a long-running system's raw counter can overflow i64.
    i64::try_from(i128::from(ticks) * 1_000_000 / i128::from(frequency)).ok()
}

const fn fresh_present(info: &DXGI_OUTDUPL_FRAME_INFO, last: i64) -> bool {
    // Pointer updates and repeated presentation timestamps cannot advance
    // the video timeline. Neither should reset the no-image watchdog.
    info.AccumulatedFrames > 0 && info.LastPresentTime > last
}

fn selected_output(
    device: &ID3D11Device,
    factory: &IDXGIFactory1,
    display: HMONITOR,
) -> Result<IDXGIOutput1, PlatformError> {
    if display.is_invalid() {
        return Err(PlatformError::msg("Не выбран монитор для захвата DXGI."));
    }
    let dxgi = device.cast::<IDXGIDevice>().map_err(failed("IDXGIDevice"))?;
    // SAFETY: the live device returns an owned reference to its adapter.
    let original = unsafe { dxgi.GetAdapter() }.map_err(failed("IDXGIDevice::GetAdapter"))?;
    // SAFETY: the descriptor is copied by value from a live adapter.
    let luid = unsafe { original.GetDesc() }.map_err(failed("IDXGIAdapter::GetDesc"))?.AdapterLuid;
    let current = factory.cast::<IDXGIFactory4>().map_err(failed("IDXGIFactory4"))?;
    // SAFETY: use the device's LUID to query the fresh topology, never a
    // stale output index or the adapter cached when the encoder was opened.
    let adapter = unsafe { current.EnumAdapterByLuid::<IDXGIAdapter>(luid) }
        .map_err(failed("EnumAdapterByLuid"))?;
    for index in 0_u32.. {
        // SAFETY: the adapter is live and the output index starts at zero.
        let output = match unsafe { adapter.EnumOutputs(index) } {
            Ok(output) => output,
            Err(err) if err.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(err) => return Err(failed("EnumOutputs")(err)),
        };
        // SAFETY: the owned output returns its descriptor by value.
        let desc = unsafe { output.GetDesc() }.map_err(failed("IDXGIOutput::GetDesc"))?;
        if desc.Monitor != display || !desc.AttachedToDesktop.as_bool() {
            continue;
        }
        if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY {
            return Err(PlatformError::msg("Для повёрнутого монитора требуется захват WGC."));
        }
        return output.cast().map_err(failed("IDXGIOutput1"));
    }
    Err(PlatformError::msg("Выбранный монитор недоступен на этом адаптере DXGI."))
}

impl Duplication {
    pub(super) fn open(
        device: &ID3D11Device,
        factory: &IDXGIFactory1,
        display: HMONITOR,
    ) -> Result<Self, PlatformError> {
        let output = selected_output(device, factory, display)?;
        let mut frequency = 0;
        // SAFETY: the out pointer identifies a writable local i64.
        unsafe { QueryPerformanceFrequency(&raw mut frequency) }
            .map_err(failed("QueryPerformanceFrequency"))?;
        if frequency <= 0 {
            return Err(PlatformError::msg("Недопустимая частота таймера QPC."));
        }
        // SAFETY: the selected output belongs to the device's adapter. DXGI
        // takes its own reference to the device for the duplication session.
        let output =
            unsafe { output.DuplicateOutput(device) }.map_err(failed("DuplicateOutput"))?;
        // SAFETY: query the actual mode after DuplicateOutput in case the
        // display rotated between enumeration and creation of the session.
        let mode = unsafe { output.GetDesc() };
        if mode.Rotation != DXGI_MODE_ROTATION_IDENTITY
            || mode.ModeDesc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
        {
            return Err(PlatformError::msg(
                "Режим монитора несовместим с захватом BGRA через DXGI.",
            ));
        }
        Ok(Self { output, frequency, last_present: 0, release_error: None })
    }

    pub(super) fn acquire(
        &mut self,
        timeout_ms: u32,
    ) -> Result<Option<DesktopFrame<'_>>, PlatformError> {
        // Drop cannot report ACCESS_LOST directly. Propagate it before any
        // subsequent call into the invalidated duplication session.
        if let Some(err) = self.release_error.take() {
            return Err(failed("ReleaseFrame")(err));
        }
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // SAFETY: exclusive session borrow, no outstanding lease and separate
        // writable out parameters for metadata and an owned COM reference.
        let acquired =
            unsafe { self.output.AcquireNextFrame(timeout_ms, &raw mut info, &raw mut resource) };
        if let Err(err) = acquired {
            if err.code() == DXGI_ERROR_WAIT_TIMEOUT {
                return Ok(None);
            }
            return Err(failed("AcquireNextFrame")(err));
        }
        let lease = FrameLease(self);
        if !fresh_present(&info, lease.0.last_present) {
            return Ok(None);
        }
        lease.0.last_present = info.LastPresentTime;
        let pts_us = present_us(info.LastPresentTime, lease.0.frequency)
            .ok_or_else(|| PlatformError::msg("Некорректная метка времени кадра DXGI."))?;
        let texture = resource
            .ok_or_else(|| PlatformError::msg("DXGI не вернул текстуру кадра."))?
            .cast::<ID3D11Texture2D>()
            .map_err(failed("DXGI ID3D11Texture2D"))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: the lease keeps the desktop image valid and desc is writable.
        unsafe { texture.GetDesc(&raw mut desc) };
        let (Ok(width), Ok(height)) = (i32::try_from(desc.Width), i32::try_from(desc.Height))
        else {
            return Err(PlatformError::msg("Слишком большой кадр DXGI."));
        };
        if width == 0
            || height == 0
            || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            || desc.ArraySize != 1
            || desc.SampleDesc.Count != 1
        {
            return Err(PlatformError::msg("Неожиданный формат поверхности рабочего стола DXGI."));
        }
        let size = SizeInt32 { Width: width, Height: height };
        Ok(Some(DesktopFrame { texture, pts_us, size, _lease: lease }))
    }
}

#[cfg(test)]
mod tests {
    use super::{DXGI_OUTDUPL_FRAME_INFO, fresh_present, present_us};

    #[test]
    fn only_a_new_desktop_presentation_counts_as_progress() {
        let mut info = DXGI_OUTDUPL_FRAME_INFO { LastMouseUpdateTime: 105, ..Default::default() };
        assert!(!fresh_present(&info, 0));
        info.LastPresentTime = 100;
        assert!(!fresh_present(&info, 0));
        info.AccumulatedFrames = 1;
        assert!(fresh_present(&info, 99));
        assert!(!fresh_present(&info, 100));
        assert!(!fresh_present(&info, 101));
    }

    #[test]
    fn timestamps_match_the_qpc_epoch_without_rounding_up() {
        assert_eq!(present_us(12_345_679, 10_000_000), Some(1_234_567));
        assert_eq!(present_us(4, 3), Some(1_333_333));
        assert_eq!(present_us(i64::MAX, 10_000_000), Some(i64::MAX / 10));
    }

    #[test]
    fn pointer_only_and_invalid_times_are_not_video_frames() {
        assert_eq!(present_us(0, 10_000_000), None);
        assert_eq!(present_us(-1, 10_000_000), None);
        assert_eq!(present_us(1, 0), None);
        assert_eq!(present_us(i64::MAX, 1), None);
    }
}
