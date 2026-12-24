use poratake_daemon_common::contract::{ScreenRecorderCapabilities, ScreenRecorderStartRequest};
use poratake_daemon_common::ffmpeg;
use std::process::{Child, ChildStdin};
use std::sync::{Arc, Mutex};

use crate::pipewire_audio::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use crate::recording_tracks::MuxAudioSources;
use crate::video_pipeline::{resolve_container, resolve_video_rate, spawn_ffmpeg_stdin_shared};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ResolvedStartOptions {
    pub(super) is_direct: bool,
    pub(super) mux_audio: bool,
    pub(super) capture_cursor: bool,
    pub(super) track_cursor: bool,
    pub(super) container: &'static str,
    pub(super) codec: String,
    pub(super) rate: ffmpeg::VideoRate,
    pub(super) output_width: Option<u32>,
    pub(super) output_height: Option<u32>,
    pub(super) quality_preset: Option<String>,
    pub(super) rate_control: Option<String>,
    pub(super) fragmented: bool,
}

impl ResolvedStartOptions {
    pub(super) fn from_wire(wire: &ScreenRecorderStartRequest) -> Self {
        let is_direct = matches!(wire.mode.as_deref(), Some("direct"));
        let mux_audio = wire.mux_audio.unwrap_or(is_direct);
        let capture_cursor = wire.capture_cursor.unwrap_or(is_direct);
        let track_cursor = wire.track_cursor.unwrap_or(!is_direct);
        let container = resolve_container(wire.container.as_deref(), &wire.output_path);
        let codec = wire.codec.as_deref().unwrap_or("auto").to_string();
        let rate = resolve_video_rate(
            wire.rate_control.as_deref(),
            wire.bitrate_kbps,
            wire.quality_level,
        );
        let fragmented = wire.fragmented.unwrap_or(true);
        Self {
            is_direct,
            mux_audio,
            capture_cursor,
            track_cursor,
            container,
            codec,
            rate,
            output_width: wire.output_width,
            output_height: wire.output_height,
            quality_preset: wire.quality_preset.clone(),
            rate_control: wire.rate_control.clone(),
            fragmented,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FfmpegRecordingConfig {
    pub(super) src_width: u32,
    pub(super) src_height: u32,
    pub(super) out_width: u32,
    pub(super) out_height: u32,
    pub(super) frame_rate: u32,
    pub(super) rate: ffmpeg::VideoRate,
    pub(super) container: &'static str,
    pub(super) fragmented: bool,
    pub(super) audio_sources: MuxAudioSources,
    pub(super) pcm_audio_input: Option<std::path::PathBuf>,
}

pub(super) fn capabilities_for_binary(
    binary: Option<&std::path::Path>,
) -> ScreenRecorderCapabilities {
    let encoders = binary
        .map(ffmpeg::probe_linux_video_capabilities)
        .unwrap_or_default();
    ScreenRecorderCapabilities {
        encoders,
        supports_muxed_audio: true,
        supports_output_scaling: true,
        supports_cursor_capture: true,
        supports_fragmented_mp4: true,
        supports_mkv: true,
    }
}

fn split_video_input_and_output(video_args: &[String]) -> (&[String], &[String]) {
    let pipe_end = video_args
        .windows(2)
        .position(|pair| pair[0] == "-i" && pair[1] == "pipe:0")
        .map(|index| index + 2)
        .unwrap_or(video_args.len());
    let tail = &video_args[pipe_end..];
    let output_end = match tail.last().map(String::as_str) {
        Some("-y") => tail.len() - 1,
        _ => tail.len(),
    };
    (&video_args[..pipe_end], &tail[..output_end])
}

fn muxed_audio_codec_args(container: &str) -> [&'static str; 8] {
    match container {
        "mkv" => [
            "-c:a", "libopus", "-b:a", "128k", "-ar", "48000", "-ac", "2",
        ],
        _ => ["-c:a", "aac", "-b:a", "192k", "-ar", "48000", "-ac", "2"],
    }
}

pub(super) fn build_recording_ffmpeg_args(
    encoder: &ffmpeg::LinuxVideoEncoder,
    config: &FfmpegRecordingConfig,
) -> Vec<String> {
    let video_args = ffmpeg::linux_recording_video_args(
        encoder,
        "rgba",
        config.src_width,
        config.src_height,
        config.out_width,
        config.out_height,
        config.frame_rate,
        config.rate,
        config.container,
        config.fragmented,
    );
    if let Some(pcm_path) = config.pcm_audio_input.as_deref() {
        let (input_prefix, output_video) = split_video_input_and_output(&video_args);
        let mut args = Vec::with_capacity(video_args.len() + 24);
        args.extend_from_slice(input_prefix);
        args.extend([
            "-f".into(),
            "s16le".into(),
            "-ar".into(),
            AUDIO_SAMPLE_RATE.to_string(),
            "-ac".into(),
            AUDIO_CHANNELS.to_string(),
            "-i".into(),
            pcm_path.to_string_lossy().into_owned(),
            "-map".into(),
            "0:v".into(),
            "-map".into(),
            "1:a".into(),
        ]);
        args.extend_from_slice(output_video);
        args.extend(muxed_audio_codec_args(config.container).map(String::from));
        args.push("-shortest".into());
        args.push("-y".into());
        return args;
    }
    let audio_inputs = config.audio_sources.inputs();
    if audio_inputs.is_empty() {
        return video_args;
    }
    let (input_prefix, output_video) = split_video_input_and_output(&video_args);
    let mut args = Vec::with_capacity(video_args.len() + audio_inputs.len() * 4 + 16);
    args.extend_from_slice(input_prefix);
    for source in &audio_inputs {
        args.extend(["-f".into(), "pulse".into(), "-i".into(), (*source).into()]);
    }
    match audio_inputs.len() {
        1 => args.extend(["-map".into(), "0:v".into(), "-map".into(), "1:a".into()]),
        _ => args.extend([
            "-filter_complex".into(),
            "[1:a][2:a]amix=inputs=2:duration=longest:normalize=0[aout]".into(),
            "-map".into(),
            "0:v".into(),
            "-map".into(),
            "[aout]".into(),
        ]),
    }
    args.extend_from_slice(output_video);
    args.extend(muxed_audio_codec_args(config.container).map(String::from));
    args.push("-shortest".into());
    args.push("-y".into());
    args
}

pub(super) fn spawn_ffmpeg_with_encoder(
    binary: &std::path::Path,
    encoder: &ffmpeg::LinuxVideoEncoder,
    config: &FfmpegRecordingConfig,
    output_path: &std::path::Path,
) -> Option<(Child, Arc<Mutex<Option<ChildStdin>>>)> {
    let args = build_recording_ffmpeg_args(encoder, config);
    spawn_ffmpeg_stdin_shared(binary, &args, output_path, "recorder")
}
