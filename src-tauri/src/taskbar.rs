//! Hiding the real Windows taskbar, and always being able to bring it back.
//!
//! Nothing here patches Windows. Two reversible things happen:
//!   1. The taskbar's own "auto-hide" switch is turned on, so it stops
//!      reserving the bottom of the screen.
//!   2. In "hide" mode its window is hidden while the dock runs.
//!
//! Before the first change, the original auto-hide setting is written to
//! `taskbar_state.json`. `restore()` puts it back and deletes the file,
//! but only once the setting really is back. The file surviving is what
//! lets `glassbar.exe --restore`, the watchdog (`--watch`), the next
//! launch, or the uninstaller undo everything after a crash.
//!
//! Every function that touches the taskbar takes one lock, and after
//! `restore()` they all become no-ops for the rest of the process: a
//! background thread must never hide the taskbar again once it was handed
//! back.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, ABS_ALWAYSONTOP, ABS_AUTOHIDE, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowRect, IsWindowVisible, ShowWindowAsync, SW_HIDE,
    SW_SHOWNOACTIVATE,
};

use crate::util;

const UNTOUCHED: u8 = 0;
const AUTOHIDE: u8 = 1;
const HIDDEN: u8 = 2;

/// The mode the dock wants. `ensure()` makes Windows match it.
static MODE: AtomicU8 = AtomicU8::new(UNTOUCHED);
/// Set by `restore()`: from then on this process leaves the taskbar alone.
static FINISHED: AtomicBool = AtomicBool::new(false);
/// How many times `ensure()` has run.
static CHECKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Serialises everything below, so a restore cannot interleave with a
/// half-finished hide on another thread.
static LOCK: Mutex<()> = Mutex::new(());

/// While the clock is before this (unix milliseconds), "hide" mode lets
/// the taskbar stay visible. See `peek`.
static PEEK_UNTIL: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn peeking() -> bool {
    now_ms() < PEEK_UNTIL.load(Ordering::SeqCst)
}

pub fn state_path() -> PathBuf {
    util::data_dir().join("taskbar_state.json")
}

/// Explorer's taskbar window. GlassBar has a window of the same class
/// (see tray_host.rs), which must never be mistaken for it: not by this
/// process, and not by a `--restore` or watchdog process either, which
/// cannot know that window's handle. So any "Shell_TrayWnd" that belongs
/// to a program with the same file name as ours is skipped.
pub fn real_tray() -> Option<HWND> {
    // Finding it means asking about several windows and their programs;
    // this is called many times a second, so the answer is kept for as
    // long as that window exists. (Explorer restarting makes a new one.)
    static FOUND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    let known = FOUND.load(Ordering::SeqCst);
    if known != 0 {
        let h = HWND(known as *mut std::ffi::c_void);
        if unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(h)).as_bool() } {
            return Some(h);
        }
        FOUND.store(0, Ordering::SeqCst);
    }
    let found = find_real_tray();
    if let Some(h) = found {
        FOUND.store(h.0 as isize, Ordering::SeqCst);
    }
    found
}

fn find_real_tray() -> Option<HWND> {
    let own_host = crate::tray_host::host_window();
    let own_file = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|f| f.to_string_lossy().to_lowercase()));
    let mut after: Option<HWND> = None;
    unsafe {
        for _ in 0..8 {
            let h = FindWindowExW(None, after, w!("Shell_TrayWnd"), None).ok()?;
            if h.0.is_null() {
                return None;
            }
            after = Some(h);
            if h.0 as isize == own_host {
                continue;
            }
            let mut pid = 0u32;
            windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(h, Some(&mut pid));
            let file = crate::winlist::process_path(pid).and_then(|p| {
                std::path::Path::new(&p)
                    .file_name()
                    .map(|f| f.to_string_lossy().to_lowercase())
            });
            if file.is_some() && file == own_file {
                continue;
            }
            return Some(h);
        }
    }
    None
}

fn tray() -> Option<HWND> {
    real_tray()
}

/// The taskbars Windows puts on the other monitors.
fn secondary_trays() -> Vec<HWND> {
    let mut list = Vec::new();
    let mut after: Option<HWND> = None;
    unsafe {
        while let Ok(h) = FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), None) {
            if h.0.is_null() || list.len() >= 16 {
                break;
            }
            list.push(h);
            after = Some(h);
        }
    }
    list
}

/// Shows or hides a taskbar window without waiting for Explorer: if
/// Explorer is hung, a blocking call would hang the dock with it.
fn set_visible(h: HWND, visible: bool) {
    unsafe {
        let _ = ShowWindowAsync(h, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}

/// `SHAppBarMessage`, guaranteed to reach Explorer's taskbar rather than
/// GlassBar's own tray-icon window (see `tray_host::with_real_taskbar`).
/// Every AppBar call in the program goes through here.
pub fn appbar_message(message: u32, data: &mut APPBARDATA) -> usize {
    crate::tray_host::with_real_taskbar(|| unsafe { SHAppBarMessage(message, data) })
}

fn appbar_data() -> APPBARDATA {
    APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    }
}

fn autohide_on() -> bool {
    let mut abd = appbar_data();
    let state = appbar_message(ABM_GETSTATE, &mut abd);
    (state as u32) & (ABS_AUTOHIDE as u32) != 0
}

fn set_autohide(taskbar: HWND, on: bool) {
    let mut abd = appbar_data();
    abd.hWnd = taskbar;
    abd.lParam = LPARAM(if on {
        ABS_AUTOHIDE as isize
    } else {
        ABS_ALWAYSONTOP as isize
    });
    appbar_message(ABM_SETSTATE, &mut abd);
}

/// Chooses a taskbar mode: "autohide" (slides in at the screen edge) or
/// anything else for fully hidden.
pub fn apply(mode: &str) {
    if FINISHED.load(Ordering::SeqCst) {
        return;
    }
    let m = if mode == "autohide" { AUTOHIDE } else { HIDDEN };
    MODE.store(m, Ordering::SeqCst);
    util::log(format!("taskbar: mode = {}", mode));
    ensure();
}

/// Brings Windows in line with the chosen mode. Called again every few
/// seconds because the taskbar may not exist yet right after sign-in, and
/// is created anew whenever Explorer restarts.
pub fn ensure() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let m = MODE.load(Ordering::SeqCst);
    if m == UNTOUCHED || FINISHED.load(Ordering::SeqCst) {
        return;
    }
    let Some(h) = tray() else { return };

    // Remember the user's own setting once. If the file already exists, a
    // previous run did not exit cleanly and it still holds the true original.
    if !state_path().exists() {
        let was = autohide_on();
        let _ = std::fs::write(state_path(), format!("{{\"autohide_was_on\":{}}}", was));
        util::log(format!("taskbar: saved original state, autohide_was_on={}", was));
    }
    // Asking Explorer for its auto-hide state is a round trip to another
    // process; this runs every few seconds, so ask only every fifth time
    // (and always on the first, when the state was just saved).
    let first = CHECKS.fetch_add(1, Ordering::SeqCst) == 0;
    if (first || CHECKS.load(Ordering::SeqCst) % 5 == 0) && !autohide_on() {
        set_autohide(h, true);
    }
    let hide = m == HIDDEN && !peeking();
    let visible = unsafe { IsWindowVisible(h).as_bool() };
    if hide && visible {
        set_visible(h, false);
    } else if m == AUTOHIDE && !visible {
        set_visible(h, true);
    }
    // The taskbars on other monitors follow the same mode.
    for other in secondary_trays() {
        let shown = unsafe { IsWindowVisible(other).as_bool() };
        if hide && shown {
            set_visible(other, false);
        } else if m == AUTOHIDE && !shown {
            set_visible(other, true);
        }
    }
}

/// Windows re-shows the taskbar on its own now and then (opening Start, for
/// example). Called on every window event to hide it again in "hide" mode.
pub fn enforce() {
    if MODE.load(Ordering::SeqCst) != HIDDEN || peeking() || FINISHED.load(Ordering::SeqCst) {
        return;
    }
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if MODE.load(Ordering::SeqCst) != HIDDEN || FINISHED.load(Ordering::SeqCst) {
        return;
    }
    for h in tray().into_iter().chain(secondary_trays()) {
        if unsafe { IsWindowVisible(h).as_bool() } {
            set_visible(h, false);
        }
    }
}

/// Shows the real taskbar for a few seconds even in "hide" mode, so the
/// user can reach the Windows tray icons and their menus. It is hidden
/// again by the next `enforce()` after the time is up.
pub fn peek(seconds: u64) {
    if FINISHED.load(Ordering::SeqCst) {
        return;
    }
    PEEK_UNTIL.store(now_ms() + seconds * 1000, Ordering::SeqCst);
    if let Some(h) = tray() {
        set_visible(h, true);
    }
}

/// One line about the real taskbar for the log, to help explain reports
/// like "there is still a bar at the bottom".
pub fn describe() -> String {
    match tray() {
        None => "taskbar window not found".to_string(),
        Some(h) => {
            let mut r = windows::Win32::Foundation::RECT::default();
            let visible = unsafe {
                let _ = GetWindowRect(h, &mut r);
                IsWindowVisible(h).as_bool()
            };
            format!(
                "taskbar visible={} rect=({},{})-({},{}) autohide={} mode={} others={}",
                visible,
                r.left,
                r.top,
                r.right,
                r.bottom,
                autohide_on(),
                MODE.load(Ordering::SeqCst),
                secondary_trays().len()
            )
        }
    }
}

/// Puts the taskbar back exactly as it was before GlassBar touched it.
/// Safe to call any number of times, from any process.
///
/// Returns true when there is nothing left to undo. It returns false, and
/// keeps the saved state for a later attempt, if Explorer's taskbar was
/// not there to be restored (Explorer restarting, or already gone during
/// sign-out).
pub fn restore() -> bool {
    FINISHED.store(true, Ordering::SeqCst);
    MODE.store(UNTOUCHED, Ordering::SeqCst);
    // A thread may be in the middle of ensure(): wait for it, so that our
    // changes are the last ones. try_lock covers a panic raised while this
    // same thread held the lock.
    let _guard = match LOCK.try_lock() {
        Ok(g) => Some(g),
        Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => {
            std::thread::sleep(std::time::Duration::from_millis(150));
            LOCK.try_lock().ok()
        }
    };

    let taskbar = tray();
    for h in taskbar.into_iter().chain(secondary_trays()) {
        set_visible(h, true);
    }
    let Ok(txt) = std::fs::read_to_string(state_path()) else {
        util::log("taskbar: restore called, nothing saved to undo");
        return true;
    };
    let was_on = txt.contains("\"autohide_was_on\":true");
    let Some(h) = taskbar else {
        util::log("taskbar: no taskbar to restore right now, keeping the saved state");
        return false;
    };
    set_autohide(h, was_on);
    if autohide_on() == was_on {
        let _ = std::fs::remove_file(state_path());
        util::log(format!("taskbar: restored, autohide back to {}", was_on));
        true
    } else {
        util::log("taskbar: auto-hide did not change back, keeping the saved state");
        false
    }
}
