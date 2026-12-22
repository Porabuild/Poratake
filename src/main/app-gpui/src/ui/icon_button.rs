use gpui::{prelude::*, px, AnyElement, ElementId, SharedString};
use herogpui::components::{Button, Size, Tooltip, TooltipPlacement, Variant};
use herogpui::gpui;

use crate::ui::chrome;
use crate::ui::icon::icon_element;

pub fn ghost_icon(
    id: impl Into<ElementId>,
    icon: &'static str,
    icon_size: f32,
    label: impl Into<SharedString>,
) -> Button {
    Button::new(id)
        .variant(Variant::Ghost)
        .recipe("ghost")
        .is_icon_only(true)
        .aria_label(label)
        .child(icon_element(icon, px(icon_size)))
}

pub fn compact(
    id: impl Into<ElementId>,
    icon: &'static str,
    label: impl Into<SharedString>,
) -> Button {
    compact_sized(id, icon, chrome::TOOL_BUTTON_ICON, label)
}

pub fn compact_sm(
    id: impl Into<ElementId>,
    icon: &'static str,
    label: impl Into<SharedString>,
) -> Button {
    compact_sized(id, icon, chrome::BUTTON_XS_ICON, label)
}

pub fn compact_muted(
    id: impl Into<ElementId>,
    icon: &'static str,
    label: impl Into<SharedString>,
) -> Button {
    compact(id, icon, label).recipe("muted")
}

pub fn compact_sm_muted(
    id: impl Into<ElementId>,
    icon: &'static str,
    label: impl Into<SharedString>,
) -> Button {
    compact_sm(id, icon, label).recipe("muted")
}

pub fn tertiary_md_icon(
    id: impl Into<ElementId>,
    icon: &'static str,
    label: impl Into<SharedString>,
) -> Button {
    Button::new(id)
        .variant(Variant::Tertiary)
        .recipe("neutral")
        .size(Size::Md)
        .width(px(36.0))
        .height(px(36.0))
        .is_icon_only(true)
        .aria_label(label)
        .child(icon_element(icon, px(chrome::TOOL_BUTTON_ICON)))
}

fn compact_sized(
    id: impl Into<ElementId>,
    icon: &'static str,
    icon_size: f32,
    label: impl Into<SharedString>,
) -> Button {
    ghost_icon(id, icon, icon_size, label)
        .size(Size::Sm)
        .width(px(chrome::TOOL_OPTION_HEIGHT))
        .height(px(chrome::TOOL_OPTION_HEIGHT))
}

pub fn chip(id: impl Into<ElementId>, selected: bool) -> Button {
    Button::new(id)
        .size(Size::Sm)
        .height(px(chrome::HISTORY_CHIP_HEIGHT))
        .padding_x(px(chrome::HISTORY_CHIP_PAD_X))
        .text_size(px(chrome::BUTTON_XS_TEXT))
        .variant(if selected {
            Variant::Secondary
        } else {
            Variant::Ghost
        })
        .recipe(if selected { "neutral" } else { "ghost" })
}

pub fn chip_icon(
    id: impl Into<ElementId>,
    icon: &'static str,
    label: impl Into<SharedString>,
) -> Button {
    ghost_icon(id, icon, chrome::HISTORY_TOOL_ICON, label)
        .size(Size::Sm)
        .width(px(chrome::HISTORY_CHIP_HEIGHT))
        .height(px(chrome::HISTORY_CHIP_HEIGHT))
        .recipe("muted")
}

pub fn with_tooltip(tooltip: impl Into<SharedString>, child: impl IntoElement) -> AnyElement {
    Tooltip::new(tooltip)
        .sx(|el| el.flex_shrink_0())
        .child(child)
        .into_any_element()
}

pub fn with_tooltip_below(tooltip: impl Into<SharedString>, child: impl IntoElement) -> AnyElement {
    Tooltip::new(tooltip)
        .placement(TooltipPlacement::Bottom)
        .sx(|el| el.flex_shrink_0())
        .child(child)
        .into_any_element()
}

pub fn hinted(label: &str, hint: &str) -> String {
    if hint.is_empty() {
        return label.to_string();
    }
    format!("{label} ({hint})")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{div, point, Context, Modifiers, Render, Window};
    use herogpui::test::TestWindowExt;

    struct Header;

    impl Render for Header {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            crate::ui::window_root::focus_root(
                div().flex().pl(px(100.0)).child(with_tooltip_below(
                    "Header button",
                    compact("header-button", "mouse-pointer-2", "Header button"),
                )),
                window,
                cx,
            )
        }
    }

    #[herogpui::test]
    fn header_tooltips_paint_inside_the_window(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = herogpui::test::open_window(cx, |_, _| Header);
        cx.update(|_, cx| {
            herogpui::theme::set_reduce_motion(true, cx);
            herogpui::theme::set_theme(
                crate::theme::bridge::to_herogpui(&crate::theme::vars::ThemeVars::default(), true),
                cx,
            );
        });
        cx.simulate_mouse_move(point(px(114.0), px(14.0)), None, Modifiers::none());
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(150));
        cx.settle();
        let tips = cx.update(|window, _| {
            let scale = window.scale_factor();
            window
                .painted_quads()
                .into_iter()
                .filter(|quad| quad.bounds.size.width.0 / scale > 50.0)
                .collect::<Vec<_>>()
        });
        assert!(!tips.is_empty(), "the tooltip must be visible");
        for tip in tips {
            assert!(
                tip.bounds.origin.y.0 >= 0.0,
                "the tooltip must fit below the header"
            );
        }
    }

    struct CornerHeader;

    impl Render for CornerHeader {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            crate::ui::window_root::focus_root(
                div().flex().child(with_tooltip(
                    "Corner tooltip that must stay inside viewport",
                    compact("corner-button", "mouse-pointer-2", "Corner button"),
                )),
                window,
                cx,
            )
        }
    }

    #[herogpui::test]
    fn corner_tooltips_flip_and_clamp_inside_viewport(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = herogpui::test::open_window(cx, |_, _| CornerHeader);
        cx.update(|_, cx| {
            herogpui::theme::set_reduce_motion(true, cx);
            herogpui::theme::set_theme(
                crate::theme::bridge::to_herogpui(&crate::theme::vars::ThemeVars::default(), true),
                cx,
            );
        });
        cx.simulate_mouse_move(point(px(14.0), px(14.0)), None, Modifiers::none());
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(150));
        cx.settle();
        let (viewport, tips) = cx.update(|window, _| {
            let scale = window.scale_factor();
            let viewport = window.viewport_size();
            let tips = window
                .painted_quads()
                .into_iter()
                .filter(|quad| quad.bounds.size.width.0 / scale > 50.0)
                .map(|quad| {
                    (
                        quad.bounds.origin.x.0 / scale,
                        quad.bounds.origin.y.0 / scale,
                        (quad.bounds.origin.x.0 + quad.bounds.size.width.0) / scale,
                        (quad.bounds.origin.y.0 + quad.bounds.size.height.0) / scale,
                    )
                })
                .collect::<Vec<_>>();
            (viewport, tips)
        });
        assert!(!tips.is_empty(), "the corner tooltip must be visible");
        for (left, top, right, bottom) in tips {
            assert!(
                left >= 0.0,
                "tooltip left must stay inside viewport: {left}"
            );
            assert!(top >= 0.0, "tooltip top must stay inside viewport: {top}");
            assert!(
                right <= f32::from(viewport.width),
                "tooltip right must stay inside viewport: {right}"
            );
            assert!(
                bottom <= f32::from(viewport.height),
                "tooltip bottom must stay inside viewport: {bottom}"
            );
        }
    }

    #[test]
    fn hinted_appends_the_hint_only_when_present() {
        assert_eq!(hinted("Undo", "Ctrl+Z"), "Undo (Ctrl+Z)");
        assert_eq!(hinted("Pin Screenshot", ""), "Pin Screenshot");
    }
}
