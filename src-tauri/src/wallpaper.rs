//! The glass effect's backdrop.
//!
//! The dock sits in a strip of the screen that it reserves for itself, so
//! what is behind it is almost always the desktop wallpaper. Instead of
//! capturing the screen every frame, this takes the part of the wallpaper
//! that lies behind the dock window, blurs it once, and hands it to the UI.
//! It is redone only when the wallpaper or the screen size changes.

use std::ffi::c_void;
use std::io::Cursor;
use std::time::UNIX_EPOCH;

use base64::Engine;
use image::imageops::FilterType;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Gdi::{GetSysColor, COLOR_DESKTOP};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

use crate::util;

fn desktop_reg(value: PCWSTR) -> String {
    let mut buf = [0u16; 64];
    let mut size = (buf.len() * 2) as u32;
    unsafe {
        let res = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\Desktop"),
            value,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut size),
        );
        if res == ERROR_SUCCESS {
            util::from_wide(&buf)
        } else {
            String::new()
        }
    }
}

/// (wallpaper path, its modification time, fit style). Changes when the
/// user picks a new wallpaper or a slideshow advances.
pub fn signature() -> (String, u64, String) {
    let mut buf = [0u16; 1024];
    let path = unsafe {
        if SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            util::from_wide(&buf)
        } else {
            String::new()
        }
    };
    let mtime = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (path, mtime, desktop_reg(w!("WallpaperStyle")))
}

/// The plain desktop colour, used when there is no picture wallpaper.
pub fn desktop_color() -> String {
    let c = unsafe { GetSysColor(COLOR_DESKTOP) }; // 0x00BBGGRR
    format!("#{:02x}{:02x}{:02x}", c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff)
}

/// Renders the bottom `band_h` pixels of the screen's wallpaper, blurred,
/// as a PNG data URL. `screen_w`/`screen_h`/`band_h` are physical pixels.
pub fn render(path: &str, style: &str, screen_w: u32, screen_h: u32, band_h: u32) -> Option<String> {
    if path.is_empty() || screen_w == 0 || screen_h == 0 || band_h == 0 {
        return None;
    }
    let img = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let (iw, ih) = (img.width() as f64, img.height() as f64);
    let (sw, sh, bh) = (screen_w as f64, screen_h as f64, (band_h.min(screen_h)) as f64);

    // Which part of the image ends up behind the band on screen.
    let (x, y, cw, ch) = if style == "2" {
        // Stretch: the whole image maps to the whole screen.
        (0.0, ih * (sh - bh) / sh, iw, ih * bh / sh)
    } else {
        // Fill (the Windows default): scale to cover, centred.
        let scale = (sw / iw).max(sh / ih);
        let (vis_w, vis_h) = (sw / scale, sh / scale);
        let (x0, y0) = ((iw - vis_w) / 2.0, (ih - vis_h) / 2.0);
        (x0, y0 + (sh - bh) / scale, vis_w, bh / scale)
    };
    let x = x.clamp(0.0, iw - 1.0) as u32;
    let y = y.clamp(0.0, ih - 1.0) as u32;
    let cw = (cw as u32).clamp(1, img.width() - x);
    let ch = (ch as u32).clamp(1, img.height() - y);

    // A small image is enough: it is blurred and only ever shown soft.
    let out_w = 640u32;
    let out_h = ((out_w as f64) * bh / sw).round().max(8.0) as u32;
    let small = img
        .crop_imm(x, y, cw, ch)
        .resize_exact(out_w, out_h, FilterType::Triangle)
        .to_rgb8();
    let mut px = small.into_raw();
    let (w, h) = (out_w as usize, out_h as usize);

    // Three box blurs approximate a Gaussian blur.
    for _ in 0..3 {
        box_blur(&mut px, w, h, 7);
    }
    saturate(&mut px, 1.3);

    let img = image::RgbImage::from_raw(out_w, out_h, px)?;
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(out)
    ))
}

/// One box blur pass over an RGB buffer; edge pixels repeat outward so the
/// borders do not darken.
fn box_blur(buf: &mut [u8], w: usize, h: usize, r: usize) {
    if w == 0 || h == 0 {
        return;
    }
    let win = (2 * r + 1) as u32;
    let mut tmp = vec![0u8; buf.len()];

    // Horizontal: buf -> tmp
    for y in 0..h {
        for c in 0..3 {
            let at = |x: usize| buf[(y * w + x) * 3 + c] as u32;
            let mut sum = at(0) * (r as u32 + 1);
            for i in 1..=r {
                sum += at(i.min(w - 1));
            }
            for x in 0..w {
                tmp[(y * w + x) * 3 + c] = (sum / win) as u8;
                sum = sum + at((x + r + 1).min(w - 1)) - at(x.saturating_sub(r));
            }
        }
    }
    // Vertical: tmp -> buf
    for x in 0..w {
        for c in 0..3 {
            let at = |y: usize| tmp[(y * w + x) * 3 + c] as u32;
            let mut sum = at(0) * (r as u32 + 1);
            for i in 1..=r {
                sum += at(i.min(h - 1));
            }
            for y in 0..h {
                buf[(y * w + x) * 3 + c] = (sum / win) as u8;
                sum = sum + at((y + r + 1).min(h - 1)) - at(y.saturating_sub(r));
            }
        }
    }
}

/// Pushes colours away from grey so the glass looks lively, not washed out.
fn saturate(buf: &mut [u8], amount: f32) {
    for p in buf.chunks_exact_mut(3) {
        let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
        let l = 0.299 * r + 0.587 * g + 0.114 * b;
        p[0] = (l + (r - l) * amount).clamp(0.0, 255.0) as u8;
        p[1] = (l + (g - l) * amount).clamp(0.0, 255.0) as u8;
        p[2] = (l + (b - l) * amount).clamp(0.0, 255.0) as u8;
    }
}
