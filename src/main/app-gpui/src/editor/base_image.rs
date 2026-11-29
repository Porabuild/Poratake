use std::sync::Arc;

use herogpui::gpui::RenderImage;
use image::RgbaImage;
use tiny_skia::Pixmap;

pub(crate) struct BaseImage {
    render: Arc<RenderImage>,
    width: u32,
    height: u32,
    opaque: bool,
}

impl BaseImage {
    pub(crate) fn new(mut pixels: RgbaImage) -> Self {
        let mut opaque = true;
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            opaque &= pixel[3] == 255;
        }
        Self::from_bgra(pixels, opaque)
    }

    fn from_bgra(pixels: RgbaImage, opaque: bool) -> Self {
        let (width, height) = pixels.dimensions();
        let render = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            pixels
        )]));
        Self {
            render,
            width,
            height,
            opaque,
        }
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn height(&self) -> u32 {
        self.height
    }

    pub(crate) fn is_opaque(&self) -> bool {
        self.opaque
    }

    pub(crate) fn render_image(&self) -> Arc<RenderImage> {
        self.render.clone()
    }

    fn bytes(&self) -> &[u8] {
        self.render.as_bytes(0).expect("base image has one frame")
    }

    fn crop_bgra(&self, x: u32, y: u32, width: u32, height: u32) -> RgbaImage {
        let x = x.min(self.width);
        let y = y.min(self.height);
        let width = width.min(self.width - x);
        let height = height.min(self.height - y);
        let row_bytes = width as usize * 4;
        let mut pixels = Vec::with_capacity(row_bytes * height as usize);
        for row in y..y + height {
            let start = (row as usize * self.width as usize + x as usize) * 4;
            pixels.extend_from_slice(&self.bytes()[start..start + row_bytes]);
        }
        RgbaImage::from_raw(width, height, pixels).expect("crop has four bytes per pixel")
    }

    pub(crate) fn crop(&self, x: u32, y: u32, width: u32, height: u32) -> Self {
        let pixels = self.crop_bgra(x, y, width, height);
        let opaque = self.opaque
            || pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255);
        Self::from_bgra(pixels, opaque)
    }

    pub(crate) fn rgba_crop(&self, x: u32, y: u32, width: u32, height: u32) -> RgbaImage {
        let mut crop = self.crop_bgra(x, y, width, height);
        for pixel in crop.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        crop
    }

    #[cfg(any(test, feature = "parity"))]
    pub(crate) fn to_rgba8(&self) -> RgbaImage {
        self.rgba_crop(0, 0, self.width, self.height)
    }

    pub(crate) fn premultiplied(&self) -> Option<(Pixmap, bool)> {
        crate::render::gradient::premultiply_bgra(self.width, self.height, self.bytes())
    }

    pub(crate) fn balance_bounds(&self) -> Option<crate::render::color_detection::ContentBounds> {
        crate::render::color_detection::balance_bgra(self.width, self.height, self.bytes())
    }

    pub(crate) fn inset_color(
        &self,
        crop: crate::render::color_detection::ContentBounds,
    ) -> Option<String> {
        crate::render::color_detection::dominant_inset_color_bgra(
            self.width,
            self.height,
            self.bytes(),
            crop,
        )
    }

    pub(crate) fn encode_png(&self) -> anyhow::Result<Vec<u8>> {
        crate::render::images::encode_bgra_srgb_png(self.width, self.height, self.bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_takes_ownership_and_crops_without_swapping_colors() {
        let mut rgba = RgbaImage::from_raw(2, 1, vec![8, 28, 48, 255, 70, 60, 50, 128]).unwrap();
        let bytes = rgba.as_mut_ptr();
        let base = BaseImage::new(rgba);
        assert_eq!(base.bytes().as_ptr(), bytes);
        assert_eq!(base.bytes(), &[48, 28, 8, 255, 50, 60, 70, 128]);
        assert!(!base.is_opaque());
        let cropped = base.crop(0, 0, 1, 1);
        assert!(cropped.is_opaque());
        assert_eq!(cropped.to_rgba8().as_raw(), &[8, 28, 48, 255]);
        assert_eq!(base.rgba_crop(1, 0, 1, 1).as_raw(), &[70, 60, 50, 128]);
    }
}
