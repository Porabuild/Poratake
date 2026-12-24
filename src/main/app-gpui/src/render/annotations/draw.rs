use tiny_skia::{BlendMode, Color, FillRule, LineCap, LineJoin, PathBuilder, Rect, Stroke};

use crate::editor::annotations::{
    arrow_curve_control, arrow_head_points, arrow_head_size, normalize_rect, number_size_config,
    points_to_coordinates, redact_intensity, Annotation, Offset, DEFAULT_TEXT_FONT, TEXT_BG_RADIUS,
};
use crate::render::canvas::{circle_path, rounded_rect_path, Canvas};
use crate::render::freehand::{self, Vec2};
use crate::render::{color, text};

use super::redact::{blur_region, draw_redact, pixelate_screenshot};

pub const RECTANGLE_CORNER_RADIUS: f32 = 1.0;

#[derive(Clone, Copy, Debug)]
pub enum ScreenshotPaint<'a> {
    Annotation(&'a Annotation),
    BlackoutOverlay(&'a Annotation),
}

impl<'a> ScreenshotPaint<'a> {
    pub fn annotation(self) -> &'a Annotation {
        match self {
            Self::Annotation(annotation) | Self::BlackoutOverlay(annotation) => annotation,
        }
    }
}

pub fn screenshot_paints<'a>(
    annotations: impl Iterator<Item = &'a Annotation>,
) -> Vec<ScreenshotPaint<'a>> {
    let mut paints = Vec::with_capacity(annotations.size_hint().1.unwrap_or(0));
    for annotation in annotations {
        paints.push(ScreenshotPaint::Annotation(annotation));
        if matches!(annotation, Annotation::Redact { style, .. } if style == "blackout") {
            paints.push(ScreenshotPaint::BlackoutOverlay(annotation));
        }
    }
    paints
}

pub fn draw_all_screenshot(canvas: &mut Canvas, annotations: &[Annotation], native_scale: f64) {
    for paint in screenshot_paints(annotations.iter()) {
        draw_screenshot_paint(canvas, paint, native_scale);
    }
}

pub fn draw_screenshot_paint(canvas: &mut Canvas, paint: ScreenshotPaint<'_>, native_scale: f64) {
    match paint {
        ScreenshotPaint::Annotation(annotation) => {
            draw_screenshot(canvas, annotation, native_scale)
        }
        ScreenshotPaint::BlackoutOverlay(Annotation::Redact {
            x,
            y,
            width,
            height,
            ..
        }) => {
            let (x, y, width, height) = normalize_rect(*x, *y, *width, *height);
            if let Some(path) =
                rounded_rect_path(x as f32, y as f32, width as f32, height as f32, 2.)
            {
                canvas.fill_path(&path, Color::BLACK, FillRule::Winding);
            }
        }
        ScreenshotPaint::BlackoutOverlay(_) => {}
    }
}

pub fn draw_screenshot(canvas: &mut Canvas, annotation: &Annotation, native_scale: f64) {
    match annotation {
        Annotation::Redact {
            x,
            y,
            width,
            height,
            style,
            ..
        } if style == "blackout" => {
            let (left, top, width, height) =
                screenshot_blackout_rect(*x, *y, *width, *height, canvas.pixel_grid_origin());
            if let Some(rect) =
                Rect::from_xywh(left as f32, top as f32, width as f32, height as f32)
            {
                canvas.save();
                canvas.set_shadow(None);
                canvas.fill_rect(rect, Color::BLACK);
                canvas.restore();
            }
        }
        Annotation::Redact {
            x,
            y,
            width,
            height,
            style,
            intensity,
            ..
        } if style == "pixelate" => {
            let (x, y, width, height) = normalize_rect(*x, *y, *width, *height);
            let block = (redact_intensity(*intensity).0 * native_scale)
                .round()
                .max(1.0);
            pixelate_screenshot(canvas, x, y, width, height, block);
        }
        Annotation::Redact {
            x,
            y,
            width,
            height,
            style,
            intensity,
            ..
        } if style == "blur" => {
            let (x, y, width, height) = normalize_rect(*x, *y, *width, *height);
            let radius = (redact_intensity(*intensity).1 * native_scale)
                .round()
                .max(1.0);
            blur_region(canvas, x, y, width, height, radius, true);
        }
        _ => draw(canvas, annotation),
    }
}

pub fn screenshot_blackout_rect(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    origin: (f64, f64),
) -> (f64, f64, f64, f64) {
    let (x, y, width, height) = normalize_rect(x, y, width, height);
    let left = (x + origin.0).floor();
    let top = (y + origin.1).floor();
    if width <= 0. || height <= 0. {
        return (left - origin.0, top - origin.1, 0., 0.);
    }
    let right = (x + origin.0 + width).ceil();
    let bottom = (y + origin.1 + height).ceil();
    (left - origin.0, top - origin.1, right - left, bottom - top)
}

pub fn draw(canvas: &mut Canvas, annotation: &Annotation) {
    match annotation {
        Annotation::Pen {
            points,
            stroke,
            stroke_width,
            ..
        } => draw_pen(canvas, points, stroke, *stroke_width),
        Annotation::Highlight {
            points,
            fill,
            opacity,
            stroke_width,
            ..
        } => draw_highlight(canvas, points, fill, *opacity, *stroke_width),
        Annotation::Rectangle {
            x,
            y,
            width,
            height,
            stroke,
            stroke_width,
            fill,
            ..
        } => draw_rectangle(
            canvas,
            *x,
            *y,
            *width,
            *height,
            stroke,
            *stroke_width,
            fill.as_deref(),
        ),
        Annotation::Circle {
            x,
            y,
            radius,
            stroke,
            stroke_width,
            fill,
            ..
        } => draw_circle(
            canvas,
            *x,
            *y,
            *radius,
            stroke,
            *stroke_width,
            fill.as_deref(),
        ),
        Annotation::Line {
            points,
            stroke,
            stroke_width,
            ..
        } => draw_line(canvas, points, stroke, *stroke_width),
        Annotation::Arrow {
            points,
            stroke,
            stroke_width,
            arrow_style,
            bend_offset,
            ..
        } => draw_arrow(
            canvas,
            points,
            stroke,
            *stroke_width,
            arrow_style.as_deref(),
            *bend_offset,
        ),
        Annotation::Text { .. } => draw_text(canvas, annotation),
        Annotation::Number {
            x,
            y,
            display_value,
            fill,
            size,
            ..
        } => draw_number(canvas, *x, *y, display_value, fill, size),
        Annotation::Redact {
            x,
            y,
            width,
            height,
            style,
            intensity,
            ..
        } => draw_redact(canvas, *x, *y, *width, *height, style, *intensity),
    }
}

pub fn pen_outline(points: &[f64], stroke_width: f64) -> Vec<Vec2> {
    let coordinates = points_to_coordinates(points);
    if coordinates.is_empty() {
        return Vec::new();
    }
    freehand::stroke(&coordinates, &freehand::Options::for_pen(stroke_width))
}

pub fn freehand_segments(points: &[Vec2]) -> Vec<(Vec2, Vec2)> {
    (0..points.len())
        .map(|index| {
            let (x0, y0) = points[index];
            let (x1, y1) = points[(index + 1) % points.len()];
            ((x0, y0), ((x0 + x1) / 2.0, (y0 + y1) / 2.0))
        })
        .collect()
}

/// `drawFreehandPath` — the outline is closed with quadratic segments through
/// each pair's midpoint, exactly as `getSvgPathFromStroke` builds it.
fn freehand_path(points: &[Vec2]) -> Option<tiny_skia::Path> {
    if points.is_empty() {
        return None;
    }
    let mut builder = PathBuilder::new();
    builder.move_to(points[0].0 as f32, points[0].1 as f32);
    for (control, end) in freehand_segments(points) {
        builder.quad_to(
            control.0 as f32,
            control.1 as f32,
            end.0 as f32,
            end.1 as f32,
        );
    }
    builder.close();
    builder.finish()
}

fn draw_pen(canvas: &mut Canvas, points: &[f64], stroke: &str, stroke_width: f64) {
    let outline = pen_outline(points, stroke_width);
    let Some(path) = freehand_path(&outline) else {
        return;
    };
    canvas.save();
    canvas.fill_path(
        &path,
        color::parse_or(stroke, Color::BLACK),
        FillRule::Winding,
    );
    canvas.restore();
}

pub fn highlighter_outline(points: &[f64], stroke_width: f64) -> Vec<Vec2> {
    let coordinates = points_to_coordinates(points);
    if coordinates.len() < 2 {
        return Vec::new();
    }
    let half_width = stroke_width / 2.0;
    let mut upper: Vec<Vec2> = Vec::with_capacity(coordinates.len());
    let mut lower: Vec<Vec2> = Vec::with_capacity(coordinates.len());

    for index in 0..coordinates.len() {
        let (x, y) = coordinates[index];
        let (mut dx, mut dy) = (0.0, 1.0);
        if index < coordinates.len() - 1 {
            let (next_x, next_y) = coordinates[index + 1];
            let length = ((next_x - x).powi(2) + (next_y - y).powi(2)).sqrt();
            if length > 0.0 {
                dx = -(next_y - y) / length;
                dy = (next_x - x) / length;
            }
        } else if index > 0 {
            let (previous_x, previous_y) = coordinates[index - 1];
            let length = ((x - previous_x).powi(2) + (y - previous_y).powi(2)).sqrt();
            if length > 0.0 {
                dx = -(y - previous_y) / length;
                dy = (x - previous_x) / length;
            }
        }
        upper.push((x + dx * half_width, y + dy * half_width));
        lower.push((x - dx * half_width, y - dy * half_width));
    }

    upper.extend(lower.iter().rev());
    upper
}

fn draw_highlight(
    canvas: &mut Canvas,
    points: &[f64],
    fill: &str,
    opacity: f64,
    stroke_width: f64,
) {
    let outline = highlighter_outline(points, stroke_width);
    let Some((first, rest)) = outline.split_first() else {
        return;
    };

    let mut builder = PathBuilder::new();
    builder.move_to(first.0 as f32, first.1 as f32);
    for point in rest {
        builder.line_to(point.0 as f32, point.1 as f32);
    }
    builder.close();
    let Some(path) = builder.finish() else {
        return;
    };

    canvas.save();
    let previous_alpha = canvas.global_alpha();
    canvas.set_global_alpha(previous_alpha * opacity as f32);
    canvas.fill_path_blended(
        &path,
        color::parse_or(fill, Color::BLACK),
        FillRule::Winding,
        BlendMode::Multiply,
    );
    canvas.restore();
}

fn shape_stroke(stroke_width: f64) -> Stroke {
    Stroke {
        width: stroke_width as f32,
        line_cap: LineCap::Butt,
        line_join: LineJoin::Miter,
        ..Stroke::default()
    }
}

fn draw_rectangle(
    canvas: &mut Canvas,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    stroke: &str,
    stroke_width: f64,
    fill: Option<&str>,
) {
    let (left, top, width, height) = normalize_rect(x, y, width, height);
    // The renderer draws rectangles with a 1px corner radius.
    let Some(path) = rounded_rect_path(
        left as f32,
        top as f32,
        width as f32,
        height as f32,
        RECTANGLE_CORNER_RADIUS,
    ) else {
        return;
    };
    canvas.save();
    if let Some(fill) = fill {
        canvas.fill_path(
            &path,
            color::parse_or(fill, Color::TRANSPARENT),
            FillRule::Winding,
        );
    }
    canvas.stroke_path(
        &path,
        color::parse_or(stroke, Color::BLACK),
        &shape_stroke(stroke_width),
    );
    canvas.restore();
}

fn draw_circle(
    canvas: &mut Canvas,
    x: f64,
    y: f64,
    radius: f64,
    stroke: &str,
    stroke_width: f64,
    fill: Option<&str>,
) {
    let Some(path) = circle_path(x as f32, y as f32, radius as f32) else {
        return;
    };
    canvas.save();
    if let Some(fill) = fill {
        canvas.fill_path(
            &path,
            color::parse_or(fill, Color::TRANSPARENT),
            FillRule::Winding,
        );
    }
    canvas.stroke_path(
        &path,
        color::parse_or(stroke, Color::BLACK),
        &shape_stroke(stroke_width),
    );
    canvas.restore();
}

fn draw_line(canvas: &mut Canvas, points: &[f64; 4], stroke: &str, stroke_width: f64) {
    let mut builder = PathBuilder::new();
    builder.move_to(points[0] as f32, points[1] as f32);
    builder.line_to(points[2] as f32, points[3] as f32);
    let Some(path) = builder.finish() else {
        return;
    };
    canvas.save();
    canvas.stroke_path(
        &path,
        color::parse_or(stroke, Color::BLACK),
        &Stroke {
            width: stroke_width as f32,
            line_cap: LineCap::Round,
            ..Stroke::default()
        },
    );
    canvas.restore();
}

/// `getArrowControlPoint` — an explicit bend wins over the style's own curve.
fn arrow_control_point(
    points: &[f64; 4],
    arrow_style: Option<&str>,
    bend: Option<Offset>,
) -> (f64, f64, bool) {
    let [x1, y1, x2, y2] = *points;
    match arrow_curve_control(points, arrow_style, bend) {
        Some(control) => (control.0, control.1, true),
        None => ((x1 + x2) / 2.0, (y1 + y2) / 2.0, false),
    }
}

fn draw_arrow(
    canvas: &mut Canvas,
    points: &[f64; 4],
    stroke: &str,
    stroke_width: f64,
    arrow_style: Option<&str>,
    bend: Option<Offset>,
) {
    let [x1, y1, x2, y2] = *points;
    let (control_x, control_y, has_curve) = arrow_control_point(points, arrow_style, bend);
    let style = arrow_style.unwrap_or("standard");
    let head_size = arrow_head_size(stroke_width);
    let paint = color::parse_or(stroke, Color::BLACK);
    let pen = Stroke {
        width: stroke_width as f32,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };

    canvas.save();

    let mut builder = PathBuilder::new();
    builder.move_to(x1 as f32, y1 as f32);
    if has_curve {
        builder.quad_to(control_x as f32, control_y as f32, x2 as f32, y2 as f32);
    } else {
        builder.line_to(x2 as f32, y2 as f32);
    }
    if let Some(path) = builder.finish() {
        canvas.stroke_path(&path, paint, &pen);
    }

    let end_angle = if has_curve {
        (y2 - control_y).atan2(x2 - control_x)
    } else {
        (y2 - y1).atan2(x2 - x1)
    };
    stroke_arrow_head(canvas, x2, y2, end_angle, head_size, paint, &pen);

    if style == "double" || style == "double-curved" {
        let start_angle = if has_curve {
            (y1 - control_y).atan2(x1 - control_x)
        } else {
            (y1 - y2).atan2(x1 - x2)
        };
        stroke_arrow_head(canvas, x1, y1, start_angle, head_size, paint, &pen);
    }

    canvas.restore();
}

fn stroke_arrow_head(
    canvas: &mut Canvas,
    x: f64,
    y: f64,
    angle: f64,
    head_size: f64,
    paint: Color,
    pen: &Stroke,
) {
    let (left, right) = arrow_head_points(x, y, angle, head_size);
    let mut builder = PathBuilder::new();
    builder.move_to(x as f32, y as f32);
    builder.line_to(left.0 as f32, left.1 as f32);
    builder.move_to(x as f32, y as f32);
    builder.line_to(right.0 as f32, right.1 as f32);
    if let Some(path) = builder.finish() {
        canvas.stroke_path(&path, paint, pen);
    }
}

fn draw_text(canvas: &mut Canvas, annotation: &Annotation) {
    let Annotation::Text {
        x,
        y,
        text: content,
        font_size,
        fill,
        font_family,
        background_color,
        background_padding,
        background_radius,
        rotation,
        ..
    } = annotation
    else {
        return;
    };
    if content.is_empty() {
        return;
    }

    let family = font_family.as_deref().unwrap_or(DEFAULT_TEXT_FONT);
    let padding = background_padding.unwrap_or(Offset { x: 0.0, y: 0.0 });
    let radius = background_radius.unwrap_or(TEXT_BG_RADIUS);

    let metrics = text::measure(content, family, *font_size as f32);
    let text_height = if metrics.height() > 0.0 {
        metrics.height() as f64
    } else {
        *font_size
    };
    let box_width = metrics.width as f64 + padding.x * 2.0;
    let box_height = text_height + padding.y * 2.0;
    let center_x = x - padding.x + box_width / 2.0;
    let center_y = y - padding.y + box_height / 2.0;

    canvas.save();
    let radians = (rotation.unwrap_or(0.0) * std::f64::consts::PI / 180.0) as f32;
    canvas.translate(center_x as f32, center_y as f32);
    canvas.rotate(radians);
    canvas.translate(-center_x as f32, -center_y as f32);

    if let Some(background) = background_color {
        if let Some(path) = rounded_rect_path(
            (x - padding.x) as f32,
            (y - padding.y) as f32,
            box_width as f32,
            box_height as f32,
            radius as f32,
        ) {
            canvas.fill_path(
                &path,
                color::parse_or(background, Color::TRANSPARENT),
                FillRule::Winding,
            );
        }
    }

    text::fill_text(
        canvas,
        content,
        family,
        *font_size as f32,
        *x as f32,
        (y + metrics.ascent as f64) as f32,
        color::parse_or(fill, Color::BLACK),
        text::Align::Left,
        text::Baseline::Alphabetic,
    );
    canvas.restore();
}

fn draw_number(canvas: &mut Canvas, x: f64, y: f64, display_value: &str, fill: &str, size: &str) {
    let (radius, font_size) = number_size_config(size);
    canvas.save();
    if let Some(path) = circle_path(x as f32, y as f32, radius as f32) {
        canvas.fill_path(
            &path,
            color::parse_or(fill, Color::BLACK),
            FillRule::Winding,
        );
    }
    text::fill_text_weighted(
        canvas,
        display_value,
        DEFAULT_TEXT_FONT,
        text::Weight::Bold,
        font_size as f32,
        x as f32,
        y as f32,
        color::contrast_color(fill),
        text::Align::Center,
        text::Baseline::Middle,
    );
    canvas.restore();
}
