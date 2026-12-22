use gpui::{div, prelude::*, px, Pixels, Point, Styled, Window};
use herogpui::gpui;

pub(super) fn prompt(
    text: &'static str,
    top: f32,
    theme: &crate::theme::vars::ThemeVars,
) -> gpui::AnyElement {
    use crate::ui::chrome;
    let muted = theme.foreground.opacity(chrome::OVERLAY_PROMPT_MUTED);
    let pill = div()
        .rounded_full()
        .bg(theme.background.opacity(chrome::OVERLAY_PROMPT_FILL))
        .border_1()
        .border_color(theme.hairline_soft)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .px(px(chrome::OVERLAY_PROMPT_PX))
        .py(px(chrome::OVERLAY_PROMPT_PY))
        .text_size(px(chrome::OVERLAY_PROMPT_SIZE))
        .text_color(theme.foreground.opacity(0.92));
    let pill = match text.split_once(" \u{b7} ") {
        Some((lead, tail)) => pill
            .child(lead)
            .child(div().text_color(muted).child("\u{b7}"))
            .child(div().text_color(muted).child(tail)),
        None => pill.child(text),
    };
    crate::ui::toolbar::overlay_row(top)
        .child(pill)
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
