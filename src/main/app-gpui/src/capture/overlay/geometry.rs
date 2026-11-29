use gpui::{App, Bounds, Pixels};
use herogpui::gpui;
use poratake_daemon_common::geometry::DisplayOrigin;

use super::ScreenRect;

pub fn display_scale_factor(display: &dyn gpui::PlatformDisplay, cx: &mut App) -> f32 {
    for handle in cx.windows() {
        let scale = handle
            .update(cx, |_, window, cx| {
                window
                    .display(cx)
                    .filter(|current| current.id() == display.id())
                    .map(|_| window.scale_factor())
            })
            .ok()
            .flatten();
        if let Some(scale) = scale {
            return scale;
        }
    }
    crate::system::work_area::capture_scale_factor(display, cx)
}

pub fn physical_rect(bounds: Bounds<Pixels>, scale: f32) -> ScreenRect {
    let scale = capture_coordinate_scale(scale);
    ScreenRect {
        x: (f32::from(bounds.origin.x) * scale).round() as i32,
        y: (f32::from(bounds.origin.y) * scale).round() as i32,
        width: (f32::from(bounds.size.width) * scale).round() as i32,
        height: (f32::from(bounds.size.height) * scale).round() as i32,
    }
}

pub(super) fn physical_selection_rect(bounds: Bounds<Pixels>, scale: f32) -> ScreenRect {
    let mut rect = physical_rect(bounds, scale);
    let scale = capture_coordinate_scale(scale);
    let right = (f32::from(bounds.right()) * scale).round() as i32;
    let bottom = (f32::from(bounds.bottom()) * scale).round() as i32;
    rect.width = right.saturating_sub(rect.x);
    rect.height = bottom.saturating_sub(rect.y);
    rect
}

pub fn display_capture(
    bounds: Bounds<Pixels>,
    scale: f32,
    display_id: Option<u32>,
) -> crate::capture::DisplayCapture {
    let rect = physical_rect(bounds, scale);
    crate::capture::DisplayCapture::new(
        rect,
        f64::from(scale),
        DisplayOrigin {
            x: rect.x,
            y: rect.y,
        },
        display_id,
    )
}

pub(crate) fn capture_coordinate_scale(scale: f32) -> f32 {
    if cfg!(target_os = "macos") {
        1.0
    } else {
        scale.max(0.01)
    }
}
