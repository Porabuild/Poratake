use std::path::{Path, PathBuf};

use tiny_skia::Pixmap;

use crate::video::composition::opaque::bgra_into;
use crate::video::composition::segments::{self, VideoSegment};
use crate::video::composition::{Config, Engine, Frames};
use crate::video::decoder::VideoDecoder;
use crate::video::encoder::{Encoder, Settings, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use crate::video::{audio, audio_tracks, keyboard_audio, project, sidecars};
use crate::windows::video_editor::model::VideoEditorState;

use super::gif::run_gif;
use super::spec::{
    audio_offset, bitrate, export_dimensions, export_frame_count, frame_rate, Dimensions, Request,
};
use super::webm::run_webm;
use super::webp::run_webp;

pub fn run(
    request: Request,
    progress: &mut dyn FnMut(f32),
    should_cancel: &(dyn Fn() -> bool + Sync),
) -> Result<PathBuf, String> {
    run_with_camera_segments_presence(request, true, progress, should_cancel)
}

pub fn run_with_camera_segments_presence(
    mut request: Request,
    camera_segments_were_saved: bool,
    progress: &mut dyn FnMut(f32),
    should_cancel: &(dyn Fn() -> bool + Sync),
) -> Result<PathBuf, String> {
    let video_path = project::recording_video_path(&request.project);
    let decoder = VideoDecoder::open(&video_path)
        .ok_or_else(|| "the recording could not be decoded".to_string())?;
    let info = decoder.info();
    crate::windows::video_editor::model::normalize_loaded_state(
        Some(&request.project),
        &mut request.state,
        info.duration,
        !camera_segments_were_saved,
    )
    .ok_or_else(|| "the recording has an invalid duration".to_string())?;

    let camera_path = project::camera_video_path(&request.project);
    let camera = camera_path
        .is_file()
        .then(|| VideoDecoder::open(&camera_path))
        .flatten();

    let mut config = Config::new(info.width as f64, info.height as f64, request.state.clone());
    config.fps = frame_rate(&request.state).max(1) as f64;
    config.cursor_data = sidecars::load_cursor(&request.project);
    config.keyboard_data = sidecars::load_keyboard(&request.project);
    config.subtitle_data = sidecars::load_subtitle(&request.project);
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

    let fps = config.fps as u32;
    let video_segments = segments::to_video_segments(&config.state.segments);
    let mut engine = Engine::new(config);

    let (composition_width, composition_height) = engine.dimensions();
    let dimensions = export_dimensions(
        composition_width,
        composition_height,
        &request.state.export_settings.resolution,
    );

    let total_duration = engine.total_duration();
    if total_duration <= 0.0 {
        return Err("the timeline is empty".to_string());
    }

    let mut session = Session {
        engine: &mut engine,
        decoder: &decoder,
        camera: camera.as_ref(),
        video_segments: &video_segments,
        dimensions,
        fps,
        total_frames: export_frame_count(total_duration, fps),
        total_duration,
        source_duration: request.state.source_duration.unwrap_or(info.duration),
        video_frame: None,
        camera_frame: None,
    };

    let result = match request.state.export_settings.format.as_str() {
        "gif" => run_gif(&request, &mut session, progress, should_cancel),
        "webp" => run_webp(&request, &mut session, progress, should_cancel),
        "webm" => run_webm(&request, &mut session, progress, should_cancel),
        _ => {
            let result = encode(
                &request,
                &request.output,
                &mut session,
                EncodeOptions {
                    include_audio: true,
                },
                progress,
                should_cancel,
            );
            if result.is_err() {
                let _ = std::fs::remove_file(&request.output);
            }
            result.map(|()| request.output.clone())
        }
    };
    if result.is_ok() && should_cancel() {
        let _ = std::fs::remove_file(&request.output);
        crate::system::memory::reclaim_idle_memory();
        return Err("the export was cancelled".to_string());
    }
    crate::system::memory::reclaim_idle_memory();
    result
}

pub(super) struct Session<'a> {
    pub(super) engine: &'a mut Engine,
    pub(super) decoder: &'a VideoDecoder,
    pub(super) camera: Option<&'a VideoDecoder>,
    pub(super) video_segments: &'a [VideoSegment],
    pub(super) dimensions: Dimensions,
    pub(super) fps: u32,
    pub(super) total_frames: u64,
    pub(super) total_duration: f64,
    pub(super) source_duration: f64,
    pub(super) video_frame: Option<Pixmap>,
    pub(super) camera_frame: Option<Pixmap>,
}

#[derive(Clone, Copy)]
pub(super) struct EncodeOptions {
    pub(super) include_audio: bool,
}

pub(super) fn encode(
    request: &Request,
    output: &Path,
    session: &mut Session<'_>,
    options: EncodeOptions,
    progress: &mut dyn FnMut(f32),
    should_cancel: &dyn Fn() -> bool,
) -> Result<(), String> {
    let first_frame_duration = session.engine.first_frame_duration();
    let audio_track = options
        .include_audio
        .then(|| {
            build_audio(
                &request.project,
                &request.state,
                session.source_duration,
                (session.total_duration - first_frame_duration).max(0.0),
            )
        })
        .flatten();
    let mut encoder = Encoder::create(
        output,
        Settings {
            width: session.dimensions.width,
            height: session.dimensions.height,
            frame_rate: session.fps,
            bitrate: bitrate(
                session.dimensions.width,
                session.dimensions.height,
                session.fps,
                &request.state.export_settings.quality_preset,
                session.camera.is_some(),
            ),
            has_audio: audio_track.is_some(),
        },
    )?;

    if let Some(samples) = audio_track {
        const AUDIO_CHUNK_FRAMES: usize = 45 * 1_024;
        let channels = AUDIO_CHANNELS as usize;
        let chunk_samples = AUDIO_CHUNK_FRAMES * channels;
        let start_offset = audio_offset(first_frame_duration);
        let mut emitted_frames = 0_u64;
        for chunk in samples.chunks(chunk_samples) {
            let offset_hns = start_offset.saturating_add(
                (u128::from(emitted_frames) * 10_000_000u128 + u128::from(AUDIO_SAMPLE_RATE / 2))
                    .saturating_div(u128::from(AUDIO_SAMPLE_RATE)) as i64,
            );
            encoder.write_audio(audio::to_bytes(chunk), offset_hns)?;
            emitted_frames = emitted_frames.saturating_add((chunk.len() / channels) as u64);
        }
    }

    for index in 0..session.total_frames {
        if should_cancel() {
            drop(encoder);
            return Err("the export was cancelled".to_string());
        }

        let timeline_time = index as f64 / session.fps as f64;
        let frame = compose_pixmap(session, first_frame_duration, timeline_time)?;
        let mut buffer = encoder.take_reusable_buffer();
        bgra_into(&frame, &mut buffer);
        crate::video::composition::recycle_scratch_pixmap(frame);
        encoder.write_frame(buffer)?;
        progress((index + 1) as f32 / session.total_frames as f32);
    }

    encoder.finish_cancellable(should_cancel)
}

pub(super) fn compose_pixmap(
    session: &mut Session<'_>,
    first_frame_duration: f64,
    timeline_time: f64,
) -> Result<Pixmap, String> {
    let adjusted = (timeline_time - first_frame_duration).max(0.0);
    let video_time = segments::map_timeline_to_video_time(adjusted, session.video_segments)
        .or_else(|| {
            session
                .video_segments
                .last()
                .map(|segment| segment.end_time)
        })
        .unwrap_or(adjusted);

    update_frame_pixmap(session.decoder, video_time, &mut session.video_frame);
    if session.video_frame.is_none() {
        return Err(format!(
            "the recording could not be decoded at {video_time:.2} seconds"
        ));
    }
    match session.camera {
        Some(camera) => update_frame_pixmap(camera, video_time, &mut session.camera_frame),
        None => session.camera_frame = None,
    }

    session
        .engine
        .render_frame_at(
            timeline_time,
            Frames {
                video: session.video_frame.as_ref().map(Pixmap::as_ref),
                camera: session.camera_frame.as_ref().map(Pixmap::as_ref),
            },
            session.dimensions.width,
            session.dimensions.height,
        )
        .ok_or_else(|| "the frame could not be composed".to_string())
}

fn update_frame_pixmap(decoder: &VideoDecoder, time: f64, scratch: &mut Option<Pixmap>) {
    let Some(frame) = decoder.frame_at(time) else {
        *scratch = None;
        return;
    };
    if scratch
        .as_mut()
        .is_some_and(|pixmap| frame.write_to_pixmap(pixmap).is_some())
    {
        return;
    }
    *scratch = frame.to_pixmap();
}

pub(super) fn build_audio(
    project_path: &Path,
    state: &VideoEditorState,
    source_duration: f64,
    audio_duration: f64,
) -> Option<audio::Pcm> {
    let sources = audio_tracks::Sources::resolve(project_path);
    let mut tracks: Vec<audio::Track> = Vec::new();
    let mut decoded_cache: std::collections::HashMap<PathBuf, audio::Pcm> =
        std::collections::HashMap::new();

    for stem in audio_tracks::stems(&sources, state, source_duration) {
        let volume = stem.volume.resolve(state);
        if volume <= 0.0 {
            continue;
        }
        if !decoded_cache.contains_key(&stem.path) {
            let Some(mut samples) = audio::decode(&stem.path) else {
                continue;
            };
            let is_mic = matches!(stem.volume, audio_tracks::VolumeSource::MicAudio)
                || sources.mic.as_deref() == Some(stem.path.as_path());
            if state.audio_style.mic_noise_reduction && is_mic {
                audio::apply_voice_clarity_i16(
                    &mut samples,
                    AUDIO_SAMPLE_RATE,
                    AUDIO_CHANNELS as usize,
                );
            }
            decoded_cache.insert(stem.path.clone(), samples);
        }
        let Some(samples) = decoded_cache.get(&stem.path) else {
            continue;
        };
        tracks.push(audio::Track {
            samples: audio::place(samples, &stem.placement),
            volume,
        });
    }

    let keyboard_volume = audio_tracks::VolumeSource::Keyboard.resolve(state);
    if keyboard_volume > 0.0 {
        if let Some(data) = sidecars::load_keyboard(project_path) {
            if let Some(samples) = keyboard_audio::render(
                &data,
                &state.segments,
                &state.audio_style.keyboard_sound_type,
                audio_duration,
            ) {
                tracks.push(audio::Track {
                    samples,
                    volume: keyboard_volume,
                });
            }
        }
    }

    if tracks.is_empty() {
        return None;
    }
    let frames = (audio_duration * AUDIO_SAMPLE_RATE as f64).round() as usize;
    let mixed = audio::mix(&tracks, frames);
    (mixed.len() >= AUDIO_CHANNELS as usize).then_some(mixed)
}
