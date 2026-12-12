//! GlassBar: a glass dock that stands in for the Windows taskbar.
//!
//! `glassbar.exe`              runs the dock
//! `glassbar.exe --restore`    stops a running dock and brings the Windows
//!                             taskbar back, then exits
//! `glassbar.exe --watch PID`  the watchdog (started by the dock itself):
//!                             restores the taskbar if process PID dies
//!                             without doing so

#![windows_subsystem = "windows"]

mod backdrop;
mod claude;
mod dock;
mod guard;
mod icons;
mod settings;
mod shell;
mod sysinfo;
mod jumplist;
mod taskbar;
mod tray;
mod tray_host;
mod util;
mod wallpaper;
mod winlist;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--watch-launch") {
        if let Some(pid) = args.get(i + 1).and_then(|p| p.parse::<u32>().ok()) {
            guard::launch_watchdog(pid);
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--watch") {
        if let Some(pid) = args.get(i + 1).and_then(|p| p.parse::<u32>().ok()) {
            guard::watch(pid);
        }
        return;
    }
    if args.iter().any(|a| a == "--restore") {
        util::log("main: --restore");
        // A dock that is still running would hide the taskbar again.
        guard::ask_running_dock_to_quit();
        for _ in 0..10 {
            if taskbar::restore() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        return;
    }
    if guard::already_running() {
        return;
    }

    util::rotate_log();
    util::log(format!("main: GlassBar {} starting", env!("CARGO_PKG_VERSION")));

    // Whatever goes wrong, give the taskbar back, then stop. A dock that
    // kept running after a panic would be a frozen window with half of its
    // threads gone.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        util::log(format!("PANIC: {}", info));
        dock::cleanup();
        default_hook(info);
        std::process::exit(1);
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
            dock::tray_click,
            dock::watch_outside,
            dock::volume_step,
            dock::volume_mute,
            dock::activate,
            dock::close_window,
            dock::launch,
            dock::get_jump,
            dock::jump_open,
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
