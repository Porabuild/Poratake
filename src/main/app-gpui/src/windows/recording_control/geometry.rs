use gpui::{px, size, App, Bounds, Pixels};
use herogpui::gpui;

use crate::capture::overlay::ScreenRect;
use crate::ui::chrome;

use super::video_settings;
use super::{CAMERA_PREVIEW_MARGIN, CAMERA_PREVIEW_SIZE};
use super::{COUNTDOWN_WINDOW_HEIGHT, DEVICE_MENU_WINDOW_HEIGHT};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum ExpandedPanel {
    #[default]
    None,
    DeviceMenu,
    VideoSettings,
}

pub(super) fn recording_control_width(recording: bool, has_target_name: bool) -> f32 {
    let mut width = chrome::recording_control_width(recording, has_target_name);
    if !recording {
        width += chrome::OVERLAY_BUTTON_SIZE + chrome::OVERLAY_SURFACE_GAP;
        if cfg!(target_os = "macos") {
            width += 48.0;
        }
    }
    width
}

pub(super) fn camera_preview_position(rect: ScreenRect) -> (i32, i32) {
    (
        rect.x + (rect.width - CAMERA_PREVIEW_SIZE - CAMERA_PREVIEW_MARGIN).max(0),
        rect.y + (rect.height - CAMERA_PREVIEW_SIZE - CAMERA_PREVIEW_MARGIN).max(0),
    )
}

pub(super) fn bar_bounds(
    display: Option<&dyn gpui::PlatformDisplay>,
    width: f32,
    panel: ExpandedPanel,
    countdown_active: bool,
    keyboard_tooltip: bool,
) -> Bounds<gpui::Pixels> {
    let bounds = display
        .map(crate::system::work_area::display_bounds)
        .unwrap_or_else(|| Bounds::new(gpui::point(px(0.), px(0.)), size(px(1920.), px(1080.))));
    let work = display
        .map(crate::system::work_area::work_area)
        .unwrap_or(bounds);
    control_bounds_in_work_area(
        bounds,
        work,
        width,
        panel,
        countdown_active,
        keyboard_tooltip,
    )
}

pub(super) fn bar_top_padding(height: f32) -> f32 {
    if height <= chrome::OVERLAY_BAR_HEIGHT {
        return 0.0;
    }
    chrome::RECORDING_BAR_PAD_TOP
}

#[cfg(test)]
pub(super) fn control_bounds(
    display: Bounds<Pixels>,
    width: f32,
    panel: ExpandedPanel,
    countdown_active: bool,
    keyboard_tooltip: bool,
) -> Bounds<Pixels> {
    control_bounds_in_work_area(
        display,
        display,
        width,
        panel,
        countdown_active,
        keyboard_tooltip,
    )
}

pub(super) fn control_bounds_in_work_area(
    display: Bounds<Pixels>,
    work_area: Bounds<Pixels>,
    width: f32,
    panel: ExpandedPanel,
    countdown_active: bool,
    keyboard_tooltip: bool,
) -> Bounds<Pixels> {
    let (bar_x, bar_y) = chrome::recording_bar_origin(
        display.left().into(),
        display.top().into(),
        display.size.width.into(),
        width,
    );
    let (mut window_width, bar_offset, mut height) =
        control_window_metrics(width, panel, countdown_active, keyboard_tooltip);
    let mut x = bar_x - bar_offset;
    let y = bar_y - bar_top_padding(height);
    if panel == ExpandedPanel::VideoSettings {
        let work_left = f32::from(work_area.left());
        let work_width = f32::from(work_area.size.width);
        let work_bottom = f32::from(work_area.bottom());
        window_width = window_width.min(work_width.max(chrome::RECORDING_PRE_WIDTH));
        let max_x = work_left + (work_width - window_width).max(0.0);
        x = x.clamp(work_left, max_x);
        let available_height = (work_bottom - y).max(chrome::RECORDING_WINDOW_HEIGHT);
        height = height.min(available_height);
    }
    Bounds {
        origin: gpui::point(px(x), px(y)),
        size: size(px(window_width), px(height)),
    }
}

pub(crate) fn display_for_rect(
    cx: &mut App,
    rect: ScreenRect,
) -> Option<std::rc::Rc<dyn gpui::PlatformDisplay>> {
    let displays = crate::system::work_area::placement_displays(cx);
    let geometries: Vec<_> = displays
        .iter()
        .map(|display| {
            let bounds = crate::system::work_area::display_bounds(display.as_ref());
            #[cfg(target_os = "macos")]
            let scale = 1.0;
            #[cfg(not(target_os = "macos"))]
            let scale = crate::capture::overlay::display_scale_factor(display.as_ref(), cx);
            capture_display_geometry(bounds, scale)
        })
        .collect();
    let index = display_matching_rect(&geometries, rect)?;
    displays.into_iter().nth(index)
}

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
    panel: ExpandedPanel,
    countdown_active: bool,
    keyboard_tooltip: bool,
) -> (f32, f32, f32) {
    let compact = cfg!(target_os = "macos")
        && panel == ExpandedPanel::None
        && !countdown_active
        && !keyboard_tooltip;
    let window_width = match panel {
        ExpandedPanel::VideoSettings => {
            width.max(video_settings::MODAL_WIDTH) + chrome::RECORDING_WINDOW_GUTTER * 2.0
        }
        ExpandedPanel::DeviceMenu | ExpandedPanel::None if !compact => {
            chrome::recording_window_width(width)
        }
        ExpandedPanel::DeviceMenu | ExpandedPanel::None => width,
    };
    let bar_offset = ((window_width - width) / 2.0).round();
    let height = match panel {
        ExpandedPanel::VideoSettings => video_settings::MODAL_WINDOW_HEIGHT,
        ExpandedPanel::DeviceMenu => DEVICE_MENU_WINDOW_HEIGHT,
        ExpandedPanel::None if countdown_active => COUNTDOWN_WINDOW_HEIGHT,
        ExpandedPanel::None if compact => chrome::OVERLAY_BAR_HEIGHT,
        ExpandedPanel::None => chrome::RECORDING_WINDOW_HEIGHT,
    };
    (window_width, bar_offset, height)
}

#[cfg(test)]
#[test]
fn visible_recording_bar_stays_on_the_all_in_one_anchor() {
    for (x, y, display_width) in [(0., 0., 1512.), (-1920., -120., 1920.)] {
        for width in [236., 284., 400., 540.] {
            for (panel, countdown, tooltip) in [
                (ExpandedPanel::None, false, false),
                (ExpandedPanel::DeviceMenu, false, false),
                (ExpandedPanel::VideoSettings, false, false),
                (ExpandedPanel::None, true, false),
                (ExpandedPanel::None, false, true),
            ] {
                let display = Bounds::new(
                    gpui::point(px(x), px(y)),
                    size(px(display_width), px(1080.)),
                );
                let bounds = control_bounds(display, width, panel, countdown, tooltip);
                let top =
                    f32::from(bounds.origin.y) + bar_top_padding(f32::from(bounds.size.height));
                assert_eq!(top, y + chrome::OVERLAY_TOOLBAR_TOP);
                assert_eq!(f32::from(bounds.center().x), x + display_width / 2.);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn video_settings_modal_clamps_to_compact_display_work_area() {
    let display = Bounds::new(gpui::point(px(0.), px(0.)), size(px(800.), px(500.)));
    let work_area = Bounds::new(gpui::point(px(0.), px(0.)), size(px(800.), px(460.)));
    let bounds = control_bounds_in_work_area(
        display,
        work_area,
        270.0,
        ExpandedPanel::VideoSettings,
        false,
        false,
    );
    assert!(f32::from(bounds.bottom()) <= f32::from(work_area.bottom()));
    assert!(f32::from(bounds.size.width) >= video_settings::MODAL_WIDTH);
    assert!(f32::from(bounds.left()) >= f32::from(work_area.left()));
    assert!(f32::from(bounds.right()) <= f32::from(work_area.right()));
}
