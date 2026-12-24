use std::path::PathBuf;

use zenwebp::decoder::LoopCount;
use zenwebp::mux::{AnimationConfig, AnimationEncoder};
use zenwebp::{EncoderConfig, PixelLayout};

use crate::video::composition::opaque::rgba as to_rgba;

use super::gif::phase_fraction;
use super::pipeline::{compose_pixmap, Session};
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
    let config = AnimationConfig {
        background_color: [0, 0, 0, 255],
        loop_count: LoopCount::Forever,
        minimize_size: true,
    };
    let mut encoder = AnimationEncoder::new(width, height, config)
        .map_err(|error| format!("could not start the WebP encoder: {error}"))?;
    let (quality, method) = webp_quality_and_method(quality_preset);
    let frame_config = EncoderConfig::new_lossy()
        .with_quality(quality)
        .with_method(method);

    let mut last_ts: Option<u32> = None;
    for index in 0..frame_count {
        if should_cancel() {
            return Err("the export was cancelled".to_string());
        }
        let rgba = next_frame(index)?;
        let raw_ts = frame_timestamp_ms(index, fps);
        let ts_ms = last_ts.map_or(0, |prev| raw_ts.max(prev.saturating_add(1)));
        encoder
            .add_frame(&rgba, PixelLayout::Rgba8, ts_ms, &frame_config)
            .map_err(|error| format!("could not encode a WebP frame: {error}"))?;
        last_ts = Some(ts_ms);
        progress(phase_fraction(
            0.0,
            WEBP_ENCODE_SHARE,
            (index + 1) as f32 / frame_count.max(1) as f32,
        ));
    }

    if should_cancel() {
        return Err("the export was cancelled".to_string());
    }
    let end_ms = frame_timestamp_ms(frame_count, fps);
    let last_duration = end_ms.saturating_sub(last_ts.unwrap_or(0)).max(1);
    encoder
        .finalize(last_duration)
        .map_err(|error| format!("could not finalize the WebP animation: {error}"))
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

    let bytes = encode_webp_frames(
        width,
        height,
        fps,
        quality,
        total_frames,
        |index| {
            let timeline_time = index as f64 / fps.max(1) as f64;
            let composed = compose_pixmap(session, first_frame_duration, timeline_time)?;
            let rgba = to_rgba(&composed);
            crate::video::composition::recycle_scratch_pixmap(composed);
            Ok(rgba)
        },
        progress,
        should_cancel,
    )?;

    if should_cancel() {
        return Err("the export was cancelled".to_string());
    }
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
}
