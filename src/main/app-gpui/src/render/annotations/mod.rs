mod draw;
mod hit_test;
mod redact;
mod scale;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub use draw::screenshot_blackout_rect;
pub use draw::{
    draw, draw_all_screenshot, draw_screenshot, draw_screenshot_paint, freehand_segments,
    highlighter_outline, pen_outline, screenshot_paints, ScreenshotPaint, RECTANGLE_CORNER_RADIUS,
};
pub use hit_test::screenshot_annotation_at;
pub use scale::scale_to_composition;
