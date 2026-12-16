use std::{env, path::PathBuf};
fn main() {
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    println!("cargo:rerun-if-changed=native");
    let ff = env::var_os("FFMPEG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("deps/ffmpeg"));
    assert!(
        ff.join("include/libavcodec/avcodec.h").exists(),
        "Use build.ps1 to prepare FFmpeg"
    );
    cc::Build::new()
        .cpp(true)
        .flag("/std:c++20")
        .flag("/EHsc")
        .flag("/utf-8")
        .define("NOMINMAX", None)
        .define("UNICODE", None)
        .define("_UNICODE", None)
        .include(ff.join("include"))
        .files([
            "native/mux.cpp",
            "native/desktop.cpp",
            "native/test_click.cpp",
            "native/video.cpp",
            "native/audio.cpp",
        ])
        .compile("vr_native");
    println!(
        "cargo:rustc-link-search=native={}",
        ff.join("lib").display()
    );
    for x in [
        "avformat",
        "avcodec",
        "avutil",
        "swresample",
        "ole32",
        "mmdevapi",
        "windowsapp",
        "d3d11",
        "dxgi",
        "user32",
        "version",
        "gdi32",
        "dwmapi",
        "shell32",
        "winmm",
        "uuid",
        "propsys",
        "runtimeobject",
    ] {
        println!("cargo:rustc-link-lib={x}");
    }
}
