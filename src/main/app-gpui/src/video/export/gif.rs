#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::path::Path;
use std::path::PathBuf;

use tiny_skia::Pixmap;

use crate::video::composition::opaque::rgba as to_rgba;

use super::pipeline::{compose_pixmap, Session};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use super::pipeline::{encode, EncodeOptions};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use super::spec::gif_width;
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
    let intermediate = request.output.with_extension("gif-temp.mp4");
    let duration = session.total_duration;
    let width = gif_width(&request.state.export_settings.resolution);
    let fps = session.fps;
    let result = (|| -> Result<(), String> {
        encode(
            request,
            &intermediate,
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
            &intermediate,
            &request.output,
            width,
            fps,
            duration,
            progress,
            should_cancel,
        )
    })();
    let _ = std::fs::remove_file(&intermediate);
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
    width: u32,
    fps: u32,
    duration: f64,
    progress: &mut dyn FnMut(f32),
    should_cancel: &(dyn Fn() -> bool + Sync),
) -> Result<(), String> {
    let filter = format!(
        "[0:v]fps={fps},scale={width}:-1:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=256:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle[out]"
    );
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

    let fps = u64::from(session.fps);
    let mut elapsed_centiseconds = 0;
    let first_frame_duration = session.engine.first_frame_duration();

    for index in 0..session.total_frames {
        if should_cancel() {
            drop(encoder);
            let _ = std::fs::remove_file(&request.output);
            return Err("the export was cancelled".to_string());
        }

        let timeline_time = index as f64 / session.fps as f64;
        let composed = compose_pixmap(session, first_frame_duration, timeline_time)?;
        let next_centiseconds = ((index + 1) * 100 + fps / 2) / fps;
        let delay = image::Delay::from_numer_denom_ms(
            ((next_centiseconds - elapsed_centiseconds) * 10) as u32,
            1,
        );
        elapsed_centiseconds = next_centiseconds;
        let frame = image::Frame::from_parts(to_opaque_rgba_buffer(&composed), 0, 0, delay);
        crate::video::composition::recycle_scratch_pixmap(composed);
        encoder
            .encode_frame(frame)
            .map_err(|error| format!("could not write a frame: {error}"))?;
        progress(phase_fraction(
            0.0,
            GIF_DIRECT_ENCODE_SHARE,
            (index + 1) as f32 / session.total_frames as f32,
        ));
    }

    drop(encoder);
    progress(1.0);
    Ok(request.output.clone())
}

pub(super) fn to_opaque_rgba_buffer(pixmap: &Pixmap) -> image::RgbaImage {
    image::RgbaImage::from_raw(pixmap.width(), pixmap.height(), to_rgba(pixmap))
        .expect("pixmap dimensions match its pixels")
}
