// Module: void-platform-win
// Purpose: Windows platform adapter crate exposing WGC/D3D11 video capture, WASAPI audio capture, and Win32 desktop/tray/hotkey integration.
// Key items: audio, capture, desktop, error, video, CaptureMsg, spawn_audio, spawn_video, DesktopGuard, SingleInstanceGuard, set_hide_from_capture.
// Notes: Compiles on Windows via windows 0.62 and provides safe no-op stubs on non-Windows hosts so workspace checks run on macOS/Linux.

pub mod audio;
pub mod autostart;
pub mod capture;
pub mod clipboard;
pub mod desktop;
pub mod error;
pub mod folder;
pub mod foreground;
pub mod game;
pub mod job;
pub mod playback;
pub mod releases;
pub mod system;
pub mod video;

pub use capture::{CaptureMsg, spawn_audio, spawn_video};
pub use desktop::{
    DesktopGuard, SingleInstanceGuard, activate_panel, alive, bind_hotkeys, find_overlay,
    find_overlay_hidden, foreground, free_space, hide_notice, monitor_for_target,
    move_file_no_replace, notice_target, now, overlay_affinity, poll_action, position_overlay,
    restore_focus, set_hide_from_capture, set_root, set_tray_mode, show_notice, sources,
    test_notice, test_open,
};
pub use error::PlatformError;
pub use video::request_overlay_filter;
