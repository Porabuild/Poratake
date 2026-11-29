use std::time::Instant;

use gpui::{px, size, App, Bounds, Pixels, Size, Window};
use herogpui::gpui;

#[cfg(windows)]
use crate::ui::chrome::PREVIEW_RADIUS;
use crate::ui::chrome::{
    self, PreviewCorner, PREVIEW_HEIGHT, PREVIEW_MAX_STACK, PREVIEW_SHADOW_PADDING,
    PREVIEW_STACK_GAP, PREVIEW_WIDTH,
};
use crate::ui::primitives::{
    OVERLAY_ENTER_MS as PREVIEW_ENTER_MS, OVERLAY_EXIT_MS as PREVIEW_EXIT_MS,
};

use super::{
    selected_display, CapturePreview, DismissAnimation, DismissBehavior, LayoutAnimation,
    PREVIEW_MOVE_MS,
};

pub(super) fn preview_stack_height(count: usize) -> f32 {
    count as f32 * PREVIEW_HEIGHT
        + count.saturating_sub(1) as f32 * PREVIEW_STACK_GAP
        + PREVIEW_SHADOW_PADDING * 2.0
}

pub(super) fn preview_stack_size(count: usize) -> Size<Pixels> {
    size(
        px(PREVIEW_WIDTH + PREVIEW_SHADOW_PADDING * 2.0),
        px(preview_stack_height(count)),
    )
}

#[cfg(target_os = "macos")]
pub(super) fn preview_stack_top_inset(height: Pixels, bottom_aligned: bool) -> Pixels {
    if bottom_aligned {
        (px(preview_stack_height(PREVIEW_MAX_STACK)) - height).max(px(0.))
    } else {
        px(0.)
    }
}

pub(super) fn preview_bottom_aligned(cx: &mut App) -> bool {
    matches!(
        PreviewCorner::parse(&crate::state::state(cx).config.get().preview.corner),
        PreviewCorner::BottomLeft | PreviewCorner::BottomRight
    )
}

pub(super) fn preview_stack_placement(
    cx: &mut App,
    count: usize,
) -> (Bounds<gpui::Pixels>, Option<gpui::DisplayId>) {
    let (display, display_id) = selected_display(cx)
        .map(|(bounds, id)| (bounds, Some(id)))
        .unwrap_or_else(|| {
            (
                Bounds::from_corners(
                    gpui::point(px(0.0), px(0.0)),
                    gpui::point(px(1920.0), px(1080.0)),
                ),
                None,
            )
        });
    let config = crate::state::state(cx).config.get();
    let corner = PreviewCorner::parse(&config.preview.corner);
    let count = if cfg!(target_os = "macos") {
        count.clamp(1, PREVIEW_MAX_STACK)
    } else {
        PREVIEW_MAX_STACK
    };
    (
        preview_fitted_stack_bounds(display, corner, count),
        display_id,
    )
}

pub(super) fn preview_fitted_stack_bounds(
    display: Bounds<gpui::Pixels>,
    corner: PreviewCorner,
    count: usize,
) -> Bounds<gpui::Pixels> {
    let count = count.clamp(1, PREVIEW_MAX_STACK);
    let index = if matches!(
        corner,
        PreviewCorner::BottomLeft | PreviewCorner::BottomRight
    ) {
        count - 1
    } else {
        0
    };
    let (x, y) = chrome::preview_origin(
        f32::from(display.origin.x),
        f32::from(display.origin.y),
        f32::from(display.size.width),
        f32::from(display.size.height),
        index,
        corner,
    );
    let bounds = Bounds::new(
        gpui::point(
            px(x - PREVIEW_SHADOW_PADDING),
            px(y - PREVIEW_SHADOW_PADDING),
        ),
        preview_stack_size(count),
    );
    #[cfg(target_os = "macos")]
    if display.size.width > px(0.) && display.size.height > px(0.) {
        let viewport = bounds.size.min(&display.size);
        let origin = bounds.origin.clamp(
            &display.origin,
            &gpui::point(
                display.right() - viewport.width,
                display.bottom() - viewport.height,
            ),
        );
        return Bounds::new(origin, viewport);
    }
    bounds
}

pub(super) fn configure_stack_window(window: &mut Window, cx: &mut App, count: usize) {
    let (bounds, display_id) = preview_stack_placement(cx, count);
    #[cfg(all(target_os = "macos", not(test)))]
    {
        super::super::pin_macos_window_contents(window, preview_bottom_aligned(cx));
        if super::super::set_macos_window_bounds(window, bounds) {
            window.bounds_changed(cx);
        } else {
            #[cfg(feature = "parity")]
            {
                let scale = window.scale_factor();
                window.resize(bounds.size);
                window.bounds_changed(cx);
                window.set_scale_factor(scale);
            }
        }
    }
    #[cfg(windows)]
    if !cfg!(test) {
        if let Some(hwnd) = crate::windows::window_hwnd(window) {
            let scale = display_id
                .and_then(|id| cx.find_display(id))
                .map(|display| crate::system::work_area::capture_scale_factor(display.as_ref(), cx))
                .unwrap_or(window.scale_factor());
            crate::system::window_composition::apply_window_bounds(hwnd, bounds, scale);
            let bottom_aligned = preview_bottom_aligned(cx);
            window.on_next_frame(move |window, _| {
                configure_preview_stack_window(window, count, bottom_aligned)
            });
        }
    }
    #[cfg(test)]
    window.resize(bounds.size);
    #[cfg(all(test, target_os = "macos"))]
    window.bounds_changed(cx);
    #[cfg(not(windows))]
    let _ = (window, count, bounds, display_id);
}

pub(super) fn configure_preview_stack_window(window: &Window, count: usize, bottom_aligned: bool) {
    let offset = if bottom_aligned {
        PREVIEW_MAX_STACK.saturating_sub(count) as f32 * (PREVIEW_HEIGHT + PREVIEW_STACK_GAP)
    } else {
        0.0
    };
    #[cfg(windows)]
    if !cfg!(test) {
        crate::system::window_composition::set_stacked_rounded_client_region(
            window,
            offset,
            PREVIEW_HEIGHT + PREVIEW_SHADOW_PADDING * 2.0,
            PREVIEW_STACK_GAP - PREVIEW_SHADOW_PADDING * 2.0,
            count,
            PREVIEW_RADIUS + PREVIEW_SHADOW_PADDING,
        );
    }
    #[cfg(not(windows))]
    let _ = (window, count, bottom_aligned, offset);
}

/// One frame of the hover transition: `current` moved towards `target` by
/// however much of `PREVIEW_HOVER_MS` `delta` seconds represents, clamped.
///
/// Split out from `advance_hover` because the stepping is the part worth
/// testing and the rest needs a live `Window`.
pub(super) fn step_hover(current: f32, target: f32, delta: f32) -> f32 {
    let step = delta / (chrome::PREVIEW_HOVER_MS as f32 / 1000.0);
    if target > current {
        (current + step).min(target)
    } else {
        (current - step).max(target)
    }
}

pub(super) fn animation_progress(started: Instant, now: Instant, duration_ms: u64) -> f32 {
    now.saturating_duration_since(started).as_secs_f32() / (duration_ms as f32 / 1000.0)
}

pub(super) fn ease_out(progress: f32) -> f32 {
    let progress = progress.clamp(0.0, 1.0);
    1.0 - (1.0 - progress) * (1.0 - progress)
}

pub(super) fn preview_layout_y(index: usize, bottom_aligned: bool) -> f32 {
    let slot = if bottom_aligned {
        PREVIEW_MAX_STACK - 1 - index
    } else {
        index
    };
    PREVIEW_SHADOW_PADDING + slot as f32 * (PREVIEW_HEIGHT + PREVIEW_STACK_GAP)
}

pub(super) fn layout_position(animation: LayoutAnimation, now: Instant) -> (f32, bool) {
    let progress = animation_progress(animation.started, now, animation.duration_ms);
    let position = animation.from + (animation.to - animation.from) * ease_out(progress);
    (position, progress < 1.0)
}

pub(super) fn advance_layout(
    preview: &mut CapturePreview,
    target: f32,
    enter_offset: f32,
    now: Instant,
) -> (f32, bool) {
    if preview.layout_y.is_none() {
        let from = target + enter_offset;
        preview.layout_y = Some(from);
        preview.layout_animation = Some(LayoutAnimation {
            from,
            to: target,
            started: preview.entered_at,
            duration_ms: PREVIEW_ENTER_MS,
        });
    }

    let target_changed = preview
        .layout_animation
        .map(|animation| (animation.to - target).abs() >= f32::EPSILON)
        .unwrap_or_else(|| {
            preview
                .layout_y
                .is_some_and(|position| (position - target).abs() >= f32::EPSILON)
        });
    if target_changed {
        let current = preview
            .layout_animation
            .map(|animation| layout_position(animation, now).0)
            .or(preview.layout_y)
            .unwrap_or(target);
        preview.layout_y = Some(current);
        preview.layout_animation = Some(LayoutAnimation {
            from: current,
            to: target,
            started: now,
            duration_ms: PREVIEW_MOVE_MS,
        });
    }

    let Some(animation) = preview.layout_animation else {
        return (preview.layout_y.unwrap_or(target), false);
    };
    let (position, animating) = layout_position(animation, now);
    preview.layout_y = Some(position);
    if !animating {
        preview.layout_y = Some(animation.to);
        preview.layout_animation = None;
    }
    (preview.layout_y.unwrap_or(target), animating)
}

pub(super) fn preview_opacity(preview: &CapturePreview, now: Instant) -> (f32, bool) {
    if let Some(animation) = preview.dismiss_animation {
        let progress = animation_progress(animation.started, now, PREVIEW_EXIT_MS);
        return (
            animation.from_opacity * (1.0 - ease_out(progress)),
            progress < 1.0,
        );
    }
    let progress = animation_progress(preview.entered_at, now, PREVIEW_ENTER_MS);
    (ease_out(progress), progress < 1.0)
}

pub(super) fn start_dismiss_animation(
    preview: &CapturePreview,
    behavior: DismissBehavior,
    now: Instant,
) -> DismissAnimation {
    DismissAnimation {
        started: now,
        from_opacity: preview_opacity(preview, now).0,
        controls_progress: match behavior {
            DismissBehavior::Automatic => None,
            DismissBehavior::PreserveControls => Some(preview.hover_progress),
        },
    }
}
