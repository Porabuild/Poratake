use gpui::{px, size, App, Bounds, Pixels};
use herogpui::gpui;

use crate::capture::overlay::ScreenRect;
use crate::ui::chrome;

use super::{
    CAMERA_PREVIEW_MARGIN, CAMERA_PREVIEW_SIZE, COUNTDOWN_WINDOW_HEIGHT, DEVICE_MENU_WINDOW_HEIGHT,
};

pub(super) fn recording_control_width(recording: bool, has_target_name: bool) -> f32 {
    let width = chrome::recording_control_width(recording, has_target_name);
    if cfg!(target_os = "macos") && !recording {
        width + 48.0
    } else {
        width
    }
}

pub(super) fn camera_preview_position(rect: ScreenRect) -> (i32, i32) {
    (
        rect.x + (rect.width - CAMERA_PREVIEW_SIZE - CAMERA_PREVIEW_MARGIN).max(0),
        rect.y + (rect.height - CAMERA_PREVIEW_SIZE - CAMERA_PREVIEW_MARGIN).max(0),
    )
}

pub(super) fn bar_bounds(
    cx: &mut App,
    rect: ScreenRect,
    width: f32,
    device_menu_open: bool,
    countdown_active: bool,
    keyboard_tooltip: bool,
) -> Bounds<gpui::Pixels> {
    let (work_x, work_y, work_width) = display_for_rect(cx, rect)
        .map(|display| {
            let bounds = crate::system::work_area::work_area(display.as_ref());
            (
                f32::from(bounds.origin.x),
                f32::from(bounds.origin.y),
                f32::from(bounds.size.width),
            )
        })
        .unwrap_or((0.0, 0.0, 1920.0));
    let (bar_x, mut y) = chrome::recording_bar_origin(work_x, work_y, work_width, width);
    if cfg!(target_os = "macos") && !device_menu_open && !countdown_active && !keyboard_tooltip {
        y += chrome::RECORDING_BAR_PAD_TOP;
    }
    let (window_width, bar_offset, height) =
        control_window_metrics(width, device_menu_open, countdown_active, keyboard_tooltip);
    let x = bar_x - bar_offset;
    Bounds {
        origin: gpui::point(px(x), px(y)),
        size: size(px(window_width), px(height)),
    }
}

pub(crate) fn display_for_rect(
    cx: &mut App,
    rect: ScreenRect,
) -> Option<std::rc::Rc<dyn gpui::PlatformDisplay>> {
    let displays = cx.displays();
    let geometries: Vec<_> = displays
        .iter()
        .map(|display| {
            let bounds = crate::system::work_area::display_bounds(display.as_ref());
            let scale = crate::capture::overlay::display_scale_factor(display.as_ref(), cx);
            capture_display_geometry(bounds, scale)
        })
        .collect();
    #[cfg(target_os = "macos")]
    let selected = *geometries.get(display_matching_rect(&geometries, rect)?)?;
    #[cfg(not(target_os = "macos"))]
    let selected = chrome::display_containing(
        &geometries,
        rect.x as f32 + rect.width as f32 / 2.0,
        rect.y as f32 + rect.height as f32 / 2.0,
    )?;
    displays
        .into_iter()
        .zip(geometries)
        .find_map(|(display, geometry)| (geometry == selected).then_some(display))
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn display_matching_rect(
    displays: &[(f32, f32, f32, f32)],
    rect: ScreenRect,
) -> Option<usize> {
    let (left, top) = (rect.x as f32, rect.y as f32);
    let (right, bottom) = (left + rect.width as f32, top + rect.height as f32);
    let mut best = None;
    let mut best_area = 0.0;
    for (index, &(x, y, width, height)) in displays.iter().enumerate() {
        let overlap_width = (right.min(x + width) - left.max(x)).max(0.0);
        let overlap_height = (bottom.min(y + height) - top.max(y)).max(0.0);
        let area = overlap_width * overlap_height;
        if area > best_area {
            best = Some(index);
            best_area = area;
        }
    }
    best.or_else(|| (!displays.is_empty()).then_some(0))
}

pub(super) fn capture_display_geometry(bounds: Bounds<Pixels>, scale: f32) -> (f32, f32, f32, f32) {
    let bounds = crate::capture::overlay::physical_rect(bounds, scale);
    (
        bounds.x as f32,
        bounds.y as f32,
        bounds.width as f32,
        bounds.height as f32,
    )
}

pub(super) fn control_window_metrics(
    width: f32,
    device_menu_open: bool,
    countdown_active: bool,
    keyboard_tooltip: bool,
) -> (f32, f32, f32) {
    let compact =
        cfg!(target_os = "macos") && !device_menu_open && !countdown_active && !keyboard_tooltip;
    let window_width = if compact {
        width
    } else {
        chrome::recording_window_width(width)
    };
    let bar_offset = ((window_width - width) / 2.0).round();
    let height = if device_menu_open {
        DEVICE_MENU_WINDOW_HEIGHT
    } else if countdown_active {
        COUNTDOWN_WINDOW_HEIGHT
    } else if compact {
        chrome::recording_inner_bar_height()
    } else {
        chrome::RECORDING_WINDOW_HEIGHT
    };
    (window_width, bar_offset, height)
}
