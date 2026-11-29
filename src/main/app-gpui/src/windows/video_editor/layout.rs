use gpui::{px, size, Bounds};
use herogpui::gpui;

use super::{
    VIDEO_EDITOR_DEFAULT_HEIGHT, VIDEO_EDITOR_DEFAULT_WIDTH, VIDEO_EDITOR_MIN_HEIGHT,
    VIDEO_EDITOR_MIN_WIDTH, VIDEO_EDITOR_WORK_AREA_GAP,
};

pub(super) fn video_editor_window_geometry(
    work_area: Bounds<gpui::Pixels>,
    saved_size: Option<(f32, f32)>,
) -> (Bounds<gpui::Pixels>, gpui::Size<gpui::Pixels>) {
    let area_width = f32::from(work_area.size.width);
    let area_height = f32::from(work_area.size.height);
    let max_width = (area_width - VIDEO_EDITOR_WORK_AREA_GAP * 2.0).max(1.0);
    let max_height = (area_height - VIDEO_EDITOR_WORK_AREA_GAP * 2.0).max(1.0);
    let (preferred_width, preferred_height) = saved_size
        .filter(|(width, height)| {
            width.is_finite() && height.is_finite() && *width > 0.0 && *height > 0.0
        })
        .unwrap_or((VIDEO_EDITOR_DEFAULT_WIDTH, VIDEO_EDITOR_DEFAULT_HEIGHT));
    let width = preferred_width.min(max_width);
    let height = preferred_height.min(max_height);
    let bounds = Bounds {
        origin: gpui::point(
            work_area.origin.x + px(((area_width - width) / 2.0).max(0.0)),
            work_area.origin.y + px(((area_height - height) / 2.0).max(0.0)),
        ),
        size: size(px(width), px(height)),
    };
    let min_size = size(
        px(VIDEO_EDITOR_MIN_WIDTH.min(width)),
        px(VIDEO_EDITOR_MIN_HEIGHT.min(height)),
    );
    (bounds, min_size)
}

pub(super) fn should_persist_video_editor_size(
    last_size: &mut gpui::Size<gpui::Pixels>,
    current_size: gpui::Size<gpui::Pixels>,
    is_maximized: bool,
) -> bool {
    if is_maximized || *last_size == current_size {
        return false;
    }
    *last_size = current_size;
    true
}

pub(super) fn sidebar_animation_visibility(open: bool, delta: f32) -> f32 {
    if open {
        return delta;
    }
    1.0 - delta
}
