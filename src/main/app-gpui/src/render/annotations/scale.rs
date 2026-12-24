use crate::editor::annotations::{Annotation, Offset};

pub fn scale_to_composition(annotation: &Annotation, scale_x: f64, scale_y: f64) -> Annotation {
    let scale = (scale_x + scale_y) / 2.0;
    let scale_points = |points: &[f64]| -> Vec<f64> {
        points
            .iter()
            .enumerate()
            .map(|(index, value)| value * if index % 2 == 0 { scale_x } else { scale_y })
            .collect()
    };

    match annotation.clone() {
        Annotation::Pen {
            id,
            points,
            stroke,
            stroke_width,
        } => Annotation::Pen {
            id,
            points: scale_points(&points),
            stroke,
            stroke_width: stroke_width * scale,
        },
        Annotation::Highlight {
            id,
            points,
            fill,
            opacity,
            stroke_width,
        } => Annotation::Highlight {
            id,
            points: scale_points(&points),
            fill,
            opacity,
            stroke_width: stroke_width * scale,
        },
        Annotation::Rectangle {
            id,
            x,
            y,
            width,
            height,
            stroke,
            stroke_width,
            fill,
        } => Annotation::Rectangle {
            id,
            x: x * scale_x,
            y: y * scale_y,
            width: width * scale_x,
            height: height * scale_y,
            stroke,
            stroke_width,
            fill,
        },
        Annotation::Redact {
            id,
            x,
            y,
            width,
            height,
            style,
            intensity,
        } => Annotation::Redact {
            id,
            x: x * scale_x,
            y: y * scale_y,
            width: width * scale_x,
            height: height * scale_y,
            style,
            intensity,
        },
        Annotation::Circle {
            id,
            x,
            y,
            radius,
            stroke,
            stroke_width,
            fill,
        } => Annotation::Circle {
            id,
            x: x * scale_x,
            y: y * scale_y,
            radius: radius * scale,
            stroke,
            stroke_width,
            fill,
        },
        Annotation::Line {
            id,
            points,
            stroke,
            stroke_width,
        } => Annotation::Line {
            id,
            points: [
                points[0] * scale_x,
                points[1] * scale_y,
                points[2] * scale_x,
                points[3] * scale_y,
            ],
            stroke,
            stroke_width: stroke_width * scale,
        },
        Annotation::Arrow {
            id,
            points,
            stroke,
            stroke_width,
            arrow_style,
            bend_offset,
        } => Annotation::Arrow {
            id,
            points: [
                points[0] * scale_x,
                points[1] * scale_y,
                points[2] * scale_x,
                points[3] * scale_y,
            ],
            stroke,
            stroke_width: stroke_width * scale,
            arrow_style,
            bend_offset: bend_offset.map(|offset| Offset {
                x: offset.x * scale_x,
                y: offset.y * scale_y,
            }),
        },
        Annotation::Text {
            id,
            x,
            y,
            text,
            font_size,
            fill,
            font_family,
            background_color,
            background_opacity,
            background_padding,
            background_radius,
            rotation,
        } => Annotation::Text {
            id,
            x: x * scale_x,
            y: y * scale_y,
            text,
            font_size: font_size * scale,
            fill,
            font_family,
            background_color,
            background_opacity,
            background_padding: background_padding.map(|padding| Offset {
                x: padding.x * scale,
                y: padding.y * scale,
            }),
            background_radius: background_radius.map(|radius| radius * scale),
            rotation,
        },
        Annotation::Number {
            id,
            x,
            y,
            value,
            display_value,
            fill,
            size,
        } => Annotation::Number {
            id,
            x: x * scale_x,
            y: y * scale_y,
            value,
            display_value,
            fill,
            size,
        },
    }
}
