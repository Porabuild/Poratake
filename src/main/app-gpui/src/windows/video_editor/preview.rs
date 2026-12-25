//! The video editor's preview pipeline: decode the source frame for a
//! timeline position, composite it with the same engine the export uses, and
//! hand the result to GPUI as an image.

use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use herogpui::gpui::BackgroundExecutor;
use parking_lot::Mutex;
use tiny_skia::Pixmap;

use crate::video::composition::segments::{self, VideoSegment};
use crate::video::composition::{Config, Engine, Frames};
use crate::video::decoder::{
    needs_stream_seek, DecodedFrame, DecoderOpening, FrameCancellation, VideoDecoder, VideoInfo,
};
use crate::video::{project, sidecars};
use crate::windows::video_editor::model::VideoEditorState;

const MIN_PREVIEW_DECODE_WIDTH: u32 = 1280;
const MIN_PREVIEW_DECODE_HEIGHT: u32 = 720;
const INITIAL_PREVIEW_DECODE_SIZE: (u32, u32) = (1920, 1080);

pub(super) fn needs_native_decode(state: &VideoEditorState) -> bool {
    state.drawing_segments.iter().any(|segment| {
        segment.annotations.iter().any(|annotation| {
            matches!(
                annotation,
                crate::editor::annotations::Annotation::Redact { .. }
            )
        })
    })
}

fn max_zoom_scale(state: &VideoEditorState) -> f64 {
    state
        .zoom_segments
        .iter()
        .map(|segment| segment.zoom_level)
        .filter(|scale| scale.is_finite() && *scale > 1.0)
        .fold(1.0_f64, f64::max)
}

fn zoomed_decode_ceiling(state: &VideoEditorState, viewport: (u32, u32)) -> (u32, u32) {
    let zoom = max_zoom_scale(state);
    (
        ((f64::from(viewport.0) * zoom).ceil() as u32).max(MIN_PREVIEW_DECODE_WIDTH),
        ((f64::from(viewport.1) * zoom).ceil() as u32).max(MIN_PREVIEW_DECODE_HEIGHT),
    )
}

pub(super) fn viewport_decode_ceiling(viewport: (u32, u32)) -> (u32, u32) {
    (
        viewport.0.max(MIN_PREVIEW_DECODE_WIDTH),
        viewport.1.max(MIN_PREVIEW_DECODE_HEIGHT),
    )
}

pub(super) fn initial_preview_decode_ceiling(viewport: Option<(u32, u32)>) -> (u32, u32) {
    viewport.map_or(INITIAL_PREVIEW_DECODE_SIZE, viewport_decode_ceiling)
}

/// The decoders and the composition engine for one open project. Everything
/// here is touched only from the background executor, so it lives behind one
/// mutex rather than being split across several.
pub struct Source {
    engine: Engine,
    video: Option<VideoDecoder>,
    camera: Option<VideoDecoder>,
    camera_opening: Option<DecoderOpening>,
    video_segments: Vec<VideoSegment>,
    video_frame: Option<CachedFrame>,
    camera_frame: Option<CachedFrame>,
    camera_warmup: Option<CameraWarmup>,
    camera_decode_active: bool,
    has_decoded_camera: bool,
    preview_max_size: Option<(u32, u32)>,
    applied_max_decode_size: Option<(u32, u32)>,
    applied_decoder_limit: Option<(u32, u32)>,
    output_pool: crate::video::frame_pool::FramePool,
    last_playback_active: bool,
}

struct CameraWarmup {
    time: f64,
    completed: Receiver<()>,
    cancel: smol::channel::Sender<()>,
}

struct CachedFrame {
    time: f64,
    decoded: crate::video::frame_pool::FrameWeak,
    pixmap: Arc<Pixmap>,
}

impl Source {
    /// Opens a project's recording and sidecars. Blocking, so callers run it on
    /// the background executor.
    #[cfg(any(test, all(feature = "parity", any(windows, target_os = "macos"))))]
    pub fn open(path: &Path, state: VideoEditorState) -> Option<Self> {
        Self::open_with_max_size(path, state, None)
    }

    pub fn open_with_max_size(
        path: &Path,
        state: VideoEditorState,
        preview_max_size: Option<(u32, u32)>,
    ) -> Option<Self> {
        let effective_max = (!needs_native_decode(&state))
            .then_some(preview_max_size)
            .flatten()
            .map(|size| zoomed_decode_ceiling(&state, size));
        let video =
            VideoDecoder::open_with_max_size(&project::recording_video_path(path), effective_max);
        let info = video.as_ref().map(VideoDecoder::info).unwrap_or_default();
        if !info.is_valid() {
            return None;
        }

        let camera_path = project::camera_video_path(path);
        let camera_opening = camera_path
            .is_file()
            .then(|| VideoDecoder::begin_open(&camera_path))
            .flatten();

        let preview_fps = crate::video::export::frame_rate(&state).max(1) as f64;
        let mut config = Config::new(info.width as f64, info.height as f64, state);
        config.fps = preview_fps;
        config.cursor_data = sidecars::load_cursor(path);
        config.keyboard_data = sidecars::load_keyboard(path);
        config.subtitle_data = sidecars::load_subtitle(path);
        config.background_image = config
            .state
            .wallpaper
            .background_image
            .as_deref()
            .and_then(crate::render::gradient::load_image);
        config.first_frame_image = config
            .state
            .first_frame
            .image_data
            .as_deref()
            .and_then(crate::render::gradient::load_image);

        let video_segments = segments::to_video_segments(&config.state.segments);
        let engine = Engine::new(config);
        let applied_decoder_limit = screen_decode_size(
            &engine.config().state,
            (info.width, info.height),
            engine.dimensions(),
            preview_max_size,
        );
        if applied_decoder_limit != effective_max {
            if let Some(decoder) = video.as_ref() {
                decoder.set_preview_max_size(applied_decoder_limit);
            }
        }
        Some(Self {
            engine,
            video,
            camera: None,
            camera_opening,
            video_segments,
            video_frame: None,
            camera_frame: None,
            camera_warmup: None,
            camera_decode_active: false,
            has_decoded_camera: false,
            preview_max_size,
            applied_max_decode_size: effective_max,
            applied_decoder_limit,
            output_pool: crate::video::frame_pool::FramePool::new(2),
            last_playback_active: false,
        })
    }

    pub(super) fn set_preview_max_size(&mut self, max_size: Option<(u32, u32)>) {
        self.preview_max_size = max_size;
        self.sync_decoder_max_size();
    }

    fn sync_decoder_max_size(&mut self) {
        let effective = if needs_native_decode(&self.engine.config().state) {
            None
        } else {
            self.preview_max_size
                .map(|size| zoomed_decode_ceiling(&self.engine.config().state, size))
        };
        let max_changed = self.applied_max_decode_size != effective;
        self.applied_max_decode_size = effective;
        let Some(video) = &self.video else {
            if max_changed {
                self.video_frame = None;
            }
            return;
        };
        let info = video.info();
        let next_limit = screen_decode_size(
            &self.engine.config().state,
            (info.width, info.height),
            self.engine.dimensions(),
            self.preview_max_size,
        );
        if self.applied_decoder_limit == next_limit {
            return;
        }
        self.applied_decoder_limit = next_limit;
        self.video_frame = None;
        video.set_preview_max_size(next_limit);
    }

    pub(super) fn set_playback_active(&mut self, active: bool) {
        if self.last_playback_active == active {
            return;
        }
        self.last_playback_active = active;
        if let Some(video) = &self.video {
            video.set_playback_active(active);
        }
        if let Some(camera) = &self.camera {
            camera.set_playback_active(active);
        }
    }

    fn maintain_inactive_camera(&mut self, adjusted: f64, video_time: f64) {
        let state = &self.engine.config().state;
        if state.camera_style.visible
            && state
                .camera_segments
                .iter()
                .any(|segment| segment.end_time > adjusted)
        {
            self.warm_camera(video_time);
        } else {
            self.release_inactive_camera();
        }
    }

    pub fn composition_size(&self) -> (f64, f64) {
        let (width, height) = self.engine.dimensions();
        (width as f64, height as f64)
    }

    pub fn info(&self) -> VideoInfo {
        self.video
            .as_ref()
            .map(VideoDecoder::info)
            .unwrap_or_default()
    }

    pub(super) fn has_camera_decoder(&self) -> bool {
        self.camera.is_some() || self.camera_opening.is_some()
    }

    /// Applies edited state to the engine so the next composed frame reflects
    /// it. Backgrounds are reloaded only when their source changed.
    pub fn set_state(&mut self, state: VideoEditorState) {
        let previous_background = self
            .engine
            .config()
            .state
            .wallpaper
            .background_image
            .clone();
        let previous_first_frame = self.engine.config().state.first_frame.image_data.clone();
        let next_background = state.wallpaper.background_image.clone();
        let next_first_frame = state.first_frame.image_data.clone();
        let frame_rate = crate::video::export::frame_rate(&state).max(1) as f64;

        if !state.camera_style.visible {
            self.release_inactive_camera();
        }
        self.video_segments = segments::to_video_segments(&state.segments);
        self.engine.set_state(state);
        self.engine.set_frame_rate(frame_rate);
        self.sync_decoder_max_size();

        if previous_background != next_background {
            self.engine.set_background_image(
                next_background
                    .as_deref()
                    .and_then(crate::render::gradient::load_image),
            );
        }
        if previous_first_frame != next_first_frame {
            self.engine.set_first_frame_image(
                next_first_frame
                    .as_deref()
                    .and_then(crate::render::gradient::load_image),
            );
        }
    }

    pub fn set_subtitle_data(&mut self, subtitle_data: Option<sidecars::SubtitleData>) {
        if self.engine.config().subtitle_data == subtitle_data {
            return;
        }
        self.engine.set_subtitle_data(subtitle_data);
    }

    /// Composes the frame at `timeline_time`.
    #[cfg(any(test, all(feature = "parity", any(windows, target_os = "macos"))))]
    pub fn compose(
        &mut self,
        timeline_time: f64,
        max_dimensions: Option<(u32, u32)>,
    ) -> Option<Pixmap> {
        let mut decode_wait = Duration::ZERO;
        self.compose_measured(
            timeline_time,
            max_dimensions,
            max_dimensions,
            &mut decode_wait,
            None,
            None,
        )
    }

    pub(super) fn compose_frame_image_measured(
        &mut self,
        surface_id: gpui::ImageId,
        revision: &std::sync::atomic::AtomicU64,
        timeline_time: f64,
        max_dimensions: Option<(u32, u32)>,
        viewport: Option<(u32, u32)>,
        decode_wait: &mut Duration,
        cancelled: Option<&FrameCancellation>,
        camera_wait: Option<(&FrameCancellation, &BackgroundExecutor)>,
    ) -> Option<Arc<gpui::RenderImage>> {
        if cancelled.is_some_and(FrameCancellation::is_closed) {
            return None;
        }
        let first_frame_duration = self.engine.first_frame_duration();
        if !(first_frame_duration > 0.0 && timeline_time < first_frame_duration)
            && self.engine.can_passthrough_video(timeline_time)
        {
            let adjusted = (timeline_time - first_frame_duration).max(0.0);
            let video_time = segments::map_timeline_to_video_time(adjusted, &self.video_segments)
                .or_else(|| self.video_segments.last().map(|segment| segment.end_time))
                .unwrap_or(adjusted);
            self.maintain_inactive_camera(adjusted, video_time);
            let native_size = self.video.as_ref().map(|decoder| {
                let info = decoder.info();
                (info.width, info.height)
            });
            let decode_size = native_size.and_then(|native_size| {
                screen_decode_size(
                    &self.engine.config().state,
                    native_size,
                    self.engine.dimensions(),
                    viewport,
                )
            });
            let started = Instant::now();
            let decoded = self
                .video
                .as_ref()?
                .frame_at_size(video_time, decode_size, cancelled)?;
            *decode_wait += started.elapsed();
            let target = max_dimensions.and_then(|limit| {
                let resolved = crate::video::decoder::resolve_decode_dimensions(
                    decoded.width,
                    decoded.height,
                    Some(limit),
                );
                (resolved != (decoded.width, decoded.height)).then_some(resolved)
            });
            let direct = match target {
                Some((width, height)) => crate::video::decoder::downscale_bgra_frame(
                    &decoded,
                    width,
                    height,
                    &self.output_pool,
                ),
                None => decoded,
            };
            let byte_len = (direct.width as usize)
                .saturating_mul(direct.height as usize)
                .saturating_mul(4);
            if direct.width > 0 && direct.height > 0 && direct.bgra.len() == byte_len {
                self.video_frame = None;
                let next_rev = revision.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                let size = gpui::size(
                    gpui::DevicePixels(direct.width as i32),
                    gpui::DevicePixels(direct.height as i32),
                );
                return Some(Arc::new(gpui::RenderImage::new_streaming(
                    surface_id,
                    next_rev,
                    size,
                    Arc::new(direct.bgra),
                )));
            }
            return None;
        }
        let pixmap = self.compose_measured(
            timeline_time,
            max_dimensions,
            viewport,
            decode_wait,
            cancelled,
            camera_wait,
        )?;
        let image = self.pixmap_to_streaming_image(surface_id, revision, &pixmap);
        crate::video::composition::recycle_scratch_pixmap(pixmap);
        image
    }

    fn pixmap_to_streaming_image(
        &self,
        surface_id: gpui::ImageId,
        revision: &std::sync::atomic::AtomicU64,
        pixmap: &Pixmap,
    ) -> Option<Arc<gpui::RenderImage>> {
        let width = pixmap.width();
        let height = pixmap.height();
        let byte_len = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        let mut buffer = self.output_pool.take(byte_len);
        crate::video::composition::opaque::bgra_into(pixmap, &mut buffer);
        let shared = self.output_pool.share(buffer);
        let next_rev = revision.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let size = gpui::size(
            gpui::DevicePixels(width as i32),
            gpui::DevicePixels(height as i32),
        );
        Some(Arc::new(gpui::RenderImage::new_streaming(
            surface_id,
            next_rev,
            size,
            Arc::new(shared),
        )))
    }

    pub(super) fn compose_measured(
        &mut self,
        timeline_time: f64,
        max_dimensions: Option<(u32, u32)>,
        viewport: Option<(u32, u32)>,
        decode_wait: &mut Duration,
        cancelled: Option<&FrameCancellation>,
        camera_wait: Option<(&FrameCancellation, &BackgroundExecutor)>,
    ) -> Option<Pixmap> {
        if cancelled.is_some_and(FrameCancellation::is_closed) {
            return None;
        }
        let first_frame_duration = self.engine.first_frame_duration();
        if first_frame_duration > 0. && timeline_time < first_frame_duration {
            return self.render(
                timeline_time,
                max_dimensions,
                Frames {
                    video: None,
                    camera: None,
                },
            );
        }
        let adjusted = (timeline_time - first_frame_duration).max(0.0);
        let video_time = segments::map_timeline_to_video_time(adjusted, &self.video_segments)
            .or_else(|| self.video_segments.last().map(|segment| segment.end_time))
            .unwrap_or(adjusted);

        if let Some(warmup) = self
            .camera_warmup
            .take_if(|warmup| needs_stream_seek(warmup.time, video_time))
        {
            warmup.cancel.close();
        }

        let native_size = self.video.as_ref().map(|decoder| {
            let info = decoder.info();
            (info.width, info.height)
        });
        let decode_size = native_size.and_then(|native_size| {
            screen_decode_size(
                &self.engine.config().state,
                native_size,
                self.engine.dimensions(),
                viewport,
            )
        });
        let expected_size = decode_size.or_else(|| {
            native_size.map(|(width, height)| {
                crate::video::decoder::resolve_decode_dimensions(
                    width,
                    height,
                    self.applied_decoder_limit,
                )
            })
        });
        if let Some(expected_size) = expected_size {
            drop(
                self.video_frame.take_if(|frame| {
                    (frame.pixmap.width(), frame.pixmap.height()) != expected_size
                }),
            );
        }
        let video_needs_decode = self
            .video_frame
            .as_ref()
            .is_none_or(|frame| (frame.time - video_time).abs() >= f64::EPSILON);
        let camera_visible = self.engine.camera_visible_at(timeline_time);
        let camera_needs_decode = camera_visible
            && self
                .camera_frame
                .as_ref()
                .is_none_or(|frame| (frame.time - video_time).abs() >= f64::EPSILON);
        let pending_camera = if camera_needs_decode && camera_wait.is_none() {
            if let Some(camera_decoder) = self.camera.as_ref() {
                camera_decoder.begin_frame_at_size(video_time, None, cancelled)
            } else {
                None
            }
        } else {
            None
        };
        let pending_video = if video_needs_decode {
            self.video
                .as_ref()?
                .begin_frame_at_size(video_time, decode_size, cancelled)
        } else {
            None
        };
        let video = cached_frame(&mut self.video_frame, video_time, decode_wait, || {
            pending_video.and_then(crate::video::decoder::PendingFrame::wait)
        })?;
        let camera = if camera_visible {
            let camera_wait_superseded = camera_wait.map(|(superseded, _)| superseded);
            if let Some(opening) = self.camera_opening.take() {
                let open_started = Instant::now();
                let opened = opening.finish_interruptible(cancelled, camera_wait_superseded);
                *decode_wait += open_started.elapsed();
                match opened {
                    Ok(camera) => self.camera = camera,
                    Err(opening) => {
                        self.camera_opening = Some(opening);
                        return None;
                    }
                }
            }
            self.camera_decode_active = self.camera.is_some();
            let camera = match pending_camera {
                Some(pending) => {
                    cached_frame(&mut self.camera_frame, video_time, decode_wait, || {
                        pending.wait()
                    })
                }
                None => cached_frame(&mut self.camera_frame, video_time, decode_wait, || {
                    decode_frame(self.camera.as_ref(), video_time, cancelled, camera_wait)
                }),
            };
            if camera.is_none()
                && (self.has_decoded_camera
                    || cancelled.is_some_and(FrameCancellation::is_closed)
                    || camera_wait_superseded.is_some_and(FrameCancellation::is_closed))
            {
                return None;
            }
            self.has_decoded_camera |= camera.is_some();
            camera
        } else {
            self.maintain_inactive_camera(adjusted, video_time);
            None
        };

        self.render(
            timeline_time,
            max_dimensions,
            Frames {
                video: Some(video.as_ref().as_ref()),
                camera: camera.as_ref().map(|pixmap| pixmap.as_ref().as_ref()),
            },
        )
    }

    fn warm_camera(&mut self, time: f64) {
        if self
            .camera_warmup
            .as_ref()
            .is_some_and(|pending| matches!(pending.completed.try_recv(), Err(TryRecvError::Empty)))
        {
            return;
        }
        let (cancel, cancelled) = smol::channel::bounded(1);
        let completed = match (&self.camera, &self.camera_opening) {
            (Some(decoder), _) => decoder.request_warmup(time, cancelled),
            (None, Some(opening)) => opening.request_warmup(time, cancelled),
            (None, None) => None,
        };
        self.camera_decode_active |= completed.is_some();
        self.camera_warmup = completed.map(|completed| CameraWarmup {
            time,
            completed,
            cancel,
        });
    }

    fn release_inactive_camera(&mut self) {
        self.camera_frame = None;
        self.park_camera_decoder();
    }

    fn park_camera_decoder(&mut self) {
        if let Some(warmup) = self.camera_warmup.take() {
            warmup.cancel.close();
        }
        if std::mem::take(&mut self.camera_decode_active) {
            match (&self.camera, &self.camera_opening) {
                (Some(decoder), _) => decoder.release_frames(),
                (None, Some(opening)) => opening.release_frames(),
                (None, None) => {}
            }
        }
    }

    pub(super) fn release_buffered_frames(&mut self) {
        self.video_frame = None;
        self.camera_frame = None;
        self.output_pool.clear();
        self.park_decoders();
    }

    pub(super) fn park_decoders(&mut self) {
        if let Some(video) = &self.video {
            video.set_playback_active(false);
            video.release_frames();
        }
        self.last_playback_active = false;
        self.park_camera_decoder();
    }

    fn render(
        &mut self,
        timeline_time: f64,
        max_dimensions: Option<(u32, u32)>,
        frames: Frames<'_>,
    ) -> Option<Pixmap> {
        match max_dimensions {
            Some((width, height)) => {
                self.engine
                    .render_frame_scaled(timeline_time, frames, width, height)
            }
            None => self.engine.render_frame(timeline_time, frames),
        }
    }
}

fn screen_decode_size(
    state: &VideoEditorState,
    native_size: (u32, u32),
    composition: (u32, u32),
    viewport: Option<(u32, u32)>,
) -> Option<(u32, u32)> {
    if needs_native_decode(state) {
        return None;
    }
    let viewport = zoomed_decode_ceiling(state, viewport?);
    crate::video::preview_budget::preview_decode_size(native_size, composition, viewport)
}

fn decode_frame(
    decoder: Option<&VideoDecoder>,
    time: f64,
    cancelled: Option<&FrameCancellation>,
    superseded: Option<(&FrameCancellation, &BackgroundExecutor)>,
) -> Option<DecodedFrame> {
    let decoder = decoder?;
    match superseded {
        Some((superseded, executor)) => {
            smol::block_on(decoder.frame_at_supersedable(time, cancelled, superseded, executor))
        }
        None => decoder.frame_at_interruptible(time, cancelled),
    }
}

fn cached_frame(
    cached: &mut Option<CachedFrame>,
    time: f64,
    decode_wait: &mut Duration,
    decode: impl FnOnce() -> Option<DecodedFrame>,
) -> Option<Arc<Pixmap>> {
    if let Some(frame) = cached
        .as_ref()
        .filter(|frame| (frame.time - time).abs() < f64::EPSILON)
    {
        return Some(frame.pixmap.clone());
    }
    let started = Instant::now();
    let result = (|| {
        #[cfg(all(feature = "parity", target_os = "macos"))]
        let decode_started = std::env::var_os("PORATAKE_NATIVE_SMOKE_VIDEO_PLAYBACK")
            .map(|_| std::time::Instant::now());
        let decoded = decode();
        #[cfg(all(feature = "parity", target_os = "macos"))]
        if let Some(started) = decode_started {
            println!(
                "VIDEO_SMOKE decode {time:.6} {:.3} {}",
                started.elapsed().as_secs_f64() * 1000.,
                decoded.is_some(),
            );
        }

        let frame = decoded?;
        let decoded = frame.bgra.downgrade();
        if let Some(cached) = cached.as_mut().filter(|cached| {
            cached.pixmap.width() == frame.width.max(1)
                && cached.pixmap.height() == frame.height.max(1)
        }) {
            if !cached.decoded.ptr_eq(&decoded) {
                match Arc::get_mut(&mut cached.pixmap) {
                    Some(pixmap) => frame.write_to_pixmap(pixmap)?,
                    None => cached.pixmap = Arc::new(frame.to_pixmap()?),
                }
                cached.decoded = decoded;
            }
            cached.time = time;
            return Some(cached.pixmap.clone());
        }
        let pixmap = Arc::new(frame.to_pixmap()?);
        *cached = Some(CachedFrame {
            time,
            decoded,
            pixmap: pixmap.clone(),
        });
        Some(pixmap)
    })();
    *decode_wait += started.elapsed();
    result
}

/// Converts a composed pixmap into the straight-alpha BGRA image GPUI paints.
pub fn to_render_image(pixmap: &Pixmap) -> Option<Arc<gpui::RenderImage>> {
    to_render_image_with_alpha(pixmap, true)
}

#[cfg(any(test, all(feature = "parity", any(windows, target_os = "macos"))))]
pub fn to_render_image_opaque(pixmap: &Pixmap) -> Option<Arc<gpui::RenderImage>> {
    to_render_image_with_alpha(pixmap, false)
}

fn to_render_image_with_alpha(
    pixmap: &Pixmap,
    preserve_alpha: bool,
) -> Option<Arc<gpui::RenderImage>> {
    if !preserve_alpha {
        let buffer = image::RgbaImage::from_raw(
            pixmap.width(),
            pixmap.height(),
            crate::video::composition::opaque::bgra(pixmap),
        )?;
        return Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
            image::Frame::new(buffer)
        ])));
    }
    let mut buffer = image::RgbaImage::new(pixmap.width(), pixmap.height());
    for (index, pixel) in pixmap.data().as_chunks::<4>().0.iter().enumerate() {
        let alpha = pixel[3];
        let unpremultiply = |value: u8| -> u8 {
            if alpha == 0 {
                0
            } else {
                ((value as u32 * 255 + alpha as u32 / 2) / alpha as u32).min(255) as u8
            }
        };
        let x = index as u32 % pixmap.width();
        let y = index as u32 / pixmap.width();
        // GPUI composites in BGRA.
        buffer.put_pixel(
            x,
            y,
            image::Rgba([
                unpremultiply(pixel[2]),
                unpremultiply(pixel[1]),
                unpremultiply(pixel[0]),
                alpha,
            ]),
        );
    }
    Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
        image::Frame::new(buffer)
    ])))
}

/// A handle the window keeps; the engine and decoders live behind it.
pub type Handle = Arc<Mutex<Source>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decoded_frame_becomes_an_rgba_pixmap() {
        let frame = DecodedFrame {
            width: 1,
            height: 1,
            bgra: vec![10, 20, 30, 255].into(),
        };
        let pixmap = frame.to_pixmap().expect("pixmap");
        assert_eq!(pixmap.data(), &[30, 20, 10, 255]);
    }

    #[test]
    fn decoded_frame_conversion_preserves_all_channels_at_row_boundaries() {
        let (width, height) = (101, 7);
        let bgra: Vec<_> = (0..width * height * 4)
            .map(|index| (index % 251) as u8)
            .collect();
        let rgba = bgra
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|[b, g, r, a]| [*r, *g, *b, *a])
            .collect::<Vec<_>>();
        let frame = DecodedFrame {
            width,
            height,
            bgra: bgra.into(),
        };
        assert_eq!(frame.to_pixmap().unwrap().data(), rgba);
    }

    #[test]
    fn a_mismatched_buffer_is_rejected() {
        let frame = DecodedFrame {
            width: 4,
            height: 4,
            bgra: vec![0; 8].into(),
        };
        assert!(frame.to_pixmap().is_none());
    }

    #[test]
    fn a_composed_pixmap_converts_to_a_bgra_image() {
        let mut pixmap = Pixmap::new(1, 1).expect("pixmap");
        pixmap.fill(tiny_skia::Color::from_rgba8(200, 100, 50, 128));
        let image = to_render_image(&pixmap).expect("image");
        assert_eq!(image.size(0).width.0, 1);
        let pixels = image.as_bytes(0).expect("pixels");
        assert_eq!(pixels[3], 128);

        let opaque = to_render_image_opaque(&pixmap).expect("opaque image");
        let opaque_pixels = opaque.as_bytes(0).expect("opaque pixels");
        assert_eq!(opaque_pixels, &[25, 50, 100, 255]);
    }

    #[test]
    fn opening_a_missing_project_yields_no_source() {
        let missing = crate::util::test_paths::unique_temp("poratake-missing.poratake");
        assert!(Source::open(&missing, VideoEditorState::default()).is_none());
    }

    #[test]
    fn preview_keeps_source_pixels_for_zoom_and_redaction() {
        use crate::editor::annotations::Annotation;
        use crate::windows::video_editor::model::{DrawingSegment, ZoomSegment};

        let native = (3840, 2160);
        let viewport = Some((1200, 800));
        let mut state = VideoEditorState::default();
        assert_eq!(
            screen_decode_size(&state, native, native, viewport),
            Some((1280, 720))
        );

        state.zoom_segments.push(ZoomSegment {
            zoom_level: 2.0,
            ..Default::default()
        });
        assert_eq!(
            screen_decode_size(&state, native, native, viewport),
            Some((2560, 1440))
        );
        state.zoom_segments[0].zoom_level = 4.0;
        assert_eq!(screen_decode_size(&state, native, native, viewport), None);
        state.zoom_segments.clear();

        state.drawing_segments.push(DrawingSegment {
            annotations: vec![Annotation::Redact {
                id: String::new(),
                x: 20.0,
                y: 20.0,
                width: 100.0,
                height: 100.0,
                style: "pixelate".into(),
                intensity: 50.0,
            }],
            ..Default::default()
        });
        assert_eq!(screen_decode_size(&state, native, native, viewport), None);
    }

    #[test]
    fn a_missing_screen_frame_does_not_produce_a_background_only_preview() {
        let mut state = VideoEditorState::default();
        state.first_frame.enabled = true;
        state.first_frame.image_data = Some("data:,".into());

        let mut intro = Pixmap::new(2, 2).unwrap();
        intro.fill(tiny_skia::Color::from_rgba8(10, 20, 30, 255));
        let mut config = Config::new(2., 2., state);
        config.first_frame_image = Some(intro);

        let mut source = Source {
            engine: Engine::new(config),
            video: None,
            camera: None,
            camera_opening: None,
            video_segments: Vec::new(),
            video_frame: None,
            camera_frame: None,
            camera_warmup: None,
            camera_decode_active: false,
            has_decoded_camera: false,
            preview_max_size: None,
            applied_max_decode_size: None,
            applied_decoder_limit: None,
            output_pool: crate::video::frame_pool::FramePool::new(2),
            last_playback_active: false,
        };
        let video_time = 0.5;
        let decoded = DecodedFrame {
            width: 2,
            height: 2,
            bgra: [220, 140, 50, 255].repeat(4).into(),
        };
        let mut decode_wait = Duration::ZERO;
        let before = cached_frame(
            &mut source.video_frame,
            video_time,
            &mut decode_wait,
            || Some(decoded.clone()),
        )
        .unwrap();
        let intro_duration = source.engine.first_frame_duration();
        assert!(intro_duration > 0.);
        let rendered_intro = source.compose(0., None).expect("intro preview");
        assert!(rendered_intro
            .data()
            .as_chunks::<4>()
            .0
            .contains(&[10, 20, 30, 255]));
        assert!(Arc::ptr_eq(
            &before,
            &source.video_frame.as_ref().unwrap().pixmap
        ));

        assert!(source.compose(intro_duration, None).is_none());
        assert!(source
            .compose(intro_duration + 0.25, Some((1, 1)))
            .is_none());

        cached_frame(
            &mut source.video_frame,
            video_time,
            &mut decode_wait,
            || Some(decoded),
        )
        .unwrap();
        let recovered = source
            .compose(intro_duration + video_time, None)
            .expect("screen preview");
        assert!(recovered
            .data()
            .as_chunks::<4>()
            .0
            .contains(&[50, 140, 220, 255]));
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            source.park_decoders();
            let after_park = source.compose(intro_duration + video_time, None).unwrap();
            assert_eq!(after_park.data(), recovered.data());
            source.release_buffered_frames();
            assert!(source.video_frame.is_none());
            assert!(source.compose(intro_duration + video_time, None).is_none());
            assert!(recovered
                .data()
                .as_chunks::<4>()
                .0
                .contains(&[50, 140, 220, 255]));
        }
    }

    #[test]
    fn a_missing_visible_camera_frame_holds_the_last_complete_preview() {
        use crate::windows::video_editor::model::CameraSegment;

        let mut state = VideoEditorState {
            camera_segments: vec![CameraSegment {
                id: "camera".into(),
                start_time: 0.,
                end_time: 1.,
            }],
            ..Default::default()
        };
        state.camera_style.visible = true;
        let mut source = Source {
            engine: Engine::new(Config::new(320., 180., state)),
            video: None,
            camera: None,
            camera_opening: None,
            video_segments: Vec::new(),
            video_frame: None,
            camera_frame: None,
            camera_warmup: None,
            camera_decode_active: false,
            has_decoded_camera: false,
            preview_max_size: None,
            applied_max_decode_size: None,
            applied_decoder_limit: None,
            output_pool: crate::video::frame_pool::FramePool::new(2),
            last_playback_active: false,
        };
        let screen = DecodedFrame {
            width: 320,
            height: 180,
            bgra: [220, 140, 50, 255].repeat(320 * 180).into(),
        };
        let camera = DecodedFrame {
            width: 32,
            height: 32,
            bgra: [12, 34, 240, 255].repeat(32 * 32).into(),
        };
        let has_camera_pixels = |frame: &Pixmap| {
            frame
                .data()
                .as_chunks::<4>()
                .0
                .contains(&[240, 34, 12, 255])
        };

        let mut decode_wait = Duration::ZERO;
        cached_frame(&mut source.video_frame, 0., &mut decode_wait, || {
            Some(screen.clone())
        })
        .unwrap();
        assert!(!has_camera_pixels(&source.compose(0., None).unwrap()));
        cached_frame(&mut source.camera_frame, 0., &mut decode_wait, || {
            Some(camera.clone())
        })
        .unwrap();
        assert!(has_camera_pixels(&source.compose(0., None).unwrap()));

        for time in [0.25, 0.5] {
            cached_frame(&mut source.video_frame, time, &mut decode_wait, || {
                Some(screen.clone())
            })
            .unwrap();
            assert!(source.compose(time, Some((160, 90))).is_none());
        }

        cached_frame(&mut source.video_frame, 0.75, &mut decode_wait, || {
            Some(screen.clone())
        })
        .unwrap();
        cached_frame(&mut source.camera_frame, 0.75, &mut decode_wait, || {
            Some(camera)
        })
        .unwrap();
        assert!(has_camera_pixels(&source.compose(0.75, None).unwrap()));

        cached_frame(&mut source.video_frame, 1.25, &mut decode_wait, || {
            Some(screen)
        })
        .unwrap();
        assert!(!has_camera_pixels(&source.compose(1.25, None).unwrap()));
    }

    #[test]
    fn preview_decode_ceiling_floors_small_viewports_and_respects_native_edits() {
        use crate::windows::video_editor::model::ZoomSegment;

        assert_eq!(viewport_decode_ceiling((640, 400)), (1280, 720));
        assert_eq!(viewport_decode_ceiling((2560, 1440)), (2560, 1440));
        assert_eq!(initial_preview_decode_ceiling(None), (1920, 1080));
        assert_eq!(
            initial_preview_decode_ceiling(Some((1600, 900))),
            (1600, 900)
        );

        let mut source = Source {
            engine: Engine::new(Config::new(3840., 2160., VideoEditorState::default())),
            video: None,
            camera: None,
            camera_opening: None,
            video_segments: Vec::new(),
            video_frame: None,
            camera_frame: None,
            camera_warmup: None,
            camera_decode_active: false,
            has_decoded_camera: false,
            preview_max_size: None,
            applied_max_decode_size: None,
            applied_decoder_limit: None,
            output_pool: crate::video::frame_pool::FramePool::new(2),
            last_playback_active: false,
        };
        source.set_preview_max_size(Some((1600, 900)));
        assert_eq!(source.applied_max_decode_size, Some((1600, 900)));

        let mut zoomed = VideoEditorState::default();
        zoomed.zoom_segments.push(ZoomSegment::default());
        source.set_state(zoomed);
        assert_eq!(source.applied_max_decode_size, Some((1600, 900)));

        let mut redacted = VideoEditorState::default();
        redacted
            .drawing_segments
            .push(crate::windows::video_editor::model::DrawingSegment {
                id: "draw-1".into(),
                start_time: 0.0,
                end_time: 1.0,
                canvas_width: 1920.0,
                canvas_height: 1080.0,
                annotations: vec![crate::editor::annotations::Annotation::Redact {
                    id: "redact-1".into(),
                    x: 10.0,
                    y: 10.0,
                    width: 40.0,
                    height: 40.0,
                    style: "blur".into(),
                    intensity: 5.0,
                }],
            });
        source.set_state(redacted);
        assert_eq!(source.applied_max_decode_size, None);

        source.set_state(VideoEditorState::default());
        assert_eq!(source.applied_max_decode_size, Some((1600, 900)));
    }

    #[test]
    fn unchanged_times_reuse_the_composed_source_frame() {
        let decoded = DecodedFrame {
            width: 1,
            height: 1,
            bgra: vec![10, 20, 30, 255].into(),
        };
        let mut cached = None;
        let mut decode_wait = Duration::ZERO;
        let frame = cached_frame(&mut cached, 2.0, &mut decode_wait, || Some(decoded)).unwrap();
        let reused = cached_frame(&mut cached, 2.0, &mut decode_wait, || {
            panic!("already cached")
        })
        .unwrap();
        assert!(Arc::ptr_eq(&frame, &reused));
    }

    #[test]
    fn nearby_times_reuse_the_same_decoded_frame_without_retaining_its_buffer() {
        let decoded = DecodedFrame {
            width: 1,
            height: 1,
            bgra: vec![10, 20, 30, 255].into(),
        };
        let mut cached = None;
        let mut decode_wait = Duration::ZERO;
        let first =
            cached_frame(&mut cached, 0.0, &mut decode_wait, || Some(decoded.clone())).unwrap();
        let next = cached_frame(&mut cached, 0.01, &mut decode_wait, || {
            Some(decoded.clone())
        })
        .unwrap();
        assert!(Arc::ptr_eq(&first, &next));
        assert_eq!(next.data(), &[30, 20, 10, 255]);
        assert_eq!(decoded.bgra.strong_count(), 1);

        let different = DecodedFrame {
            bgra: vec![40, 50, 60, 255].into(),
            ..decoded
        };
        let changed =
            cached_frame(&mut cached, 0.02, &mut decode_wait, || Some(different)).unwrap();
        assert!(!Arc::ptr_eq(&first, &changed));
        assert_eq!(changed.data(), &[60, 50, 40, 255]);
    }

    #[test]
    fn a_distinct_frame_reuses_unshared_pixmap_storage() {
        let mut cached = None;
        let mut decode_wait = Duration::ZERO;
        let first = DecodedFrame {
            width: 2,
            height: 1,
            bgra: vec![10, 20, 30, 255, 40, 50, 60, 255].into(),
        };
        let original = cached_frame(&mut cached, 0., &mut decode_wait, || Some(first)).unwrap();
        let allocation = original.data().as_ptr();
        drop(original);

        let next = DecodedFrame {
            width: 2,
            height: 1,
            bgra: vec![15, 25, 35, 255, 45, 55, 65, 255].into(),
        };
        let reused =
            cached_frame(&mut cached, 0.1, &mut decode_wait, || Some(next.clone())).unwrap();
        assert_eq!(reused.data().as_ptr(), allocation);
        assert_eq!(reused.data(), next.to_pixmap().unwrap().data());
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[cfg_attr(target_os = "macos", ignore = "requires development FFmpeg")]
    #[test]
    fn preview_only_converts_visible_camera_frames() {
        use crate::windows::video_editor::model::{CameraSegment, Segment};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("camera-preview.poratake");
        std::fs::create_dir(&path).unwrap();
        let video = include_bytes!("../../ui/parity/fixtures/capture.mov");
        std::fs::write(project::recording_video_path(&path), video).unwrap();
        std::fs::write(project::camera_video_path(&path), video).unwrap();

        let mut state = VideoEditorState {
            segments: vec![Segment::spanning(2.)],
            camera_segments: vec![
                CameraSegment {
                    id: "first".into(),
                    start_time: 0.,
                    end_time: 0.5,
                },
                CameraSegment {
                    id: "second".into(),
                    start_time: 1.25,
                    end_time: 2.,
                },
            ],
            ..Default::default()
        };
        state.first_frame.enabled = true;
        state.first_frame.image_data = Some("data:,".into());
        state.camera_style.visible = true;

        let mut source = Source::open(&path, state.clone()).unwrap();
        let still = source.engine.first_frame_duration();
        assert!(still > 0.);
        let dimensions = Some((160, 90));
        let mut decode_wait = Duration::ZERO;
        assert!(source
            .compose_measured(0., dimensions, dimensions, &mut decode_wait, None, None)
            .is_some());
        assert_eq!(decode_wait, Duration::ZERO);
        assert!(source.video_frame.is_none());
        assert!(source.camera_frame.is_none());
        assert!(source.compose(still + 0.75, dimensions).is_some());
        assert!(source.camera_frame.is_none());
        assert!(source.camera_warmup.is_some());
        assert!(source.camera_opening.is_some());
        assert!(source.camera.is_none());
        let mut decode_wait = Duration::ZERO;
        assert!(source
            .compose_measured(
                still + 0.75,
                dimensions,
                dimensions,
                &mut decode_wait,
                None,
                None
            )
            .is_some());
        assert_eq!(decode_wait, Duration::ZERO);
        assert!(source.compose(still + 0.25, dimensions).is_some());
        let first = source.camera_frame.as_ref().unwrap().pixmap.clone();
        assert!(source.camera_opening.is_none());
        assert!(source.camera.is_some());

        let mut disabled = state.clone();
        disabled.camera_style.visible = false;
        source.set_state(disabled);
        assert!(source.compose(still + 1.5, dimensions).is_some());
        assert!(source.camera_frame.is_none());

        source.set_state(state);
        assert!(source.compose(still + 1.5, dimensions).is_some());
        let resumed = source.camera_frame.as_ref().unwrap();
        assert!((resumed.time - 1.5).abs() < 0.001);
        assert!(!Arc::ptr_eq(&first, &resumed.pixmap));
    }
}
