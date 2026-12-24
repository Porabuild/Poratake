use std::path::PathBuf;

use zenwebp::decoder::LoopCount;
use zenwebp::mux::{AnimationConfig, AnimationEncoder};
use zenwebp::{EncoderConfig, PixelLayout};

use super::gif::phase_fraction;
use super::pipeline::{run_composed_frames, PixelFormat, Session};
use super::spec::{gif_dimensions, Request};

const WEBP_ENCODE_SHARE: f32 = 0.95;

fn webp_quality_and_method(preset: &str) -> (f32, u8) {
    match preset {
        "studio" => (90.0, 4),
        "social" => (82.0, 4),
        "web" => (75.0, 3),
        "web-low" => (60.0, 2),
        _ => (75.0, 3),
    }
}

fn frame_timestamp_ms(index: u64, fps: u32) -> u32 {
    let fps = u64::from(fps.max(1));
    ((index * 1000 + fps / 2) / fps) as u32
}

struct WebpFrameEncoder {
    encoder: AnimationEncoder,
    frame_config: EncoderConfig,
    fps: u32,
    last_ts: Option<u32>,
}

impl WebpFrameEncoder {
    fn new(width: u32, height: u32, fps: u32, quality_preset: &str) -> Result<Self, String> {
        let config = AnimationConfig {
            background_color: [0, 0, 0, 255],
            loop_count: LoopCount::Forever,
            minimize_size: true,
        };
        let encoder = AnimationEncoder::new(width, height, config)
            .map_err(|error| format!("could not start the WebP encoder: {error}"))?;
        let (quality, method) = webp_quality_and_method(quality_preset);
        let frame_config = EncoderConfig::new_lossy()
            .with_quality(quality)
            .with_method(method);
        Ok(Self {
            encoder,
            frame_config,
            fps: fps.max(1),
            last_ts: None,
        })
    }

    fn push_frame(&mut self, index: u64, rgba: &[u8]) -> Result<(), String> {
        let raw_ts = frame_timestamp_ms(index, self.fps);
        let ts_ms = self
            .last_ts
            .map_or(0, |prev| raw_ts.max(prev.saturating_add(1)));
        self.encoder
            .add_frame(rgba, PixelLayout::Rgba8, ts_ms, &self.frame_config)
            .map_err(|error| format!("could not encode a WebP frame: {error}"))?;
        self.last_ts = Some(ts_ms);
        Ok(())
    }

    fn finish(self, frame_count: u64, should_cancel: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
        if should_cancel() {
            return Err("the export was cancelled".to_string());
        }
        let end_ms = frame_timestamp_ms(frame_count, self.fps);
        let last_duration = end_ms.saturating_sub(self.last_ts.unwrap_or(0)).max(1);
        self.encoder
            .finalize(last_duration)
            .map_err(|error| format!("could not finalize the WebP animation: {error}"))
    }
}

#[cfg(test)]
#[expect(
    clippy::too_many_arguments,
    reason = "testable entry point keeps encoder parameters explicit without extra wrapper types"
)]
pub(super) fn encode_webp_frames(
    width: u32,
    height: u32,
    fps: u32,
    quality_preset: &str,
    frame_count: u64,
    mut next_frame: impl FnMut(u64) -> Result<Vec<u8>, String>,
    progress: &mut dyn FnMut(f32),
    should_cancel: &dyn Fn() -> bool,
) -> Result<Vec<u8>, String> {
    let mut encoder = WebpFrameEncoder::new(width, height, fps, quality_preset)?;
    for index in 0..frame_count {
        if should_cancel() {
            return Err("the export was cancelled".to_string());
        }
        let rgba = next_frame(index)?;
        encoder.push_frame(index, &rgba)?;
        progress(phase_fraction(
            0.0,
            WEBP_ENCODE_SHARE,
            (index + 1) as f32 / frame_count.max(1) as f32,
        ));
    }
    encoder.finish(frame_count, should_cancel)
}

pub(super) fn run_webp(
    request: &Request,
    session: &mut Session<'_>,
    progress: &mut dyn FnMut(f32),
    should_cancel: &dyn Fn() -> bool,
) -> Result<PathBuf, String> {
    let (composition_width, composition_height) = session.engine.dimensions();
    session.dimensions = gif_dimensions(
        composition_width,
        composition_height,
        &request.state.export_settings.resolution,
    );
    let width = session.dimensions.width;
    let height = session.dimensions.height;
    let fps = session.fps;
    let total_frames = session.total_frames;
    let quality = request.state.export_settings.quality_preset.as_str();
    let first_frame_duration = session.engine.first_frame_duration();

    let mut encoder = WebpFrameEncoder::new(width, height, fps, quality)?;
    run_composed_frames(
        session,
        first_frame_duration,
        PixelFormat::OpaqueRgba,
        &mut |index, rgba| {
            encoder.push_frame(index, &rgba)?;
            Ok(rgba)
        },
        &mut |fraction| progress(phase_fraction(0.0, WEBP_ENCODE_SHARE, fraction)),
        should_cancel,
    )?;
    let bytes = encoder.finish(total_frames, should_cancel)?;
    if let Err(error) = std::fs::write(&request.output, bytes) {
        let _ = std::fs::remove_file(&request.output);
        return Err(format!("could not write the file: {error}"));
    }
    progress(1.0);
    Ok(request.output.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::AnimationDecoder as _;
    use std::io::Cursor;
    use zenwebp::mux::AnimationDecoder;

    #[test]
    fn round_trips_animated_webp_with_zenwebp_and_image_decoders() {
        let width = 64_u32;
        let height = 36_u32;
        let colors = [[220_u8, 40, 40], [40, 200, 60], [50, 80, 220]];
        let bytes = encode_webp_frames(
            width,
            height,
            20,
            "web",
            colors.len() as u64,
            |index| {
                let rgb = colors[index as usize];
                Ok([rgb[0], rgb[1], rgb[2], 255].repeat((width * height) as usize))
            },
            &mut |_| {},
            &|| false,
        )
        .unwrap();

        let mut zen_decoder = AnimationDecoder::new(&bytes).unwrap();
        let info = zen_decoder.info();
        assert_eq!((info.canvas_width, info.canvas_height), (width, height));
        assert_eq!(info.frame_count, 3);
        assert_eq!(info.loop_count, LoopCount::Forever);

        let frames = zen_decoder.decode_all().unwrap();
        assert_eq!(frames.len(), 3);
        let stride = if info.has_alpha { 4 } else { 3 };
        for (frame, expected) in frames.iter().zip(colors) {
            assert_eq!(frame.duration_ms, 50);
            let center = ((height / 2) * width + width / 2) as usize * stride;
            for channel in 0..3 {
                assert!(
                    frame.data[center + channel].abs_diff(expected[channel]) <= 12,
                    "channel {channel} mismatch: got {}, expected {}",
                    frame.data[center + channel],
                    expected[channel]
                );
            }
        }

        let image_decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(&bytes)).unwrap();
        let image_frames = image_decoder.into_frames().collect_frames().unwrap();
        assert_eq!(image_frames.len(), 3);
        for frame in &image_frames {
            assert_eq!(frame.buffer().dimensions(), (width, height));
        }
    }

    #[test]
    fn cancelling_webp_encode_stops_before_finalizing() {
        use std::sync::atomic::{AtomicU64, Ordering};

        let calls = AtomicU64::new(0);
        let error = encode_webp_frames(
            32,
            32,
            20,
            "web",
            5,
            |_| {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok([100_u8, 120, 140, 255].repeat(32 * 32))
            },
            &mut |_| {},
            &|| calls.load(Ordering::Relaxed) >= 1,
        )
        .unwrap_err();
        assert!(error.contains("cancelled"), "{error}");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn webp_parallel_matches_sequential_and_cleans_up_on_cancel() {
        use crate::video::composition::opaque::rgba as to_rgba;
        use crate::video::composition::segments;
        use crate::video::composition::{Config, Engine};
        use crate::video::decoder::{VideoDecoder, VideoInfo};
        use crate::video::export::spec::{export_frame_count, Dimensions};
        use crate::windows::video_editor::model::{Segment, VideoEditorState};
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let decoder = VideoDecoder::from_frame_fn_for_test(
            VideoInfo {
                width: 64,
                height: 36,
                duration: 1.0,
                frame_rate: 10.0,
                has_embedded_audio: Some(false),
            },
            |time| {
                let value = (time * 200.0).round().clamp(0.0, 255.0) as u8;
                [value, value.wrapping_add(40), 180, 255].repeat(64 * 36)
            },
        );
        let mut state = VideoEditorState {
            source_duration: Some(1.0),
            segments: vec![Segment::spanning(1.0)],
            ..VideoEditorState::default()
        };
        state.export_settings.format = "webp".into();
        state.export_settings.resolution = "720p".into();
        state.export_settings.quality_preset = "web".into();
        state.wallpaper.enabled = false;
        let video_segments = segments::to_video_segments(&state.segments);

        let parallel_out = dir.path().join("parallel.webp");
        let cancel_out = dir.path().join("cancel.webp");
        let make_request = |output: PathBuf| Request {
            project: dir.path().to_path_buf(),
            output,
            state: state.clone(),
        };

        let mut config = Config::new(64.0, 36.0, state.clone());
        config.fps = 10.0;
        let mut engine = Engine::new(config);
        let total_duration = engine.total_duration();
        let total_frames = export_frame_count(total_duration, 10);
        let mut session = Session {
            engine: &mut engine,
            decoder: &decoder,
            camera: None,
            video_segments: &video_segments,
            dimensions: Dimensions {
                width: 64,
                height: 36,
                scale: 1.0,
            },
            fps: 10,
            total_frames,
            total_duration,
            source_duration: 1.0,
            video_frame: None,
            camera_frame: None,
            last_video_time: None,
            last_camera_time: None,
        };
        let mut last_progress = 0.0_f32;
        run_webp(
            &make_request(parallel_out.clone()),
            &mut session,
            &mut |p| {
                assert!(p >= last_progress);
                last_progress = p;
            },
            &|| false,
        )
        .unwrap();
        assert_eq!(last_progress, 1.0);

        let expected = encode_webp_frames(
            session.dimensions.width,
            session.dimensions.height,
            10,
            "web",
            total_frames,
            |index| {
                let t = index as f64 / 10.0;
                let frame = super::super::pipeline::compose_pixmap(&mut session, 0.0, t)?;
                Ok(to_rgba(&frame))
            },
            &mut |_| {},
            &|| false,
        )
        .unwrap();
        assert_eq!(std::fs::read(&parallel_out).unwrap(), expected);

        let cancel = AtomicBool::new(false);
        let err = run_webp(
            &make_request(cancel_out.clone()),
            &mut session,
            &mut |_| cancel.store(true, Ordering::Release),
            &|| cancel.load(Ordering::Acquire),
        )
        .unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert!(!cancel_out.exists());
    }
}
