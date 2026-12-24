use crate::editor::annotations::{
    arrow_curve_control, arrow_head_points, arrow_head_size, normalize_rect, Annotation, Offset,
};
use crate::render::freehand::{self, Vec2};

use super::draw::{screenshot_paints, ScreenshotPaint};

pub(super) const HIT_TEST_RAW_POINT_BUDGET: usize = 4_096;
pub(super) const HIT_TEST_OUTLINE_VERTEX_BUDGET: usize = 65_536;
pub(super) const HIT_TEST_CURVE_STEP_BUDGET: usize = 262_144;
const HIT_TEST_CURVE_FLATNESS_SCREEN_PX: f64 = 0.25;
pub(super) const HIT_TEST_CURVE_MAX_DEPTH: u8 = 16;

pub fn screenshot_annotation_at(
    annotations: &[Annotation],
    point: (f64, f64),
    zoom: f32,
) -> Option<&Annotation> {
    screenshot_annotation_at_with_budget(annotations, point, zoom, &mut HitTestBudget::default())
}

#[derive(Default)]
pub(super) struct HitTestBudget {
    pub(super) raw_points: usize,
    pub(super) outline_vertices: usize,
    pub(super) curve_steps: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AnnotationHit {
    Hit,
    Miss,
    Indeterminate,
}

impl HitTestBudget {
    fn charge(&mut self, raw_points: usize, outline_vertices: usize) -> bool {
        if raw_points > HIT_TEST_RAW_POINT_BUDGET.saturating_sub(self.raw_points)
            || outline_vertices
                > HIT_TEST_OUTLINE_VERTEX_BUDGET.saturating_sub(self.outline_vertices)
        {
            return false;
        }
        self.raw_points += raw_points;
        self.outline_vertices += outline_vertices;
        true
    }

    fn spend_curve_step(&mut self) -> bool {
        if self.curve_steps == HIT_TEST_CURVE_STEP_BUDGET {
            return false;
        }
        self.curve_steps += 1;
        true
    }
}

pub(super) fn screenshot_annotation_at_with_budget<'a>(
    annotations: &'a [Annotation],
    point: (f64, f64),
    zoom: f32,
    budget: &mut HitTestBudget,
) -> Option<&'a Annotation> {
    let mut fallback = None;
    for annotation in screenshot_paints(annotations.iter())
        .into_iter()
        .rev()
        .map(ScreenshotPaint::annotation)
    {
        match hit_test_annotation(annotation, point, zoom, budget) {
            AnnotationHit::Hit => return Some(annotation),
            AnnotationHit::Miss => {}
            AnnotationHit::Indeterminate if fallback.is_none() => fallback = Some(annotation),
            AnnotationHit::Indeterminate => {}
        }
    }
    fallback
}

pub(super) fn hit_test_annotation(
    annotation: &Annotation,
    point: (f64, f64),
    zoom: f32,
    budget: &mut HitTestBudget,
) -> AnnotationHit {
    match annotation {
        Annotation::Rectangle {
            x,
            y,
            width,
            height,
            stroke_width,
            fill,
            ..
        } => {
            let (left, top, width, height) = normalize_rect(*x, *y, *width, *height);
            let fill = fill
                .as_deref()
                .is_some_and(|fill| !fill.eq_ignore_ascii_case("none"));
            if rounded_rectangle_hit(
                point,
                (left, top, width, height),
                1.0,
                fill,
                stroke_width.abs() / 2.0 + 4.0 / zoom.max(0.01) as f64,
            ) {
                AnnotationHit::Hit
            } else {
                AnnotationHit::Miss
            }
        }
        Annotation::Circle {
            x,
            y,
            radius,
            stroke_width,
            fill,
            ..
        } => {
            if *radius <= 0.0 {
                return AnnotationHit::Miss;
            }
            let distance = (point.0 - x).hypot(point.1 - y);
            if fill
                .as_deref()
                .is_some_and(|fill| !fill.eq_ignore_ascii_case("none"))
                && distance <= *radius
            {
                return AnnotationHit::Hit;
            }
            if (distance - radius).abs() <= stroke_width.abs() / 2.0 + 4.0 / zoom.max(0.01) as f64 {
                AnnotationHit::Hit
            } else {
                AnnotationHit::Miss
            }
        }
        Annotation::Line {
            points,
            stroke_width,
            ..
        } => {
            if distance_to_segment(point, (points[0], points[1]), (points[2], points[3]))
                <= stroke_width.abs() / 2.0 + 4.0 / zoom.max(0.01) as f64
            {
                AnnotationHit::Hit
            } else {
                AnnotationHit::Miss
            }
        }
        Annotation::Arrow {
            points,
            stroke_width,
            arrow_style,
            bend_offset,
            ..
        } => match arrow_hit_test(
            *points,
            *stroke_width,
            arrow_style.as_deref(),
            *bend_offset,
            point,
            zoom,
            budget,
        ) {
            Some(true) => AnnotationHit::Hit,
            Some(false) => AnnotationHit::Miss,
            None => legacy_indeterminate_annotation_hit(annotation, point),
        },
        Annotation::Pen {
            points,
            stroke_width,
            ..
        } => hit_test_pen(points, *stroke_width, point, zoom, budget),
        Annotation::Highlight {
            points,
            stroke_width,
            ..
        } => hit_test_highlight(points, *stroke_width, point, zoom, budget),
        Annotation::Text { .. } => hit_test_text(annotation, point),
        _ => legacy_annotation_hit(annotation, point),
    }
}

fn hit_test_text(annotation: &Annotation, point: (f64, f64)) -> AnnotationHit {
    let Some(text_box) = annotation.text_box() else {
        return AnnotationHit::Miss;
    };
    let dx = point.0 - text_box.center_x;
    let dy = point.1 - text_box.center_y;
    let (sin, cos) = (-text_box.rotation.to_radians()).sin_cos();
    let local_x = text_box.center_x + dx * cos - dy * sin;
    let local_y = text_box.center_y + dx * sin + dy * cos;
    if local_x >= text_box.x
        && local_x <= text_box.x + text_box.width
        && local_y >= text_box.y
        && local_y <= text_box.y + text_box.height
    {
        AnnotationHit::Hit
    } else {
        AnnotationHit::Miss
    }
}

fn hit_test_pen(
    points: &[f64],
    stroke_width: f64,
    point: (f64, f64),
    zoom: f32,
    budget: &mut HitTestBudget,
) -> AnnotationHit {
    let samples = points.len() / 2;
    if !budget.charge(samples, 0) {
        return legacy_pen_bounds_hit(points, point);
    }
    if !stroke_width.is_finite()
        || stroke_width <= 0.0
        || !point.0.is_finite()
        || !point.1.is_finite()
        || points
            .as_chunks::<2>()
            .0
            .iter()
            .any(|pair| !pair[0].is_finite() || !pair[1].is_finite())
    {
        return legacy_pen_bounds_hit(points, point);
    }
    let Some((left, top, right, bottom)) = point_bounds(points) else {
        return AnnotationHit::Miss;
    };
    let slop = 4.0 / f64::from(zoom.max(0.01));
    let radius = stroke_width * 1.5 + slop;
    if point.0 < left - radius
        || point.0 > right + radius
        || point.1 < top - radius
        || point.1 > bottom + radius
    {
        return AnnotationHit::Miss;
    }
    let remaining_outline = HIT_TEST_OUTLINE_VERTEX_BUDGET - budget.outline_vertices;
    if remaining_outline == 0 {
        return legacy_pen_bounds_hit(points, point);
    }
    let Some(outline) = freehand::stroke_outline_limited(
        points,
        &freehand::Options::for_pen(stroke_width),
        remaining_outline,
    ) else {
        budget.outline_vertices = HIT_TEST_OUTLINE_VERTEX_BUDGET;
        return legacy_pen_bounds_hit(points, point);
    };
    budget.outline_vertices += outline.len();
    match pen_outline_hit(&outline, point, slop, zoom, budget) {
        Some(true) => AnnotationHit::Hit,
        Some(false) => AnnotationHit::Miss,
        None => legacy_pen_bounds_hit(points, point),
    }
}

fn hit_test_highlight(
    points: &[f64],
    stroke_width: f64,
    point: (f64, f64),
    zoom: f32,
    budget: &mut HitTestBudget,
) -> AnnotationHit {
    let samples = points.len() / 2;
    let Some(outline_bound) = samples.checked_mul(2) else {
        return legacy_highlight_bounds_hit(points, point);
    };
    if !budget.charge(samples, 0) {
        return legacy_highlight_bounds_hit(points, point);
    }
    if !point.0.is_finite()
        || !point.1.is_finite()
        || !stroke_width.is_finite()
        || points
            .as_chunks::<2>()
            .0
            .iter()
            .any(|pair| !pair[0].is_finite() || !pair[1].is_finite())
    {
        return legacy_highlight_bounds_hit(points, point);
    }
    let Some((left, top, right, bottom)) = point_bounds(points) else {
        return AnnotationHit::Miss;
    };
    let slop = 4.0 / f64::from(zoom.max(0.01));
    let radius = stroke_width.abs() / 2.0 + slop;
    if point.0 < left - radius
        || point.0 > right + radius
        || point.1 < top - radius
        || point.1 > bottom + radius
    {
        return AnnotationHit::Miss;
    }
    if !budget.charge(0, outline_bound) {
        return legacy_highlight_bounds_hit(points, point);
    }
    let outline = crate::render::annotations::highlighter_outline(points, stroke_width);
    if polygon_hit(&outline, point, slop) {
        AnnotationHit::Hit
    } else {
        AnnotationHit::Miss
    }
}

fn legacy_annotation_hit(annotation: &Annotation, point: (f64, f64)) -> AnnotationHit {
    let (left, top, right, bottom) = annotation.bounds();
    if bounds_hit(left, top, right, bottom, point) {
        AnnotationHit::Hit
    } else {
        AnnotationHit::Miss
    }
}

fn legacy_indeterminate_annotation_hit(
    annotation: &Annotation,
    point: (f64, f64),
) -> AnnotationHit {
    let (left, top, right, bottom) = annotation.bounds();
    if bounds_hit(left, top, right, bottom, point) {
        AnnotationHit::Indeterminate
    } else {
        AnnotationHit::Miss
    }
}

fn legacy_pen_bounds_hit(points: &[f64], point: (f64, f64)) -> AnnotationHit {
    if points.as_chunks::<2>().0.is_empty() {
        return if bounds_hit(0.0, 0.0, 0.0, 0.0, point) {
            AnnotationHit::Indeterminate
        } else {
            AnnotationHit::Miss
        };
    }
    if point_bounds(points)
        .is_some_and(|(left, top, right, bottom)| bounds_hit(left, top, right, bottom, point))
    {
        AnnotationHit::Indeterminate
    } else {
        AnnotationHit::Miss
    }
}

fn legacy_highlight_bounds_hit(points: &[f64], point: (f64, f64)) -> AnnotationHit {
    legacy_pen_bounds_hit(points, point)
}

fn bounds_hit(left: f64, top: f64, right: f64, bottom: f64, point: (f64, f64)) -> bool {
    const TOLERANCE: f64 = 4.0;
    point.0 >= left - TOLERANCE
        && point.0 <= right + TOLERANCE
        && point.1 >= top - TOLERANCE
        && point.1 <= bottom + TOLERANCE
}

fn point_bounds(points: &[f64]) -> Option<(f64, f64, f64, f64)> {
    let first = points.as_chunks::<2>().0.first()?;
    let (mut left, mut top, mut right, mut bottom) = (first[0], first[1], first[0], first[1]);
    for pair in points.as_chunks::<2>().0.iter().skip(1) {
        left = left.min(pair[0]);
        top = top.min(pair[1]);
        right = right.max(pair[0]);
        bottom = bottom.max(pair[1]);
    }
    Some((left, top, right, bottom))
}

fn pen_outline_hit(
    outline: &[Vec2],
    point: (f64, f64),
    slop: f64,
    zoom: f32,
    budget: &mut HitTestBudget,
) -> Option<bool> {
    let Some(first) = outline.first().copied() else {
        return Some(false);
    };
    let mut current = first;
    let mut winding = 0i32;
    for index in 0..outline.len() {
        let control = outline[index];
        let next = outline[(index + 1) % outline.len()];
        let end = ((control.0 + next.0) / 2.0, (control.1 + next.1) / 2.0);
        let hit = scan_quadratic_outline(
            point,
            current,
            control,
            end,
            slop,
            f64::from(zoom.max(0.01)),
            HIT_TEST_CURVE_MAX_DEPTH,
            budget,
            &mut winding,
        )?;
        if hit {
            return Some(true);
        }
        current = end;
    }
    if distance_to_segment(point, current, first) <= slop {
        return Some(true);
    }
    update_winding(point, current, first, &mut winding);
    Some(winding != 0)
}

pub(super) fn scan_quadratic_outline(
    point: (f64, f64),
    start: Vec2,
    control: Vec2,
    end: Vec2,
    slop: f64,
    zoom: f64,
    depth: u8,
    budget: &mut HitTestBudget,
    winding: &mut i32,
) -> Option<bool> {
    if !budget.spend_curve_step() {
        return None;
    }
    if ![
        point.0, point.1, start.0, start.1, control.0, control.1, end.0, end.1,
    ]
    .into_iter()
    .all(f64::is_finite)
    {
        return None;
    }
    let flatness = distance_to_segment(control, start, end);
    if !flatness.is_finite() {
        return None;
    }
    if flatness * zoom <= HIT_TEST_CURVE_FLATNESS_SCREEN_PX {
        let hit_radius = slop + flatness;
        if distance_to_segment(point, start, end) <= hit_radius {
            return Some(true);
        }
        update_winding(point, start, end, winding);
        return Some(false);
    }
    if depth == 0 {
        return None;
    }
    let midpoint = |a: Vec2, b: Vec2| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let start_control = midpoint(start, control);
    let control_end = midpoint(control, end);
    let center = midpoint(start_control, control_end);
    if scan_quadratic_outline(
        point,
        start,
        start_control,
        center,
        slop,
        zoom,
        depth - 1,
        budget,
        winding,
    )? {
        return Some(true);
    }
    scan_quadratic_outline(
        point,
        center,
        control_end,
        end,
        slop,
        zoom,
        depth - 1,
        budget,
        winding,
    )
}

fn polygon_hit(outline: &[Vec2], point: (f64, f64), slop: f64) -> bool {
    let Some(mut previous) = outline.last().copied() else {
        return false;
    };
    let mut winding = 0i32;
    let mut near = false;
    for current in outline.iter().copied() {
        if distance_to_segment(point, previous, current) <= slop {
            near = true;
        }
        update_winding(point, previous, current, &mut winding);
        previous = current;
    }
    near || winding != 0
}

fn update_winding(point: (f64, f64), start: (f64, f64), end: (f64, f64), winding: &mut i32) {
    if (start.1 <= point.1 && end.1 > point.1) || (start.1 > point.1 && end.1 <= point.1) {
        let cross =
            (end.0 - start.0) * (point.1 - start.1) - (point.0 - start.0) * (end.1 - start.1);
        if end.1 > start.1 && cross > 0.0 {
            *winding += 1;
        }
        if end.1 < start.1 && cross < 0.0 {
            *winding -= 1;
        }
    }
}

fn distance_to_segment(point: (f64, f64), start: (f64, f64), end: (f64, f64)) -> f64 {
    if ![point.0, point.1, start.0, start.1, end.0, end.1]
        .into_iter()
        .all(f64::is_finite)
    {
        return f64::INFINITY;
    }
    let delta = (end.0 - start.0, end.1 - start.1);
    let length_squared = delta.0 * delta.0 + delta.1 * delta.1;
    if !length_squared.is_finite() {
        return f64::INFINITY;
    }
    if length_squared == 0.0 {
        return (point.0 - start.0).hypot(point.1 - start.1);
    }
    let progress = (((point.0 - start.0) * delta.0 + (point.1 - start.1) * delta.1)
        / length_squared)
        .clamp(0.0, 1.0);
    (point.0 - (start.0 + delta.0 * progress)).hypot(point.1 - (start.1 + delta.1 * progress))
}

pub(super) fn arrow_hit_test(
    points: [f64; 4],
    stroke_width: f64,
    arrow_style: Option<&str>,
    bend: Option<Offset>,
    point: (f64, f64),
    zoom: f32,
    budget: &mut HitTestBudget,
) -> Option<bool> {
    if !points.into_iter().all(f64::is_finite)
        || !stroke_width.is_finite()
        || !point.0.is_finite()
        || !point.1.is_finite()
    {
        return Some(false);
    }
    let (x1, y1, x2, y2) = (points[0], points[1], points[2], points[3]);
    let zoom = f64::from(zoom.max(0.01));
    let hit_radius = stroke_width.abs() / 2.0 + 4.0 / zoom;
    if !hit_radius.is_finite() {
        return Some(false);
    }
    let control = arrow_curve_control(&points, arrow_style, bend);
    if let Some((control_x, control_y)) = control {
        if !control_x.is_finite() || !control_y.is_finite() {
            return Some(false);
        }
        if quadratic_stroke_hit(
            point,
            (x1, y1),
            (control_x, control_y),
            (x2, y2),
            hit_radius,
            zoom,
            16,
            budget,
        )? {
            return Some(true);
        }
    } else if distance_to_segment(point, (x1, y1), (x2, y2)) <= hit_radius {
        return Some(true);
    }

    let head_size = arrow_head_size(stroke_width);
    if !head_size.is_finite() {
        return Some(false);
    }
    let end_angle = control.map_or_else(
        || (y2 - y1).atan2(x2 - x1),
        |(control_x, control_y)| (y2 - control_y).atan2(x2 - control_x),
    );
    if arrow_head_hit(point, x2, y2, end_angle, head_size, hit_radius) {
        return Some(true);
    }
    if matches!(arrow_style, Some("double" | "double-curved")) {
        let start_angle = control.map_or_else(
            || (y1 - y2).atan2(x1 - x2),
            |(control_x, control_y)| (y1 - control_y).atan2(x1 - control_x),
        );
        return Some(arrow_head_hit(
            point,
            x1,
            y1,
            start_angle,
            head_size,
            hit_radius,
        ));
    }
    Some(false)
}

fn arrow_head_hit(
    point: (f64, f64),
    x: f64,
    y: f64,
    angle: f64,
    head_size: f64,
    hit_radius: f64,
) -> bool {
    let (left, right) = arrow_head_points(x, y, angle, head_size);
    distance_to_segment(point, (x, y), left) <= hit_radius
        || distance_to_segment(point, (x, y), right) <= hit_radius
}

fn quadratic_stroke_hit(
    point: (f64, f64),
    start: (f64, f64),
    control: (f64, f64),
    end: (f64, f64),
    hit_radius: f64,
    zoom: f64,
    depth: u8,
    budget: &mut HitTestBudget,
) -> Option<bool> {
    if !budget.spend_curve_step() {
        return None;
    }
    if ![start.0, start.1, control.0, control.1, end.0, end.1]
        .into_iter()
        .all(f64::is_finite)
    {
        return Some(false);
    }
    let min_x = start.0.min(control.0).min(end.0) - hit_radius;
    let max_x = start.0.max(control.0).max(end.0) + hit_radius;
    let min_y = start.1.min(control.1).min(end.1) - hit_radius;
    let max_y = start.1.max(control.1).max(end.1) + hit_radius;
    if point.0 < min_x || point.0 > max_x || point.1 < min_y || point.1 > max_y {
        return Some(false);
    }
    let flatness = distance_to_segment(control, start, end);
    if !flatness.is_finite() {
        return Some(false);
    }
    if flatness * zoom <= HIT_TEST_CURVE_FLATNESS_SCREEN_PX {
        return Some(distance_to_segment(point, start, end) <= hit_radius + flatness);
    }
    if depth == 0 {
        return None;
    }
    let midpoint = |a: (f64, f64), b: (f64, f64)| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let start_control = midpoint(start, control);
    let control_end = midpoint(control, end);
    let center = midpoint(start_control, control_end);
    if quadratic_stroke_hit(
        point,
        start,
        start_control,
        center,
        hit_radius,
        zoom,
        depth - 1,
        budget,
    )? {
        return Some(true);
    }
    quadratic_stroke_hit(
        point,
        center,
        control_end,
        end,
        hit_radius,
        zoom,
        depth - 1,
        budget,
    )
}

fn rounded_rectangle_hit(
    point: (f64, f64),
    rect: (f64, f64, f64, f64),
    radius: f64,
    filled: bool,
    stroke_band: f64,
) -> bool {
    let (left, top, width, height) = rect;
    if width <= 0.0 || height <= 0.0 {
        return false;
    }
    if filled && point_in_rounded_rectangle(point, rect, radius) {
        return true;
    }
    if stroke_band <= 0.0 {
        return false;
    }
    let outer = (
        left - stroke_band,
        top - stroke_band,
        width + stroke_band * 2.0,
        height + stroke_band * 2.0,
    );
    if !point_in_rounded_rectangle(point, outer, radius + stroke_band) {
        return false;
    }
    let inner = (
        left + stroke_band,
        top + stroke_band,
        width - stroke_band * 2.0,
        height - stroke_band * 2.0,
    );
    inner.2 <= 0.0
        || inner.3 <= 0.0
        || !point_in_rounded_rectangle(point, inner, (radius - stroke_band).max(0.0))
}

fn point_in_rounded_rectangle(point: (f64, f64), rect: (f64, f64, f64, f64), radius: f64) -> bool {
    let (left, top, width, height) = rect;
    if width <= 0.0
        || height <= 0.0
        || point.0 < left
        || point.0 > left + width
        || point.1 < top
        || point.1 > top + height
    {
        return false;
    }
    let radius = radius.min(width / 2.0).min(height / 2.0).max(0.0);
    if radius == 0.0 {
        return true;
    }
    let center_x = point.0.clamp(left + radius, left + width - radius);
    let center_y = point.1.clamp(top + radius, top + height - radius);
    (point.0 - center_x).hypot(point.1 - center_y) <= radius
}
