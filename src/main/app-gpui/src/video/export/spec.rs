use std::path::{Path, PathBuf};

use crate::video::project;
use crate::windows::video_editor::model::VideoEditorState;

pub(super) const MAX_H264_DIMENSION: u32 = 4096;
pub(super) const MAX_H264_PIXELS: u32 = 8_847_360;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Dimensions {
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

fn resolution_height(resolution: &str) -> Option<u32> {
    match resolution {
        "4k" => Some(2160),
        "1080p" => Some(1080),
        "720p" => Some(720),
        "480p" => Some(480),
        _ => None,
    }
}

pub fn export_dimensions(
    composition_width: u32,
    composition_height: u32,
    resolution: &str,
) -> Dimensions {
    let composition_width = composition_width.max(1);
    let composition_height = composition_height.max(1);
    let aspect = composition_width as f64 / composition_height as f64;

    let mut height = resolution_height(resolution).unwrap_or(composition_height);
    let mut width = (height as f64 * aspect).round() as u32;

    if !width.is_multiple_of(2) {
        width += 1;
    }
    if !height.is_multiple_of(2) {
        height += 1;
    }

    if width > MAX_H264_DIMENSION
        || height > MAX_H264_DIMENSION
        || width.saturating_mul(height) > MAX_H264_PIXELS
    {
        let factor = (MAX_H264_DIMENSION as f64 / width as f64)
            .min(MAX_H264_DIMENSION as f64 / height as f64)
            .min((MAX_H264_PIXELS as f64 / (width as f64 * height as f64)).sqrt());
        width = (width as f64 * factor).floor() as u32;
        height = (height as f64 * factor).floor() as u32;
        if !width.is_multiple_of(2) {
            width -= 1;
        }
        if !height.is_multiple_of(2) {
            height -= 1;
        }
    }

    Dimensions {
        width: width.max(2),
        height: height.max(2),
        scale: height as f64 / composition_height as f64,
    }
}

pub fn gif_width(resolution: &str) -> u32 {
    match resolution {
        "1080p" => 1920,
        "480p" => 854,
        _ => 1280,
    }
}

pub fn gif_dimensions(
    composition_width: u32,
    composition_height: u32,
    resolution: &str,
) -> Dimensions {
    let composition_width = composition_width.max(1);
    let composition_height = composition_height.max(1);
    let width = gif_width(resolution).min(composition_width.max(1));
    let height = ((width as f64 * composition_height as f64 / composition_width as f64).round()
        as u32)
        .max(1);
    Dimensions {
        width,
        height,
        scale: height as f64 / composition_height as f64,
    }
}

pub fn bitrate(width: u32, height: u32, fps: u32, quality: &str, has_camera: bool) -> u32 {
    let pixels = (width as f64 * height as f64).max(1.0);
    let pixel_factor = (pixels / 2_073_600.0).powf(0.85);
    let fps_factor = (fps.max(1) as f64 / 60.0).powf(0.65);
    let content_factor = if has_camera { 1.08 } else { 1.0 };
    let (base_mbps, min_mbps, max_mbps) = match quality {
        "social" => (10.0, 4.0, 32.0),
        "web" => (4.5, 1.5, 12.0),
        "web-low" => (2.0, 0.6, 5.0),
        _ => (16.0, 8.0, 80.0),
    };
    let mbps = base_mbps * pixel_factor * fps_factor * content_factor;
    (mbps.clamp(min_mbps, max_mbps) * 1_000_000.0).round() as u32
}

pub fn frame_rate(state: &VideoEditorState) -> u32 {
    state.export_settings.frame_rate.parse().unwrap_or(60)
}

pub fn default_output_path(project_or_video: &Path, state: &VideoEditorState) -> PathBuf {
    let extension =
        crate::windows::video_editor::styles::format_extension(&state.export_settings.format);
    let name = format!(
        "{}-exported",
        crate::windows::video_editor::model::project_display_name(project_or_video)
    );
    let folder = project::project_folder(project_or_video)
        .and_then(|folder| folder.parent().map(Path::to_path_buf))
        .or_else(|| project_or_video.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    folder.join(format!("{name}.{extension}"))
}

pub struct Request {
    pub project: PathBuf,
    pub output: PathBuf,
    pub state: VideoEditorState,
}

pub(super) fn export_frame_count(duration: f64, fps: u32) -> u64 {
    const MICROS_PER_SECOND: f64 = 1_000_000.0;
    let fps = f64::from(fps);
    let whole_frames = (duration * fps).floor();
    let boundary_micros = (whole_frames / fps * MICROS_PER_SECOND).round();
    let end_micros = (duration * MICROS_PER_SECOND).round();
    (whole_frames as u64)
        .saturating_add(u64::from(end_micros > boundary_micros))
        .max(1)
}

pub(super) fn audio_offset(seconds: f64) -> i64 {
    (seconds.max(0.0) * 10_000_000.0).round() as i64
}
