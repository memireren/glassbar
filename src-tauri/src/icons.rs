//! App icons and display names, taken from the Windows shell.
//!
//! `IShellItemImageFactory` works for .exe files, .lnk shortcuts and Store
//! apps (`shell:AppsFolder\<id>`) alike, so one code path covers them all.

use std::ffi::c_void;
use std::io::Cursor;

use base64::Engine;
use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx};
use windows::Win32::UI::Shell::{
    IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY,
    SIIGBF_ICONONLY,
};

use crate::util;

/// Returns the icon of `source` as a `data:image/png;base64,...` URL.
/// Must run on a thread that has initialised COM.
pub fn png_data_url(source: &str, size: i32) -> Option<String> {
    if source.is_empty() {
        return None;
    }
    let (w, h, rgba) = unsafe { icon_rgba(source, size)? };
    let img = image::RgbaImage::from_raw(w, h, rgba)?;
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(out)
    ))
}

unsafe fn icon_rgba(source: &str, size: i32) -> Option<(u32, u32, Vec<u8>)> {
    let path = util::wide(source);
    let factory: IShellItemImageFactory =
        SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None::<&IBindCtx>).ok()?;
    let hbmp = factory
        .GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY)
        .ok()?;

    // The shell may hand back a different size than requested.
    let mut bm = BITMAP::default();
    GetObjectW(
        hbmp.into(),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut c_void),
    );
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if w <= 0 || h <= 0 || w > 1024 || h > 1024 {
        let _ = DeleteObject(hbmp.into());
        return None;
    }

    let mut bi = BITMAPINFO::default();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h, // negative = top-down rows
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let hdc = CreateCompatibleDC(None);
    let lines = GetDIBits(
        hdc,
        hbmp,
        0,
        h as u32,
        Some(buf.as_mut_ptr() as *mut c_void),
        &mut bi,
        DIB_RGB_COLORS,
    );
    let _ = DeleteDC(hdc);
    let _ = DeleteObject(hbmp.into());
    if lines == 0 {
        return None;
    }

    // Pixels arrive as premultiplied BGRA. Icons without an alpha channel
    // come back with alpha 0 everywhere: treat those as fully opaque.
    let has_alpha = buf.chunks_exact(4).any(|p| p[3] != 0);
    for p in buf.chunks_exact_mut(4) {
        let (b, g, r, a) = (p[0], p[1], p[2], p[3]);
        if !has_alpha {
            p[0] = r;
            p[1] = g;
            p[2] = b;
            p[3] = 255;
        } else if a == 0 {
            p.copy_from_slice(&[0, 0, 0, 0]);
        } else {
            let un = |c: u8| ((c as u32 * 255) / a as u32).min(255) as u8;
            p[0] = un(r);
            p[1] = un(g);
            p[2] = un(b);
            p[3] = a;
        }
    }
    Some((w as u32, h as u32, buf))
}

/// The name Explorer shows for a file ("Dosya Gezgini", "Google Chrome").
/// Must run on a thread that has initialised COM.
pub fn display_name(source: &str) -> Option<String> {
    unsafe {
        let path = util::wide(source);
        let item: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None::<&IBindCtx>).ok()?;
        let p = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let name = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        name.filter(|n| !n.is_empty())
    }
}
