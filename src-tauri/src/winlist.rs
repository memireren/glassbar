//! Which apps the dock shows: pinned shortcuts plus every open window,
//! grouped by app and kept in a stable order.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;
use windows::core::{BOOL, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, IsZoomed, GA_ROOTOWNER, GWL_EXSTYLE, GWL_STYLE, GW_OWNER, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

use crate::{icons, util};

/// System.AppUserModel.ID: how Windows identifies a Store app's window.
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

#[derive(Serialize, Clone)]
pub struct WinEntry {
    pub hwnd: i64,
    pub title: String,
    pub active: bool,
    pub minimized: bool,
    /// The window is asking for attention (its taskbar button would flash).
    pub flash: bool,
    /// The program put a badge on its taskbar icon; `overlay` is its picture.
    pub badge: bool,
    pub overlay: Option<String>,
    /// An unread count at the start of the title, as in "(3) WhatsApp".
    pub count: u32,
}

/// The number in a title that starts with "(3)" or "(99+)", else 0.
fn title_count(title: &str) -> u32 {
    let Some(rest) = title.trim_start().strip_prefix('(') else { return 0 };
    let Some(end) = rest.find(')') else { return 0 };
    let inner = rest[..end].trim_end_matches('+');
    if inner.is_empty() || inner.len() > 4 || !inner.bytes().all(|b| b.is_ascii_digit()) {
        return 0;
    }
    inner.parse().unwrap_or(0)
}

#[derive(Serialize, Clone)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub pinned: bool,
    /// Key for the `get_icon` command.
    pub icon: String,
    pub windows: Vec<WinEntry>,
}

/// What we know about the app that owns a window.
#[derive(Clone)]
struct Ident {
    id: String,
    name: String,
    /// What to open for "new window": an .exe path or a shell:AppsFolder id.
    launch: String,
    icon_src: String,
}

struct Pinned {
    lnk: String,
    ident: Ident,
}

pub struct Built {
    pub apps: Vec<AppEntry>,
    /// app id -> what `launch` should open
    pub launch: HashMap<String, String>,
    /// (icon key, shell path to read the icon from)
    pub icon_sources: Vec<(String, String)>,
    /// The listed window that has focus (0 = none), or `prev_active` while
    /// the dock itself has focus.
    pub active: isize,
}

pub struct Tracker {
    own_pid: u32,
    ident: HashMap<isize, Ident>,
    win_seq: HashMap<isize, u64>,
    next_seq: u64,
    app_order: Vec<String>,
    pinned: Vec<Pinned>,
    pinned_sig: Vec<(PathBuf, Option<SystemTime>)>,
}

// ---------------------------------------------------------------- windows

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<HWND>);
    list.push(hwnd);
    BOOL(1)
}

fn top_windows() -> Vec<HWND> {
    let mut list: Vec<HWND> = Vec::with_capacity(256);
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

pub fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn window_title(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Cloaked windows exist but are not shown: other virtual desktops,
/// suspended Store apps and so on.
pub fn is_cloaked(h: HWND) -> bool {
    let mut v: u32 = 0;
    unsafe {
        DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut v as *mut _ as *mut c_void, 4).is_ok()
            && v != 0
    }
}

fn window_pid(h: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
    }
    pid
}

/// The same test the Windows taskbar applies: a visible, titled, unowned
/// top-level window that is not a tool window.
fn is_app_window(h: HWND, own_pid: u32) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() {
            return false;
        }
        // Our own windows first: asking a window for its title sends it a
        // message, and for our own window that would make this thread wait
        // on the UI thread.
        if window_pid(h) == own_pid {
            return false;
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let app_window = ex & WS_EX_APPWINDOW.0 != 0;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        if !app_window {
            if ex & WS_EX_NOACTIVATE.0 != 0 {
                return false;
            }
            let owned = GetWindow(h, GW_OWNER)
                .map(|o| !o.0.is_null())
                .unwrap_or(false);
            if owned {
                return false;
            }
        }
        if GetWindowTextLengthW(h) == 0 || is_cloaked(h) {
            return false;
        }
        if matches!(
            class_name(h).as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
                | "XamlExplorerHostIslandWindow"
                | "TopLevelWindowForOverflowXamlIsland"
                | "NotifyIconOverflowWindow"
        ) {
            return false;
        }
        true
    }
}

pub fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        res.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn window_aumid(h: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
        let value = store.GetValue(&PKEY_APP_USER_MODEL_ID).ok()?;
        let p = PropVariantToStringAlloc(&value).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s.filter(|s| !s.is_empty())
    }
}

/// The app id of a packaged (Store / MSIX) program, e.g. Windows Terminal
/// or the new Notepad. None for ordinary programs.
fn process_aumid(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let res = GetApplicationUserModelId(handle, &mut len, Some(PWSTR(buf.as_mut_ptr())));
        let _ = CloseHandle(handle);
        if res.0 != 0 {
            return None; // not packaged (or not readable)
        }
        Some(util::from_wide(&buf)).filter(|s| !s.is_empty())
    }
}

fn packaged_ident(aumid: &str, fallback_name: String) -> Ident {
    let shell_path = format!("shell:AppsFolder\\{}", aumid);
    Ident {
        id: format!("aumid:{}", aumid.to_lowercase()),
        name: icons::display_name(&shell_path).unwrap_or(fallback_name),
        launch: shell_path.clone(),
        icon_src: shell_path,
    }
}

/// Works out which app a window belongs to. The second value is false
/// when the answer is only a stopgap and should be asked again later.
fn identify(h: HWND) -> (Ident, bool) {
    // Store apps all live in ApplicationFrameHost.exe, so the process path
    // says nothing. Their window carries the real app id instead, though
    // not always from the first moment the window exists.
    let framed = class_name(h) == "ApplicationFrameWindow";
    if framed {
        if let Some(aumid) = window_aumid(h) {
            return (packaged_ident(&aumid, window_title(h)), true);
        }
    }
    let pid = window_pid(h);
    // Packaged desktop apps are identified by app id too, so that they
    // match their pinned shortcut (which has no file path to compare).
    if !framed {
        if let Some(aumid) = process_aumid(pid) {
            return (packaged_ident(&aumid, window_title(h)), true);
        }
    }
    let ident = match process_path(pid) {
        Some(path) => Ident {
            id: path.to_lowercase(),
            name: Path::new(&path)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            launch: path.clone(),
            icon_src: path,
        },
        None => Ident {
            id: format!("pid:{}", pid),
            name: window_title(h),
            launch: String::new(),
            icon_src: String::new(),
        },
    };
    (ident, !framed)
}

/// True when the focused window covers the whole of the given monitor (a game,
/// a fullscreen video): the dock should step aside.
pub fn fullscreen_on(own: HWND, monitor: isize) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || fg == own {
            return false;
        }
        if matches!(
            class_name(fg).as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Windows.UI.Core.CoreWindow"
                | "XamlExplorerHostIslandWindow"
                | "MultitaskingViewFrame"
                | "ForegroundStaging"
        ) {
            return false;
        }
        // A maximised window with a title bar also covers the monitor when
        // no space is reserved for the dock, but it is not fullscreen: the
        // dock must stay.
        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        if IsZoomed(fg).as_bool() && style & WS_CAPTION.0 == WS_CAPTION.0 {
            return false;
        }
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        if mon.0 as isize != monitor {
            return false;
        }
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(fg, &mut r).is_err() {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

// ----------------------------------------------------------------- pinned

fn pinned_dir() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("APPDATA")?)
            .join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar"),
    )
}

/// The taskbar's pinned shortcuts, oldest first (the real order is kept in
/// an undocumented registry blob; creation time is a close stand-in).
fn pinned_files() -> Vec<(PathBuf, Option<SystemTime>)> {
    let Some(dir) = pinned_dir() else { return Vec::new() };
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<(PathBuf, Option<SystemTime>)> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .map(|x| x.to_string_lossy().eq_ignore_ascii_case("lnk"))
                .unwrap_or(false)
        })
        .map(|p| {
            let created = std::fs::metadata(&p).and_then(|m| m.created()).ok();
            (p, created)
        })
        .collect();
    files.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    files
}

fn expand_env(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let src = util::wide(s);
    let mut buf = [0u16; 1024];
    let n = unsafe { ExpandEnvironmentStringsW(PCWSTR(src.as_ptr()), Some(&mut buf)) };
    if n == 0 || n as usize > buf.len() {
        s.to_string()
    } else {
        util::from_wide(&buf)
    }
}

/// Where a .lnk shortcut points. Needs COM on the calling thread.
fn resolve_lnk(path: &Path) -> Option<String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = windows::core::Interface::cast(&link).ok()?;
        let wpath = util::wide(&path.to_string_lossy());
        file.Load(PCWSTR(wpath.as_ptr()), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let target = expand_env(&util::from_wide(&buf));
        if target.is_empty() {
            None
        } else {
            Some(target)
        }
    }
}

/// The app id stored in a shortcut, if it has one. Packaged apps pinned to
/// the taskbar are shortcuts with an app id and no file target.
fn lnk_aumid(path: &Path) -> Option<String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = windows::core::Interface::cast(&link).ok()?;
        let wpath = util::wide(&path.to_string_lossy());
        file.Load(PCWSTR(wpath.as_ptr()), STGM_READ).ok()?;
        let store: IPropertyStore = windows::core::Interface::cast(&link).ok()?;
        let value = store.GetValue(&PKEY_APP_USER_MODEL_ID).ok()?;
        let p = PropVariantToStringAlloc(&value).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s.filter(|s| !s.is_empty())
    }
}

fn read_pinned(files: &[(PathBuf, Option<SystemTime>)]) -> Vec<Pinned> {
    files
        .iter()
        .map(|(path, _)| {
            let lnk = path.to_string_lossy().into_owned();
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mut target = resolve_lnk(path);
            // File Explorer's pin has no file target; match it to explorer.exe
            // so its windows group under the pin.
            if target.is_none() && stem.eq_ignore_ascii_case("File Explorer") {
                if let Some(windir) = std::env::var_os("WINDIR") {
                    target = Some(
                        PathBuf::from(windir)
                            .join("explorer.exe")
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
            // No file target: a packaged app, known by its app id.
            let aumid = if target.is_none() { lnk_aumid(path) } else { None };
            let id = match (&target, &aumid) {
                (Some(t), _) => t.to_lowercase(),
                (None, Some(a)) => format!("aumid:{}", a.to_lowercase()),
                (None, None) => format!("lnk:{}", lnk.to_lowercase()),
            };
            // The icon of the target has no shortcut arrow on it; fall back
            // to the shortcut's own icon when there is no target file.
            let icon_src = match (&target, &aumid) {
                (Some(t), _) if Path::new(t).is_file() => t.clone(),
                (None, Some(a)) => format!("shell:AppsFolder\\{}", a),
                _ => lnk.clone(),
            };
            Pinned {
                ident: Ident {
                    id,
                    name: icons::display_name(&lnk).unwrap_or(stem),
                    // Opening the shortcut itself keeps its arguments.
                    launch: lnk.clone(),
                    icon_src,
                },
                lnk,
            }
        })
        .collect()
}

// ---------------------------------------------------------------- tracker

impl Tracker {
    pub fn new(own_pid: u32) -> Self {
        Tracker {
            own_pid,
            ident: HashMap::new(),
            win_seq: HashMap::new(),
            next_seq: 0,
            app_order: Vec::new(),
            pinned: Vec::new(),
            pinned_sig: vec![(PathBuf::from("?"), None)], // forces the first read
        }
    }

    /// Re-reads the pinned shortcuts if the folder changed.
    pub fn refresh_pinned(&mut self) {
        let files = pinned_files();
        if files != self.pinned_sig {
            self.pinned = read_pinned(&files);
            self.pinned_sig = files;
            util::log(format!(
                "pinned: {} shortcut(s): {}",
                self.pinned.len(),
                self.pinned
                    .iter()
                    .map(|p| p.lnk.rsplit('\\').next().unwrap_or("").to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }

    pub fn build(&mut self, own: HWND, prev_active: isize) -> Built {
        let hwnds: Vec<HWND> = top_windows()
            .into_iter()
            .filter(|h| is_app_window(*h, self.own_pid))
            .collect();
        let live: HashSet<isize> = hwnds.iter().map(|h| h.0 as isize).collect();
        self.ident.retain(|k, _| live.contains(k));
        self.win_seq.retain(|k, _| live.contains(k));
        for h in &hwnds {
            let key = h.0 as isize;
            if !self.win_seq.contains_key(&key) {
                self.win_seq.insert(key, self.next_seq);
                self.next_seq += 1;
            }
        }

        // Which listed window has focus. A dialog counts as its owner.
        let active: isize = unsafe {
            let fg = GetForegroundWindow();
            if fg == own {
                prev_active
            } else if fg.0.is_null() {
                0
            } else if live.contains(&(fg.0 as isize)) {
                fg.0 as isize
            } else {
                let root = GetAncestor(fg, GA_ROOTOWNER).0 as isize;
                if live.contains(&root) {
                    root
                } else {
                    0
                }
            }
        };

        let mut apps: Vec<AppEntry> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut launch: HashMap<String, String> = HashMap::new();
        let mut icon_sources: Vec<(String, String)> = Vec::new();

        let mut add_app = |ident: &Ident,
                           pinned: bool,
                           apps: &mut Vec<AppEntry>,
                           index: &mut HashMap<String, usize>|
         -> usize {
            if let Some(&i) = index.get(&ident.id) {
                return i;
            }
            let icon_key = ident.icon_src.to_lowercase();
            icon_sources.push((icon_key.clone(), ident.icon_src.clone()));
            launch.insert(ident.id.clone(), ident.launch.clone());
            apps.push(AppEntry {
                id: ident.id.clone(),
                name: ident.name.clone(),
                pinned,
                icon: icon_key,
                windows: Vec::new(),
            });
            index.insert(ident.id.clone(), apps.len() - 1);
            apps.len() - 1
        };

        for p in &self.pinned {
            add_app(&p.ident, true, &mut apps, &mut index);
        }
        let pinned_count = apps.len();

        // Windows in the order they first appeared, so icons do not shuffle
        // around when focus changes.
        let mut ordered: Vec<HWND> = hwnds.clone();
        ordered.sort_by_key(|h| self.win_seq.get(&(h.0 as isize)).copied().unwrap_or(u64::MAX));
        for h in ordered {
            let key = h.0 as isize;
            let ident = match self.ident.get(&key) {
                Some(known) => known.clone(),
                None => {
                    let (ident, stable) = identify(h);
                    if stable {
                        self.ident.insert(key, ident.clone());
                    }
                    ident
                }
            };
            let i = add_app(&ident, false, &mut apps, &mut index);
            if !apps[i].pinned && !self.app_order.contains(&ident.id) {
                self.app_order.push(ident.id.clone());
            }
            let title = window_title(h);
            let (flash, badge, overlay) = crate::tray_host::attention(key, key == active);
            apps[i].windows.push(WinEntry {
                hwnd: key as i64,
                count: title_count(&title),
                title,
                active: key == active,
                minimized: unsafe { IsIconic(h).as_bool() },
                flash,
                badge,
                overlay,
            });
        }

        // Unpinned apps keep the order in which they were first opened.
        self.app_order.retain(|id| {
            index
                .get(id)
                .map(|&i| !apps[i].pinned)
                .unwrap_or(false)
        });
        let order = &self.app_order;
        apps[pinned_count..].sort_by_key(|a| {
            order
                .iter()
                .position(|id| *id == a.id)
                .unwrap_or(usize::MAX)
        });

        Built {
            apps,
            launch,
            icon_sources,
            active,
        }
    }
}
