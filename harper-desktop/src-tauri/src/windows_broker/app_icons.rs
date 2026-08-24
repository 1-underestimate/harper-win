//! Extracts application icons as PNG bytes using GDI.
//!
//! macOS has `sips` to do the pixel-format conversion; Windows has no shell-out equivalent, so this
//! walks the raw GDI path: pull the icon's color bitmap, read it into a top-down 32bpp DIB, and hand
//! the bytes to the `image` crate for PNG encoding.

use std::ffi::c_void;
use std::io::Cursor;
use std::mem::size_of;
use std::path::Path;

use image::{ImageFormat, RgbaImage};
use tracing::error;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, HDC, ReleaseDC,
};
use windows::Win32::UI::Shell::ExtractIconExW;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::HSTRING;

/// Reads the large icon associated with an executable and encodes it as PNG bytes.
pub fn icon_png(executable_path: &Path) -> Result<Vec<u8>, String> {
    let mut hicon = HICON::default();
    // Index 0 is the file's primary/large icon -- the only one the settings page's app list needs.
    let extracted = unsafe {
        ExtractIconExW(
            &HSTRING::from(executable_path),
            0,
            Some(&mut hicon),
            None,
            1,
        )
    };

    if extracted == 0 || hicon.is_invalid() {
        return Err(format!("No icon found for {}.", executable_path.display()));
    }

    // Everything acquired from here on must be freed on every return path, `?` included -- this
    // runs once per installed app on the settings page, so a leaked handle here leaks per icon.
    let mut handles = IconHandles {
        icon: Some(hicon),
        ..Default::default()
    };

    let mut icon_info = ICONINFO::default();
    unsafe { GetIconInfo(hicon, &mut icon_info) }.map_err(|error| {
        format!(
            "Failed to read icon info for {}: {error}",
            executable_path.display()
        )
    })?;
    handles.mask = Some(icon_info.hbmMask);
    handles.color = Some(icon_info.hbmColor);

    let mut bitmap = BITMAP::default();
    let bitmap_bytes = unsafe {
        GetObjectW(
            icon_info.hbmColor.into(),
            size_of::<BITMAP>() as i32,
            Some(&mut bitmap as *mut BITMAP as *mut c_void),
        )
    };

    if bitmap_bytes == 0 {
        return Err(format!(
            "Failed to read icon bitmap for {}.",
            executable_path.display()
        ));
    }

    let (width, height) = (bitmap.bmWidth, bitmap.bmHeight);

    if width <= 0 || height <= 0 {
        return Err(format!(
            "Icon for {} has invalid dimensions.",
            executable_path.display()
        ));
    }

    let (width, height) = (width as u32, height as u32);
    let mut bitmap_info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negative height asks GDI for a top-down DIB, so row 0 in the buffer is the top row
            // instead of the bottom -- `image::RgbaImage` expects rows in that same top-down order.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let dc = unsafe { GetDC(None) };

    if dc.is_invalid() {
        return Err(format!(
            "Failed to get a device context to read the icon for {}.",
            executable_path.display()
        ));
    }

    handles.dc = Some(dc);

    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    let scanlines = unsafe {
        GetDIBits(
            dc,
            icon_info.hbmColor,
            0,
            height,
            Some(pixels.as_mut_ptr() as *mut c_void),
            &mut bitmap_info,
            DIB_RGB_COLORS,
        )
    };

    if scanlines <= 0 {
        return Err(format!(
            "Failed to read icon pixels for {}.",
            executable_path.display()
        ));
    }

    bgra_to_rgba(&mut pixels);

    if !has_any_alpha(&pixels) {
        // ponytail: treating a missing alpha channel as fully opaque instead of deriving one from
        // the AND mask. Modern (Vista+) app icons are 32bpp with real alpha, so this only affects
        // ancient 1bpp-mask icons, and "opaque square" is a harmless fallback for a settings list.
        // Upgrade path if that ever shows up: read `icon_info.hbmMask` the same way as the color
        // bitmap (1bpp, set bit = transparent) and use it to fill the alpha byte per pixel.
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
    }

    let image = RgbaImage::from_raw(width, height, pixels).ok_or_else(|| {
        format!(
            "Icon pixel buffer did not match its dimensions for {}.",
            executable_path.display()
        )
    })?;
    let mut png_bytes = Vec::new();

    image
        .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .map_err(|error| {
            format!(
                "Failed to encode icon as PNG for {}: {error}",
                executable_path.display()
            )
        })?;

    Ok(png_bytes)
}

/// Owns every GDI/USER32 handle `icon_png` acquires, freeing them all in [`Drop`].
///
/// Fields are filled in one at a time as each resource is acquired, so an early `?` return only
/// ever needs to clean up what actually exists -- `None` fields are simply skipped.
#[derive(Default)]
struct IconHandles {
    icon: Option<HICON>,
    mask: Option<HBITMAP>,
    color: Option<HBITMAP>,
    dc: Option<HDC>,
}

impl Drop for IconHandles {
    fn drop(&mut self) {
        unsafe {
            if let Some(icon) = self.icon.take()
                && let Err(drop_error) = DestroyIcon(icon)
            {
                error!("Failed to destroy application icon handle: {drop_error}");
            }

            if let Some(mask) = self.mask.take()
                && !DeleteObject(mask.into()).as_bool()
            {
                error!("Failed to delete icon mask bitmap.");
            }

            if let Some(color) = self.color.take()
                && !DeleteObject(color.into()).as_bool()
            {
                error!("Failed to delete icon color bitmap.");
            }

            if let Some(dc) = self.dc.take() {
                ReleaseDC(None, dc);
            }
        }
    }
}

/// Swaps the B and R bytes of each pixel in place, converting a GDI BGRA buffer to RGBA.
fn bgra_to_rgba(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

/// Whether any pixel's alpha byte is non-zero.
///
/// `GetDIBits` leaves alpha as whatever the source bitmap had, including all zero when the icon
/// carried no alpha channel at all -- that all-zero buffer would otherwise encode as fully
/// transparent instead of the opaque icon it actually is.
fn has_any_alpha(pixels: &[u8]) -> bool {
    pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_to_rgba_swaps_blue_and_red_channels() {
        let mut pixels = vec![10, 20, 30, 40, 50, 60, 70, 80]; // two BGRA pixels

        bgra_to_rgba(&mut pixels);

        assert_eq!(pixels, vec![30, 20, 10, 40, 70, 60, 50, 80]);
    }

    #[test]
    fn has_any_alpha_reports_whether_any_pixel_has_nonzero_alpha() {
        assert!(!has_any_alpha(&[10, 20, 30, 0, 40, 50, 60, 0]));
        assert!(has_any_alpha(&[10, 20, 30, 0, 40, 50, 60, 255]));
    }
}
