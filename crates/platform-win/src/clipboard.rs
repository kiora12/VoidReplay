//! Explicit file copy for pasting into Explorer or a messenger. No upload.
use crate::PlatformError;
use std::path::Path;
use void_core::WindowHandle;

#[cfg(windows)]
fn encode(path: &Path) -> Result<Vec<u16>, PlatformError> {
    use std::os::windows::ffi::OsStrExt;
    let mut name: Vec<u16> = path.as_os_str().encode_wide().collect();
    if !path.is_absolute() || name.contains(&0) || name.len() > 32767 {
        return Err(PlatformError::msg("Неверный путь к клипу"));
    }
    // Both the filename and the list must be terminated.
    name.extend([0, 0]);
    Ok(name)
}

#[cfg(windows)]
pub fn copy_file(owner: WindowHandle, path: &Path) -> Result<(), PlatformError> {
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock},
        },
        UI::Shell::DROPFILES,
    };
    const CF_HDROP: u32 = 15;
    struct Allocation(Option<HGLOBAL>);
    impl Drop for Allocation {
        fn drop(&mut self) {
            if let Some(mem) = self.0 {
                // SAFETY: this allocation has not been transferred to Windows.
                let _ = unsafe { GlobalFree(Some(mem)) };
            }
        }
    }
    struct ClipboardGuard;
    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: paired with OpenClipboard on the same thread.
            let _ = unsafe { CloseClipboard() };
        }
    }
    let failure = || PlatformError::msg("Не удалось скопировать файл. Проверьте буфер обмена.");
    let name = encode(path)?;
    if owner.0 == 0 || !path.is_file() {
        return Err(PlatformError::msg("Окно или файл недоступны"));
    }
    let header = DROPFILES {
        pFiles: u32::try_from(size_of::<DROPFILES>()).map_err(|_| failure())?,
        fWide: true.into(),
        ..DROPFILES::default()
    };
    let bytes = size_of::<DROPFILES>() + size_of_val(name.as_slice());
    // SAFETY: the name is bounded to 32767 UTF-16 code units plus two terminators.
    let mem =
        unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes) }.map_err(|_| failure())?;
    let mut allocation = Allocation(Some(mem));
    // SAFETY: mem is live and lockable until unlocked below.
    let ptr = unsafe { GlobalLock(mem) }.cast::<DROPFILES>();
    if ptr.is_null() {
        return Err(failure());
    }
    // SAFETY: the allocation begins with a fully initialized packed DROPFILES header.
    unsafe { ptr.write(header) };
    // SAFETY: one header followed by exactly name.len() u16s in the locked block.
    let text = unsafe { ptr.add(1) }.cast::<u8>();
    // SAFETY: copy exactly the allocated UTF-16 bytes without requiring a
    // stronger alignment than the packed header's byte alignment.
    unsafe {
        text.copy_from_nonoverlapping(name.as_ptr().cast::<u8>(), size_of_val(name.as_slice()));
    }
    // SAFETY: balanced with GlobalLock. A zero lock count is expected.
    let _ = unsafe { GlobalUnlock(mem) };
    // SAFETY: owner is the visible VOID renderer window, borrowed for this call.
    unsafe { OpenClipboard(Some(HWND(owner.0 as *mut _))) }.map_err(|_| failure())?;
    let _guard = ClipboardGuard;
    // SAFETY: Windows holds the open clipboard for this thread.
    unsafe { EmptyClipboard() }.map_err(|_| failure())?;
    // SAFETY: Windows takes ownership only after a successful SetClipboardData.
    unsafe { SetClipboardData(CF_HDROP, Some(HANDLE(mem.0))) }.map_err(|_| failure())?;
    allocation.0 = None;
    Ok(())
}

#[cfg(not(windows))]
pub const fn copy_file(_: WindowHandle, _: &Path) -> Result<(), PlatformError> {
    Err(PlatformError::UnsupportedPlatform)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn unicode_file_list_has_two_terminators() -> Result<(), PlatformError> {
        let path = Path::new(r"G:\Игры\Клип 🎧.mp4");
        let text = encode(path)?;
        let name = text.strip_suffix(&[0, 0]).unwrap_or_default();
        assert_eq!(String::from_utf16_lossy(name), path.to_string_lossy());
        assert!(encode(Path::new("clip.mp4")).is_err());
        Ok(())
    }
}
