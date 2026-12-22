//! Stamp both portable and installed copies from the workspace version.
use std::{env, error::Error, fs, path::PathBuf, process::Command};

fn compiler() -> PathBuf {
    if let Some(rc) = env::var_os("RC").filter(|path| !path.is_empty()) {
        return rc.into();
    }
    if let Some(bin) = env::var_os("WindowsSdkVerBinPath") {
        let rc = PathBuf::from(bin).join("x64/rc.exe");
        if rc.is_file() {
            return rc;
        }
    }
    let sdk = env::var_os("WindowsSdkDir").map(PathBuf::from).or_else(|| {
        env::var_os("ProgramFiles(x86)").map(|dir| PathBuf::from(dir).join("Windows Kits/10"))
    });
    sdk.and_then(|dir| fs::read_dir(dir.join("bin")).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let rc = entry.path().join("x64/rc.exe");
            let number = entry
                .file_name()
                .to_str()?
                .split('.')
                .map(str::parse::<u32>)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            rc.is_file().then_some((number, rc))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map_or_else(|| "rc.exe".into(), |(_, rc)| rc)
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=../app/build.rs");
    println!("cargo:rerun-if-changed=../../installer/VoidReplay.ico");
    if env::var("CARGO_CFG_TARGET_OS")? != "windows" || env::var("CARGO_CFG_TARGET_ENV")? != "msvc"
    {
        return Ok(());
    }
    for key in ["RC", "WindowsSdkDir", "WindowsSdkVerBinPath", "ProgramFiles(x86)"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    let major = env::var("CARGO_PKG_VERSION_MAJOR")?.parse::<u8>()?;
    let minor = env::var("CARGO_PKG_VERSION_MINOR")?.parse::<u8>()?;
    let patch = env::var("CARGO_PKG_VERSION_PATCH")?.parse::<u16>()?;
    let version = env::var("CARGO_PKG_VERSION")?;
    let binary = env::var("CARGO_PKG_NAME")?;
    let (description, filename) = match binary.as_str() {
        "void-replay" => ("VOID // REPLAY", "VoidReplay.exe"),
        "void-updates" => ("VOID // REPLAY Update", "VoidUpdate.exe"),
        _ => return Err("Unknown VOID resource target".into()),
    };
    let dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    let src = dir.join("void.rc");
    let obj = dir.join("void.res");
    fs::write(
        &src,
        format!(
            r#"
1 ICON "../../installer/VoidReplay.ico"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "{description}\0"
            VALUE "FileVersion", "{version}\0"
            VALUE "ProductName", "VoidReplay\0"
            VALUE "ProductVersion", "{version}\0"
            VALUE "OriginalFilename", "{filename}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
        ),
    )?;
    let rc = compiler();
    let status =
        Command::new(&rc).args(["/nologo", "/fo"]).arg(&obj).arg(src).status().map_err(|e| {
            format!(
                "Не удалось запустить {}. Проверьте Windows SDK и переменную RC. {e}",
                rc.display()
            )
        })?;
    if !status.success() {
        return Err(format!("{}: {status}", rc.display()).into());
    }
    println!("cargo:rustc-link-arg-bin={binary}={}", obj.display());
    Ok(())
}
