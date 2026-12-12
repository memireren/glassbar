//! The dock window itself: where it sits, which part of it is clickable,
//! the background threads that feed it, and the commands the UI calls.
//!
//! The window spans the full width of the primary monitor and is taller
//! than the dock so menus and tooltips have room above it. It is fully
//! transparent, and a window region clips it to just the visible pieces, so
//! clicks anywhere else go straight through to whatever is underneath.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, GetMonitorInfoW,
    EnumDisplayMonitors, MonitorFromPoint, SetWindowRgn, HDC, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTOPRIMARY, RGN_OR,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LWIN, VK_RWIN, VK_SHIFT, VK_SNAPSHOT};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    DefSubclassProc, SetWindowSubclass, ABE_BOTTOM, ABM_NEW, ABM_REMOVE,
    ABM_SETPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetAncestor, GetForegroundWindow, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, IsIconic, IsWindow, RegisterWindowMessageW, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, EVENT_OBJECT_CLOAKED,
    EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, GA_ROOT, GA_ROOTOWNER, GWL_EXSTYLE,
    HWND_TOPMOST, MA_NOACTIVATE, MSG, GetClientRect, ShowWindowAsync, PeekMessageW, PM_NOREMOVE, SWP_NOZORDER, SWP_SHOWWINDOW, HWND_NOTOPMOST, GetWindowRect, MSLLHOOKSTRUCT, PostThreadMessageW, UnhookWindowsHookEx, HHOOK, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN, CallNextHookEx, FindWindowW, IsWindowVisible, SetWindowsHookExW, KBDLLHOOKSTRUCT, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN, SetWindowDisplayAffinity, WindowFromPoint, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_MOUSEACTIVATE, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

use crate::backdrop;
use crate::claude::{self, ClaudeStats};
use crate::settings::{self, Settings};
use crate::sysinfo::Sampler;
use crate::winlist::{AppEntry, Tracker};
use crate::{guard, icons, shell, taskbar, tray, tray_host, util, wallpaper, winlist};

/// The dock is 44 logical pixels tall at normal size, on a 4 px gap. The
/// screen strip reserved for it is exactly gap + dock, nothing above, so a
/// maximised window ends at the dock's top edge. At normal size that is
/// 48 px, the height of the Windows 11 taskbar, which keeps desktop icons
/// where they were. Must match DOCK_H and DOCK_GAP in ui/app.js.
const DOCK_H: f64 = 44.0;
const DOCK_GAP: f64 = 4.0;

/// Height of the reserved strip in logical pixels for a dock size setting.
fn strip_logical(dock_scale: f64) -> f64 {
    DOCK_GAP + DOCK_H * dock_scale
}
/// Height of the whole (mostly invisible) window, in logical pixels.
pub const WIN_H: f64 = 560.0;
const APPBAR_MSG: u32 = WM_APP + 77;
/// Where "new version" in the dock sends the user. The repo is private, so
/// this opens in their browser, where they are signed in to GitHub.
const RELEASES_URL: &str = "https://github.com/memireren/glassbar/releases/latest";
/// Id of the "TaskbarCreated" message Explorer broadcasts when it (re)starts.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct Geometry {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    dpi: u32,
    /// The monitor these numbers describe (an HMONITOR).
    hmon: isize,
}

impl Geometry {
    fn scale(&self) -> f64 {
        if self.dpi == 0 {
            1.0
        } else {
            self.dpi as f64 / 96.0
        }
    }
    fn win_h(&self) -> i32 {
        (WIN_H * self.scale()).round() as i32
    }
    fn strip_h(&self, dock_scale: f64) -> i32 {
        (strip_logical(dock_scale) * self.scale()).round() as i32
    }
}

#[derive(Serialize, Clone)]
pub struct WallPayload {
    /// Blurred wallpaper behind the dock window, or None for a plain colour.
    image: Option<String>,
    color: String,
}

/// A clickable/visible rectangle of the window, in CSS pixels.
#[derive(Deserialize, Clone, Debug)]
pub struct RectIn {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    r: f64,
}

/// A second dock on another monitor. It shows the buttons, widgets and
/// clock but no app icons: those stay on the main dock.
struct Extra {
    label: String,
    hwnd: isize,
    /// The monitor it belongs to (an HMONITOR).
    monitor: isize,
    geometry: Geometry,
    appbar: bool,
    hidden_for_fullscreen: bool,
}

pub struct Shared {
    app: AppHandle,
    hwnd: isize,
    extras: Mutex<Vec<Extra>>,
    extra_counter: AtomicU32,
    /// Labels of the dock windows that have a list open.
    outside_watchers: Mutex<std::collections::HashSet<String>>,
    own_pid: u32,
    /// The UI has loaded and asked to be shown.
    ready: AtomicBool,
    cleaned: AtomicBool,
    /// Whether the dock is currently hidden from screen capture, and
    /// whether that has been applied at least once.
    excluded: AtomicBool,
    exclusion_set: AtomicBool,
    /// The dock's strip is registered with Windows as reserved space.
    appbar_registered: AtomicBool,
    /// Screen size or scaling may have changed: re-check the layout now.
    geometry_dirty: AtomicBool,
    hidden_for_fullscreen: AtomicBool,
    /// Last app window known to have focus (0 = none).
    last_active: AtomicIsize,
    geometry: Mutex<Geometry>,
    settings: Mutex<Settings>,
    icons: Mutex<HashMap<String, Option<String>>>,
    snapshot: Mutex<Vec<AppEntry>>,
    launch: Mutex<HashMap<String, String>>,
    wallpaper: Mutex<Option<WallPayload>>,
    claude: Mutex<Option<ClaudeStats>>,
    /// Background apps last listed for the UI; only these may be launched.
    tray_ids: Mutex<HashSet<String>>,
    /// The jump-list entries last shown for each app (see `get_jump`).
    jump: Mutex<HashMap<String, Vec<crate::jumplist::JumpItem>>>,
    wake_tx: SyncSender<()>,
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

fn shared() -> Option<Arc<Shared>> {
    SHARED.get().cloned()
}

/// Runs `job` on the one thread that talks to Explorer about the dock's
/// reserved strip, in the order the jobs were given.
///
/// Such a request waits for Explorer, and Explorer in turn may wait for
/// the dock's window to answer a message. If the window's own thread made
/// the request while another thread held a lock it needed (or the other
/// way round), the three waited for each other for ever: the dock stayed
/// on screen but "Settings" and "Quit" did nothing. So the window's thread
/// never talks to Explorer itself; it hands the request over and goes on.
fn on_shell_thread(job: impl FnOnce() + Send + 'static) {
    type Job = Box<dyn FnOnce() + Send>;
    static JOBS: OnceLock<Mutex<std::sync::mpsc::Sender<Job>>> = OnceLock::new();
    let tx = JOBS.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        std::thread::spawn(move || {
            for job in rx {
                job();
            }
        });
        Mutex::new(tx)
    });
    let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(Box::new(job));
}

/// Runs `job` soon on a thread of its own, in order. For the low-level
/// mouse and keyboard hooks: Windows calls those for every press on the
/// whole system and waits for the answer, so anything slow in them makes
/// the pointer and the keyboard stutter everywhere, and a hook that takes
/// too long is silently removed. The hooks only hand their work over.
fn after_hook(job: impl FnOnce() + Send + 'static) {
    type Job = Box<dyn FnOnce() + Send>;
    static JOBS: OnceLock<Mutex<std::sync::mpsc::Sender<Job>>> = OnceLock::new();
    let tx = JOBS.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        std::thread::spawn(move || {
            for job in rx {
                job();
            }
        });
        Mutex::new(tx)
    });
    if let Ok(tx) = tx.try_lock() {
        let _ = tx.send(Box::new(job));
    }
}

/// Brings Windows' taskbar in line with the chosen mode, on the shell
/// thread: it asks Explorer, and the watcher must not wait for that.
fn ensure_taskbar_soon() {
    static PENDING: AtomicBool = AtomicBool::new(false);
    if PENDING.swap(true, Ordering::SeqCst) {
        return; // one is already waiting
    }
    on_shell_thread(|| {
        taskbar::ensure();
        PENDING.store(false, Ordering::SeqCst);
    });
}

/// Asks the watcher thread to refresh the window list now.
pub fn wake() {
    if let Some(s) = SHARED.get() {
        let _ = s.wake_tx.try_send(());
    }
}

// ------------------------------------------------------------- geometry

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _dc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> windows::core::BOOL {
    let list = &mut *(lparam.0 as *mut Vec<HMONITOR>);
    list.push(monitor);
    windows::core::BOOL(1)
}

/// The monitors in the order the "which screen" setting counts them: the
/// primary one first, then the rest from left to right.
fn monitors() -> Vec<HMONITOR> {
    let mut list: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect_monitor), LPARAM(&mut list as *mut _ as isize));
        let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let left_of = |m: &HMONITOR| {
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(*m, &mut mi);
            (mi.rcMonitor.left, mi.rcMonitor.top)
        };
        list.sort_by_key(|m| (*m != primary, left_of(m)));
        if list.is_empty() {
            list.push(primary);
        }
    }
    list
}

/// Position, size and scaling of the monitor the dock should be on. A
/// monitor number that no longer exists (unplugged screen) falls back to
/// the primary one.
fn target_geometry(index: usize) -> Geometry {
    let all = monitors();
    geometry_of(*all.get(index).unwrap_or(&all[0]))
}

/// Position, size and scaling of one monitor.
fn geometry_of(hmon: HMONITOR) -> Geometry {
    unsafe {
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            rc = mi.rcMonitor;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        Geometry {
            left: rc.left,
            top: rc.top,
            right: rc.right,
            bottom: rc.bottom,
            dpi: dx,
            hmon: hmon.0 as isize,
        }
    }
}

fn appbar_data(hwnd: HWND) -> APPBARDATA {
    APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: APPBAR_MSG,
        ..Default::default()
    }
}

/// Places the window along the bottom of the primary monitor and, once the
/// UI is up, reserves the dock's strip so maximised windows stop above it.
fn layout(s: &Shared) {
    let hwnd = HWND(s.hwnd as _);
    let g = target_geometry(s.settings.lock().unwrap().monitor_index());
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            g.left,
            g.bottom - g.win_h(),
            g.right - g.left,
            g.win_h(),
            SWP_NOACTIVATE,
        );
        if s.ready.load(Ordering::SeqCst) && !s.cleaned.load(Ordering::SeqCst) {
            let (reserve, dock_scale) = {
                let st = s.settings.lock().unwrap();
                (st.reserve_space, st.dock_scale())
            };
            let rc = RECT {
                left: g.left,
                top: g.bottom - g.strip_h(dock_scale),
                right: g.right,
                bottom: g.bottom,
            };
            let raw = s.hwnd;
            // Not on this thread: see on_shell_thread.
            on_shell_thread(move || {
                let Some(s) = shared() else { return };
                if s.cleaned.load(Ordering::SeqCst) {
                    return;
                }
                let mut abd = appbar_data(HWND(raw as _));
                if reserve {
                    if !s.appbar_registered.swap(true, Ordering::SeqCst) {
                        let ok = taskbar::appbar_message(ABM_NEW, &mut abd);
                        util::log(format!("appbar: registered with Windows -> {}", ok));
                    }
                    abd.uEdge = ABE_BOTTOM;
                    abd.rc = rc;
                    taskbar::appbar_message(ABM_SETPOS, &mut abd);
                } else if s.appbar_registered.swap(false, Ordering::SeqCst) {
                    taskbar::appbar_message(ABM_REMOVE, &mut abd);
                }
            });
        }
    }
    // The live glass keeps a picture of exactly the band this window covers.
    let (mon_w, mon_h) = ((g.right - g.left).max(0) as u32, (g.bottom - g.top).max(0) as u32);
    let moved = backdrop::set_band(backdrop::Band {
        px: [0, mon_h.saturating_sub(g.win_h().max(0) as u32), mon_w, mon_h],
        scale: g.scale() as f32,
        monitor: g.hmon,
    });
    if moved {
        // Capture follows the dock: stop it (off this thread, stopping
        // waits) and the watcher starts it again on the new monitor.
        std::thread::spawn(backdrop::stop);
    }

    let changed = {
        let mut cur = s.geometry.lock().unwrap();
        let changed = *cur != g;
        *cur = g;
        changed
    };
    if changed {
        util::log(format!("layout: {:?}", g));
    }
}

/// Checks that Windows honoured the reserved strip, and says so in the
/// log if it did not. It only reports.
///
/// (Version 0.6.1 tried to correct the work area itself here and to refit
/// maximised windows. Explorer kept putting its own value back, and the
/// two fought in a loop that kept resizing the user's windows. Never
/// "fix" the work area from here: find out why the AppBar request did not
/// take instead.)
fn check_work_area(s: &Shared, reported: &mut bool) {
    if *reported || !s.ready.load(Ordering::SeqCst) || s.cleaned.load(Ordering::SeqCst) {
        return;
    }
    let (reserve, dock_scale) = {
        let st = s.settings.lock().unwrap();
        (st.reserve_space, st.dock_scale())
    };
    let g = *s.geometry.lock().unwrap();
    if !reserve || g.right <= g.left {
        return;
    }
    unsafe {
        let hmon = HMONITOR(g.hmon as *mut std::ffi::c_void);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return;
        }
        let want_bottom = g.bottom - g.strip_h(dock_scale);
        *reported = true;
        util::log(format!(
            "work area: ends at {}, the dock's top edge is at {} ({})",
            mi.rcWork.bottom,
            want_bottom,
            if (mi.rcWork.bottom - want_bottom).abs() <= 2 { "ok" } else { "NOT reserved" }
        ));
    }
}

/// Clips the window to the given rounded rectangles. Everything outside
/// them is neither drawn nor clickable.
fn apply_regions(s: &Shared, rects: &[RectIn]) {
    let dock_scale = s.settings.lock().unwrap().dock_scale();
    apply_regions_to(HWND(s.hwnd as _), rects, dock_scale);
}

/// The same for any dock window (the main one or one on another monitor).
fn apply_regions_to(hwnd: HWND, rects: &[RectIn], dock_scale: f64) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi == 0 { 1.0 } else { dpi as f64 / 96.0 };
        let total = CreateRectRgn(0, 0, 0, 0);
        let mut count = 0;
        for r in rects {
            if !(r.w > 0.0 && r.h > 0.0) {
                continue;
            }
            let left = (r.x * scale).floor() as i32;
            let top = (r.y * scale).floor() as i32;
            let right = ((r.x + r.w) * scale).ceil() as i32;
            let bottom = ((r.y + r.h) * scale).ceil() as i32;
            let d = (r.r.max(0.0) * scale * 2.0).round() as i32;
            let part = CreateRoundRectRgn(left, top, right + 1, bottom + 1, d, d);
            CombineRgn(Some(total), Some(total), Some(part), RGN_OR);
            let _ = DeleteObject(part.into());
            count += 1;
        }
        if count == 0 {
            // Never leave the tall invisible window fully clickable: fall
            // back to just the reserved strip at its bottom.
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let strip_h = (strip_logical(dock_scale) * scale).round() as i32;
            let strip = CreateRectRgn(0, (client.bottom - strip_h).max(0), client.right, client.bottom);
            CombineRgn(Some(total), Some(total), Some(strip), RGN_OR);
            let _ = DeleteObject(strip.into());
        }
        // The system owns `total` from here on.
        SetWindowRgn(hwnd, Some(total), true);
    }
}

// ------------------------------------------- docks on other monitors

/// Places one extra dock on its monitor and reserves (or releases) its
/// strip. Runs on the UI thread.
fn layout_extra(s: &Shared, label: &str) {
    let (reserve, dock_scale) = {
        let st = s.settings.lock().unwrap();
        (st.reserve_space, st.dock_scale())
    };
    let (raw, g) = {
        let mut extras = s.extras.lock().unwrap();
        let Some(e) = extras.iter_mut().find(|e| e.label == label) else { return };
        let g = geometry_of(HMONITOR(e.monitor as *mut std::ffi::c_void));
        e.geometry = g;
        (e.hwnd, g)
    };
    unsafe {
        let _ = SetWindowPos(
            HWND(raw as _),
            Some(HWND_TOPMOST),
            g.left,
            g.bottom - g.win_h(),
            g.right - g.left,
            g.win_h(),
            SWP_NOACTIVATE,
        );
    }
    let rc = RECT {
        left: g.left,
        top: g.bottom - g.strip_h(dock_scale),
        right: g.right,
        bottom: g.bottom,
    };
    let label = label.to_string();
    // Not on this thread, and with no lock held: see on_shell_thread.
    on_shell_thread(move || {
        let Some(s) = shared() else { return };
        let registered = {
            let extras = s.extras.lock().unwrap();
            match extras.iter().find(|e| e.label == label) {
                Some(e) => e.appbar,
                None => return, // closed meanwhile
            }
        };
        let mut abd = appbar_data(HWND(raw as _));
        let now = if reserve && !s.cleaned.load(Ordering::SeqCst) {
            if !registered {
                taskbar::appbar_message(ABM_NEW, &mut abd);
            }
            abd.uEdge = ABE_BOTTOM;
            abd.rc = rc;
            taskbar::appbar_message(ABM_SETPOS, &mut abd);
            true
        } else {
            if registered {
                taskbar::appbar_message(ABM_REMOVE, &mut abd);
            }
            false
        };
        let mut extras = s.extras.lock().unwrap();
        if let Some(e) = extras.iter_mut().find(|e| e.label == label) {
            e.appbar = now;
        }
        drop(extras);
    });
}

/// Opens, moves and closes the extra docks so that there is exactly one
/// on every monitor other than the main dock's (when that setting is on).
/// Called from the watcher thread every few seconds.
///
/// The `extras` lock is never held while a window is being created or
/// closed: both wait for the UI thread, which may itself want that lock.
fn sync_extras(s: &Arc<Shared>) {
    if !s.ready.load(Ordering::SeqCst) || s.cleaned.load(Ordering::SeqCst) {
        return;
    }
    let (all, dock_scale) = {
        let st = s.settings.lock().unwrap();
        (st.all_monitors(), st.dock_scale())
    };
    let main = s.geometry.lock().unwrap().hmon;
    let wanted: Vec<isize> = if all {
        monitors().iter().map(|m| m.0 as isize).filter(|m| *m != main).collect()
    } else {
        Vec::new()
    };

    // Close docks whose monitor is gone or no longer wanted.
    let closing: Vec<Extra> = {
        let mut extras = s.extras.lock().unwrap();
        let (keep, drop): (Vec<Extra>, Vec<Extra>) =
            std::mem::take(&mut *extras).into_iter().partition(|e| wanted.contains(&e.monitor));
        *extras = keep;
        drop
    };
    for e in closing {
        if e.appbar {
            let raw = e.hwnd;
            on_shell_thread(move || {
                let mut abd = appbar_data(HWND(raw as _));
                taskbar::appbar_message(ABM_REMOVE, &mut abd);
            });
        }
        if let Some(w) = s.app.get_webview_window(&e.label) {
            let _ = w.close();
        }
        s.outside_watchers.lock().unwrap().remove(&e.label);
        util::log(format!("extra dock {} closed", e.label));
    }

    // Open one where a wanted monitor has none.
    for monitor in &wanted {
        if s.extras.lock().unwrap().iter().any(|e| e.monitor == *monitor) {
            continue;
        }
        let label = format!("dock-{}", s.extra_counter.fetch_add(1, Ordering::SeqCst));
        let built = tauri::WebviewWindowBuilder::new(&s.app, &label, tauri::WebviewUrl::App("index.html".into()))
            .title("GlassBar")
            // Tells the page it is a secondary dock: no app icons.
            .initialization_script(&format!(
                "window.__GLASSBAR_SECONDARY = true; window.__GLASSBAR_LABEL = '{}';",
                label
            ))
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .visible(false)
            .focused(false)
            .drag_and_drop(false)
            .inner_size(800.0, WIN_H)
            .build();
        let hwnd = match built.and_then(|w| w.hwnd()) {
            Ok(h) => h.0 as isize,
            Err(e) => {
                util::log(format!("extra dock: could not create a window: {}", e));
                continue;
            }
        };
        s.extras.lock().unwrap().push(Extra {
            label: label.clone(),
            hwnd,
            monitor: *monitor,
            geometry: Geometry::default(),
            appbar: false,
            hidden_for_fullscreen: false,
        });
        // The rest must happen on the window's own thread.
        let s2 = s.clone();
        let _ = s.app.run_on_main_thread(move || {
            let h = HWND(hwnd as _);
            ensure_styles(h);
            unsafe {
                let _ = SetWindowSubclass(h, Some(subclass_proc), 1, 0);
            }
            layout_extra(&s2, &label);
            apply_regions_to(h, &[], dock_scale);
            unsafe {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            }
            util::log(format!("extra dock {} opened", label));
        });
    }

    // Keep the existing ones in place, and out of the way of fullscreen apps.
    let mut moved: Vec<String> = Vec::new();
    {
        let mut extras = s.extras.lock().unwrap();
        for e in extras.iter_mut() {
            let now = geometry_of(HMONITOR(e.monitor as *mut std::ffi::c_void));
            if e.geometry != Geometry::default() && now != e.geometry {
                moved.push(e.label.clone());
            }
            let h = HWND(e.hwnd as _);
            let fullscreen = winlist::fullscreen_on(h, e.monitor);
            if fullscreen != e.hidden_for_fullscreen {
                e.hidden_for_fullscreen = fullscreen;
                // Async: this thread holds the `extras` lock, and the
                // window's own thread may be waiting for it.
                unsafe {
                    let _ = ShowWindowAsync(h, if fullscreen { SW_HIDE } else { SW_SHOWNOACTIVATE });
                }
            }
        }
    }
    for label in moved {
        let s2 = s.clone();
        let _ = s.app.run_on_main_thread(move || layout_extra(&s2, &label));
    }
}

/// Lays every extra dock out again (dock size or "reserve space" changed).
fn relayout_extras(s: &Arc<Shared>) {
    let labels: Vec<String> = s.extras.lock().unwrap().iter().map(|e| e.label.clone()).collect();
    for label in labels {
        layout_extra(s, &label);
    }
}

/// While the clock is before this (unix milliseconds) the user is taking
/// a screenshot: the dock is made visible to screen capture and the live
/// glass stops looking at the screen.
static SHOT_UNTIL: AtomicU64 = AtomicU64::new(0);

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn screenshot_mode() -> bool {
    unix_ms() < SHOT_UNTIL.load(Ordering::SeqCst)
}

/// Enters (or prolongs) screenshot mode for `ms` milliseconds. Called the
/// instant a screenshot key goes down, so it does the urgent part itself:
/// the glass stops capturing and the dock becomes capturable right away.
fn begin_screenshot(ms: u64) {
    let until = unix_ms() + ms;
    if until > SHOT_UNTIL.load(Ordering::SeqCst) {
        SHOT_UNTIL.store(until, Ordering::SeqCst);
    }
    if let Some(s) = SHARED.get() {
        backdrop::pause();
        set_capture_exclusion(s);
    }
    wake();
}

/// Hides the dock from screen capture, or shows it again. The live glass
/// needs it hidden (otherwise the dock would capture its own picture), so
/// it is hidden exactly while live glass is on and no screenshot is being
/// taken.
fn set_capture_exclusion(s: &Shared) {
    let on = s.settings.lock().unwrap().live_glass && !screenshot_mode();
    if s.excluded.swap(on, Ordering::SeqCst) == on && s.exclusion_set.swap(true, Ordering::SeqCst) {
        return; // already in that state
    }
    unsafe {
        let res = SetWindowDisplayAffinity(
            HWND(s.hwnd as _),
            if on { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE },
        );
        if let Err(e) = res {
            util::log(format!("capture exclusion ({}) failed: {}", on, e));
        }
    }
    if on {
        // Give Windows a moment to apply it before the glass looks again.
        backdrop::resume_in(250);
    } else {
        backdrop::pause();
    }
}

/// True while a screenshot tool has focus.
fn capture_tool_in_front() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(fg, Some(&mut pid));
        let Some(path) = winlist::process_path(pid) else { return false };
        let file = path.rsplit('\\').next().unwrap_or("").to_lowercase();
        matches!(
            file.as_str(),
            "snippingtool.exe" | "screenclippinghost.exe" | "screensketch.exe" | "sharex.exe"
                | "greenshot.exe" | "lightshot.exe" | "picpick.exe"
        )
    }
}

/// True while Windows' own "hidden icons" flyout is open.
fn tray_flyout_open() -> bool {
    unsafe {
        match FindWindowW(windows::core::w!("TopLevelWindowForOverflowXamlIsland"), None) {
            Ok(h) if !h.0.is_null() => IsWindowVisible(h).as_bool() && !winlist::is_cloaked(h),
            _ => false,
        }
    }
}

/// Sees every mouse button press system-wide, only to tell the UI when
/// one lands outside the dock: that is what closes an open list or menu.
/// (The dock never has focus, so it cannot notice this any other way.)
unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let msg = wparam.0 as u32;
    if code >= 0 && (msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN || msg == WM_MBUTTONDOWN) {
        let at = (*(lparam.0 as *const MSLLHOOKSTRUCT)).pt;
        let (x, y) = (at.x, at.y);
        after_hook(move || report_press(POINT { x, y }));
    }
    CallNextHookEx(None, code, wparam, lparam)
}

/// Tells the docks where a mouse button went down. One message for every
/// dock, naming the dock that was pressed ("" when the press was
/// somewhere else). Each dock closes its list unless it is the one named,
/// so a list open on one screen closes when the dock on another screen is
/// used.
///
/// (Versions 0.8.0 to 0.8.2 sent a separate message to each dock that was
/// not pressed. But a page hears messages meant for any window, so with
/// two docks the pressed one always closed its menu before the click
/// arrived and no menu button worked.)
fn report_press(at: POINT) {
    let Some(s) = SHARED.get() else { return };
    let root = unsafe { GetAncestor(WindowFromPoint(at), GA_ROOT).0 as isize };
    let label = if root == s.hwnd {
        "dock".to_string()
    } else {
        s.extras
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|e| e.hwnd == root)
            .map(|e| e.label.clone())
            .unwrap_or_default()
    };
    let _ = s.app.emit("outside_click", label);
}

/// Sees every key press system-wide, only to notice the screenshot keys
/// (PrtSc, and Win+Shift+S) the moment they go down.
unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && (wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN) {
        let key = (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode;
        let down = |vk: u16| GetAsyncKeyState(vk as i32) < 0;
        let snip = key == b'S' as u32
            && (down(VK_LWIN.0) || down(VK_RWIN.0))
            && down(VK_SHIFT.0);
        if key == VK_SNAPSHOT.0 as u32 || snip {
            after_hook(|| begin_screenshot(12_000));
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

/// Starts or stops the live capture so that it runs exactly while the
/// glass can use it: UI loaded, setting on, dock not hidden by a
/// fullscreen app (no point taxing a game for a dock nobody sees).
fn sync_backdrop(s: &Shared, retry_at: &mut Option<Instant>) {
    let want = s.ready.load(Ordering::SeqCst)
        && !s.cleaned.load(Ordering::SeqCst)
        && !s.hidden_for_fullscreen.load(Ordering::SeqCst)
        && s.settings.lock().unwrap().live_glass;
    let running = backdrop::is_running();
    if running && backdrop::has_died() {
        util::log("backdrop: live capture ended unexpectedly");
        backdrop::stop(); // logs the reason
        *retry_at = Some(Instant::now() + Duration::from_secs(120));
        return;
    }
    if want && !running {
        if retry_at.map(|t| Instant::now() < t).unwrap_or(false) {
            return;
        }
        match backdrop::start() {
            Ok(()) => util::log("backdrop: live capture started"),
            Err(e) => {
                // The glass falls back to the wallpaper. Try again later
                // rather than on every tick.
                util::log(format!("backdrop: live capture unavailable: {}", e));
                *retry_at = Some(Instant::now() + Duration::from_secs(120));
            }
        }
    } else if !want && running {
        backdrop::stop();
        util::log("backdrop: live capture stopped");
    }
}

/// Writes what Windows has at the bottom-left corner of the screen to the
/// log: is it the desktop, the old taskbar, something else?
fn log_bottom_corner(s: &Shared) {
    let g = *s.geometry.lock().unwrap();
    unsafe {
        let at = WindowFromPoint(POINT { x: g.left + 30, y: g.bottom - 12 });
        let mut r = RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(at, &mut r);
        util::log(format!(
            "diag: bottom-left corner belongs to class {:?} rect=({},{})-({},{}) | {} | appbar={} live={}",
            winlist::class_name(at),
            r.left,
            r.top,
            r.right,
            r.bottom,
            taskbar::describe(),
            s.appbar_registered.load(Ordering::SeqCst),
            backdrop::is_running(),
        ));
    }
}

// ------------------------------------------------------- window messages

/// Extra handling for a few messages the dock window receives.
unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    match msg {
        // Clicking the dock must not steal focus from the active app.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        // Windows is shutting down or the user is signing out: put the
        // taskbar back so its auto-hide setting is not left changed.
        WM_ENDSESSION if wparam.0 != 0 => cleanup(),
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            if let Some(s) = SHARED.get() {
                s.geometry_dirty.store(true, Ordering::SeqCst);
            }
            wake();
        }
        // Explorer restarted: its new taskbar knows nothing about our
        // reserved strip, so register it again.
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::SeqCst) => {
            if let Some(s) = SHARED.get() {
                util::log("explorer restarted: re-registering the dock strip");
                s.appbar_registered.store(false, Ordering::SeqCst);
                layout(s);
                for e in s.extras.lock().unwrap().iter_mut() {
                    e.appbar = false;
                }
                relayout_extras(s);
                // The watcher hides the new taskbar on its next pass.
                s.geometry_dirty.store(true, Ordering::SeqCst);
                wake();
            }
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// Called by Windows whenever some window appears, disappears, is renamed
/// or gets focus. It only nudges the watcher thread.
unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // Only events about a window itself (not its buttons, text, ...).
    if id_object != 0 || id_child != 0 || hwnd.0.is_null() {
        return;
    }
    // These events fire for every control inside every window; only
    // top-level windows matter. (A window that was just destroyed has no
    // root any more: let those through.)
    let _ = event;
    let root = GetAncestor(hwnd, GA_ROOT);
    if !root.0.is_null() && root != hwnd {
        return;
    }
    wake();
}

/// Thread id of `hook_thread`, and the mouse hook while it is installed.
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);
static MOUSE_HOOK: AtomicIsize = AtomicIsize::new(0);
const MSG_MOUSE_WATCH: u32 = WM_APP + 2;

/// Installs or removes the mouse hook. Must run on `hook_thread`, whose
/// message loop delivers the hook's calls.
unsafe fn set_mouse_hook(on: bool) {
    let mut current = MOUSE_HOOK.load(Ordering::SeqCst);
    // Windows removes a hook that once answered too slowly, without
    // telling anyone. So a list that opens always gets a fresh one.
    if on && current != 0 {
        let _ = UnhookWindowsHookEx(HHOOK(current as *mut std::ffi::c_void));
        MOUSE_HOOK.store(0, Ordering::SeqCst);
        current = 0;
    }
    if on && current == 0 {
        match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), None, 0) {
            Ok(h) => MOUSE_HOOK.store(h.0 as isize, Ordering::SeqCst),
            Err(e) => util::log(format!("hook: no mouse hook ({}); lists close on a timer", e)),
        }
    } else if !on && current != 0 {
        let _ = UnhookWindowsHookEx(HHOOK(current as *mut std::ffi::c_void));
        MOUSE_HOOK.store(0, Ordering::SeqCst);
    }
}

fn hook_thread() {
    unsafe {
        HOOK_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
        // Only a handful of rare, window-level events are hooked here.
        //
        // Earlier versions also hooked show/hide/destroy/rename for every
        // object on the system. Those fire constantly (every control, every
        // caret move), and merely asking for them makes browsers and
        // Electron apps switch on their accessibility machinery, which
        // slows the whole machine. New, closed and renamed windows now
        // arrive through the shell hook in tray_host.rs, the mechanism
        // taskbars are meant to use; a half-second poll backs it up.
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ];
        for (min, max) in ranges {
            let hook = SetWinEventHook(
                min,
                max,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            if hook.0.is_null() {
                util::log(format!("hook: failed for events {:#x}-{:#x}", min, max));
            }
        }
        if SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0).is_err() {
            util::log("hook: no keyboard hook; the dock will be missing from PrtSc screenshots");
        }
        // The mouse hook is NOT installed here: it sees every mouse move on
        // the system, so it only exists while a list is open (watch_outside).

        // The hooks are delivered through this thread's message loop.
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.hwnd.0.is_null() && msg.message == MSG_MOUSE_WATCH {
                set_mouse_hook(msg.wParam.0 != 0);
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

// --------------------------------------------------------------- threads

/// Keeps the app list current. Wakes on window events, and at least every
/// half second as a safety net; never more often than about 8 times a
/// second, however fast events arrive.
fn watcher_thread(s: Arc<Shared>, rx: Receiver<()>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let own = HWND(s.hwnd as _);
    let mut tracker = Tracker::new(s.own_pid);
    let mut last_json = String::new();
    let mut last_slow: Option<Instant> = None;
    let mut backdrop_retry: Option<Instant> = None;
    let mut diag_left = 2u32;
    let mut last_pass = Instant::now();
    let mut work_area_reported = false;

    loop {
        let _ = rx.recv_timeout(Duration::from_millis(500));
        // Let a burst of events settle, then handle them as one, and keep
        // a minimum distance between two passes.
        let since = last_pass.elapsed();
        std::thread::sleep(Duration::from_millis(35).max(Duration::from_millis(120).saturating_sub(since)));
        while rx.try_recv().is_ok() {}
        last_pass = Instant::now();

        if s.cleaned.load(Ordering::SeqCst) {
            continue;
        }
        taskbar::enforce();

        let dirty = s.geometry_dirty.swap(false, Ordering::SeqCst);
        if dirty || last_slow.map(|t| t.elapsed() > Duration::from_secs(3)).unwrap_or(true) {
            last_slow = Some(Instant::now());
            tracker.refresh_pinned();
            ensure_taskbar_soon();
            ensure_styles(own);
            check_work_area(&s, &mut work_area_reported);
            sync_extras(&s);
            check_main_thread(&s);
            if diag_left > 0 && s.ready.load(Ordering::SeqCst) {
                diag_left -= 1;
                log_bottom_corner(&s);
            }
            // Resolution or scaling changed: move the window to match.
            let wanted = target_geometry(s.settings.lock().unwrap().monitor_index());
            if wanted != *s.geometry.lock().unwrap() {
                let s2 = s.clone();
                let _ = s.app.run_on_main_thread(move || layout(&s2));
                let _ = s.app.emit("geometry", ());
            }
        }

        if s.ready.load(Ordering::SeqCst) {
            let on_monitor = s.geometry.lock().unwrap().hmon;
            let fullscreen = winlist::fullscreen_on(own, on_monitor);
            if fullscreen != s.hidden_for_fullscreen.swap(fullscreen, Ordering::SeqCst) {
                unsafe {
                    if fullscreen {
                        let _ = ShowWindow(own, SW_HIDE);
                    } else {
                        let _ = ShowWindow(own, SW_SHOWNOACTIVATE);
                        let _ = SetWindowPos(
                            own,
                            Some(HWND_TOPMOST),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
            }
        }

        // A screenshot tool in front keeps screenshot mode alive; when the
        // mode runs out, the dock is hidden from capture again.
        if capture_tool_in_front() {
            begin_screenshot(3_000);
        }
        set_capture_exclusion(&s);
        // Keep the real taskbar up while its hidden-icons flyout is open.
        if tray_flyout_open() {
            taskbar::peek(2);
        }
        sync_backdrop(&s, &mut backdrop_retry);

        let built = tracker.build(own, s.last_active.load(Ordering::SeqCst));
        s.last_active.store(built.active, Ordering::SeqCst);
        *s.launch.lock().unwrap() = built.launch;

        // The list goes out first: a new app shows at once (with its
        // initial on a tile), and its icon follows when it has been read.
        let json = serde_json::to_string(&built.apps).unwrap_or_default();
        if json != last_json {
            last_json = json;
            *s.snapshot.lock().unwrap() = built.apps.clone();
            let _ = s.app.emit("state", &built.apps);
        }

        // Reading an icon from the shell can take a while (a program that
        // is just starting, a busy disk): do it without holding the cache
        // lock, which the UI thread also needs.
        let mut new_icons = false;
        for (key, src) in &built.icon_sources {
            if s.icons.lock().unwrap().contains_key(key) {
                continue;
            }
            let icon = icons::png_data_url(src, 64);
            if icon.is_none() && !src.is_empty() {
                util::log(format!("icons: none for {}", src));
            }
            new_icons |= icon.is_some();
            s.icons.lock().unwrap().insert(key.clone(), icon);
        }
        if new_icons {
            let _ = s.app.emit("icons", ());
        }
    }
}

/// When the window's thread last answered (unix milliseconds), and when
/// it was last asked.
static MAIN_ANSWERED: AtomicU64 = AtomicU64::new(0);
static MAIN_ASKED: AtomicU64 = AtomicU64::new(0);
static MAIN_STUCK: AtomicBool = AtomicBool::new(false);

/// Notes in the log when the thread that owns the dock's window stops
/// answering (and when it comes back). A dock in that state still draws
/// but ignores its menu; the log then says since when.
fn check_main_thread(s: &Shared) {
    let now = unix_ms();
    let asked = MAIN_ASKED.load(Ordering::SeqCst);
    let answered = MAIN_ANSWERED.load(Ordering::SeqCst);
    let stuck = asked != 0 && answered < asked && now.saturating_sub(asked) > 10_000;
    if stuck != MAIN_STUCK.swap(stuck, Ordering::SeqCst) {
        util::log(if stuck {
            "main thread: no answer for 10 seconds".to_string()
        } else {
            "main thread: answering again".to_string()
        });
    }
    // Ask again only once the previous question was answered.
    if asked == 0 || answered >= asked {
        MAIN_ASKED.store(now, Ordering::SeqCst);
        let _ = s.app.run_on_main_thread(|| MAIN_ANSWERED.store(unix_ms(), Ordering::SeqCst));
    }
}

/// Keeps the dock out of Alt+Tab and unable to take focus, in case the
/// window library rewrites the window's styles behind our back.
fn ensure_styles(hwnd: HWND) {
    let want = (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize;
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if ex & want != want {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | want);
        }
    }
}

/// Things that change slowly: system stats every 2 s, wallpaper every 4 s.
fn slow_thread(s: Arc<Shared>) {
    crate::sysinfo::com_init(); // for the volume readings
    let mut sampler = Sampler::default();
    let mut last_sig: Option<(String, u64, String, Geometry)> = None;
    let mut fails = 0u32;
    let mut tick = 0u64;

    loop {
        if s.ready.load(Ordering::SeqCst) && !s.cleaned.load(Ordering::SeqCst) {
            let _ = s.app.emit("sys", sampler.sample());

            if tick % 2 == 0 {
                let geo = *s.geometry.lock().unwrap();
                let (path, mtime, style) = wallpaper::signature();
                let sig = (path.clone(), mtime, style.clone(), geo);
                if last_sig.as_ref() != Some(&sig) {
                    let image = wallpaper::render(
                        &path,
                        &style,
                        (geo.right - geo.left).max(0) as u32,
                        (geo.bottom - geo.top).max(0) as u32,
                        geo.win_h().max(0) as u32,
                    );
                    // The file can be mid-write while Windows swaps
                    // wallpapers; retry a few times before settling for
                    // the plain colour.
                    if image.is_some() || path.is_empty() || fails >= 2 {
                        if image.is_none() && !path.is_empty() {
                            util::log(format!("wallpaper: could not read {}", path));
                        }
                        let payload = WallPayload {
                            image,
                            color: wallpaper::desktop_color(),
                        };
                        *s.wallpaper.lock().unwrap() = Some(payload.clone());
                        let _ = s.app.emit("wallpaper", payload);
                        last_sig = Some(sig);
                        fails = 0;
                    } else {
                        fails += 1;
                    }
                }
            }
            tick += 1;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Adds up Claude Code token use from the local transcripts every 30 s.
/// Only the lines added since the last pass are read.
fn claude_thread(s: Arc<Shared>) {
    let mut scanner = claude::Scanner::default();
    let mut last: Option<ClaudeStats> = None;
    let mut tick = 0u64;
    loop {
        let enabled = s.settings.lock().unwrap().show_claude;
        let active = s.ready.load(Ordering::SeqCst) && !s.cleaned.load(Ordering::SeqCst);
        if enabled && active && (last.is_none() || tick % 6 == 0) {
            let stats = scanner.refresh(util::local_offset_secs());
            if last.as_ref() != Some(&stats) {
                if last.is_none() {
                    util::log(format!(
                        "claude: transcripts {} ({} tokens in the last 7 days)",
                        if stats.available { "found" } else { "not found" },
                        stats.week_tokens
                    ));
                }
                *s.claude.lock().unwrap() = Some(stats.clone());
                let _ = s.app.emit("claude", &stats);
                last = Some(stats);
            }
        }
        tick += 1;
        std::thread::sleep(Duration::from_secs(5));
    }
}

// ----------------------------------------------------------------- setup

pub fn init(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let window = app
        .get_webview_window("dock")
        .ok_or("dock window missing")?;
    let hwnd = window.hwnd()?;
    let (tx, rx) = sync_channel::<()>(1);

    let s = Arc::new(Shared {
        app: app.handle().clone(),
        hwnd: hwnd.0 as isize,
        extras: Mutex::new(Vec::new()),
        extra_counter: AtomicU32::new(0),
        outside_watchers: Mutex::new(Default::default()),
        own_pid: unsafe { GetCurrentProcessId() },
        ready: AtomicBool::new(false),
        cleaned: AtomicBool::new(false),
        excluded: AtomicBool::new(false),
        exclusion_set: AtomicBool::new(false),
        appbar_registered: AtomicBool::new(false),
        geometry_dirty: AtomicBool::new(false),
        hidden_for_fullscreen: AtomicBool::new(false),
        last_active: AtomicIsize::new(0),
        geometry: Mutex::new(Geometry::default()),
        settings: Mutex::new(settings::load()),
        icons: Mutex::new(HashMap::new()),
        snapshot: Mutex::new(Vec::new()),
        launch: Mutex::new(HashMap::new()),
        wallpaper: Mutex::new(None),
        claude: Mutex::new(None),
        tray_ids: Mutex::new(HashSet::new()),
        jump: Mutex::new(HashMap::new()),
        wake_tx: tx,
    });
    let _ = SHARED.set(s.clone());

    // Tool window: no Alt+Tab entry. No-activate: clicks do not take focus.
    ensure_styles(hwnd);
    unsafe {
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::SeqCst);
        if !SetWindowSubclass(hwnd, Some(subclass_proc), 1, 0).as_bool() {
            util::log("init: could not subclass the dock window");
        }
    }
    // "Start with Windows" is on by default; applied once so that turning
    // it off later is respected.
    {
        let mut st = s.settings.lock().unwrap();
        if !st.autostart_set {
            settings::set_autostart(true);
            st.autostart_set = true;
            settings::save(&st);
        }
    }

    let events = app.handle().clone();
    backdrop::init(move |seq| {
        let _ = events.emit("backdrop", seq);
    });
    backdrop::set_quality(&s.settings.lock().unwrap().glass_quality());
    set_capture_exclusion(&s);

    layout(&s);
    apply_regions(&s, &[]); // just the strip until the UI reports its shape
    // Shown right away (it is transparent until the UI paints) so the web
    // view is never left loading inside a hidden window.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }

    // If the UI never loads there is nothing on screen to quit from, so do
    // not linger as an invisible process.
    let s0 = s.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(45));
        if !s0.ready.load(Ordering::SeqCst) {
            util::log("init: the UI did not load within 45 s, exiting");
            cleanup();
            s0.app.exit(1);
        }
    });

    // Protection for the taskbar if this process dies, and a way for
    // `glassbar.exe --restore` to stop it.
    guard::spawn_watchdog();
    let quit_app = app.handle().clone();
    guard::listen_for_quit(move || quit_now(&quit_app));

    let s1 = s.clone();
    std::thread::spawn(move || watcher_thread(s1, rx));
    std::thread::spawn(hook_thread);
    let s2 = s.clone();
    std::thread::spawn(move || slow_thread(s2));
    // Receives the real tray icons (see tray_host.rs).
    std::thread::spawn(tray_host::run);
    let s3 = s.clone();
    std::thread::spawn(move || claude_thread(s3));

    util::log(format!("init: dock window ready, hwnd={:#x}", s.hwnd));
    Ok(())
}

/// Undoes everything the dock changed in Windows. Runs at most once.
///
/// The work happens on a thread of its own and is given four seconds. It
/// talks to Explorer, and if Explorer does not answer, quitting must not
/// hang with it: the saved taskbar state then stays on disk and the
/// watchdog process (guard.rs) restores the taskbar once this one is gone.
pub fn cleanup() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(s) = SHARED.get() {
        s.cleaned.store(true, Ordering::SeqCst);
    }
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        cleanup_now();
        let _ = tx.send(());
    });
    let started = Instant::now();
    loop {
        if rx.try_recv().is_ok() {
            return;
        }
        if started.elapsed() > Duration::from_secs(4) {
            util::log("cleanup: Windows did not answer in time; leaving the rest to the watchdog");
            return;
        }
        // While waiting, keep answering messages other programs send to
        // our windows (Explorer does, when the reserved strip goes away).
        // This removes nothing from the queue.
        unsafe {
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn cleanup_now() {
    if let Some(s) = SHARED.get() {
        if s.appbar_registered.swap(false, Ordering::SeqCst) {
            let mut abd = appbar_data(HWND(s.hwnd as _));
            taskbar::appbar_message(ABM_REMOVE, &mut abd);
        }
        // Copy the list first: no lock is held while Explorer is asked.
        let extras: Vec<isize> = s
            .extras
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter_mut()
            .filter_map(|e| std::mem::replace(&mut e.appbar, false).then_some(e.hwnd))
            .collect();
        for hwnd in extras {
            let mut abd = appbar_data(HWND(hwnd as _));
            taskbar::appbar_message(ABM_REMOVE, &mut abd);
        }
    }
    taskbar::restore();
}

/// Cleans up and ends the program, whatever state its window is in.
fn quit_now(app: &AppHandle) {
    cleanup();
    // The normal way out goes through the window's thread. If that thread
    // is stuck, end the program regardless.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(1500));
        util::log("quit: the window did not close by itself, ending the program");
        std::process::exit(0);
    });
    app.exit(0);
}

// -------------------------------------------------------------- commands

fn settings_json(s: &Shared) -> serde_json::Value {
    // Copy first: the settings lock must not be held twice in one expression.
    let current = s.settings.lock().unwrap().clone();
    serde_json::json!({
        "settings": current,
        "autostart": settings::autostart_enabled(),
        "live": backdrop::is_running(),
        "monitors": monitors().len(),
        "strip_h": strip_logical(current.dock_scale()),
        "win_h": WIN_H,
        "version": env!("CARGO_PKG_VERSION"),
    })
}

/// The UI calls this once it has loaded. Only now is the real taskbar
/// hidden and the dock shown: if the UI never loads, Windows stays as is.
#[tauri::command(async)]
pub fn ready(app: AppHandle, window: tauri::WebviewWindow) -> serde_json::Value {
    let Some(s) = shared() else { return serde_json::Value::Null };
    // A dock on another monitor only needs the settings: the taskbar and
    // its own position are handled by sync_extras.
    if window.label() != "dock" {
        return settings_json(&s);
    }
    let first = !s.ready.swap(true, Ordering::SeqCst);
    let mode = s.settings.lock().unwrap().taskbar_mode.clone();
    let s2 = s.clone();
    // Hiding the taskbar asks Explorer and may wait for it: here, not on
    // the window's thread.
    if !s.cleaned.load(Ordering::SeqCst) {
        taskbar::apply(&mode);
    }
    let _ = app.run_on_main_thread(move || {
        if s2.cleaned.load(Ordering::SeqCst) {
            return; // already shutting down
        }
        let hwnd = HWND(s2.hwnd as _);
        layout(&s2); // also reserves the dock's strip now that `ready` is set
        if !s2.hidden_for_fullscreen.load(Ordering::SeqCst) {
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
    });
    util::log(format!("ready: ui loaded (first={})", first));
    wake();
    settings_json(&s)
}

#[tauri::command]
pub fn set_regions(app: AppHandle, window: tauri::WebviewWindow, rects: Vec<RectIn>) {
    let Some(s) = shared() else { return };
    // Each dock window reports its own shape.
    let Ok(hwnd) = window.hwnd() else { return };
    let hwnd = hwnd.0 as isize;
    let _ = app.run_on_main_thread(move || {
        if hwnd == s.hwnd {
            apply_regions(&s, &rects);
        } else {
            let dock_scale = s.settings.lock().unwrap().dock_scale();
            apply_regions_to(HWND(hwnd as _), &rects, dock_scale);
        }
    });
}

#[tauri::command]
pub fn get_state() -> Vec<AppEntry> {
    shared()
        .map(|s| s.snapshot.lock().unwrap().clone())
        .unwrap_or_default()
}

#[tauri::command]
pub fn get_icon(key: String) -> Option<String> {
    shared().and_then(|s| s.icons.lock().unwrap().get(&key).cloned().flatten())
}

#[tauri::command]
pub fn get_wallpaper() -> Option<WallPayload> {
    shared().and_then(|s| s.wallpaper.lock().unwrap().clone())
}

#[tauri::command]
pub fn get_claude() -> Option<ClaudeStats> {
    shared().and_then(|s| s.claude.lock().unwrap().clone())
}

/// The "hidden icons" list: the real tray icons, received by tray_host.
/// If none have arrived (the host could not start), falls back to the
/// list Windows keeps in the registry, whose entries can only be
/// relaunched.
#[tauri::command(async)]
pub fn get_tray() -> Vec<tray::TrayApp> {
    let live = tray_host::list();
    if !live.is_empty() {
        return live;
    }
    let Some(s) = shared() else { return Vec::new() };
    let shown: HashSet<String> = s
        .snapshot
        .lock()
        .unwrap()
        .iter()
        .filter(|a| !a.windows.is_empty())
        .map(|a| a.id.clone())
        .collect();
    let apps = tray::list(&shown);
    *s.tray_ids.lock().unwrap() = apps.iter().map(|a| a.id.clone()).collect();
    apps
}

/// Passes a click on a tray icon to the program that owns it. `kind` is
/// "left", "double" or "right" (which opens the program's own menu).
#[tauri::command(async)]
pub fn tray_click(id: String, kind: String) {
    tray_host::click(&id, &kind);
}

/// Starts a background app again, which brings its window up. Only
/// programs from the last `get_tray` list are accepted.
#[tauri::command(async)]
pub fn launch_tray(id: String) {
    let Some(s) = shared() else { return };
    if s.tray_ids.lock().unwrap().contains(&id) {
        shell::open(&id);
    } else {
        util::log(format!("launch_tray: not in the list: {:?}", id));
    }
}

/// Shows the real Windows taskbar for a few seconds with focus on its
/// tray, for the icon menus the dock cannot offer itself.
#[tauri::command(async)]
pub fn tray_peek() {
    taskbar::peek(12);
    shell::action("tray");
    wake();
}

/// Turns the speaker volume up or down by `delta` percent points (the
/// mouse wheel over the volume icon). Returns [volume, muted].
#[tauri::command(async)]
pub fn volume_step(delta: i32) -> Option<(i32, bool)> {
    crate::sysinfo::com_init();
    crate::sysinfo::change_volume(delta.clamp(-20, 20))
}

#[tauri::command(async)]
pub fn volume_mute() -> Option<(i32, bool)> {
    crate::sysinfo::com_init();
    crate::sysinfo::toggle_mute()
}

/// The UI calls this when a list or menu opens (true) and closes (false).
/// While one is open, mouse presses outside the dock are reported so it
/// can close. The hook behind that is removed again afterwards, because a
/// mouse hook costs a little on every mouse move system-wide.
#[tauri::command]
pub fn watch_outside(window: tauri::WebviewWindow, on: bool) {
    // Each dock asks for itself; the hook stays while any of them wants it.
    let on = match shared() {
        Some(s) => {
            let mut watchers = s.outside_watchers.lock().unwrap();
            if on {
                watchers.insert(window.label().to_string());
            } else {
                watchers.remove(window.label());
            }
            !watchers.is_empty()
        }
        None => on,
    };
    let thread = HOOK_THREAD.load(Ordering::SeqCst);
    if thread != 0 {
        unsafe {
            let _ = PostThreadMessageW(thread, MSG_MOUSE_WATCH, WPARAM(on as usize), LPARAM(0));
        }
    }
}

/// The UI says which part of the dock window it wants a live picture of
/// (CSS pixels, relative to the window).
#[tauri::command]
pub fn set_backdrop_rect(x: f64, y: f64, w: f64, h: f64) {
    if w > 0.0 && h > 0.0 {
        backdrop::set_target(Some([x as f32, y as f32, w as f32, h as f32]));
    } else {
        backdrop::set_target(None);
    }
}

/// The newest live picture as raw bytes (see `backdrop::latest_frame`),
/// empty when the UI already has it.
#[tauri::command]
pub fn backdrop_frame(after: u32) -> tauri::ipc::Response {
    tauri::ipc::Response::new(backdrop::latest_frame(after))
}

/// Opens the download page for the newest release in the user's browser.
/// The address is fixed here: nothing the UI or the network says can make
/// the dock open a different one.
#[tauri::command(async)]
pub fn open_releases() {
    shell::open(RELEASES_URL);
}

/// A click on an app's window: focus it, or minimise it if it already has
/// focus (the same toggle the Windows taskbar does).
#[tauri::command(async)]
pub fn activate(hwnd: i64) {
    let Some(s) = shared() else { return };
    let h = util::to_hwnd(hwnd);
    unsafe {
        if !IsWindow(Some(h)).as_bool() {
            return;
        }
        let own = HWND(s.hwnd as _);
        let fg = GetForegroundWindow();
        let is_current = if fg == own {
            s.last_active.load(Ordering::SeqCst) == hwnd as isize
        } else if fg.0.is_null() {
            false
        } else {
            fg == h || GetAncestor(fg, GA_ROOTOWNER) == h
        };
        if is_current && !IsIconic(h).as_bool() {
            shell::minimize(h);
            s.last_active.store(0, Ordering::SeqCst);
        } else {
            shell::bring_to_front(h);
            s.last_active.store(hwnd as isize, Ordering::SeqCst);
        }
    }
    wake();
}

#[tauri::command(async)]
pub fn close_window(hwnd: i64) {
    let h = util::to_hwnd(hwnd);
    unsafe {
        if IsWindow(Some(h)).as_bool() {
            shell::close(h);
        }
    }
}

/// Opens an app from the dock by its id. Only ids the dock itself listed
/// can be launched, never an arbitrary path from the UI.
#[tauri::command(async)]
pub fn launch(id: String) {
    let Some(s) = shared() else { return };
    let target = s.launch.lock().unwrap().get(&id).cloned();
    match target {
        Some(t) => shell::open(&t),
        None => util::log(format!("launch: unknown app id {:?}", id)),
    }
}

/// One entry of an app's own menu, as the UI gets it. What it starts
/// stays here: the UI only says "the third entry of that app".
#[derive(Serialize)]
pub struct JumpOut {
    title: String,
    group: String,
}

/// The app's own entries for its right-click menu: its tasks ("New
/// incognito window"), its lists and its recent files. `hwnd` is one of
/// its windows when it is running.
#[tauri::command(async)]
pub fn get_jump(id: String, hwnd: Option<i64>) -> Vec<JumpOut> {
    let Some(s) = shared() else { return Vec::new() };
    let is_exe = |p: &str| p.to_lowercase().ends_with(".exe");
    let mut exes: Vec<String> = Vec::new();
    if is_exe(&id) {
        exes.push(id.to_lowercase());
    }
    if let Some(target) = s.launch.lock().unwrap().get(&id) {
        if is_exe(target) {
            exes.push(target.to_lowercase());
        }
    }
    let mut aumid = id.strip_prefix("aumid:").map(|a| a.to_string());
    if let Some(h) = hwnd.map(util::to_hwnd) {
        if unsafe { IsWindow(Some(h)).as_bool() } {
            if let Some(path) = winlist::process_path(winlist::window_pid(h)) {
                exes.push(path.to_lowercase());
            }
            if aumid.is_none() {
                aumid = winlist::window_aumid(h);
            }
        }
    }
    exes.dedup();
    let items = crate::jumplist::read(exes, aumid);
    let out = items
        .iter()
        .map(|i| JumpOut { title: i.title.clone(), group: i.group.clone() })
        .collect();
    let mut all = s.jump.lock().unwrap();
    // Only the menus opened lately are worth keeping.
    if all.len() > 40 {
        all.clear();
    }
    all.insert(id, items);
    out
}

/// Starts entry number `index` of the list `get_jump` last returned for
/// that app.
#[tauri::command(async)]
pub fn jump_open(id: String, index: usize) {
    let Some(s) = shared() else { return };
    let item = s.jump.lock().unwrap().get(&id).and_then(|items| items.get(index).cloned());
    match item {
        Some(i) => shell::open_with(&i.target, &i.args, &i.dir),
        None => util::log(format!("jump_open: no entry {} for {:?}", index, id)),
    }
}

#[tauri::command(async)]
pub fn shell_action(name: String) {
    shell::action(&name);
}

#[tauri::command(async)]
pub fn set_setting(key: String, value: serde_json::Value) -> serde_json::Value {
    let Some(s) = shared() else { return serde_json::Value::Null };
    {
        let mut st = s.settings.lock().unwrap();
        match (key.as_str(), &value) {
            ("theme", serde_json::Value::String(v)) => st.theme = v.clone(),
            ("taskbar_mode", serde_json::Value::String(v)) => st.taskbar_mode = v.clone(),
            ("show_pinned", serde_json::Value::Bool(v)) => st.show_pinned = *v,
            ("show_stats", serde_json::Value::Bool(v)) => st.show_stats = *v,
            ("show_claude", serde_json::Value::Bool(v)) => st.show_claude = *v,
            ("reserve_space", serde_json::Value::Bool(v)) => st.reserve_space = *v,
            ("live_glass", serde_json::Value::Bool(v)) => st.live_glass = *v,
            ("tray_style", serde_json::Value::String(v)) => st.tray_style = v.clone(),
            ("tray_view", serde_json::Value::String(v)) => st.tray_view = v.clone(),
            // Forget every look-and-feel option: back to the defaults.
            ("ui_reset", _) => st.ui.clear(),
            // Look-and-feel options are stored as given; only simple, small
            // values are accepted.
            (k, v)
                if k.starts_with("ui_")
                    && k.len() <= 40
                    && (v.is_boolean()
                        || v.is_number()
                        || v.as_str().map(|t| t.len() <= 40).unwrap_or(false)) =>
            {
                st.ui.insert(k.to_string(), v.clone());
            }
            ("autostart", serde_json::Value::Bool(v)) => settings::set_autostart(*v),
            _ => util::log(format!("set_setting: ignored {}={}", key, value)),
        }
        settings::save(&st);
    }
    // These two change how the window itself behaves; apply them on its
    // own thread, after the settings lock is released.
    // Applied only now, with the settings lock released: this talks to
    // Explorer, and must not be able to block other threads meanwhile.
    if key == "taskbar_mode" && s.ready.load(Ordering::SeqCst) && !s.cleaned.load(Ordering::SeqCst) {
        let mode = s.settings.lock().unwrap().taskbar_mode.clone();
        taskbar::apply(&mode);
    }
    if key == "ui_glass_quality" || key == "ui_reset" {
        // Capture restarts by itself (see sync_backdrop) at the new pace.
        // Stopping waits for the capture thread, so not on this thread.
        backdrop::set_quality(&s.settings.lock().unwrap().glass_quality());
        std::thread::spawn(backdrop::stop);
    }
    if matches!(
        key.as_str(),
        "reserve_space" | "live_glass" | "ui_dock_scale" | "ui_monitor" | "ui_all_monitors" | "ui_reset"
    ) {
        let s2 = s.clone();
        let _ = s.app.run_on_main_thread(move || {
            layout(&s2);
            relayout_extras(&s2);
            set_capture_exclusion(&s2);
        });
        wake();
    }
    // Settings are changed from the settings window but shown by the dock:
    // tell every window.
    let payload = settings_json(&s);
    let _ = s.app.emit("settings", &payload);
    if key == "theme" {
        if let Some(w) = s.app.get_webview_window("settings") {
            let theme = s.settings.lock().unwrap().theme.clone();
            let _ = w.set_theme(Some(window_theme(&theme)));
        }
    }
    payload
}

/// Windows tints a window's blurred backdrop dark or light to match the
/// window's theme. "Buzlu" is the light glass; the others are dark.
fn window_theme(theme: &str) -> tauri::Theme {
    if theme == "frost" {
        tauri::Theme::Light
    } else {
        tauri::Theme::Dark
    }
}

#[tauri::command(async)]
pub fn get_settings() -> serde_json::Value {
    shared().map(|s| settings_json(&s)).unwrap_or(serde_json::Value::Null)
}

/// Opens the settings window (an ordinary window, unlike the dock), or
/// brings it forward if it is already open. Async because Windows cannot
/// create a window from inside a synchronous command.
#[tauri::command]
pub async fn open_settings(app: AppHandle, window: tauri::WebviewWindow) {
    util::log(format!("settings: asked for from {}", window.label()));
    // The screen of the dock the request came from: the window opens there.
    let from = window.hwnd().map(|h| h.0 as isize).unwrap_or(0);
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.unminimize();
        let _ = w.show();
        show_settings_window(&w, from, false);
        return;
    }
    let theme = shared()
        .map(|s| s.settings.lock().unwrap().theme.clone())
        .unwrap_or_default();
    // The window is transparent with Windows' own acrylic blur behind it,
    // so it matches the dock's glass. The page (settings.html) adds the
    // tint, or paints itself solid for the "Gece" theme.
    let built = tauri::WebviewWindowBuilder::new(
        &app,
        "settings",
        tauri::WebviewUrl::App("settings.html".into()),
    )
    .title("GlassBar Ayarları")
    .transparent(true)
    .effects(
        tauri::window::EffectsBuilder::new()
            .effect(tauri::window::Effect::Acrylic)
            .build(),
    )
    .theme(Some(window_theme(&theme)))
    .inner_size(520.0, 620.0)
    .min_inner_size(420.0, 420.0)
    .maximizable(false)
    .center()
    .build();
    match built {
        Ok(w) => {
            let _ = w.show();
            let _ = w.unminimize();
            show_settings_window(&w, from, true);
        }
        Err(e) => util::log(format!("settings window: {}", e)),
    }
}

/// Makes sure the settings window can be seen: on a screen that exists
/// (the one of the dock that was clicked, when it is new or was left on a
/// screen that is gone), and in front of the other windows.
///
/// The dock never has keyboard focus, so Windows treats this program as
/// being in the background and may open its window behind the others, or
/// on another screen than the one the user is looking at. With several
/// screens that looked like "Settings does nothing".
fn show_settings_window(w: &tauri::WebviewWindow, from: isize, fresh: bool) {
    let Ok(hwnd) = w.hwnd() else { return };
    let hwnd = HWND(hwnd.0);
    unsafe {
        let on_screen = !windows::Win32::Graphics::Gdi::MonitorFromWindow(hwnd, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONULL).is_invalid();
        if fresh || !on_screen {
            let target = if from != 0 {
                windows::Win32::Graphics::Gdi::MonitorFromWindow(HWND(from as _), windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST)
            } else {
                MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
            };
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(target, &mut mi).as_bool() {
                let area = mi.rcWork;
                let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                // First onto that screen (the window's size may change
                // with the screen's scaling), then centred on it.
                let _ = SetWindowPos(hwnd, None, area.left + 40, area.top + 40, 0, 0, flags);
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                let (w_px, h_px) = (r.right - r.left, r.bottom - r.top);
                let x = area.left + ((area.right - area.left - w_px) / 2).max(0);
                let y = area.top + ((area.bottom - area.top - h_px) / 2).max(0);
                let _ = SetWindowPos(hwnd, None, x, y, 0, 0, flags);
            }
        }
        // To the front: above everything for a moment, then an ordinary
        // window again, and with keyboard focus if Windows allows it.
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
        let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
        shell::bring_to_front(hwnd);
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        util::log(format!(
            "settings: shown at ({},{})-({},{}) fresh={} was_on_screen={}",
            r.left, r.top, r.right, r.bottom, fresh, on_screen
        ));
    }
}

// Not on the window's thread (`async`): quitting has to work even when
// that thread is not answering.
#[tauri::command(async)]
pub fn quit(app: AppHandle) {
    util::log("quit: requested from the dock menu");
    quit_now(&app);
}

/// Lets the UI write its own errors to the log file.
#[tauri::command]
pub fn log_js(msg: String) {
    util::log(format!("ui: {}", msg));
}
