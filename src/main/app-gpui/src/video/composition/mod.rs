pub mod camera;
pub mod cursor;
pub mod cursor_sprites;
pub mod device_frame;
pub mod drawing;
pub mod keyboard;
pub mod opaque;
mod redaction;
pub mod segments;
pub mod subtitle;
pub mod wallpaper;
pub mod zoom;

use tiny_skia::{Color, FillRule, Pixmap, PixmapRef};

use crate::render::canvas::{rounded_rect_path, Canvas, ShadowCache};
use crate::video::sidecars::{CursorData, KeyboardData, SubtitleData};
use crate::windows::video_editor::model::VideoEditorState;
use crate::windows::video_editor::styles::CursorStyle;

use self::segments::VideoSegment;
use self::zoom::{Transform, ZoomCache};

fn composition_dimensions(config: &Config) -> (u32, u32) {
    let wallpaper = &config.state.wallpaper;
    let enabled = wallpaper.enabled;
    let padding = if enabled { wallpaper.padding } else { 0.0 };
    let ratio = if enabled {
        wallpaper::aspect_ratio(wallpaper)
    } else {
        None
    };

    let (mut width, mut height) = (config.video_width, config.video_height);
    if enabled && wallpaper.device_frame {
        let layout = device_frame::calculate_layout(width, height);
        width = layout.frame_width;
        height = layout.frame_height;
    }

    let dimensions = wallpaper::calculate_dimensions(width, height, padding, ratio);
    (
        dimensions.width.round().max(1.0) as u32,
        dimensions.height.round().max(1.0) as u32,
    )
}

/// Everything the engine needs beyond the editor state: the source size and the
/// sidecars a project carries.
pub struct Config {
    pub video_width: f64,
    pub video_height: f64,
    pub state: VideoEditorState,
    pub cursor_data: Option<CursorData>,
    pub keyboard_data: Option<KeyboardData>,
    pub subtitle_data: Option<SubtitleData>,
    pub background_image: Option<Pixmap>,
    pub first_frame_image: Option<Pixmap>,
    pub fps: f64,
}

impl Config {
    pub fn new(video_width: f64, video_height: f64, state: VideoEditorState) -> Self {
        Self {
            video_width,
            video_height,
            state,
            cursor_data: None,
            keyboard_data: None,
            subtitle_data: None,
            background_image: None,
            first_frame_image: None,
            fps: 60.0,
        }
    }
}

/// The source frames a composition draws from.
#[derive(Clone, Copy)]
pub struct Frames<'a> {
    pub video: Option<PixmapRef<'a>>,
    pub camera: Option<PixmapRef<'a>>,
}

const MAX_SCRATCH_PIXMAPS: usize = 4;
const MAX_SCRATCH_PIXMAP_BYTES: usize = 64 * 1024 * 1024;

#[derive(Default)]
pub struct CompositionScratch {
    buffers: Vec<Vec<u8>>,
}

impl CompositionScratch {
    pub fn take_pixmap(&mut self, width: u32, height: u32) -> Option<Pixmap> {
        let size = tiny_skia::IntSize::from_wh(width.max(1), height.max(1))?;
        let byte_len = (size.width() as usize)
            .checked_mul(size.height() as usize)?
            .checked_mul(4)?;
        let best_index = self
            .buffers
            .iter()
            .enumerate()
            .filter(|(_, buffer)| buffer.capacity() >= byte_len)
            .min_by_key(|(_, buffer)| buffer.capacity())
            .map(|(index, _)| index);
        if let Some(index) = best_index {
            let mut buffer = self.buffers.swap_remove(index);
            buffer.resize(byte_len, 0);
            buffer.fill(0);
            return Pixmap::from_vec(buffer, size);
        }
        Pixmap::new(size.width(), size.height())
    }

    pub fn recycle_pixmap(&mut self, pixmap: Pixmap) {
        let buffer = pixmap.take();
        if buffer.capacity() == 0 || buffer.capacity() > MAX_SCRATCH_PIXMAP_BYTES {
            return;
        }
        if self.buffers.len() >= MAX_SCRATCH_PIXMAPS {
            self.buffers.remove(0);
        }
        self.buffers.push(buffer);
    }
}

static PIXMAP_SCRATCH: parking_lot::Mutex<CompositionScratch> =
    parking_lot::Mutex::new(CompositionScratch {
        buffers: Vec::new(),
    });

pub fn take_scratch_pixmap(width: u32, height: u32) -> Option<Pixmap> {
    PIXMAP_SCRATCH.lock().take_pixmap(width, height)
}

pub fn recycle_scratch_pixmap(pixmap: Pixmap) {
    PIXMAP_SCRATCH.lock().recycle_pixmap(pixmap);
}

pub fn reclaim_scratch() {
    PIXMAP_SCRATCH.lock().buffers = Vec::new();
}

#[derive(Clone)]
struct CachedWallpaper {
    width: u32,
    height: u32,
    transform: tiny_skia::Transform,
    pixmap: std::sync::Arc<Pixmap>,
}

#[derive(Clone)]
struct CachedClipMask {
    canvas_w: u32,
    canvas_h: u32,
    rect_bits: [u32; 4],
    radius_bits: u32,
    transform: tiny_skia::Transform,
    mask: std::sync::Arc<tiny_skia::Mask>,
}

pub struct Engine {
    config: std::sync::Arc<Config>,
    zoom_cache: ZoomCache,
    video_shadows: ShadowCache,
    camera_shadows: ShadowCache,
    device_frame: device_frame::Renderer,
    wallpaper_cache: Option<CachedWallpaper>,
    clip_mask_cache: Option<CachedClipMask>,
    video_segments: Vec<VideoSegment>,
    cached_dimensions: (u32, u32),
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.clear_wallpaper_cache();
    }
}

impl Engine {
    pub fn new(config: Config) -> Self {
        let video_segments = segments::to_video_segments(&config.state.segments);
        let cached_dimensions = composition_dimensions(&config);
        Self {
            config: std::sync::Arc::new(config),
            zoom_cache: ZoomCache::default(),
            video_shadows: ShadowCache::default(),
            camera_shadows: ShadowCache::default(),
            device_frame: device_frame::Renderer::default(),
            wallpaper_cache: None,
            clip_mask_cache: None,
            video_segments,
            cached_dimensions,
        }
    }

    pub(crate) fn fork_for_worker(&self) -> Self {
        Self {
            config: self.config.clone(),
            zoom_cache: ZoomCache::default(),
            video_shadows: self.video_shadows.clone(),
            camera_shadows: self.camera_shadows.clone(),
            device_frame: self.device_frame.clone(),
            wallpaper_cache: self.wallpaper_cache.clone(),
            clip_mask_cache: self.clip_mask_cache.clone(),
            video_segments: self.video_segments.clone(),
            cached_dimensions: self.cached_dimensions,
        }
    }

    fn config_mut(&mut self) -> &mut Config {
        std::sync::Arc::get_mut(&mut self.config)
            .expect("composition engine config cannot be mutated while shared")
    }

    pub fn set_subtitle_data(&mut self, subtitle_data: Option<SubtitleData>) {
        self.config_mut().subtitle_data = subtitle_data;
    }

    pub fn can_passthrough_video(&mut self, timeline_time: f64) -> bool {
        let first_frame_duration = self.first_frame_duration();
        if first_frame_duration > 0.0 && timeline_time < first_frame_duration {
            return false;
        }
        let state = &self.config.state;
        if state.wallpaper.enabled
            && (state.wallpaper.padding > 0.0
                || state.wallpaper.device_frame
                || state.wallpaper.shadow > 0.0
                || state.wallpaper.corners > 0.0
                || wallpaper::aspect_ratio(&state.wallpaper).is_some()
                || wallpaper::has_backdrop(
                    Some(&state.wallpaper),
                    self.config.background_image.is_some(),
                ))
        {
            return false;
        }
        if self.camera_visible_at(timeline_time) {
            return false;
        }
        if state.cursor_style.enabled
            && self
                .config
                .cursor_data
                .as_ref()
                .is_some_and(|data| !data.is_empty())
        {
            return false;
        }
        let adjusted_time = (timeline_time - first_frame_duration).max(0.0);
        if state.subtitle_style.visible
            && self.config.subtitle_data.as_ref().is_some_and(|data| {
                subtitle::active_subtitle(data, &self.video_segments, adjusted_time).is_some()
            })
        {
            return false;
        }
        if state.keyboard_style.visible
            && self.config.keyboard_data.as_ref().is_some_and(|data| {
                !keyboard::active_keys(
                    data,
                    &self.video_segments,
                    adjusted_time,
                    &state.keyboard_style,
                )
                .is_empty()
            })
        {
            return false;
        }
        if state.drawing_segments.iter().any(|segment| {
            !segment.annotations.is_empty()
                && timeline_time >= segment.start_time
                && timeline_time <= segment.end_time
        }) {
            return false;
        }
        let transform = zoom::calculate_transform(
            &mut self.zoom_cache,
            &self.config.state.zoom_segments,
            Some(&self.config.state.zoom_settings),
            self.config.cursor_data.as_ref(),
            &self.video_segments,
            adjusted_time,
            self.config.video_width,
            self.config.video_height,
        );
        transform.is_identity()
    }

    fn apply_cached_rounded_clip(
        &mut self,
        canvas: &mut Canvas,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radius: f32,
    ) {
        let canvas_w = canvas.width();
        let canvas_h = canvas.height();
        let rect_bits = [x.to_bits(), y.to_bits(), width.to_bits(), height.to_bits()];
        let radius_bits = radius.to_bits();
        let transform = canvas.transform();
        if let Some(cached) = self.clip_mask_cache.as_ref().filter(|c| {
            c.canvas_w == canvas_w
                && c.canvas_h == canvas_h
                && c.rect_bits == rect_bits
                && c.radius_bits == radius_bits
                && c.transform == transform
        }) {
            canvas.clip_mask(cached.mask.clone());
            return;
        }
        let Some(path) = rounded_rect_path(x, y, width, height, radius) else {
            return;
        };
        let Some(mut mask) = tiny_skia::Mask::new(canvas_w, canvas_h) else {
            canvas.clip_path(&path, FillRule::Winding);
            return;
        };
        mask.fill_path(&path, FillRule::Winding, true, transform);
        let mask = std::sync::Arc::new(mask);
        canvas.clip_mask(mask.clone());
        self.clip_mask_cache = Some(CachedClipMask {
            canvas_w,
            canvas_h,
            rect_bits,
            radius_bits,
            transform,
            mask,
        });
    }

    fn clear_wallpaper_cache(&mut self) {
        if let Some(cached) = self.wallpaper_cache.take() {
            if let Ok(pixmap) = std::sync::Arc::try_unwrap(cached.pixmap) {
                recycle_scratch_pixmap(pixmap);
            }
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn set_state(&mut self, state: VideoEditorState) {
        if self.config.state.wallpaper != state.wallpaper {
            self.clear_wallpaper_cache();
        }
        self.video_segments = segments::to_video_segments(&state.segments);
        self.config_mut().state = state;
        self.zoom_cache.clear();
        let next_dimensions = composition_dimensions(&self.config);
        if self.cached_dimensions != next_dimensions {
            self.clear_wallpaper_cache();
            self.cached_dimensions = next_dimensions;
        }
    }

    pub fn set_background_image(&mut self, image: Option<Pixmap>) {
        self.config_mut().background_image = image;
        self.clear_wallpaper_cache();
    }

    pub fn set_first_frame_image(&mut self, image: Option<Pixmap>) {
        self.config_mut().first_frame_image = image;
    }

    pub fn set_frame_rate(&mut self, frame_rate: f64) {
        self.config_mut().fps = frame_rate.max(1.0);
    }

    fn device_frame_enabled(&self) -> bool {
        let wallpaper = &self.config.state.wallpaper;
        wallpaper.enabled && wallpaper.device_frame
    }

    pub fn first_frame_duration(&self) -> f64 {
        let first_frame = &self.config.state.first_frame;
        if !first_frame.enabled || first_frame.image_data.is_none() {
            return 0.0;
        }
        1.0 / self.config.fps.max(1.0)
    }

    pub(crate) fn camera_visible_at(&self, timeline_time: f64) -> bool {
        if self.config.state.camera_style.normalized_layout_mode() == "screen-only" {
            return false;
        }
        crate::video::sidecars::editor_camera_visible_at(
            &self.config.state,
            timeline_time,
            self.first_frame_duration(),
        )
    }

    /// `getCompositionDimensions`.
    pub fn dimensions(&self) -> (u32, u32) {
        self.cached_dimensions
    }

    /// The total timeline duration, including the first-frame still.
    pub fn total_duration(&self) -> f64 {
        self.first_frame_duration()
            + segments::total_duration(
                &self.config.state.segments,
                self.config.state.source_duration.unwrap_or(0.0),
            )
    }

    /// Composes a frame at `timeline_time` onto a fresh surface.
    pub fn render_frame(&mut self, timeline_time: f64, frames: Frames<'_>) -> Option<Pixmap> {
        let (width, height) = self.dimensions();
        let mut canvas = Canvas::from_pixmap(take_scratch_pixmap(width, height)?);
        self.render_into(&mut canvas, timeline_time, frames);
        Some(canvas.into_pixmap())
    }

    pub fn render_frame_scaled(
        &mut self,
        timeline_time: f64,
        frames: Frames<'_>,
        max_width: u32,
        max_height: u32,
    ) -> Option<Pixmap> {
        let (width, height) = self.dimensions();
        let scale = (max_width as f32 / width as f32)
            .min(max_height as f32 / height as f32)
            .min(1.0);
        if scale >= 1.0 {
            return self.render_frame(timeline_time, frames);
        }
        self.render_frame_at(
            timeline_time,
            frames,
            (width as f32 * scale).round().max(1.0) as u32,
            (height as f32 * scale).round().max(1.0) as u32,
        )
    }

    pub fn render_frame_at(
        &mut self,
        timeline_time: f64,
        frames: Frames<'_>,
        width: u32,
        height: u32,
    ) -> Option<Pixmap> {
        let (composition_width, composition_height) = self.dimensions();
        if width == composition_width && height == composition_height {
            return self.render_frame(timeline_time, frames);
        }
        let scale_x = width as f32 / composition_width as f32;
        let scale_y = height as f32 / composition_height as f32;
        let mut canvas = Canvas::from_pixmap(take_scratch_pixmap(width, height)?);
        canvas.set_shadow_scale((scale_x + scale_y) / 2.0);
        canvas.scale(scale_x, scale_y);
        self.render_into(&mut canvas, timeline_time, frames);
        if width == 0 || height == 0 {
            return Some(canvas.into_pixmap());
        }
        redaction::apply(self, canvas.into_pixmap(), timeline_time, frames)
    }

    fn render_wallpaper(
        &mut self,
        canvas: &mut Canvas,
        effective_width: f64,
        effective_height: f64,
    ) -> wallpaper::Layout {
        let wallpaper = Some(&self.config.state.wallpaper);
        let transform = canvas.transform();
        let cacheable = canvas.is_unclipped_opaque()
            && transform.tx == 0.0
            && transform.ty == 0.0
            && transform.kx == 0.0
            && transform.ky == 0.0
            && wallpaper::has_backdrop(wallpaper, self.config.background_image.is_some());

        if !cacheable {
            return wallpaper::render(
                canvas,
                wallpaper,
                effective_width,
                effective_height,
                self.config.background_image.as_ref().map(Pixmap::as_ref),
            );
        }

        let width = canvas.width();
        let height = canvas.height();
        if let Some(cached) = self.wallpaper_cache.as_ref().filter(|entry| {
            entry.width == width && entry.height == height && entry.transform == transform
        }) {
            canvas
                .pixmap_mut()
                .data_mut()
                .copy_from_slice(cached.pixmap.data());
            return wallpaper::layout(wallpaper, effective_width, effective_height);
        }

        let layout = wallpaper::render(
            canvas,
            wallpaper,
            effective_width,
            effective_height,
            self.config.background_image.as_ref().map(Pixmap::as_ref),
        );
        self.clear_wallpaper_cache();
        if let Some(mut cached_pixmap) = take_scratch_pixmap(width, height) {
            cached_pixmap
                .data_mut()
                .copy_from_slice(canvas.pixmap().data());
            self.wallpaper_cache = Some(CachedWallpaper {
                width,
                height,
                transform,
                pixmap: std::sync::Arc::new(cached_pixmap),
            });
        }
        layout
    }

    pub fn render_into(&mut self, canvas: &mut Canvas, timeline_time: f64, frames: Frames<'_>) {
        let first_frame_duration = self.first_frame_duration();
        if first_frame_duration > 0.0 && timeline_time < first_frame_duration {
            self.render_first_frame(canvas);
            self.render_drawings(canvas, timeline_time);
            return;
        }

        let adjusted_time = timeline_time - first_frame_duration;
        let is_device_frame = self.device_frame_enabled();
        let device_layout = is_device_frame.then(|| {
            device_frame::calculate_layout(self.config.video_width, self.config.video_height)
        });

        let (effective_width, effective_height) = match device_layout {
            Some(layout) => (layout.frame_width, layout.frame_height),
            None => (self.config.video_width, self.config.video_height),
        };

        let layout = self.render_wallpaper(canvas, effective_width, effective_height);

        let transform = zoom::calculate_transform(
            &mut self.zoom_cache,
            &self.config.state.zoom_segments,
            Some(&self.config.state.zoom_settings),
            self.config.cursor_data.as_ref(),
            &self.video_segments,
            adjusted_time,
            self.config.video_width,
            self.config.video_height,
        );

        // The pointer lives inside the device's screen, so its transform is
        // shifted by the bezel when a device frame is on.
        let cursor_transform = match device_layout {
            Some(device) if !transform.is_identity() => Transform {
                translate_x: transform.translate_x + (transform.scale - 1.0) * device.screen_x,
                translate_y: transform.translate_y + (transform.scale - 1.0) * device.screen_y,
                ..transform
            },
            _ => transform,
        };

        let active_camera = frames
            .camera
            .filter(|source| source.width() > 0 && source.height() > 0)
            .filter(|_| self.camera_visible_at(timeline_time));
        let scene_layout = camera::calculate_scene_layout(
            &self.config.state.camera_style,
            &layout,
            effective_width,
            effective_height,
            active_camera.is_some(),
        );

        match (scene_layout, active_camera) {
            (Some(scene), Some(camera)) => {
                let has_backdrop = wallpaper::has_backdrop(
                    Some(&self.config.state.wallpaper),
                    self.config.background_image.is_some(),
                );
                if !has_backdrop {
                    canvas.fill_all(Color::from_rgba8(15, 17, 22, 255));
                }
                if scene.camera_on_top {
                    self.render_screen_in_rect(
                        canvas,
                        adjusted_time,
                        frames.video,
                        scene.screen,
                        layout.shadow,
                        device_layout,
                        transform,
                        cursor_transform,
                        effective_width,
                        effective_height,
                    );
                    if let Some(camera_rect) = scene.camera {
                        camera::render_in_layout(
                            canvas,
                            camera,
                            camera_rect,
                            0.0,
                            0.0,
                            1.0,
                            &self.config.state.camera_style,
                            &mut self.camera_shadows,
                        );
                    }
                } else {
                    if let Some(camera_rect) = scene.camera {
                        camera::render_in_layout(
                            canvas,
                            camera,
                            camera_rect,
                            0.0,
                            0.0,
                            1.0,
                            &self.config.state.camera_style,
                            &mut self.camera_shadows,
                        );
                    }
                    let inset_shadow =
                        wallpaper::shadow_config(self.config.state.camera_style.shadow)
                            .or(layout.shadow);
                    self.render_screen_in_rect(
                        canvas,
                        adjusted_time,
                        frames.video,
                        scene.screen,
                        inset_shadow,
                        device_layout,
                        transform,
                        cursor_transform,
                        effective_width,
                        effective_height,
                    );
                }
            }
            _ => {
                if let Some(video) = frames.video {
                    match device_layout {
                        Some(device) => self.render_video_with_device_frame(
                            canvas, video, &layout, transform, device,
                        ),
                        None => self.render_video_with_zoom(canvas, video, &layout, transform),
                    }
                }

                let cursor_layout = match device_layout {
                    Some(device) => wallpaper::Layout {
                        video_x: layout.video_x + device.screen_x,
                        video_y: layout.video_y + device.screen_y,
                        video_clip_radius: 0.0,
                        ..layout
                    },
                    None => layout,
                };
                self.render_cursor(canvas, adjusted_time, &cursor_layout, cursor_transform);

                if self.config.state.camera_style.normalized_layout_mode() != "screen-only" {
                    if let Some(camera) = frames.camera {
                        self.render_camera(canvas, adjusted_time, camera, transform);
                    }
                }
            }
        }

        let subtitle_bounds = self.active_subtitle_bounds();
        self.render_subtitle(canvas, adjusted_time);
        self.render_keyboard(canvas, adjusted_time, subtitle_bounds);
        self.render_drawings(canvas, timeline_time);
    }

    fn render_screen_in_rect(
        &mut self,
        canvas: &mut Canvas,
        adjusted_time: f64,
        video: Option<PixmapRef<'_>>,
        target: camera::Layout,
        shadow: Option<crate::render::canvas::Shadow>,
        device_layout: Option<device_frame::Layout>,
        transform: Transform,
        cursor_transform: Transform,
        effective_width: f64,
        effective_height: f64,
    ) {
        if target.width <= 0.0
            || target.height <= 0.0
            || effective_width <= 0.0
            || effective_height <= 0.0
        {
            return;
        }
        let clip = rounded_rect_path(
            target.left as f32,
            target.top as f32,
            target.width as f32,
            target.height as f32,
            target.border_radius as f32,
        );
        canvas.save();
        if let Some(shadow) = shadow {
            canvas.paint_rounded_rect_shadow_with_cache(
                (
                    target.left as f32,
                    target.top as f32,
                    target.width as f32,
                    target.height as f32,
                ),
                target.border_radius as f32,
                shadow,
                Color::TRANSPARENT,
                &mut self.video_shadows,
            );
        }
        if let Some(path) = clip.as_ref() {
            canvas.clip_path(path, FillRule::Winding);
        }
        canvas.translate(target.left as f32, target.top as f32);
        canvas.scale(
            (target.width / effective_width) as f32,
            (target.height / effective_height) as f32,
        );
        let inner_layout = wallpaper::Layout {
            composition_width: effective_width,
            composition_height: effective_height,
            video_x: 0.0,
            video_y: 0.0,
            video_clip_radius: 0.0,
            shadow: None,
        };
        if let Some(video) = video {
            match device_layout {
                Some(device) => self.render_video_with_device_frame(
                    canvas,
                    video,
                    &inner_layout,
                    transform,
                    device,
                ),
                None => self.render_video_with_zoom(canvas, video, &inner_layout, transform),
            }
        }
        let cursor_layout = match device_layout {
            Some(device) => wallpaper::Layout {
                video_x: device.screen_x,
                video_y: device.screen_y,
                video_clip_radius: 0.0,
                ..inner_layout
            },
            None => inner_layout,
        };
        self.render_cursor(canvas, adjusted_time, &cursor_layout, cursor_transform);
        canvas.restore();
    }

    /// `renderFirstFrame` — an intro still, fitted or stretched.
    fn render_first_frame(&self, canvas: &mut Canvas) {
        let (width, height) = self.dimensions();
        canvas.clear();
        canvas.fill_all(Color::from_rgba8(0, 0, 0, 255));

        let Some(image) = self.config.first_frame_image.as_ref() else {
            return;
        };
        if image.width() == 0 || image.height() == 0 {
            return;
        }

        if self.config.state.first_frame.fit == "stretch" {
            canvas.draw_pixmap(image.as_ref(), 0.0, 0.0, width as f32, height as f32);
            return;
        }

        let image_aspect = image.width() as f64 / image.height() as f64;
        let canvas_aspect = width as f64 / height as f64;
        let (draw_width, draw_height) = if image_aspect > canvas_aspect {
            (height as f64 * image_aspect, height as f64)
        } else {
            (width as f64, width as f64 / image_aspect)
        };
        canvas.draw_pixmap(
            image.as_ref(),
            ((width as f64 - draw_width) / 2.0) as f32,
            ((height as f64 - draw_height) / 2.0) as f32,
            draw_width as f32,
            draw_height as f32,
        );
    }

    /// `renderVideoWithZoom`.
    fn render_video_with_zoom(
        &mut self,
        canvas: &mut Canvas,
        video: PixmapRef<'_>,
        layout: &wallpaper::Layout,
        transform: Transform,
    ) {
        canvas.save();
        if !transform.is_identity() {
            canvas.translate(layout.video_x as f32, layout.video_y as f32);
            canvas.scale(transform.scale as f32, transform.scale as f32);
            canvas.translate(
                (transform.translate_x / transform.scale) as f32,
                (transform.translate_y / transform.scale) as f32,
            );
            self.draw_video_rect(canvas, video, 0.0, 0.0, layout);
        } else {
            self.draw_video_rect(canvas, video, layout.video_x, layout.video_y, layout);
        }
        canvas.restore();
    }

    fn draw_video_rect(
        &mut self,
        canvas: &mut Canvas,
        video: PixmapRef<'_>,
        x: f64,
        y: f64,
        layout: &wallpaper::Layout,
    ) {
        let needs_clip = layout.video_clip_radius > 0.0;
        canvas.save();
        if let Some(shadow) = layout.shadow {
            canvas.paint_rounded_rect_shadow_with_cache(
                (
                    x as f32,
                    y as f32,
                    self.config.video_width as f32,
                    self.config.video_height as f32,
                ),
                layout.video_clip_radius as f32,
                shadow,
                Color::TRANSPARENT,
                &mut self.video_shadows,
            );
        }
        if needs_clip {
            self.apply_cached_rounded_clip(
                canvas,
                x as f32,
                y as f32,
                self.config.video_width as f32,
                self.config.video_height as f32,
                layout.video_clip_radius as f32,
            );
        }
        canvas.draw_pixmap(
            video,
            x as f32,
            y as f32,
            self.config.video_width as f32,
            self.config.video_height as f32,
        );
        canvas.restore();
    }

    /// `renderVideoWithDeviceFrame`.
    fn render_video_with_device_frame(
        &mut self,
        canvas: &mut Canvas,
        video: PixmapRef<'_>,
        layout: &wallpaper::Layout,
        transform: Transform,
        device: device_frame::Layout,
    ) {
        canvas.save();
        if !transform.is_identity() {
            canvas.translate(layout.video_x as f32, layout.video_y as f32);
            canvas.scale(transform.scale as f32, transform.scale as f32);
            canvas.translate(
                (transform.translate_x / transform.scale) as f32,
                (transform.translate_y / transform.scale) as f32,
            );
            self.draw_screen(canvas, video, device.screen_x, device.screen_y, device);
            self.device_frame
                .render(canvas, device, 0.0, 0.0, layout.shadow);
        } else {
            self.draw_screen(
                canvas,
                video,
                layout.video_x + device.screen_x,
                layout.video_y + device.screen_y,
                device,
            );
            self.device_frame.render(
                canvas,
                device,
                layout.video_x,
                layout.video_y,
                layout.shadow,
            );
        }
        canvas.restore();
    }

    fn draw_screen(
        &self,
        canvas: &mut Canvas,
        video: PixmapRef<'_>,
        x: f64,
        y: f64,
        device: device_frame::Layout,
    ) {
        canvas.save();
        if let Some(path) = rounded_rect_path(
            x as f32,
            y as f32,
            self.config.video_width as f32,
            self.config.video_height as f32,
            device.screen_corner_radius as f32,
        ) {
            canvas.clip_path(&path, FillRule::Winding);
        }
        canvas.draw_pixmap(
            video,
            x as f32,
            y as f32,
            self.config.video_width as f32,
            self.config.video_height as f32,
        );
        canvas.restore();
    }

    /// `renderCursorOverlay`.
    fn render_cursor(
        &self,
        canvas: &mut Canvas,
        timeline_time: f64,
        layout: &wallpaper::Layout,
        transform: Transform,
    ) {
        let Some(cursor_data) = self
            .config
            .cursor_data
            .as_ref()
            .filter(|data| !data.is_empty())
        else {
            return;
        };
        let style: &CursorStyle = &self.config.state.cursor_style;
        if !style.enabled {
            return;
        }

        canvas.save();
        if !transform.is_identity() {
            canvas.translate(layout.video_x as f32, layout.video_y as f32);
            canvas.scale(transform.scale as f32, transform.scale as f32);
            canvas.translate(
                (transform.translate_x / transform.scale) as f32,
                (transform.translate_y / transform.scale) as f32,
            );
            if layout.video_clip_radius > 0.0 {
                if let Some(path) = rounded_rect_path(
                    0.0,
                    0.0,
                    self.config.video_width as f32,
                    self.config.video_height as f32,
                    layout.video_clip_radius as f32,
                ) {
                    canvas.clip_path(&path, FillRule::Winding);
                }
            }
            cursor::render(
                canvas,
                timeline_time,
                &cursor::RenderConfig {
                    cursor_data,
                    cursor_style: style,
                    segments: &self.video_segments,
                    video_width: self.config.video_width,
                    video_height: self.config.video_height,
                    offset_x: 0.0,
                    offset_y: 0.0,
                },
            );
        } else {
            if layout.video_clip_radius > 0.0 {
                if let Some(path) = rounded_rect_path(
                    layout.video_x as f32,
                    layout.video_y as f32,
                    self.config.video_width as f32,
                    self.config.video_height as f32,
                    layout.video_clip_radius as f32,
                ) {
                    canvas.clip_path(&path, FillRule::Winding);
                }
            }
            cursor::render(
                canvas,
                timeline_time,
                &cursor::RenderConfig {
                    cursor_data,
                    cursor_style: style,
                    segments: &self.video_segments,
                    video_width: self.config.video_width,
                    video_height: self.config.video_height,
                    offset_x: layout.video_x,
                    offset_y: layout.video_y,
                },
            );
        }
        canvas.restore();
    }

    /// `renderCameraOverlay`.
    fn render_camera(
        &mut self,
        canvas: &mut Canvas,
        timeline_time: f64,
        source: PixmapRef<'_>,
        transform: Transform,
    ) {
        let style = &self.config.state.camera_style;
        if !style.visible {
            return;
        }
        let (width, height) = self.dimensions();
        let ranges = Some(self.config.state.camera_segments.as_slice());
        camera::render(
            canvas,
            timeline_time,
            source,
            &camera::RenderConfig {
                camera_style: style,
                camera_visible_ranges: ranges,
                cursor_data: self.config.cursor_data.as_ref(),
                segments: &self.video_segments,
                video_width: width as f64,
                video_height: height as f64,
                offset_x: 0.0,
                offset_y: 0.0,
                zoom: Some(camera::ZoomInfo {
                    scale: transform.scale,
                    viewport: transform.viewport,
                }),
            },
            &mut self.camera_shadows,
        );
    }

    /// `getActiveSubtitleBounds` — only a bottom-anchored caption box pushes the
    /// keyboard pills up.
    fn active_subtitle_bounds(&self) -> Option<subtitle::Bounds> {
        let data = self.config.subtitle_data.as_ref()?;
        if data.segments.is_empty() {
            return None;
        }
        let style = &self.config.state.subtitle_style;
        if !style.visible || style.position != "bottom" {
            return None;
        }
        let (_, height) = self.dimensions();
        Some(subtitle::bounds(style, height as f64))
    }

    fn render_subtitle(&self, canvas: &mut Canvas, timeline_time: f64) {
        let Some(data) = self
            .config
            .subtitle_data
            .as_ref()
            .filter(|data| !data.segments.is_empty())
        else {
            return;
        };
        let style = &self.config.state.subtitle_style;
        if !style.visible {
            return;
        }
        let (width, height) = self.dimensions();
        subtitle::render(
            canvas,
            timeline_time,
            &subtitle::RenderConfig {
                subtitle_data: data,
                subtitle_style: style,
                segments: &self.video_segments,
                video_width: width as f64,
                video_height: height as f64,
            },
        );
    }

    fn render_keyboard(
        &self,
        canvas: &mut Canvas,
        timeline_time: f64,
        subtitle_bounds: Option<subtitle::Bounds>,
    ) {
        let Some(data) = self
            .config
            .keyboard_data
            .as_ref()
            .filter(|data| !data.events.is_empty())
        else {
            return;
        };
        let style = &self.config.state.keyboard_style;
        if !style.visible {
            return;
        }
        let (width, height) = self.dimensions();
        keyboard::render(
            canvas,
            timeline_time,
            &keyboard::RenderConfig {
                keyboard_data: data,
                keyboard_style: style,
                segments: &self.video_segments,
                video_width: width as f64,
                video_height: height as f64,
                subtitle_bounds,
            },
        );
    }

    fn render_drawings(&self, canvas: &mut Canvas, timeline_time: f64) {
        if self.config.state.drawing_segments.is_empty() {
            return;
        }
        let (width, height) = self.dimensions();
        drawing::render(
            canvas,
            &self.config.state.drawing_segments,
            timeline_time,
            width as f64,
            height as f64,
            false,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::video_editor::model::Segment;
    use crate::windows::video_editor::styles::VideoWallpaperSettings;

    fn state() -> VideoEditorState {
        VideoEditorState {
            segments: vec![Segment {
                id: "a".into(),
                original_start: 0.0,
                original_end: 4.0,
                trim_min_start: 0.0,
                trim_max_end: 4.0,
                speed: None,
            }],
            source_duration: Some(4.0),
            ..VideoEditorState::default()
        }
    }

    fn source(width: u32, height: u32, color: Color) -> Pixmap {
        let mut pixmap = Pixmap::new(width, height).expect("pixmap");
        pixmap.fill(color);
        pixmap
    }

    #[test]
    fn without_a_wallpaper_the_composition_is_the_source_size() {
        let engine = Engine::new(Config::new(1920.0, 1080.0, state()));
        assert_eq!(engine.dimensions(), (1920, 1080));
    }

    #[test]
    fn padding_and_a_ratio_grow_the_composition() {
        let mut config = Config::new(1000.0, 1000.0, state());
        config.state.wallpaper = VideoWallpaperSettings {
            enabled: true,
            padding: 50.0,
            aspect_ratio: Some(serde_json::json!({ "width": 16, "height": 9 })),
            ..VideoWallpaperSettings::default()
        };
        let engine = Engine::new(config);
        assert_eq!(engine.dimensions(), (1956, 1100));
    }

    #[test]
    fn the_device_frame_adds_its_bezel_to_the_composition() {
        let mut config = Config::new(1170.0, 2532.0, state());
        config.state.wallpaper = VideoWallpaperSettings {
            enabled: true,
            device_frame: true,
            ..VideoWallpaperSettings::default()
        };
        let engine = Engine::new(config);
        assert_eq!(engine.dimensions(), (1220, 2582));
    }

    #[test]
    fn a_frame_is_composited_at_the_padded_offset() {
        let mut config = Config::new(40.0, 40.0, state());
        config.state.wallpaper = VideoWallpaperSettings {
            enabled: true,
            padding: 10.0,
            gradient: Some(serde_json::json!({
                "id": "slate",
                "colors": ["#111111", "#222222"],
                "angle": 0
            })),
            ..VideoWallpaperSettings::default()
        };
        let mut engine = Engine::new(config);
        let video = source(40, 40, Color::from_rgba8(255, 0, 0, 255));
        let composed = engine
            .render_frame(
                0.0,
                Frames {
                    video: Some(video.as_ref()),
                    camera: None,
                },
            )
            .expect("frame");

        assert_eq!((composed.width(), composed.height()), (60, 60));
        let pixel = |x: u32, y: u32| {
            let index = ((y * composed.width() + x) * 4) as usize;
            let data = composed.data();
            [
                data[index],
                data[index + 1],
                data[index + 2],
                data[index + 3],
            ]
        };
        assert_eq!(pixel(30, 30), [255, 0, 0, 255]);
        // The padding shows the gradient, not the video.
        assert!(pixel(2, 2)[0] < 255);
        assert_eq!(pixel(2, 2)[3], 255);
    }

    #[test]
    fn scaled_frames_keep_the_composition_aspect_ratio() {
        let mut engine = Engine::new(Config::new(1920.0, 1080.0, state()));
        let video = source(1920, 1080, Color::from_rgba8(255, 0, 0, 255));
        let composed = engine
            .render_frame_scaled(
                0.0,
                Frames {
                    video: Some(video.as_ref()),
                    camera: None,
                },
                640,
                360,
            )
            .expect("frame");
        assert_eq!((composed.width(), composed.height()), (640, 360));
    }

    #[test]
    fn fitted_preview_uses_the_same_dimensions_as_export_after_rounding() {
        for (width, height, maximum, expected) in [
            (31, 19, 12, (12, 7)),
            (19, 31, 12, (7, 12)),
            (343, 201, 172, (172, 101)),
        ] {
            let mut engine = Engine::new(Config::new(width as f64, height as f64, state()));
            let mut video = source(width, height, Color::from_rgba8(255, 32, 0, 255));
            for (index, pixel) in video
                .data_mut()
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                let row = index / width as usize;
                let column = index % width as usize;
                pixel[0] = (row * 13 % 256) as u8;
                pixel[1] = (column * 7 % 256) as u8;
            }
            let frames = Frames {
                video: Some(video.as_ref()),
                camera: None,
            };
            let preview = engine
                .render_frame_scaled(0.0, frames, maximum, maximum)
                .unwrap();
            assert_eq!((preview.width(), preview.height()), expected);
            let export = engine
                .render_frame_at(0.0, frames, expected.0, expected.1)
                .unwrap();
            assert_eq!(preview.data(), export.data(), "{width}x{height}");
        }
    }

    include!("redaction_crop_tests.rs");
    include!("redaction_layer_tests.rs");
    include!("redaction_matrix_tests.rs");
    include!("redaction_timing_tests.rs");

    fn camera_engine(
        camera_segments: Vec<crate::windows::video_editor::model::CameraSegment>,
    ) -> Engine {
        let mut config = Config::new(40.0, 40.0, state());
        config.state.camera_style.visible = true;
        config.state.camera_style.shadow = 0.0;
        config.state.camera_segments = camera_segments;
        Engine::new(config)
    }

    fn has_camera_pixels(engine: &mut Engine) -> bool {
        let video = source(40, 40, Color::from_rgba8(0, 0, 0, 255));
        let camera = source(40, 40, Color::from_rgba8(0, 255, 0, 255));
        let composed = engine
            .render_frame(
                1.0,
                Frames {
                    video: Some(video.as_ref()),
                    camera: Some(camera.as_ref()),
                },
            )
            .expect("frame");
        composed
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[1] > 128 && pixel[0] < 128)
    }

    fn camera_segment(start: f64, end: f64) -> crate::windows::video_editor::model::CameraSegment {
        crate::windows::video_editor::model::CameraSegment {
            id: format!("{start}-{end}"),
            start_time: start,
            end_time: end,
        }
    }

    #[test]
    fn deleting_every_camera_clip_hides_the_bubble() {
        assert!(!has_camera_pixels(&mut camera_engine(Vec::new())));
    }

    #[test]
    fn a_camera_clip_shows_the_bubble_only_inside_its_range() {
        assert!(has_camera_pixels(&mut camera_engine(vec![camera_segment(
            0.0, 2.0
        )])));
        assert!(!has_camera_pixels(&mut camera_engine(vec![
            camera_segment(2.0, 4.0)
        ])));
        assert!(has_camera_pixels(&mut camera_engine(vec![
            camera_segment(0.0, 0.5),
            camera_segment(0.9, 4.0),
        ])));
    }

    #[test]
    fn composing_at_a_target_size_scales_both_ways() {
        let mut engine = Engine::new(Config::new(1920.0, 1080.0, state()));
        let video = source(1920, 1080, Color::from_rgba8(255, 0, 0, 255));
        let frames = || Frames {
            video: Some(video.as_ref()),
            camera: None,
        };

        let down = engine
            .render_frame_at(0.0, frames(), 1280, 720)
            .expect("downscaled frame");
        assert_eq!((down.width(), down.height()), (1280, 720));

        let up = engine
            .render_frame_at(0.0, frames(), 3840, 2160)
            .expect("upscaled frame");
        assert_eq!((up.width(), up.height()), (3840, 2160));

        let same = engine
            .render_frame_at(0.0, frames(), 1920, 1080)
            .expect("unscaled frame");
        assert_eq!((same.width(), same.height()), (1920, 1080));
    }

    #[test]
    fn the_first_frame_still_holds_for_one_frame() {
        let mut config = Config::new(40.0, 40.0, state());
        config.state.first_frame.enabled = true;
        config.state.first_frame.image_data = Some("data:,".into());
        config.fps = 25.0;
        let engine = Engine::new(config);
        assert_eq!(engine.first_frame_duration(), 0.04);
        assert_eq!(engine.total_duration(), 4.04);
    }

    #[test]
    fn a_disabled_first_frame_adds_no_duration() {
        let engine = Engine::new(Config::new(40.0, 40.0, state()));
        assert_eq!(engine.first_frame_duration(), 0.0);
        assert_eq!(engine.total_duration(), 4.0);
    }

    #[test]
    fn changing_frame_rate_updates_the_first_frame_duration() {
        let mut state = state();
        state.first_frame.enabled = true;
        state.first_frame.image_data = Some("data:,".into());
        let mut engine = Engine::new(Config::new(40.0, 40.0, state));
        engine.set_frame_rate(24.0);
        assert_eq!(engine.first_frame_duration(), 1.0 / 24.0);
    }

    #[test]
    fn replacing_the_state_reslices_the_timeline() {
        let mut engine = Engine::new(Config::new(40.0, 40.0, state()));
        assert_eq!(engine.total_duration(), 4.0);

        let mut next = state();
        next.segments[0].speed = Some(2.0);
        engine.set_state(next);
        assert_eq!(engine.total_duration(), 2.0);
    }

    #[test]
    fn a_scaled_render_keeps_the_full_frame_layout() {
        let mut state = state();
        state.wallpaper.enabled = true;
        state.wallpaper.padding = 100.0;
        let mut engine = Engine::new(Config::new(400.0, 300.0, state));
        let mut video = Pixmap::new(400, 300).unwrap();
        let colors = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ];
        for (index, pixel) in video
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let x = index % 400;
            let y = index / 400;
            let quadrant = (x >= 200) as usize + (y >= 150) as usize * 2;
            *pixel = colors[quadrant];
        }
        let frames = Frames {
            video: Some(video.as_ref()),
            camera: None,
        };
        let scaled = engine.render_frame_scaled(0.0, frames, 300, 250).unwrap();
        assert_eq!((scaled.width(), scaled.height()), (300, 250));
        let sample = |x: u32, y: u32| {
            let offset = ((y * 300 + x) * 4) as usize;
            let data = scaled.data();
            [data[offset], data[offset + 1], data[offset + 2]]
        };
        for (x, y, expected) in [
            (100, 87, colors[0]),
            (200, 87, colors[1]),
            (100, 162, colors[2]),
            (200, 162, colors[3]),
        ] {
            let actual = sample(x, y);
            assert!(
                actual
                    .iter()
                    .zip(expected.iter())
                    .all(|(a, b)| (*a as i32 - *b as i32).abs() < 60),
                "scaled pixel at {x},{y} was {actual:?}, expected {expected:?}"
            );
        }
    }

    #[test]
    fn zoomed_device_frame_stays_aligned_with_the_screen() {
        let mut state = state();
        state.wallpaper.enabled = true;
        state.wallpaper.device_frame = true;
        state.wallpaper.padding = 200.0;
        state.wallpaper.shadow = 0.0;
        state.wallpaper.gradient = Some(serde_json::json!({
            "id": "white",
            "colors": ["#FFFFFF", "#FFFFFF"],
            "angle": 0.0
        }));
        state.zoom_segments = vec![crate::windows::video_editor::model::ZoomSegment {
            id: "zoom-1".into(),
            start_time: 0.0,
            end_time: 4.0,
            zoom_level: 1.2,
            transition_in_duration: Some(0.0),
            transition_out_duration: Some(0.0),
            target_mode: Some("manual".into()),
            focus_point: Some(crate::windows::video_editor::model::FocusPoint { x: 0.5, y: 0.5 }),
        }];

        let mut engine = Engine::new(Config::new(200.0, 400.0, state));
        let mut video = Pixmap::new(200, 400).unwrap();
        for pixel in video.data_mut().as_chunks_mut::<4>().0 {
            *pixel = [0, 255, 0, 255];
        }
        let frames = Frames {
            video: Some(video.as_ref()),
            camera: None,
        };
        let rendered = engine.render_frame(2.0, frames).unwrap();
        let pixel = |x: u32, y: u32| {
            let offset = ((y * rendered.width() + x) * 4) as usize;
            let data = rendered.data();
            [data[offset], data[offset + 1], data[offset + 2]]
        };

        let origin_top_bezel = pixel(100, 2);
        assert!(
            origin_top_bezel.iter().all(|&channel| channel > 240),
            "top-left origin must remain white wallpaper rather than an unzoomed bezel, got {origin_top_bezel:?}"
        );

        let mid_y = rendered.height() / 2;
        let center_x = rendered.width() / 2;
        let center = pixel(center_x, mid_y);
        assert!(
            center[1] > 200 && center[0] < 30 && center[2] < 30,
            "zoomed screen center should remain green, got {center:?}"
        );

        let unzoomed_bezel_slot = pixel(202, mid_y);
        assert!(
            unzoomed_bezel_slot[1] > 200
                && unzoomed_bezel_slot[0] < 30
                && unzoomed_bezel_slot[2] < 30,
            "unzoomed bezel x=202 should lie inside the zoomed green screen, got {unzoomed_bezel_slot:?}"
        );

        let outside_zoomed_bezel = pixel(170, mid_y);
        assert!(
            outside_zoomed_bezel.iter().all(|&channel| channel > 240),
            "margin left of zoomed bezel must stay white wallpaper, got {outside_zoomed_bezel:?}"
        );

        let zoomed_bezel = pixel(181, mid_y);
        assert!(
            zoomed_bezel.iter().all(|&channel| channel < 60),
            "zoomed device bezel should appear at the transformed outer edge x=181, got {zoomed_bezel:?}"
        );
    }

    #[test]
    fn wallpaper_cache_reuses_and_invalidates_with_pixel_exact_parity() {
        let mut initial = state();
        initial.wallpaper = VideoWallpaperSettings {
            enabled: true,
            padding: 12.0,
            gradient: Some(serde_json::json!({
                "id": "ocean",
                "colors": ["#0ea5e9", "#2563eb"],
                "angle": 135
            })),
            ..VideoWallpaperSettings::default()
        };
        let mut engine = Engine::new(Config::new(40.0, 30.0, initial.clone()));
        let video = source(40, 30, Color::from_rgba8(200, 40, 20, 255));
        let frames = Frames {
            video: Some(video.as_ref()),
            camera: None,
        };

        assert!(engine.wallpaper_cache.is_none());
        let first = engine.render_frame(0.0, frames).expect("first frame");
        assert!(engine.wallpaper_cache.is_some());
        let second = engine.render_frame(0.5, frames).expect("second frame");
        assert_eq!(first.data(), second.data());

        let mut non_wallpaper_change = initial.clone();
        non_wallpaper_change.segments[0].speed = Some(2.0);
        engine.set_state(non_wallpaper_change);
        assert!(engine.wallpaper_cache.is_some());

        let scaled_a = engine
            .render_frame_at(0.0, frames, 32, 27)
            .expect("scaled a");
        let scaled_b = engine
            .render_frame_at(0.5, frames, 32, 27)
            .expect("scaled b");
        let mut fresh = Engine::new(Config::new(40.0, 30.0, initial.clone()));
        let expected_scaled = fresh
            .render_frame_at(0.0, frames, 32, 27)
            .expect("fresh scaled");
        assert_eq!(scaled_a.data(), expected_scaled.data());
        assert_eq!(scaled_b.data(), expected_scaled.data());

        let mut changed_wallpaper = initial;
        changed_wallpaper.wallpaper.gradient = Some(serde_json::json!({
            "id": "amber",
            "colors": ["#f59e0b", "#ef4444"],
            "angle": 45
        }));
        engine.set_state(changed_wallpaper.clone());
        assert!(engine.wallpaper_cache.is_none());
        let updated = engine.render_frame(0.0, frames).expect("updated");
        assert_ne!(updated.data(), first.data());
        let mut fresh_updated = Engine::new(Config::new(40.0, 30.0, changed_wallpaper));
        assert_eq!(
            updated.data(),
            fresh_updated.render_frame(0.0, frames).unwrap().data()
        );

        let bg = source(16, 16, Color::from_rgba8(10, 220, 30, 255));
        engine.set_background_image(Some(bg));
        assert!(engine.wallpaper_cache.is_none());
    }

    fn pixel_rgb(pixmap: &Pixmap, x: u32, y: u32) -> [u8; 3] {
        let index = ((y * pixmap.width() + x) * 4) as usize;
        let data = pixmap.data();
        [data[index], data[index + 1], data[index + 2]]
    }

    #[test]
    fn camera_layout_modes_render_pip_split_camera_focus_and_screen_only() {
        let video = source(200, 100, Color::from_rgba8(220, 30, 30, 255));
        let camera = source(100, 100, Color::from_rgba8(30, 220, 40, 255));
        let frames = Frames {
            video: Some(video.as_ref()),
            camera: Some(camera.as_ref()),
        };

        let make_engine = |mode: &str| {
            let mut config = Config::new(200.0, 100.0, state());
            config.state.camera_style.visible = true;
            config.state.camera_style.shadow = 0.0;
            config.state.camera_style.layout_mode = mode.into();
            config.state.camera_segments = vec![camera_segment(0.0, 4.0)];
            Engine::new(config)
        };

        let pip = make_engine("pip").render_frame(1.0, frames).expect("pip");
        let top_left = pixel_rgb(&pip, 20, 20);
        let bottom_right = pixel_rgb(&pip, 180, 80);
        assert!(
            top_left[0] > 180 && top_left[1] < 80,
            "pip screen {top_left:?}"
        );
        assert!(
            bottom_right[1] > 180 && bottom_right[0] < 80,
            "pip camera {bottom_right:?}"
        );

        let mut split_engine = make_engine("split");
        let split = split_engine.render_frame(1.0, frames).expect("split");
        let split_left = pixel_rgb(&split, 60, 50);
        let split_right = pixel_rgb(&split, 165, 50);
        assert!(
            split_left[0] > 180 && split_left[1] < 80,
            "split left screen {split_left:?}"
        );
        assert!(
            split_right[1] > 180 && split_right[0] < 80,
            "split right camera {split_right:?}"
        );
        let split_preview = split_engine
            .render_frame_scaled(1.0, frames, 100, 50)
            .expect("split preview");
        let split_export = split_engine
            .render_frame_at(1.0, frames, 100, 50)
            .expect("split export");
        assert_eq!(split_preview.data(), split_export.data());

        let mut focus_engine = make_engine("camera-focus");
        let focus = focus_engine
            .render_frame(1.0, frames)
            .expect("camera-focus");
        let focus_stage = pixel_rgb(&focus, 60, 50);
        let focus_inset = pixel_rgb(&focus, 170, 78);
        assert!(
            focus_stage[1] > 180 && focus_stage[0] < 80,
            "camera-focus main camera {focus_stage:?}"
        );
        assert!(
            focus_inset[0] > 180 && focus_inset[1] < 80,
            "camera-focus screen inset {focus_inset:?}"
        );
        let focus_preview = focus_engine
            .render_frame_scaled(1.0, frames, 100, 50)
            .expect("focus preview");
        let focus_export = focus_engine
            .render_frame_at(1.0, frames, 100, 50)
            .expect("focus export");
        assert_eq!(focus_preview.data(), focus_export.data());

        let mut screen_only_engine = make_engine("screen-only");
        assert!(!screen_only_engine.camera_visible_at(1.0));
        let screen_only = screen_only_engine
            .render_frame(1.0, frames)
            .expect("screen-only");
        assert!(screen_only
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[0] > 180 && pixel[1] < 80));
    }

    #[test]
    fn split_and_camera_focus_fall_back_to_full_screen_when_camera_is_absent() {
        let video = source(200, 100, Color::from_rgba8(220, 30, 30, 255));
        let camera = source(100, 100, Color::from_rgba8(30, 220, 40, 255));

        let mut baseline_config = Config::new(200.0, 100.0, state());
        baseline_config.state.camera_style.visible = false;
        let baseline = Engine::new(baseline_config)
            .render_frame(
                1.0,
                Frames {
                    video: Some(video.as_ref()),
                    camera: None,
                },
            )
            .expect("baseline");

        for mode in ["split", "camera-focus"] {
            let mut config = Config::new(200.0, 100.0, state());
            config.state.camera_style.visible = true;
            config.state.camera_style.shadow = 0.0;
            config.state.camera_style.layout_mode = mode.into();
            config.state.camera_segments = vec![camera_segment(2.0, 4.0)];
            let mut engine = Engine::new(config);

            let no_track = engine
                .render_frame(
                    2.5,
                    Frames {
                        video: Some(video.as_ref()),
                        camera: None,
                    },
                )
                .expect("no camera track fallback");
            assert_eq!(
                no_track.data(),
                baseline.data(),
                "{mode} without camera track"
            );

            let outside_segment = engine
                .render_frame(
                    1.0,
                    Frames {
                        video: Some(video.as_ref()),
                        camera: Some(camera.as_ref()),
                    },
                )
                .expect("outside camera segment fallback");
            assert_eq!(
                outside_segment.data(),
                baseline.data(),
                "{mode} outside camera_segments"
            );
        }
    }

    #[test]
    fn composition_scratch_reuses_pixmap_storage_without_stale_pixels() {
        let mut scratch = CompositionScratch::default();
        let mut first = scratch.take_pixmap(64, 32).expect("first pixmap");
        first.fill(Color::from_rgba8(255, 128, 64, 255));
        let original_ptr = first.data().as_ptr();

        scratch.recycle_pixmap(first);
        let reused = scratch.take_pixmap(64, 32).expect("reused pixmap");
        assert_eq!(reused.data().as_ptr(), original_ptr);
        assert!(reused.data().iter().all(|&byte| byte == 0));

        scratch.recycle_pixmap(reused);
        let smaller = scratch.take_pixmap(32, 16).expect("smaller pixmap");
        assert_eq!(smaller.data().as_ptr(), original_ptr);
        assert_eq!((smaller.width(), smaller.height()), (32, 16));
        assert!(smaller.data().iter().all(|&byte| byte == 0));

        let mut engine = Engine::new(Config::new(80.0, 60.0, state()));
        let video = source(80, 60, Color::from_rgba8(40, 120, 200, 255));
        let frames = Frames {
            video: Some(video.as_ref()),
            camera: None,
        };
        let frame_a = engine.render_frame(0.0, frames).expect("frame a");
        let expected = frame_a.data().to_vec();
        recycle_scratch_pixmap(frame_a);
        let frame_b = engine.render_frame(0.5, frames).expect("frame b");
        assert_eq!(frame_b.data(), expected.as_slice());
        recycle_scratch_pixmap(frame_b);
    }

    #[test]
    fn forked_workers_share_cached_shadows_and_device_frame_for_1080p_video() {
        let mut editor_state = state();
        editor_state.wallpaper.enabled = true;
        editor_state.wallpaper.padding = 40.0;
        editor_state.wallpaper.corners = 18.0;
        editor_state.wallpaper.shadow = 45.0;

        let mut engine = Engine::new(Config::new(1920.0, 1080.0, editor_state));
        let video = source(1920, 1080, Color::from_rgba8(64, 128, 220, 255));
        let frames = Frames {
            video: Some(video.as_ref()),
            camera: None,
        };
        let first = engine.render_frame(0.0, frames).expect("first 1080p frame");
        assert_eq!(engine.video_shadows.nine_slice_entries(), 1);
        assert_eq!(engine.video_shadows.full_entries(), 0);

        let mut worker = engine.fork_for_worker();
        assert!(engine.video_shadows.shares_entries(&worker.video_shadows));
        assert!(engine.camera_shadows.shares_entries(&worker.camera_shadows));
        assert!(engine.device_frame.shares_body(&worker.device_frame));

        let second = worker
            .render_frame(0.0, frames)
            .expect("worker 1080p frame");
        assert_eq!(first.data(), second.data());
        assert_eq!(worker.video_shadows.nine_slice_entries(), 1);
        assert_eq!(worker.video_shadows.full_entries(), 0);
        assert!(engine.video_shadows.shares_entries(&worker.video_shadows));
        recycle_scratch_pixmap(first);
        recycle_scratch_pixmap(second);
    }

    #[test]
    fn preview_and_export_shadow_frames_match_for_1080p_rounded_rect() {
        let mut editor_state = state();
        editor_state.wallpaper.enabled = true;
        editor_state.wallpaper.padding = 40.0;
        editor_state.wallpaper.corners = 20.0;
        editor_state.wallpaper.shadow = 40.0;

        let mut engine = Engine::new(Config::new(1920.0, 1080.0, editor_state));
        let (full_w, full_h) = engine.dimensions();
        let video = source(1920, 1080, Color::from_rgba8(24, 160, 112, 255));
        let frames = Frames {
            video: Some(video.as_ref()),
            camera: None,
        };
        let exported = engine
            .render_frame_at(0.0, frames, full_w, full_h)
            .expect("export");
        let preview = engine.render_frame(0.0, frames).expect("preview");
        assert_eq!(exported.data(), preview.data());
        assert_eq!(engine.video_shadows.nine_slice_entries(), 1);
        recycle_scratch_pixmap(exported);
        recycle_scratch_pixmap(preview);
    }

    #[test]
    fn reclaim_scratch_drops_worker_recycled_pixmaps() {
        std::thread::spawn(|| {
            let pixmap = take_scratch_pixmap(64, 64).expect("scratch pixmap");
            recycle_scratch_pixmap(pixmap);
        })
        .join()
        .unwrap();
        assert!(!PIXMAP_SCRATCH.lock().buffers.is_empty());
        reclaim_scratch();
        assert!(PIXMAP_SCRATCH.lock().buffers.is_empty());
    }
}
