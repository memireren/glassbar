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
    /// What the "hidden icons" arrow opens: "windows" (Windows' own
    /// flyout, with working clicks and menus), "list" or "grid" (the
    /// dock's own list of background apps).
    pub tray_mode: String,
    /// How the dock's hidden-icons list looks: "list" (icon and name) or
    /// "grid" (icons only, like the Windows tray).
    pub tray_view: String,
    /// Look-and-feel options that mostly concern the UI (accent colour,
    /// dock size, which buttons to show...). Keys start with "ui_"; see
    /// `DEFAULT_UI` in ui/options.js for the full list and defaults.
    pub ui: serde_json::Map<String, serde_json::Value>,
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
            tray_mode: "windows".into(),
            tray_view: "list".into(),
            ui: serde_json::Map::new(),
        }
    }
}

impl Settings {
    /// Dock size as a multiplier of the normal 44 px height.
    pub fn dock_scale(&self) -> f64 {
        self.ui
            .get("ui_dock_scale")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0)
            .clamp(0.8, 1.5)
    }

    /// Which monitor the dock sits on: 0 = the primary one, then the
    /// others from left to right.
    pub fn monitor_index(&self) -> usize {
        self.ui
            .get("ui_monitor")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            .min(7) as usize
    }

    /// Also show a dock (without app icons) on every other monitor.
    pub fn all_monitors(&self) -> bool {
        self.ui
            .get("ui_all_monitors")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    pub fn glass_quality(&self) -> String {
        self.ui
            .get("ui_glass_quality")
            .and_then(|v| v.as_str())
            .unwrap_or("balanced")
            .to_string()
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
    // Write to a temporary file and rename it over the real one, so a
    // crash in the middle can never leave a half-written settings file.
    if let Ok(txt) = serde_json::to_string_pretty(s) {
        let tmp = path().with_extension("json.tmp");
        if std::fs::write(&tmp, txt).is_ok() {
            let _ = std::fs::rename(&tmp, path());
        }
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
