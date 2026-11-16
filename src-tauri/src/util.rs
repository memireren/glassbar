//! Small helpers shared by every module: paths, logging, string conversion.

use std::ffi::c_void;
use std::io::Write;
use std::path::PathBuf;

use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};

/// Must match `identifier` in tauri.conf.json: the uninstaller's
/// "delete app data" option removes exactly this folder.
pub const APP_ID: &str = "com.glassbar.dock";

/// %APPDATA%\com.glassbar.dock (settings, saved taskbar state, log).
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join(APP_ID);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn log_path() -> PathBuf {
    data_dir().join("glassbar.log")
}

/// Starts a fresh log once the old one grows past 512 KB.
pub fn rotate_log() {
    if let Ok(meta) = std::fs::metadata(log_path()) {
        if meta.len() > 512 * 1024 {
            let _ = std::fs::remove_file(log_path());
        }
    }
}

pub fn log(msg: impl AsRef<str>) {
    let t = unsafe { GetLocalTime() };
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
    {
        let _ = writeln!(
            f,
            "[{:04}-{:02}-{:02} {:02}:{:02}:{:02}] {}",
            t.wYear,
            t.wMonth,
            t.wDay,
            t.wHour,
            t.wMinute,
            t.wSecond,
            msg.as_ref()
        );
    }
}

/// Local time minus UTC, in seconds (10800 for UTC+3).
pub fn local_offset_secs() -> i64 {
    let secs = |t: SYSTEMTIME| {
        crate::claude::civil_to_secs(
            t.wYear as i64,
            t.wMonth as i64,
            t.wDay as i64,
            t.wHour as i64,
            t.wMinute as i64,
            t.wSecond as i64,
        )
    };
    let diff = unsafe { secs(GetLocalTime()) - secs(GetSystemTime()) };
    // The two clocks are read a moment apart, and every real time zone is
    // a multiple of 15 minutes from UTC: round to that.
    ((diff as f64 / 900.0).round() as i64) * 900
}

/// UTF-16, NUL-terminated copy of `s` for Win32 calls.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Reads a NUL-terminated UTF-16 buffer.
pub fn from_wide(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

pub fn to_hwnd(v: i64) -> HWND {
    HWND(v as isize as *mut c_void)
}
