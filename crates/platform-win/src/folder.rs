//! Own the native folder picker from the active viewport, including topmost overlays.
use std::path::{Path, PathBuf};
use void_core::WindowHandle;

#[must_use]
pub fn pick(owner: WindowHandle, start: &Path, lang: &str) -> Option<PathBuf> {
    let language = void_core::locale::Language::from_code(lang);
    let dialog = rfd::FileDialog::new()
        .set_title(language.text("Папка записей VOID").as_ref())
        .set_directory(start);
    owned_dialog(owner, dialog)?.pick_folder()
}

#[must_use]
pub fn pick_update(owner: WindowHandle, lang: &str) -> Option<PathBuf> {
    let language = void_core::locale::Language::from_code(lang);
    let dialog = rfd::FileDialog::new()
        .set_title(
            language.text("Выберите VoidReplay-update.json рядом с пакетом обновления").as_ref(),
        )
        .add_filter(language.text("Описание выпуска VOID").as_ref(), &["json"]);
    owned_dialog(owner, dialog)?.pick_file()
}

fn owned_dialog(owner: WindowHandle, dialog: rfd::FileDialog) -> Option<rfd::FileDialog> {
    #[cfg(windows)]
    {
        use raw_window_handle::{
            DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, Win32WindowHandle,
        };
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
        struct Parent(std::num::NonZeroIsize);
        impl HasWindowHandle for Parent {
            fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, HandleError> {
                // SAFETY: this private wrapper is created below for our own HWND.
                // The handle is borrowed only while configuring a synchronous dialog.
                Ok(unsafe {
                    raw_window_handle::WindowHandle::borrow_raw(
                        Win32WindowHandle::new(self.0).into(),
                    )
                })
            }
        }
        impl HasDisplayHandle for Parent {
            fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
                Ok(DisplayHandle::windows())
            }
        }
        let raw = std::num::NonZeroIsize::new(owner.0.cast_signed())?;
        let hwnd = windows::Win32::Foundation::HWND(owner.0 as *mut std::ffi::c_void);
        // SAFETY: queries only, without dereferencing any foreign window data.
        let thread = unsafe { GetWindowThreadProcessId(hwnd, None) };
        // SAFETY: no preconditions for retrieving the current thread id.
        if thread != unsafe { GetCurrentThreadId() } {
            return None;
        }
        Some(dialog.set_parent(&Parent(raw)))
    }
    #[cfg(not(windows))]
    {
        let _ = owner;
        Some(dialog)
    }
}
