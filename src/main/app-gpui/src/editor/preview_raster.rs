use std::sync::Arc;

use gpui::RenderImage;
use herogpui::gpui;
#[cfg(test)]
use tiny_skia::Pixmap;

#[cfg(test)]
use crate::editor::annotations::Annotation;
#[cfg(test)]
use crate::render::annotations as renderer;
#[cfg(test)]
use crate::render::annotations::ScreenshotPaint;
#[cfg(test)]
use crate::render::canvas::Canvas;

pub(super) const MAX_PATCH_PIXELS: f64 = 8_388_608.0;
pub(super) const MAX_PATCH_DIMENSION: f64 = 16_384.0;
pub(super) const MAX_INTERACTIVE_BLUR_PIXELS: f64 = 131_072.0;
pub(super) const CACHE_TTL_FRAMES: u64 = 4;
pub(super) const DRAG_CACHE_TTL_FRAMES: u64 = 1;

#[derive(Clone, Copy)]
pub struct RoundedClip<'a> {
    pub width: u32,
    pub height: u32,
    pub offset_x: i64,
    pub offset_y: i64,
    pub edges: &'a [crate::editor::export::PreviewEdgeImage],
}

#[derive(Clone, Copy)]
pub struct Surface<'a> {
    pub image_id: Option<gpui::ImageId>,
    pub width: u32,
    pub height: u32,
    pub offset_x: f64,
    pub offset_y: f64,
    pub source_is_composed: bool,
    pub align_to_composition_grid: bool,
    pub native_scale: f64,
    pub rounded_clip: Option<RoundedClip<'a>>,
    pub pixels: Option<&'a [u8]>,
    pub matte: Option<[u8; 3]>,
    pub matte_image: Option<(&'a RenderImage, f64, f64)>,
    pub composite_backdrop: bool,
}

impl Surface<'_> {
    pub(super) fn composition_origin(&self) -> (f64, f64) {
        self.matte_image
            .filter(|_| self.composite_backdrop)
            .map(|(_, x, y)| (x, y))
            .unwrap_or((self.offset_x, self.offset_y))
    }

    pub(super) fn device_phase(&self, scale: f64) -> (f64, f64) {
        if !self.align_to_composition_grid || self.rounded_clip.is_some() {
            return (0., 0.);
        }
        let (x, y) = self.composition_origin();
        ((x * scale).rem_euclid(1.), (y * scale).rem_euclid(1.))
    }

    pub(super) fn device_rect(
        &self,
        bounds: (f64, f64, f64, f64),
        scale: f64,
    ) -> (f64, f64, u32, u32) {
        let (px, py) = self.device_phase(scale);
        let axis = |start: f64, end: f64, phase: f64| {
            let first = (start * scale + phase).floor();
            let last = (end * scale + phase).ceil();
            (first - phase, (last - first).max(1.) as u32)
        };
        let (x, width) = axis(bounds.0, bounds.2, px);
        let (y, height) = axis(bounds.1, bounds.3, py);
        (x, y, width, height)
    }

    pub(super) fn content_bounds(&self) -> (f64, f64, f64, f64) {
        self.rounded_clip
            .map(|clip| (0.0, 0.0, f64::from(clip.width), f64::from(clip.height)))
            .unwrap_or_else(|| self.bounds())
    }

    pub(super) fn bounds(&self) -> (f64, f64, f64, f64) {
        if let Some((image, x, y)) = self
            .matte_image
            .filter(|_| self.composite_backdrop || self.rounded_clip.is_some())
        {
            let size = image.size(0);
            return (
                -x,
                -y,
                f64::from(u32::from(size.width)) - x,
                f64::from(u32::from(size.height)) - y,
            );
        }
        (
            -self.offset_x,
            -self.offset_y,
            f64::from(self.width) - self.offset_x,
            f64::from(self.height) - self.offset_y,
        )
    }
}

#[cfg(test)]
pub struct Patch {
    pub pixmap: Pixmap,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone)]
pub struct PatchImage {
    pub image: Arc<RenderImage>,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub struct SamplingGrid {
    pub origin: (f32, f32),
    pub stage_bounds: (f32, f32, f32, f32),
    pub viewport: Option<(f32, f32, f32, f32)>,
    pub stage_size: (f64, f64),
    pub offset: (f64, f64),
    pub zoom: f32,
    pub dpi: f32,
}

#[cfg(test)]
mod aligned;
mod bounds;
mod cache;
mod composite;
mod hash;
mod sprites;

#[cfg(test)]
pub use aligned::aligned_image;
#[cfg(test)]
pub use bounds::is_rasterized;
pub use cache::{advance_frame, clear, clear_cache, end_frame, LayerBacking, LayerSlot};
#[cfg(test)]
pub use cache::{begin_frame, FrameKeys};
#[cfg(test)]
pub use composite::image;
pub use composite::{composite_layer, effect_over_layer, extras_layer};
#[cfg(test)]
pub use sprites::interactive_redact_image;
pub use sprites::{halo_sprite_image, sprite_image};

#[cfg(test)]
use aligned::{aligned_images_with_limit, AlignedSampling};
#[cfg(test)]
use bounds::{fit_scale, patch, patch_padded, raster_bounds};
#[cfg(test)]
use cache::{render_image, CACHE};
#[cfg(test)]
use hash::fingerprint;

#[cfg(test)]
mod composite_tests;
#[cfg(test)]
mod raster_tests;
#[cfg(test)]
mod redaction_tests;
#[cfg(test)]
mod rounded_tests;
#[cfg(test)]
mod tests;
