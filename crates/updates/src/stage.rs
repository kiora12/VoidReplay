//! Only directories created here are owned. Never clean an existing installation.
use anyhow::{Context, Result, ensure};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub fn installed_dir() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("Нет папки приложений пользователя")?
        .join("Programs")
        .join("VoidReplay"))
}

pub fn update_dir() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("Нет папки данных пользователя")?
        .join("VoidReplay")
        .join("updates"))
}

/// Hold this handle through extraction or MSI exit so another writer cannot
/// replace the bytes after verification on Windows.
pub fn open_readonly(path: &Path) -> Result<File> {
    let meta = path.symlink_metadata().context("Файл обновления не найден")?;
    ensure!(meta.is_file(), "Вместо пакета обнаружена папка или ссылка");
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        ensure!(meta.file_attributes() & 0x400 == 0, "Ссылки в пакете не поддерживаются");
        options.share_mode(1); // FILE_SHARE_READ
    }
    let file = options.open(path).context("Не удалось открыть пакет обновления")?;
    ensure!(file.metadata()?.is_file(), "Нужен обычный файл");
    Ok(file)
}

#[derive(Debug)]
pub struct Stage(PathBuf);
impl Stage {
    pub fn new(parent: &Path) -> Result<Self> {
        ensure!(parent.is_absolute(), "Неизвестный путь для обновления");
        let mut bytes = [0_u8; 16];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| anyhow::anyhow!("Не удалось выделить временную папку"))?;
        let dir = parent.join(format!(".void-update-{:032x}", u128::from_le_bytes(bytes)));
        fs::create_dir(&dir)
            .context("Не удалось создать папку обновления. Проверьте права и свободное место.")?;
        Ok(Self(dir))
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Disarm cleanup after handing off to MSI or moving the portable directory.
    #[must_use]
    pub fn keep(mut self) -> PathBuf {
        std::mem::take(&mut self.0)
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

pub fn restart(dir: &Path) -> Result<()> {
    ensure!(dir.is_absolute(), "Неверная папка VOID");
    Command::new(dir.join("VoidReplay.exe"))
        .args(["--tray", "--after-update"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Не удалось запустить VOID в трее")?;
    Ok(())
}
