use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::sync::Arc;

use gpui::RenderImage;
use herogpui::gpui;

use crate::render::annotations::ScreenshotPaint;

use super::bounds::{
    clipped_patch_bounds, padded, paint_target_bounds, patch_bounds, patch_scale, raster_bounds,
    render_patch, replay_bounds,
};
use super::cache::{Entry, FrameKeys, CACHE, FRAME};
use super::hash::fingerprint;
use super::{Patch, PatchImage, SamplingGrid, Surface, MAX_PATCH_DIMENSION, MAX_PATCH_PIXELS};

#[cfg(test)]
#[derive(Clone, Copy)]
struct AlignedBounds {
    left: f64,
    top: f64,
    scale_x: f64,
    scale_y: f64,
    pixels: (f64, f64, f64, f64),
}

#[cfg(test)]
fn aligned_bounds(
    paint: ScreenshotPaint<'_>,
    surface: &Surface,
    grid: SamplingGrid,
) -> Option<AlignedBounds> {
    let snap = |value: f32| {
        let value = value * grid.dpi;
        (value.abs() - 0.5).ceil().copysign(value) as f64
    };
    let left = snap(grid.stage_bounds.0);
    let top = snap(grid.stage_bounds.1);
    let scale_x = (snap(grid.stage_bounds.0 + grid.stage_bounds.2) - left) / grid.stage_size.0;
    let scale_y = (snap(grid.stage_bounds.1 + grid.stage_bounds.3) - top) / grid.stage_size.1;
    if scale_x <= 0. || scale_y <= 0. {
        return None;
    }
    let annotation = paint.annotation();
    let bounds = raster_bounds(annotation, surface, 1.)?;
    let composition_origin = surface.composition_origin();
    let target = padded(
        paint_target_bounds(annotation, bounds, composition_origin),
        1.,
    );
    let (surface_left, surface_top, surface_right, surface_bottom) = surface.bounds();
    let target = (
        target.0.max(surface_left),
        target.1.max(surface_top),
        target.2.min(surface_right),
        target.3.min(surface_bottom),
    );
    if target.2 <= target.0 || target.3 <= target.1 {
        return None;
    }
    let mut x0 = (left + (target.0 + grid.offset.0) * scale_x).floor();
    let mut y0 = (top + (target.1 + grid.offset.1) * scale_y).floor();
    let mut x1 = (left + (target.2 + grid.offset.0) * scale_x).ceil();
    let mut y1 = (top + (target.3 + grid.offset.1) * scale_y).ceil();
    if let Some((x, y, width, height)) = grid.viewport {
        x0 = x0.max(f64::from(x * grid.dpi).floor() - 1.);
        y0 = y0.max(f64::from(y * grid.dpi).floor() - 1.);
        x1 = x1.min(f64::from((x + width) * grid.dpi).ceil() + 1.);
        y1 = y1.min(f64::from((y + height) * grid.dpi).ceil() + 1.);
    }
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(AlignedBounds {
        left,
        top,
        scale_x,
        scale_y,
        pixels: (x0, y0, x1, y1),
    })
}

#[cfg(test)]
pub fn aligned_image(
    keys: &FrameKeys,
    index: usize,
    paint: ScreenshotPaint<'_>,
    beneath: &[ScreenshotPaint<'_>],
    surface: &Surface,
    grid: SamplingGrid,
) -> Option<PatchImage> {
    aligned_tile(keys, index, paint, beneath, surface, grid, None)
}

#[cfg(test)]
pub(super) fn aligned_images_with_limit(
    keys: &FrameKeys,
    index: usize,
    paint: ScreenshotPaint<'_>,
    beneath: &[ScreenshotPaint<'_>],
    surface: &Surface,
    grid: SamplingGrid,
    max_pixels: f64,
) -> Option<Vec<PatchImage>> {
    if !max_pixels.is_finite() || max_pixels < 1. {
        return None;
    }
    let bounds = aligned_bounds(paint, surface, grid)?.pixels;
    let width = bounds.2 - bounds.0;
    let height = bounds.3 - bounds.1;
    if width <= MAX_PATCH_DIMENSION && height <= MAX_PATCH_DIMENSION && width * height <= max_pixels
    {
        return Some(vec![aligned_image(
            keys, index, paint, beneath, surface, grid,
        )?]);
    }
    let tile_size = max_pixels.sqrt().floor().min(MAX_PATCH_DIMENSION);
    let mut patches = Vec::new();
    let mut y = bounds.1;
    while y < bounds.3 {
        let bottom = (y + tile_size).min(bounds.3);
        let mut x = bounds.0;
        while x < bounds.2 {
            let right = (x + tile_size).min(bounds.2);
            patches.push(aligned_tile(
                keys,
                index,
                paint,
                beneath,
                surface,
                grid,
                Some((x, y, right, bottom)),
            )?);
            x = right;
        }
        y = bottom;
    }
    Some(patches)
}

#[cfg(test)]
pub(super) fn aligned_tile(
    keys: &FrameKeys,
    index: usize,
    paint: ScreenshotPaint<'_>,
    beneath: &[ScreenshotPaint<'_>],
    surface: &Surface,
    grid: SamplingGrid,
    clip: Option<(f64, f64, f64, f64)>,
) -> Option<PatchImage> {
    surface.pixels?;
    let snap = |value: f32| {
        let value = value * grid.dpi;
        (value.abs() - 0.5).ceil().copysign(value) as f64
    };
    let left_snapped = snap(grid.stage_bounds.0);
    let top_snapped = snap(grid.stage_bounds.1);
    let scale_x =
        (snap(grid.stage_bounds.0 + grid.stage_bounds.2) - left_snapped) / grid.stage_size.0;
    let scale_y =
        (snap(grid.stage_bounds.1 + grid.stage_bounds.3) - top_snapped) / grid.stage_size.1;
    if scale_x <= 0. || scale_y <= 0. {
        return None;
    }
    let guard = (1. / scale_x.min(scale_y)).ceil() + 2.;
    let mut hasher = DefaultHasher::new();
    hasher.write_u64(fingerprint(
        keys, index, paint, beneath, surface, 1., guard,
    )?);
    hasher.write_u8(1);
    hasher.write_u64((left_snapped - snap(grid.origin.0)).to_bits());
    hasher.write_u64((top_snapped - snap(grid.origin.1)).to_bits());
    hasher.write_u64((snap(grid.stage_bounds.0 + grid.stage_bounds.2) - left_snapped).to_bits());
    hasher.write_u64((snap(grid.stage_bounds.1 + grid.stage_bounds.3) - top_snapped).to_bits());
    for value in [
        grid.stage_bounds.2,
        grid.stage_bounds.3,
        grid.zoom,
        grid.dpi,
    ] {
        hasher.write_u32(value.to_bits());
    }
    for value in [
        grid.stage_size.0,
        grid.stage_size.1,
        grid.offset.0,
        grid.offset.1,
    ] {
        hasher.write_u64(value.to_bits());
    }
    if let Some((x, y, width, height)) = grid.viewport {
        hasher.write_u8(1);
        for value in [x - grid.origin.0, y - grid.origin.1, width, height] {
            hasher.write_u32(value.to_bits());
        }
    } else {
        hasher.write_u8(0);
    }
    if let Some((left, top, right, bottom)) = clip {
        hasher.write_u8(1);
        for value in [
            left - snap(grid.origin.0),
            top - snap(grid.origin.1),
            right - left,
            bottom - top,
        ] {
            hasher.write_u64(value.to_bits());
        }
    } else {
        hasher.write_u8(0);
    }
    let key = hasher.finish();
    let frame = FRAME.with(|frame| frame.get());
    let cached = CACHE.with(|cache| {
        cache.borrow_mut().get_mut(&key).map(|entry| {
            entry.frame = frame;
            entry.patch.clone()
        })
    });
    if let Some(cached) = cached {
        return Some(cached);
    }
    let bounds = aligned_bounds(paint, surface, grid)?;
    let AlignedBounds {
        left,
        top,
        scale_x,
        scale_y,
        pixels: (mut x0, mut y0, mut x1, mut y1),
    } = bounds;
    if let Some((clip_left, clip_top, clip_right, clip_bottom)) = clip {
        x0 = x0.max(clip_left);
        y0 = y0.max(clip_top);
        x1 = x1.min(clip_right);
        y1 = y1.min(clip_bottom);
    }
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (width, height) = ((x1 - x0) as u32, (y1 - y0) as u32);
    if width == 0
        || height == 0
        || f64::from(width) > MAX_PATCH_DIMENSION
        || f64::from(height) > MAX_PATCH_DIMENSION
        || f64::from(width) * f64::from(height) > MAX_PATCH_PIXELS
    {
        return None;
    }
    let guard = (1. / scale_x.min(scale_y)).ceil() + 2.;
    let raw_surface = Surface {
        matte: None,
        ..*surface
    };
    let bounds = clipped_patch_bounds(
        &raw_surface,
        patch_bounds(paint, beneath, &raw_surface, 1., guard)?,
    )?;
    let mut out = image::RgbaImage::new(width, height);
    let sampling = AlignedSampling {
        left,
        top,
        x0,
        y0,
        scale_x,
        scale_y,
        offset: grid.offset,
        matte: surface.matte,
    };
    if patch_scale(&bounds, 1.) >= 1. {
        let patch = render_patch(
            paint,
            beneath,
            &raw_surface,
            bounds.sample,
            bounds.target,
            1.,
        )?;
        sampling.sample(&mut out, &patch, (0, 0, width, height));
    } else {
        sampling.compose_tiles(&mut out, paint, beneath, &raw_surface, MAX_PATCH_PIXELS)?;
    }
    let value = PatchImage {
        image: Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            out
        )])),
        x: (x0 - snap(grid.origin.0)) / f64::from(grid.dpi * grid.zoom),
        y: (y0 - snap(grid.origin.1)) / f64::from(grid.dpi * grid.zoom),
        width: f64::from(width) / f64::from(grid.dpi * grid.zoom),
        height: f64::from(height) / f64::from(grid.dpi * grid.zoom),
    };
    CACHE.with(|cache| {
        cache.borrow_mut().insert(
            key,
            Entry {
                patch: value.clone(),
                frame,
            },
        )
    });
    Some(value)
}

#[cfg(test)]
pub(super) struct AlignedSampling {
    pub(super) left: f64,
    pub(super) top: f64,
    pub(super) x0: f64,
    pub(super) y0: f64,
    pub(super) scale_x: f64,
    pub(super) scale_y: f64,
    pub(super) offset: (f64, f64),
    pub(super) matte: Option<[u8; 3]>,
}

#[cfg(test)]
impl AlignedSampling {
    pub(super) fn compose_tiles(
        &self,
        out: &mut image::RgbaImage,
        paint: ScreenshotPaint<'_>,
        beneath: &[ScreenshotPaint<'_>],
        surface: &Surface,
        max_pixels: f64,
    ) -> Option<()> {
        let limits = surface.bounds();
        let mut pending = vec![(0, 0, out.width(), out.height())];
        while let Some((x0, y0, x1, y1)) = pending.pop() {
            let source_x = |x: u32| {
                (self.x0 + f64::from(x) + 0.5 - self.left) / self.scale_x - self.offset.0 - 0.5
            };
            let source_y = |y: u32| {
                (self.y0 + f64::from(y) + 0.5 - self.top) / self.scale_y - self.offset.1 - 0.5
            };
            let left = source_x(x0)
                .floor()
                .clamp(limits.0.floor(), limits.2.ceil() - 1.);
            let top = source_y(y0)
                .floor()
                .clamp(limits.1.floor(), limits.3.ceil() - 1.);
            let right = (source_x(x1 - 1).floor() + 2.).clamp(left + 1., limits.2.ceil());
            let bottom = (source_y(y1 - 1).floor() + 2.).clamp(top + 1., limits.3.ceil());
            let sample = replay_bounds(
                (left, top, right, bottom),
                beneath.iter().copied().chain(std::iter::once(paint)),
                surface,
            );
            let sample_width = sample.2.ceil() - sample.0.floor();
            let sample_height = sample.3.ceil() - sample.1.floor();
            if sample_width > MAX_PATCH_DIMENSION - 1.
                || sample_height > MAX_PATCH_DIMENSION - 1.
                || sample_width * sample_height > max_pixels
            {
                if x1 - x0 >= y1 - y0 && x1 - x0 > 1 {
                    let middle = x0 + (x1 - x0) / 2;
                    pending.extend([(x0, y0, middle, y1), (middle, y0, x1, y1)]);
                    continue;
                }
                if y1 - y0 > 1 {
                    let middle = y0 + (y1 - y0) / 2;
                    pending.extend([(x0, y0, x1, middle), (x0, middle, x1, y1)]);
                    continue;
                }
                return None;
            }
            let patch = render_patch(paint, beneath, surface, sample, sample, 1.)?;
            if f64::from(patch.pixmap.width()) != patch.width
                || f64::from(patch.pixmap.height()) != patch.height
            {
                return None;
            }
            self.sample(out, &patch, (x0, y0, x1, y1));
        }
        Some(())
    }

    pub(super) fn sample(
        &self,
        out: &mut image::RgbaImage,
        patch: &Patch,
        bounds: (u32, u32, u32, u32),
    ) {
        let Self {
            left,
            top,
            x0,
            y0,
            scale_x,
            scale_y,
            offset,
            matte,
        } = *self;
        let width = out.width();
        let source = crate::editor::export::to_rgba(&patch.pixmap);
        let xs = (bounds.0..bounds.2)
            .map(|x| {
                let sx = (x0 + f64::from(x) + 0.5 - left) / scale_x - offset.0 - patch.x - 0.5;
                let ix = sx.floor();
                let first = ix.max(0.).min(f64::from(source.width() - 1)) as usize;
                let second = (ix + 1.).max(0.).min(f64::from(source.width() - 1)) as usize;
                (first, second, (sx - ix) as f32)
            })
            .collect::<Vec<_>>();
        let stride = source.width() as usize;
        let source_pixels = source.as_raw().as_chunks::<4>().0;
        let premultiply = source_pixels.iter().any(|pixel| pixel[3] < 255);
        let output: &mut [u8] = out.as_mut();
        for (y, row) in output
            .as_chunks_mut::<4>()
            .0
            .chunks_exact_mut(width as usize)
            .enumerate()
            .skip(bounds.1 as usize)
            .take((bounds.3 - bounds.1) as usize)
        {
            let sy = (y0 + y as f64 + 0.5 - top) / scale_y - offset.1 - patch.y - 0.5;
            let iy = sy.floor();
            let fy = (sy - iy) as f32;
            let first_y = iy.max(0.).min(f64::from(source.height() - 1)) as usize * stride;
            let second_y = (iy + 1.).max(0.).min(f64::from(source.height() - 1)) as usize * stride;
            for (pixel, &(first_x, second_x, fx)) in row[bounds.0 as usize..bounds.2 as usize]
                .iter_mut()
                .zip(&xs)
            {
                let pixels = [
                    source_pixels[first_y + first_x],
                    source_pixels[first_y + second_x],
                    source_pixels[second_y + first_x],
                    source_pixels[second_y + second_x],
                ];
                let mut sample = [0.0_f32; 4];
                for c in 0..4 {
                    let channel = |pixel: [u8; 4]| {
                        let value = f32::from(pixel[c]);
                        if premultiply && c < 3 {
                            value * f32::from(pixel[3]) / 255.
                        } else {
                            value
                        }
                    };
                    let a = channel(pixels[0]) * (1. - fx) + channel(pixels[1]) * fx;
                    let b = channel(pixels[2]) * (1. - fx) + channel(pixels[3]) * fx;
                    sample[c] = a * (1. - fy) + b * fy;
                }
                if premultiply && sample[3] > 0. {
                    for c in 0..3 {
                        sample[c] *= 255. / sample[3];
                    }
                }
                if let Some(background) = matte {
                    let alpha = sample[3] / 255.;
                    for c in 0..3 {
                        sample[c] = sample[c] * alpha + f32::from(background[c]) * (1. - alpha);
                    }
                    sample[3] = 255.;
                }
                let mut color = sample.map(|value| value.round() as u8);
                color.swap(0, 2);
                *pixel = color;
            }
        }
    }
}
