use crate::editor::annotations::TextBox;

use super::drawing::*;
use super::overlays::*;
use super::*;
use gpui::{point, Context, Modifiers, MouseButton, Render, Window};
use herogpui::test::TestWindowExt;

struct CaptureEdgeSurface {
    edges: Rc<RefCell<Vec<crate::editor::layers::Edge>>>,
    bubbled: Rc<std::cell::Cell<usize>>,
}

impl Render for CaptureEdgeSurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let edges = self.edges.clone();
        let bubbled = self.bubbled.clone();
        let surface = div()
            .relative()
            .w(px(400.0))
            .h(px(300.0))
            .overflow_hidden()
            .on_any_mouse_down(move |_, _, _| bubbled.set(bubbled.get() + 1))
            .child(capture_edge_overlay(
                &crate::theme::vars::ThemeVars::default(),
                Rc::new(move |edge, _, _| edges.borrow_mut().push(edge)),
            ));
        crate::ui::window_root::focus_root(surface, window, cx)
    }
}

#[herogpui::test]
fn capture_edges_accept_both_mouse_buttons_without_bubbling(cx: &mut gpui::TestAppContext) {
    use crate::editor::layers::Edge;

    let edges = Rc::new(RefCell::new(Vec::new()));
    let bubbled = Rc::new(std::cell::Cell::new(0));
    let (_view, cx) = herogpui::test::open_window(cx, {
        let edges = edges.clone();
        let bubbled = bubbled.clone();
        move |_, _| CaptureEdgeSurface { edges, bubbled }
    });
    cx.settle();
    for (edge, x, y) in [
        (Edge::Top, 200.0, 16.0),
        (Edge::Bottom, 200.0, 284.0),
        (Edge::Left, 16.0, 150.0),
        (Edge::Right, 384.0, 150.0),
    ] {
        let at = point(px(x), px(y));
        for button in [MouseButton::Left, MouseButton::Right] {
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.simulate_mouse_down(at, button, Modifiers::none());
            cx.simulate_mouse_up(at, button, Modifiers::none());
            assert_eq!(edges.borrow_mut().pop(), Some(edge));
            assert_eq!(bubbled.get(), 0);
        }
    }
    let at = point(px(200.0), px(16.0));
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_mouse_down(at, MouseButton::Middle, Modifiers::none());
    assert!(edges.borrow().is_empty());
    assert_eq!(bubbled.get(), 1);
}

#[herogpui::test]
fn capture_edges_can_be_activated_from_the_keyboard(cx: &mut gpui::TestAppContext) {
    use crate::editor::layers::Edge;

    let edges = Rc::new(RefCell::new(Vec::new()));
    let (_view, cx) = herogpui::test::open_window(cx, {
        let edges = edges.clone();
        move |_, _| CaptureEdgeSurface {
            edges,
            bubbled: Rc::new(std::cell::Cell::new(0)),
        }
    });
    cx.settle();
    for (edge, key, width, height) in [
        (Edge::Top, "enter", 400.0, 32.0),
        (Edge::Bottom, "space", 400.0, 32.0),
        (Edge::Left, "enter", 32.0, 300.0),
        (Edge::Right, "space", 32.0, 300.0),
    ] {
        cx.press("tab");
        cx.settle();
        cx.update(|window, _| {
            let scale = window.scale_factor();
            let quads = window.painted_quads();
            let border: Vec<_> = quads
                .iter()
                .filter(|quad| {
                    (quad.bounds.size.width.0 / scale - width).abs() < 0.01
                        && (quad.bounds.size.height.0 / scale - height).abs() < 0.01
                        && quad.border_widths.top.0 / scale >= 2.0
                        && quad.border_widths.right.0 / scale >= 2.0
                        && quad.border_widths.bottom.0 / scale >= 2.0
                        && quad.border_widths.left.0 / scale >= 2.0
                })
                .collect();
            let bounds = border
                .first()
                .expect("the focused strip must have a border")
                .bounds;
            let (left, top, right, bottom) = (
                bounds.left().0,
                bounds.top().0,
                bounds.right().0,
                bounds.bottom().0,
            );
            for (x, y) in [
                ((left + right) / 2.0, top + scale),
                ((left + right) / 2.0, bottom - scale),
                (left + scale, (top + bottom) / 2.0),
                (right - scale, (top + bottom) / 2.0),
            ] {
                assert!(
                    border.iter().any(|quad| {
                        let mask = quad.content_mask.bounds;
                        x >= mask.left().0
                            && x < mask.right().0
                            && y >= mask.top().0
                            && y < mask.bottom().0
                    }),
                    "the focused {edge:?} strip border must not be clipped"
                );
            }
        });
        cx.press(key);
        assert_eq!(edges.borrow_mut().pop(), Some(edge));
        assert!(edges.borrow().is_empty());
    }
}

#[test]
fn shape_halo_restrokes_six_pixels_wider() {
    assert_eq!(halo_stroke(2.0), 8.0);
    assert_eq!(halo_stroke(12.5), 18.5);
}

#[test]
fn number_halo_is_three_pixels_outside_the_badge() {
    assert_eq!(number_halo_radius("small"), 17.0);
    assert_eq!(number_halo_radius("medium"), 21.0);
    assert_eq!(number_halo_radius("large"), 27.0);
}

#[test]
fn text_halo_grows_by_half_its_stroke_on_every_side() {
    let text_box = TextBox {
        x: 10.0,
        y: 20.0,
        width: 100.0,
        height: 40.0,
        center_x: 60.0,
        center_y: 40.0,
        rotation: 0.0,
    };
    assert_eq!(text_halo_rect(&text_box), (8.0, 18.0, 104.0, 44.0));
}

#[test]
fn circle_halo_follows_the_circle() {
    let circle = Annotation::Circle {
        id: "c".into(),
        x: 50.0,
        y: 60.0,
        radius: 30.0,
        stroke: "#ff0000".into(),
        stroke_width: 4.0,
        fill: None,
    };
    let Annotation::Circle {
        radius,
        stroke_width,
        ..
    } = &circle
    else {
        unreachable!();
    };
    assert!(ellipse_stroke_path(
        50.0,
        60.0,
        *radius as f32,
        *radius as f32,
        1.0,
        halo_stroke(*stroke_width),
    )
    .is_some());
    assert_eq!(halo_stroke(*stroke_width), 10.0);
}

#[test]
fn arrow_halo_reuses_the_arrow_path() {
    let points = [0.0, 0.0, 100.0, 0.0];
    let geometry = arrow_geometry(&points, Some("double"), None, 4.0);
    assert!(geometry.double);
    assert!(geometry.control.is_none());
    assert_eq!(geometry.head_length, 20.0);
    assert_eq!(geometry.start.x, 0.0);
    assert_eq!(geometry.end.x, 100.0);
}

#[test]
fn crop_hint_sits_centred_below_the_box() {
    let (left, top, width) = crop_hint_layout(40.0, 60.0, 200.0, 120.0, 800.0, 600.0);
    assert_eq!(left + width * 0.5, 140.0);
    assert_eq!(top, 190.0);
    assert_eq!(width, CROP_HINT_EST_WIDTH);
}

#[test]
fn crop_hint_clamps_near_edges_and_flips_when_bottom_is_tight() {
    let (left, top, width) = crop_hint_layout(740.0, 200.0, 50.0, 100.0, 800.0, 600.0);
    assert!(left + width <= 800.0 - CROP_HINT_EDGE_PAD + 0.01);
    assert_eq!(top, 310.0);

    let (_, flipped_top, _) = crop_hint_layout(100.0, 500.0, 200.0, 95.0, 800.0, 600.0);
    assert_eq!(flipped_top, 500.0 - CROP_HINT_GAP - CROP_HINT_HEIGHT);

    let (_, inside_top, _) = crop_hint_layout(100.0, 0.0, 200.0, 600.0, 800.0, 600.0);
    assert_eq!(inside_top, 600.0 - CROP_HINT_GAP - CROP_HINT_HEIGHT);
}

struct CropOverlaySurface {
    snapshot: SnapshotCell,
    bounds: Rc<RefCell<Option<gpui::Bounds<Pixels>>>>,
    scroll: ScrollHandle,
}

impl Render for CropOverlaySurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = div().size_full().child(EditorCanvas::new(
            self.snapshot.clone(),
            self.bounds.clone(),
            self.scroll.clone(),
            None,
        ));
        crate::ui::window_root::focus_root(content, window, cx)
    }
}

#[herogpui::test]
fn crop_overlay_paints_above_annotations_with_thin_neutral_chrome(cx: &mut gpui::TestAppContext) {
    let base_image = std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![
        image::Frame::new(image::RgbaImage::from_pixel(
            200,
            160,
            image::Rgba([40, 40, 40, 255]),
        ))
    ]));
    let snapshot = Rc::new(RefCell::new(CanvasSnapshot {
        image: Some(base_image),
        image_tiles: Vec::new(),
        redact_patches: std::collections::HashMap::new(),
        image_width: 200.0,
        image_height: 160.0,
        image_opaque: true,
        zoom: 1.0,
        annotations: Vec::new(),
        draft: None,
        tool: Tool::Crop,
        color_hex: "#ff0000".into(),
        stroke_width: 4.0,
        crop: Some((30.0, 20.0, 100.0, 80.0)),
        wallpaper: crate::editor::wallpaper::WallpaperSettings::default(),
        frame_scale: 1.0,
        backdrop: None,
        backdrop_composite: false,
        rounded_matte: None,
        backdrop_tiles: Vec::new(),
        preview_edges: Vec::new(),
        live_background: LiveBackground::None,
        inset_color: None,
        selected: Vec::new(),
        moving: false,
        resizing: false,
        editing_text: None,
        marquee: None,
        balance_crop: None,
        layers: Vec::new(),
        spacing: 0.0,
        extra_annotations: Vec::new(),
        draft_extra: None,
        editing_callout: None,
    }));
    let (view, cx) = herogpui::test::open_window(cx, {
        let snapshot = snapshot.clone();
        move |_, _| CropOverlaySurface {
            snapshot,
            bounds: Rc::new(RefCell::new(None)),
            scroll: ScrollHandle::new(),
        }
    });
    cx.settle();
    let order_without_annotations = cx.update(|window, cx| {
        let theme = active_theme(cx);
        let scale = window.scale_factor();
        let quads = window.painted_quads();
        let crop_box = quads
            .iter()
            .find(|quad| {
                (quad.bounds.size.width.0 / scale - 100.0).abs() < 0.5
                    && (quad.bounds.size.height.0 / scale - 80.0).abs() < 0.5
                    && (quad.border_widths.top.0 / scale - 1.0).abs() < 0.1
            })
            .expect("crop box must paint with a 1px border");
        assert_ne!(
            crop_box.border_color, theme.primary,
            "crop border must be neutral rather than the accent color"
        );
        let handle_positions: std::collections::BTreeSet<(i32, i32)> = quads
            .iter()
            .filter(|quad| {
                quad.order > crop_box.order
                    && (quad.bounds.size.width.0 / scale - CROP_HANDLE_SIZE).abs() < 0.5
                    && (quad.bounds.size.height.0 / scale - CROP_HANDLE_SIZE).abs() < 0.5
                    && (quad.border_widths.top.0 / scale - 1.0).abs() < 0.1
            })
            .map(|quad| {
                assert_ne!(quad.border_color, theme.primary);
                (
                    (quad.bounds.origin.x.0 / scale).round() as i32,
                    (quad.bounds.origin.y.0 / scale).round() as i32,
                )
            })
            .collect();
        assert_eq!(handle_positions.len(), 4, "all four 8px handles must paint");
        crop_box.order
    });

    snapshot.borrow_mut().annotations = vec![
        Annotation::Rectangle {
            id: "r1".into(),
            x: 10.0,
            y: 10.0,
            width: 180.0,
            height: 140.0,
            stroke: "#ff0000".into(),
            stroke_width: 4.0,
            fill: Some("#ff0000".into()),
        },
        Annotation::Redact {
            id: "r2".into(),
            x: 20.0,
            y: 20.0,
            width: 120.0,
            height: 90.0,
            style: "blackout".into(),
            intensity: 10.0,
        },
    ];
    cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
    cx.settle();

    cx.update(|window, _| {
        let scale = window.scale_factor();
        let crop_box = window
            .painted_quads()
            .into_iter()
            .find(|quad| {
                (quad.bounds.size.width.0 / scale - 100.0).abs() < 0.5
                    && (quad.bounds.size.height.0 / scale - 80.0).abs() < 0.5
                    && (quad.border_widths.top.0 / scale - 1.0).abs() < 0.1
            })
            .expect("crop box must still paint with annotations present");
        assert!(
            crop_box.order > order_without_annotations,
            "crop overlay must paint after annotations"
        );
    });
}

#[cfg(any(target_os = "macos", windows))]
#[herogpui::test]
fn stage_patch_bounds_preserves_edges_at_fractional_scale(cx: &mut gpui::TestAppContext) {
    let image = std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![
        image::Frame::new(image::RgbaImage::from_pixel(
            140,
            157,
            image::Rgba([0, 255, 0, 255]),
        ))
    ]));
    let (_, cx) = herogpui::test::open_window(cx, |window, _| {
        window.set_scale_factor(1.333_333_3);
        CropOverlaySurface {
            snapshot: Rc::new(RefCell::new(CanvasSnapshot {
                image: None,
                image_tiles: Vec::new(),
                redact_patches: std::collections::HashMap::new(),
                image_width: 140.0,
                image_height: 157.0,
                image_opaque: true,
                zoom: 1.0,
                annotations: Vec::new(),
                draft: None,
                tool: Tool::Select,
                color_hex: "#ff0000".into(),
                stroke_width: 4.0,
                crop: None,
                wallpaper: crate::editor::wallpaper::WallpaperSettings::default(),
                frame_scale: 1.0,
                backdrop: None,
                backdrop_composite: false,
                rounded_matte: None,
                backdrop_tiles: Vec::new(),
                preview_edges: Vec::new(),
                live_background: LiveBackground::None,
                inset_color: None,
                selected: Vec::new(),
                moving: false,
                resizing: false,
                editing_text: None,
                marquee: None,
                balance_crop: None,
                layers: Vec::new(),
                spacing: 0.0,
                extra_annotations: Vec::new(),
                draft_extra: None,
                editing_callout: None,
            })),
            bounds: Rc::new(RefCell::new(None)),
            scroll: ScrollHandle::new(),
        }
    });
    cx.update(|window, _| {
        window.set_scale_factor(1.333_333_3);
        let scale = window.scale_factor();
        let patch = crate::editor::preview_raster::PatchImage {
            image: image.clone(),
            x: 0.0,
            y: 0.0,
            width: 140.0,
            height: 157.0,
        };
        for dev_left in [1i32, 7, 13, 100, 571, 787] {
            let left = px(dev_left as f32 / scale);
            let width = px(140.0 / scale);
            let top = px(200.0 / scale);
            let height = px(157.0 / scale);
            let stage = gpui::Bounds::new(gpui::point(left, top), gpui::size(width, height));
            let (visible, _) =
                annotations::stage_patch_bounds(window, stage, (0.0, 0.0, 140.0, 157.0), &patch)
                    .expect("visible patch bounds");
            assert_eq!(
                (f32::from(visible.left()) * scale).round() as i32,
                dev_left,
                "left edge clipped at dev_left={dev_left}"
            );
            assert_eq!(
                (f32::from(visible.right()) * scale).round() as i32,
                dev_left + 140,
                "right edge clipped at dev_left={dev_left}"
            );
        }
    });
}
