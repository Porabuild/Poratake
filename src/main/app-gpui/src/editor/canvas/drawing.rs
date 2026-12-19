use gpui::{px, Hsla, PathBuilder, Pixels};
use herogpui::gpui;

use crate::editor::annotations::{
    arrow_curve_control, arrow_head_size, normalize_rect, number_size_config, Annotation, Offset,
    Point, ResizeHandle, TextBox,
};
use crate::editor::preview_raster;
use crate::theme::color::Srgba;

use super::annotations::paint_patch;

pub(super) fn draw_annotation(window: &mut gpui::Window, annotation: &Annotation, scale: f32) {
    match annotation {
        Annotation::Pen { .. }
        | Annotation::Highlight { .. }
        | Annotation::Number { .. }
        | Annotation::Text { .. } => {}
        Annotation::Redact {
            x,
            y,
            width,
            height,
            style,
            ..
        } => {
            let (left, top, width, height) = normalize_rect(*x, *y, *width, *height);
            let a = Point {
                x: left as f32,
                y: top as f32,
            };
            let b = Point {
                x: (left + width) as f32,
                y: (top + height) as f32,
            };
            let mut builder = PathBuilder::fill();
            for (index, point) in rect_points(a, b).iter().enumerate() {
                if index == 0 {
                    builder.move_to(at_point(point, scale));
                } else {
                    builder.line_to(at_point(point, scale));
                }
            }
            builder.close();
            // Committed redactions paint their rasterized patch above; this
            // is the drag preview, before the pixels have been resolved.
            let preview = if style == "blackout" { 1.0 } else { 0.85 };
            if let Ok(path) = builder.build() {
                window.paint_path(path, Srgba::parse("#000000").to_hsla().opacity(preview));
            }
        }
        Annotation::Line {
            points,
            stroke,
            stroke_width,
            ..
        } => {
            let start = Point {
                x: points[0] as f32,
                y: points[1] as f32,
            };
            let end = Point {
                x: points[2] as f32,
                y: points[3] as f32,
            };

            let mut builder = stroked(*stroke_width as f32 * scale);
            builder.move_to(at_point(&start, scale));
            builder.line_to(at_point(&end, scale));

            finish(builder, window, stroke);
        }
        Annotation::Arrow {
            points,
            stroke,
            stroke_width,
            arrow_style,
            bend_offset,
            ..
        } => {
            let geometry =
                arrow_geometry(points, arrow_style.as_deref(), *bend_offset, *stroke_width);
            let width = *stroke_width as f32;
            let color = Srgba::parse(stroke).to_hsla();
            paint_arrow(window, &geometry, width, width, scale, color);
        }
        Annotation::Rectangle {
            x,
            y,
            width,
            height,
            stroke,
            fill,
            stroke_width,
            ..
        } => {
            let (left, top, width, height) = normalize_rect(*x, *y, *width, *height);
            let a = Point {
                x: left as f32,
                y: top as f32,
            };
            let b = Point {
                x: (left + width) as f32,
                y: (top + height) as f32,
            };
            if let Some(fill_color) = fill {
                let mut builder = PathBuilder::fill();
                for (index, point) in rect_points(a, b).iter().enumerate() {
                    if index == 0 {
                        builder.move_to(at_point(point, scale));
                    } else {
                        builder.line_to(at_point(point, scale));
                    }
                }
                builder.close();
                finish_fill(builder, window, fill_color);
            }
            outline_rect(window, a, b, stroke, *stroke_width, scale);
        }
        Annotation::Circle {
            x,
            y,
            radius,
            stroke,
            fill,
            stroke_width,
            ..
        } => {
            let rx = *radius as f32;
            let ry = rx;
            let cx = *x as f32;
            let cy = *y as f32;

            if let Some(fill_color) = fill {
                if let Some(path) = ellipse_path(cx, cy, rx, ry, scale) {
                    window.paint_path(path, Srgba::parse(fill_color).to_hsla());
                }
            }
            if let Some(path) = ellipse_stroke_path(cx, cy, rx, ry, scale, *stroke_width as f32) {
                window.paint_path(path, Srgba::parse(stroke).to_hsla());
            }
        }
    }
}

pub(super) struct ArrowGeometry {
    pub(super) start: Point,
    pub(super) end: Point,
    pub(super) control: Option<Point>,
    pub(super) head_length: f32,
    pub(super) double: bool,
}

pub(super) fn arrow_geometry(
    points: &[f64; 4],
    arrow_style: Option<&str>,
    bend_offset: Option<Offset>,
    stroke_width: f64,
) -> ArrowGeometry {
    ArrowGeometry {
        start: Point {
            x: points[0] as f32,
            y: points[1] as f32,
        },
        end: Point {
            x: points[2] as f32,
            y: points[3] as f32,
        },
        control: arrow_curve_control(points, arrow_style, bend_offset).map(|(x, y)| Point {
            x: x as f32,
            y: y as f32,
        }),
        head_length: arrow_head_size(stroke_width) as f32,
        double: matches!(arrow_style, Some("double" | "double-curved")),
    }
}

pub(super) fn paint_arrow(
    window: &mut gpui::Window,
    geometry: &ArrowGeometry,
    line_width: f32,
    head_width: f32,
    scale: f32,
    color: Hsla,
) {
    let ArrowGeometry {
        start,
        end,
        control,
        head_length,
        double,
    } = geometry;

    let mut line = stroked(line_width * scale);
    line.move_to(at_point(start, scale));
    match control {
        Some(control) => line.curve_to(at_point(end, scale), at_point(control, scale)),
        None => line.line_to(at_point(end, scale)),
    }
    if let Ok(path) = line.build() {
        window.paint_path(path, color);
    }

    let mut head = stroked(head_width * scale);
    let end_angle = match control {
        Some(control) => (end.y - control.y).atan2(end.x - control.x),
        None => (end.y - start.y).atan2(end.x - start.x),
    };
    push_arrow_head(&mut head, end, end_angle, *head_length, scale);
    if *double {
        let start_angle = match control {
            Some(control) => (start.y - control.y).atan2(start.x - control.x),
            None => (start.y - end.y).atan2(start.x - end.x),
        };
        push_arrow_head(&mut head, start, start_angle, *head_length, scale);
    }
    if let Ok(path) = head.build() {
        window.paint_path(path, color);
    }
}

pub(super) const HALO_STROKE: f32 = 6.0;
pub(super) const HALO_OPACITY: f32 = 0.8;
pub(super) const HALO_ARROW_HEAD_STROKE: f32 = 4.0;
pub(super) const HALO_NUMBER_OFFSET: f32 = 3.0;
pub(super) const HALO_PEN_STROKE: f32 = 2.0;
pub(super) const HALO_HIGHLIGHT_STROKE: f32 = 3.0;
pub(super) const HALO_TEXT_STROKE: f32 = 4.0;

pub(super) fn halo_stroke(stroke_width: f64) -> f32 {
    stroke_width as f32 + HALO_STROKE
}

pub(super) fn number_halo_radius(size: &str) -> f32 {
    number_size_config(size).0 as f32 + HALO_NUMBER_OFFSET
}

pub(super) fn text_halo_rect(text_box: &TextBox) -> (f64, f64, f64, f64) {
    let inset = f64::from(HALO_TEXT_STROKE) / 2.0;
    (
        text_box.x - inset,
        text_box.y - inset,
        text_box.width + inset * 2.0,
        text_box.height + inset * 2.0,
    )
}

pub(super) fn paint_fast_rectangle(
    window: &mut gpui::Window,
    origin: gpui::Point<Pixels>,
    annotation: &Annotation,
    zoom: f32,
) {
    let Annotation::Rectangle {
        x,
        y,
        width,
        height,
        stroke,
        fill,
        stroke_width,
        ..
    } = annotation
    else {
        return;
    };
    let (left, top, width, height) = normalize_rect(*x, *y, *width, *height);
    if let Some(fill_color) = fill {
        if width > 0.0 && height > 0.0 {
            let fill_bounds = gpui::Bounds {
                origin: gpui::point(
                    origin.x + px(left as f32 * zoom),
                    origin.y + px(top as f32 * zoom),
                ),
                size: gpui::size(px(width as f32 * zoom), px(height as f32 * zoom)),
            };
            window.paint_quad(
                gpui::fill(fill_bounds, Srgba::parse(fill_color).to_hsla())
                    .corner_radii(px(1.0 * zoom)),
            );
        }
    }
    let stroke_w = *stroke_width as f32;
    if stroke_w > 0.0 {
        let half = stroke_w / 2.0;
        let stroke_bounds = gpui::Bounds {
            origin: gpui::point(
                origin.x + px((left as f32 - half) * zoom),
                origin.y + px((top as f32 - half) * zoom),
            ),
            size: gpui::size(
                px((width as f32 + stroke_w) * zoom),
                px((height as f32 + stroke_w) * zoom),
            ),
        };
        window.paint_quad(
            gpui::outline(
                stroke_bounds,
                Srgba::parse(stroke).to_hsla(),
                gpui::BorderStyle::Solid,
            )
            .border_widths(px(stroke_w * zoom))
            .corner_radii(px((1.0 + half) * zoom)),
        );
    }
}

pub(super) fn paint_blackout_quad(
    window: &mut gpui::Window,
    origin: gpui::Point<Pixels>,
    annotation: &Annotation,
    zoom: f32,
) {
    let Annotation::Redact {
        x,
        y,
        width,
        height,
        ..
    } = annotation
    else {
        return;
    };
    let (left, top, width, height) = normalize_rect(*x, *y, *width, *height);
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let region = gpui::Bounds {
        origin: gpui::point(
            origin.x + px(left as f32 * zoom),
            origin.y + px(top as f32 * zoom),
        ),
        size: gpui::size(px(width as f32 * zoom), px(height as f32 * zoom)),
    };
    window.paint_quad(gpui::fill(region, gpui::black()).corner_radii(px(2.0 * zoom)));
}

pub(super) fn paint_selection_halo(
    window: &mut gpui::Window,
    origin: gpui::Point<Pixels>,
    annotation: &Annotation,
    zoom: f32,
    scale: f64,
    color: Hsla,
    fast_freehand: bool,
) {
    if fast_freehand {
        let halo_width = match annotation {
            Annotation::Pen { .. } => Some(HALO_PEN_STROKE),
            Annotation::Highlight { .. } => Some(HALO_HIGHLIGHT_STROKE),
            _ => None,
        };
        if let Some(stroke_width) = halo_width {
            let rgba = gpui::Rgba::from(color);
            let bytes = [
                (rgba.r * 255.0).round() as u8,
                (rgba.g * 255.0).round() as u8,
                (rgba.b * 255.0).round() as u8,
                (rgba.a * 255.0).round() as u8,
            ];
            if let Some(patch) =
                preview_raster::halo_sprite_image(annotation, scale, stroke_width, bytes)
            {
                paint_patch(
                    window,
                    origin,
                    zoom,
                    patch.image,
                    patch.x,
                    patch.y,
                    patch.width,
                    patch.height,
                    None,
                );
                return;
            }
        }
    }
    draw_selection_halo(window, annotation, zoom, color);
}

pub(super) fn draw_selection_halo(
    window: &mut gpui::Window,
    annotation: &Annotation,
    scale: f32,
    color: Hsla,
) {
    match annotation {
        Annotation::Rectangle {
            x,
            y,
            width,
            height,
            stroke_width,
            ..
        } => halo_rect(
            window,
            *x,
            *y,
            *width,
            *height,
            halo_stroke(*stroke_width),
            scale,
            color,
        ),
        Annotation::Redact {
            x,
            y,
            width,
            height,
            ..
        } => halo_rect(window, *x, *y, *width, *height, HALO_STROKE, scale, color),
        Annotation::Circle {
            x,
            y,
            radius,
            stroke_width,
            ..
        } => halo_ellipse(
            window,
            *x as f32,
            *y as f32,
            *radius as f32,
            halo_stroke(*stroke_width),
            scale,
            color,
        ),
        Annotation::Number { x, y, size, .. } => halo_ellipse(
            window,
            *x as f32,
            *y as f32,
            number_halo_radius(size),
            HALO_STROKE,
            scale,
            color,
        ),
        Annotation::Line {
            points,
            stroke_width,
            ..
        } => {
            let mut builder = stroked(halo_stroke(*stroke_width) * scale);
            builder.move_to(at_point(
                &Point {
                    x: points[0] as f32,
                    y: points[1] as f32,
                },
                scale,
            ));
            builder.line_to(at_point(
                &Point {
                    x: points[2] as f32,
                    y: points[3] as f32,
                },
                scale,
            ));
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        }
        Annotation::Arrow {
            points,
            stroke_width,
            arrow_style,
            bend_offset,
            ..
        } => {
            let geometry =
                arrow_geometry(points, arrow_style.as_deref(), *bend_offset, *stroke_width);
            paint_arrow(
                window,
                &geometry,
                halo_stroke(*stroke_width),
                *stroke_width as f32 + HALO_ARROW_HEAD_STROKE,
                scale,
                color,
            );
        }
        Annotation::Text { .. } => {
            let Some(text_box) = annotation.text_box() else {
                return;
            };
            let (left, top, width, height) = text_halo_rect(&text_box);
            let radians = text_box.rotation.to_radians() as f32;
            let (sin, cos) = radians.sin_cos();
            let (center_x, center_y) = ((left + width / 2.0) as f32, (top + height / 2.0) as f32);
            let (half_w, half_h) = ((width / 2.0) as f32, (height / 2.0) as f32);
            let corners = [
                (-half_w, -half_h),
                (half_w, -half_h),
                (half_w, half_h),
                (-half_w, half_h),
            ]
            .map(|(dx, dy)| Point {
                x: center_x + dx * cos - dy * sin,
                y: center_y + dx * sin + dy * cos,
            });
            halo_polygon(window, &corners, HALO_TEXT_STROKE, scale, color);
        }
        Annotation::Pen {
            points,
            stroke_width,
            ..
        } => {
            let outline = crate::render::annotations::pen_outline(points, *stroke_width);
            let Some(first) = outline.first() else {
                return;
            };
            let mut builder = stroked(HALO_PEN_STROKE * scale);
            builder.move_to(at_outline_point(*first, scale));
            for (control, end) in crate::render::annotations::freehand_segments(&outline) {
                builder.curve_to(
                    at_outline_point(end, scale),
                    at_outline_point(control, scale),
                );
            }
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        }
        Annotation::Highlight {
            points,
            stroke_width,
            ..
        } => {
            let outline = crate::render::annotations::highlighter_outline(points, *stroke_width);
            let corners: Vec<Point> = outline
                .iter()
                .map(|(x, y)| Point {
                    x: *x as f32,
                    y: *y as f32,
                })
                .collect();
            halo_polygon(window, &corners, HALO_HIGHLIGHT_STROKE, scale, color);
        }
    }
}

pub(super) fn halo_rect(
    window: &mut gpui::Window,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    stroke_width: f32,
    scale: f32,
    color: Hsla,
) {
    let (left, top, width, height) = normalize_rect(x, y, width, height);
    let corners = [
        Point {
            x: left as f32,
            y: top as f32,
        },
        Point {
            x: (left + width) as f32,
            y: top as f32,
        },
        Point {
            x: (left + width) as f32,
            y: (top + height) as f32,
        },
        Point {
            x: left as f32,
            y: (top + height) as f32,
        },
    ];
    halo_polygon(window, &corners, stroke_width, scale, color);
}

pub(super) fn halo_ellipse(
    window: &mut gpui::Window,
    cx: f32,
    cy: f32,
    radius: f32,
    stroke_width: f32,
    scale: f32,
    color: Hsla,
) {
    if let Some(path) = ellipse_stroke_path(cx, cy, radius, radius, scale, stroke_width) {
        window.paint_path(path, color);
    }
}

pub(super) fn halo_polygon(
    window: &mut gpui::Window,
    corners: &[Point],
    stroke_width: f32,
    scale: f32,
    color: Hsla,
) {
    let Some(first) = corners.first() else {
        return;
    };
    let mut builder = stroked(stroke_width * scale);
    builder.move_to(at_point(first, scale));
    for corner in corners.iter().skip(1).chain(std::iter::once(first)) {
        builder.line_to(at_point(corner, scale));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

pub(super) fn at_outline_point(point: (f64, f64), scale: f32) -> gpui::Point<Pixels> {
    at_point(
        &Point {
            x: point.0 as f32,
            y: point.1 as f32,
        },
        scale,
    )
}

pub(super) fn draw_selection_handles(
    window: &mut gpui::Window,
    annotation: &Annotation,
    scale: f32,
    primary: Hsla,
    primary_fg: Hsla,
) {
    const HANDLE_SIZE: f32 = 12.0;
    const HANDLE_STROKE: f32 = 2.0;
    if scale <= 0.0 {
        return;
    }
    let half = HANDLE_SIZE / 2.0 / scale;
    let stroke = HANDLE_STROKE / scale;
    for (handle, x, y) in annotation.handles() {
        let (x, y) = (x as f32, y as f32);
        match handle {
            ResizeHandle::TopLeft
            | ResizeHandle::TopRight
            | ResizeHandle::BottomLeft
            | ResizeHandle::BottomRight => {
                let rotation = match annotation {
                    Annotation::Text { .. } => annotation
                        .text_box()
                        .map(|text_box| text_box.rotation)
                        .unwrap_or(0.0) as f32,
                    _ => 0.0,
                };
                handle_square(
                    window, x, y, half, rotation, scale, primary_fg, primary, stroke,
                );
            }
            ResizeHandle::Start | ResizeHandle::End => {
                handle_circle(window, x, y, half, scale, primary_fg, primary, stroke);
            }
            ResizeHandle::Bend => {
                if let Annotation::Arrow { points, .. } = annotation {
                    let mid = Point {
                        x: ((points[0] + points[2]) / 2.0) as f32,
                        y: ((points[1] + points[3]) / 2.0) as f32,
                    };
                    connector_line(window, &mid, &Point { x, y }, scale, primary);
                }
                handle_circle(
                    window,
                    x,
                    y,
                    half - 1.0 / scale,
                    scale,
                    primary,
                    primary_fg,
                    stroke,
                );
            }
            ResizeHandle::Rotate => {
                if let Some(text_box) = annotation.text_box() {
                    let rotation = text_box.rotation.to_radians();
                    let (sin, cos) = rotation.sin_cos();
                    let top = Point {
                        x: (text_box.center_x + sin * text_box.height / 2.0) as f32,
                        y: (text_box.center_y - cos * text_box.height / 2.0) as f32,
                    };
                    connector_line(window, &top, &Point { x, y }, scale, primary);
                }
                handle_circle(window, x, y, half, scale, primary, primary_fg, stroke);
            }
        }
    }
}

pub(super) fn draw_extra_selection_handles(
    window: &mut gpui::Window,
    extra: &crate::editor::effects::ExtraAnnotation,
    scale: f32,
    primary: Hsla,
    primary_fg: Hsla,
) {
    const HANDLE_SIZE: f32 = 12.0;
    const HANDLE_STROKE: f32 = 2.0;
    if scale <= 0.0 {
        return;
    }
    let half = HANDLE_SIZE / 2.0 / scale;
    let stroke = HANDLE_STROKE / scale;
    for (_, x, y) in extra.handle_positions() {
        handle_square(
            window, x as f32, y as f32, half, 0.0, scale, primary_fg, primary, stroke,
        );
    }
    if let Some((tip_x, tip_y)) = extra.callout_tip() {
        handle_circle(
            window,
            tip_x as f32,
            tip_y as f32,
            half,
            scale,
            primary,
            primary_fg,
            stroke,
        );
    }
}

pub(super) fn handle_square(
    window: &mut gpui::Window,
    x: f32,
    y: f32,
    half: f32,
    rotation_deg: f32,
    scale: f32,
    fill: Hsla,
    stroke: Hsla,
    stroke_width: f32,
) {
    let rotation = rotation_deg.to_radians();
    let (sin, cos) = rotation.sin_cos();
    let corners =
        [(-half, -half), (half, -half), (half, half), (-half, half)].map(|(dx, dy)| Point {
            x: x + dx * cos - dy * sin,
            y: y + dx * sin + dy * cos,
        });
    let mut filled = PathBuilder::fill();
    for (index, corner) in corners.iter().enumerate() {
        if index == 0 {
            filled.move_to(at_point(corner, scale));
        } else {
            filled.line_to(at_point(corner, scale));
        }
    }
    filled.close();
    if let Ok(path) = filled.build() {
        window.paint_path(path, fill);
    }
    let mut outlined = PathBuilder::stroke(px(stroke_width * scale));
    for (index, corner) in corners.iter().chain(corners.first()).enumerate() {
        if index == 0 {
            outlined.move_to(at_point(corner, scale));
        } else {
            outlined.line_to(at_point(corner, scale));
        }
    }
    if let Ok(path) = outlined.build() {
        window.paint_path(path, stroke);
    }
}

pub(super) fn handle_circle(
    window: &mut gpui::Window,
    x: f32,
    y: f32,
    radius: f32,
    scale: f32,
    fill: Hsla,
    stroke: Hsla,
    stroke_width: f32,
) {
    if let Some(path) = ellipse_path(x, y, radius, radius, scale) {
        window.paint_path(path, fill);
    }
    if let Some(path) = ellipse_stroke_path(x, y, radius, radius, scale, stroke_width) {
        window.paint_path(path, stroke);
    }
}

pub(super) fn connector_line(
    window: &mut gpui::Window,
    from: &Point,
    to: &Point,
    scale: f32,
    color: Hsla,
) {
    let mut builder = PathBuilder::stroke(px(1.0));
    builder.move_to(at_point(from, scale));
    builder.line_to(at_point(to, scale));
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

pub(super) fn outline_rect(
    window: &mut gpui::Window,
    a: Point,
    b: Point,
    stroke: &str,
    stroke_width: f64,
    scale: f32,
) {
    let mut builder = stroked(stroke_width as f32 * scale);
    let corners = [
        Point { x: a.x, y: a.y },
        Point { x: b.x, y: a.y },
        Point { x: b.x, y: b.y },
        Point { x: a.x, y: b.y },
        Point { x: a.x, y: a.y },
    ];
    for (index, point) in corners.iter().enumerate() {
        if index == 0 {
            builder.move_to(at_point(point, scale));
        } else {
            builder.line_to(at_point(point, scale));
        }
    }
    builder.close();
    finish(builder, window, stroke);
}

pub(super) fn rect_points(a: Point, b: Point) -> [Point; 5] {
    [a, Point { x: b.x, y: a.y }, b, Point { x: a.x, y: b.y }, a]
}

pub(super) fn ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32, scale: f32) -> Option<gpui::Path> {
    if rx <= 0.0 || ry <= 0.0 {
        return None;
    }
    let (origin_x, origin_y) = paint_origin();
    let center = gpui::point(px(origin_x + cx * scale), px(origin_y + cy * scale));
    let radii = gpui::point(px(rx * scale), px(ry * scale));
    let mut builder = PathBuilder::fill();
    builder.move_to(gpui::point(center.x - radii.x, center.y));
    builder.arc_to(
        radii,
        px(0.0),
        true,
        true,
        gpui::point(center.x + radii.x, center.y),
    );
    builder.arc_to(
        radii,
        px(0.0),
        true,
        true,
        gpui::point(center.x - radii.x, center.y),
    );
    builder.close();
    builder.build().ok()
}

pub(super) fn ellipse_stroke_path(
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    scale: f32,
    stroke_width: f32,
) -> Option<gpui::Path> {
    if rx <= 0.0 || ry <= 0.0 {
        return None;
    }
    let (origin_x, origin_y) = paint_origin();
    let center = gpui::point(px(origin_x + cx * scale), px(origin_y + cy * scale));
    let radii = gpui::point(px(rx * scale), px(ry * scale));
    let mut builder = PathBuilder::stroke(px(stroke_width * scale));
    set_round(&mut builder);
    builder.move_to(gpui::point(center.x - radii.x, center.y));
    builder.arc_to(
        radii,
        px(0.0),
        true,
        true,
        gpui::point(center.x + radii.x, center.y),
    );
    builder.arc_to(
        radii,
        px(0.0),
        true,
        true,
        gpui::point(center.x - radii.x, center.y),
    );
    builder.build().ok()
}

pub(super) fn push_arrow_head(
    builder: &mut PathBuilder,
    tip_image: &Point,
    angle: f32,
    head_length: f32,
    scale: f32,
) {
    let spread = 0.5_f32; // ~28.6°, matches lucide-style arrow heads
    let tip = at_point(tip_image, scale);
    for delta in [
        angle + std::f32::consts::PI - spread,
        angle + std::f32::consts::PI + spread,
    ] {
        let wing = Point {
            x: tip_image.x + head_length * delta.cos(),
            y: tip_image.y + head_length * delta.sin(),
        };
        builder.move_to(tip);
        builder.line_to(at_point(&wing, scale));
    }
}

pub(super) fn stroked(width: f32) -> PathBuilder {
    let mut builder = PathBuilder::stroke(px(width.max(1.0)));
    set_round(&mut builder);
    builder
}

pub(super) fn set_round(builder: &mut PathBuilder) {
    if let gpui::PathStyle::Stroke(options) = &mut builder.style {
        options.line_cap = gpui::LineCap::Round;
        options.line_join = gpui::LineJoin::Round;
    }
}

pub(super) fn at_point(point: &Point, scale: f32) -> gpui::Point<Pixels> {
    let (origin_x, origin_y) = paint_origin();
    gpui::point(
        px(origin_x + point.x * scale),
        px(origin_y + point.y * scale),
    )
}

thread_local! {
    /// The overlay's window-space origin for the frame being painted; the
    /// path builders below work in window coordinates, so every point is
    /// shifted by it.
    static PAINT_ORIGIN: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((0.0, 0.0)) };
}

pub(super) fn set_paint_origin(origin: gpui::Point<Pixels>) {
    PAINT_ORIGIN.with(|cell| cell.set((f32::from(origin.x), f32::from(origin.y))));
}

pub(super) fn paint_origin() -> (f32, f32) {
    PAINT_ORIGIN.with(|cell| cell.get())
}

pub(super) fn finish(builder: PathBuilder, window: &mut gpui::Window, stroke_hex: &str) {
    if let Ok(path) = builder.build() {
        window.paint_path(path, Srgba::parse(stroke_hex).to_hsla());
    }
}

pub(super) fn finish_fill(builder: PathBuilder, window: &mut gpui::Window, fill_hex: &str) {
    if let Ok(path) = builder.build() {
        window.paint_path(path, Srgba::parse(fill_hex).to_hsla());
    }
}
