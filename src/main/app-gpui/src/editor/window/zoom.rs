use std::cell::RefCell;
use std::rc::Rc;

use gpui::{div, prelude::*, px, App, Pixels, Styled};
use herogpui::components::{Button, Variant};
use herogpui::gpui;

use crate::editor::options::{EditorHandlers, EditorOption, MAX_ZOOM, MIN_ZOOM, ZOOM_STEP};
use crate::ui::chrome;
use crate::ui::icon_button;

use super::EditorWindow;

pub(super) fn build_handlers(weak: &gpui::WeakEntity<EditorWindow>) -> EditorHandlers {
    let option_entity = weak.clone();
    let action_entity = weak.clone();

    EditorHandlers {
        on_option: Rc::new(move |option, window, cx: &mut App| {
            let Some(entity) = option_entity.upgrade() else {
                return;
            };
            if option == EditorOption::WallpaperEditorPickImage {
                entity.update(cx, |editor, cx| {
                    editor.pick_background_image(window, cx);
                    editor.refresh_balance_crop();
                    editor.refresh_backdrop(cx);
                    editor.sync_snapshot(cx);
                    cx.notify();
                });
                return;
            }
            entity.update(cx, |editor, cx| {
                editor.apply_option(option, cx);
                editor.refresh_balance_crop();
                editor.refresh_backdrop(cx);
                editor.sync_snapshot(cx);
                cx.notify();
            });
        }),
        on_action: Rc::new(move |action, window, cx: &mut App| {
            let Some(entity) = action_entity.upgrade() else {
                return;
            };
            entity.update(cx, |editor, cx| {
                editor.apply_action(action, window, cx);
                cx.notify();
            });
        }),
    }
}

const ZOOM_BUTTON_SIZE: f32 = 28.0;

fn zoom_surface(theme: &crate::theme::vars::ThemeVars) -> gpui::Div {
    crate::ui::primitives::inset_panel(theme).shadow_lg()
}

pub(super) fn zoom_control(
    zoom: f32,
    backdrop: Option<std::sync::Arc<gpui::RenderImage>>,
    bar_bounds: Rc<RefCell<Option<gpui::Bounds<Pixels>>>>,
    handlers: &EditorHandlers,
    theme: &crate::theme::vars::ThemeVars,
) -> gpui::AnyElement {
    let zoom_out = handlers.option(EditorOption::Zoom(zoom - ZOOM_STEP));
    let zoom_reset = handlers.option(EditorOption::Zoom(1.0));
    let zoom_in = handlers.option(EditorOption::Zoom(zoom + ZOOM_STEP));
    let zoom_out_name = "Zoom Out";
    let zoom_in_name = "Zoom In";
    let percent: gpui::SharedString = format!("{}%", (zoom * 100.0).round() as i32).into();

    zoom_surface(theme)
        .id("zoom-control")
        .absolute()
        .bottom(px(chrome::ZOOM_INSET))
        .right(px(chrome::ZOOM_INSET))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(chrome::ZOOM_GAP))
        .overflow_hidden()
        .when_some(backdrop, |el, image| {
            el.child(
                gpui::img(image)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .rounded(px(chrome::CONTENT_SURFACE_RADIUS))
                    .object_fit(gpui::ObjectFit::Fill),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(chrome::CONTENT_SURFACE_RADIUS))
                    .bg(theme.sidebar_background.opacity(0.88)),
            )
        })
        .child(
            gpui::canvas(
                move |rect, window, _cx| {
                    if bar_bounds.borrow().is_none_or(|previous| previous != rect) {
                        *bar_bounds.borrow_mut() = Some(rect);
                        window.refresh();
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .p(px(chrome::ZOOM_PAD))
        .child(icon_button::with_tooltip(
            zoom_out_name,
            icon_button::compact_sm("zoom-out", "minus", zoom_out_name)
                .recipe("muted-action")
                .width(px(ZOOM_BUTTON_SIZE))
                .height(px(ZOOM_BUTTON_SIZE))
                .is_disabled(zoom <= MIN_ZOOM)
                .on_press(move |_event, window, cx| zoom_out(window, cx)),
        ))
        .child(
            div()
                .w(px(chrome::ZOOM_RESET_MIN))
                .flex_shrink_0()
                .debug_selector(|| "zoom-reset-button".to_string())
                .child(
                    herogpui::components::Tooltip::new("Reset Zoom").child(
                        Button::new("zoom-reset")
                            .variant(Variant::Ghost)
                            .recipe("compact")
                            .recipe("muted-action")
                            .width(px(chrome::ZOOM_RESET_MIN))
                            .height(px(ZOOM_BUTTON_SIZE))
                            .label(percent.clone())
                            .content(move |_| {
                                div()
                                    .font_family(crate::ui::font::MONO_FONT)
                                    .child(percent.clone())
                                    .into_any_element()
                            })
                            .on_press(move |_event, window, cx| zoom_reset(window, cx)),
                    ),
                ),
        )
        .child(icon_button::with_tooltip(
            zoom_in_name,
            icon_button::compact_sm("zoom-in", "plus", zoom_in_name)
                .recipe("muted-action")
                .width(px(ZOOM_BUTTON_SIZE))
                .height(px(ZOOM_BUTTON_SIZE))
                .is_disabled(zoom >= MAX_ZOOM)
                .on_press(move |_event, window, cx| zoom_in(window, cx)),
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::vars::ThemeVars;

    #[test]
    fn zoom_surface_matches_floating_inset_panel_tokens() {
        let theme = ThemeVars::default();
        let mut pill = zoom_surface(&theme);
        assert_eq!(
            pill.style().corner_radii.top_left,
            Some(px(chrome::CONTENT_SURFACE_RADIUS).into())
        );
        assert_eq!(pill.style().border_color, Some(theme.hairline_soft));
        assert_eq!(chrome::ZOOM_INSET, chrome::PANEL_INSET);
        assert_eq!(ZOOM_BUTTON_SIZE + chrome::ZOOM_PAD * 2.0 + 2.0, 36.0);
    }
}
