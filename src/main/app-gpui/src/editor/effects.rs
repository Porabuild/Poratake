use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};
use tiny_skia::{
    BlendMode, Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke,
    Transform,
};

use crate::editor::annotations::normalize_rect;
use crate::render::canvas::{circle_path, rounded_rect_path, Canvas, Shadow};
use crate::render::color::{contrast_color, parse_or, with_alpha};
use crate::render::text::{self, Align, Baseline};

pub const DEFAULT_SPOTLIGHT_OPACITY: f64 = 0.58;
pub const DEFAULT_SPOTLIGHT_RADIUS: f64 = 12.0;
pub const DEFAULT_CALLOUT_FONT_SIZE: f64 = 15.0;
pub const DEFAULT_CALLOUT_STROKE_WIDTH: f64 = 2.0;
pub const DEFAULT_CALLOUT_RADIUS: f64 = 10.0;
pub const DEFAULT_MAGNIFIER_ZOOM: f64 = 2.0;
pub const DEFAULT_MAGNIFIER_STROKE_WIDTH: f64 = 3.0;
pub const MIN_EXTRA_SIZE: f64 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum MagnifierShape {
    #[default]
    Circle,
    Rounded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtraTool {
    Spotlight,
    Callout,
    Magnifier,
}

impl ExtraTool {
    pub fn id(self) -> &'static str {
        match self {
            Self::Spotlight => "spotlight",
            Self::Callout => "callout",
            Self::Magnifier => "magnifier",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Spotlight => "Spotlight",
            Self::Callout => "Callout",
            Self::Magnifier => "Magnifier",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtraHandle {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    CalloutTip,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ExtraAnnotation {
    Spotlight {
        id: String,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        #[serde(default = "default_spotlight_radius")]
        radius: f64,
        #[serde(rename = "dimOpacity", default = "default_spotlight_opacity")]
        dim_opacity: f64,
    },
    Callout {
        id: String,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        #[serde(rename = "tipX")]
        tip_x: f64,
        #[serde(rename = "tipY")]
        tip_y: f64,
        text: String,
        fill: String,
        stroke: String,
        #[serde(rename = "textColor", default = "default_callout_text_color")]
        text_color: String,
        #[serde(rename = "fontSize", default = "default_callout_font_size")]
        font_size: f64,
        #[serde(rename = "strokeWidth", default = "default_callout_stroke_width")]
        stroke_width: f64,
        #[serde(default = "default_callout_radius")]
        radius: f64,
    },
    Magnifier {
        id: String,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        #[serde(rename = "zoomFactor", default = "default_magnifier_zoom")]
        zoom_factor: f64,
        #[serde(default = "default_magnifier_stroke")]
        stroke: String,
        #[serde(rename = "strokeWidth", default = "default_magnifier_stroke_width")]
        stroke_width: f64,
        #[serde(default)]
        shape: MagnifierShape,
    },
}

fn default_spotlight_radius() -> f64 {
    DEFAULT_SPOTLIGHT_RADIUS
}

fn default_spotlight_opacity() -> f64 {
    DEFAULT_SPOTLIGHT_OPACITY
}

fn default_callout_text_color() -> String {
    String::new()
}

fn default_callout_font_size() -> f64 {
    DEFAULT_CALLOUT_FONT_SIZE
}

fn default_callout_stroke_width() -> f64 {
    DEFAULT_CALLOUT_STROKE_WIDTH
}

fn default_callout_radius() -> f64 {
    DEFAULT_CALLOUT_RADIUS
}

fn default_magnifier_zoom() -> f64 {
    DEFAULT_MAGNIFIER_ZOOM
}

fn default_magnifier_stroke() -> String {
    "#ffffff".to_string()
}

fn default_magnifier_stroke_width() -> f64 {
    DEFAULT_MAGNIFIER_STROKE_WIDTH
}

impl ExtraAnnotation {
    pub fn id(&self) -> &str {
        match self {
            Self::Spotlight { id, .. } | Self::Callout { id, .. } | Self::Magnifier { id, .. } => {
                id
            }
        }
    }

    pub fn set_id(&mut self, next: String) {
        match self {
            Self::Spotlight { id, .. } | Self::Callout { id, .. } | Self::Magnifier { id, .. } => {
                *id = next;
            }
        }
    }

    pub fn rect(&self) -> (f64, f64, f64, f64) {
        match self {
            Self::Spotlight {
                x,
                y,
                width,
                height,
                ..
            }
            | Self::Callout {
                x,
                y,
                width,
                height,
                ..
            }
            | Self::Magnifier {
                x,
                y,
                width,
                height,
                ..
            } => normalize_rect(*x, *y, *width, *height),
        }
    }

    pub fn bounds(&self) -> (f64, f64, f64, f64) {
        let (x, y, width, height) = self.rect();
        (x, y, x + width, y + height)
    }

    pub fn full_bounds(&self) -> (f64, f64, f64, f64) {
        let (x, y, width, height) = self.rect();
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (x, y, x + width, y + height);
        if let Self::Callout { tip_x, tip_y, .. } = self {
            min_x = min_x.min(*tip_x);
            min_y = min_y.min(*tip_y);
            max_x = max_x.max(*tip_x);
            max_y = max_y.max(*tip_y);
        }
        (min_x, min_y, max_x, max_y)
    }

    pub fn callout_tip(&self) -> Option<(f64, f64)> {
        match self {
            Self::Callout { tip_x, tip_y, .. } => Some((*tip_x, *tip_y)),
            _ => None,
        }
    }

    pub fn handle_positions(&self) -> [(ExtraHandle, f64, f64); 4] {
        let (left, top, right, bottom) = self.bounds();
        [
            (ExtraHandle::TopLeft, left, top),
            (ExtraHandle::TopRight, right, top),
            (ExtraHandle::BottomLeft, left, bottom),
            (ExtraHandle::BottomRight, right, bottom),
        ]
    }

    pub fn handle_at(&self, px: f64, py: f64, threshold: f64) -> Option<ExtraHandle> {
        if let Some((tip_x, tip_y)) = self.callout_tip() {
            if (px - tip_x).hypot(py - tip_y) <= threshold {
                return Some(ExtraHandle::CalloutTip);
            }
        }
        self.handle_positions()
            .into_iter()
            .find(|(_, hx, hy)| (px - *hx).hypot(py - *hy) <= threshold)
            .map(|(handle, _, _)| handle)
    }

    pub fn contains_point(&self, px: f64, py: f64, tolerance: f64) -> bool {
        let (rx, ry, rw, rh) = self.rect();
        if rw <= 0.0 && rh <= 0.0 {
            return false;
        }
        match self {
            Self::Magnifier {
                shape: MagnifierShape::Circle,
                ..
            } => {
                let cx = rx + rw / 2.0;
                let cy = ry + rh / 2.0;
                let radius = rw.min(rh) / 2.0 + tolerance;
                (px - cx).hypot(py - cy) <= radius
            }
            Self::Callout { tip_x, tip_y, .. } => {
                let in_box = px >= rx - tolerance
                    && px <= rx + rw + tolerance
                    && py >= ry - tolerance
                    && py <= ry + rh + tolerance;
                if in_box {
                    return true;
                }
                let cx = rx + rw / 2.0;
                let cy = ry + rh / 2.0;
                point_to_segment_distance(px, py, cx, cy, *tip_x, *tip_y) <= tolerance.max(8.0)
            }
            _ => {
                px >= rx - tolerance
                    && px <= rx + rw + tolerance
                    && py >= ry - tolerance
                    && py <= ry + rh + tolerance
            }
        }
    }

    pub fn translate(&mut self, dx: f64, dy: f64) {
        match self {
            Self::Spotlight { x, y, .. } | Self::Magnifier { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            Self::Callout {
                x, y, tip_x, tip_y, ..
            } => {
                *x += dx;
                *y += dy;
                *tip_x += dx;
                *tip_y += dy;
            }
        }
    }

    pub fn apply_resize(&mut self, handle: ExtraHandle, px: f64, py: f64) {
        if handle == ExtraHandle::CalloutTip {
            if let Self::Callout { tip_x, tip_y, .. } = self {
                *tip_x = px;
                *tip_y = py;
            }
            return;
        }
        let (left, top, right, bottom) = self.bounds();
        let (next_x, next_y, next_w, next_h) = match handle {
            ExtraHandle::TopLeft => {
                let nl = px.min(right - MIN_EXTRA_SIZE);
                let nt = py.min(bottom - MIN_EXTRA_SIZE);
                (nl, nt, right - nl, bottom - nt)
            }
            ExtraHandle::TopRight => {
                let nr = px.max(left + MIN_EXTRA_SIZE);
                let nt = py.min(bottom - MIN_EXTRA_SIZE);
                (left, nt, nr - left, bottom - nt)
            }
            ExtraHandle::BottomLeft => {
                let nl = px.min(right - MIN_EXTRA_SIZE);
                let nb = py.max(top + MIN_EXTRA_SIZE);
                (nl, top, right - nl, nb - top)
            }
            ExtraHandle::BottomRight => {
                let nr = px.max(left + MIN_EXTRA_SIZE);
                let nb = py.max(top + MIN_EXTRA_SIZE);
                (left, top, nr - left, nb - top)
            }
            ExtraHandle::CalloutTip => return,
        };
        match self {
            Self::Spotlight {
                x,
                y,
                width,
                height,
                ..
            }
            | Self::Callout {
                x,
                y,
                width,
                height,
                ..
            }
            | Self::Magnifier {
                x,
                y,
                width,
                height,
                ..
            } => {
                *x = next_x;
                *y = next_y;
                *width = next_w;
                *height = next_h;
            }
        }
    }

    pub fn apply_crop(&mut self, crop_x: f64, crop_y: f64, crop_w: f64, crop_h: f64) -> bool {
        self.translate(-crop_x, -crop_y);
        let (min_x, min_y, max_x, max_y) = self.full_bounds();
        max_x > 0.0 && max_y > 0.0 && min_x < crop_w && min_y < crop_h
    }
}

pub fn extra_at(
    extras: &[ExtraAnnotation],
    px: f64,
    py: f64,
    zoom: f32,
) -> Option<&ExtraAnnotation> {
    let tolerance = 6.0 / f64::from(zoom.max(0.25));
    extras
        .iter()
        .rev()
        .find(|item| item.contains_point(px, py, tolerance))
}

#[derive(Clone, Default)]
pub struct ExtraAnnotationHistory {
    past: Vec<Vec<ExtraAnnotation>>,
    present: Vec<ExtraAnnotation>,
    future: Vec<Vec<ExtraAnnotation>>,
}

impl ExtraAnnotationHistory {
    pub fn with_initial(initial: Vec<ExtraAnnotation>) -> Self {
        Self {
            past: Vec::new(),
            present: initial,
            future: Vec::new(),
        }
    }

    pub fn current(&self) -> &[ExtraAnnotation] {
        &self.present
    }

    pub fn push(&mut self, next: Vec<ExtraAnnotation>) {
        if self.present == next {
            return;
        }
        let previous = std::mem::replace(&mut self.present, next);
        self.past.push(previous);
        self.future.clear();
    }

    pub fn replace_present_without_history(&mut self, next: Vec<ExtraAnnotation>) {
        self.present = next;
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.past.pop() else {
            return false;
        };
        let current = std::mem::replace(&mut self.present, previous);
        self.future.push(current);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.future.pop() else {
            return false;
        };
        let current = std::mem::replace(&mut self.present, next);
        self.past.push(current);
        true
    }
}

pub fn hash_extras<H: Hasher>(
    extras: &[ExtraAnnotation],
    editing_callout: Option<&str>,
    hasher: &mut H,
) {
    editing_callout.hash(hasher);
    extras.len().hash(hasher);
    for item in extras {
        match item {
            ExtraAnnotation::Spotlight {
                id,
                x,
                y,
                width,
                height,
                radius,
                dim_opacity,
            } => {
                0u8.hash(hasher);
                id.hash(hasher);
                x.to_bits().hash(hasher);
                y.to_bits().hash(hasher);
                width.to_bits().hash(hasher);
                height.to_bits().hash(hasher);
                radius.to_bits().hash(hasher);
                dim_opacity.to_bits().hash(hasher);
            }
            ExtraAnnotation::Callout {
                id,
                x,
                y,
                width,
                height,
                tip_x,
                tip_y,
                text,
                fill,
                stroke,
                text_color,
                font_size,
                stroke_width,
                radius,
            } => {
                1u8.hash(hasher);
                id.hash(hasher);
                x.to_bits().hash(hasher);
                y.to_bits().hash(hasher);
                width.to_bits().hash(hasher);
                height.to_bits().hash(hasher);
                tip_x.to_bits().hash(hasher);
                tip_y.to_bits().hash(hasher);
                if editing_callout == Some(id.as_str()) {
                    "".hash(hasher);
                } else {
                    text.hash(hasher);
                }
                fill.hash(hasher);
                stroke.hash(hasher);
                text_color.hash(hasher);
                font_size.to_bits().hash(hasher);
                stroke_width.to_bits().hash(hasher);
                radius.to_bits().hash(hasher);
            }
            ExtraAnnotation::Magnifier {
                id,
                x,
                y,
                width,
                height,
                zoom_factor,
                stroke,
                stroke_width,
                shape,
            } => {
                2u8.hash(hasher);
                id.hash(hasher);
                x.to_bits().hash(hasher);
                y.to_bits().hash(hasher);
                width.to_bits().hash(hasher);
                height.to_bits().hash(hasher);
                zoom_factor.to_bits().hash(hasher);
                stroke.hash(hasher);
                stroke_width.to_bits().hash(hasher);
                (*shape as u8).hash(hasher);
            }
        }
    }
}

pub fn draw_all_extras(
    canvas: &mut Canvas,
    magnifier_source: Option<&Pixmap>,
    extras: &[ExtraAnnotation],
    image_bounds: (f64, f64, f64, f64),
    image_corners: f32,
    editing_callout: Option<&str>,
) {
    if extras.is_empty() {
        return;
    }
    draw_spotlights(canvas, extras, image_bounds, image_corners);
    for item in extras {
        match item {
            ExtraAnnotation::Spotlight { .. } => {}
            ExtraAnnotation::Magnifier { .. } => {
                draw_magnifier(canvas, item, magnifier_source);
            }
            ExtraAnnotation::Callout { .. } => {
                draw_callout(canvas, item, editing_callout != Some(item.id()));
            }
        }
    }
}

fn draw_spotlights(
    canvas: &mut Canvas,
    extras: &[ExtraAnnotation],
    image_bounds: (f64, f64, f64, f64),
    image_corners: f32,
) {
    let mut dim_alpha = 0.0f64;
    let mut any = false;
    for item in extras {
        if let ExtraAnnotation::Spotlight {
            width,
            height,
            dim_opacity,
            ..
        } = item
        {
            if width.abs() > 0.0 && height.abs() > 0.0 {
                any = true;
                dim_alpha = dim_alpha.max(dim_opacity.clamp(0.05, 0.95));
            }
        }
    }
    if !any {
        return;
    }
    let Some(mut mask) = Pixmap::new(canvas.pixmap().width(), canvas.pixmap().height()) else {
        return;
    };
    let transform = canvas.transform();
    let Some(inverse) = transform.invert() else {
        return;
    };
    let Some(surface_path) = rounded_rect_path(
        image_bounds.0 as f32,
        image_bounds.1 as f32,
        image_bounds.2 as f32,
        image_bounds.3 as f32,
        image_corners.max(0.0),
    )
    .and_then(|path| path.transform(transform)) else {
        return;
    };
    let dim_paint = Paint {
        shader: tiny_skia::Shader::SolidColor(Color::from_rgba8(
            0,
            0,
            0,
            (dim_alpha * 255.0).round() as u8,
        )),
        blend_mode: BlendMode::Source,
        anti_alias: image_corners > 0.0,
        ..Paint::default()
    };
    mask.fill_path(
        &surface_path,
        &dim_paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );

    let clear_paint = Paint {
        blend_mode: BlendMode::Clear,
        anti_alias: true,
        ..Paint::default()
    };
    for item in extras {
        let ExtraAnnotation::Spotlight {
            x,
            y,
            width,
            height,
            radius,
            ..
        } = item
        else {
            continue;
        };
        let (rx, ry, rw, rh) = normalize_rect(*x, *y, *width, *height);
        let Some(cutout) =
            rounded_rect_path(rx as f32, ry as f32, rw as f32, rh as f32, *radius as f32)
                .and_then(|path| path.transform(transform))
        else {
            continue;
        };
        mask.fill_path(
            &cutout,
            &clear_paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    canvas.draw_pixmap_transformed(mask.as_ref(), inverse);
}

fn draw_magnifier(canvas: &mut Canvas, item: &ExtraAnnotation, source: Option<&Pixmap>) {
    let ExtraAnnotation::Magnifier {
        x,
        y,
        width,
        height,
        zoom_factor,
        stroke,
        stroke_width,
        shape,
        ..
    } = item
    else {
        return;
    };
    let (rx, ry, rw, rh) = normalize_rect(*x, *y, *width, *height);
    if rw <= 1.0 || rh <= 1.0 {
        return;
    }
    let lens_path = match shape {
        MagnifierShape::Circle => {
            let cx = (rx + rw / 2.0) as f32;
            let cy = (ry + rh / 2.0) as f32;
            let radius = (rw.min(rh) / 2.0) as f32;
            circle_path(cx, cy, radius)
        }
        MagnifierShape::Rounded => {
            let radius = (rw.min(rh) * 0.18).min(18.0) as f32;
            rounded_rect_path(rx as f32, ry as f32, rw as f32, rh as f32, radius)
        }
    };
    let Some(lens_path) = lens_path else {
        return;
    };
    let transform = canvas.transform();
    let Some(inverse) = transform.invert() else {
        return;
    };

    canvas.save();
    canvas.set_shadow(Some(Shadow {
        color: Color::from_rgba8(0, 0, 0, 82),
        blur: 12.0,
        offset_x: 0.0,
        offset_y: 4.0,
    }));
    canvas.fill_path(
        &lens_path,
        Color::from_rgba8(18, 18, 22, 255),
        FillRule::Winding,
    );
    canvas.set_shadow(None);

    canvas.save();
    canvas.clip_path(&lens_path, FillRule::Winding);
    if let Some(source) = source {
        let zoom = (*zoom_factor).clamp(1.25, 5.0) as f32;
        let cx = (rx + rw / 2.0) as f32;
        let cy = (ry + rh / 2.0) as f32;
        canvas.translate(cx, cy);
        canvas.scale(zoom, zoom);
        canvas.translate(-cx, -cy);
        canvas.draw_pixmap_transformed(source.as_ref(), inverse);
    }
    canvas.restore();

    let border_width = (*stroke_width).max(1.0) as f32;
    let ring_color = parse_or(stroke, Color::WHITE);
    let mut ring = Stroke {
        width: border_width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    canvas.stroke_path(&lens_path, ring_color, &ring);
    if border_width >= 2.0 {
        ring.width = 1.0;
        canvas.stroke_path(&lens_path, with_alpha(Color::BLACK, 0.22), &ring);
    }
    canvas.restore();
}

fn draw_callout(canvas: &mut Canvas, item: &ExtraAnnotation, draw_text: bool) {
    let ExtraAnnotation::Callout {
        x,
        y,
        width,
        height,
        tip_x,
        tip_y,
        text: body,
        fill,
        stroke,
        text_color,
        font_size,
        stroke_width,
        radius,
        ..
    } = item
    else {
        return;
    };
    let (rx, ry, rw, rh) = normalize_rect(*x, *y, *width, *height);
    if rw <= 1.0 || rh <= 1.0 {
        return;
    }
    let Some(bubble) = callout_path(
        rx as f32,
        ry as f32,
        rw as f32,
        rh as f32,
        *tip_x as f32,
        *tip_y as f32,
        *radius as f32,
    ) else {
        return;
    };

    let fill_color = parse_or(fill, Color::from_rgba8(24, 24, 27, 245));
    let stroke_color = parse_or(stroke, Color::from_rgba8(255, 255, 255, 220));
    let resolved_text_color = if text_color.trim().is_empty() {
        contrast_color(fill)
    } else {
        parse_or(text_color, contrast_color(fill))
    };

    canvas.save();
    canvas.set_shadow(Some(Shadow {
        color: Color::from_rgba8(0, 0, 0, 72),
        blur: 10.0,
        offset_x: 0.0,
        offset_y: 3.0,
    }));
    canvas.fill_path(&bubble, fill_color, FillRule::Winding);
    canvas.set_shadow(None);

    if *stroke_width > 0.0 {
        let pen = Stroke {
            width: *stroke_width as f32,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        canvas.stroke_path(&bubble, stroke_color, &pen);
    }

    if draw_text && !body.is_empty() {
        let font_size = (*font_size as f32).clamp(10.0, 72.0);
        let pad_x = (rw as f32 * 0.1).clamp(8.0, 14.0);
        let pad_y = (rh as f32 * 0.1).clamp(6.0, 12.0);
        let inner_w = (rw as f32 - pad_x * 2.0).max(8.0);
        let lines = wrap_callout_lines(body, font_size, inner_w);
        let line_height = font_size * 1.25;
        let total_height = lines.len() as f32 * line_height;
        let center_x = rx as f32 + rw as f32 / 2.0;
        let start_y = (ry as f32 + pad_y).max(ry as f32 + (rh as f32 - total_height) / 2.0)
            + line_height / 2.0;

        if let Some(clip) = rounded_rect_path(
            rx as f32 + 2.0,
            ry as f32 + 2.0,
            (rw as f32 - 4.0).max(1.0),
            (rh as f32 - 4.0).max(1.0),
            (*radius as f32 - 1.0).max(0.0),
        ) {
            canvas.save();
            canvas.clip_path(&clip, FillRule::Winding);
            for (index, line) in lines.iter().enumerate() {
                text::fill_text(
                    canvas,
                    line,
                    "sans",
                    font_size,
                    center_x,
                    start_y + index as f32 * line_height,
                    resolved_text_color,
                    Align::Center,
                    Baseline::Middle,
                );
            }
            canvas.restore();
        }
    }
    canvas.restore();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TailEdge {
    Top,
    Right,
    Bottom,
    Left,
}

fn callout_path(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    tip_x: f32,
    tip_y: f32,
    radius: f32,
) -> Option<Path> {
    let r = radius.min(width / 2.0).min(height / 2.0).max(0.0);
    let inside = tip_x >= x - 2.0
        && tip_x <= x + width + 2.0
        && tip_y >= y - 2.0
        && tip_y <= y + height + 2.0;
    if inside {
        return rounded_rect_path(x, y, width, height, r);
    }

    let cx = x + width / 2.0;
    let cy = y + height / 2.0;
    let dx = tip_x - cx;
    let dy = tip_y - cy;
    let edge = if (dy.abs() / height.max(1.0)) >= (dx.abs() / width.max(1.0)) {
        if dy >= 0.0 {
            TailEdge::Bottom
        } else {
            TailEdge::Top
        }
    } else if dx >= 0.0 {
        TailEdge::Right
    } else {
        TailEdge::Left
    };

    let base_half = (width.min(height) * 0.14).clamp(5.0, 14.0);
    let mut builder = PathBuilder::new();
    builder.move_to(x + r, y);

    if edge == TailEdge::Top {
        let min_a = x + r + base_half;
        let max_a = x + width - r - base_half;
        if max_a > min_a {
            let anchor = tip_x.clamp(min_a, max_a);
            builder.line_to(anchor - base_half, y);
            builder.line_to(tip_x, tip_y);
            builder.line_to(anchor + base_half, y);
        }
    }
    builder.line_to(x + width - r, y);
    builder.quad_to(x + width, y, x + width, y + r);

    if edge == TailEdge::Right {
        let min_a = y + r + base_half;
        let max_a = y + height - r - base_half;
        if max_a > min_a {
            let anchor = tip_y.clamp(min_a, max_a);
            builder.line_to(x + width, anchor - base_half);
            builder.line_to(tip_x, tip_y);
            builder.line_to(x + width, anchor + base_half);
        }
    }
    builder.line_to(x + width, y + height - r);
    builder.quad_to(x + width, y + height, x + width - r, y + height);

    if edge == TailEdge::Bottom {
        let min_a = x + r + base_half;
        let max_a = x + width - r - base_half;
        if max_a > min_a {
            let anchor = tip_x.clamp(min_a, max_a);
            builder.line_to(anchor + base_half, y + height);
            builder.line_to(tip_x, tip_y);
            builder.line_to(anchor - base_half, y + height);
        }
    }
    builder.line_to(x + r, y + height);
    builder.quad_to(x, y + height, x, y + height - r);

    if edge == TailEdge::Left {
        let min_a = y + r + base_half;
        let max_a = y + height - r - base_half;
        if max_a > min_a {
            let anchor = tip_y.clamp(min_a, max_a);
            builder.line_to(x, anchor + base_half);
            builder.line_to(tip_x, tip_y);
            builder.line_to(x, anchor - base_half);
        }
    }
    builder.line_to(x, y + r);
    builder.quad_to(x, y, x + r, y);
    builder.close();
    builder.finish()
}

fn wrap_callout_lines(content: &str, font_size: f32, max_width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for raw_line in content.split('\n') {
        if raw_line.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        for word in raw_line.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            if text::measure(&candidate, "sans", font_size).width <= max_width || current.is_empty()
            {
                current = candidate;
            } else {
                lines.push(current);
                current = word.to_string();
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    lines
}

fn point_to_segment_distance(px: f64, py: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1e-6 {
        return (px - x1).hypot(py - y1);
    }
    let t = (((px - x1) * dx + (py - y1) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = x1 + t * dx;
    let proj_y = y1 + t * dy;
    (px - proj_x).hypot(py - proj_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spotlight_unions_multiple_cutouts_and_preserves_cutout_brightness() {
        let base = Pixmap::from_vec(
            vec![200; 100 * 80 * 4],
            tiny_skia::IntSize::from_wh(100, 80).unwrap(),
        )
        .unwrap();
        let mut canvas = Canvas::from_pixmap(base);
        let extras = vec![
            ExtraAnnotation::Spotlight {
                id: "s1".into(),
                x: 10.0,
                y: 10.0,
                width: 30.0,
                height: 30.0,
                radius: 0.0,
                dim_opacity: 0.5,
            },
            ExtraAnnotation::Spotlight {
                id: "s2".into(),
                x: 25.0,
                y: 25.0,
                width: 35.0,
                height: 30.0,
                radius: 0.0,
                dim_opacity: 0.5,
            },
        ];
        draw_all_extras(
            &mut canvas,
            None,
            &extras,
            (0.0, 0.0, 100.0, 80.0),
            0.0,
            None,
        );
        let pixmap = canvas.into_pixmap();

        let outside = pixmap.pixel(5, 5).unwrap();
        assert!(
            outside.red() < 120,
            "outside pixel should be dimmed: {outside:?}"
        );
        let overlap_cutout = pixmap.pixel(30, 30).unwrap();
        assert_eq!(overlap_cutout.red(), 200);
        let second_cutout = pixmap.pixel(50, 45).unwrap();
        assert_eq!(second_cutout.red(), 200);
    }

    #[test]
    fn magnifier_zooms_underlying_pixels_around_lens_center() {
        let mut base = Pixmap::new(80, 80).unwrap();
        let mut builder = PathBuilder::new();
        builder.push_rect(tiny_skia::Rect::from_xywh(35.0, 35.0, 10.0, 10.0).unwrap());
        let paint = Paint {
            shader: tiny_skia::Shader::SolidColor(Color::from_rgba8(240, 40, 40, 255)),
            ..Paint::default()
        };
        base.fill_path(
            &builder.finish().unwrap(),
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );

        let mut canvas = Canvas::from_pixmap(base.clone());
        let extras = vec![ExtraAnnotation::Magnifier {
            id: "m1".into(),
            x: 20.0,
            y: 20.0,
            width: 40.0,
            height: 40.0,
            zoom_factor: 2.0,
            stroke: "#ffffff".into(),
            stroke_width: 2.0,
            shape: MagnifierShape::Circle,
        }];
        draw_all_extras(
            &mut canvas,
            Some(&base),
            &extras,
            (0.0, 0.0, 80.0, 80.0),
            0.0,
            None,
        );
        let pixmap = canvas.into_pixmap();

        let expanded_sample = pixmap.pixel(48, 40).unwrap();
        assert!(expanded_sample.red() > 200 && expanded_sample.blue() < 50);
    }

    #[test]
    fn callout_draws_bubble_with_tail_and_supports_hit_test_and_tip_drag() {
        let mut callout = ExtraAnnotation::Callout {
            id: "c1".into(),
            x: 20.0,
            y: 20.0,
            width: 120.0,
            height: 44.0,
            tip_x: 10.0,
            tip_y: 80.0,
            text: "Check token".into(),
            fill: "#18181b".into(),
            stroke: "#ffffff".into(),
            text_color: "#ffffff".into(),
            font_size: 14.0,
            stroke_width: 2.0,
            radius: 10.0,
        };
        assert_eq!(
            callout.handle_at(10.0, 80.0, 8.0),
            Some(ExtraHandle::CalloutTip)
        );
        assert!(callout.contains_point(50.0, 40.0, 4.0));
        callout.apply_resize(ExtraHandle::CalloutTip, 15.0, 95.0);
        assert_eq!(callout.callout_tip(), Some((15.0, 95.0)));

        let base = Pixmap::new(160, 120).unwrap();
        let mut canvas = Canvas::from_pixmap(base);
        draw_all_extras(
            &mut canvas,
            None,
            &[callout],
            (0.0, 0.0, 160.0, 120.0),
            0.0,
            None,
        );
        let pixmap = canvas.into_pixmap();
        assert!(pixmap.pixel(50, 40).unwrap().alpha() > 200);
        assert!(pixmap.pixel(15, 92).unwrap().alpha() > 0);
    }

    #[test]
    fn draw_all_extras_clips_only_spotlight_to_rounded_corners_and_skips_editing_text() {
        let base = Pixmap::new(120, 100).unwrap();
        let mut canvas = Canvas::from_pixmap(base);
        let extras = vec![
            ExtraAnnotation::Spotlight {
                id: "sp1".into(),
                x: 40.0,
                y: 30.0,
                width: 40.0,
                height: 40.0,
                radius: 4.0,
                dim_opacity: 0.6,
            },
            ExtraAnnotation::Callout {
                id: "ca1".into(),
                x: 16.0,
                y: 20.0,
                width: 80.0,
                height: 36.0,
                tip_x: 3.0,
                tip_y: 3.0,
                text: "Hidden while editing".into(),
                fill: "#111111".into(),
                stroke: "#ffffff".into(),
                text_color: "#ffffff".into(),
                font_size: 14.0,
                stroke_width: 2.0,
                radius: 6.0,
            },
        ];
        draw_all_extras(
            &mut canvas,
            None,
            &extras,
            (0.0, 0.0, 120.0, 100.0),
            24.0,
            Some("ca1"),
        );
        let pixmap = canvas.into_pixmap();
        assert_eq!(pixmap.pixel(0, 0).unwrap().alpha(), 0);
        assert!(pixmap.pixel(5, 30).unwrap().alpha() > 100);
        assert!(pixmap.pixel(3, 3).unwrap().alpha() > 0);
        let center = pixmap.pixel(56, 38).unwrap();
        assert_eq!((center.red(), center.green(), center.blue()), (17, 17, 17));
    }

    #[test]
    fn extra_annotation_serde_round_trips() {
        let extras = vec![
            ExtraAnnotation::Spotlight {
                id: "sp1".into(),
                x: 10.0,
                y: 20.0,
                width: 100.0,
                height: 80.0,
                radius: 12.0,
                dim_opacity: 0.6,
            },
            ExtraAnnotation::Callout {
                id: "ca1".into(),
                x: 30.0,
                y: 40.0,
                width: 140.0,
                height: 50.0,
                tip_x: 20.0,
                tip_y: 105.0,
                text: "Note".into(),
                fill: "#111111".into(),
                stroke: "#ffffff".into(),
                text_color: "#ffffff".into(),
                font_size: 15.0,
                stroke_width: 2.0,
                radius: 10.0,
            },
            ExtraAnnotation::Magnifier {
                id: "mg1".into(),
                x: 80.0,
                y: 30.0,
                width: 64.0,
                height: 64.0,
                zoom_factor: 2.5,
                stroke: "#ffffff".into(),
                stroke_width: 3.0,
                shape: MagnifierShape::Rounded,
            },
        ];
        let json = serde_json::to_string(&extras).unwrap();
        let decoded: Vec<ExtraAnnotation> = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, extras);
    }
}
