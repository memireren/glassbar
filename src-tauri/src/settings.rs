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
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: "glass".into(),
            taskbar_mode: "hide".into(),
            show_pinned: true,
            show_stats: true,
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
