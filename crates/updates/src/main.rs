//! Standalone Windows Installer handoff. This binary must not import FFmpeg or the UI.
//! Only a verified package staged for the current user may be installed.
#![cfg_attr(windows, windows_subsystem = "windows")]

use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::Duration,
};
use void_updates::{
    Kind, MANIFEST, Release, installed_dir, open_readonly, read_manifest, restart, unpack,
    update_dir,
};

/// Offline release gate. No install, network, recorder, shortcut or user profile writes.
fn verify_files(path: &Path) -> Result<()> {
    let dir = path.parent().context("Нет папки поставки")?;
    let release = Release::verify(&read_manifest(path)?)?;
    let mut msi = open_readonly(&dir.join(release.filename(Kind::Installer)))?;
    release.asset(Kind::Installer).verify(&mut msi)?;
    let mut zip = open_readonly(&dir.join(release.filename(Kind::Portable)))?;
    let _staged = unpack(&release, &mut zip, &std::env::temp_dir(), || false)?;
    Ok(())
}

fn msi_package(dir: &Path, install: &Path) -> Result<()> {
    let release = Release::verify(&read_manifest(&dir.join(MANIFEST))?)?;
    ensure!(release.is_newer()?, "Обновление уже установлено");
    let file = dir.join(release.filename(Kind::Installer));
    let mut package = open_readonly(&file)?;
    release.asset(Kind::Installer).verify(&mut package)?;
    let system = std::env::var_os("SystemRoot").map(PathBuf::from).context("Нет Windows")?;
    ensure!(system.is_absolute(), "Неверный путь к Windows");
    let mut cmd = Command::new(system.join("System32/msiexec.exe"));
    cmd.arg("/i")
        .arg(&file)
        .args(["/passive", "/norestart"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if dirs::desktop_dir().is_some_and(|d| d.join("VoidReplay.lnk").is_file()) {
        cmd.arg("DESKTOPLINK=1");
    }
    // The foreground UI and host have already closed. Keep a read lock through the MSI transaction.
    let status = cmd.status().context("Не удалось вызвать установщик Windows")?;
    drop(package);
    let _ = fs::remove_file(file);
    ensure!(
        matches!(status.code(), Some(0 | 3010)),
        "Установщик Windows завершился с кодом {}",
        status.code().unwrap_or(-1)
    );
    release.executable().verify(&mut open_readonly(&install.join("VoidReplay.exe"))?)?;
    Ok(())
}

fn apply_installer() -> Result<()> {
    let mut signal = [0; 8];
    std::io::stdin().read_exact(&mut signal)?;
    ensure!(&signal == b"VOID-MSI", "Нет подтверждения обновления");
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("Нет папки установщика")?;
    let data = update_dir()?;
    let install = installed_dir()?;
    ensure!(
        dir.parent() == Some(data.as_path())
            && exe.file_name() == Some("VoidUpdate.exe".as_ref())
            && dir.file_name().and_then(|s| s.to_str()).is_some_and(void_updates::stage_name)
            && install.join("VoidReplay.exe").is_file(),
        "Запуск этого обновления недоступен"
    );
    // The parent sends the token only after draining exports and dropping the host mutex.
    // Give Windows time to release the old executable image before starting msiexec.
    std::thread::sleep(Duration::from_millis(1200));
    let result = msi_package(dir, &install);
    let _ = fs::remove_file(dir.join(MANIFEST));
    if let Err(ref err) = result {
        let _ = fs::write(data.join("last-error.txt"), err.to_string());
    }
    // A cancelled or rolled-back MSI should still leave the old recorder available.
    restart(&install)?;
    result
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [option, manifest] if option == "--verify" => verify_files(Path::new(manifest)),
        [option] if option == "--apply-msi" => apply_installer(),
        _ => anyhow::bail!("Для проверки укажите --verify и путь к описанию выпуска"),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("VOID · {err:#}");
            ExitCode::FAILURE
        }
    }
}
