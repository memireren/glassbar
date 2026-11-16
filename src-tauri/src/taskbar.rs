//! Hiding the real Windows taskbar, and always being able to bring it back.
//!
//! Nothing here patches Windows. Two reversible things happen:
//!   1. The taskbar's own "auto-hide" switch is turned on, so it stops
//!      reserving the bottom of the screen.
//!   2. In "hide" mode its window is hidden while the dock runs.
//!
//! Before the first change, the original auto-hide setting is written to
//! `taskbar_state.json`. `restore()` puts it back and deletes the file. The
//! file surviving a crash is what lets `glassbar.exe --restore`, the next
//! launch, or the uninstaller undo everything.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, ABS_ALWAYSONTOP, ABS_AUTOHIDE, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsWindowVisible, ShowWindow, SW_HIDE, SW_SHOWNOACTIVATE,
};

use crate::util;

const UNTOUCHED: u8 = 0;
const AUTOHIDE: u8 = 1;
const HIDDEN: u8 = 2;

/// The mode the dock wants. `ensure()` makes Windows match it.
static MODE: AtomicU8 = AtomicU8::new(UNTOUCHED);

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

/// Shows the real taskbar for a few seconds even in "hide" mode, so the
/// user can reach the Windows tray icons and their menus. It is hidden
/// again by the next `enforce()` after the time is up.
pub fn peek(seconds: u64) {
    PEEK_UNTIL.store(now_ms() + seconds * 1000, Ordering::SeqCst);
    if let Some(h) = tray() {
        unsafe {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
    }
}

fn state_path() -> PathBuf {
    util::data_dir().join("taskbar_state.json")
}

fn tray() -> Option<HWND> {
    unsafe {
        FindWindowW(w!("Shell_TrayWnd"), None)
            .ok()
            .filter(|h| !h.0.is_null())
    }
}

fn appbar_data() -> APPBARDATA {
    APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    }
}

fn autohide_on() -> bool {
    let mut abd = appbar_data();
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) };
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
    unsafe {
        SHAppBarMessage(ABM_SETSTATE, &mut abd);
    }
}

/// Chooses a taskbar mode: "autohide" (slides in at the screen edge) or
/// anything else for fully hidden.
pub fn apply(mode: &str) {
    let m = if mode == "autohide" { AUTOHIDE } else { HIDDEN };
    MODE.store(m, Ordering::SeqCst);
    util::log(format!("taskbar: mode = {}", mode));
    ensure();
}

/// Brings Windows in line with the chosen mode. Called again every few
/// seconds because the taskbar may not exist yet right after sign-in, and
/// is created anew whenever Explorer restarts.
pub fn ensure() {
    let m = MODE.load(Ordering::SeqCst);
    if m == UNTOUCHED {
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
    if !autohide_on() {
        set_autohide(h, true);
    }
    unsafe {
        let visible = IsWindowVisible(h).as_bool();
        if m == HIDDEN && visible && !peeking() {
            let _ = ShowWindow(h, SW_HIDE);
        } else if m == AUTOHIDE && !visible {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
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
                let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(h, &mut r);
                IsWindowVisible(h).as_bool()
            };
            format!(
                "taskbar visible={} rect=({},{})-({},{}) autohide={} mode={}",
                visible,
                r.left,
                r.top,
                r.right,
                r.bottom,
                autohide_on(),
                MODE.load(Ordering::SeqCst)
            )
        }
    }
}

/// Windows re-shows the taskbar on its own now and then (opening Start, for
/// example). Called on every window event to hide it again in "hide" mode.
pub fn enforce() {
    if MODE.load(Ordering::SeqCst) != HIDDEN || peeking() {
        return;
    }
    if let Some(h) = tray() {
        unsafe {
            if IsWindowVisible(h).as_bool() {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
}

/// Puts the taskbar back exactly as it was before GlassBar touched it.
/// Safe to call any number of times, from any process.
pub fn restore() {
    MODE.store(UNTOUCHED, Ordering::SeqCst);
    let taskbar = tray();
    if let Some(h) = taskbar {
        unsafe {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
    }
    match std::fs::read_to_string(state_path()) {
        Ok(txt) => {
            let was_on = txt.contains("\"autohide_was_on\":true");
            if let Some(h) = taskbar {
                set_autohide(h, was_on);
            }
            let _ = std::fs::remove_file(state_path());
            util::log(format!("taskbar: restored, autohide back to {}", was_on));
        }
        Err(_) => util::log("taskbar: restore called, nothing saved to undo"),
    }
}
