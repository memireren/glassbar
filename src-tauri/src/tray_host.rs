//! Receiving the real tray icons, so the dock can show them and pass
//! clicks on to the programs that own them.
//!
//! How programs put an icon in the tray: `Shell_NotifyIcon` looks for a
//! window of class "Shell_TrayWnd" and sends it a WM_COPYDATA message
//! describing the icon (which window to notify, which message to send it,
//! the picture, the tooltip). Normally only Explorer's taskbar has that
//! class.
//!
//! This module creates a second, invisible window of the same class and
//! keeps it in front of Explorer's in the window order, so the messages
//! arrive here first. Each one is recorded and then passed on, unchanged,
//! to Explorer's real taskbar, which therefore keeps working exactly as
//! before (and takes over again by itself the moment GlassBar exits).
//! This is the technique other replacement taskbars use.
//!
//! A click in the dock's list is delivered the way Explorer would deliver
//! it: by posting the icon's own callback message to the program's window.
//! The program then does whatever it does for a tray click, including
//! showing its own right-click menu.

use std::ffi::c_void;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::Mutex;

use base64::Engine;
use windows::core::w;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DispatchMessageW, DrawIconEx,
    GetCursorPos, GetForegroundWindow, GetMessageW, GetPropW, GetWindowRect, SetPropW, WM_USER, GetWindowThreadProcessId, IsWindow, PostMessageW,
    RegisterClassW, RegisterShellHookWindow, RegisterWindowMessageW, SendMessageTimeoutW, SendNotifyMessageW, SetTimer,
    SetWindowPos, TranslateMessage, DI_NORMAL, HICON, HWND_BOTTOM, HWND_BROADCAST, HWND_TOPMOST, MSG, SWP_NOMOVE, SWP_NOSIZE,
    SMTO_ABORTIFHUNG, SWP_NOACTIVATE, WM_CONTEXTMENU, WM_COPYDATA, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::tray::TrayApp;
use crate::{taskbar, util, winlist};

// Shell_NotifyIcon commands and flags (shellapi.h).
const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 0x01;
const NIF_ICON: u32 = 0x02;
const NIF_TIP: u32 = 0x04;
const NIF_STATE: u32 = 0x08;
const NIF_GUID: u32 = 0x20;
const NIS_HIDDEN: u32 = 0x01;
/// Sent to version-4 icons for a left click, after the button messages.
const NIN_SELECT: u32 = 0x0400;

// Layout of the icon description inside the WM_COPYDATA payload. Handles
// are 32 bits there even on 64-bit Windows; everything is 4-byte aligned.
const OFF_MESSAGE: usize = 4; // which NIM_ command
const NID: usize = 8; // start of the NOTIFYICONDATA
const OFF_HWND: usize = NID + 4;
const OFF_UID: usize = NID + 8;
const OFF_FLAGS: usize = NID + 12;
const OFF_CALLBACK: usize = NID + 16;
const OFF_HICON: usize = NID + 20;
const OFF_TIP: usize = NID + 24; // 128 UTF-16 units
const OFF_STATE: usize = NID + 280;
const OFF_STATE_MASK: usize = NID + 284;
const OFF_VERSION: usize = NID + 800;
const OFF_GUID: usize = NID + 936; // 16 bytes

struct Icon {
    hwnd: isize,
    uid: u32,
    guid: Option<[u8; 16]>,
    callback: u32,
    tip: String,
    version: u32,
    hidden: bool,
    /// The icon's pixels (32x32 RGBA) and a hash of them. The PNG for the
    /// UI is made from them only when the list is actually shown.
    rgba: Option<Vec<u8>>,
    rgba_hash: u64,
    png: Option<String>,
}

static ICONS: Mutex<Vec<Icon>> = Mutex::new(Vec::new());
/// Our own "Shell_TrayWnd" window (0 until created).
static HOST: AtomicIsize = AtomicIsize::new(0);
/// Id of the "SHELLHOOK" message (0 until registered).
static SHELL_HOOK: AtomicU32 = AtomicU32::new(0);
/// True while the host has stepped behind Explorer's taskbar on purpose.
static STEPPED_ASIDE: AtomicBool = AtomicBool::new(false);
static ASIDE_GATE: Mutex<()> = Mutex::new(());

/// Runs `f` with Explorer's taskbar, not ours, first in line.
///
/// AppBar requests (`SHAppBarMessage`: reserving the dock's strip, the
/// taskbar's auto-hide switch) cannot be passed on the way tray icons are.
/// Windows hands their data to the process that owns the window it found,
/// so a request that finds our window gives the data to GlassBar, and
/// Explorer, receiving the forwarded message, cannot read it: the request
/// silently does nothing. For the duration of `f` our window therefore
/// moves to the back of the window order, so the request finds Explorer.
pub fn with_real_taskbar<T>(f: impl FnOnce() -> T) -> T {
    let host = HOST.load(Ordering::SeqCst);
    if host == 0 {
        return f();
    }
    let _gate = ASIDE_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let hwnd = HWND(host as *mut c_void);
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    STEPPED_ASIDE.store(true, Ordering::SeqCst);
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, flags);
    }
    let result = f();
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
    }
    STEPPED_ASIDE.store(false, Ordering::SeqCst);
    result
}

// --------------------------------------------- windows asking for attention

/// What the Windows taskbar would show on a window's button: the orange
/// "look at me" flash, and the small picture programs put on their icon
/// (Outlook's envelope, the unread count of Teams).
struct Attention {
    hwnd: isize,
    flashing: bool,
    /// The program set an overlay picture...
    badge: bool,
    /// ...and this is it, when it could be read.
    overlay: Option<String>,
}

static ATTENTION: Mutex<Vec<Attention>> = Mutex::new(Vec::new());
static OVERLAY_LOGGED: AtomicBool = AtomicBool::new(false);

// Shell-hook codes (wParam of the "SHELLHOOK" message; lParam = window).
const HSHELL_WINDOWDESTROYED: u32 = 2;
const HSHELL_WINDOWACTIVATED: u32 = 4;
const HSHELL_RUDEAPPACTIVATED: u32 = 0x8004;
const HSHELL_FLASH: u32 = 0x8006;
/// ITaskbarList3::SetOverlayIcon as it reaches the taskbar: wParam = the
/// window, lParam = the icon (0 removes it). The other ITaskbarList
/// requests arrive as neighbouring numbers.
const TB_SET_OVERLAY: u32 = WM_USER + 79;
const TB_FIRST: u32 = WM_USER + 40;
const TB_LAST: u32 = WM_USER + 120;

fn with_attention(hwnd: isize, change: impl FnOnce(&mut Attention)) {
    let mut all = ATTENTION.lock().unwrap_or_else(|e| e.into_inner());
    let at = match all.iter().position(|a| a.hwnd == hwnd) {
        Some(i) => i,
        None => {
            all.push(Attention { hwnd, flashing: false, badge: false, overlay: None });
            all.len() - 1
        }
    };
    change(&mut all[at]);
    if !all[at].flashing && !all[at].badge {
        all.swap_remove(at);
    }
}

/// (flashing, has a badge, the badge's picture) for one window. A window
/// that has focus stops flashing, as its taskbar button would.
pub fn attention(hwnd: isize, active: bool) -> (bool, bool, Option<String>) {
    let mut all = ATTENTION.lock().unwrap_or_else(|e| e.into_inner());
    let Some(at) = all.iter().position(|a| a.hwnd == hwnd) else { return (false, false, None) };
    if active {
        all[at].flashing = false;
    }
    let found = (all[at].flashing, all[at].badge, all[at].overlay.clone());
    if !found.0 && !found.1 {
        all.swap_remove(at);
    }
    found
}

fn icons() -> std::sync::MutexGuard<'static, Vec<Icon>> {
    ICONS.lock().unwrap_or_else(|e| e.into_inner())
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn text_at(data: &[u8], at: usize, units: usize) -> String {
    let Some(bytes) = data.get(at..at + units * 2) else { return String::new() };
    let wide: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&c| c != 0)
        .collect();
    String::from_utf16_lossy(&wide)
}

fn hash_bytes(data: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for chunk in data.chunks(8) {
        let mut word = [0u8; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        hash ^= u64::from_le_bytes(word);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn png_of(rgba: &[u8]) -> Option<String> {
    let img = image::RgbaImage::from_raw(32, 32, rgba.to_vec())?;
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(out)
    ))
}

/// Draws an icon into 32x32 RGBA pixels. The icon is drawn once on black
/// and once on white; comparing the two gives the transparency of every
/// pixel whatever kind of icon it is (alpha channel or old-style mask).
unsafe fn icon_pixels(hicon: HICON) -> Option<Vec<u8>> {
    const N: i32 = 32;
    let count = (N * N) as usize;
    let hdc = CreateCompatibleDC(None);
    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: N,
        biHeight: -N,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let Ok(bitmap) = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(hdc);
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(hdc);
        return None;
    }
    let old = SelectObject(hdc, bitmap.into());
    let px = std::slice::from_raw_parts_mut(bits as *mut u8, count * 4);

    px.fill(0);
    let drawn = DrawIconEx(hdc, 0, 0, hicon, N, N, 0, None, DI_NORMAL).is_ok();
    let on_black = px.to_vec();
    px.fill(255);
    let _ = DrawIconEx(hdc, 0, 0, hicon, N, N, 0, None, DI_NORMAL);
    let on_white = px.to_vec();

    SelectObject(hdc, old);
    let _ = DeleteObject(bitmap.into());
    let _ = DeleteDC(hdc);
    if !drawn {
        return None;
    }

    let mut rgba = vec![0u8; count * 4];
    let mut any = false;
    for i in 0..count {
        let (b, w) = (&on_black[i * 4..i * 4 + 4], &on_white[i * 4..i * 4 + 4]);
        // An opaque pixel looks the same on both; a clear one differs by 255.
        let diff = (w[1] as i32 - b[1] as i32).clamp(0, 255);
        let a = 255 - diff;
        if a <= 0 {
            continue;
        }
        any = true;
        let un = |c: u8| ((c as i32 * 255) / a).clamp(0, 255) as u8;
        rgba[i * 4] = un(b[2]);
        rgba[i * 4 + 1] = un(b[1]);
        rgba[i * 4 + 2] = un(b[0]);
        rgba[i * 4 + 3] = a as u8;
    }
    any.then_some(rgba)
}

/// Records what one Shell_NotifyIcon call says. Returns true if the icon
/// is known to us afterwards (used to answer NIM_ADD).
unsafe fn record(data: &[u8]) -> bool {
    let (Some(message), Some(hwnd), Some(uid), Some(flags)) = (
        u32_at(data, OFF_MESSAGE),
        u32_at(data, OFF_HWND),
        u32_at(data, OFF_UID),
        u32_at(data, OFF_FLAGS),
    ) else {
        return false;
    };
    let hwnd = hwnd as isize;
    let guid: Option<[u8; 16]> = if flags & NIF_GUID != 0 {
        data.get(OFF_GUID..OFF_GUID + 16).and_then(|g| g.try_into().ok())
    } else {
        None
    };

    let mut list = icons();
    // An icon is known by its GUID if it has one, else by window + id.
    let found = list.iter().position(|i| match (&guid, &i.guid) {
        (Some(a), Some(b)) => a == b,
        _ => i.hwnd == hwnd && i.uid == uid,
    });

    match message {
        NIM_DELETE => {
            if let Some(at) = found {
                list.remove(at);
            }
            false
        }
        NIM_ADD | NIM_MODIFY | NIM_SETVERSION => {
            let at = match found {
                Some(at) => at,
                // A change to an icon we never saw being added (it existed
                // before GlassBar started): treat it as the add.
                None => {
                    list.push(Icon {
                        hwnd,
                        uid,
                        guid,
                        callback: 0,
                        tip: String::new(),
                        version: 0,
                        hidden: false,
                        rgba: None,
                        rgba_hash: 0,
                        png: None,
                    });
                    list.len() - 1
                }
            };
            let icon = &mut list[at];
            icon.hwnd = hwnd;
            icon.uid = uid;
            if message == NIM_SETVERSION {
                icon.version = u32_at(data, OFF_VERSION).unwrap_or(0);
                return true;
            }
            if flags & NIF_MESSAGE != 0 {
                icon.callback = u32_at(data, OFF_CALLBACK).unwrap_or(0);
            }
            if flags & NIF_TIP != 0 {
                icon.tip = text_at(data, OFF_TIP, 128);
            }
            if flags & NIF_STATE != 0 {
                let state = u32_at(data, OFF_STATE).unwrap_or(0);
                let mask = u32_at(data, OFF_STATE_MASK).unwrap_or(0);
                if mask & NIS_HIDDEN != 0 {
                    icon.hidden = state & NIS_HIDDEN != 0;
                }
            }
            if flags & NIF_ICON != 0 {
                // Programs often destroy their icon right after this call
                // returns, so the picture is taken now.
                let handle = u32_at(data, OFF_HICON).unwrap_or(0) as isize;
                if handle != 0 {
                    // Some programs resend the same icon many times a
                    // second; only a changed picture is kept.
                    if let Some(rgba) = icon_pixels(HICON(handle as *mut c_void)) {
                        let hash = hash_bytes(&rgba);
                        if hash != icon.rgba_hash {
                            icon.rgba_hash = hash;
                            icon.rgba = Some(rgba);
                            icon.png = None;
                        }
                    }
                }
            }
            true
        }
        _ => found.is_some(),
    }
}

/// Passes a message on to Explorer's real taskbar and returns its answer.
unsafe fn forward(msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<isize> {
    let real = taskbar::real_tray()?;
    let mut result = 0usize;
    let sent = SendMessageTimeoutW(real, msg, wparam, lparam, SMTO_ABORTIFHUNG, 2000, Some(&mut result));
    (sent.0 != 0).then_some(result as isize)
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COPYDATA => {
            let mut known = false;
            let mut is_add = false;
            let cds = lparam.0 as *const COPYDATASTRUCT;
            // dwData 1 = Shell_NotifyIcon. (0 is the AppBar protocol and 3
            // an icon-position query; those are only passed on.)
            if !cds.is_null() && (*cds).dwData == 1 && !(*cds).lpData.is_null() {
                let data = std::slice::from_raw_parts((*cds).lpData as *const u8, (*cds).cbData as usize);
                is_add = u32_at(data, OFF_MESSAGE) == Some(NIM_ADD);
                known = record(data);
            }
            let answer = forward(msg, wparam, lparam);
            // Explorer refuses an "add" for an icon it already has (we ask
            // every program to re-add its icons at startup). The program
            // must still hear "yes".
            match answer {
                Some(v) if v != 0 => LRESULT(v),
                _ if is_add && known => LRESULT(1),
                Some(v) => LRESULT(v),
                None => LRESULT(known as isize),
            }
        }
        // Windows tells shell-hook windows about new, closed, renamed and
        // activated top-level windows: exactly what the dock's app list
        // needs, and far cheaper than watching every object on the system.
        m if m != 0 && m == SHELL_HOOK.load(Ordering::SeqCst) => {
            let target = lparam.0;
            match wparam.0 as u32 {
                HSHELL_FLASH if target != 0 && GetForegroundWindow().0 as isize != target => {
                    with_attention(target, |a| a.flashing = true);
                }
                HSHELL_WINDOWACTIVATED | HSHELL_RUDEAPPACTIVATED if target != 0 => {
                    with_attention(target, |a| a.flashing = false);
                }
                HSHELL_WINDOWDESTROYED => {
                    ATTENTION.lock().unwrap_or_else(|e| e.into_inner()).retain(|a| a.hwnd != target);
                }
                _ => {}
            }
            crate::dock::wake();
            LRESULT(0)
        }
        // What programs tell the taskbar about their buttons. Programs
        // find these through the "TaskbandHWND" property set in `run`.
        m if (TB_FIRST..=TB_LAST).contains(&m) => {
            if m == TB_SET_OVERLAY && wparam.0 != 0 {
                let target = wparam.0 as isize;
                let picture = if lparam.0 != 0 {
                    icon_pixels(HICON(lparam.0 as *mut c_void)).and_then(|px| png_of(&px))
                } else {
                    None
                };
                let badge = lparam.0 != 0;
                with_attention(target, |a| {
                    a.badge = badge;
                    a.overlay = picture;
                });
                if !OVERLAY_LOGGED.swap(true, Ordering::SeqCst) {
                    util::log("tray host: programs are reporting icon badges");
                }
                crate::dock::wake();
            }
            // Explorer's own taskbar should know too, for when it is back.
            if let Some(real) = taskbar::real_tray() {
                let band = GetPropW(real, w!("TaskbandHWND"));
                if !band.0.is_null() {
                    let _ = PostMessageW(Some(HWND(band.0)), m, wparam, lparam);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            stay_in_front(hwnd);
            icons().retain(|i| IsWindow(Some(HWND(i.hwnd as *mut c_void))).as_bool());
            ATTENTION
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|a| IsWindow(Some(HWND(a.hwnd as *mut c_void))).as_bool());
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Keeps our window ahead of Explorer's in the window order (that is what
/// makes Shell_NotifyIcon find it first) and gives it the real taskbar's
/// rectangle, for programs that ask the taskbar where it is.
unsafe fn stay_in_front(hwnd: HWND) {
    if STEPPED_ASIDE.load(Ordering::SeqCst) {
        return;
    }
    let mut rect = RECT::default();
    if let Some(real) = taskbar::real_tray() {
        let _ = GetWindowRect(real, &mut rect);
    }
    let _ = SetWindowPos(
        hwnd,
        Some(HWND_TOPMOST),
        rect.left,
        rect.top,
        (rect.right - rect.left).max(0),
        (rect.bottom - rect.top).max(0),
        SWP_NOACTIVATE,
    );
}

/// Creates the host window and runs its message loop. Call on a thread of
/// its own; never returns.
pub fn run() {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        let class = WNDCLASSW {
            lpfnWndProc: Some(host_proc),
            hInstance: module.into(),
            lpszClassName: w!("Shell_TrayWnd"),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            util::log("tray host: could not register the window class");
            return;
        }
        // Never shown: it only has to exist and be first in line.
        let created = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("Shell_TrayWnd"),
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        );
        let Ok(hwnd) = created else {
            util::log("tray host: could not create the window");
            return;
        };
        HOST.store(hwnd.0 as isize, Ordering::SeqCst);
        // Programs look this property up on the taskbar to learn where to
        // send badge and progress updates for their buttons: to us.
        let _ = SetPropW(hwnd, w!("TaskbandHWND"), Some(HANDLE(hwnd.0)));
        stay_in_front(hwnd);
        SetTimer(Some(hwnd), 1, 2000, None);

        SHELL_HOOK.store(RegisterWindowMessageW(w!("SHELLHOOK")), Ordering::SeqCst);
        if !RegisterShellHookWindow(hwnd).as_bool() {
            util::log("tray host: no shell hook; the app list updates by polling only");
        }

        // Ask every running program to announce its tray icon again, as
        // they do when Explorer restarts. That is how icons that existed
        // before GlassBar started reach us.
        let announce = RegisterWindowMessageW(w!("TaskbarCreated"));
        if announce != 0 {
            let _ = SendNotifyMessageW(HWND_BROADCAST, announce, WPARAM(0), LPARAM(0));
        }
        util::log("tray host: listening for tray icons");

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Our own host window, so that code looking for Explorer's taskbar can
/// tell the two apart.
pub fn host_window() -> isize {
    HOST.load(Ordering::SeqCst)
}

fn key_of(icon: &Icon) -> String {
    format!("{:x}:{:x}", icon.hwnd, icon.uid)
}

/// The tray icons as the dock's list shows them.
pub fn list() -> Vec<TrayApp> {
    let mut all = icons();
    // The PNGs are made here, when someone looks, not on every update.
    for icon in all.iter_mut() {
        if icon.png.is_none() {
            icon.png = icon.rgba.as_deref().and_then(png_of);
        }
    }
    let mut out: Vec<TrayApp> = all
        .iter()
        .filter(|i| !i.hidden && i.callback != 0)
        .filter(|i| unsafe { IsWindow(Some(HWND(i.hwnd as *mut c_void))).as_bool() })
        .map(|i| {
            let tip = i.tip.lines().next().unwrap_or("").trim().to_string();
            let name = if !tip.is_empty() {
                tip
            } else {
                // No tooltip: fall back to the program's file name.
                let mut pid = 0u32;
                unsafe {
                    GetWindowThreadProcessId(HWND(i.hwnd as *mut c_void), Some(&mut pid));
                }
                winlist::process_path(pid)
                    .and_then(|p| {
                        std::path::Path::new(&p)
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                    })
                    .unwrap_or_else(|| "?".to_string())
            };
            TrayApp {
                id: key_of(i),
                name,
                icon: i.png.clone(),
                live: true,
            }
        })
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// Delivers a click to the program that owns the icon, the way Explorer
/// does. `kind` is "left", "double" or "right".
pub fn click(key: &str, kind: &str) {
    let target = icons()
        .iter()
        .find(|i| key_of(i) == key)
        .map(|i| (i.hwnd, i.uid, i.callback, i.version));
    let Some((hwnd, uid, callback, version)) = target else {
        util::log(format!("tray: click on unknown icon {}", key));
        return;
    };
    let events: &[u32] = match kind {
        "right" => &[WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU],
        "double" => &[WM_LBUTTONDBLCLK, WM_LBUTTONUP],
        _ => &[WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT],
    };
    unsafe {
        let window = HWND(hwnd as *mut c_void);
        // The program will want to bring its menu or window to the front;
        // without this Windows would refuse, since it is not the active app.
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);

        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        for &event in events {
            // Old-style icons take: (icon id, event). Version 4 icons take:
            // (pointer position, event + icon id). The extra events only
            // exist in version 4.
            let (wparam, lparam) = if version >= 4 {
                let pos = ((at.y as u16 as usize) << 16) | (at.x as u16 as usize);
                (pos, (((uid & 0xffff) as isize) << 16) | (event & 0xffff) as isize)
            } else {
                if event == NIN_SELECT {
                    continue;
                }
                (uid as usize, event as isize)
            };
            let _ = PostMessageW(Some(window), callback, WPARAM(wparam), LPARAM(lparam));
        }
    }
}
