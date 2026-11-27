//! Making sure the Windows taskbar comes back even when the dock cannot
//! clean up after itself.
//!
//! Three pieces:
//!   - a single-instance check,
//!   - a "please quit" signal, so `glassbar.exe --restore` can stop a dock
//!     that is still running (otherwise that dock would hide the taskbar
//!     again a moment later),
//!   - a watchdog: a second, tiny copy of this program that does nothing
//!     but wait for the dock's process to end. If the dock ended without
//!     restoring the taskbar (crash, killed from Task Manager), the
//!     watchdog restores it.

use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcessId, OpenEventW, OpenMutexW, OpenProcess, SetEvent,
    WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE, PROCESS_SYNCHRONIZE,
    SYNCHRONIZATION_ACCESS_RIGHTS,
};

use crate::{taskbar, util};

const INSTANCE_MUTEX: PCWSTR = w!("Local\\GlassBarDockSingleInstance");
const QUIT_EVENT: PCWSTR = w!("Local\\GlassBarQuitRequest");
/// SYNCHRONIZE: the right to wait on (or merely open) a kernel object.
const SYNCHRONIZE: SYNCHRONIZATION_ACCESS_RIGHTS = SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000);

/// True if another dock is already running in this session. Otherwise this
/// process becomes "the" dock until it exits.
pub fn already_running() -> bool {
    unsafe {
        // The handle is kept for the life of the process on purpose.
        let _mutex = CreateMutexW(None, false, INSTANCE_MUTEX);
        GetLastError() == ERROR_ALREADY_EXISTS
    }
}

fn dock_is_running() -> bool {
    unsafe {
        match OpenMutexW(SYNCHRONIZE, false, INSTANCE_MUTEX) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

/// Runs `on_quit` (once) when another process asks this dock to quit.
pub fn listen_for_quit(on_quit: impl FnOnce() + Send + 'static) {
    // HANDLE is a raw pointer and not Send; carry it as a number.
    let event = unsafe { CreateEventW(None, true, false, QUIT_EVENT) };
    let Ok(event) = event else {
        util::log("guard: could not create the quit signal");
        return;
    };
    let raw = event.0 as isize;
    std::thread::spawn(move || {
        unsafe {
            WaitForSingleObject(HANDLE(raw as _), INFINITE);
        }
        util::log("guard: asked to quit by another GlassBar process");
        on_quit();
    });
}

/// Asks a running dock to quit and waits (up to four seconds) for it to go.
pub fn ask_running_dock_to_quit() {
    unsafe {
        let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, QUIT_EVENT) else { return };
        let _ = SetEvent(event);
        let _ = CloseHandle(event);
    }
    for _ in 0..40 {
        if !dock_is_running() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    util::log("guard: the running dock did not quit in time");
}

/// Starts the watchdog for this dock process.
///
/// It is started through a go-between that exits at once (`--watch-launch`,
/// see `launch_watchdog`), so the watchdog is nobody's child process. Task
/// Manager's "End task" ends a program together with its child processes;
/// a watchdog that died with the dock could not bring the taskbar back.
pub fn spawn_watchdog() {
    let Ok(exe) = std::env::current_exe() else { return };
    let pid = unsafe { GetCurrentProcessId() };
    if let Err(e) = std::process::Command::new(exe)
        .arg("--watch-launch")
        .arg(pid.to_string())
        .spawn()
    {
        util::log(format!("guard: could not start the watchdog: {}", e));
    }
}

/// The go-between: starts the real watchdog for `pid` and returns.
pub fn launch_watchdog(pid: u32) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let Ok(exe) = std::env::current_exe() else { return };
    if let Err(e) = std::process::Command::new(exe)
        .arg("--watch")
        .arg(pid.to_string())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
    {
        util::log(format!("guard: could not start the detached watchdog: {}", e));
    }
}

/// The watchdog itself: blocks until process `pid` ends, then restores the
/// taskbar if the dock left its saved state behind.
pub fn watch(pid: u32) {
    unsafe {
        if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(process, INFINITE);
            let _ = CloseHandle(process);
        }
    }
    // A clean exit removes the file itself; give it a moment to finish.
    std::thread::sleep(Duration::from_millis(400));
    if !taskbar::state_path().exists() {
        return;
    }
    util::log("watchdog: the dock ended without restoring the taskbar, restoring it now");
    // Explorer may be restarting too; keep trying for a while.
    for _ in 0..30 {
        if dock_is_running() {
            return; // a new dock took over; it owns the saved state now
        }
        if taskbar::restore() {
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    util::log("watchdog: gave up; the next GlassBar start or `glassbar.exe --restore` will restore the taskbar");
}
