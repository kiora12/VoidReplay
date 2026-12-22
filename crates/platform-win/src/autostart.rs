//! Opt-in per-user Startup shortcut. Queries are read-only. A new portable
//! release may inherit a managed shortcut from an older sibling release.

use crate::PlatformError;

#[cfg(windows)]
pub fn get() -> Result<bool, PlatformError> {
    imp::run(|| {
        let startup = imp::folder()?;
        let exe = std::env::current_exe().map_err(imp::error)?;
        imp::enabled(&startup, &exe)
    })
}
#[cfg(windows)]
pub fn set(enabled: bool) -> Result<(), PlatformError> {
    imp::run(move || {
        let startup = imp::folder()?;
        let exe = std::env::current_exe().map_err(imp::error)?;
        imp::configure(&startup, &exe, enabled)
    })
}

/// Only the normal host calls this, after acquiring the instance guard.
#[cfg(windows)]
pub fn upgrade_portable() -> Result<bool, PlatformError> {
    imp::run(|| {
        let exe = std::env::current_exe().map_err(imp::error)?;
        imp::upgrade(&imp::folder()?, &exe, env!("CARGO_PKG_VERSION"))
    })
}

/// Only transfer a link still owned by the running copy to a new sibling.
#[cfg(windows)]
pub fn transfer_to(next: std::path::PathBuf) -> Result<(), PlatformError> {
    imp::run(move || {
        let current = std::env::current_exe().map_err(imp::error)?;
        let dir = imp::folder()?;
        if next.parent().and_then(std::path::Path::parent)
            == current.parent().and_then(std::path::Path::parent)
            && next.file_name().is_some_and(|s| s.eq_ignore_ascii_case("VoidReplay.exe"))
            && next.is_file()
            && imp::enabled(&dir, &current)?
        {
            imp::install(&dir, &next, Some(&current))?;
        }
        Ok(())
    })
}

#[cfg(not(windows))]
pub fn transfer_to(_: std::path::PathBuf) -> Result<(), PlatformError> {
    Err(PlatformError::UnsupportedPlatform)
}

#[cfg(not(windows))]
pub const fn get() -> Result<bool, PlatformError> {
    Err(PlatformError::UnsupportedPlatform)
}
#[cfg(not(windows))]
pub const fn set(_: bool) -> Result<(), PlatformError> {
    Err(PlatformError::UnsupportedPlatform)
}

#[cfg(windows)]
mod imp {
    use super::PlatformError;
    use std::{
        ffi::OsString,
        fs, io,
        os::windows::{ffi::OsStringExt, fs::MetadataExt},
        path::{Path, PathBuf},
    };
    use windows::{
        Win32::{
            Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT,
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
            },
            UI::Shell::{
                FOLDERID_Startup, IShellLinkW, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath, ShellLink,
            },
        },
        core::{HSTRING, Interface, PCWSTR, w},
    };
    const NAME: &str = "VoidReplay - Tray.lnk";
    const MARKER: &str = "VOID//REPLAY · Запуск в трее";
    type Result<T> = std::result::Result<T, PlatformError>;
    pub(super) fn error(err: impl std::fmt::Display) -> PlatformError {
        PlatformError::msg(format!("Автозагрузка VOID · {err}"))
    }

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: this local guard balances successful initialization on this STA.
            unsafe {
                CoUninitialize();
            }
        }
    }
    // A private STA avoids altering the caller's existing WinRT apartment.
    pub(super) fn run<T: Send + 'static>(
        work: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        std::thread::Builder::new()
            .name("void-shortcut".into())
            .spawn(move || {
                // SAFETY: this thread is new and has no conflicting COM mode.
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().map_err(error)?;
                let _guard = Apartment;
                work()
            })
            .map_err(error)?
            .join()
            .map_err(|_| error("Не удалось обработать ярлык"))?
    }

    pub(super) fn folder() -> Result<PathBuf> {
        let id = FOLDERID_Startup;
        // SAFETY: resolve only the current user's Startup folder without creating it.
        let ptr = unsafe { SHGetKnownFolderPath(&raw const id, KF_FLAG_DONT_VERIFY, None) }
            .map_err(error)?;
        if ptr.is_null() {
            return Err(error("Папка автозагрузки не найдена"));
        }
        // SAFETY: the successful call returned a NUL-terminated UTF-16 allocation.
        let path = unsafe { OsString::from_wide(ptr.as_wide()) };
        // SAFETY: path owns its copy. Release the shell's allocation exactly once.
        unsafe {
            CoTaskMemFree(Some(ptr.0.cast()));
        }
        let dir = PathBuf::from(path);
        if !dir.is_absolute() {
            return Err(error("Неизвестный путь автозагрузки"));
        }
        Ok(dir)
    }

    fn link() -> Result<IShellLinkW> {
        let clsid = ShellLink;
        // SAFETY: the STA is initialized and the shell owns this COM class.
        unsafe { CoCreateInstance(&raw const clsid, None, CLSCTX_INPROC_SERVER) }.map_err(error)
    }

    fn foreign() -> PlatformError {
        error(format!("Имя «{NAME}» занято чужим ярлыком. Файл сохранён без изменений."))
    }

    fn text(buf: &[u16]) -> Result<OsString> {
        let count = buf.iter().position(|&n| n == 0).ok_or_else(foreign)?;
        Ok(OsString::from_wide(buf.get(..count).ok_or_else(foreign)?))
    }

    fn target(path: &Path) -> Result<Option<PathBuf>> {
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(error(e)),
        };
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(foreign());
        }
        let shell = link()?;
        let storage: IPersistFile = shell.cast().map_err(error)?;
        let name = HSTRING::from(path);
        // SAFETY: read only the link with a stable NUL-terminated path. Never resolve or launch it.
        unsafe { storage.Load(PCWSTR(name.as_ptr()), STGM_READ) }.map_err(|_| foreign())?;
        let mut description = [0_u16; 256];
        let mut args = [0_u16; 256];
        let mut exe = vec![0_u16; 32768];
        // SAFETY: the bindings pass the capacities of live writable UTF-16 buffers.
        unsafe { shell.GetDescription(&mut description) }.map_err(error)?;
        // SAFETY: same ownership and length contract for the argument buffer.
        unsafe { shell.GetArguments(&mut args) }.map_err(error)?;
        if text(&description)? != MARKER || text(&args)? != "--tray" {
            return Err(foreign());
        }
        // SAFETY: the optional file metadata output is null. The path buffer is writable.
        unsafe { shell.GetPath(&mut exe, std::ptr::null_mut(), 0) }.map_err(error)?;
        let destination = PathBuf::from(text(&exe)?);
        if !destination.is_absolute() {
            return Err(foreign());
        }
        Ok(Some(destination))
    }

    pub(super) fn enabled(dir: &Path, exe: &Path) -> Result<bool> {
        Ok(target(&dir.join(NAME))?.is_some_and(|p| same_path(&p, exe)))
    }
    fn same_path(a: &Path, b: &Path) -> bool {
        a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
    }

    // Only the layout shipped in the portable ZIP qualifies. Never scan for
    // executables or select a build that the user hasn't actually launched.
    fn portable(exe: &Path) -> Option<(&Path, &str, [u32; 3])> {
        if !exe.file_name()?.eq_ignore_ascii_case("VoidReplay.exe") {
            return None;
        }
        let dir = exe.parent()?;
        let name = dir.file_name()?.to_str()?;
        let version = name.strip_prefix("VoidReplay-")?.strip_suffix("-x64")?;
        let mut parts = version.split('.');
        let mut number = [0; 3];
        for component in &mut number {
            let part = parts.next()?;
            if !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            *component = part.parse().ok()?;
        }
        parts.next().is_none().then_some((dir.parent()?, version, number))
    }

    pub(super) fn upgrade(dir: &Path, exe: &Path, version: &str) -> Result<bool> {
        let Some((root, folder_version, new)) = portable(exe) else {
            return Ok(false);
        };
        if folder_version != version {
            return Ok(false);
        }
        let Some(previous) = target(&dir.join(NAME))? else {
            return Ok(false);
        };
        let Some((old_root, _, old)) = portable(&previous) else {
            return Ok(false);
        };
        if !same_path(root, old_root) || new <= old {
            return Ok(false);
        }
        install(dir, exe, Some(&previous))?;
        Ok(true)
    }

    fn save(path: &Path, exe: &Path) -> Result<()> {
        let shell = link()?;
        let storage: IPersistFile = shell.cast().map_err(error)?;
        let working = HSTRING::from(exe.parent().ok_or_else(|| error("Нет каталога приложения"))?);
        let executable = HSTRING::from(exe);
        let marker = HSTRING::from(MARKER);
        let filename = HSTRING::from(path);
        // SAFETY: each setter synchronously copies a live NUL-terminated value.
        unsafe { shell.SetPath(PCWSTR(executable.as_ptr())) }.map_err(error)?;
        // SAFETY: the literal has static storage and a trailing NUL.
        unsafe { shell.SetArguments(w!("--tray")) }.map_err(error)?;
        // SAFETY: the parent directory string remains alive throughout the call.
        unsafe { shell.SetWorkingDirectory(PCWSTR(working.as_ptr())) }.map_err(error)?;
        // SAFETY: the marker is a live NUL-terminated buffer.
        unsafe { shell.SetDescription(PCWSTR(marker.as_ptr())) }.map_err(error)?;
        // SAFETY: write only our temporary path, with no overwrite of other shortcuts.
        unsafe { storage.Save(PCWSTR(filename.as_ptr()), true) }.map_err(error)
    }

    struct Staging(PathBuf);
    impl Staging {
        fn create(dir: &Path) -> Result<Self> {
            // A private sibling on the same volume keeps unfinished shortcuts
            // out of Startup. Never reuse or remove a directory left by a crash.
            let parent = dir.parent().ok_or_else(|| error("Нет родительской папки"))?;
            let pid = std::process::id();
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            for attempt in 0..32 {
                let path = parent.join(format!(".void-shortcut-{pid}-{nonce}-{attempt}"));
                match fs::create_dir(&path) {
                    Ok(()) => return Ok(Self(path)),
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(error(err)),
                }
            }
            Err(error("Не удалось создать временную папку для ярлыка"))
        }
    }

    impl Drop for Staging {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.0.join(NAME));
            let _ = fs::remove_dir(&self.0);
        }
    }

    pub(super) fn configure(dir: &Path, exe: &Path, enable: bool) -> Result<()> {
        let path = dir.join(NAME);
        let old = target(&path)?;
        if let Some(previous) = &old {
            // A moved copy may change directory, but never claim an unrelated target.
            let recognised = previous.file_name().is_some_and(|n| {
                n.eq_ignore_ascii_case("VoidReplay.exe")
                    || n.eq_ignore_ascii_case("void-replay.exe")
            });
            if !same_path(previous, exe) && !recognised {
                return Err(foreign());
            }
        }
        if !enable {
            if old.is_some() {
                fs::remove_file(&path).map_err(error)?;
            }
            return Ok(());
        }
        if old.as_deref().is_some_and(|p| same_path(p, exe)) {
            return Ok(());
        }
        fs::create_dir_all(dir).map_err(error)?;
        install(dir, exe, old.as_deref())
    }

    pub(super) fn install(dir: &Path, exe: &Path, old: Option<&Path>) -> Result<()> {
        let path = dir.join(NAME);
        let staging = Staging::create(dir)?;
        let tmp = staging.0.join(NAME);
        save(&tmp, exe)?;
        if !enabled(&staging.0, exe)? {
            return Err(error("Проверка ярлыка не пройдена"));
        }
        if old.is_none() {
            return crate::desktop::move_file_no_replace(&tmp, &path);
        }
        if target(&path)?.as_deref() != old {
            return Err(foreign());
        }
        fs::rename(&tmp, &path).map_err(error)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn portable_upgrade_only_inherits_older_sibling_shortcuts() -> Result<()> {
            run(|| {
                let base = Staging::create(&std::env::temp_dir().join("Startup"))?;
                let dir = base.0.join("Автозагрузка");
                let path = dir.join(NAME);
                let package =
                    |v: &str| base.0.join(format!("VoidReplay-{v}-x64")).join("VoidReplay.exe");
                let old = package("0.1.9");
                let new = package("0.1.19");
                assert!(!upgrade(&dir, &new, "0.1.19")?);
                assert!(!dir.exists());
                configure(&dir, &old, true)?;
                let original = fs::read(&path).map_err(error)?;
                let other = base.0.join("другая папка/VoidReplay-0.1.19-x64/VoidReplay.exe");
                assert!(!upgrade(&dir, &other, "0.1.19")?);
                assert!(!upgrade(&dir, &new, "0.1.18")?);
                assert!(!upgrade(&dir, &package("0.1.20-test"), "0.1.20-test")?);
                assert!(!upgrade(&dir, &new.with_file_name("Other.exe"), "0.1.19")?);
                assert_eq!(fs::read(&path).map_err(error)?, original);
                assert!(upgrade(&dir, &new, "0.1.19")?);
                assert!(enabled(&dir, &new)?);
                assert!(!upgrade(&dir, &new, "0.1.19")?);
                assert!(!upgrade(&dir, &old, "0.1.9")?);
                assert!(enabled(&dir, &new)?);
                for version in ["0.1.24", "0.17.4", "0.18.0"] {
                    let exe = package(version);
                    assert!(upgrade(&dir, &exe, version)?);
                    assert!(enabled(&dir, &exe)?);
                    assert!(!upgrade(&dir, &exe, version)?);
                }
                let next = package("0.18.0");
                assert!(!upgrade(&dir, &package("0.17.99"), "0.17.99")?);
                assert!(!upgrade(&dir, &package("0.2.0"), "0.2.0")?);
                assert!(enabled(&dir, &next)?);
                configure(&dir, &next, false)?;
                assert!(install(&dir, &next, Some(&new)).is_err());
                assert!(!upgrade(&dir, &package("1.0.0"), "1.0.0")?);
                assert!(!path.exists());
                fs::remove_dir(&dir).map_err(error)?;
                Ok(())
            })
        }
        #[test]
        fn isolated_startup_link_is_opt_in_and_respects_other_files() -> Result<()> {
            run(|| {
                let base = std::env::temp_dir().join(format!(
                    "void-startup-test-{}-{:?}",
                    std::process::id(),
                    std::thread::current().id()
                ));
                fs::create_dir(&base).map_err(error)?;
                let dir = base.join("Автозагрузка");
                let path = dir.join(NAME);
                let old = base.join("старая версия").join("VoidReplay.exe");
                let current = base.join("новая версия").join("VoidReplay.exe");
                assert!(!enabled(&dir, &current)?);
                assert!(!dir.exists());
                let stale = dir.join(format!(".void-shortcut-{}", std::process::id()));
                fs::create_dir_all(&stale).map_err(error)?;
                configure(&dir, &old, true)?;
                assert!(stale.is_dir());
                fs::remove_dir(&stale).map_err(error)?;
                assert!(enabled(&dir, &old)?);
                assert!(!enabled(&dir, &current)?);
                assert!(enabled(&dir, &old)?);
                configure(&dir, &current, true)?;
                assert!(enabled(&dir, &current)?);
                configure(&dir, &current, false)?;
                configure(&dir, &current, false)?;
                assert!(!path.exists());
                let other = base.join("Unrelated.exe");
                save(&path, &other)?;
                assert!(configure(&dir, &current, true).is_err());
                assert!(configure(&dir, &current, false).is_err());
                assert!(enabled(&dir, &other)?);
                fs::remove_file(&path).map_err(error)?;
                fs::write(&path, b"foreign file").map_err(error)?;
                assert!(configure(&dir, &current, true).is_err());
                assert!(configure(&dir, &current, false).is_err());
                assert_eq!(fs::read(&path).map_err(error)?, b"foreign file");
                fs::remove_file(&path).map_err(error)?;
                fs::remove_dir(&dir).map_err(error)?;
                fs::remove_dir(&base).map_err(error)?;
                Ok(())
            })
        }
    }
}
