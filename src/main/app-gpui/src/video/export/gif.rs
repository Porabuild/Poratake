#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::path::Path;
use std::path::PathBuf;

#[cfg(test)]
use tiny_skia::Pixmap;

#[cfg(test)]
use crate::video::composition::opaque::rgba as to_rgba;

#[cfg(any(target_os = "macos", target_os = "linux"))]
use super::pipeline::{encode, EncodeOptions};
use super::pipeline::{run_composed_frames, PixelFormat, Session};
use super::spec::{gif_dimensions, Request};

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
pub(super) const GIF_FRAME_PASS_SHARE: f32 = 0.7;
pub(super) const GIF_DIRECT_ENCODE_SHARE: f32 = 0.95;

pub(super) fn phase_fraction(start: f32, end: f32, completed: f32) -> f32 {
    start + (end - start) * completed.clamp(0.0, 1.0)
}

pub(super) fn run_gif(
    request: &Request,
    session: &mut Session<'_>,
    progress: &mut dyn FnMut(f32),
    should_cancel: &(dyn Fn() -> bool + Sync),
) -> Result<PathBuf, String> {
    if let Some(result) = run_gif_with_ffmpeg(request, session, progress, should_cancel) {
        return result;
    }
    run_gif_direct(request, session, progress, should_cancel)
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
pub(super) fn gif_intermediate_dimensions(
    composition_width: u32,
    composition_height: u32,
    resolution: &str,
) -> super::spec::Dimensions {
    let raw = gif_dimensions(composition_width, composition_height, resolution);
    let even = |value: u32| {
        if value <= 2 {
            2
        } else {
            value & !1
        }
    };
    let width = even(raw.width);
    let height = even(raw.height);
    super::spec::Dimensions {
        width,
        height,
        scale: height as f64 / composition_height.max(1) as f64,
    }
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
pub(super) fn gif_filter_complex(fps: u32) -> String {
    format!(
        "[0:v]fps={fps},split[s0][s1];[s0]palettegen=max_colors=256:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle[out]"
    )
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn run_gif_with_ffmpeg(
    request: &Request,
    session: &mut Session<'_>,
    progress: &mut dyn FnMut(f32),
    should_cancel: &(dyn Fn() -> bool + Sync),
) -> Option<Result<PathBuf, String>> {
    let ffmpeg = crate::video::ffmpeg_path();
    if !ffmpeg.is_file() {
        return None;
    }
    struct TempFileGuard(PathBuf);
    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    let intermediate = TempFileGuard(request.output.with_extension("gif-temp.mp4"));
    let duration = session.total_duration;
    let fps = session.fps;
    let (cw, ch) = session.engine.dimensions();
    let original_dimensions = session.dimensions;
    session.dimensions =
        gif_intermediate_dimensions(cw, ch, &request.state.export_settings.resolution);
    let result = (|| -> Result<(), String> {
        encode(
            request,
            &intermediate.0,
            session,
            EncodeOptions {
                include_audio: false,
            },
            &mut |fraction| progress(phase_fraction(0.0, GIF_FRAME_PASS_SHARE, fraction)),
            should_cancel,
        )?;
        if should_cancel() {
            return Err("the export was cancelled".to_string());
        }
        convert_to_gif(
            &ffmpeg,
            &intermediate.0,
            &request.output,
            fps,
            duration,
            progress,
            should_cancel,
        )
    })();
    session.dimensions = original_dimensions;
    drop(intermediate);
    if let Err(error) = result {
        let _ = std::fs::remove_file(&request.output);
        return Some(Err(error));
    }
    progress(1.0);
    Some(Ok(request.output.clone()))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn run_gif_with_ffmpeg(
    _request: &Request,
    _session: &mut Session<'_>,
    _progress: &mut dyn FnMut(f32),
    _should_cancel: &(dyn Fn() -> bool + Sync),
) -> Option<Result<PathBuf, String>> {
    None
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn ffmpeg_progress_seconds(line: &str) -> Option<f64> {
    let line = line.trim();
    let value = line
        .strip_prefix("out_time_us=")
        .or_else(|| line.strip_prefix("out_time_ms="))?;
    value.parse::<f64>().ok().map(|micros| micros / 1_000_000.0)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn convert_to_gif(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    fps: u32,
    duration: f64,
    progress: &mut dyn FnMut(f32),
    should_cancel: &(dyn Fn() -> bool + Sync),
) -> Result<(), String> {
    let filter = gif_filter_complex(fps);
    let mut command = crate::util::process::command(ffmpeg);
    command
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostats",
            "-progress",
            "pipe:1",
            "-y",
            "-i",
        ])
        .arg(input)
        .args(["-filter_complex", &filter, "-map", "[out]", "-loop", "0"])
        .arg(output)
        .stdin(std::process::Stdio::null());

    let (sender, receiver) = std::sync::mpsc::channel();
    let result = std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("gif-conversion".into())
            .spawn_scoped(scope, move || {
                let mut command = command;
                crate::video::command_stdout(
                    &mut command,
                    std::time::Duration::from_secs(1800),
                    Some(should_cancel),
                    move |stdout| {
                        use std::io::BufRead as _;

                        for line in std::io::BufReader::new(stdout).lines() {
                            let Some(seconds) = ffmpeg_progress_seconds(&line?) else {
                                continue;
                            };
                            if sender.send(seconds).is_err() {
                                break;
                            }
                        }
                        Ok(())
                    },
                )
            })
            .map_err(|error| format!("could not run FFmpeg: {error}"))?;

        while let Ok(seconds) = receiver.recv() {
            let completed = match duration > 0.0 {
                true => (seconds / duration) as f32,
                false => 0.0,
            };
            progress(phase_fraction(GIF_FRAME_PASS_SHARE, 1.0, completed));
        }

        worker
            .join()
            .map_err(|_| "the GIF conversion failed".to_string())?
            .map_err(|error| format!("could not run FFmpeg: {error}"))
    })?;
    if result.status.success() {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&result.stderr).trim().to_string();
    Err(match detail.is_empty() {
        true => "the GIF could not be written".to_string(),
        false => detail,
    })
}

fn run_gif_direct(
    request: &Request,
    session: &mut Session<'_>,
    progress: &mut dyn FnMut(f32),
    should_cancel: &dyn Fn() -> bool,
) -> Result<PathBuf, String> {
    use image::codecs::gif::{GifEncoder, Repeat};

    let (composition_width, composition_height) = session.engine.dimensions();
    session.dimensions = gif_dimensions(
        composition_width,
        composition_height,
        &request.state.export_settings.resolution,
    );

    let file = std::fs::File::create(&request.output)
        .map_err(|error| format!("could not create the file: {error}"))?;
    let mut encoder = GifEncoder::new_with_speed(std::io::BufWriter::new(file), 10);
    encoder
        .set_repeat(Repeat::Infinite)
        .map_err(|error| format!("could not start the GIF: {error}"))?;

    let width = session.dimensions.width;
    let height = session.dimensions.height;
    let fps = u64::from(session.fps.max(1));
    let mut elapsed_centiseconds = 0;
    let first_frame_duration = session.engine.first_frame_duration();

    let result = run_composed_frames(
        session,
        first_frame_duration,
        PixelFormat::OpaqueRgba,
        &mut |index, rgba| {
            let next_centiseconds = ((index + 1) * 100 + fps / 2) / fps;
            let delay = image::Delay::from_numer_denom_ms(
                ((next_centiseconds - elapsed_centiseconds) * 10) as u32,
                1,
            );
            elapsed_centiseconds = next_centiseconds;
            let buffer = image::RgbaImage::from_raw(width, height, rgba)
                .expect("composed frame dimensions match its pixels");
            let frame = image::Frame::from_parts(buffer, 0, 0, delay);
            encoder
                .encode_frame(frame)
                .map_err(|error| format!("could not write a frame: {error}"))?;
            Ok(Vec::new())
        },
        &mut |fraction| progress(phase_fraction(0.0, GIF_DIRECT_ENCODE_SHARE, fraction)),
        should_cancel,
    );

    drop(encoder);
    if let Err(error) = result {
        let _ = std::fs::remove_file(&request.output);
        return Err(error);
    }
    progress(1.0);
    Ok(request.output.clone())
}

#[cfg(test)]
pub(super) fn to_opaque_rgba_buffer(pixmap: &Pixmap) -> image::RgbaImage {
    image::RgbaImage::from_raw(pixmap.width(), pixmap.height(), to_rgba(pixmap))
        .expect("pixmap dimensions match its pixels")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::composition::segments;
    use crate::video::composition::{Config, Engine};
    use crate::video::decoder::{VideoDecoder, VideoInfo};
    use crate::video::export::spec::{export_frame_count, Dimensions};
    use crate::windows::video_editor::model::{Segment, VideoEditorState};

    fn test_decoder(width: u32, height: u32, duration: f64) -> VideoDecoder {
        VideoDecoder::from_frame_fn_for_test(
            VideoInfo {
                width,
                height,
                duration,
                frame_rate: 10.0,
                has_embedded_audio: Some(false),
            },
            move |time| {
                let value = (time * 200.0).round().clamp(0.0, 255.0) as u8;
                [value, value.wrapping_add(40), 180, 255].repeat((width * height) as usize)
            },
        )
    }

    #[test]
    fn gif_direct_parallel_matches_sequential_and_cleans_up_on_cancel() {
        use image::AnimationDecoder as _;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let decoder = test_decoder(64, 36, 1.0);
        let mut state = VideoEditorState {
            source_duration: Some(1.0),
            segments: vec![Segment::spanning(1.0)],
            ..VideoEditorState::default()
        };
        state.export_settings.format = "gif".into();
        state.export_settings.resolution = "720p".into();
        state.wallpaper.enabled = false;
        let video_segments = segments::to_video_segments(&state.segments);

        let parallel_out = dir.path().join("parallel.gif");
        let seq_out = dir.path().join("seq.gif");
        let cancel_out = dir.path().join("cancel.gif");

        let make_request = |output: PathBuf| Request {
            project: dir.path().to_path_buf(),
            output,
            state: state.clone(),
        };

        let mut config = Config::new(64.0, 36.0, state.clone());
        config.fps = 10.0;
        let mut engine = Engine::new(config);
        let total_duration = engine.total_duration();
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
            total_frames: export_frame_count(total_duration, 10),
            total_duration,
            source_duration: 1.0,
            video_frame: None,
            camera_frame: None,
            last_video_time: None,
            last_camera_time: None,
        };
        let mut last_progress = 0.0_f32;
        run_gif_direct(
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

        let (cw, ch) = session.engine.dimensions();
        let dims = gif_dimensions(cw, ch, &state.export_settings.resolution);
        let file = std::fs::File::create(&seq_out).unwrap();
        let mut encoder =
            image::codecs::gif::GifEncoder::new_with_speed(std::io::BufWriter::new(file), 10);
        encoder
            .set_repeat(image::codecs::gif::Repeat::Infinite)
            .unwrap();
        session.dimensions = dims;
        let mut elapsed_cs = 0_u64;
        for index in 0..session.total_frames {
            let t = index as f64 / 10.0;
            let composed = super::super::pipeline::compose_pixmap(&mut session, 0.0, t).unwrap();
            let next_cs = ((index + 1) * 100 + 5) / 10;
            let delay = image::Delay::from_numer_denom_ms(((next_cs - elapsed_cs) * 10) as u32, 1);
            elapsed_cs = next_cs;
            encoder
                .encode_frame(image::Frame::from_parts(
                    to_opaque_rgba_buffer(&composed),
                    0,
                    0,
                    delay,
                ))
                .unwrap();
        }
        drop(encoder);

        let par_bytes = std::fs::read(&parallel_out).unwrap();
        let seq_bytes = std::fs::read(&seq_out).unwrap();
        assert_eq!(par_bytes, seq_bytes);
        let decoded = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(&par_bytes))
            .unwrap()
            .into_frames()
            .collect_frames()
            .unwrap();
        assert_eq!(decoded.len(), session.total_frames as usize);

        let cancel = AtomicBool::new(false);
        let err = run_gif_direct(
            &make_request(cancel_out.clone()),
            &mut session,
            &mut |_| cancel.store(true, Ordering::Release),
            &|| cancel.load(Ordering::Acquire),
        )
        .unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert!(!cancel_out.exists());
    }

    #[test]
    fn gif_intermediate_dimensions_align_even_without_upscaling() {
        let narrow = gif_intermediate_dimensions(801, 451, "720p");
        assert_eq!((narrow.width, narrow.height), (800, 450));
        let wide = gif_intermediate_dimensions(1920, 1080, "720p");
        assert_eq!((wide.width, wide.height), (1280, 720));
        let tiny = gif_intermediate_dimensions(1, 1, "480p");
        assert_eq!((tiny.width, tiny.height), (2, 2));
        assert!(!gif_filter_complex(30).contains(",scale="));
    }
}
