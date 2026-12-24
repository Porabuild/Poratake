use std::sync::Arc;

use gpui::{Bounds, Pixels};
use herogpui::gpui;

/// Tailwind `blur-md` is `blur(12px)`, and CSS filter blur takes a standard
/// deviation, so this is the sigma directly.
const BLUR_SIGMA: f32 = 12.0;

/// What the cached backdrop was built for. A change in any of these invalidates
/// it; nothing else can affect the sampled pixels.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct BackdropKey {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

pub struct ZoomBackdrop {
    key: BackdropKey,
    image: Arc<gpui::RenderImage>,
}

impl ZoomBackdrop {
    pub fn image(&self) -> Arc<gpui::RenderImage> {
        self.image.clone()
    }

    pub fn key(&self) -> BackdropKey {
        self.key
    }
}

/// The bar's rectangle in image pixels, or `None` when it is not entirely over
/// the capture — in which case the backdrop it would blur is flat and the plain
/// surface is already right.
pub fn sample_rect(
    bar: Bounds<Pixels>,
    content: Bounds<Pixels>,
    zoom: f32,
    image_width: f32,
    image_height: f32,
) -> Option<BackdropKey> {
    if zoom <= 0.0 || bar.size.width <= Pixels::ZERO || bar.size.height <= Pixels::ZERO {
        return None;
    }

    let left = (f32::from(bar.origin.x - content.origin.x)) / zoom;
    let top = (f32::from(bar.origin.y - content.origin.y)) / zoom;
    let width = f32::from(bar.size.width) / zoom;
    let height = f32::from(bar.size.height) / zoom;

    // Only when the whole bar is over the capture; a partial overlap would need
    // the wallpaper raster too, and blur over the flat remainder is identity.
    if left < 0.0 || top < 0.0 || left + width > image_width || top + height > image_height {
        return None;
    }

    Some(BackdropKey {
        x: left.floor() as i32,
        y: top.floor() as i32,
        width: (width.ceil() as u32).max(1),
        height: (height.ceil() as u32).max(1),
    })
}

/// Crops the capture to `key`, blurs it, and uploads it. Returns the existing
/// backdrop untouched when the key has not moved.
pub(crate) fn build(
    key: BackdropKey,
    base: &crate::editor::base_image::BaseImage,
) -> Option<ZoomBackdrop> {
    let crop = base.rgba_crop(key.x as u32, key.y as u32, key.width, key.height);
    let mut pixmap = crate::editor::export::from_rgba(&crop)?;
    crate::render::blur::blur(&mut pixmap, BLUR_SIGMA);
    let blurred = image::RgbaImage::from_raw(
        pixmap.width(),
        pixmap.height(),
        crate::video::composition::opaque::bgra(&pixmap),
    )?;

    let frame = image::Frame::new(blurred);
    Some(ZoomBackdrop {
        key,
        image: Arc::new(gpui::RenderImage::new(vec![frame])),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{px, size};
    use herogpui::gpui;

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds {
            origin: gpui::point(px(x), px(y)),
            size: size(px(w), px(h)),
        }
    }

    #[test]
    fn maps_the_bar_into_image_space_through_the_zoom() {
        let content = bounds(100.0, 50.0, 800.0, 600.0);
        let bar = bounds(760.0, 590.0, 110.0, 36.0);
        // At 1x the offset is a plain subtraction.
        let key = sample_rect(bar, content, 1.0, 800.0, 600.0).expect("over the capture");
        assert_eq!((key.x, key.y), (660, 540));
        assert_eq!((key.width, key.height), (110, 36));
    }

    #[test]
    fn a_zoomed_canvas_samples_a_proportionally_smaller_region() {
        let content = bounds(0.0, 0.0, 1600.0, 1200.0);
        let bar = bounds(1400.0, 1100.0, 110.0, 36.0);
        let key = sample_rect(bar, content, 2.0, 800.0, 600.0).expect("over the capture");
        assert_eq!((key.x, key.y), (700, 550));
        // Half the screen size, because each image pixel covers two on screen.
        assert_eq!((key.width, key.height), (55, 18));
    }

    #[test]
    fn declines_when_the_bar_is_not_entirely_over_the_capture() {
        let content = bounds(0.0, 0.0, 800.0, 600.0);
        // Hanging off the right edge, e.g. over a wallpaper margin.
        assert!(sample_rect(
            bounds(750.0, 500.0, 110.0, 36.0),
            content,
            1.0,
            800.0,
            600.0
        )
        .is_none());
        // Above the capture entirely.
        assert!(
            sample_rect(bounds(10.0, -80.0, 110.0, 36.0), content, 1.0, 800.0, 600.0).is_none()
        );
        // A degenerate bar, before the first layout has measured it.
        assert!(sample_rect(bounds(0.0, 0.0, 0.0, 0.0), content, 1.0, 800.0, 600.0).is_none());
    }

    #[test]
    fn builds_a_blurred_backdrop_for_the_requested_region() {
        let base = crate::editor::base_image::BaseImage::new(image::RgbaImage::new(200, 200));
        let key = BackdropKey {
            x: 10,
            y: 10,
            width: 40,
            height: 20,
        };
        let built = build(key, &base).expect("built");
        assert_eq!(built.key(), key);
        assert_eq!(built.image().size(0).width.0, 40);
        assert_eq!(built.image().size(0).height.0, 20);
    }

    #[test]
    fn outputs_bgra_pixels_without_swapping_red_and_blue() {
        let mut solid_red = image::RgbaImage::new(32, 32);
        for pixel in solid_red.pixels_mut() {
            *pixel = image::Rgba([255, 0, 0, 255]);
        }
        let base = crate::editor::base_image::BaseImage::new(solid_red);
        let key = BackdropKey {
            x: 0,
            y: 0,
            width: 32,
            height: 32,
        };
        let backdrop = build(key, &base).expect("built");
        let bytes = backdrop.image().as_bytes(0).expect("bytes").to_vec();
        assert_eq!(&bytes[..4], &[0, 0, 255, 255]);
    }
}
