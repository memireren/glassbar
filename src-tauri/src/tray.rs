//! Apps running in the background: the ones that would sit behind the
//! taskbar's "show hidden icons" arrow.
//!
//! Hosting real tray icons would mean replacing part of Explorer. Instead
//! this reads the list Windows 11 itself keeps of every program that has
//! ever put an icon in the tray (`HKCU\Control Panel\NotifyIconSettings`,
//! which also stores a picture of each icon) and keeps the entries whose
//! program is running right now.
//!
//! What this cannot do is open an icon's own right-click menu: the details
//! needed for that live inside Explorer. Clicking an entry starts the
//! program again, which for almost every background app brings its window
//! up. For the real menus the dock can briefly show the Windows tray (see
//! `taskbar::peek`).

use std::collections::HashSet;
use std::ffi::c_void;
use std::path::Path;

use base64::Engine;
use serde::Serialize;
use windows::core::{w, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};
use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};

use crate::{icons, util, winlist};

#[derive(Serialize, Clone)]
pub struct TrayApp {
    /// Full path of the program, lower case. Also what `launch_tray` takes.
    pub id: String,
    pub name: String,
    /// The tray icon as a data URL, or the program's own icon.
    pub icon: Option<String>,
    /// True for a real tray icon (from tray_host): clicks can be passed on
    /// to the program. False for an entry from the registry fallback
    /// below, which can only be relaunched.
    pub live: bool,
}

unsafe fn reg_string(key: HKEY, sub: PCWSTR, value: PCWSTR) -> Option<String> {
    let mut size = 0u32;
    if RegGetValueW(key, sub, value, RRF_RT_REG_SZ, None, None, Some(&mut size)) != ERROR_SUCCESS {
        return None;
    }
    let mut buf = vec![0u16; size as usize / 2 + 1];
    let mut size = (buf.len() * 2) as u32;
    let res = RegGetValueW(
        key,
        sub,
        value,
        RRF_RT_REG_SZ,
        None,
        Some(buf.as_mut_ptr() as *mut c_void),
        Some(&mut size),
    );
    (res == ERROR_SUCCESS).then(|| util::from_wide(&buf))
}

unsafe fn reg_binary(key: HKEY, sub: PCWSTR, value: PCWSTR) -> Option<Vec<u8>> {
    let mut size = 0u32;
    if RegGetValueW(key, sub, value, RRF_RT_REG_BINARY, None, None, Some(&mut size)) != ERROR_SUCCESS
        || size == 0
        || size > 4 * 1024 * 1024
    {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let res = RegGetValueW(
        key,
        sub,
        value,
        RRF_RT_REG_BINARY,
        None,
        Some(buf.as_mut_ptr() as *mut c_void),
        Some(&mut size),
    );
    (res == ERROR_SUCCESS).then(|| {
        buf.truncate(size as usize);
        buf
    })
}

/// Windows stores some paths as "{folder id}\rest" (for Program Files and
/// the like). Turns those back into ordinary paths.
unsafe fn expand_known_folder(path: &str) -> String {
    let Some(rest) = path.strip_prefix('{') else { return path.to_string() };
    let Some((id, tail)) = rest.split_once('}') else { return path.to_string() };
    let Ok(guid) = GUID::try_from(id) else { return path.to_string() };
    match SHGetKnownFolderPath(&guid, KNOWN_FOLDER_FLAG(0), None) {
        Ok(p) => {
            let folder = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const c_void));
            format!("{}{}", folder, tail)
        }
        Err(_) => path.to_string(),
    }
}

/// Full paths (lower case) of every running program we are allowed to see.
unsafe fn running_programs() -> HashSet<String> {
    let mut set = HashSet::new();
    let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return set };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if Process32FirstW(snap, &mut entry).is_ok() {
        loop {
            if let Some(path) = winlist::process_path(entry.th32ProcessID) {
                set.insert(path.to_lowercase());
            }
            if Process32NextW(snap, &mut entry).is_err() {
                break;
            }
        }
    }
    let _ = CloseHandle(snap);
    set
}

/// Background apps: programs with a tray icon that are running now and are
/// not in `shown` (the apps the dock already displays, by lower-case path).
pub fn list(shown: &HashSet<String>) -> Vec<TrayApp> {
    let mut apps: Vec<TrayApp> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    unsafe {
        // Needed for the fallback icon; harmless if already initialised.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let mut root = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\NotifyIconSettings"),
            None,
            KEY_READ,
            &mut root,
        ) != ERROR_SUCCESS
        {
            util::log("tray: Windows keeps no tray icon list on this system");
            return apps;
        }
        let running = running_programs();
        let own = std::env::current_exe()
            .map(|p| p.to_string_lossy().to_lowercase())
            .unwrap_or_default();

        let mut index = 0u32;
        loop {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            let res = RegEnumKeyExW(
                root,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            );
            if res != ERROR_SUCCESS {
                break;
            }
            index += 1;
            let sub = PCWSTR(name.as_ptr());

            let Some(raw_path) = reg_string(root, sub, w!("ExecutablePath")) else { continue };
            let path = expand_known_folder(&raw_path);
            let id = path.to_lowercase();
            let file = Path::new(&path)
                .file_name()
                .map(|f| f.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            // Explorer's own entries are Windows' system icons (volume,
            // network...), which the dock covers with its own buttons.
            if file == "explorer.exe" || id == own || !running.contains(&id) {
                continue;
            }
            if shown.contains(&id) || !seen.insert(id.clone()) {
                continue;
            }

            let tooltip = reg_string(root, sub, w!("InitialTooltip"))
                .map(|t| t.lines().next().unwrap_or("").trim().to_string())
                .filter(|t| !t.is_empty());
            let stem = Path::new(&path)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();

            // The saved snapshot of the tray icon is a PNG.
            let icon = reg_binary(root, sub, w!("IconSnapshot"))
                .filter(|b| b.starts_with(&[0x89, b'P', b'N', b'G']))
                .map(|b| {
                    format!(
                        "data:image/png;base64,{}",
                        base64::engine::general_purpose::STANDARD.encode(b)
                    )
                })
                .or_else(|| icons::png_data_url(&path, 32));

            apps.push(TrayApp {
                id,
                name: tooltip.unwrap_or(stem),
                icon,
                live: false,
            });
        }
        let _ = RegCloseKey(root);
    }
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}
