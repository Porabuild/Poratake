use gpui::Pixels;
use herogpui::gpui;

use crate::editor::annotations::{self, Annotation, Point, ResizeHandle};
use crate::ui::colors::Tool;

use super::{CropCorner, ResizeState, CROP_MIN_SIZE};

pub(super) fn normalize_crop_rect(rect: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    let (x, y, width, height) = rect;
    (
        if width < 0.0 { x + width } else { x },
        if height < 0.0 { y + height } else { y },
        width.abs(),
        height.abs(),
    )
}

pub(super) fn crop_handle_at(
    rect: (f64, f64, f64, f64),
    point: Point,
    tolerance: f64,
) -> Option<CropCorner> {
    let (x, y, width, height) = rect;
    let (px, py) = (f64::from(point.x), f64::from(point.y));
    for (corner, hx, hy) in [
        (CropCorner::TopLeft, x, y),
        (CropCorner::TopRight, x + width, y),
        (CropCorner::BottomLeft, x, y + height),
        (CropCorner::BottomRight, x + width, y + height),
    ] {
        if (px - hx).abs() <= tolerance && (py - hy).abs() <= tolerance {
            return Some(corner);
        }
    }
    None
}

pub(super) fn point_in_crop_rect(rect: (f64, f64, f64, f64), point: Point) -> bool {
    let (x, y, width, height) = rect;
    let (px, py) = (f64::from(point.x), f64::from(point.y));
    px >= x && px <= x + width && py >= y && py <= y + height
}

/// Port of `getDropEdge` in `useImageDrop.ts`: the dragged image attaches to
/// whichever edge of the stage the pointer is nearest to.
pub(super) fn drop_edge_for_point(
    position: gpui::Point<Pixels>,
    bounds: gpui::Bounds<Pixels>,
) -> crate::editor::layers::Edge {
    use crate::editor::layers::Edge;

    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if width <= 0.0 || height <= 0.0 {
        return Edge::Right;
    }
    let rel_x = f32::from(position.x - bounds.origin.x) / width;
    let rel_y = f32::from(position.y - bounds.origin.y) / height;
    let dist_top = rel_y;
    let dist_bottom = 1.0 - rel_y;
    let dist_left = rel_x;
    let dist_right = 1.0 - rel_x;
    let min = dist_top.min(dist_bottom).min(dist_left).min(dist_right);
    if min == dist_top {
        Edge::Top
    } else if min == dist_bottom {
        Edge::Bottom
    } else if min == dist_left {
        Edge::Left
    } else {
        Edge::Right
    }
}

pub(super) fn resize_crop_rect(
    rect: (f64, f64, f64, f64),
    corner: CropCorner,
    dx: f64,
    dy: f64,
    image_width: f64,
    image_height: f64,
) -> (f64, f64, f64, f64) {
    let (x, y, width, height) = rect;
    let mut rect = rect;
    match corner {
        CropCorner::TopLeft => {
            let new_width = width - dx;
            if new_width < CROP_MIN_SIZE {
                rect.0 = x + width - CROP_MIN_SIZE;
                rect.2 = CROP_MIN_SIZE;
            } else if x + dx < 0.0 {
                rect.0 = 0.0;
                rect.2 = x + width;
            } else {
                rect.0 = x + dx;
                rect.2 = new_width;
            }
            let new_height = height - dy;
            if new_height < CROP_MIN_SIZE {
                rect.1 = y + height - CROP_MIN_SIZE;
                rect.3 = CROP_MIN_SIZE;
            } else if y + dy < 0.0 {
                rect.1 = 0.0;
                rect.3 = y + height;
            } else {
                rect.1 = y + dy;
                rect.3 = new_height;
            }
        }
        CropCorner::TopRight => {
            let new_width = width + dx;
            rect.2 = if new_width < CROP_MIN_SIZE {
                CROP_MIN_SIZE
            } else if x + new_width > image_width {
                image_width - x
            } else {
                new_width
            };
            let new_height = height - dy;
            if new_height < CROP_MIN_SIZE {
                rect.1 = y + height - CROP_MIN_SIZE;
                rect.3 = CROP_MIN_SIZE;
            } else if y + dy < 0.0 {
                rect.1 = 0.0;
                rect.3 = y + height;
            } else {
                rect.1 = y + dy;
                rect.3 = new_height;
            }
        }
        CropCorner::BottomLeft => {
            let new_width = width - dx;
            if new_width < CROP_MIN_SIZE {
                rect.0 = x + width - CROP_MIN_SIZE;
                rect.2 = CROP_MIN_SIZE;
            } else if x + dx < 0.0 {
                rect.0 = 0.0;
                rect.2 = x + width;
            } else {
                rect.0 = x + dx;
                rect.2 = new_width;
            }
            let new_height = height + dy;
            rect.3 = if new_height < CROP_MIN_SIZE {
                CROP_MIN_SIZE
            } else if y + new_height > image_height {
                image_height - y
            } else {
                new_height
            };
        }
        CropCorner::BottomRight => {
            let new_width = width + dx;
            rect.2 = if new_width < CROP_MIN_SIZE {
                CROP_MIN_SIZE
            } else if x + new_width > image_width {
                image_width - x
            } else {
                new_width
            };
            let new_height = height + dy;
            rect.3 = if new_height < CROP_MIN_SIZE {
                CROP_MIN_SIZE
            } else if y + new_height > image_height {
                image_height - y
            } else {
                new_height
            };
        }
    }
    rect
}

/// Port of the rectangle and circle branches of `useDrawingTools`: a
/// rectangle keeps the signed drag extent, a circle takes the drag's midpoint
/// and half its diagonal.
pub(super) fn build_shape(
    tool: Tool,
    id: String,
    start: Point,
    end: Point,
    color: &str,
    stroke_width: f64,
    fill: Option<String>,
) -> Annotation {
    let stroke = color.to_string();

    if tool == Tool::Circle {
        let radius = ((end.x - start.x).powi(2) + (end.y - start.y).powi(2)).sqrt() as f64 / 2.0;
        return Annotation::Circle {
            id,
            x: ((start.x + end.x) / 2.0) as f64,
            y: ((start.y + end.y) / 2.0) as f64,
            radius,
            stroke,
            stroke_width,
            fill,
        };
    }
    Annotation::Rectangle {
        id,
        x: start.x as f64,
        y: start.y as f64,
        width: (end.x - start.x) as f64,
        height: (end.y - start.y) as f64,
        stroke,
        stroke_width,
        fill,
    }
}

pub(super) fn apply_resize(
    annotation: &mut Annotation,
    state: &ResizeState,
    dx: f64,
    dy: f64,
    total_dx: f64,
    total_dy: f64,
    point: Point,
) {
    match annotation {
        Annotation::Rectangle {
            x,
            y,
            width,
            height,
            ..
        }
        | Annotation::Redact {
            x,
            y,
            width,
            height,
            ..
        } => {
            let (Some((anchor_x, anchor_y)), Some((drag_x, drag_y))) =
                (state.anchor, state.initial_drag)
            else {
                return;
            };
            *x = anchor_x;
            *y = anchor_y;
            *width = drag_x + total_dx - anchor_x;
            *height = drag_y + total_dy - anchor_y;
        }
        Annotation::Circle { radius, .. } => {
            let delta = match state.handle {
                ResizeHandle::BottomRight => (dx + dy) / 2.0,
                ResizeHandle::TopLeft => (-dx - dy) / 2.0,
                ResizeHandle::TopRight => (dx - dy) / 2.0,
                ResizeHandle::BottomLeft => (-dx + dy) / 2.0,
                _ => return,
            };
            *radius = (*radius + delta).max(5.0);
        }
        Annotation::Line { points, .. } => match state.handle {
            ResizeHandle::Start => {
                points[0] += dx;
                points[1] += dy;
            }
            ResizeHandle::End => {
                points[2] += dx;
                points[3] += dy;
            }
            _ => {}
        },
        Annotation::Arrow {
            points,
            bend_offset,
            ..
        } => match state.handle {
            ResizeHandle::Start => {
                points[0] += dx;
                points[1] += dy;
            }
            ResizeHandle::End => {
                points[2] += dx;
                points[3] += dy;
            }
            ResizeHandle::Bend => {
                let bend = bend_offset.get_or_insert(annotations::Offset { x: 0.0, y: 0.0 });
                bend.x += dx;
                bend.y += dy;
            }
            _ => {}
        },
        Annotation::Text {
            font_size,
            rotation,
            ..
        } => match state.handle {
            ResizeHandle::Rotate => {
                let (Some((center_x, center_y)), Some(initial), Some(start_angle)) =
                    (state.center, state.initial_rotation, state.start_angle)
                else {
                    return;
                };
                let current = (f64::from(point.y) - center_y).atan2(f64::from(point.x) - center_x);
                *rotation = Some(initial + (current - start_angle) * 180.0 / std::f64::consts::PI);
            }
            ResizeHandle::BottomRight => {
                let (Some(initial_font), Some((initial_width, initial_height))) =
                    (state.initial_font_size, state.initial_size)
                else {
                    return;
                };
                let scale = ((initial_width + total_dx) / initial_width)
                    .max((initial_height + total_dy) / initial_height)
                    .max(0.1);
                *font_size = (initial_font * scale).round().max(8.0);
            }
            _ => {}
        },
        Annotation::Pen { .. } | Annotation::Highlight { .. } | Annotation::Number { .. } => {}
    }
}

pub(super) fn build_segment(
    tool: Tool,
    id: String,
    start: Point,
    end: Point,
    color: &str,
    stroke_width: f64,
    arrow_style: Option<String>,
) -> Annotation {
    let stroke = color.to_string();
    let points = [start.x as f64, start.y as f64, end.x as f64, end.y as f64];
    if tool == Tool::Arrow {
        Annotation::Arrow {
            id,
            points,
            stroke,
            stroke_width,
            arrow_style,
            bend_offset: None,
        }
    } else {
        Annotation::Line {
            id,
            points,
            stroke,
            stroke_width,
        }
    }
}

/// Converts a window-space position into image coordinates using the recorded
/// canvas frame bounds and current zoom.
pub(super) fn to_canvas_point(
    position: gpui::Point<Pixels>,
    bounds: Option<gpui::Bounds<Pixels>>,
    zoom: f32,
) -> Point {
    match bounds {
        Some(bounds) => {
            let scale = zoom.max(0.0001);
            Point {
                x: ((position.x - bounds.left()) / scale)
                    .max(Pixels::ZERO)
                    .into(),
                y: ((position.y - bounds.top()) / scale)
                    .max(Pixels::ZERO)
                    .into(),
            }
        }
        None => Point { x: 0.0, y: 0.0 },
    }
}
