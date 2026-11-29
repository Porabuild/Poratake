use gpui::{div, prelude::*, px, Pixels, Point, Styled, Window};
use herogpui::gpui;

/// The hint the Electron overlay shows while nothing is selected yet.
pub(super) fn prompt(text: &'static str, toolbar: bool) -> gpui::AnyElement {
    use crate::ui::chrome;
    let top = chrome::overlay_prompt_top(toolbar);
    div()
        .absolute()
        .top(px(top))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(
            div()
                .rounded_full()
                .bg(crate::ui::colors::black(0.7))
                .px(px(chrome::OVERLAY_PROMPT_PX))
                .py(px(chrome::OVERLAY_PROMPT_PY))
                .text_size(px(chrome::OVERLAY_PROMPT_SIZE))
                .text_color(crate::ui::colors::white(1.0))
                .shadow_lg()
                .child(text),
        )
        .into_any_element()
}

pub(super) fn point(x: Pixels, y: Pixels) -> Point<Pixels> {
    gpui::point(x, y)
}

/// `CrosshairGuides`: two 1px `bg-primary/70` rules through the pointer, shown
/// while nothing is selected and no drag is in progress.
pub(super) fn crosshair_guides(pointer: Point<Pixels>, accent: gpui::Hsla) -> gpui::AnyElement {
    let rule = accent.opacity(0.7);
    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(pointer.x)
                .w(px(1.0))
                .bg(rule),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(pointer.y)
                .h(px(1.0))
                .bg(rule),
        )
        .into_any_element()
}

/// `SelectionScrim` with a rect: four dim bars around the hole, leaving the
/// selected (or hovered) region undimmed.
pub(super) fn scrim_around(
    origin: Point<Pixels>,
    hole: gpui::Size<Pixels>,
    window: &Window,
    dim: gpui::Hsla,
) -> Vec<gpui::AnyElement> {
    let left = window.pixel_snap(origin.x);
    let top = window.pixel_snap(origin.y);
    let right = window.pixel_snap(origin.x + hole.width);
    let bottom = window.pixel_snap(origin.y + hole.height);
    vec![
        div()
            .absolute()
            .left_0()
            .right_0()
            .top_0()
            .h(top.max(px(0.0)))
            .bg(dim)
            .into_any_element(),
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(bottom)
            .bottom_0()
            .bg(dim)
            .into_any_element(),
        div()
            .absolute()
            .left_0()
            .top(top)
            .w(left.max(px(0.0)))
            .h((bottom - top).max(px(0.0)))
            .bg(dim)
            .into_any_element(),
        div()
            .absolute()
            .left(right)
            .right_0()
            .top(top)
            .h((bottom - top).max(px(0.0)))
            .bg(dim)
            .into_any_element(),
    ]
}

pub(super) fn size(width: Pixels, height: Pixels) -> gpui::Size<Pixels> {
    gpui::size(width, height)
}
