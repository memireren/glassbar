//! GlassBar: a glass dock that stands in for the Windows taskbar.
//!
//! `glassbar.exe`            runs the dock
//! `glassbar.exe --restore`  only brings the Windows taskbar back, then exits

#![windows_subsystem = "windows"]

mod backdrop;
mod claude;
mod dock;
mod icons;
mod settings;
mod shell;
mod sysinfo;
mod taskbar;
mod tray;
mod util;
mod wallpaper;
mod winlist;

use windows::core::w;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;

/// True if another GlassBar is already running in this session.
fn already_running() -> bool {
    unsafe {
        // The handle is kept for the life of the process on purpose.
        let _mutex = CreateMutexW(None, false, w!("Local\\GlassBarDockSingleInstance"));
        GetLastError() == ERROR_ALREADY_EXISTS
    }
}

fn main() {
    if std::env::args().any(|a| a == "--restore") {
        util::log("main: --restore");
        taskbar::restore();
        return;
    }
    if already_running() {
        return;
    }

    util::rotate_log();
    util::log(format!("main: GlassBar {} starting", env!("CARGO_PKG_VERSION")));

    // Whatever goes wrong, give the taskbar back before dying.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        util::log(format!("PANIC: {}", info));
        dock::cleanup();
        default_hook(info);
    }));

    let app = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            dock::ready,
            dock::set_regions,
            dock::get_state,
            dock::get_icon,
            dock::get_wallpaper,
            dock::get_claude,
            dock::set_backdrop_rect,
            dock::backdrop_frame,
            dock::open_releases,
            dock::get_tray,
            dock::launch_tray,
            dock::tray_peek,
            dock::activate,
            dock::close_window,
            dock::launch,
            dock::shell_action,
            dock::set_setting,
            dock::get_settings,
            dock::open_settings,
            dock::quit,
            dock::log_js,
        ])
        .setup(|app| dock::init(app))
        .build(tauri::generate_context!());

    match app {
        Ok(app) => app.run(|_handle, event| {
            if let tauri::RunEvent::Exit = event {
                dock::cleanup();
                util::log("main: exited cleanly");
            }
        }),
        Err(e) => {
            util::log(format!("main: failed to start: {}", e));
            dock::cleanup();
        }
    }
}
