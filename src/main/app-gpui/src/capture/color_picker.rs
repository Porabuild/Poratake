use gpui::{div, prelude::*, px, AnyElement, Element, Pixels, Point, Styled};
use herogpui::gpui;

use crate::capture::selection;
use crate::theme::color::Srgba;
use crate::ui::chrome;

pub fn frame_point(
    frame: &image::RgbaImage,
    pointer: Point<Pixels>,
    viewport: selection::Size,
) -> (u32, u32) {
    let x = (f32::from(pointer.x) * frame.width() as f32 / viewport.width.max(1.0)).round();
    let y = (f32::from(pointer.y) * frame.height() as f32 / viewport.height.max(1.0)).round();
    (
        x.clamp(0.0, frame.width().saturating_sub(1) as f32) as u32,
        y.clamp(0.0, frame.height().saturating_sub(1) as f32) as u32,
    )
}

fn pixel_color(pixel: image::Rgba<u8>) -> gpui::Hsla {
    Srgba {
        r: pixel[0] as f32 / 255.0,
        g: pixel[1] as f32 / 255.0,
        b: pixel[2] as f32 / 255.0,
        a: pixel[3] as f32 / 255.0,
    }
    .to_hsla()
}

pub const HINT: &str = "Click copy \u{b7} Tab format \u{b7} Esc cancel";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ColorFormat {
    #[default]
    Hex,
    Rgb,
    Hsl,
    Oklch,
}

impl ColorFormat {
    pub fn from_config(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "rgb" => Self::Rgb,
            "hsl" => Self::Hsl,
            "oklch" => Self::Oklch,
            _ => Self::Hex,
        }
    }

    pub const fn as_config_str(self) -> &'static str {
        match self {
            Self::Hex => "hex",
            Self::Rgb => "rgb",
            Self::Hsl => "hsl",
            Self::Oklch => "oklch",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Hex => "HEX",
            Self::Rgb => "RGB",
            Self::Hsl => "HSL",
            Self::Oklch => "OKLCH",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Hex => Self::Rgb,
            Self::Rgb => Self::Hsl,
            Self::Hsl => Self::Oklch,
            Self::Oklch => Self::Hex,
        }
    }

    pub fn format_display(self, rgb: [u8; 3]) -> String {
        match self {
            Self::Hex => format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
            Self::Rgb => format!("rgb({}, {}, {})", rgb[0], rgb[1], rgb[2]),
            Self::Hsl => {
                let (h, s, l) = rgb_to_hsl(rgb);
                format!("hsl({h}, {s}%, {l}%)")
            }
            Self::Oklch => {
                let (l_pct, c, h) = rgb_to_oklch(rgb);
                format!("oklch({l_pct:.1}% {c:.3} {h:.0})")
            }
        }
    }

    pub fn format_clipboard(self, rgb: [u8; 3]) -> String {
        match self {
            Self::Hex => format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]),
            Self::Rgb | Self::Hsl | Self::Oklch => self.format_display(rgb),
        }
    }
}

pub fn rgb_to_hsl(rgb: [u8; 3]) -> (u16, u8, u8) {
    let r = f64::from(rgb[0]) / 255.0;
    let g = f64::from(rgb[1]) / 255.0;
    let b = f64::from(rgb[2]) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let lightness = (max + min) / 2.0;
    if delta <= 1e-6 || (rgb[0] == rgb[1] && rgb[1] == rgb[2]) {
        return (0, 0, (lightness * 100.0).round().clamp(0.0, 100.0) as u8);
    }
    let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs());
    let hue_raw = if (max - r).abs() <= f64::EPSILON {
        (g - b) / delta + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() <= f64::EPSILON {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    let hue = (hue_raw * 60.0).round().rem_euclid(360.0) as u16;
    (
        hue,
        (saturation * 100.0).round().clamp(0.0, 100.0) as u8,
        (lightness * 100.0).round().clamp(0.0, 100.0) as u8,
    )
}

fn srgb_channel_to_linear(channel: u8) -> f64 {
    let c = f64::from(channel) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn rgb_to_oklch(rgb: [u8; 3]) -> (f64, f64, f64) {
    let r = srgb_channel_to_linear(rgb[0]);
    let g = srgb_channel_to_linear(rgb[1]);
    let b = srgb_channel_to_linear(rgb[2]);

    let x = 0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b;
    let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175_0 * b;
    let z = 0.019_333_9 * r + 0.119_192_0 * g + 0.950_304_1 * b;

    let l = (0.818_933_010_1 * x + 0.361_866_742_4 * y - 0.128_859_713_7 * z).cbrt();
    let m = (0.032_984_543_6 * x + 0.929_311_871_5 * y + 0.036_145_638_7 * z).cbrt();
    let s = (0.048_200_301_8 * x + 0.264_366_269_1 * y + 0.633_851_707_0 * z).cbrt();

    let ok_l = 0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s;
    let ok_a = 1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s;
    let ok_b = 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s;

    let l_pct = (ok_l * 100.0).clamp(0.0, 100.0);
    let chroma = ok_a.hypot(ok_b);
    if (rgb[0] == rgb[1] && rgb[1] == rgb[2]) || chroma < 0.0005 {
        return (l_pct, 0.0, 0.0);
    }
    let hue = ok_b.atan2(ok_a).to_degrees().rem_euclid(360.0);
    (l_pct, chroma, hue)
}

struct PickerCard {
    pointer: Point<Pixels>,
    child: AnyElement,
}

impl Element for PickerCard {
    type RequestLayoutState = gpui::LayoutId;
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let child = self.child.request_layout(window, cx);
        let style = gpui::Style {
            position: gpui::Position::Absolute,
            display: gpui::Display::Flex,
            ..Default::default()
        };
        (window.request_layout(style, [child], cx), child)
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        let size = window.layout_bounds(*child).size;
        let viewport = window.viewport_size();
        let offset = px(20.0);
        let place = |pointer: Pixels, length: Pixels, extent: Pixels| {
            let after = pointer + offset;
            let before = pointer - offset - length;
            let after_overflow = (after + length - extent).max(px(0.0));
            let before_overflow = (px(0.0) - before).max(px(0.0));
            let (preferred, overflow) = if after_overflow <= before_overflow + px(0.01) {
                (after, after_overflow)
            } else {
                (before, before_overflow)
            };
            (
                preferred.max(px(0.0)).min((extent - length).max(px(0.0))),
                preferred,
                overflow,
            )
        };
        let (mut x, preferred_x, overflow_x) = place(self.pointer.x, size.width, viewport.width);
        let (mut y, preferred_y, overflow_y) = place(self.pointer.y, size.height, viewport.height);
        if self.pointer.x >= x
            && self.pointer.x <= x + size.width
            && self.pointer.y >= y
            && self.pointer.y <= y + size.height
        {
            if overflow_x <= overflow_y {
                x = preferred_x;
            } else {
                y = preferred_y;
            }
        }
        window.with_element_offset(gpui::point(x, y) - bounds.origin, |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(any(test, feature = "parity"))]
pub fn render(
    frame: &image::RgbaImage,
    pointer: Point<Pixels>,
    window: &gpui::Window,
    theme: &crate::theme::vars::ThemeVars,
) -> AnyElement {
    render_interactive(frame, pointer, ColorFormat::Hex, None, window, theme)
}

pub fn render_interactive(
    frame: &image::RgbaImage,
    pointer: Point<Pixels>,
    format: ColorFormat,
    on_cycle: Option<std::rc::Rc<dyn Fn(&mut gpui::Window, &mut gpui::App)>>,
    window: &gpui::Window,
    theme: &crate::theme::vars::ThemeVars,
) -> AnyElement {
    const GRID: i32 = 15;
    const HALF: i32 = GRID / 2;
    const CELL: f32 = 7.0;
    const SIZE: f32 = GRID as f32 * CELL;
    const PADDING: f32 = 6.0;
    const SWATCH_ROW: f32 = 14.0;
    const SWATCH_GAP: f32 = 6.0;
    const HINT_SIZE: f32 = 10.5;
    const HINT_ROW: f32 = 16.0;
    const HINT_GAP: f32 = 4.0;
    const CARD_WIDTH: f32 = 196.0;

    let viewport = window.viewport_size();
    let logical = selection::Size {
        width: f32::from(viewport.width),
        height: f32::from(viewport.height),
    };
    let (sample_x, sample_y) = frame_point(frame, pointer, logical);
    let pixel = frame.get_pixel(sample_x, sample_y);
    let formatted = format.format_display([pixel[0], pixel[1], pixel[2]]);
    let pixels: [_; (GRID * GRID) as usize] = std::array::from_fn(|index| {
        let column = index as i32 % GRID - HALF;
        let row = index as i32 / GRID - HALF;
        let x = sample_x
            .saturating_add_signed(column)
            .min(frame.width() - 1);
        let y = sample_y.saturating_add_signed(row).min(frame.height() - 1);
        *frame.get_pixel(x, y)
    });
    let grid = gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for (index, pixel) in pixels.into_iter().enumerate() {
                let offset = gpui::point(
                    px((index as i32 % GRID) as f32 * CELL),
                    px((index as i32 / GRID) as f32 * CELL),
                );
                let cell =
                    gpui::Bounds::new(bounds.origin + offset, gpui::size(px(CELL), px(CELL)));
                window.paint_quad(gpui::fill(cell, pixel_color(pixel)));
            }
        },
    )
    .size_full();
    let mut loupe = div()
        .relative()
        .size(px(SIZE))
        .overflow_hidden()
        .rounded(px(chrome::RADIUS_LG))
        .child(grid);
    let marker_origin = window.pixel_snap(px(HALF as f32 * CELL));
    let marker_size = window.pixel_snap(px(CELL));
    let outline_width = window.pixel_snap(px(1.0));
    loupe = loupe.child(
        div()
            .absolute()
            .left(marker_origin - outline_width)
            .top(marker_origin - outline_width)
            .w(marker_size + outline_width * 2.0)
            .h(marker_size + outline_width * 2.0)
            .border_1()
            .border_color(crate::ui::colors::black(0.4)),
    );
    loupe = loupe.child(
        div()
            .absolute()
            .left(px(HALF as f32 * CELL))
            .top(px(HALF as f32 * CELL))
            .size(px(CELL))
            .border_1()
            .border_color(crate::ui::colors::white(0.9)),
    );

    let loupe_container = div().flex().justify_center().child(loupe);
    #[cfg(feature = "parity")]
    let loupe_container = loupe_container.on_children_prepainted(|bounds, _, _| {
        crate::ui::parity::record("color-picker-loupe", bounds);
    });

    let card = div()
        .debug_selector(|| "color-picker-card".to_string())
        .w(px(CARD_WIDTH))
        .rounded(px(chrome::RADIUS_2XL))
        .border_2()
        .border_color(theme.muted_foreground.opacity(0.35))
        .bg(theme.muted_background.opacity(0.95))
        .p(px(PADDING))
        .shadow_2xl()
        .child(loupe_container)
        .child(
            div()
                .mt(px(SWATCH_GAP))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(4.0))
                .px(px(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .size(px(SWATCH_ROW))
                                .flex_shrink_0()
                                .rounded_full()
                                .border_1()
                                .border_color(theme.border.opacity(0.6))
                                .bg(pixel_color(*pixel)),
                        )
                        .child(
                            div()
                                .debug_selector(|| "color-picker-value".to_string())
                                .min_w_0()
                                .truncate()
                                .font_family(crate::ui::colors::MONO_FONT)
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(formatted),
                        ),
                )
                .child({
                    let badge = div()
                        .debug_selector(|| "color-picker-format".to_string())
                        .flex_shrink_0()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(chrome::RADIUS_SM))
                        .border_1()
                        .border_color(theme.border.opacity(0.6))
                        .bg(theme.background.opacity(0.7))
                        .text_size(px(9.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(format.label());
                    if let Some(on_cycle) = on_cycle {
                        badge.cursor_pointer().on_mouse_down(
                            gpui::MouseButton::Left,
                            move |_, window, cx| {
                                on_cycle(window, cx);
                                cx.stop_propagation();
                            },
                        )
                    } else {
                        badge
                    }
                }),
        )
        .child(
            div()
                .mt(px(HINT_GAP))
                .h(px(HINT_ROW))
                .px(px(2.0))
                .text_size(px(HINT_SIZE))
                .text_color(theme.muted_foreground)
                .child(HINT),
        );

    let wrapper = crate::ui::font::root().child(card);
    #[cfg(feature = "parity")]
    let wrapper = wrapper.on_children_prepainted(|bounds, _, _| {
        crate::ui::parity::record("color-picker-card", bounds);
    });

    PickerCard {
        pointer,
        child: wrapper.into_any_element(),
    }
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_point_scales_and_clamps_logical_coordinates() {
        let frame = image::RgbaImage::new(1600, 1200);
        let viewport = selection::Size {
            width: 800.0,
            height: 600.0,
        };

        assert_eq!(
            frame_point(&frame, gpui::point(px(400.0), px(300.0)), viewport),
            (800, 600)
        );
        assert_eq!(
            frame_point(&frame, gpui::point(px(800.0), px(600.0)), viewport),
            (1599, 1199)
        );
    }

    #[herogpui::test]
    fn picker_card_stays_inside_display_edges(cx: &mut gpui::TestAppContext) {
        use herogpui::test::TestWindowExt;

        struct Scene {
            frame: image::RgbaImage,
            pointer: Point<Pixels>,
            clicks: std::rc::Rc<std::cell::Cell<usize>>,
        }

        impl gpui::Render for Scene {
            fn render(
                &mut self,
                window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                let clicks = self.clicks.clone();
                div()
                    .relative()
                    .size_full()
                    .on_mouse_down(gpui::MouseButton::Left, move |_, _, _| {
                        clicks.set(clicks.get() + 1);
                    })
                    .child(super::render(
                        &self.frame,
                        self.pointer,
                        window,
                        &crate::theme::vars::active_theme(cx),
                    ))
            }
        }

        let clicks = std::rc::Rc::new(std::cell::Cell::new(0));
        let (scene, visual) = herogpui::test::open_window(cx, |_, _| Scene {
            frame: image::RgbaImage::from_pixel(800, 600, image::Rgba([64, 112, 192, 255])),
            pointer: gpui::point(px(0.), px(0.)),
            clicks: clicks.clone(),
        });
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            visual.simulate_scale_factor_change(scale);
            visual.simulate_resize(gpui::size(px(400.), px(300.)));
            for x in [
                0.,
                100.,
                190.,
                ((190. * scale).round() + 1.) / scale,
                200.,
                ((400. * scale).round() - 1.) / scale,
                399.,
            ] {
                for y in [
                    0.,
                    100.,
                    120.,
                    ((120. * scale).round() + 1.) / scale,
                    150.,
                    ((300. * scale).round() - 1.) / scale,
                    299.,
                ] {
                    visual.update(|_, cx| {
                        scene.update(cx, |scene, cx| {
                            scene.pointer = gpui::point(px(x), px(y));
                            cx.notify();
                        });
                    });
                    let card = visual.expect("color-picker-card");
                    assert_eq!(visual.update(|window, _| window.scale_factor()), scale);
                    assert!(
                        card.left() >= px(0.)
                            && card.top() >= px(0.)
                            && card.right() <= px(400.)
                            && card.bottom() <= px(300.),
                        "scale {scale}, pointer ({x}, {y}): card {card:?}"
                    );
                    assert!(
                        px(x) < card.left()
                            || px(x) > card.right()
                            || px(y) < card.top()
                            || px(y) > card.bottom(),
                        "scale {scale}, pointer ({x}, {y}) is covered by card {card:?}"
                    );
                    if x == 0. {
                        assert!(card.left() >= px(19.));
                    }
                    if x == 399. {
                        assert!(card.right() <= px(380.));
                    }
                    if y == 0. {
                        assert!(card.top() >= px(19.));
                    }
                    if y == 299. {
                        assert!(card.bottom() <= px(280.));
                    }
                }
            }
            visual.simulate_resize(gpui::size(px(200.), px(180.)));
            visual.update(|_, cx| {
                scene.update(cx, |scene, cx| {
                    scene.pointer = gpui::point(px(100.), px(90.));
                    cx.notify();
                });
            });
            let card = visual.expect("color-picker-card");
            assert!(
                card.right() <= px(81.)
                    || card.left() >= px(119.)
                    || card.bottom() <= px(71.)
                    || card.top() >= px(109.),
                "scale {scale}, pointer (100, 90) is covered by card {card:?}"
            );
            assert!(
                card.left() >= px(0.)
                    && card.right() <= px(200.)
                    && card.top() >= px(109.)
                    && card.top() <= px(111.),
                "scale {scale}, no-fit fallback clips more than necessary: {card:?}"
            );
        }
        visual.simulate_resize(gpui::size(px(400.), px(300.)));
        let card = visual.expect("color-picker-card");
        visual.simulate_mouse_down(
            card.center(),
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        assert_eq!(clicks.get(), 1);
    }

    #[test]
    fn color_format_conversions_match_expected_css_values() {
        assert_eq!(ColorFormat::from_config("oklch"), ColorFormat::Oklch);
        assert_eq!(ColorFormat::from_config("HSL"), ColorFormat::Hsl);
        assert_eq!(ColorFormat::from_config("rgb"), ColorFormat::Rgb);
        assert_eq!(ColorFormat::from_config("other"), ColorFormat::Hex);

        assert_eq!(ColorFormat::Hex.next(), ColorFormat::Rgb);
        assert_eq!(ColorFormat::Rgb.next(), ColorFormat::Hsl);
        assert_eq!(ColorFormat::Hsl.next(), ColorFormat::Oklch);
        assert_eq!(ColorFormat::Oklch.next(), ColorFormat::Hex);

        let sample = [184, 96, 192];
        assert_eq!(ColorFormat::Hex.format_display(sample), "#B860C0");
        assert_eq!(ColorFormat::Hex.format_clipboard(sample), "#b860c0");
        assert_eq!(ColorFormat::Rgb.format_display(sample), "rgb(184, 96, 192)");
        assert_eq!(
            ColorFormat::Hsl.format_display(sample),
            "hsl(295, 43%, 56%)"
        );

        let (l_pct, c, h) = rgb_to_oklch([255, 0, 0]);
        assert!((l_pct - 62.8).abs() < 0.2, "red L%={l_pct}");
        assert!((c - 0.258).abs() < 0.005, "red C={c}");
        assert!((h - 29.2).abs() < 0.5, "red H={h}");
        let oklch_str = ColorFormat::Oklch.format_display([255, 0, 0]);
        assert!(oklch_str.starts_with("oklch("));
        let parsed = Srgba::parse(&oklch_str);
        assert!((parsed.r * 255.0 - 255.0).abs() <= 3.0);
        assert!(parsed.g * 255.0 <= 4.0);
        assert!(parsed.b * 255.0 <= 4.0);

        for gray in [[0, 0, 0], [128, 128, 128], [255, 255, 255]] {
            assert_eq!(rgb_to_hsl(gray).0, 0);
            assert_eq!(rgb_to_hsl(gray).1, 0);
            let (_, chroma, hue) = rgb_to_oklch(gray);
            assert_eq!(chroma, 0.0);
            assert_eq!(hue, 0.0);
        }
    }
}
