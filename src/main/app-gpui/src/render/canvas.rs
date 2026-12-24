use std::collections::VecDeque;
use std::sync::Arc;

use tiny_skia::{
    BlendMode, Color, FillRule, FilterQuality, IntSize, Mask, Paint, Path, PathBuilder,
    PathStroker, Pixmap, PixmapPaint, PixmapRef, Rect, Shader, Stroke, Transform,
};

use crate::render::blur;

pub const MAX_SHADOW_SURFACE_SIZE: u32 = 16_384;
const MAX_CACHED_SHADOW_PIXELS: u64 = 4096 * 2560;
const SHADOW_CACHE_CAPACITY: usize = 2;
const NINE_SLICE_SHADOW_CACHE_CAPACITY: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub color: Color,
    pub blur: f32,
    pub offset_x: f32,
    pub offset_y: f32,
}

#[derive(Clone, Copy, PartialEq)]
struct ShadowRaster {
    width: u32,
    height: u32,
    transform: Transform,
    sigma: f32,
    color: Color,
}

impl ShadowRaster {
    fn pixel_count(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

#[derive(Clone, PartialEq)]
enum ShadowShape {
    Path(Path, FillRule),
    Pixmap(Transform),
}

#[derive(Clone)]
struct CachedShadow {
    raster: ShadowRaster,
    shape: ShadowShape,
    pixels: Arc<Pixmap>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct NineSliceKey {
    width_bits: u32,
    height_bits: u32,
    fraction_x_bits: u32,
    fraction_y_bits: u32,
    radius_bits: u32,
    shadow_color_bits: [u32; 4],
    shadow_blur_bits: u32,
    shadow_offset_x_bits: u32,
    shadow_offset_y_bits: u32,
}

impl NineSliceKey {
    fn new(
        width: f32,
        height: f32,
        fraction_x: f32,
        fraction_y: f32,
        radius: f32,
        shadow: Shadow,
    ) -> Self {
        Self {
            width_bits: width.to_bits(),
            height_bits: height.to_bits(),
            fraction_x_bits: fraction_x.to_bits(),
            fraction_y_bits: fraction_y.to_bits(),
            radius_bits: radius.to_bits(),
            shadow_color_bits: [
                shadow.color.red().to_bits(),
                shadow.color.green().to_bits(),
                shadow.color.blue().to_bits(),
                shadow.color.alpha().to_bits(),
            ],
            shadow_blur_bits: shadow.blur.to_bits(),
            shadow_offset_x_bits: shadow.offset_x.to_bits(),
            shadow_offset_y_bits: shadow.offset_y.to_bits(),
        }
    }
}

struct NineSliceTile {
    pixels: Pixmap,
    column: usize,
    row: usize,
}

#[derive(Clone)]
struct CachedNineSliceShadow {
    key: NineSliceKey,
    outer: u32,
    target_x: [u32; 4],
    target_y: [u32; 4],
    tiles: Arc<[NineSliceTile]>,
}

#[derive(Clone, Default)]
pub(crate) struct ShadowCache {
    entries: VecDeque<CachedShadow>,
    nine_slice_entries: VecDeque<CachedNineSliceShadow>,
}

impl ShadowCache {
    fn pixels(
        &mut self,
        raster: ShadowRaster,
        shape: ShadowShape,
        render: impl FnOnce() -> Option<Pixmap>,
    ) -> Option<&Pixmap> {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.raster == raster && entry.shape == shape)
        {
            return Some(self.entries[index].pixels.as_ref());
        }
        self.make_room(raster.pixel_count());
        let pixels = Arc::new(render()?);
        self.entries.push_front(CachedShadow {
            raster,
            shape,
            pixels,
        });
        Some(self.entries[0].pixels.as_ref())
    }

    fn nine_slice(
        &mut self,
        key: NineSliceKey,
        render: impl FnOnce() -> Option<CachedNineSliceShadow>,
    ) -> Option<&CachedNineSliceShadow> {
        if let Some(index) = self
            .nine_slice_entries
            .iter()
            .position(|entry| entry.key == key)
        {
            return Some(&self.nine_slice_entries[index]);
        }
        let built = render()?;
        if self.nine_slice_entries.len() == NINE_SLICE_SHADOW_CACHE_CAPACITY {
            self.nine_slice_entries.pop_back();
        }
        self.nine_slice_entries.push_front(built);
        Some(&self.nine_slice_entries[0])
    }

    #[cfg(test)]
    pub(crate) fn nine_slice_entries(&self) -> usize {
        self.nine_slice_entries.len()
    }

    #[cfg(test)]
    pub(crate) fn full_entries(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn shares_entries(&self, other: &Self) -> bool {
        let full_shared = self
            .entries
            .iter()
            .zip(other.entries.iter())
            .all(|(a, b)| Arc::ptr_eq(&a.pixels, &b.pixels))
            && self.entries.len() == other.entries.len();
        let nine_shared = self
            .nine_slice_entries
            .iter()
            .zip(other.nine_slice_entries.iter())
            .all(|(a, b)| Arc::ptr_eq(&a.tiles, &b.tiles))
            && self.nine_slice_entries.len() == other.nine_slice_entries.len();
        full_shared && nine_shared
    }

    fn make_room(&mut self, incoming: u64) {
        while self.entries.len() == SHADOW_CACHE_CAPACITY
            || !self.entries.is_empty() && self.pixel_count() + incoming > MAX_CACHED_SHADOW_PIXELS
        {
            self.entries.pop_back();
        }
    }

    fn pixel_count(&self) -> u64 {
        self.entries
            .iter()
            .map(|entry| entry.raster.pixel_count())
            .sum()
    }
}

#[derive(Clone)]
struct State {
    transform: Transform,
    clip: Option<Arc<Mask>>,
    alpha: f32,
    shadow: Option<Shadow>,
}

impl State {
    fn root() -> Self {
        Self {
            transform: Transform::identity(),
            clip: None,
            alpha: 1.0,
            shadow: None,
        }
    }
}

pub struct Canvas {
    pixmap: Pixmap,
    state: State,
    stack: Vec<State>,
    shadow_scale: f32,
    patch_path_anchor: Option<((f32, f32), (f32, f32))>,
    pixel_grid_origin: Option<(f64, f64)>,
    screenshot_surface: Option<(i32, i32, i32, i32)>,
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Option<Self> {
        Some(Self::from_pixmap(Pixmap::new(width.max(1), height.max(1))?))
    }

    pub fn from_pixmap(pixmap: Pixmap) -> Self {
        Self {
            pixmap,
            state: State::root(),
            stack: Vec::new(),
            shadow_scale: 1.0,
            patch_path_anchor: None,
            pixel_grid_origin: None,
            screenshot_surface: None,
        }
    }

    pub fn width(&self) -> u32 {
        self.pixmap.width()
    }

    pub fn height(&self) -> u32 {
        self.pixmap.height()
    }

    pub fn pixmap(&self) -> &Pixmap {
        &self.pixmap
    }

    pub fn pixmap_mut(&mut self) -> &mut Pixmap {
        &mut self.pixmap
    }

    pub fn into_pixmap(self) -> Pixmap {
        self.pixmap
    }

    pub fn transform(&self) -> Transform {
        self.state.transform
    }

    pub fn is_identity_unclipped(&self) -> bool {
        self.state.transform == Transform::identity() && self.is_unclipped_opaque()
    }

    pub(crate) fn is_unclipped_opaque(&self) -> bool {
        self.state.clip.is_none() && self.state.alpha == 1.0 && self.state.shadow.is_none()
    }

    pub fn pixel_grid_origin(&self) -> (f64, f64) {
        if let Some(origin) = self.pixel_grid_origin {
            return origin;
        }
        let transform = self.state.transform;
        (
            f64::from(transform.tx) / f64::from(transform.sx),
            f64::from(transform.ty) / f64::from(transform.sy),
        )
    }

    pub fn set_pixel_grid_origin(&mut self, origin: (f64, f64)) {
        self.pixel_grid_origin = Some(origin);
    }

    pub fn screenshot_surface(&self) -> (i32, i32, i32, i32) {
        self.screenshot_surface
            .unwrap_or((0, 0, self.width() as i32, self.height() as i32))
    }

    pub fn set_screenshot_surface(&mut self, bounds: (i32, i32, i32, i32)) {
        self.screenshot_surface = Some(bounds);
    }

    pub fn set_patch_path_anchor(
        &mut self,
        composition_origin: (f32, f32),
        crop_origin: (f32, f32),
    ) {
        self.patch_path_anchor = Some((composition_origin, crop_origin));
    }

    pub fn global_alpha(&self) -> f32 {
        self.state.alpha
    }

    pub fn set_global_alpha(&mut self, alpha: f32) {
        self.state.alpha = alpha.clamp(0.0, 1.0);
    }

    pub fn set_shadow(&mut self, shadow: Option<Shadow>) {
        self.state.shadow = shadow;
    }

    pub fn set_shadow_scale(&mut self, scale: f32) {
        self.shadow_scale = scale.max(f32::EPSILON);
    }

    pub fn save(&mut self) {
        self.stack.push(self.state.clone());
    }

    pub fn restore(&mut self) {
        if let Some(state) = self.stack.pop() {
            self.state = state;
        }
    }

    pub fn translate(&mut self, x: f32, y: f32) {
        self.state.transform = self.state.transform.pre_translate(x, y);
    }

    pub fn scale(&mut self, x: f32, y: f32) {
        self.state.transform = self.state.transform.pre_scale(x, y);
    }

    pub fn rotate(&mut self, radians: f32) {
        self.state.transform = self
            .state
            .transform
            .pre_concat(Transform::from_rotate(radians.to_degrees()));
    }

    /// The average of the transform's axis scales, used to pick a raster size
    /// for glyphs and to convert stroke widths into device units.
    pub fn device_scale(&self) -> f32 {
        let transform = self.state.transform;
        let sx = (transform.sx * transform.sx + transform.ky * transform.ky).sqrt();
        let sy = (transform.kx * transform.kx + transform.sy * transform.sy).sqrt();
        ((sx + sy) / 2.0).max(f32::EPSILON)
    }

    pub fn clear(&mut self) {
        self.pixmap.fill(Color::TRANSPARENT);
    }

    pub fn fill_all(&mut self, color: Color) {
        self.pixmap.fill(color);
    }

    /// Intersects the clip with `path`, in current user space.
    pub fn clip_path(&mut self, path: &Path, fill_rule: FillRule) {
        let Some(mut mask) = Mask::new(self.pixmap.width(), self.pixmap.height()) else {
            return;
        };
        match &self.state.clip {
            Some(existing) => {
                mask.data_mut().copy_from_slice(existing.data());
                mask.intersect_path(path, fill_rule, true, self.state.transform);
            }
            None => mask.fill_path(path, fill_rule, true, self.state.transform),
        }
        self.state.clip = Some(Arc::new(mask));
    }

    pub fn clip_mask(&mut self, mask: Arc<Mask>) {
        if self.state.clip.is_some() {
            return;
        }
        self.state.clip = Some(mask);
    }

    pub fn clip_rect(&mut self, rect: Rect) {
        let mut builder = PathBuilder::new();
        builder.push_rect(rect);
        if let Some(path) = builder.finish() {
            self.clip_path(&path, FillRule::Winding);
        }
    }

    pub fn fill_path(&mut self, path: &Path, color: Color, fill_rule: FillRule) {
        self.fill_path_blended(path, color, fill_rule, BlendMode::SourceOver);
    }

    pub fn fill_path_blended(
        &mut self,
        path: &Path,
        color: Color,
        fill_rule: FillRule,
        blend: BlendMode,
    ) {
        self.fill_path_with_shadow_cache(path, color, fill_rule, blend, None);
    }

    pub(crate) fn paint_rounded_rect_shadow_with_cache(
        &mut self,
        rect: (f32, f32, f32, f32),
        radius: f32,
        shadow: Shadow,
        fill: Color,
        cache: &mut ShadowCache,
    ) -> Option<()> {
        paint_rounded_shadow_impl(self, rect, radius, shadow, fill, Some(cache))
    }

    pub(crate) fn fill_path_with_shadow_cache(
        &mut self,
        path: &Path,
        color: Color,
        fill_rule: FillRule,
        blend: BlendMode,
        cache: Option<&mut ShadowCache>,
    ) {
        if let Some(shadow) = self.state.shadow {
            self.draw_shadow_of(
                path_device_bounds(path, self.state.transform),
                shadow,
                cache.map(|cache| (cache, ShadowShape::Path(path.clone(), fill_rule))),
                |canvas| {
                    canvas.fill_path_raw(
                        path,
                        Color::from_rgba8(0, 0, 0, 255),
                        fill_rule,
                        BlendMode::SourceOver,
                    );
                },
            );
        }
        self.fill_path_raw(path, color, fill_rule, blend);
    }

    fn fill_path_raw(&mut self, path: &Path, color: Color, fill_rule: FillRule, blend: BlendMode) {
        let color = crate::render::color::with_alpha(color, self.state.alpha);
        if color.alpha() <= 0.0 {
            return;
        }
        let paint = paint_for(Shader::SolidColor(color), blend);
        self.pixmap.fill_path(
            path,
            &paint,
            fill_rule,
            self.state.transform,
            self.state.clip.as_deref(),
        );
    }

    pub fn fill_path_shader(&mut self, path: &Path, shader: Shader<'_>, fill_rule: FillRule) {
        let paint = paint_for(shader, BlendMode::SourceOver);
        self.pixmap.fill_path(
            path,
            &paint,
            fill_rule,
            self.state.transform,
            self.state.clip.as_deref(),
        );
    }

    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        let mut builder = PathBuilder::new();
        builder.push_rect(rect);
        if let Some(path) = builder.finish() {
            self.fill_path(&path, color, FillRule::Winding);
        }
    }

    pub fn stroke_path(&mut self, path: &Path, color: Color, stroke: &Stroke) {
        if let Some(shadow) = self.state.shadow {
            let bounds = grow(
                path_device_bounds(path, self.state.transform),
                stroke.width * self.device_scale(),
            );
            self.draw_shadow_of(bounds, shadow, None, |canvas| {
                canvas.stroke_path_raw(path, Color::from_rgba8(0, 0, 0, 255), stroke, false);
            });
        }
        self.stroke_path_raw(path, color, stroke, self.state.shadow.is_none());
    }

    fn stroke_path_raw(&mut self, path: &Path, color: Color, stroke: &Stroke, anchored: bool) {
        let color = crate::render::color::with_alpha(color, self.state.alpha);
        if color.alpha() <= 0.0 || stroke.width <= 0.0 {
            return;
        }
        let paint = paint_for(Shader::SolidColor(color), BlendMode::SourceOver);
        if anchored && self.patch_path_anchor.is_some() && stroke.dash.is_none() {
            let resolution_scale = PathStroker::compute_resolution_scale(&self.state.transform);
            if stroke.width * resolution_scale > 1.0 {
                if let Some(outline) = path.stroke(stroke, resolution_scale) {
                    if let Some(path) = self.patch_path(&outline) {
                        self.pixmap.fill_path(
                            &path,
                            &paint,
                            FillRule::Winding,
                            Transform::identity(),
                            self.state.clip.as_deref(),
                        );
                        return;
                    }
                }
            }
        }
        self.pixmap.stroke_path(
            path,
            &paint,
            stroke,
            self.state.transform,
            self.state.clip.as_deref(),
        );
    }

    fn patch_path(&self, path: &Path) -> Option<Path> {
        let (composition_origin, crop_origin) = self.patch_path_anchor?;
        let transform = self.state.transform;
        let full_transform = Transform::from_row(
            transform.sx,
            transform.ky,
            transform.kx,
            transform.sy,
            composition_origin.0 + (transform.tx + crop_origin.0),
            composition_origin.1 + (transform.ty + crop_origin.1),
        );
        path.clone()
            .transform(full_transform)?
            .transform(Transform::from_translate(
                -(composition_origin.0 + crop_origin.0),
                -(composition_origin.1 + crop_origin.1),
            ))
    }

    /// Draws `source` with its top-left at the user-space origin, scaled to
    /// `width` x `height` — the `drawImage(image, x, y, w, h)` overload after
    /// the caller has translated to `x, y`.
    pub fn draw_pixmap(&mut self, source: PixmapRef<'_>, x: f32, y: f32, width: f32, height: f32) {
        self.draw_pixmap_with_quality(source, x, y, width, height, FilterQuality::Bilinear);
    }

    pub fn draw_pixmap_with_quality(
        &mut self,
        source: PixmapRef<'_>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        quality: FilterQuality,
    ) {
        self.draw_pixmap_with_quality_excluding(source, x, y, width, height, quality, None);
    }

    pub fn draw_pixmap_with_quality_excluding(
        &mut self,
        source: PixmapRef<'_>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        quality: FilterQuality,
        excluded: Option<(u32, u32, u32, u32)>,
    ) {
        if source.width() == 0 || source.height() == 0 || width <= 0.0 || height <= 0.0 {
            return;
        }
        let placement = Transform::from_translate(x, y).pre_scale(
            width / source.width() as f32,
            height / source.height() as f32,
        );
        if let Some(excluded) = excluded.filter(|_| {
            self.state.shadow.is_none() && self.state.clip.is_none() && self.state.alpha > 0.0
        }) {
            if self.draw_pixmap_excluding_raw(
                source,
                placement,
                self.state.alpha,
                quality,
                excluded,
            ) {
                return;
            }
        }
        self.draw_pixmap_transformed_with_quality(source, placement, quality, None);
    }

    pub(crate) fn draw_pixmap_with_shadow_cache(
        &mut self,
        source: PixmapRef<'_>,
        x: f32,
        y: f32,
        cache: &mut ShadowCache,
    ) {
        self.draw_pixmap_transformed_with_quality(
            source,
            Transform::from_translate(x, y),
            FilterQuality::Bilinear,
            Some(cache),
        );
    }

    /// Draws `source` under `placement`, which maps source pixels into the
    /// current user space.
    pub fn draw_pixmap_transformed(&mut self, source: PixmapRef<'_>, placement: Transform) {
        self.draw_pixmap_transformed_with_quality(source, placement, FilterQuality::Bilinear, None);
    }

    fn draw_pixmap_transformed_with_quality(
        &mut self,
        source: PixmapRef<'_>,
        placement: Transform,
        quality: FilterQuality,
        cache: Option<&mut ShadowCache>,
    ) {
        let combined = self.state.transform.pre_concat(placement);
        if let Some(shadow) = self.state.shadow {
            let bounds = rect_device_bounds(
                Rect::from_xywh(0.0, 0.0, source.width() as f32, source.height() as f32),
                combined,
            );
            let cache = cache.map(|cache| (cache, ShadowShape::Pixmap(placement)));
            self.draw_shadow_of(bounds, shadow, cache, |canvas| {
                canvas.draw_pixmap_raw(source, placement, 1.0, quality);
            });
        }
        self.draw_pixmap_raw(source, placement, self.state.alpha, quality);
    }

    fn draw_pixmap_raw(
        &mut self,
        source: PixmapRef<'_>,
        placement: Transform,
        alpha: f32,
        quality: FilterQuality,
    ) {
        if alpha <= 0.0 {
            return;
        }
        let paint = PixmapPaint {
            opacity: alpha,
            blend_mode: BlendMode::SourceOver,
            quality,
        };
        let combined = self.state.transform.pre_concat(placement);
        if self.try_blit_aligned(source, combined, &paint) {
            return;
        }
        draw_pixmap_parallel(
            &mut self.pixmap,
            source,
            &paint,
            combined,
            self.state.clip.as_deref(),
        );
    }

    fn try_blit_aligned(
        &mut self,
        source: PixmapRef<'_>,
        combined: Transform,
        paint: &PixmapPaint,
    ) -> bool {
        if paint.opacity != 1.0
            || paint.blend_mode != BlendMode::SourceOver
            || self.state.clip.is_some()
        {
            return false;
        }
        let sw = source.width();
        let sh = source.height();
        if sw == 0 || sh == 0 {
            return false;
        }
        let sw_f = sw as f32;
        let sh_f = sh as f32;
        if !((combined.sx - 1.0).abs() * sw_f <= 1e-3
            && (combined.sy - 1.0).abs() * sh_f <= 1e-3
            && combined.kx.abs() * sh_f <= 1e-3
            && combined.ky.abs() * sw_f <= 1e-3)
        {
            return false;
        }
        let dx_f = combined.tx.round();
        let dy_f = combined.ty.round();
        if !((combined.tx - dx_f).abs() <= 1e-3
            && (combined.ty - dy_f).abs() <= 1e-3
            && dx_f >= 0.0
            && dy_f >= 0.0)
        {
            return false;
        }
        let dx = dx_f as u32;
        let dy = dy_f as u32;
        let canvas_w = self.pixmap.width();
        let canvas_h = self.pixmap.height();
        if dx.saturating_add(sw) > canvas_w || dy.saturating_add(sh) > canvas_h {
            return false;
        }
        let src = source.data();
        let src_row_bytes = sw as usize * 4;
        let dst_row_bytes = canvas_w as usize * 4;
        let dst_x_bytes = dx as usize * 4;
        for row in 0..sh as usize {
            let src_start = row * src_row_bytes;
            let src_row = &src[src_start..src_start + src_row_bytes];
            if src_row.as_chunks::<4>().0.iter().all(|p| p[3] == 255) {
                let dst_start = (dy as usize + row) * dst_row_bytes + dst_x_bytes;
                let dst = self.pixmap.data_mut();
                dst[dst_start..dst_start + src_row_bytes].copy_from_slice(src_row);
            } else if let Some(row_ref) = PixmapRef::from_bytes(src_row, sw, 1) {
                self.pixmap.draw_pixmap(
                    dx as i32,
                    (dy + row as u32) as i32,
                    row_ref,
                    paint,
                    Transform::identity(),
                    None,
                );
            }
        }
        true
    }

    fn draw_pixmap_excluding_raw(
        &mut self,
        source: PixmapRef<'_>,
        placement: Transform,
        alpha: f32,
        quality: FilterQuality,
        excluded: (u32, u32, u32, u32),
    ) -> bool {
        let canvas_width = self.pixmap.width();
        let canvas_height = self.pixmap.height();
        let ex0 = excluded.0.min(canvas_width);
        let ey0 = excluded.1.min(canvas_height);
        let ex1 = excluded.0.saturating_add(excluded.2).min(canvas_width);
        let ey1 = excluded.1.saturating_add(excluded.3).min(canvas_height);
        if ex1 <= ex0 || ey1 <= ey0 {
            return false;
        }
        let paint = PixmapPaint {
            opacity: alpha,
            blend_mode: BlendMode::SourceOver,
            quality,
        };
        let combined = self.state.transform.pre_concat(placement);
        let row_bytes = canvas_width as usize * 4;
        let data = self.pixmap.data_mut();
        let (top_data, rest) = data.split_at_mut(ey0 as usize * row_bytes);
        let (mid_data, bottom_data) = rest.split_at_mut((ey1 - ey0) as usize * row_bytes);
        let mid_height = ey1 - ey0;
        let left_width = ex0;
        let right_width = canvas_width - ex1;

        let mut left_buf = if left_width > 0 && mid_height > 0 {
            Pixmap::new(left_width, mid_height)
        } else {
            None
        };
        let mut right_buf = if right_width > 0 && mid_height > 0 {
            Pixmap::new(right_width, mid_height)
        } else {
            None
        };

        std::thread::scope(|scope| {
            if ey0 > 0 {
                scope.spawn(|| {
                    draw_band_parallel(
                        top_data,
                        canvas_width,
                        ey0,
                        0,
                        source,
                        &paint,
                        combined,
                        None,
                    );
                });
            }
            if canvas_height > ey1 {
                let bottom_h = canvas_height - ey1;
                scope.spawn(move || {
                    draw_band_parallel(
                        bottom_data,
                        canvas_width,
                        bottom_h,
                        ey1,
                        source,
                        &paint,
                        combined,
                        None,
                    );
                });
            }
            if let Some(left) = left_buf.as_mut() {
                scope.spawn(move || {
                    draw_pixmap_parallel(
                        left,
                        source,
                        &paint,
                        combined.post_translate(0.0, -(ey0 as f32)),
                        None,
                    );
                });
            }
            if let Some(right) = right_buf.as_mut() {
                scope.spawn(move || {
                    draw_pixmap_parallel(
                        right,
                        source,
                        &paint,
                        combined.post_translate(-(ex1 as f32), -(ey0 as f32)),
                        None,
                    );
                });
            }
        });

        if let Some(left) = left_buf {
            let src = left.data();
            let left_bytes = left_width as usize * 4;
            for row in 0..mid_height as usize {
                let dst_offset = row * row_bytes;
                let src_offset = row * left_bytes;
                mid_data[dst_offset..dst_offset + left_bytes]
                    .copy_from_slice(&src[src_offset..src_offset + left_bytes]);
            }
        }
        if let Some(right) = right_buf {
            let src = right.data();
            let right_bytes = right_width as usize * 4;
            let x_bytes = ex1 as usize * 4;
            for row in 0..mid_height as usize {
                let dst_offset = row * row_bytes + x_bytes;
                let src_offset = row * right_bytes;
                mid_data[dst_offset..dst_offset + right_bytes]
                    .copy_from_slice(&src[src_offset..src_offset + right_bytes]);
            }
        }
        true
    }

    /// Draws `source` scaled into the given rect with an explicit blend mode,
    /// which the noise overlay needs.
    pub fn draw_pixmap_blended(
        &mut self,
        source: PixmapRef<'_>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        blend: BlendMode,
    ) {
        if source.width() == 0 || source.height() == 0 || width <= 0.0 || height <= 0.0 {
            return;
        }
        let placement = Transform::from_translate(x, y).pre_scale(
            width / source.width() as f32,
            height / source.height() as f32,
        );
        let paint = PixmapPaint {
            opacity: self.state.alpha,
            blend_mode: blend,
            quality: FilterQuality::Bilinear,
        };
        self.pixmap.draw_pixmap(
            0,
            0,
            source,
            &paint,
            self.state.transform.pre_concat(placement),
            self.state.clip.as_deref(),
        );
    }

    /// Draws `source` with nearest-neighbour sampling — the
    /// `imageSmoothingEnabled = false` path the pixelate redaction uses.
    pub fn draw_pixmap_nearest(
        &mut self,
        source: PixmapRef<'_>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) {
        if source.width() == 0 || source.height() == 0 || width <= 0.0 || height <= 0.0 {
            return;
        }
        let placement = Transform::from_translate(x, y).pre_scale(
            width / source.width() as f32,
            height / source.height() as f32,
        );
        let paint = PixmapPaint {
            opacity: self.state.alpha,
            blend_mode: BlendMode::SourceOver,
            quality: FilterQuality::Nearest,
        };
        self.pixmap.draw_pixmap(
            0,
            0,
            source,
            &paint,
            self.state.transform.pre_concat(placement),
            self.state.clip.as_deref(),
        );
    }

    pub fn read_region(&self, x: i32, y: i32, width: u32, height: u32) -> Option<Pixmap> {
        if width == 0 || height == 0 {
            return None;
        }
        let mut region = Pixmap::new(width, height)?;
        let source_width = self.pixmap.width() as i64;
        let source_height = self.pixmap.height() as i64;
        let source = self.pixmap.data();
        let target = region.data_mut();
        let left = (x as i64).clamp(0, source_width);
        let right = (x as i64 + width as i64).clamp(0, source_width);
        if left >= right {
            return Some(region);
        }
        let bytes = ((right - left) * 4) as usize;
        let target_x = left - x as i64;
        for row in 0..height as i64 {
            let source_y = y as i64 + row;
            if source_y < 0 || source_y >= source_height {
                continue;
            }
            let from = ((source_y * source_width + left) * 4) as usize;
            let to = ((row * width as i64 + target_x) * 4) as usize;
            target[to..to + bytes].copy_from_slice(&source[from..from + bytes]);
        }
        Some(region)
    }

    /// Renders `draw` into an offscreen the size of `bounds` plus blur spread,
    /// blurs its alpha, tints it and composites it at the shadow offset. The
    /// offscreen is bounded by the shape, so a shadow costs the shape's area
    /// rather than the whole frame.
    fn draw_shadow_of(
        &mut self,
        bounds: Option<Rect>,
        shadow: Shadow,
        cache: Option<(&mut ShadowCache, ShadowShape)>,
        draw: impl FnOnce(&mut Canvas),
    ) {
        let Some(bounds) = bounds else {
            return;
        };
        if shadow.color.alpha() <= 0.0 {
            return;
        }
        let sigma = blur::sigma_for_shadow_blur(shadow.blur * self.shadow_scale);
        let pad = (blur::box_radius(sigma) as f32 * 3.0).ceil() + 2.0;
        let left = (bounds.left() - pad).floor();
        let top = (bounds.top() - pad).floor();
        let width = (bounds.width() + pad * 2.0).ceil() as u32;
        let height = (bounds.height() + pad * 2.0).ceil() as u32;
        if width == 0
            || height == 0
            || width > MAX_SHADOW_SURFACE_SIZE
            || height > MAX_SHADOW_SURFACE_SIZE
        {
            return;
        }
        let offset_x = shadow.offset_x * self.shadow_scale;
        let offset_y = shadow.offset_y * self.shadow_scale;
        let Some((left, width)) = visible_span(left, width, offset_x, self.pixmap.width(), pad)
        else {
            return;
        };
        let Some((top, height)) = visible_span(top, height, offset_y, self.pixmap.height(), pad)
        else {
            return;
        };

        let raster = ShadowRaster {
            width,
            height,
            transform: self.state.transform.post_translate(-left, -top),
            sigma,
            color: shadow.color,
        };
        let render = || {
            let mut offscreen = Canvas::new(width, height)?;
            offscreen.state.transform = raster.transform;
            draw(&mut offscreen);
            let mut mask = offscreen.into_pixmap();
            blur::blur_alpha(&mut mask, raster.sigma);
            tint(&mut mask, raster.color);
            Some(mask)
        };
        let uncached;
        let mask = if let Some((cache, shape)) =
            cache.filter(|_| raster.pixel_count() <= MAX_CACHED_SHADOW_PIXELS)
        {
            let Some(mask) = cache.pixels(raster, shape, render) else {
                return;
            };
            mask
        } else {
            let Some(mask) = render() else {
                return;
            };
            uncached = mask;
            &uncached
        };

        let paint = PixmapPaint {
            opacity: self.state.alpha,
            blend_mode: BlendMode::SourceOver,
            quality: FilterQuality::Nearest,
        };
        draw_pixmap_parallel(
            &mut self.pixmap,
            mask.as_ref(),
            &paint,
            Transform::from_translate(left + offset_x, top + offset_y),
            self.state.clip.as_deref(),
        );
    }
}

const PARALLEL_DRAW_MIN_PIXELS: usize = 262_144;

pub(crate) fn strip_workers(width: u32, height: u32) -> usize {
    let pixels = width as usize * height as usize;
    if pixels < PARALLEL_DRAW_MIN_PIXELS || height < 64 {
        return 1;
    }
    let available = crate::render::blur::pool_worker_count();
    (height as usize / 32).clamp(1, available)
}

fn draw_pixmap_parallel(
    target: &mut Pixmap,
    source: PixmapRef<'_>,
    paint: &PixmapPaint,
    transform: Transform,
    clip: Option<&Mask>,
) {
    let width = target.width();
    let height = target.height();
    draw_band_parallel(
        target.data_mut(),
        width,
        height,
        0,
        source,
        paint,
        transform,
        clip,
    );
}

fn draw_band_parallel(
    data: &mut [u8],
    width: u32,
    height: u32,
    y_offset: u32,
    source: PixmapRef<'_>,
    paint: &PixmapPaint,
    transform: Transform,
    clip: Option<&Mask>,
) {
    if width == 0 || height == 0 {
        return;
    }
    let workers = strip_workers(width, height);
    let can_slice_mask = clip.is_none_or(|mask| {
        mask.width() == width && mask.height() >= y_offset.saturating_add(height)
    });
    if workers <= 1 || !can_slice_mask {
        if let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(data, width, height) {
            let band_transform = if y_offset == 0 {
                transform
            } else {
                transform.post_translate(0.0, -(y_offset as f32))
            };
            pixmap.draw_pixmap(0, 0, source, paint, band_transform, clip);
        }
        return;
    }
    let row_bytes = width as usize * 4;
    let mask_row_bytes = width as usize;
    let rows_per = (height as usize).div_ceil(workers);
    let mask_data = clip.map(Mask::data);
    let data_ptr = data.as_mut_ptr() as usize;
    let data_len = data.len();
    let strip_count = data_len.div_ceil(rows_per * row_bytes);
    crate::render::blur::run_parallel(strip_count, |index| {
        let start = index * rows_per * row_bytes;
        let end = (start + rows_per * row_bytes).min(data_len);
        let chunk =
            unsafe { std::slice::from_raw_parts_mut((data_ptr + start) as *mut u8, end - start) };
        let strip_y = y_offset + (index * rows_per) as u32;
        let strip_height = (chunk.len() / row_bytes) as u32;
        let Some(mut strip) = tiny_skia::PixmapMut::from_bytes(chunk, width, strip_height) else {
            return;
        };
        let strip_transform = transform.post_translate(0.0, -(strip_y as f32));
        match mask_data {
            Some(mask_data) => {
                let mask_start = strip_y as usize * mask_row_bytes;
                let mask_len = strip_height as usize * mask_row_bytes;
                let slice = &mask_data[mask_start..mask_start + mask_len];
                let Some(size) = IntSize::from_wh(width, strip_height) else {
                    return;
                };
                thread_local! {
                    static STRIP_MASK: std::cell::RefCell<(u64, Vec<u8>)> = const { std::cell::RefCell::new((0, Vec::new())) };
                }
                let generation = crate::render::blur::scratch_generation();
                STRIP_MASK.with_borrow_mut(|(cached_gen, scratch)| {
                    if *cached_gen != generation {
                        *cached_gen = generation;
                        *scratch = Vec::new();
                    }
                    scratch.clear();
                    scratch.extend_from_slice(slice);
                    let owned = std::mem::take(scratch);
                    if let Some(mask) = Mask::from_vec(owned, size) {
                        strip.draw_pixmap(0, 0, source, paint, strip_transform, Some(&mask));
                        *scratch = mask.take();
                    }
                });
            }
            None => {
                strip.draw_pixmap(0, 0, source, paint, strip_transform, None);
            }
        }
    });
}

fn paint_for(shader: Shader<'_>, blend: BlendMode) -> Paint<'_> {
    Paint {
        shader,
        blend_mode: blend,
        anti_alias: true,
        force_hq_pipeline: false,
        ..Paint::default()
    }
}

/// Replaces every pixel's colour with `color`, keeping the blurred coverage.
fn tint(pixmap: &mut Pixmap, color: tiny_skia::Color) {
    let color = color.to_color_u8();
    let (r, g, b, a) = (
        color.red() as u32,
        color.green() as u32,
        color.blue() as u32,
        color.alpha() as u32,
    );
    for pixel in pixmap.data_mut().as_chunks_mut::<4>().0 {
        let coverage = pixel[3] as u32 * a / 255;
        pixel[0] = (r * coverage / 255) as u8;
        pixel[1] = (g * coverage / 255) as u8;
        pixel[2] = (b * coverage / 255) as u8;
        pixel[3] = coverage as u8;
    }
}

fn visible_span(
    start: f32,
    length: u32,
    offset: f32,
    canvas_length: u32,
    pad: f32,
) -> Option<(f32, u32)> {
    let visible_start = start.max((-offset - pad).floor());
    let visible_end = (start + length as f32).min((canvas_length as f32 - offset + pad).ceil());
    (visible_end > visible_start).then_some((visible_start, (visible_end - visible_start) as u32))
}

fn path_device_bounds(path: &Path, transform: Transform) -> Option<Rect> {
    rect_device_bounds(Some(path.bounds()), transform)
}

fn rect_device_bounds(rect: Option<Rect>, transform: Transform) -> Option<Rect> {
    let rect = rect?;
    let corners = [
        (rect.left(), rect.top()),
        (rect.right(), rect.top()),
        (rect.right(), rect.bottom()),
        (rect.left(), rect.bottom()),
    ];
    let mut points: Vec<tiny_skia::Point> = corners
        .iter()
        .map(|(x, y)| tiny_skia::Point::from_xy(*x, *y))
        .collect();
    transform.map_points(&mut points);
    let mut left = f32::MAX;
    let mut top = f32::MAX;
    let mut right = f32::MIN;
    let mut bottom = f32::MIN;
    for point in points {
        left = left.min(point.x);
        top = top.min(point.y);
        right = right.max(point.x);
        bottom = bottom.max(point.y);
    }
    Rect::from_ltrb(left, top, right, bottom)
}

fn grow(rect: Option<Rect>, amount: f32) -> Option<Rect> {
    let rect = rect?;
    Rect::from_ltrb(
        rect.left() - amount,
        rect.top() - amount,
        rect.right() + amount,
        rect.bottom() + amount,
    )
}

/// `ctx.roundRect` — a rectangle with one radius on every corner, clamped the
/// way the spec clamps radii that would overlap.
pub fn rounded_rect_path(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Option<Path> {
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let radius = radius.min(width / 2.0).min(height / 2.0).max(0.0);
    let mut builder = PathBuilder::new();
    if radius <= 0.0 {
        builder.push_rect(Rect::from_xywh(x, y, width, height)?);
        return builder.finish();
    }

    // A circular arc's Bezier control offset.
    let control = radius * (1.0 - 0.552_284_8);
    let (right, bottom) = (x + width, y + height);
    builder.move_to(x + radius, y);
    builder.line_to(right - radius, y);
    builder.cubic_to(right - control, y, right, y + control, right, y + radius);
    builder.line_to(right, bottom - radius);
    builder.cubic_to(
        right,
        bottom - control,
        right - control,
        bottom,
        right - radius,
        bottom,
    );
    builder.line_to(x + radius, bottom);
    builder.cubic_to(x + control, bottom, x, bottom - control, x, bottom - radius);
    builder.line_to(x, y + radius);
    builder.cubic_to(x, y + control, x + control, y, x + radius, y);
    builder.close();
    builder.finish()
}

struct NineSlicePlan {
    outer: u32,
    inner: u32,
    content_width: f32,
    content_height: f32,
    fraction_x: f32,
    fraction_y: f32,
    patch_width: u32,
    patch_height: u32,
    target_width: u32,
    target_height: u32,
    use_nine_slice: bool,
}

fn plan_nine_slice(
    canvas: &Canvas,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    shadow: Shadow,
) -> NineSlicePlan {
    let spread = blur::box_radius(blur::sigma_for_shadow_blur(shadow.blur)) as u32 * 3 + 2;
    let full_shadow_fits = (width + spread as f32 * 2.0).ceil() <= MAX_SHADOW_SURFACE_SIZE as f32
        && (height + spread as f32 * 2.0).ceil() <= MAX_SHADOW_SURFACE_SIZE as f32;
    let outer = spread + shadow.offset_x.abs().max(shadow.offset_y.abs()).ceil() as u32 + 2;
    let inner = radius.min(width / 2.0).min(height / 2.0).max(0.0).ceil() as u32 + outer;
    let max_content = (inner * 2 + 1) as f32;
    let content_width = width.min(max_content + width.fract());
    let content_height = height.min(max_content + height.fract());
    let fraction_x = x - x.floor();
    let fraction_y = y - y.floor();
    let patch_width = (fraction_x + content_width).ceil() as u32 + outer * 2;
    let patch_height = (fraction_y + content_height).ceil() as u32 + outer * 2;
    let target_width = (fraction_x + width).ceil() as u32 + outer * 2;
    let target_height = (fraction_y + height).ceil() as u32 + outer * 2;
    let use_nine_slice = canvas.transform() == Transform::identity()
        && canvas.shadow_scale == 1.0
        && (!full_shadow_fits
            || u64::from(patch_width) * u64::from(patch_height) * 2
                < u64::from(target_width) * u64::from(target_height));
    NineSlicePlan {
        outer,
        inner,
        content_width,
        content_height,
        fraction_x,
        fraction_y,
        patch_width,
        patch_height,
        target_width,
        target_height,
        use_nine_slice,
    }
}

fn build_nine_slice_shadow(
    key: NineSliceKey,
    plan: &NineSlicePlan,
    radius: f32,
    shadow: Shadow,
) -> Option<CachedNineSliceShadow> {
    let mut patch = Canvas::new(plan.patch_width, plan.patch_height)?;
    let patch_path = rounded_rect_path(
        plan.outer as f32 + plan.fraction_x,
        plan.outer as f32 + plan.fraction_y,
        plan.content_width,
        plan.content_height,
        radius,
    )?;
    patch.set_shadow(Some(shadow));
    patch.fill_path(&patch_path, Color::TRANSPARENT, FillRule::Winding);
    let patch = patch.into_pixmap();
    let cap_x = (plan.outer + plan.inner).min(plan.patch_width / 2);
    let cap_y = (plan.outer + plan.inner).min(plan.patch_height / 2);
    let source_x = [0, cap_x, plan.patch_width - cap_x, plan.patch_width];
    let source_y = [0, cap_y, plan.patch_height - cap_y, plan.patch_height];
    let target_x = [0, cap_x, plan.target_width - cap_x, plan.target_width];
    let target_y = [0, cap_y, plan.target_height - cap_y, plan.target_height];
    let mut tiles = Vec::with_capacity(9);
    for row in 0..3 {
        for column in 0..3 {
            let tile_width = source_x[column + 1] - source_x[column];
            let tile_height = source_y[row + 1] - source_y[row];
            if tile_width == 0 || tile_height == 0 {
                continue;
            }
            let pixels = patch.clone_rect(tiny_skia::IntRect::from_xywh(
                source_x[column] as i32,
                source_y[row] as i32,
                tile_width,
                tile_height,
            )?)?;
            tiles.push(NineSliceTile {
                pixels,
                column,
                row,
            });
        }
    }
    Some(CachedNineSliceShadow {
        key,
        outer: plan.outer,
        target_x,
        target_y,
        tiles: Arc::from(tiles),
    })
}

fn draw_nine_slice_tiles(canvas: &mut Canvas, x: f32, y: f32, cached: &CachedNineSliceShadow) {
    let base_x = x.floor() - cached.outer as f32;
    let base_y = y.floor() - cached.outer as f32;
    canvas.save();
    canvas.set_shadow(None);
    for tile in cached.tiles.iter() {
        canvas.draw_pixmap_nearest(
            tile.pixels.as_ref(),
            base_x + cached.target_x[tile.column] as f32,
            base_y + cached.target_y[tile.row] as f32,
            (cached.target_x[tile.column + 1] - cached.target_x[tile.column]) as f32,
            (cached.target_y[tile.row + 1] - cached.target_y[tile.row]) as f32,
        );
    }
    canvas.restore();
}

fn paint_rounded_shadow_impl(
    canvas: &mut Canvas,
    rect: (f32, f32, f32, f32),
    radius: f32,
    shadow: Shadow,
    fill: Color,
    cache: Option<&mut ShadowCache>,
) -> Option<()> {
    let (x, y, width, height) = rect;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let plan = plan_nine_slice(canvas, x, y, width, height, radius, shadow);
    if !plan.use_nine_slice {
        let path = rounded_rect_path(x, y, width, height, radius)?;
        canvas.save();
        canvas.set_shadow(Some(shadow));
        canvas.fill_path_with_shadow_cache(
            &path,
            fill,
            FillRule::Winding,
            BlendMode::SourceOver,
            cache,
        );
        canvas.restore();
        return Some(());
    }
    let key = NineSliceKey::new(
        width,
        height,
        plan.fraction_x,
        plan.fraction_y,
        radius,
        shadow,
    );
    let uncached;
    let cached = match cache {
        Some(cache) => {
            cache.nine_slice(key, || build_nine_slice_shadow(key, &plan, radius, shadow))?
        }
        None => {
            uncached = build_nine_slice_shadow(key, &plan, radius, shadow)?;
            &uncached
        }
    };
    draw_nine_slice_tiles(canvas, x, y, cached);
    if fill.alpha() > 0.0 {
        let path = rounded_rect_path(x, y, width, height, radius)?;
        canvas.save();
        canvas.set_shadow(None);
        canvas.fill_path_raw(&path, fill, FillRule::Winding, BlendMode::SourceOver);
        canvas.restore();
    }
    Some(())
}

pub fn paint_rounded_shadow(
    canvas: &mut Canvas,
    rect: (f32, f32, f32, f32),
    radius: f32,
    shadow: Shadow,
    fill: Color,
) -> Option<()> {
    paint_rounded_shadow_impl(canvas, rect, radius, shadow, fill, None)
}

pub struct PreviewEdge {
    pub x: u32,
    pub y: u32,
    pub pixels: Pixmap,
}

pub fn preview_clip_edges(
    backdrop: &Pixmap,
    x: f64,
    y: f64,
    content_width: f64,
    content_height: f64,
    title_height: f64,
    radius: f64,
    border_style: Option<(f64, Color)>,
) -> Option<Vec<PreviewEdge>> {
    let stroke_width = border_style.map_or(0.0, |(width, _)| width);
    let stroke = stroke_width / 2.0;
    let left = (x - stroke).floor().max(0.0) as u32;
    let top = (y - stroke).floor().max(0.0) as u32;
    let right = (x + content_width + stroke)
        .ceil()
        .min(backdrop.width() as f64) as u32;
    let bottom = (y + title_height + content_height + stroke)
        .ceil()
        .min(backdrop.height() as f64) as u32;
    let width = right.checked_sub(left)?;
    let height = bottom.checked_sub(top)?;
    let edge = (radius + stroke_width + 2.0).ceil().max(1.0) as u32;
    let top_height = edge.min(height);
    let bottom_height = edge.min(height - top_height);
    let middle_height = height - top_height - bottom_height;
    let left_width = edge.min(width);
    let right_width = edge.min(width - left_width);
    let tiles = if border_style.is_some() {
        [
            (left, top, width, top_height),
            (left, bottom - bottom_height, width, bottom_height),
            (left, top + top_height, left_width, middle_height),
            (
                right - right_width,
                top + top_height,
                right_width,
                middle_height,
            ),
        ]
    } else {
        [
            (left, top, left_width, top_height),
            (right - right_width, top, right_width, top_height),
            (left, bottom - bottom_height, left_width, bottom_height),
            (
                right - right_width,
                bottom - bottom_height,
                right_width,
                bottom_height,
            ),
        ]
    };
    let path = rounded_rect_path(
        x as f32,
        y as f32,
        content_width as f32,
        (content_height + title_height) as f32,
        radius as f32,
    )?;
    let mut clip = Mask::new(backdrop.width(), backdrop.height())?;
    clip.fill_path(&path, FillRule::Winding, true, Transform::identity());
    let (border, border_color) = if let Some((stroke_width, color)) = border_style {
        let mut border = Canvas::new(backdrop.width(), backdrop.height())?;
        border.stroke_path(
            &path,
            Color::from_rgba8(255, 255, 255, 255),
            &Stroke {
                width: stroke_width as f32,
                ..Stroke::default()
            },
        );
        let color = color.to_color_u8();
        (Some(border), [color.red(), color.green(), color.blue()])
    } else {
        (None, [0, 0, 0])
    };
    let mut edges = Vec::new();
    for (tile_x, tile_y, tile_width, tile_height) in tiles {
        if tile_width == 0 || tile_height == 0 {
            continue;
        }
        let mut overlay = Pixmap::new(tile_width, tile_height)?;
        for row in 0..tile_height as usize {
            for column in 0..tile_width as usize {
                let source = ((tile_y as usize + row) * backdrop.width() as usize
                    + tile_x as usize
                    + column)
                    * 4;
                let target = (row * tile_width as usize + column) * 4;
                if backdrop.data()[source + 3] != 255 {
                    return None;
                }
                let pixel_x = tile_x as usize + column;
                let pixel_y = tile_y as usize + row;
                let in_content = (pixel_x as f64) + 1.0 > x
                    && (pixel_x as f64) < x + content_width
                    && (pixel_y as f64) + 1.0 > y + title_height
                    && (pixel_y as f64) < y + title_height + content_height;
                let clip_alpha = if in_content {
                    u32::from(clip.data()[source / 4])
                } else {
                    0
                };
                let border_alpha = border
                    .as_ref()
                    .map_or(0, |border| u32::from(border.pixmap().data()[source + 3]));
                let background_alpha = ((255 - border_alpha) * (255 - clip_alpha) + 127) / 255;
                let alpha = (border_alpha + background_alpha).min(255) as u8;
                let mut pixel = [0, 0, 0, alpha];
                for channel in 0..3 {
                    pixel[channel] = ((u32::from(border_color[channel]) * border_alpha
                        + u32::from(backdrop.data()[source + channel]) * background_alpha
                        + 127)
                        / 255)
                        .min(u32::from(alpha)) as u8;
                }
                overlay.data_mut()[target..target + 4].copy_from_slice(&pixel);
            }
        }
        edges.push(PreviewEdge {
            x: tile_x,
            y: tile_y,
            pixels: overlay,
        });
    }
    Some(edges)
}

pub fn circle_path(x: f32, y: f32, radius: f32) -> Option<Path> {
    if radius <= 0.0 {
        return None;
    }
    let mut builder = PathBuilder::new();
    builder.push_circle(x, y, radius);
    builder.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_region_retains_pixels_and_transparent_outside_padding() {
        let mut canvas = Canvas::new(5, 4).unwrap();
        for (index, pixel) in canvas
            .pixmap_mut()
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            *pixel = [index as u8 * 7, index as u8 * 5, index as u8 * 3, 255];
        }
        for (x, y, width, height) in [
            (0, 0, 5, 4),
            (2, 1, 3, 2),
            (-2, -1, 5, 4),
            (4, 3, 4, 3),
            (9, 9, 2, 2),
            (-9, -8, 2, 2),
            (i32::MIN, 0, 3, 2),
            (i32::MAX, 0, 3, 2),
        ] {
            let actual = canvas.read_region(x, y, width, height).unwrap();
            for row in 0..height {
                for column in 0..width {
                    let source_x = i64::from(x) + i64::from(column);
                    let source_y = i64::from(y) + i64::from(row);
                    let expected = if (0..5).contains(&source_x) && (0..4).contains(&source_y) {
                        let offset = ((source_y * 5 + source_x) * 4) as usize;
                        &canvas.pixmap().data()[offset..offset + 4]
                    } else {
                        &[0, 0, 0, 0]
                    };
                    let offset = ((row * width + column) * 4) as usize;
                    assert_eq!(
                        &actual.data()[offset..offset + 4],
                        expected,
                        "{x},{y} + {column},{row}"
                    );
                }
            }
        }
        assert!(canvas.read_region(0, 0, 0, 1).is_none());
    }

    #[test]
    fn tiled_rounded_shadows_match_fractional_full_rasterization() {
        for (x, y, width, height, radius) in [
            (40.25, 39.75, 700.75, 100.25, 23.5),
            (-5.25, 30.5, 720.5, 130.75, 16.5),
            (20.5, -3.75, 130.25, 700.75, 70.0),
            (12.75, 9.25, 770.5, 160.5, 0.0),
        ] {
            for background in [Color::TRANSPARENT, Color::from_rgba8(36, 104, 172, 255)] {
                let shadow = crate::editor::export::image_shadow(50.0).unwrap();
                let fill = Color::from_rgba8(18, 32, 46, 255);
                let mut expected = Canvas::new(800, 800).unwrap();
                let mut actual = Canvas::new(800, 800).unwrap();
                expected.fill_all(background);
                actual.fill_all(background);
                let path = rounded_rect_path(x, y, width, height, radius).unwrap();
                expected.set_shadow(Some(shadow));
                expected.fill_path(&path, fill, FillRule::Winding);
                paint_rounded_shadow(&mut actual, (x, y, width, height), radius, shadow, fill)
                    .unwrap();
                assert!(
                    expected
                        .pixmap()
                        .data()
                        .iter()
                        .zip(actual.pixmap().data())
                        .all(|(expected, actual)| expected.abs_diff(*actual) <= 2),
                    "{x},{y} {width}x{height}, radius {radius}, background {background:?}"
                );
            }
        }
    }

    #[test]
    fn cached_path_shadows_match_uncached_shadows_across_view_changes() {
        let mut cache = ShadowCache::default();
        for (scale, alpha, clip_width, offset_y, radius) in [
            (1.0, 1.0, 320.0, 6.0, 42.0),
            (0.5, 0.9, 220.0, 6.0, 42.0),
            (1.0, 0.25, 180.0, 9.0, 42.0),
            (0.5, 0.4, 260.0, 9.0, 42.0),
            (1.0, 1.0, 220.0, 6.0, 20.0),
        ] {
            let path = rounded_rect_path(49.25, 25.75, 280.0, 230.0, radius).unwrap();
            let fill = Color::from_rgba8(36, 104, 172, 255);
            let shadow = Shadow {
                color: Color::from_rgba8(0, 0, 0, 128),
                blur: 25.0,
                offset_x: 0.0,
                offset_y,
            };
            let mut expected = Canvas::new(360, 310).unwrap();
            let mut actual = Canvas::new(360, 310).unwrap();
            for canvas in [&mut expected, &mut actual] {
                canvas.fill_all(Color::WHITE);
                canvas.translate(-18.0, -11.0);
                canvas.scale(scale, scale);
                canvas.set_shadow_scale(scale);
                canvas.clip_rect(Rect::from_xywh(0.0, 0.0, clip_width, 280.0).unwrap());
                canvas.set_global_alpha(alpha);
                canvas.set_shadow(Some(shadow));
            }
            expected.fill_path(&path, fill, FillRule::Winding);
            actual.fill_path_with_shadow_cache(
                &path,
                fill,
                FillRule::Winding,
                BlendMode::SourceOver,
                Some(&mut cache),
            );
            assert_eq!(actual.pixmap().data(), expected.pixmap().data());
        }
        assert_eq!(cache.entries.len(), 2);
    }

    #[test]
    fn shadows_cropped_to_the_canvas_match_the_full_shadow() {
        const FULL: u32 = 900;
        const VIEW: u32 = 200;
        let shadow = Shadow {
            color: Color::from_rgba8(0, 0, 0, 128),
            blur: 25.0,
            offset_x: 4.0,
            offset_y: 9.0,
        };
        let path = rounded_rect_path(150.25, 130.75, 560.5, 610.25, 42.0).unwrap();
        let mut full = Canvas::new(FULL, FULL).unwrap();
        full.set_shadow(Some(shadow));
        full.fill_path(&path, Color::TRANSPARENT, FillRule::Winding);
        for (x, y) in [
            (0, 0),
            (60, 90),
            (110, 300),
            (350, 350),
            (600, 640),
            (700, 700),
        ] {
            let mut view = Canvas::new(VIEW, VIEW).unwrap();
            view.translate(-(x as f32), -(y as f32));
            view.set_shadow(Some(shadow));
            view.fill_path(&path, Color::TRANSPARENT, FillRule::Winding);
            let expected = full.read_region(x, y, VIEW, VIEW).unwrap();
            assert_eq!(view.pixmap().data(), expected.data(), "{x},{y}");
        }
    }

    #[test]
    fn shadows_outside_the_canvas_are_skipped() {
        assert_eq!(visible_span(500.0, 100, 0.0, 200, 20.0), None);
        assert_eq!(visible_span(-300.0, 100, 0.0, 200, 20.0), None);
        assert_eq!(
            visible_span(-300.0, 1000, 5.0, 200, 20.0),
            Some((-25.0, 240))
        );
        assert_eq!(visible_span(10.0, 50, 5.0, 200, 20.0), Some((10.0, 50)));
    }

    #[test]
    fn cached_path_shadows_stay_inside_the_pixel_budget() {
        let mut cache = ShadowCache::default();
        let path = rounded_rect_path(0.0, 0.0, 10.0, 10.0, 2.0).unwrap();
        let raster = |width| ShadowRaster {
            width,
            height: 2560,
            transform: Transform::identity(),
            sigma: 1.0,
            color: Color::BLACK,
        };
        for (width, entries) in [(2048, 1), (2047, 2), (4096, 1), (16, 1)] {
            cache
                .pixels(
                    raster(width),
                    ShadowShape::Path(path.clone(), FillRule::Winding),
                    || Pixmap::new(1, 1),
                )
                .unwrap();
            assert_eq!(cache.entries.len(), entries, "{width}");
            assert!(cache.pixel_count() <= MAX_CACHED_SHADOW_PIXELS);
        }
    }

    #[test]
    fn high_res_rounded_rect_shadow_uses_cached_nine_slice_and_matches_full_raster() {
        let shadow = Shadow {
            color: Color::from_rgba8(0, 0, 0, 140),
            blur: 32.0,
            offset_x: 0.0,
            offset_y: 12.0,
        };
        let mut cache = ShadowCache::default();
        let rect = (80.0, 80.0, 1920.0, 1080.0);
        let mut actual = Canvas::new(2080, 1240).expect("1080p canvas");
        actual
            .paint_rounded_rect_shadow_with_cache(
                rect,
                24.0,
                shadow,
                Color::TRANSPARENT,
                &mut cache,
            )
            .expect("1080p nine-slice shadow");
        assert_eq!(cache.nine_slice_entries(), 1);
        assert_eq!(cache.full_entries(), 0);

        let mut expected = Canvas::new(2080, 1240).expect("expected 1080p canvas");
        let path = rounded_rect_path(rect.0, rect.1, rect.2, rect.3, 24.0).expect("path");
        expected.set_shadow(Some(shadow));
        expected.fill_path(&path, Color::TRANSPARENT, FillRule::Winding);
        let max_diff = actual
            .pixmap()
            .data()
            .iter()
            .zip(expected.pixmap().data().iter())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(max_diff <= 1, "max_diff={max_diff}");

        let forked = cache.clone();
        assert!(cache.shares_entries(&forked));

        let mut four_k = Canvas::new(4000, 2320).expect("4k canvas");
        four_k
            .paint_rounded_rect_shadow_with_cache(
                (80.0, 80.0, 3840.0, 2160.0),
                24.0,
                shadow,
                Color::TRANSPARENT,
                &mut cache,
            )
            .expect("4k nine-slice shadow");
        assert_eq!(cache.nine_slice_entries(), 2);
        assert_eq!(cache.full_entries(), 0);
    }

    #[test]
    fn transformed_rounded_shadows_use_the_full_rasterizer() {
        for (transformed, shadow_scale) in [(true, 1.0), (false, 1.5), (true, 1.5)] {
            let shadow = crate::editor::export::image_shadow(50.0).unwrap();
            let mut expected = Canvas::new(800, 400).unwrap();
            let mut actual = Canvas::new(800, 400).unwrap();
            for canvas in [&mut expected, &mut actual] {
                if transformed {
                    canvas.translate(6.0, 4.0);
                    canvas.scale(1.1, 1.2);
                }
                canvas.set_shadow_scale(shadow_scale);
            }
            let rect = (40.0, 40.0, 600.0, 200.0);
            let path = rounded_rect_path(rect.0, rect.1, rect.2, rect.3, 24.0).unwrap();
            expected.set_shadow(Some(shadow));
            expected.fill_path(&path, Color::WHITE, FillRule::Winding);
            paint_rounded_shadow(&mut actual, rect, 24.0, shadow, Color::WHITE).unwrap();
            assert_eq!(actual.pixmap().data(), expected.pixmap().data());
        }
    }

    #[test]
    fn preview_edges_match_rounded_image_clipping() {
        for (width, height, radius) in [(64, 40, 18.0), (10, 10, 20.0), (1, 1, 5.0)] {
            let source = image::RgbaImage::from_fn(width, height, |x, y| {
                image::Rgba([
                    (x * 3) as u8,
                    (y * 5) as u8,
                    160,
                    if (x + y) % 3 == 0 { 128 } else { 255 },
                ])
            });
            let image = crate::editor::export::from_rgba(&source).unwrap();
            let mut expected = Canvas::new(96, 80).unwrap();
            expected.fill_all(Color::from_rgba8(36, 104, 172, 255));
            expected.clip_path(
                &rounded_rect_path(15.0, 10.0, width as f32, height as f32, radius).unwrap(),
                FillRule::Winding,
            );
            expected.draw_pixmap(image.as_ref(), 15.0, 10.0, width as f32, height as f32);
            let mut actual = Canvas::new(96, 80).unwrap();
            actual.fill_all(Color::from_rgba8(36, 104, 172, 255));
            let edges = preview_clip_edges(
                actual.pixmap(),
                15.0,
                10.0,
                f64::from(width),
                f64::from(height),
                0.0,
                f64::from(radius),
                None,
            )
            .unwrap();
            actual.draw_pixmap(image.as_ref(), 15.0, 10.0, width as f32, height as f32);
            for edge in edges {
                actual.draw_pixmap(
                    edge.pixels.as_ref(),
                    edge.x as f32,
                    edge.y as f32,
                    edge.pixels.width() as f32,
                    edge.pixels.height() as f32,
                );
            }
            assert!(
                actual
                    .pixmap()
                    .data()
                    .iter()
                    .zip(expected.pixmap().data())
                    .all(|(actual, expected)| actual.abs_diff(*expected) <= 2),
                "{width}x{height}, radius {radius}"
            );
        }
    }

    fn alpha_at(canvas: &Canvas, x: u32, y: u32) -> u8 {
        let index = ((y * canvas.width() + x) * 4 + 3) as usize;
        canvas.pixmap().data()[index]
    }

    #[test]
    fn shadow_blur_approximates_electron() {
        let mut worst = (0, 0., 0, 0, 0);
        for (blur, expected) in [
            (2., [0, 0, 0, 0, 17, 79, 255, 255, 79, 17, 0, 0, 0, 0]),
            (10., [0, 0, 7, 47, 98, 117, 255, 255, 117, 98, 35, 4, 0, 0]),
            (
                20.,
                [7, 15, 44, 83, 112, 122, 255, 255, 122, 112, 74, 37, 12, 5],
            ),
            (
                40.,
                [37, 50, 72, 94, 107, 111, 255, 255, 111, 107, 89, 68, 47, 35],
            ),
        ] {
            let mut canvas = Canvas::new(128, 128).unwrap();
            canvas.set_shadow(Some(Shadow {
                color: Color::BLACK,
                blur,
                offset_x: 0.,
                offset_y: 0.,
            }));
            canvas.fill_rect(Rect::from_xywh(32., 32., 64., 64.).unwrap(), Color::WHITE);
            for (x, expected) in [12, 16, 22, 27, 30, 31, 32, 64, 96, 97, 101, 106, 112, 116]
                .into_iter()
                .zip(expected)
            {
                let actual = alpha_at(&canvas, x, 64);
                let difference = actual.abs_diff(expected);
                if difference > worst.0 {
                    worst = (difference, blur, x, actual, expected);
                }
            }
        }
        assert!(worst.0 <= 4, "{worst:?}");
    }

    #[test]
    fn a_clip_confines_later_fills() {
        let mut canvas = Canvas::new(20, 20).expect("canvas");
        canvas.save();
        canvas.clip_rect(Rect::from_xywh(0.0, 0.0, 10.0, 10.0).expect("rect"));
        canvas.fill_rect(
            Rect::from_xywh(0.0, 0.0, 20.0, 20.0).expect("rect"),
            Color::from_rgba8(255, 0, 0, 255),
        );
        canvas.restore();

        assert_eq!(alpha_at(&canvas, 5, 5), 255);
        assert_eq!(alpha_at(&canvas, 15, 15), 0);

        canvas.fill_rect(
            Rect::from_xywh(0.0, 0.0, 20.0, 20.0).expect("rect"),
            Color::from_rgba8(255, 0, 0, 255),
        );
        assert_eq!(alpha_at(&canvas, 15, 15), 255);
    }

    #[test]
    fn global_alpha_scales_a_fill() {
        let mut canvas = Canvas::new(4, 4).expect("canvas");
        canvas.set_global_alpha(0.5);
        canvas.fill_rect(
            Rect::from_xywh(0.0, 0.0, 4.0, 4.0).expect("rect"),
            Color::from_rgba8(0, 0, 0, 255),
        );
        let alpha = alpha_at(&canvas, 1, 1);
        assert!((126..=129).contains(&alpha), "{alpha}");
    }

    #[test]
    fn a_shadow_paints_outside_the_shape() {
        let mut canvas = Canvas::new(60, 60).expect("canvas");
        canvas.set_shadow(Some(Shadow {
            color: Color::from_rgba8(0, 0, 0, 128),
            blur: 12.0,
            offset_x: 0.0,
            offset_y: 0.0,
        }));
        canvas.fill_rect(
            Rect::from_xywh(20.0, 20.0, 20.0, 20.0).expect("rect"),
            Color::from_rgba8(255, 255, 255, 255),
        );
        assert!(alpha_at(&canvas, 14, 30) > 0);
        assert_eq!(alpha_at(&canvas, 30, 30), 255);
    }

    #[test]
    fn transforms_stack_and_unwind() {
        let mut canvas = Canvas::new(20, 20).expect("canvas");
        canvas.save();
        canvas.translate(10.0, 10.0);
        canvas.fill_rect(
            Rect::from_xywh(0.0, 0.0, 4.0, 4.0).expect("rect"),
            Color::from_rgba8(0, 0, 0, 255),
        );
        canvas.restore();
        assert_eq!(alpha_at(&canvas, 12, 12), 255);
        assert_eq!(alpha_at(&canvas, 2, 2), 0);

        canvas.fill_rect(
            Rect::from_xywh(0.0, 0.0, 4.0, 4.0).expect("rect"),
            Color::from_rgba8(0, 0, 0, 255),
        );
        assert_eq!(alpha_at(&canvas, 2, 2), 255);
    }

    #[test]
    fn parallel_clipped_draw_pixmap_matches_single_threaded_tiny_skia() {
        let (width, height) = (640, 480);
        let mut source = Pixmap::new(320, 240).expect("source");
        for (index, pixel) in source
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            *pixel = [
                ((index * 7) % 256) as u8,
                ((index * 13) % 256) as u8,
                ((index * 29) % 256) as u8,
                255,
            ];
        }
        let clip_path = rounded_rect_path(24.0, 18.0, 592.0, 444.0, 36.0).expect("clip");
        let mut mask = Mask::new(width, height).expect("mask");
        mask.fill_path(&clip_path, FillRule::Winding, true, Transform::identity());
        let paint = PixmapPaint {
            opacity: 1.0,
            blend_mode: BlendMode::SourceOver,
            quality: FilterQuality::Bilinear,
        };
        let transform =
            Transform::from_translate(24.0, 18.0).pre_scale(592.0 / 320.0, 444.0 / 240.0);

        let mut expected = Pixmap::new(width, height).expect("expected");
        expected.fill(Color::from_rgba8(18, 28, 42, 255));
        expected.draw_pixmap(0, 0, source.as_ref(), &paint, transform, Some(&mask));

        let mut actual = Pixmap::new(width, height).expect("actual");
        actual.fill(Color::from_rgba8(18, 28, 42, 255));
        draw_pixmap_parallel(&mut actual, source.as_ref(), &paint, transform, Some(&mask));

        let mut max_diff = 0u8;
        let mut first_diff = None;
        for (index, (a, e)) in actual.data().iter().zip(expected.data()).enumerate() {
            let diff = a.abs_diff(*e);
            if diff > 0 && first_diff.is_none() {
                first_diff = Some((
                    index / 4 % width as usize,
                    index / 4 / width as usize,
                    index % 4,
                    *a,
                    *e,
                ));
            }
            max_diff = max_diff.max(diff);
        }
        assert!(max_diff <= 1, "first_diff={first_diff:?}");
    }

    #[test]
    fn rounded_rect_radii_clamp_to_the_shorter_side() {
        let path = rounded_rect_path(0.0, 0.0, 10.0, 4.0, 40.0).expect("path");
        let bounds = path.bounds();
        assert_eq!(bounds.width(), 10.0);
        assert_eq!(bounds.height(), 4.0);
        assert!(rounded_rect_path(0.0, 0.0, 0.0, 4.0, 2.0).is_none());
    }

    #[test]
    fn transparent_fill_rounded_shadow_casts_only_the_shadow() {
        let shadow = crate::editor::export::image_shadow(75.0).unwrap();
        for (width, height, radius) in [(160.0, 120.0, 49.0), (720.0, 120.0, 24.0)] {
            let mut expected = Canvas::new(800, 240).unwrap();
            let mut actual = Canvas::new(800, 240).unwrap();
            let path = rounded_rect_path(40.0, 40.0, width, height, radius).unwrap();
            expected.set_shadow(Some(shadow));
            expected.fill_path(&path, Color::TRANSPARENT, FillRule::Winding);
            paint_rounded_shadow(
                &mut actual,
                (40.0, 40.0, width, height),
                radius,
                shadow,
                Color::TRANSPARENT,
            )
            .unwrap();
            assert!(
                expected
                    .pixmap()
                    .data()
                    .iter()
                    .zip(actual.pixmap().data())
                    .all(|(expected, actual)| expected.abs_diff(*actual) <= 2),
                "{width}x{height}, radius {radius}"
            );
            for pixel in actual.pixmap().data().as_chunks::<4>().0 {
                assert_eq!(&pixel[..3], &[0, 0, 0]);
            }
            assert!(alpha_at(&actual, 40 + (width as u32) / 2, 40 + height as u32 + 5) > 0);
        }
    }

    #[test]
    fn try_blit_aligned_matches_draw_pixmap_and_rejects_invalid_transforms() {
        let mut src = Pixmap::new(6, 4).unwrap();
        for (i, px) in src.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let alpha = if i / 6 == 1 { 128 } else { 255 };
            let r = ((i * 29) % 256) as u8;
            let g = ((i * 47) % 256) as u8;
            let b = ((i * 71) % 256) as u8;
            *px = [
                ((r as u16 * alpha as u16) / 255) as u8,
                ((g as u16 * alpha as u16) / 255) as u8,
                ((b as u16 * alpha as u16) / 255) as u8,
                alpha,
            ];
        }
        let paint = PixmapPaint {
            opacity: 1.0,
            blend_mode: BlendMode::SourceOver,
            quality: FilterQuality::Nearest,
        };

        let mut fast = Canvas::new(10, 8).unwrap();
        let mut ref_canvas = Canvas::new(10, 8).unwrap();
        fast.pixmap_mut().fill(Color::from_rgba8(10, 20, 30, 255));
        ref_canvas
            .pixmap_mut()
            .fill(Color::from_rgba8(10, 20, 30, 255));
        assert!(fast.try_blit_aligned(src.as_ref(), Transform::from_translate(2.0, 3.0), &paint));
        ref_canvas
            .pixmap
            .draw_pixmap(2, 3, src.as_ref(), &paint, Transform::identity(), None);
        assert_eq!(fast.pixmap().data(), ref_canvas.pixmap().data());

        let mut full = Canvas::new(6, 4).unwrap();
        assert!(full.try_blit_aligned(src.as_ref(), Transform::identity(), &paint));

        let mut rejected = Canvas::new(4000, 40).unwrap();
        let wide = Pixmap::new(3840, 2).unwrap();
        assert!(!rejected.try_blit_aligned(
            wide.as_ref(),
            Transform::from_scale(1.00009, 1.0),
            &paint
        ));
        assert!(!fast.try_blit_aligned(
            src.as_ref(),
            Transform::from_translate(f32::NAN, 0.0),
            &paint
        ));
        assert!(!fast.try_blit_aligned(src.as_ref(), Transform::from_translate(1.5, 0.0), &paint));
        assert!(!fast.try_blit_aligned(src.as_ref(), Transform::from_translate(-1.0, 0.0), &paint));
        let clip = Rect::from_xywh(0.0, 0.0, 4.0, 4.0).unwrap();
        fast.clip_rect(clip);
        assert!(!fast.try_blit_aligned(src.as_ref(), Transform::identity(), &paint));
    }
}
