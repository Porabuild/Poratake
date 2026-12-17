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

    div()
        .id("zoom-control")
        .absolute()
        .bottom(px(chrome::ZOOM_INSET))
        .right(px(chrome::ZOOM_INSET))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(chrome::ZOOM_GAP))
        .rounded(px(chrome::BUTTON_RADIUS))
        // `bg-surface/90 backdrop-blur-md`. The blurred crop of the capture goes
        // underneath, then the 90% surface over it, so the tenth that shows
        // through is low-passed rather than sharp. With no crop -- the bar is
        // over the flat stage, where blur is the identity -- the surface stands
        // alone, exactly as before.
        .overflow_hidden()
        .when_some(backdrop, |el, image| {
            el.child(
                gpui::img(image)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(gpui::ObjectFit::Fill),
            )
        })
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(chrome::BUTTON_RADIUS))
                .bg(theme.surface.opacity(0.9)),
        )
        .child(
            gpui::canvas(
                move |rect, window, _cx| {
                    // The backdrop is built from this measurement, so it can
                    // only appear on the frame after the bar first lands, or
                    // after it moves. Asking for that frame here -- and only on
                    // a change -- converges rather than spinning.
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
        .shadow_lg()
        .child(icon_button::with_tooltip(
            zoom_out_name,
            icon_button::compact_sm("zoom-out", "minus", zoom_out_name)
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
                            .recipe("muted")
                            .width(px(chrome::ZOOM_RESET_MIN))
                            .height(px(ZOOM_BUTTON_SIZE))
                            .label(format!("{}%", (zoom * 100.0).round() as i32))
                            .on_press(move |_event, window, cx| zoom_reset(window, cx)),
                    ),
                ),
        )
        .child(icon_button::with_tooltip(
            zoom_in_name,
            icon_button::compact_sm("zoom-in", "plus", zoom_in_name)
                .width(px(ZOOM_BUTTON_SIZE))
                .height(px(ZOOM_BUTTON_SIZE))
                .is_disabled(zoom >= MAX_ZOOM)
                .on_press(move |_event, window, cx| zoom_in(window, cx)),
        ))
        .into_any_element()
}
