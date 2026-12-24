use tiny_skia::{Color, Pixmap, Rect};

use crate::editor::annotations::{Annotation, Offset};
use crate::render::canvas::Canvas;

use super::draw::*;
use super::hit_test::*;
use super::redact::*;
use super::scale::scale_to_composition;

fn test_hit_test(annotation: &Annotation, point: (f64, f64), zoom: f32) -> bool {
    hit_test_annotation(annotation, point, zoom, &mut HitTestBudget::default())
        == AnnotationHit::Hit
}

fn outline_rect(id: &str, fill: Option<&str>) -> Annotation {
    Annotation::Rectangle {
        id: id.into(),
        x: 10.0,
        y: 10.0,
        width: 100.0,
        height: 80.0,
        stroke: "#000000".into(),
        stroke_width: 2.0,
        fill: fill.map(str::to_string),
    }
}

fn u_points() -> Vec<f64> {
    vec![10.0, 10.0, 90.0, 10.0, 90.0, 90.0, 10.0, 90.0]
}

fn pen(id: &str, points: Vec<f64>) -> Annotation {
    Annotation::Pen {
        id: id.into(),
        points,
        stroke: "#000000".into(),
        stroke_width: 8.0,
    }
}

#[test]
fn hollow_and_filled_shapes_hit_their_rendered_regions() {
    let hollow = outline_rect("hollow", None);
    let filled = outline_rect("filled", Some("#ff0000"));
    assert!(!test_hit_test(&hollow, (50.0, 50.0), 1.0));
    assert!(test_hit_test(&hollow, (10.0, 50.0), 1.0));
    assert!(test_hit_test(&filled, (50.0, 50.0), 1.0));

    let hollow_circle = Annotation::Circle {
        id: "hollow-circle".into(),
        x: 50.0,
        y: 50.0,
        radius: 20.0,
        stroke: "#000000".into(),
        stroke_width: 2.0,
        fill: None,
    };
    let filled_circle = Annotation::Circle {
        id: "filled-circle".into(),
        x: 50.0,
        y: 50.0,
        radius: 20.0,
        stroke: "#000000".into(),
        stroke_width: 2.0,
        fill: Some("#ff0000".into()),
    };
    assert!(!test_hit_test(&hollow_circle, (50.0, 50.0), 1.0));
    assert!(test_hit_test(&hollow_circle, (70.0, 50.0), 1.0));
    assert!(test_hit_test(&filled_circle, (50.0, 50.0), 1.0));
}

#[test]
fn rectangle_corner_hits_match_the_rendered_one_pixel_radius() {
    let rectangle = Annotation::Rectangle {
        id: "rounded".into(),
        x: 10.0,
        y: 10.0,
        width: 20.0,
        height: 20.0,
        stroke: "#000000".into(),
        stroke_width: 0.0,
        fill: Some("#ff0000".into()),
    };
    let zoom = 10_000.0;
    assert!(!test_hit_test(&rectangle, (10.2, 10.2), zoom));
    assert!(test_hit_test(&rectangle, (10.5, 10.5), zoom));

    let mut canvas = Canvas::new(640, 640).expect("canvas");
    canvas.scale(16.0, 16.0);
    draw(&mut canvas, &rectangle);
    let alpha_at = |x: f64, y: f64| {
        let pixel = (y * 16.0).floor() as usize * 640 + (x * 16.0).floor() as usize;
        canvas.pixmap().data()[pixel * 4 + 3]
    };
    assert_eq!(alpha_at(10.2, 10.2), 0);
    assert!(alpha_at(10.5, 10.5) > 0);
}

#[test]
fn shape_selection_slop_stays_four_screen_pixels_at_each_zoom() {
    let hollow = outline_rect("hollow", None);
    assert!(test_hit_test(&hollow, (5.0, 50.0), 0.5));
    assert!(!test_hit_test(&hollow, (5.0, 50.0), 4.0));

    let line = Annotation::Line {
        id: "line".into(),
        points: [10.0, 10.0, 90.0, 90.0],
        stroke: "#000000".into(),
        stroke_width: 2.0,
    };
    assert!(test_hit_test(&line, (50.0, 45.0), 0.5));
    assert!(!test_hit_test(&line, (50.0, 45.0), 4.0));
    assert!(!test_hit_test(&line, (10.0, 90.0), 1.0));
}

#[test]
fn transparent_top_shape_does_not_hide_a_filled_shape_below_it() {
    let annotations = [
        outline_rect("filled", Some("#ff0000")),
        outline_rect("hollow", None),
    ];
    assert_eq!(
        screenshot_annotation_at(&annotations, (50.0, 50.0), 1.0).map(Annotation::id),
        Some("filled")
    );
    assert_eq!(
        screenshot_annotation_at(&annotations, (10.0, 50.0), 1.0).map(Annotation::id),
        Some("hollow")
    );

    let annotations = [
        outline_rect("filled", Some("#ff0000")),
        outline_rect("top", Some("#00ff00")),
    ];
    assert_eq!(
        screenshot_annotation_at(&annotations, (50.0, 50.0), 1.0).map(Annotation::id),
        Some("top")
    );
}

#[test]
fn pen_and_highlight_hit_tests_match_rendered_outline_and_gaps() {
    let points = u_points();
    let pen = pen("pen-u", points.clone());
    let highlight = Annotation::Highlight {
        id: "highlight-u".into(),
        points,
        fill: "#000000".into(),
        opacity: 0.5,
        stroke_width: 12.0,
    };
    let mut pen_canvas = Canvas::new(120, 120).expect("pen canvas");
    draw(&mut pen_canvas, &pen);
    let mut highlight_canvas = Canvas::new(120, 120).expect("highlight canvas");
    highlight_canvas.fill_all(Color::WHITE);
    draw(&mut highlight_canvas, &highlight);
    let pixel = |canvas: &Canvas, x: usize, y: usize| {
        let index = (y * canvas.width() as usize + x) * 4;
        let data = &canvas.pixmap().data()[index..index + 4];
        [data[0], data[1], data[2], data[3]]
    };

    assert!(pixel(&pen_canvas, 50, 10)[3] > 0);
    assert_eq!(pixel(&pen_canvas, 50, 50)[3], 0);
    assert!(test_hit_test(&pen, (50.0, 10.0), 1.0));
    assert!(!test_hit_test(&pen, (50.0, 50.0), 1.0));

    assert_ne!(pixel(&highlight_canvas, 50, 10), [255, 255, 255, 255]);
    assert_eq!(pixel(&highlight_canvas, 50, 50), [255, 255, 255, 255]);
    assert!(test_hit_test(&highlight, (50.0, 10.0), 1.0));
    assert!(!test_hit_test(&highlight, (50.0, 50.0), 1.0));
}

#[test]
fn pen_and_highlight_hit_tests_follow_the_rendered_outline() {
    let points = vec![10.0, 10.0, 90.0, 10.0, 90.0, 90.0, 10.0, 90.0];
    let pen = Annotation::Pen {
        id: "pen-u".into(),
        points: points.clone(),
        stroke: "#ff0000".into(),
        stroke_width: 8.0,
    };
    let highlight = Annotation::Highlight {
        id: "highlight-u".into(),
        points,
        fill: "#ff0000".into(),
        opacity: 0.5,
        stroke_width: 12.0,
    };
    let mut pen_canvas = Canvas::new(120, 120).expect("pen canvas");
    draw(&mut pen_canvas, &pen);
    let mut highlight_canvas = Canvas::new(120, 120).expect("highlight canvas");
    draw(&mut highlight_canvas, &highlight);
    let alpha_at = |canvas: &Canvas, x: usize, y: usize| {
        canvas.pixmap().data()[(y * canvas.width() as usize + x) * 4 + 3]
    };

    assert!(alpha_at(&pen_canvas, 50, 10) > 0);
    assert_eq!(alpha_at(&pen_canvas, 50, 50), 0);
    assert!(test_hit_test(&pen, (50.0, 10.0), 1.0));
    assert!(!test_hit_test(&pen, (50.0, 50.0), 1.0));

    assert!(alpha_at(&highlight_canvas, 50, 10) > 0);
    assert_eq!(alpha_at(&highlight_canvas, 50, 50), 0);
    assert!(test_hit_test(&highlight, (50.0, 10.0), 1.0));
    assert!(!test_hit_test(&highlight, (50.0, 50.0), 1.0));
}

#[test]
fn hit_test_budget_falls_back_to_the_legacy_bounds() {
    let points = (0..=HIT_TEST_RAW_POINT_BUDGET)
        .flat_map(|index| {
            if index % 2 == 0 {
                [10.0, 10.0]
            } else {
                [90.0, 90.0]
            }
        })
        .collect::<Vec<_>>();
    let oversized = Annotation::Pen {
        id: "oversized".into(),
        points: points.clone(),
        stroke: "#000000".into(),
        stroke_width: 2.0,
    };
    let mut budget = HitTestBudget::default();
    assert_eq!(
        screenshot_annotation_at_with_budget(&[oversized], (10.0, 90.0), 1.0, &mut budget,)
            .map(Annotation::id),
        Some("oversized")
    );
    assert_eq!(budget.raw_points, 0);
    assert_eq!(budget.outline_vertices, 0);
}

#[test]
fn confirmed_lower_hit_beats_an_indeterminate_top_bbox() {
    let points = (0..=HIT_TEST_RAW_POINT_BUDGET)
        .flat_map(|index| {
            if index % 2 == 0 {
                [10.0, 10.0]
            } else {
                [90.0, 90.0]
            }
        })
        .collect::<Vec<_>>();
    let annotations = [
        Annotation::Rectangle {
            id: "lower-fill".into(),
            x: 0.0,
            y: 80.0,
            width: 20.0,
            height: 20.0,
            stroke: "#ff0000".into(),
            stroke_width: 2.0,
            fill: Some("#ff0000".into()),
        },
        pen("over-budget-top", points),
    ];

    assert_eq!(
        screenshot_annotation_at(&annotations, (10.0, 90.0), 1.0).map(Annotation::id),
        Some("lower-fill")
    );
    assert_eq!(
        screenshot_annotation_at(&annotations[1..], (10.0, 90.0), 1.0).map(Annotation::id),
        Some("over-budget-top")
    );
}

#[test]
fn unchanged_annotation_types_keep_their_bbox_hit_priority() {
    let lower = outline_rect("lower", Some("#ff0000"));
    let text = Annotation::Text {
        id: "text".into(),
        x: 30.0,
        y: 30.0,
        text: "MMMM".into(),
        font_size: 20.0,
        fill: "#000000".into(),
        font_family: None,
        background_color: None,
        background_opacity: None,
        background_padding: None,
        background_radius: None,
        rotation: None,
    };
    let (_, _, text_right, text_bottom) = text.bounds();
    let text_point = (text_right - 0.1, text_bottom - 0.1);
    assert_eq!(
        screenshot_annotation_at(&[lower.clone(), text], text_point, 1.0).map(Annotation::id),
        Some("text")
    );

    let number = Annotation::Number {
        id: "number".into(),
        x: 60.0,
        y: 50.0,
        value: 1.0,
        display_value: "1".into(),
        fill: "#000000".into(),
        size: "small".into(),
    };
    assert_eq!(
        screenshot_annotation_at(&[lower.clone(), number], (72.0, 62.0), 1.0).map(Annotation::id),
        Some("number")
    );

    let redact = Annotation::Redact {
        id: "redact".into(),
        x: 40.0,
        y: 40.0,
        width: 30.0,
        height: 30.0,
        style: "blackout".into(),
        intensity: 5.0,
    };
    assert_eq!(
        screenshot_annotation_at(&[lower, redact], (50.0, 50.0), 1.0).map(Annotation::id),
        Some("redact")
    );
}

#[test]
fn rotated_and_padded_text_hit_tests_match_visual_box() {
    let padded = Annotation::Text {
        id: "padded".into(),
        x: 100.0,
        y: 100.0,
        text: "Hello".into(),
        font_size: 24.0,
        fill: "#ffffff".into(),
        font_family: None,
        background_color: Some("rgba(0, 0, 0, 0.75)".into()),
        background_opacity: None,
        background_padding: Some(Offset { x: 8.0, y: 4.0 }),
        background_radius: Some(4.0),
        rotation: None,
    };
    assert_eq!(
        screenshot_annotation_at(std::slice::from_ref(&padded), (94.0, 98.0), 1.0)
            .map(Annotation::id),
        Some("padded")
    );

    let rotated = Annotation::Text {
        id: "rotated".into(),
        x: 100.0,
        y: 100.0,
        text: "Wide Label".into(),
        font_size: 20.0,
        fill: "#ffffff".into(),
        font_family: None,
        background_color: None,
        background_opacity: None,
        background_padding: None,
        background_radius: None,
        rotation: Some(90.0),
    };
    let text_box = rotated.text_box().expect("text box");
    let rotated_top_tip = (
        text_box.center_x,
        text_box.center_y - text_box.width / 2.0 + 4.0,
    );
    let unrotated_right_tip = (text_box.x + text_box.width - 4.0, text_box.center_y);
    assert_eq!(
        screenshot_annotation_at(std::slice::from_ref(&rotated), rotated_top_tip, 1.0)
            .map(Annotation::id),
        Some("rotated")
    );
    assert_eq!(
        screenshot_annotation_at(std::slice::from_ref(&rotated), unrotated_right_tip, 1.0)
            .map(Annotation::id),
        None
    );
}

#[test]
fn hit_test_budget_falls_back_after_exact_outline_budget_is_spent() {
    let mut points = Vec::with_capacity(2_000);
    for step in 0..250 {
        points.extend([10.0 + step as f64 * 80.0 / 249.0, 10.0]);
    }
    for step in 0..250 {
        points.extend([90.0, 10.0 + step as f64 * 80.0 / 249.0]);
    }
    for step in 0..250 {
        points.extend([90.0 - step as f64 * 80.0 / 249.0, 90.0]);
    }
    for step in 0..250 {
        points.extend([10.0, 90.0 - step as f64 * 80.0 / 249.0]);
    }
    let outline_vertices = crate::render::annotations::pen_outline(&points, 8.0).len();
    let annotations = [pen("fallback", points.clone()), pen("exact", points)];
    let mut budget = HitTestBudget {
        raw_points: 0,
        outline_vertices: HIT_TEST_OUTLINE_VERTEX_BUDGET - outline_vertices - 1,
        curve_steps: 0,
    };

    assert_eq!(
        screenshot_annotation_at_with_budget(&annotations, (50.0, 50.0), 1.0, &mut budget)
            .map(Annotation::id),
        Some("fallback")
    );
    assert_eq!(budget.raw_points, 2_000);
    assert_eq!(budget.outline_vertices, HIT_TEST_OUTLINE_VERTEX_BUDGET);
}

#[test]
fn hit_test_budget_is_shared_across_overlapping_pen_annotations() {
    let points = (0..1_500)
        .flat_map(|index| {
            if index % 2 == 0 {
                [10.0, 10.0]
            } else {
                [90.0, 90.0]
            }
        })
        .collect::<Vec<_>>();
    let annotation = |id: &str| Annotation::Pen {
        id: id.into(),
        points: points.clone(),
        stroke: "#000000".into(),
        stroke_width: 2.0,
    };
    let annotations = [annotation("fallback"), annotation("exact")];
    let mut budget = HitTestBudget::default();

    assert_eq!(
        screenshot_annotation_at_with_budget(&annotations, (10.0, 90.0), 1.0, &mut budget)
            .map(Annotation::id),
        Some("fallback")
    );
    assert!(budget.raw_points > 0);
    assert!(budget.outline_vertices > 0);
}

#[test]
fn exhausted_curve_budget_falls_back_to_legacy_bounds() {
    let annotation = pen("stroke", u_points());
    let mut budget = HitTestBudget {
        raw_points: 0,
        outline_vertices: 0,
        curve_steps: HIT_TEST_CURVE_STEP_BUDGET,
    };
    assert_eq!(
        hit_test_annotation(&annotation, (50.0, 50.0), 1.0, &mut budget),
        AnnotationHit::Indeterminate
    );
    assert_eq!(budget.curve_steps, HIT_TEST_CURVE_STEP_BUDGET);
}

#[test]
fn adaptive_curve_hit_tracks_an_extreme_rendered_quadratic() {
    let start = (0.0, 0.0);
    let control = (5_000.0, 10_000.0);
    let end = (10_000.0, 0.0);
    let t: f64 = 0.37;
    let one = 1.0 - t;
    let point = (
        one * one * start.0 + 2.0 * one * t * control.0 + t * t * end.0,
        one * one * start.1 + 2.0 * one * t * control.1 + t * t * end.1,
    );
    let mut budget = HitTestBudget::default();
    let mut winding = 0;

    assert_eq!(
        scan_quadratic_outline(
            point,
            start,
            control,
            end,
            1.0,
            4.0,
            HIT_TEST_CURVE_MAX_DEPTH,
            &mut budget,
            &mut winding,
        ),
        Some(true)
    );
    assert!(budget.curve_steps > 1);
    assert!(budget.curve_steps < HIT_TEST_CURVE_STEP_BUDGET);
}

#[test]
fn curved_arrow_and_both_heads_hit_outside_endpoint_bounds() {
    let curved = Annotation::Arrow {
        id: "curved".into(),
        points: [10.0, 10.0, 90.0, 10.0],
        stroke: "#000000".into(),
        stroke_width: 2.0,
        arrow_style: Some("curved".into()),
        bend_offset: None,
    };
    assert!(test_hit_test(&curved, (50.0, 18.0), 1.0));
    let bounds = curved.bounds();
    assert!(18.0 > bounds.3 + 4.0);

    let double = Annotation::Arrow {
        id: "double".into(),
        points: [10.0, 10.0, 90.0, 10.0],
        stroke: "#000000".into(),
        stroke_width: 2.0,
        arrow_style: Some("double".into()),
        bend_offset: None,
    };
    assert!(test_hit_test(&double, (76.1436, 18.0), 1.0));
    assert!(test_hit_test(&double, (23.8564, 18.0), 1.0));
}

#[test]
fn arrow_bbox_gaps_and_non_finite_paths_do_not_hit() {
    let arrow = Annotation::Arrow {
        id: "diagonal".into(),
        points: [10.0, 10.0, 90.0, 90.0],
        stroke: "#000000".into(),
        stroke_width: 2.0,
        arrow_style: Some("standard".into()),
        bend_offset: None,
    };
    assert!(!test_hit_test(&arrow, (10.0, 90.0), 1.0));
    assert!(!arrow_hit_test(
        [f64::MAX, f64::MAX, -f64::MAX, -f64::MAX],
        2.0,
        Some("curved"),
        None,
        (0.0, 0.0),
        1.0,
        &mut HitTestBudget::default(),
    )
    .unwrap_or(false));
}

fn covered(canvas: &Canvas) -> usize {
    canvas
        .pixmap()
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[3] > 0)
        .count()
}

#[test]
fn a_pen_stroke_covers_pixels_along_its_path() {
    let mut canvas = Canvas::new(120, 60).expect("canvas");
    let points: Vec<f64> = (0..30).flat_map(|step| [step as f64 * 4.0, 30.0]).collect();
    draw(
        &mut canvas,
        &Annotation::Pen {
            id: "pen".into(),
            points,
            stroke: "#ff0000".into(),
            stroke_width: 4.0,
        },
    );
    assert!(covered(&canvas) > 200);
}

#[test]
fn a_blackout_redaction_fills_the_normalized_rect() {
    let mut canvas = Canvas::new(20, 20).expect("canvas");
    canvas.fill_all(Color::from_rgba8(255, 255, 255, 255));
    draw(
        &mut canvas,
        &Annotation::Redact {
            id: "redact".into(),
            x: 12.0,
            y: 12.0,
            width: -6.0,
            height: -6.0,
            style: "blackout".into(),
            intensity: 5.0,
        },
    );
    let pixel = |x: u32, y: u32| {
        let index = ((y * 20 + x) * 4) as usize;
        canvas.pixmap().data()[index]
    };
    assert_eq!(pixel(8, 8), 0);
    assert_eq!(pixel(2, 2), 255);
}

#[test]
fn screenshot_blackout_covers_fractional_boundary_pixels() {
    for (offset_x, offset_y, x, y, width, height, left, right, row) in [
        (0., 0., 8.5, 3.25, 12.3, 12.4, 8, 20, 9),
        (5.25, 4.75, 8.5, 3.25, 12.3, 12.4, 13, 25, 14),
        (0., 0., 20.8, 15.65, -12.3, -12.4, 8, 20, 9),
        (0., 0., -2.5, 3.25, 12.3, 12.4, 0, 9, 9),
        (0., 0., 8.8, 3.8, 12.3, 12.3, 8, 21, 9),
    ] {
        let mut canvas = Canvas::new(40, 32).unwrap();
        canvas.fill_all(Color::WHITE);
        canvas.translate(offset_x, offset_y);
        let blackout = Annotation::Redact {
            id: "blackout".into(),
            x,
            y,
            width,
            height,
            style: "blackout".into(),
            intensity: 5.,
        };
        draw_all_screenshot(&mut canvas, &[blackout], 1.);
        for column in left..=right {
            assert_eq!(
                    canvas.pixmap().pixel(column, row).unwrap().red(),
                    0,
                    "origin ({offset_x}, {offset_y}), rect ({x}, {y}, {width}, {height}), pixel ({column}, {row})"
                );
        }
    }
}

#[test]
fn screenshot_blackout_covers_bottom_edge_without_extending_past_it() {
    let mut canvas = Canvas::new(32, 24).unwrap();
    canvas.fill_all(Color::WHITE);
    draw_all_screenshot(
        &mut canvas,
        &[Annotation::Redact {
            id: "blackout".into(),
            x: 8.8,
            y: 3.8,
            width: 12.3,
            height: 12.3,
            style: "blackout".into(),
            intensity: 5.,
        }],
        1.,
    );
    assert_eq!(canvas.pixmap().pixel(12, 16).unwrap().red(), 0);
    assert_eq!(canvas.pixmap().pixel(12, 17).unwrap().red(), 255);
    assert_eq!(canvas.pixmap().pixel(22, 9).unwrap().red(), 255);
}

#[test]
fn empty_screenshot_blackout_does_not_paint_a_pixel() {
    for (width, height) in [(0., 12.3), (12.3, 0.)] {
        let mut canvas = Canvas::new(32, 24).unwrap();
        canvas.fill_all(Color::WHITE);
        draw_all_screenshot(
            &mut canvas,
            &[Annotation::Redact {
                id: "empty".into(),
                x: 8.8,
                y: 3.8,
                width,
                height,
                style: "blackout".into(),
                intensity: 5.,
            }],
            1.,
        );
        assert!(canvas
            .pixmap()
            .pixels()
            .iter()
            .all(|pixel| pixel.red() == 255));
    }
}

#[test]
fn screenshot_selection_follows_redaction_and_annotation_order() {
    let shape = Annotation::Rectangle {
        id: "shape".into(),
        x: 4.,
        y: 4.,
        width: 16.,
        height: 16.,
        stroke: "#ff0000".into(),
        stroke_width: 1.,
        fill: Some("#ff0000".into()),
    };
    for style in ["blackout", "pixelate", "blur"] {
        let redact = Annotation::Redact {
            id: "redact".into(),
            x: 4.,
            y: 4.,
            width: 16.,
            height: 16.,
            style: style.into(),
            intensity: 5.,
        };
        assert_eq!(
            screenshot_annotation_at(&[shape.clone(), redact.clone()], (10., 10.), 1.)
                .map(Annotation::id),
            Some("redact"),
            "{style}"
        );
        assert_eq!(
            screenshot_annotation_at(&[redact, shape.clone()], (10., 10.), 1.).map(Annotation::id),
            Some("shape"),
            "{style}"
        );
    }
}

#[test]
fn pixelating_flattens_detail_but_keeps_coverage() {
    let mut canvas = Canvas::new(32, 32).expect("canvas");
    canvas.fill_all(Color::from_rgba8(10, 20, 30, 255));
    draw(
        &mut canvas,
        &Annotation::Redact {
            id: "redact".into(),
            x: 4.0,
            y: 4.0,
            width: 24.0,
            height: 24.0,
            style: "pixelate".into(),
            intensity: 5.0,
        },
    );
    assert_eq!(covered(&canvas), 32 * 32);
}

#[test]
fn screenshot_blur_expands_with_native_scale() {
    let annotation = Annotation::Redact {
        id: "blur".into(),
        x: 16.0,
        y: 8.0,
        width: 96.0,
        height: 48.0,
        style: "blur".into(),
        intensity: 2.0,
    };
    let sample = |native_scale| {
        let mut canvas = Canvas::new(128, 64).unwrap();
        canvas.fill_all(Color::BLACK);
        canvas.fill_rect(Rect::from_xywh(64., 0., 64., 64.).unwrap(), Color::WHITE);
        draw_screenshot(&mut canvas, &annotation, native_scale);
        canvas.pixmap().pixel(54, 32).unwrap().red()
    };
    let samples = [sample(1.0), sample(1.25), sample(2.0)];
    assert!(
        samples[0] < samples[1] && samples[1] < samples[2],
        "{samples:?}"
    );
}

#[test]
fn screenshot_blur_preserves_a_tiny_solid_capture() {
    let mut canvas = Canvas::new(2, 2).unwrap();
    canvas.fill_all(Color::from_rgba8(160, 80, 40, 255));
    let before = canvas.pixmap().data().to_vec();
    draw_screenshot(
        &mut canvas,
        &Annotation::Redact {
            id: "blur".into(),
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            style: "blur".into(),
            intensity: 10.,
        },
        2.,
    );
    assert_eq!(canvas.pixmap().data(), &before);
}

#[test]
fn video_blur_matches_electron_on_translucent_clipped_regions() {
    for (x, y, width, height, samples) in [
        (
            0.,
            0.,
            128.,
            128.,
            vec![
                (0, 0, [65, 128, 192, 145]),
                (0, 64, [65, 128, 192, 161]),
                (10, 64, [63, 128, 192, 186]),
                (64, 64, [64, 128, 191, 192]),
                (127, 64, [65, 128, 192, 161]),
            ],
        ),
        (
            -10.,
            32.,
            50.,
            64.,
            vec![
                (0, 64, [65, 128, 192, 161]),
                (10, 64, [63, 128, 192, 186]),
                (39, 64, [64, 128, 191, 192]),
                (63, 64, [64, 128, 191, 128]),
            ],
        ),
        (
            96.,
            32.,
            50.,
            64.,
            vec![
                (80, 64, [64, 128, 191, 128]),
                (96, 64, [63, 127, 191, 191]),
                (112, 64, [63, 128, 191, 190]),
                (127, 64, [65, 128, 192, 161]),
            ],
        ),
    ] {
        let mut canvas = Canvas::new(128, 128).unwrap();
        canvas.fill_all(Color::from_rgba8(64, 128, 192, 128));
        draw(
            &mut canvas,
            &Annotation::Redact {
                id: "blur".into(),
                x,
                y,
                width,
                height,
                style: "blur".into(),
                intensity: 2.,
            },
        );
        let rendered = crate::editor::export::to_rgba(canvas.pixmap());
        for (sample_x, sample_y, expected) in samples {
            let actual = rendered.get_pixel(sample_x, sample_y).0;
            assert!(
                actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
                "video redaction {x},{y}, pixel {sample_x},{sample_y}: {actual:?} vs {expected:?}"
            );
        }
    }
}

#[test]
fn video_blur_matches_electron_at_opaque_canvas_edges() {
    for (x, stripe_x, samples) in [
        (-10., 0., vec![(0, 211), (10, 72), (31, 0), (39, 0)]),
        (96., 120., vec![(96, 0), (112, 38), (127, 211)]),
    ] {
        let mut canvas = Canvas::new(128, 128).unwrap();
        canvas.fill_all(Color::BLACK);
        canvas.fill_rect(
            Rect::from_xywh(stripe_x, 0., 8., 128.).unwrap(),
            Color::WHITE,
        );
        draw(
            &mut canvas,
            &Annotation::Redact {
                id: "blur".into(),
                x,
                y: 32.,
                width: 50.,
                height: 64.,
                style: "blur".into(),
                intensity: 2.,
            },
        );
        for (sample_x, expected) in samples {
            let actual = canvas.pixmap().pixel(sample_x, 64).unwrap().red();
            assert!(
                actual.abs_diff(expected) <= 3,
                "pixel {sample_x}: {actual} vs {expected}"
            );
        }
    }
}

#[test]
fn video_blur_keeps_its_apparent_size_at_preview_scale() {
    let render = |scale: f32| {
        let side = (128. * scale).round() as u32;
        let mut canvas = Canvas::new(side, side).unwrap();
        canvas.scale(scale, scale);
        canvas.fill_all(Color::BLACK);
        canvas.fill_rect(Rect::from_xywh(0., 0., 8., 128.).unwrap(), Color::WHITE);
        draw(
            &mut canvas,
            &Annotation::Redact {
                id: "blur".into(),
                x: -10.,
                y: 32.,
                width: 50.,
                height: 64.,
                style: "blur".into(),
                intensity: 2.,
            },
        );
        canvas
    };
    let full = render(1.);
    let half = render(0.5);
    for x in [0, 2, 4, 6, 8, 10, 12, 16, 19] {
        let actual = half.pixmap().pixel(x, 32).unwrap().red();
        let left = full.pixmap().pixel(x * 2, 64).unwrap().red();
        let right = full.pixmap().pixel(x * 2 + 1, 64).unwrap().red();
        let expected = (u16::from(left) + u16::from(right)).div_ceil(2) as u8;
        assert!(
            actual.abs_diff(expected) <= 8,
            "pixel {x}: {actual} vs {expected}"
        );
    }
}

#[test]
fn screenshot_blur_matches_electron_on_translucent_clipped_regions() {
    for (x, y, width, height, samples) in [
        (
            32.,
            32.,
            64.,
            64.,
            vec![
                (32, 64, [63, 128, 191, 223]),
                (64, 64, [64, 128, 191, 224]),
                (95, 64, [63, 128, 191, 223]),
                (20, 64, [64, 128, 191, 128]),
            ],
        ),
        (
            -10.,
            32.,
            50.,
            64.,
            vec![
                (0, 64, [65, 128, 191, 208]),
                (10, 64, [65, 129, 192, 220]),
                (39, 64, [64, 128, 191, 224]),
                (50, 64, [64, 128, 191, 128]),
            ],
        ),
        (
            96.,
            32.,
            50.,
            64.,
            vec![
                (96, 64, [63, 128, 191, 223]),
                (112, 64, [63, 127, 190, 223]),
                (127, 64, [65, 128, 191, 208]),
                (80, 64, [64, 128, 191, 128]),
            ],
        ),
        (
            0.,
            0.,
            128.,
            128.,
            vec![
                (0, 0, [65, 128, 191, 200]),
                (64, 64, [64, 128, 191, 224]),
                (127, 64, [65, 128, 191, 208]),
            ],
        ),
    ] {
        let mut canvas = Canvas::new(128, 128).unwrap();
        canvas.fill_all(Color::from_rgba8(64, 128, 192, 128));
        draw_screenshot(
            &mut canvas,
            &Annotation::Redact {
                id: "blur".into(),
                x,
                y,
                width,
                height,
                style: "blur".into(),
                intensity: 2.,
            },
            1.,
        );
        let rendered = crate::editor::export::to_rgba(canvas.pixmap());
        for (sample_x, sample_y, expected) in samples {
            let actual = rendered.get_pixel(sample_x, sample_y).0;
            assert!(
                actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
                "redaction {x},{y}, pixel {sample_x},{sample_y}: {actual:?} vs {expected:?}"
            );
        }
    }
}

#[test]
fn screenshot_blur_approximates_electron_edge_profiles() {
    for (intensity, native_scale, expected) in [
        (1., 1., [0, 2, 33, 140, 234, 254, 255]),
        (2., 1., [2, 30, 73, 134, 192, 231, 254]),
        (2., 1.25, [6, 43, 83, 132, 180, 217, 250]),
        (4., 1., [28, 71, 99, 131, 162, 189, 229]),
        (5., 1., [42, 81, 105, 130, 155, 178, 216]),
        (4., 2., [69, 98, 113, 129, 145, 160, 188]),
    ] {
        let mut canvas = Canvas::new(512, 512).unwrap();
        canvas.fill_all(Color::BLACK);
        canvas.fill_rect(Rect::from_xywh(256., 0., 256., 512.).unwrap(), Color::WHITE);
        draw_screenshot(
            &mut canvas,
            &Annotation::Redact {
                id: "blur".into(),
                x: 128.,
                y: 128.,
                width: 256.,
                height: 256.,
                style: "blur".into(),
                intensity,
            },
            native_scale,
        );
        for (offset, expected) in [-20, -10, -5, 0, 5, 10, 20].into_iter().zip(expected) {
            let actual = canvas
                .pixmap()
                .pixel((256 + offset) as u32, 256)
                .unwrap()
                .red();
            assert!(
                    actual.abs_diff(expected) <= 3,
                    "intensity={intensity}, scale={native_scale}, offset={offset}: {actual} vs {expected}"
                );
        }
    }
}

#[test]
fn screenshot_blur_uses_electrons_padded_source_bounds() {
    for (stripe_x, stripe_width, expected) in
        [(0., 32., [0, 0, 0, 0, 0]), (32., 8., [32, 26, 14, 1, 0])]
    {
        let mut canvas = Canvas::new(128, 128).unwrap();
        canvas.fill_all(Color::BLACK);
        canvas.fill_rect(
            Rect::from_xywh(stripe_x, 0., stripe_width, 128.).unwrap(),
            Color::WHITE,
        );
        draw_screenshot(
            &mut canvas,
            &Annotation::Redact {
                id: "blur".into(),
                x: 48.,
                y: 32.,
                width: 32.,
                height: 64.,
                style: "blur".into(),
                intensity: 2.,
            },
            1.,
        );
        for (x, expected) in [48, 49, 52, 60, 79].into_iter().zip(expected) {
            let actual = canvas.pixmap().pixel(x, 64).unwrap().red();
            assert!(
                actual.abs_diff(expected) <= 3,
                "stripe at {stripe_x}, pixel {x}: {actual} vs {expected}"
            );
        }
    }
}

#[test]
fn pixelation_weights_partial_source_pixels_by_their_coverage() {
    let mut source = Pixmap::new(3, 1).unwrap();
    source
        .data_mut()
        .copy_from_slice(&[0, 0, 0, 255, 0, 0, 0, 255, 255, 120, 60, 255]);
    let reduced = downsample(&source, 2, 1).unwrap();
    assert_eq!(reduced.data(), &[0, 0, 0, 255, 170, 80, 40, 255]);
}

#[test]
fn pixelation_averages_aligned_blocks_without_changing_channels() {
    let mut source = Pixmap::new(4, 4).unwrap();
    for (index, pixel) in source
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let x = index % 4;
        let y = index / 4;
        pixel.copy_from_slice(&[(x * 50) as u8, (y * 50) as u8, ((x + y) * 20) as u8, 255]);
    }
    assert_eq!(
        downsample(&source, 2, 2).unwrap().data(),
        &[25, 25, 20, 255, 125, 25, 60, 255, 25, 125, 60, 255, 125, 125, 100, 255]
    );
}

#[test]
fn screenshot_pixelation_keeps_its_block_grid_across_cropped_surfaces() {
    let mut source = Pixmap::new(53, 41).unwrap();
    for (index, pixel) in source
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let x = index % 53;
        let y = index / 53;
        let alpha = ((x * 11 + y * 7) % 256) as u8;
        *pixel = [alpha / 2, (x as u8).min(alpha), (y as u8).min(alpha), alpha];
    }

    for (x, y, width, height) in [(3.25, 7.5, 42., 27.), (-7.25, -3.5, 43., 37.)] {
        let mut full = Canvas::from_pixmap(source.clone());
        let full_region = clamp_region(&full, x, y, width, height).unwrap();
        let (left, top) = (full_region.device_x, full_region.device_y);
        let right = left + full_region.device_width as i32;
        let bottom = top + full_region.device_height as i32;
        pixelate_screenshot(&mut full, x, y, width, height, 8.);

        for (tile_x, tile_y, tile_width, tile_height) in
            [(0, 0, 29, 25), (15, 11, 28, 27), (27, 21, 26, 20)]
        {
            let rect =
                tiny_skia::IntRect::from_xywh(tile_x, tile_y, tile_width, tile_height).unwrap();
            let mut tile = Canvas::from_pixmap(source.clone_rect(rect).unwrap());
            tile.translate(-(tile_x as f32), -(tile_y as f32));
            let Some(region) = clamp_region(&tile, x, y, width, height) else {
                continue;
            };
            pixelate_screenshot_region(&mut tile, region, 8., (left - tile_x, top - tile_y));

            let mut checked = 0;
            for py in top.max(tile_y)..bottom.min(tile_y + tile_height as i32) {
                for px in left.max(tile_x)..right.min(tile_x + tile_width as i32) {
                    let block_left = left + ((px - left) / 8) * 8;
                    let block_top = top + ((py - top) / 8) * 8;
                    if block_left < tile_x
                        || block_top < tile_y
                        || (block_left + 8).min(right) > tile_x + tile_width as i32
                        || (block_top + 8).min(bottom) > tile_y + tile_height as i32
                    {
                        continue;
                    }
                    assert_eq!(
                        tile.pixmap()
                            .pixel((px - tile_x) as u32, (py - tile_y) as u32),
                        full.pixmap().pixel(px as u32, py as u32),
                        "tile ({tile_x}, {tile_y}), pixel ({px}, {py}), region ({x}, {y})"
                    );
                    checked += 1;
                }
            }
            assert!(checked > 0);
        }
    }
}

#[test]
fn screenshot_redactions_replay_inside_a_cropped_surface() {
    let mut source = Pixmap::new(240, 200).unwrap();
    for (index, pixel) in source
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let x = index % 240;
        let y = index / 240;
        let alpha = ((x * 11 + y * 7) % 256) as u8;
        *pixel = [alpha / 2, (x as u8).min(alpha), (y as u8).min(alpha), alpha];
    }
    for (x, y) in [(3.25, 7.5), (-7.25, -3.5)] {
        let annotations = [
            Annotation::Redact {
                id: "pixelate".into(),
                x,
                y,
                width: 210.,
                height: 180.,
                style: "pixelate".into(),
                intensity: 5.,
            },
            Annotation::Redact {
                id: "blur".into(),
                x: x + 3.,
                y: y + 2.,
                width: 200.,
                height: 170.,
                style: "blur".into(),
                intensity: 1.,
            },
        ];
        for count in 1..=annotations.len() {
            let mut full = Canvas::from_pixmap(source.clone());
            draw_all_screenshot(&mut full, &annotations[..count], 1.);
            let mut tile = Canvas::from_pixmap(
                source
                    .clone_rect(tiny_skia::IntRect::from_xywh(45, 30, 140, 130).unwrap())
                    .unwrap(),
            );
            tile.translate(-45., -30.);
            tile.set_screenshot_surface((-45, -30, 195, 170));
            draw_all_screenshot(&mut tile, &annotations[..count], 1.);
            for py in 60..130 {
                for px in 75..155 {
                    assert_eq!(
                        tile.pixmap().pixel(px - 45, py - 30),
                        full.pixmap().pixel(px, py),
                        "pixel ({px}, {py}), region ({x}, {y}), {count} effects"
                    );
                }
            }
        }
    }
}

#[test]
fn pixelation_averages_high_frequency_stripes_across_block_edges() {
    let mut source = Pixmap::new(30, 1).unwrap();
    for (x, pixel) in source
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        *pixel = [if x % 2 == 0 { 0 } else { 255 }, 0, 0, 255];
    }
    let reduced = downsample(&source, 4, 1).unwrap();
    let red: Vec<_> = reduced
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| pixel[0])
        .collect();
    assert_eq!(red, [119, 119, 136, 136]);
}

#[test]
fn pixelation_area_sampling_is_consistent_for_scaled_source_pixels() {
    let mut small = Pixmap::new(3, 3).unwrap();
    let mut large = Pixmap::new(6, 6).unwrap();
    for y in 0..3 {
        for x in 0..3 {
            let color = [(x * 60) as u8, (y * 50) as u8, ((x + y) * 30) as u8, 255];
            let offset = ((y * 3 + x) * 4) as usize;
            small.data_mut()[offset..offset + 4].copy_from_slice(&color);
            for dy in 0..2 {
                for dx in 0..2 {
                    let offset = (((y * 2 + dy) * 6 + x * 2 + dx) * 4) as usize;
                    large.data_mut()[offset..offset + 4].copy_from_slice(&color);
                }
            }
        }
    }
    assert_eq!(
        downsample(&small, 2, 2).unwrap().data(),
        downsample(&large, 2, 2).unwrap().data()
    );
}

#[test]
fn pixelation_uses_the_same_nearest_boundaries_at_each_position() {
    let mut source = Pixmap::new(30, 1).unwrap();
    for (x, pixel) in source
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let red = match x {
            0..=7 => 10,
            8..=14 => 20,
            15..=22 => 30,
            _ => 40,
        };
        *pixel = [red, 0, 0, 255];
    }
    let mut canvas = Canvas::new(160, 1).unwrap();
    for x in [1., 105.] {
        canvas.draw_pixmap(source.as_ref(), x, 0., 30., 1.);
        pixelate_region(&mut canvas, f64::from(x), 0., 30., 1., 8.);
    }
    for x in [1, 105] {
        for i in 0..30 {
            let expected = match i {
                0..=7 => 10,
                8..=14 => 19,
                15..=22 => 30,
                _ => 39,
            };
            assert_eq!(canvas.pixmap().data()[(x + i) * 4], expected, "{x}+{i}");
        }
    }
}

#[test]
fn pixelation_preserves_nearest_block_samples_for_varied_sizes() {
    for (width, height, block) in [(7, 5, 2), (30, 11, 8), (47, 23, 6), (64, 32, 8)] {
        let mut source = Pixmap::new(width, height).unwrap();
        for (index, pixel) in source
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let x = index % width as usize;
            let y = index / width as usize;
            pixel.copy_from_slice(&[
                (x * 13 % 256) as u8,
                (y * 31 % 256) as u8,
                ((x + y) * 7 % 256) as u8,
                255,
            ]);
        }
        let small_width = (width as f32 / block as f32).round().max(1.0) as u32;
        let small_height = (height as f32 / block as f32).round().max(1.0) as u32;
        let small = downsample(&source, small_width, small_height).unwrap();
        let mut canvas = Canvas::new(width + 4, height + 4).unwrap();
        canvas.draw_pixmap(source.as_ref(), 2.0, 2.0, width as f32, height as f32);
        pixelate_region(
            &mut canvas,
            2.0,
            2.0,
            width as f64,
            height as f64,
            block as f64,
        );
        for y in 0..height {
            for x in 0..width {
                let sx = (((2 * x + 1) * small_width - 1) / (2 * width)) as usize;
                let sy = (((2 * y + 1) * small_height - 1) / (2 * height)) as usize;
                let expected = (sy * small_width as usize + sx) * 4;
                let actual = (((y + 2) * (width + 4) + x + 2) * 4) as usize;
                assert_eq!(
                    &canvas.pixmap().data()[actual..actual + 4],
                    &small.data()[expected..expected + 4],
                    "{width}x{height}, {x},{y}"
                );
            }
        }
    }
}

#[test]
fn fractional_pixelation_covers_the_last_partially_selected_pixel() {
    let mut canvas = Canvas::new(12, 12).unwrap();
    canvas.fill_all(Color::from_rgba8(0, 0, 0, 255));
    canvas.fill_rect(
        Rect::from_xywh(9., 9., 1., 1.).unwrap(),
        Color::from_rgba8(255, 255, 255, 255),
    );

    pixelate_region(&mut canvas, 1.5, 1.5, 8., 8., 8.);

    let offset = (9 * 12 + 9) * 4;
    assert!(canvas.pixmap().data()[offset] < 255);
}

#[test]
fn fractional_blur_covers_the_last_partially_selected_pixel() {
    let mut canvas = Canvas::new(12, 12).unwrap();
    canvas.fill_all(Color::from_rgba8(0, 0, 0, 255));
    canvas.fill_rect(
        Rect::from_xywh(9., 9., 1., 1.).unwrap(),
        Color::from_rgba8(255, 255, 255, 255),
    );

    blur_region(&mut canvas, 1.5, 1.5, 8., 8., 2., false);

    let offset = (9 * 12 + 9) * 4;
    assert!(canvas.pixmap().data()[offset] < 255);
}

#[test]
fn fractional_redaction_regions_clip_after_scaling() {
    let mut canvas = Canvas::new(100, 100).unwrap();
    for (x, y, width, height, expected) in [
        (10.5, 20.5, 8., 8., (10, 20, 9, 9)),
        (-0.5, -0.5, 8., 8., (0, 0, 8, 8)),
        (95.5, 96.5, 8., 8., (95, 96, 5, 4)),
    ] {
        let region = clamp_region(&canvas, x, y, width, height).unwrap();
        assert_eq!(
            (
                region.device_x,
                region.device_y,
                region.device_width,
                region.device_height
            ),
            expected
        );
    }
    canvas.scale(2., 2.);
    let region = clamp_region(&canvas, 10.25, 20.25, 8., 8.).unwrap();
    assert_eq!(
        (
            region.device_x,
            region.device_y,
            region.device_width,
            region.device_height
        ),
        (20, 40, 17, 17)
    );
    assert!(clamp_region(&canvas, 10.25, 20.25, 0., 8.).is_none());
    assert!(clamp_region(&canvas, 10.25, 20.25, 8., 0.).is_none());
}

#[test]
fn scaling_moves_every_coordinate_into_composition_space() {
    let scaled = scale_to_composition(
        &Annotation::Line {
            id: "line".into(),
            points: [1.0, 2.0, 3.0, 4.0],
            stroke: "#000".into(),
            stroke_width: 2.0,
        },
        2.0,
        4.0,
    );
    let Annotation::Line {
        points,
        stroke_width,
        ..
    } = scaled
    else {
        panic!("expected line");
    };
    assert_eq!(points, [2.0, 8.0, 6.0, 16.0]);
    assert_eq!(stroke_width, 6.0);
}

#[test]
fn a_circle_scales_by_the_average_axis_factor() {
    let scaled = scale_to_composition(
        &Annotation::Circle {
            id: "circle".into(),
            x: 10.0,
            y: 10.0,
            radius: 5.0,
            stroke: "#000".into(),
            stroke_width: 2.0,
            fill: None,
        },
        2.0,
        4.0,
    );
    let Annotation::Circle { x, y, radius, .. } = scaled else {
        panic!("expected circle");
    };
    assert_eq!((x, y, radius), (20.0, 40.0, 15.0));
}

#[test]
fn an_arrow_head_is_drawn_at_the_tip() {
    let mut canvas = Canvas::new(80, 80).expect("canvas");
    draw(
        &mut canvas,
        &Annotation::Arrow {
            id: "arrow".into(),
            points: [10.0, 40.0, 70.0, 40.0],
            stroke: "#00ff00".into(),
            stroke_width: 3.0,
            arrow_style: None,
            bend_offset: None,
        },
    );
    let index = |x: u32, y: u32| ((y * 80 + x) * 4 + 3) as usize;
    // The wings splay back from the tip at 30 degrees, so the rows well
    // above and below the shaft are only covered near the head.
    let data = canvas.pixmap().data();
    assert!(data[index(58, 33)] > 0, "upper wing");
    assert!(data[index(58, 47)] > 0, "lower wing");
    assert_eq!(data[index(20, 33)], 0, "no wing at the tail");
}
