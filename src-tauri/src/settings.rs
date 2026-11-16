//! User settings (a JSON file) and the "start with Windows" registry value.

use std::ffi::c_void;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
};

use crate::util;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    /// "glass" | "frost" | "midnight"
    pub theme: String,
    /// "hide" | "autohide"
    pub taskbar_mode: String,
    pub show_pinned: bool,
    pub show_stats: bool,
    pub show_claude: bool,
    /// Keep a strip at the bottom of the screen free, so maximised windows
    /// end exactly at the dock's top edge. Off: windows use the whole
    /// screen and the dock floats over them.
    pub reserve_space: bool,
    /// Show what is really behind the dock (captured live) instead of only
    /// the wallpaper.
    pub live_glass: bool,
    /// "Start with Windows" has been switched on once. It is on by
    /// default, but only applied a single time so that turning it off in
    /// the menu sticks.
    pub autostart_set: bool,
    /// How the background-apps list looks: "list" (icon and name) or
    /// "grid" (icons only, like the Windows tray).
    pub tray_style: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: "glass".into(),
            taskbar_mode: "hide".into(),
            show_pinned: true,
            show_stats: true,
            show_claude: true,
            reserve_space: true,
            live_glass: true,
            autostart_set: false,
            tray_style: "list".into(),
        }
    }
}

fn path() -> PathBuf {
    util::data_dir().join("settings.json")
}

pub fn load() -> Settings {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save(s: &Settings) {
    if let Ok(txt) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(path(), txt);
    }
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
/// The uninstaller deletes this same value name (see windows/hooks.nsh).
const RUN_VALUE: PCWSTR = w!("GlassBar");

pub fn autostart_enabled() -> bool {
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_VALUE,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        ) == ERROR_SUCCESS
    }
}

pub fn set_autostart(on: bool) {
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let data = util::wide(&format!("\"{}\"", exe.display()));
            let res = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_VALUE,
                REG_SZ.0,
                Some(data.as_ptr() as *const c_void),
                (data.len() * 2) as u32,
            );
            util::log(format!("autostart on -> {:?}", res));
        } else {
            let res = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE);
            util::log(format!("autostart off -> {:?}", res));
        }
    }
}
