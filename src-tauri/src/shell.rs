//! Actions the dock performs on behalf of the user: focusing windows,
//! opening apps, and pressing Windows shortcuts (Start, quick settings...).

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetLastActivePopup, IsIconic, IsWindowVisible, PostMessageW, SetForegroundWindow,
    ShowWindowAsync, SC_CLOSE, SC_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL, WM_SYSCOMMAND,
};

use crate::util;

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Presses the keys in order, then releases them in reverse.
fn chord(keys: &[VIRTUAL_KEY]) {
    let mut inputs: Vec<INPUT> = keys.iter().map(|k| key(*k, false)).collect();
    inputs.extend(keys.iter().rev().map(|k| key(*k, true)));
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Windows features reached through their keyboard shortcuts, which keep
/// working while the real taskbar is hidden.
pub fn action(name: &str) {
    match name {
        "start" => chord(&[VK_LWIN]),
        "search" => chord(&[VK_LWIN, VIRTUAL_KEY(b'S' as u16)]),
        "taskview" => chord(&[VK_LWIN, VK_TAB]),
        "quick" => chord(&[VK_LWIN, VIRTUAL_KEY(b'A' as u16)]),
        "notifications" => chord(&[VK_LWIN, VIRTUAL_KEY(b'N' as u16)]),
        "desktop" => chord(&[VK_LWIN, VIRTUAL_KEY(b'D' as u16)]),
        "taskmgr" => chord(&[VK_CONTROL, VK_SHIFT, VK_ESCAPE]),
        // Moves keyboard focus to the Windows tray ("show hidden icons").
        "tray" => chord(&[VK_LWIN, VIRTUAL_KEY(b'B' as u16)]),
        "enter" => chord(&[VK_RETURN]),
        other => util::log(format!("shell: unknown action {:?}", other)),
    }
}

pub fn minimize(h: HWND) {
    unsafe {
        let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0));
    }
}

pub fn close(h: HWND) {
    unsafe {
        let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
    }
}

/// Restores the window if minimised and gives it focus.
pub fn bring_to_front(h: HWND) {
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindowAsync(h, SW_RESTORE);
        }
        // If the app has a dialog open, focus that rather than the main window.
        let popup = GetLastActivePopup(h);
        let target = if !popup.0.is_null() && popup != h && IsWindowVisible(popup).as_bool() {
            popup
        } else {
            h
        };
        if !SetForegroundWindow(target).as_bool() {
            // Windows refuses focus changes from background processes; a
            // tap of Alt lifts that restriction.
            chord(&[VK_MENU]);
            let _ = SetForegroundWindow(target);
        }
    }
}

/// Opens an .exe, a shortcut or a `shell:AppsFolder\...` id.
pub fn open(target: &str) {
    if target.is_empty() {
        return;
    }
    // On a thread of its own: starting a program can take seconds, and
    // the shell wants a thread set up for it (a COM apartment).
    let target = target.to_string();
    std::thread::spawn(move || open_now(&target));
}

/// Starts a program with arguments and a working folder (a jump-list
/// entry such as "New incognito window").
pub fn open_with(target: &str, args: &str, dir: &str) {
    if target.is_empty() {
        return;
    }
    let (target, args, dir) = (target.to_string(), args.to_string(), dir.to_string());
    std::thread::spawn(move || {
        let (wtarget, wargs, wdir) = (util::wide(&target), util::wide(&args), util::wide(&dir));
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
            let res = ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(wtarget.as_ptr()),
                if args.is_empty() { PCWSTR::null() } else { PCWSTR(wargs.as_ptr()) },
                if dir.is_empty() { PCWSTR::null() } else { PCWSTR(wdir.as_ptr()) },
                SW_SHOWNORMAL,
            );
            if res.0 as isize <= 32 {
                util::log(format!("shell: could not start {:?} (code {})", target, res.0 as isize));
            }
        }
    });
}

fn open_now(target: &str) {
    let wtarget = util::wide(target);
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
        let res = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wtarget.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        // ShellExecute reports failure as a value of 32 or less.
        if res.0 as isize <= 32 {
            util::log(format!("shell: could not open {:?} (code {})", target, res.0 as isize));
        }
    }
}
