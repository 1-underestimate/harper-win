//! Conversions between physical screen pixels and the logical points egui draws in.

use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use crate::rect::Rect;

/// The DPI scale of the monitor containing a physical screen point.
///
/// Falls back to 100% scaling on any failure (no monitor under the point, or the DPI query
/// failing) so a lookup miss degrades to slightly-off highlight placement rather than losing
/// highlighting entirely.
pub fn scale_at(x: f64, y: f64) -> f64 {
    let point = POINT {
        x: x as i32,
        y: y as i32,
    };

    let monitor: HMONITOR = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };

    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;

    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_err() {
        return 1.0;
    }

    // A zero DPI would divide by zero below; it should never happen, but a bogus driver report
    // must not turn into an infinite/NaN rect.
    if dpi_x == 0 {
        return 1.0;
    }

    dpi_x as f64 / 96.0
}

/// The physical-pixel rectangle scaled into egui's logical points.
///
/// ponytail: scales the whole rect by its top-left corner's monitor only. A window straddling two
/// monitors of different DPI would need the rect clipped at the monitor boundary and each part
/// scaled separately to be pixel-exact — and render_state already assumes logical coordinates are
/// relative to the primary monitor's origin (the macOS broker makes the same assumption), so a
/// precise split would still misplace highlights on that setup. Revisit if mixed-DPI multi-monitor
/// becomes a configuration Harper needs to support precisely.
pub fn physical_to_logical_rect(left: f64, top: f64, width: f64, height: f64) -> Rect {
    scale_rect(left, top, width, height, scale_at(left, top))
}

/// The division behind [`physical_to_logical_rect`], factored out so it is testable without a
/// real monitor.
fn scale_rect(left: f64, top: f64, width: f64, height: f64, scale: f64) -> Rect {
    Rect::new(left / scale, top / scale, width / scale, height / scale)
}

pub fn logical_cursor_position() -> Option<egui::Pos2> {
    let mut point = POINT::default();

    unsafe { GetCursorPos(&mut point) }.ok()?;

    let scale = scale_at(point.x as f64, point.y as f64);

    Some(egui::pos2(
        (point.x as f64 / scale) as f32,
        (point.y as f64 / scale) as f32,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_rect_divides_every_field_by_scale() {
        let rect = scale_rect(200.0, 100.0, 300.0, 150.0, 2.0);

        assert_eq!(rect, Rect::new(100.0, 50.0, 150.0, 75.0));
    }

    #[test]
    fn scale_rect_is_identity_at_100_percent() {
        let rect = scale_rect(10.0, 20.0, 30.0, 40.0, 1.0);

        assert_eq!(rect, Rect::new(10.0, 20.0, 30.0, 40.0));
    }
}
