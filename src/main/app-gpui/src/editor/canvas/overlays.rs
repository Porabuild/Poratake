use gpui::{div, prelude::*, px, App, Styled};
use herogpui::gpui;

use super::CanvasSnapshot;

pub fn capture_edge_overlay(
    theme: &crate::theme::vars::ThemeVars,
    on_edge: std::rc::Rc<dyn Fn(crate::editor::layers::Edge, &mut gpui::Window, &mut App)>,
) -> gpui::AnyElement {
    use crate::editor::layers::Edge;

    const STRIP: f32 = 32.0;
    let edges: [(Edge, &str); 4] = [
        (Edge::Top, "top"),
        (Edge::Bottom, "bottom"),
        (Edge::Left, "left"),
        (Edge::Right, "right"),
    ];

    let mut overlay = div().absolute().inset_0();
    for (edge, name) in edges {
        let handler = on_edge.clone();
        let keyboard_handler = on_edge.clone();
        let focus_color = theme.accent;
        let group = gpui::SharedString::from(format!("capture-edge-{name}"));
        let indicator = div()
            .absolute()
            .bg(theme.accent)
            .opacity(0.0)
            .group_hover(group.clone(), |style| style.opacity(1.0));
        let indicator = match edge {
            Edge::Top => indicator.top_0().left_0().right_0().h(px(1.0)),
            Edge::Bottom => indicator.bottom_0().left_0().right_0().h(px(1.0)),
            Edge::Left => indicator.left_0().top_0().bottom_0().w(px(1.0)),
            Edge::Right => indicator.right_0().top_0().bottom_0().w(px(1.0)),
            Edge::Primary => indicator,
        };
        let mut strip = div()
            .id(group.clone())
            .role(gpui::accesskit::Role::Button)
            .aria_label(gpui::SharedString::from(format!(
                "Capture and attach at the {name} edge"
            )))
            .focusable()
            .tab_stop(true)
            .focus_visible(move |style| style.border_2().border_color(focus_color))
            .group(group.clone())
            .absolute()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_any_mouse_down(move |event, window, cx: &mut App| {
                if !matches!(
                    event.button,
                    gpui::MouseButton::Left | gpui::MouseButton::Right
                ) {
                    return;
                }
                cx.stop_propagation();
                handler(edge, window, cx);
            })
            .on_click(move |event, window, cx| {
                if event.is_keyboard() {
                    cx.stop_propagation();
                    keyboard_handler(edge, window, cx);
                }
            })
            .child(indicator)
            .child(
                div()
                    .size(px(24.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme.accent)
                    .text_color(theme.accent_foreground)
                    .opacity(0.4)
                    .group_hover(group, |style| style.opacity(1.0))
                    .child(crate::ui::icon::icon_element("camera", px(12.0))),
            );

        strip = match edge {
            Edge::Top => strip.top_0().left_0().right_0().h(px(STRIP)),
            Edge::Bottom => strip.bottom_0().left_0().right_0().h(px(STRIP)),
            Edge::Left => strip.left_0().top_0().bottom_0().w(px(STRIP)),
            Edge::Right => strip.right_0().top_0().bottom_0().w(px(STRIP)),
            Edge::Primary => strip,
        };
        overlay = overlay.child(strip);
    }
    #[cfg(feature = "parity")]
    let overlay = overlay.on_children_prepainted(|bounds, _, _| {
        crate::ui::parity::record("capture-edges", bounds);
    });
    overlay.into_any_element()
}

pub fn drop_zone_overlay(
    edge: Option<crate::editor::layers::Edge>,
    theme: &crate::theme::vars::ThemeVars,
) -> gpui::AnyElement {
    use crate::editor::layers::Edge;

    let overlay = div().absolute().inset_0().child(
        div()
            .absolute()
            .inset_0()
            .rounded(px(8.0))
            .border_2()
            .border_color(theme.primary.opacity(0.5))
            .bg(theme.primary.opacity(0.05)),
    );
    let Some(edge) = edge else {
        return overlay.into_any_element();
    };
    let zone = match edge {
        Edge::Top => div().absolute().top_0().left_0().right_0().h_1_4(),
        Edge::Bottom => div().absolute().bottom_0().left_0().right_0().h_1_4(),
        Edge::Left => div().absolute().left_0().top_0().bottom_0().w_1_4(),
        Edge::Right => div().absolute().right_0().top_0().bottom_0().w_1_4(),
        Edge::Primary => div().absolute().inset_0(),
    }
    .bg(theme.primary.opacity(0.15));
    let indicator = match edge {
        Edge::Top => div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(4.0))
            .rounded_b(px(4.0)),
        Edge::Bottom => div()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .h(px(4.0))
            .rounded_t(px(4.0)),
        Edge::Left => div()
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(px(4.0))
            .rounded_r(px(4.0)),
        Edge::Right => div()
            .absolute()
            .right_0()
            .top_0()
            .bottom_0()
            .w(px(4.0))
            .rounded_l(px(4.0)),
        Edge::Primary => div().absolute().inset_0(),
    }
    .bg(theme.primary);
    overlay.child(zone).child(indicator).into_any_element()
}

pub(super) fn selection_outlines(
    snapshot: &CanvasSnapshot,
    theme: &crate::theme::vars::ThemeVars,
) -> Vec<gpui::AnyElement> {
    const PADDING: f32 = 4.0;
    if snapshot.selected.len() < 2 {
        return Vec::new();
    }
    let zoom = snapshot.zoom;
    snapshot
        .selected
        .iter()
        .filter_map(|id| {
            snapshot
                .annotations
                .iter()
                .find(|annotation| annotation.id() == id)
        })
        .map(|annotation| {
            let (left, top, right, bottom) = annotation.bounds();
            div()
                .absolute()
                .left(px(left as f32 * zoom - PADDING))
                .top(px(top as f32 * zoom - PADDING))
                .w(px((right - left) as f32 * zoom + PADDING * 2.0))
                .h(px((bottom - top) as f32 * zoom + PADDING * 2.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(theme.primary)
                .into_any_element()
        })
        .collect()
}

pub(super) const CROP_HANDLE_SIZE: f32 = 8.0;
pub(super) const CROP_HINT_GAP: f32 = 10.0;
pub(super) const CROP_HINT_HEIGHT: f32 = 28.0;
pub(super) const CROP_HINT_EST_WIDTH: f32 = 136.0;
pub(super) const CROP_HINT_EDGE_PAD: f32 = 8.0;
pub(super) const CROP_HINT_FONT_SIZE: f32 = crate::ui::chrome::TEXT_XS;

pub(super) fn crop_overlay(
    crop: (f64, f64, f64, f64),
    origin: (f32, f32),
    stage_size: (f32, f32),
    zoom: f32,
) -> gpui::AnyElement {
    let (x, y, width, height) = crop;
    let dim = crate::ui::colors::black(0.5);
    let border = crate::ui::colors::white(0.85);
    let handle_fill = crate::ui::colors::white(1.0);
    let handle_border = crate::ui::colors::black(0.45);
    let (nx, ny, nw, nh) = (
        if width < 0.0 { x + width } else { x },
        if height < 0.0 { y + height } else { y },
        width.abs(),
        height.abs(),
    );
    let left_f = origin.0 + nx as f32 * zoom;
    let top_f = origin.1 + ny as f32 * zoom;
    let w_f = nw as f32 * zoom;
    let h_f = nh as f32 * zoom;
    let cut_left = left_f.clamp(0.0, stage_size.0);
    let cut_top = top_f.clamp(0.0, stage_size.1);
    let cut_right = (left_f + w_f).clamp(cut_left, stage_size.0);
    let cut_bottom = (top_f + h_f).clamp(cut_top, stage_size.1);
    let cut_w = cut_right - cut_left;
    let half_handle = CROP_HANDLE_SIZE * 0.5;
    let corners = [
        (
            left_f - half_handle,
            top_f - half_handle,
            gpui::CursorStyle::ResizeUpLeftDownRight,
        ),
        (
            left_f + w_f - half_handle,
            top_f - half_handle,
            gpui::CursorStyle::ResizeUpRightDownLeft,
        ),
        (
            left_f - half_handle,
            top_f + h_f - half_handle,
            gpui::CursorStyle::ResizeUpRightDownLeft,
        ),
        (
            left_f + w_f - half_handle,
            top_f + h_f - half_handle,
            gpui::CursorStyle::ResizeUpLeftDownRight,
        ),
    ];

    let mut overlay = div()
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(cut_left))
                .h_full()
                .bg(dim),
        )
        .child(
            div()
                .absolute()
                .left(px(cut_right))
                .top_0()
                .right_0()
                .h_full()
                .bg(dim),
        )
        .child(
            div()
                .absolute()
                .left(px(cut_left))
                .top_0()
                .w(px(cut_w))
                .h(px(cut_top))
                .bg(dim),
        )
        .child(
            div()
                .absolute()
                .left(px(cut_left))
                .top(px(cut_bottom))
                .w(px(cut_w))
                .bottom_0()
                .bg(dim),
        )
        .child(
            div()
                .absolute()
                .left(px(left_f))
                .top(px(top_f))
                .w(px(w_f))
                .h(px(h_f))
                .rounded(px(1.0))
                .border_1()
                .border_color(border)
                .cursor(gpui::CursorStyle::OpenHand),
        )
        .children(corners.into_iter().map(|(hx, hy, cursor)| {
            div()
                .absolute()
                .left(px(hx))
                .top(px(hy))
                .w(px(CROP_HANDLE_SIZE))
                .h(px(CROP_HANDLE_SIZE))
                .rounded(px(2.0))
                .bg(handle_fill)
                .border_1()
                .border_color(handle_border)
                .shadow(vec![gpui::BoxShadow {
                    color: crate::ui::colors::black(0.3),
                    offset: gpui::point(px(0.0), px(1.0)),
                    blur_radius: px(2.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .cursor(cursor)
        }));

    if nw >= 2.0 && nh >= 2.0 {
        overlay = overlay.child(crop_hint(left_f, top_f, w_f, h_f, stage_size));
    }

    overlay.into_any_element()
}

pub(super) fn crop_hint_layout(
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    stage_width: f32,
    stage_height: f32,
) -> (f32, f32, f32) {
    let center_x = left + width * 0.5;
    let half_w = CROP_HINT_EST_WIDTH * 0.5;
    let clamped_cx = if stage_width > CROP_HINT_EST_WIDTH + CROP_HINT_EDGE_PAD * 2.0 {
        center_x.clamp(
            half_w + CROP_HINT_EDGE_PAD,
            stage_width - half_w - CROP_HINT_EDGE_PAD,
        )
    } else {
        stage_width * 0.5
    };
    let below = top + height + CROP_HINT_GAP;
    let hint_top = if below + CROP_HINT_HEIGHT <= stage_height {
        below
    } else if top >= CROP_HINT_GAP + CROP_HINT_HEIGHT {
        top - CROP_HINT_GAP - CROP_HINT_HEIGHT
    } else {
        (top + height - CROP_HINT_GAP - CROP_HINT_HEIGHT).max(top + CROP_HINT_GAP)
    };
    (clamped_cx - half_w, hint_top, CROP_HINT_EST_WIDTH)
}

pub(super) fn crop_hint(
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    stage_size: (f32, f32),
) -> gpui::Div {
    let (hint_left, hint_top, hint_width) =
        crop_hint_layout(left, top, width, height, stage_size.0, stage_size.1);
    div()
        .absolute()
        .left(px(hint_left))
        .top(px(hint_top))
        .w(px(hint_width))
        .flex()
        .justify_center()
        .child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .rounded(px(crate::ui::chrome::RADIUS_3XL))
                .bg(crate::ui::colors::black(0.75))
                .border_1()
                .border_color(crate::ui::colors::white(0.14))
                .px(px(crate::ui::chrome::OVERLAY_LABEL_PX))
                .py(px(crate::ui::chrome::OVERLAY_LABEL_PY))
                .font_family(crate::ui::font::UI_FONT)
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_size(px(CROP_HINT_FONT_SIZE))
                .text_color(crate::ui::colors::white(0.92))
                .shadow_sm()
                .child("Press Enter to crop"),
        )
}
