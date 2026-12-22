use std::sync::LazyLock;

use gpui::{
    canvas, div, point, prelude::*, px, size, AnyElement, App, Bounds, Div, ElementId, Hsla,
    Stateful, Styled, Window, WindowControlArea,
};
use herogpui::gpui;

use crate::theme::color::Srgba;
use crate::theme::vars::ThemeVars;
use crate::ui::chrome;
use crate::ui::colors;

static CLOSE_HOVER: LazyLock<Hsla> = LazyLock::new(|| Srgba::parse("#c42b1c").to_hsla());
const GLYPH: f32 = 12.0;

#[derive(Clone, Copy)]
enum Glyph {
    Min,
    Max,
    Restore,
    Close,
}

#[derive(Clone, Copy)]
struct CaptionMetrics {
    height: f32,
    top_inset: f32,
    right_inset: f32,
}

#[derive(Clone, Copy)]
struct CaptionStyle {
    ink: Hsla,
    hover_bg: Hsla,
    hover_fg: Hsla,
}

const STANDARD_METRICS: CaptionMetrics = CaptionMetrics {
    height: chrome::TITLE_BAR_HEIGHT,
    top_inset: 0.0,
    right_inset: chrome::WINDOW_CONTROL_INSET,
};

const EDITOR_METRICS: CaptionMetrics = CaptionMetrics {
    height: chrome::EDITOR_TITLE_BAR_HEIGHT,
    top_inset: chrome::PANEL_INSET,
    right_inset: chrome::PANEL_INSET,
};

pub fn render(window: &mut Window, cx: &mut App, theme: &ThemeVars) -> AnyElement {
    render_with_metrics(window, cx, theme, STANDARD_METRICS)
}

pub fn render_editor(window: &mut Window, cx: &mut App, theme: &ThemeVars) -> AnyElement {
    render_with_metrics(window, cx, theme, EDITOR_METRICS)
}

fn render_with_metrics(
    window: &mut Window,
    cx: &mut App,
    theme: &ThemeVars,
    metrics: CaptionMetrics,
) -> AnyElement {
    if chrome::is_macos() {
        return div().into_any_element();
    }
    windows_captions(window, cx, theme, metrics)
}

pub fn leading_inset() -> AnyElement {
    if !chrome::is_macos() {
        return div().into_any_element();
    }
    div()
        .id("traffic-light-inset")
        .w(px(chrome::TRAFFIC_LIGHT_INSET))
        .h_full()
        .flex_none()
        .into_any_element()
}

pub fn drag_area_leading_inset() -> f32 {
    if cfg!(windows) {
        1.0
    } else {
        0.0
    }
}

pub fn drag_area(id: impl Into<ElementId>) -> Stateful<Div> {
    let area = div()
        .id(id)
        .window_control_area(WindowControlArea::Drag)
        .mx(px(drag_area_leading_inset()));

    #[cfg(windows)]
    return area.on_mouse_down(gpui::MouseButton::Left, |event, window, cx| {
        if event.click_count != 1 {
            return;
        }
        start_window_drag(window);
        cx.stop_propagation();
    });

    #[cfg(not(windows))]
    area
}

#[cfg(windows)]
fn start_window_drag(window: &Window) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        PostMessageW, HTCAPTION, SC_MOVE, WM_SYSCOMMAND,
    };

    let Some(hwnd) = crate::windows::window_hwnd(window) else {
        return;
    };
    unsafe {
        let _ = PostMessageW(
            Some(hwnd),
            WM_SYSCOMMAND,
            WPARAM((SC_MOVE | HTCAPTION) as usize),
            LPARAM(0),
        );
    }
}

pub fn drag_strip(
    background: Hsla,
    window: &mut Window,
    cx: &mut App,
    theme: &ThemeVars,
) -> AnyElement {
    paint_drag_strip(
        "title-drag",
        background,
        window,
        cx,
        theme,
        chrome::is_macos(),
    )
}

pub fn content_drag_strip(
    background: Hsla,
    window: &mut Window,
    cx: &mut App,
    theme: &ThemeVars,
) -> AnyElement {
    paint_drag_strip("content-title-drag", background, window, cx, theme, false)
}

fn paint_drag_strip(
    id: &'static str,
    background: Hsla,
    window: &mut Window,
    cx: &mut App,
    theme: &ThemeVars,
    reserve_leading: bool,
) -> AnyElement {
    let mut strip = div()
        .id(format!("{id}-strip"))
        .flex()
        .flex_row()
        .h(px(chrome::TITLE_BAR_HEIGHT))
        .w_full()
        .flex_none()
        .bg(background)
        .debug_selector(|| format!("{id}-strip"));
    if reserve_leading {
        strip = strip.child(leading_inset());
    }
    strip
        .child(drag_area(id).flex_1().h_full())
        .child(render(window, cx, theme))
        .into_any_element()
}

fn caption_styles(theme: &ThemeVars) -> (CaptionStyle, CaptionStyle) {
    let neutral = CaptionStyle {
        ink: theme.muted_foreground,
        hover_bg: theme.foreground.opacity(0.09),
        hover_fg: theme.foreground,
    };
    let close = CaptionStyle {
        ink: theme.muted_foreground,
        hover_bg: *CLOSE_HOVER,
        hover_fg: colors::white(1.0),
    };
    (neutral, close)
}

fn captions_container(metrics: CaptionMetrics) -> Stateful<Div> {
    div()
        .id("window-controls")
        .flex()
        .flex_row()
        .items_center()
        .flex_none()
        .h(px(metrics.height))
        .pt(px(metrics.top_inset))
        .pr(px(metrics.right_inset))
        .gap(px(chrome::WINDOW_CONTROL_GAP))
}

fn windows_captions(
    window: &mut Window,
    cx: &mut App,
    theme: &ThemeVars,
    metrics: CaptionMetrics,
) -> AnyElement {
    let maximized = window.is_maximized();
    let (neutral, close) = caption_styles(theme);
    captions_container(metrics)
        .child(caption(
            "win-min",
            WindowControlArea::Min,
            Glyph::Min,
            neutral,
            window,
            cx,
        ))
        .child(caption(
            "win-max",
            WindowControlArea::Max,
            if maximized {
                Glyph::Restore
            } else {
                Glyph::Max
            },
            neutral,
            window,
            cx,
        ))
        .child(caption(
            "win-close",
            WindowControlArea::Close,
            Glyph::Close,
            close,
            window,
            cx,
        ))
        .into_any_element()
}

fn caption_view(
    id: &'static str,
    area: WindowControlArea,
    glyph: Glyph,
    style: CaptionStyle,
    hovered: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(chrome::WINDOW_CONTROL_WIDTH))
        .h(px(chrome::WINDOW_CONTROL_HEIGHT))
        .rounded(px(chrome::WINDOW_CONTROL_RADIUS))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .occlude()
        .window_control_area(area)
        .text_color(if hovered { style.hover_fg } else { style.ink })
        .when(hovered, |caption| caption.bg(style.hover_bg))
        .child(caption_glyph(glyph, style.ink))
}

fn caption(
    id: &'static str,
    area: WindowControlArea,
    glyph: Glyph,
    style: CaptionStyle,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let (hover, hovered) = crate::ui::primitives::hover_flag(id, window, cx);
    let button = caption_view(id, area, glyph, style, hovered).on_hover({
        let hover = hover.clone();
        move |over: &bool, _window, cx| {
            crate::ui::primitives::track_hover(&hover, *over, cx);
        }
    });
    #[cfg(not(windows))]
    let button = button
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, _| match area {
            WindowControlArea::Min => window.minimize_window(),
            WindowControlArea::Max => window.zoom_window(),
            WindowControlArea::Close => window.remove_window(),
            _ => {}
        });
    button.into_any_element()
}

fn caption_glyph(glyph: Glyph, fallback: Hsla) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _: (), window, cx| {
            let color = window.text_style().color;
            let color = if color.a > 0.0 { color } else { fallback };
            let origin = bounds.center() - point(px(GLYPH / 2.0), px(GLYPH / 2.0));
            let glyph_bounds = Bounds::new(origin, size(px(GLYPH), px(GLYPH)));
            let (key, svg) = glyph_svg(glyph);
            let _ = window.paint_svg(
                glyph_bounds,
                key.into(),
                Some(svg),
                gpui::TransformationMatrix::unit(),
                color,
                cx,
            );
        },
    )
    .w(px(GLYPH))
    .h(px(GLYPH))
    .into_any_element()
}

fn glyph_svg(glyph: Glyph) -> (&'static str, &'static [u8]) {
    const MIN: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="white" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 6 L9.5 6"/></svg>"#;
    const MAX: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="white" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2" width="8" height="8" rx="1.6"/></svg>"#;
    const RESTORE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="white" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><rect x="1.8" y="3.4" width="6.8" height="6.8" rx="1.4"/><path d="M3.8 3.4 V2.4 A1 1 0 0 1 4.8 1.4 H9.2 A1 1 0 0 1 10.2 2.4 V6.8 A1 1 0 0 1 9.2 7.8 H8.6"/></svg>"#;
    const CLOSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="white" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 2.5 L9.5 9.5 M9.5 2.5 L2.5 9.5"/></svg>"#;

    match glyph {
        Glyph::Min => ("poratake-caption:min", MIN),
        Glyph::Max => ("poratake-caption:max", MAX),
        Glyph::Restore => ("poratake-caption:restore", RESTORE),
        Glyph::Close => ("poratake-caption:close", CLOSE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyph_center_y(metrics: CaptionMetrics) -> f32 {
        metrics.top_inset + (metrics.height - metrics.top_inset) / 2.0
    }

    #[test]
    fn caption_cluster_matches_electron_overlay() {
        assert_eq!(chrome::is_macos(), cfg!(target_os = "macos"));
    }

    #[test]
    fn standard_and_editor_captions_align_their_glyph_centers() {
        assert_eq!(STANDARD_METRICS.height, chrome::TITLE_BAR_HEIGHT);
        assert_eq!(STANDARD_METRICS.top_inset, 0.0);
        assert_eq!(STANDARD_METRICS.right_inset, chrome::WINDOW_CONTROL_INSET);
        assert_eq!(glyph_center_y(STANDARD_METRICS), 20.0);

        assert_eq!(EDITOR_METRICS.height, chrome::EDITOR_TITLE_BAR_HEIGHT);
        assert_eq!(EDITOR_METRICS.top_inset, chrome::PANEL_INSET);
        assert_eq!(EDITOR_METRICS.right_inset, chrome::PANEL_INSET);
        assert_eq!(glyph_center_y(EDITOR_METRICS), 30.0);

        assert_eq!(
            chrome::window_controls_cluster_width(chrome::WINDOW_CONTROL_INSET),
            106.0
        );
        assert_eq!(
            chrome::window_controls_cluster_width(chrome::PANEL_INSET),
            112.0
        );
        const {
            assert!(chrome::WINDOW_CONTROL_HEIGHT < chrome::TITLE_BAR_HEIGHT);
            assert!(chrome::WINDOW_CONTROL_HEIGHT < chrome::EDITOR_TITLE_BAR_HEIGHT);
        }

        for glyph in [Glyph::Min, Glyph::Max, Glyph::Restore, Glyph::Close] {
            let (_, svg) = glyph_svg(glyph);
            let text = std::str::from_utf8(svg).unwrap();
            assert!(
                text.contains("stroke-width=\"1.3\""),
                "expected 1.3 caption stroke"
            );
            assert!(
                text.contains("stroke-linecap=\"round\""),
                "expected rounded caption stroke cap"
            );
        }
    }

    #[herogpui::test]
    fn hovered_window_controls_paint_compact_rounded_pills(cx: &mut gpui::TestAppContext) {
        use gpui::Context;
        use herogpui::test::TestWindowExt;

        struct ControlsHarness;

        impl gpui::Render for ControlsHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = crate::theme::vars::ThemeVars::default();
                let (neutral, close) = caption_styles(&theme);
                let cluster = captions_container(EDITOR_METRICS)
                    .child(caption_view(
                        "win-min",
                        WindowControlArea::Min,
                        Glyph::Min,
                        neutral,
                        false,
                    ))
                    .child(caption_view(
                        "win-max",
                        WindowControlArea::Max,
                        Glyph::Max,
                        neutral,
                        true,
                    ))
                    .child(caption_view(
                        "win-close",
                        WindowControlArea::Close,
                        Glyph::Close,
                        close,
                        true,
                    ));
                crate::ui::window_root::focus_root(
                    div().size_full().bg(theme.background).child(cluster),
                    window,
                    cx,
                )
            }
        }

        let (_view, cx) = herogpui::test::open_window(cx, |_, _| ControlsHarness);
        cx.update(|_, cx| {
            herogpui::init(cx);
        });
        cx.settle();

        let theme = crate::theme::vars::ThemeVars::default();
        let neutral_hover = theme.foreground.opacity(0.09);
        cx.update(|window, _| {
            let scale = window.scale_factor();
            let pills: Vec<_> = window
                .painted_quads()
                .into_iter()
                .filter(|quad| {
                    let w = quad.bounds.size.width.0 / scale;
                    let h = quad.bounds.size.height.0 / scale;
                    (w - chrome::WINDOW_CONTROL_WIDTH).abs() < 0.5
                        && (h - chrome::WINDOW_CONTROL_HEIGHT).abs() < 0.5
                })
                .collect();
            assert_eq!(pills.len(), 2, "expected hovered max and close pills");
            for pill in &pills {
                assert!(pill.bounds.size.height.0 / scale < chrome::TITLE_BAR_HEIGHT);
                assert!(pill.bounds.size.height.0 / scale < chrome::EDITOR_TITLE_BAR_HEIGHT);
                assert_eq!(
                    pill.corner_radii.top_left.0 / scale,
                    chrome::WINDOW_CONTROL_RADIUS
                );
            }
            assert!(pills
                .iter()
                .any(|pill| pill.background.as_solid() == Some(neutral_hover)));
            assert!(pills
                .iter()
                .any(|pill| pill.background.as_solid() == Some(*CLOSE_HOVER)));
        });
    }
}
