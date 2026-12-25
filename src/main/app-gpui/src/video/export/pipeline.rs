use std::path::{Path, PathBuf};

use tiny_skia::Pixmap;

use crate::video::composition::opaque::{bgra_into, bgra_into_serial, rgba_into};
use crate::video::composition::segments::{self, VideoSegment};
use crate::video::composition::{Config, Engine, Frames};
use crate::video::decoder::{DecodedFrame, PendingFrame, VideoDecoder};
use crate::video::encoder::{
    Encoder, Settings, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, UNITS_PER_SECOND,
};
use crate::video::{audio, audio_tracks, keyboard_audio, preview_audio, project, sidecars};
use crate::windows::video_editor::model::VideoEditorState;

const EXPORT_AUDIO_CHUNK_FRAMES: usize = AUDIO_SAMPLE_RATE as usize;
const EXPORT_AUDIO_CHUNK_SAMPLES: usize = EXPORT_AUDIO_CHUNK_FRAMES * AUDIO_CHANNELS as usize;
const PARALLEL_EXPORT_MIN_FRAMES: u64 = 8;
const MAX_PARALLEL_EXPORT_WORKERS: usize = 4;

use super::gif::run_gif;
use super::spec::{
    audio_offset, bitrate, export_dimensions, export_frame_count, frame_rate, Dimensions, Request,
};
use super::webm::run_webm;
use super::webp::run_webp;

struct StagedOutput {
    path: PathBuf,
    committed: bool,
}

impl StagedOutput {
    fn new(destination: &Path) -> Result<Self, String> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);

        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let ext = destination
            .extension()
            .map(|e| e.to_string_lossy())
            .filter(|e| !e.is_empty())
            .unwrap_or(std::borrow::Cow::Borrowed("tmp"));
        let pid = std::process::id();
        let path = loop {
            let seq = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!(".poratake-export-{pid}-{seq}.{ext}"));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(_) => break candidate,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(format!("could not create export staging file: {error}"));
                }
            }
        };
        Ok(Self {
            path,
            committed: false,
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn commit(mut self, destination: &Path) -> Result<PathBuf, String> {
        crate::util::atomic_file::replace(&self.path, destination)
            .map_err(|error| format!("could not save the file: {error}"))?;
        self.committed = true;
        Ok(destination.to_path_buf())
    }
}

impl Drop for StagedOutput {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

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
        last_video_time: None,
        last_camera_time: None,
    };

    let destination = request.output.clone();
    let staged = StagedOutput::new(&destination)?;
    request.output = staged.path().to_path_buf();

    let result = match request.state.export_settings.format.as_str() {
        "gif" => run_gif(&request, &mut session, progress, should_cancel),
        "webp" => run_webp(&request, &mut session, progress, should_cancel),
        "webm" => run_webm(&request, &mut session, progress, should_cancel),
        _ => encode(
            &request,
            &request.output,
            &mut session,
            EncodeOptions {
                include_audio: true,
            },
            progress,
            should_cancel,
        )
        .map(|()| request.output.clone()),
    };
    if let Err(error) = result {
        drop(staged);
        crate::system::memory::reclaim_idle_memory();
        return Err(error);
    }
    if should_cancel() {
        drop(staged);
        crate::system::memory::reclaim_idle_memory();
        return Err("the export was cancelled".to_string());
    }
    let committed = staged.commit(&destination);
    crate::system::memory::reclaim_idle_memory();
    committed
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
    pub(super) video_frame: Option<std::sync::Arc<Pixmap>>,
    pub(super) camera_frame: Option<std::sync::Arc<Pixmap>>,
    pub(super) last_video_time: Option<f64>,
    pub(super) last_camera_time: Option<f64>,
}

struct PendingDecode {
    video_time: f64,
    camera_visible: bool,
    video: Option<PendingFrame>,
    camera: Option<PendingFrame>,
}

fn timeline_video_time(
    video_segments: &[VideoSegment],
    first_frame_duration: f64,
    timeline_time: f64,
) -> f64 {
    let adjusted = (timeline_time - first_frame_duration).max(0.0);
    segments::map_timeline_to_video_time(adjusted, video_segments)
        .or_else(|| video_segments.last().map(|segment| segment.end_time))
        .unwrap_or(adjusted)
}

impl Session<'_> {
    fn start_decode_for_time(
        &self,
        first_frame_duration: f64,
        timeline_time: f64,
        expected_video_time: Option<f64>,
        expected_camera_time: Option<f64>,
    ) -> PendingDecode {
        let video_time =
            timeline_video_time(self.video_segments, first_frame_duration, timeline_time);
        let camera_visible = self.camera.is_some() && self.engine.camera_visible_at(timeline_time);
        let video = if expected_video_time == Some(video_time) {
            None
        } else {
            self.decoder.begin_frame_at(video_time)
        };
        let camera = match self.camera {
            Some(camera) if camera_visible && expected_camera_time != Some(video_time) => {
                camera.begin_frame_at(video_time)
            }
            _ => None,
        };
        PendingDecode {
            video_time,
            camera_visible,
            video,
            camera,
        }
    }

    fn finish_decode(&mut self, pending: PendingDecode) -> Result<(), String> {
        let video_time = pending.video_time;
        if let Some(frame_task) = pending.video {
            store_decoded_frame(frame_task.wait(), &mut self.video_frame);
            self.last_video_time = self.video_frame.is_some().then_some(video_time);
        } else if self.last_video_time != Some(video_time) || self.video_frame.is_none() {
            store_decoded_frame(self.decoder.frame_at(video_time), &mut self.video_frame);
            self.last_video_time = self.video_frame.is_some().then_some(video_time);
        }
        if self.video_frame.is_none() {
            return Err(format!(
                "the recording could not be decoded at {video_time:.2} seconds"
            ));
        }

        if !pending.camera_visible {
            self.camera_frame = None;
            self.last_camera_time = None;
            return Ok(());
        }
        if let Some(camera_task) = pending.camera {
            store_decoded_frame(camera_task.wait(), &mut self.camera_frame);
            self.last_camera_time = self.camera_frame.is_some().then_some(video_time);
        } else if self.last_camera_time != Some(video_time) || self.camera_frame.is_none() {
            if let Some(camera) = self.camera {
                store_decoded_frame(camera.frame_at(video_time), &mut self.camera_frame);
                self.last_camera_time = self.camera_frame.is_some().then_some(video_time);
            }
        }
        Ok(())
    }

    fn advance_overlapped(
        &mut self,
        index: u64,
        first_frame_duration: f64,
        pending: &mut Option<PendingDecode>,
    ) -> Result<f64, String> {
        let current = pending.take().unwrap_or_else(|| {
            let timeline_time = index as f64 / self.fps as f64;
            self.start_decode_for_time(
                first_frame_duration,
                timeline_time,
                self.last_video_time,
                self.last_camera_time,
            )
        });
        self.finish_decode(current)?;
        let timeline_time = index as f64 / self.fps as f64;
        if index + 1 < self.total_frames {
            let next_time = (index + 1) as f64 / self.fps as f64;
            *pending = Some(self.start_decode_for_time(
                first_frame_duration,
                next_time,
                self.last_video_time,
                self.last_camera_time,
            ));
        }
        Ok(timeline_time)
    }

    fn render_current(&mut self, timeline_time: f64) -> Result<Pixmap, String> {
        self.engine
            .render_frame_at(
                timeline_time,
                Frames {
                    video: self.video_frame.as_deref().map(Pixmap::as_ref),
                    camera: self.camera_frame.as_deref().map(Pixmap::as_ref),
                },
                self.dimensions.width,
                self.dimensions.height,
            )
            .ok_or_else(|| "the frame could not be composed".to_string())
    }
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
    let mut audio_mixer = options
        .include_audio
        .then(|| {
            ExportAudioMixer::new(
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
            has_audio: audio_mixer.is_some(),
        },
    )?;

    let staged_audio = encoder.prefers_staged_audio();
    let mut audio_feeder = audio_mixer
        .as_mut()
        .map(|mixer| AudioStreamFeeder::new(mixer, audio_offset(first_frame_duration)));
    if staged_audio {
        if let Some(feeder) = audio_feeder.as_mut() {
            feeder.flush_remaining(&encoder, should_cancel)?;
        }
    }

    let frame_duration_hns = UNITS_PER_SECOND / i64::from(session.fps.max(1));
    let mut written_frames = 0_i64;
    let result = run_composed_frames(
        session,
        first_frame_duration,
        PixelFormat::Bgra,
        &mut |_index, buffer| {
            if !staged_audio {
                if let Some(feeder) = audio_feeder.as_mut() {
                    let target_hns = written_frames
                        .saturating_mul(frame_duration_hns)
                        .saturating_add(UNITS_PER_SECOND);
                    feeder.pump_until(&encoder, target_hns, should_cancel)?;
                }
            }
            encoder.write_frame(buffer)?;
            written_frames += 1;
            Ok(encoder.take_reusable_buffer())
        },
        progress,
        should_cancel,
    );
    if result.is_err() {
        drop(encoder);
        return result;
    }
    if !staged_audio {
        if let Some(feeder) = audio_feeder.as_mut() {
            if let Err(error) = feeder.flush_remaining(&encoder, should_cancel) {
                drop(encoder);
                return Err(error);
            }
        }
    }

    encoder.finish_cancellable(should_cancel)
}

#[derive(Clone, Copy)]
pub(super) enum PixelFormat {
    Bgra,
    OpaqueRgba,
}

fn write_pixmap_bytes(pixmap: &Pixmap, format: PixelFormat, serial: bool, out: &mut Vec<u8>) {
    match format {
        PixelFormat::Bgra if serial => bgra_into_serial(pixmap, out),
        PixelFormat::Bgra => bgra_into(pixmap, out),
        PixelFormat::OpaqueRgba => rgba_into(pixmap, out),
    }
}

pub(super) fn run_composed_frames(
    session: &mut Session<'_>,
    first_frame_duration: f64,
    format: PixelFormat,
    consume_frame: &mut dyn FnMut(u64, Vec<u8>) -> Result<Vec<u8>, String>,
    progress: &mut dyn FnMut(f32),
    should_cancel: &dyn Fn() -> bool,
) -> Result<(), String> {
    let worker_count =
        crate::render::blur::pool_worker_count().clamp(1, MAX_PARALLEL_EXPORT_WORKERS);
    if session.total_frames >= PARALLEL_EXPORT_MIN_FRAMES && worker_count > 1 {
        return run_parallel_frames(
            session,
            first_frame_duration,
            format,
            worker_count,
            consume_frame,
            progress,
            should_cancel,
        );
    }
    let mut reusable = Vec::new();
    let mut index = 0_u64;
    run_overlapped_frames(
        session,
        first_frame_duration,
        &mut |frame| {
            let mut buffer = std::mem::take(&mut reusable);
            write_pixmap_bytes(&frame, format, false, &mut buffer);
            crate::video::composition::recycle_scratch_pixmap(frame);
            reusable = consume_frame(index, buffer)?;
            index += 1;
            Ok(())
        },
        progress,
        should_cancel,
    )
}

struct ComposeJob {
    index: u64,
    timeline_time: f64,
    video: std::sync::Arc<Pixmap>,
    camera: Option<std::sync::Arc<Pixmap>>,
}

struct StopGuard<'a> {
    stop: &'a std::sync::atomic::AtomicBool,
    jobs: &'a smol::channel::Sender<ComposeJob>,
}

impl Drop for StopGuard<'_> {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        self.jobs.close();
    }
}

fn run_parallel_frames(
    session: &mut Session<'_>,
    first_frame_duration: f64,
    format: PixelFormat,
    worker_count: usize,
    consume_frame: &mut dyn FnMut(u64, Vec<u8>) -> Result<Vec<u8>, String>,
    progress: &mut dyn FnMut(f32),
    should_cancel: &dyn Fn() -> bool,
) -> Result<(), String> {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    let total_frames = session.total_frames;
    if total_frames == 0 {
        return Ok(());
    }
    let width = session.dimensions.width;
    let height = session.dimensions.height;
    let max_in_flight = worker_count.saturating_mul(2).max(2);

    let mut pending = Some(session.start_decode_for_time(
        first_frame_duration,
        0.0,
        session.last_video_time,
        session.last_camera_time,
    ));

    if should_cancel() {
        return Err("the export was cancelled".to_string());
    }
    let first_time = session.advance_overlapped(0, first_frame_duration, &mut pending)?;
    let first_pixmap = session.render_current(first_time)?;
    let mut first_buf = Vec::new();
    write_pixmap_bytes(&first_pixmap, format, false, &mut first_buf);
    crate::video::composition::recycle_scratch_pixmap(first_pixmap);
    let first_recycled = consume_frame(0, first_buf)?;
    progress(1.0 / total_frames as f32);
    if total_frames == 1 {
        return Ok(());
    }

    let stop = Arc::new(AtomicBool::new(false));
    let spares: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::with_capacity(max_in_flight)));
    if !first_recycled.is_empty() {
        spares
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(first_recycled);
    }
    let (done_tx, done_rx) = mpsc::channel::<(u64, Result<Vec<u8>, String>)>();

    let mut ready: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
    let mut next_to_write = 1_u64;
    let mut in_flight = 0_usize;

    std::thread::scope(|scope| {
        let (job_tx, job_rx) = smol::channel::bounded::<ComposeJob>(max_in_flight);
        let _stop_guard = StopGuard {
            stop: &stop,
            jobs: &job_tx,
        };
        for _ in 0..worker_count {
            let mut worker_engine = session.engine.fork_for_worker();
            let job_rx = job_rx.clone();
            let stop = stop.clone();
            let spares = spares.clone();
            let done_tx = done_tx.clone();
            scope.spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let Ok(job) = job_rx.recv_blocking() else {
                        break;
                    };
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        worker_engine
                            .render_frame_at(
                                job.timeline_time,
                                Frames {
                                    video: Some(job.video.as_ref().as_ref()),
                                    camera: job.camera.as_deref().map(Pixmap::as_ref),
                                },
                                width,
                                height,
                            )
                            .ok_or_else(|| "the frame could not be composed".to_string())
                            .map(|pixmap| {
                                let mut buffer = spares
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .pop()
                                    .unwrap_or_default();
                                write_pixmap_bytes(&pixmap, format, true, &mut buffer);
                                crate::video::composition::recycle_scratch_pixmap(pixmap);
                                buffer
                            })
                    }))
                    .unwrap_or_else(|_| Err("composition worker panicked".to_string()));
                    let _ = done_tx.send((job.index, rendered));
                }
            });
        }
        drop(done_tx);

        let drain_one = |ready: &mut BTreeMap<u64, Vec<u8>>,
                         next_to_write: &mut u64,
                         in_flight: &mut usize,
                         consume_frame: &mut dyn FnMut(u64, Vec<u8>) -> Result<Vec<u8>, String>,
                         progress: &mut dyn FnMut(f32)|
         -> Result<(), String> {
            let (frame_index, frame_result) = done_rx
                .recv()
                .map_err(|_| "composition worker stopped unexpectedly".to_string())?;
            *in_flight = in_flight.saturating_sub(1);
            let buffer = frame_result?;
            ready.insert(frame_index, buffer);
            while let Some(ordered) = ready.remove(next_to_write) {
                if should_cancel() {
                    return Err("the export was cancelled".to_string());
                }
                let recycled = consume_frame(*next_to_write, ordered)?;
                if !recycled.is_empty() {
                    spares
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(recycled);
                }
                *next_to_write += 1;
                progress(*next_to_write as f32 / total_frames as f32);
            }
            Ok(())
        };

        let mut outcome: Result<(), String> = Ok(());
        for index in 1..total_frames {
            if should_cancel() {
                outcome = Err("the export was cancelled".to_string());
                break;
            }
            while in_flight + ready.len() >= max_in_flight {
                if should_cancel() {
                    outcome = Err("the export was cancelled".to_string());
                    break;
                }
                if let Err(error) = drain_one(
                    &mut ready,
                    &mut next_to_write,
                    &mut in_flight,
                    consume_frame,
                    progress,
                ) {
                    outcome = Err(error);
                    break;
                }
            }
            if outcome.is_err() {
                break;
            }

            let timeline_time =
                match session.advance_overlapped(index, first_frame_duration, &mut pending) {
                    Ok(time) => time,
                    Err(error) => {
                        outcome = Err(error);
                        break;
                    }
                };
            let video = session.video_frame.clone().expect("video frame present");
            let camera = session.camera_frame.clone();
            if job_tx
                .send_blocking(ComposeJob {
                    index,
                    timeline_time,
                    video,
                    camera,
                })
                .is_err()
            {
                outcome = Err("composition worker stopped unexpectedly".to_string());
                break;
            }
            in_flight += 1;
        }
        job_tx.close();

        if outcome.is_ok() {
            while in_flight > 0 {
                if should_cancel() {
                    outcome = Err("the export was cancelled".to_string());
                    break;
                }
                if let Err(error) = drain_one(
                    &mut ready,
                    &mut next_to_write,
                    &mut in_flight,
                    consume_frame,
                    progress,
                ) {
                    outcome = Err(error);
                    break;
                }
            }
        }

        stop.store(true, Ordering::Release);
        drop(pending);
        outcome
    })
}

fn run_overlapped_frames(
    session: &mut Session<'_>,
    first_frame_duration: f64,
    write_frame: &mut dyn FnMut(Pixmap) -> Result<(), String>,
    progress: &mut dyn FnMut(f32),
    should_cancel: &dyn Fn() -> bool,
) -> Result<(), String> {
    let mut pending = (session.total_frames > 0).then(|| {
        session.start_decode_for_time(
            first_frame_duration,
            0.0,
            session.last_video_time,
            session.last_camera_time,
        )
    });

    for index in 0..session.total_frames {
        if should_cancel() {
            drop(pending);
            return Err("the export was cancelled".to_string());
        }
        let timeline_time =
            session.advance_overlapped(index, first_frame_duration, &mut pending)?;
        let frame = session.render_current(timeline_time)?;
        write_frame(frame)?;
        progress((index + 1) as f32 / session.total_frames as f32);
    }

    drop(pending);
    Ok(())
}

struct AudioStreamFeeder<'a> {
    mixer: &'a mut ExportAudioMixer,
    base_offset: i64,
    frame_offset: usize,
    total_frames: usize,
    chunk: Vec<i16>,
}

impl<'a> AudioStreamFeeder<'a> {
    fn new(mixer: &'a mut ExportAudioMixer, base_offset: i64) -> Self {
        let channels = AUDIO_CHANNELS as usize;
        let total_frames = mixer.total_samples() / channels;
        Self {
            mixer,
            base_offset,
            frame_offset: 0,
            total_frames,
            chunk: Vec::with_capacity(EXPORT_AUDIO_CHUNK_SAMPLES),
        }
    }

    fn time_for_frame(&self, frame_index: usize) -> i64 {
        self.base_offset.saturating_add(
            (u128::from(frame_index as u64) * (UNITS_PER_SECOND as u128)
                + u128::from(AUDIO_SAMPLE_RATE / 2))
            .saturating_div(u128::from(AUDIO_SAMPLE_RATE)) as i64,
        )
    }

    fn pump_until(
        &mut self,
        encoder: &Encoder,
        target_time_hns: i64,
        should_cancel: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let channels = AUDIO_CHANNELS as usize;
        while self.frame_offset < self.total_frames {
            let time = self.time_for_frame(self.frame_offset);
            if time > target_time_hns {
                break;
            }
            if should_cancel() {
                return Err("the export was cancelled".to_string());
            }
            let take_frames =
                (self.total_frames - self.frame_offset).min(EXPORT_AUDIO_CHUNK_FRAMES);
            self.chunk.resize(take_frames * channels, 0);
            self.mixer
                .render_chunk(self.frame_offset * channels, &mut self.chunk);
            encoder.write_audio(audio::to_bytes(&self.chunk), time)?;
            self.frame_offset += take_frames;
        }
        Ok(())
    }

    fn flush_remaining(
        &mut self,
        encoder: &Encoder,
        should_cancel: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        self.pump_until(encoder, i64::MAX, should_cancel)
    }
}

#[cfg(test)]
pub(super) fn compose_pixmap(
    session: &mut Session<'_>,
    first_frame_duration: f64,
    timeline_time: f64,
) -> Result<Pixmap, String> {
    let video_time =
        timeline_video_time(session.video_segments, first_frame_duration, timeline_time);

    if session.last_video_time != Some(video_time) || session.video_frame.is_none() {
        store_decoded_frame(
            session.decoder.frame_at(video_time),
            &mut session.video_frame,
        );
        session.last_video_time = session.video_frame.is_some().then_some(video_time);
    }
    if session.video_frame.is_none() {
        return Err(format!(
            "the recording could not be decoded at {video_time:.2} seconds"
        ));
    }
    match session.camera {
        Some(camera) if session.engine.camera_visible_at(timeline_time) => {
            if session.last_camera_time != Some(video_time) || session.camera_frame.is_none() {
                store_decoded_frame(camera.frame_at(video_time), &mut session.camera_frame);
                session.last_camera_time = session.camera_frame.is_some().then_some(video_time);
            }
        }
        _ => {
            session.camera_frame = None;
            session.last_camera_time = None;
        }
    }

    session.render_current(timeline_time)
}

fn store_decoded_frame(frame: Option<DecodedFrame>, scratch: &mut Option<std::sync::Arc<Pixmap>>) {
    let Some(frame) = frame else {
        *scratch = None;
        return;
    };
    if let Some(existing) = scratch.as_mut().and_then(std::sync::Arc::get_mut) {
        if frame.write_to_pixmap(existing).is_some() {
            return;
        }
    }
    *scratch = frame.to_pixmap().map(std::sync::Arc::new);
}

pub(super) struct ExportAudioMixer {
    stems: Vec<(preview_audio::SharedPcmReader, f32)>,
    total_samples: usize,
    scratch: Vec<i16>,
    accumulator: Vec<f32>,
}

impl ExportAudioMixer {
    pub(super) fn new(
        project_path: &Path,
        state: &VideoEditorState,
        source_duration: f64,
        audio_duration: f64,
    ) -> Option<Self> {
        let sources = audio_tracks::Sources::resolve(project_path);
        let mut decoded_cache: std::collections::HashMap<PathBuf, preview_audio::AudioBuffer> =
            std::collections::HashMap::new();
        let grouped = preview_audio::group_stems(
            audio_tracks::stems(&sources, state, source_duration),
            sources.mic.as_deref(),
            state.audio_style.mic_noise_reduction,
            &mut decoded_cache,
            |volume| volume.resolve(state) > 0.0,
        );
        let mut stems: Vec<(preview_audio::SharedPcmReader, f32)> = grouped
            .into_iter()
            .filter_map(|stem| {
                let volume = stem.volume.resolve(state).clamp(0.0, 4.0) as f32;
                (volume > 0.0).then(|| {
                    (
                        preview_audio::SharedPcm::stream_from_shared(stem.samples),
                        volume,
                    )
                })
            })
            .collect();

        let keyboard_volume = audio_tracks::VolumeSource::Keyboard
            .resolve(state)
            .clamp(0.0, 4.0) as f32;
        if keyboard_volume > 0.0 {
            if let Some(data) = sidecars::load_keyboard(project_path) {
                if let Some(timeline) = keyboard_audio::KeyboardTimeline::build(
                    &data,
                    &state.segments,
                    &state.audio_style.keyboard_sound_type,
                    audio_duration,
                ) {
                    stems.push((
                        preview_audio::SharedPcm::stream_from_keyboard(timeline),
                        keyboard_volume,
                    ));
                }
            }
        }

        if stems.is_empty() {
            return None;
        }
        let frames = (audio_duration * AUDIO_SAMPLE_RATE as f64).round() as usize;
        if frames == 0 {
            return None;
        }
        Some(Self {
            stems,
            total_samples: frames * AUDIO_CHANNELS as usize,
            scratch: Vec::new(),
            accumulator: Vec::new(),
        })
    }

    pub(super) fn total_samples(&self) -> usize {
        self.total_samples
    }

    pub(super) fn render_chunk(&mut self, start_sample: usize, out: &mut [i16]) {
        if out.is_empty() {
            return;
        }
        let len = out.len();
        self.accumulator.clear();
        self.accumulator.resize(len, 0.0);
        self.scratch.resize(len, 0);
        for (reader, volume) in &mut self.stems {
            let volume = *volume;
            if volume == 0.0 {
                continue;
            }
            reader.read_samples(start_sample, &mut self.scratch[..len]);
            for (acc, &sample) in self.accumulator.iter_mut().zip(&self.scratch[..len]) {
                *acc += f32::from(sample) * volume;
            }
        }
        for (dst, value) in out.iter_mut().zip(&self.accumulator) {
            *dst = value.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        }
    }
}

#[cfg(test)]
pub(super) fn build_audio(
    project_path: &Path,
    state: &VideoEditorState,
    source_duration: f64,
    audio_duration: f64,
) -> Option<audio::Pcm> {
    let mut mixer = ExportAudioMixer::new(project_path, state, source_duration, audio_duration)?;
    let total_samples = mixer.total_samples();
    let mut out = vec![0_i16; total_samples];
    let mut offset = 0usize;
    while offset < total_samples {
        let end = (offset + EXPORT_AUDIO_CHUNK_SAMPLES).min(total_samples);
        mixer.render_chunk(offset, &mut out[offset..end]);
        offset = end;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::decoder::VideoInfo;
    use crate::windows::video_editor::model::Segment;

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
                let mut bgra = Vec::with_capacity((width * height * 4) as usize);
                for _ in 0..(width * height) {
                    bgra.extend_from_slice(&[value, value.wrapping_add(40), 180, 255]);
                }
                bgra
            },
        )
    }

    #[test]
    fn overlapped_decode_matches_compose_pixmap_across_speeds_first_frame_and_camera() {
        let decoder = test_decoder(64, 36, 2.0);
        let camera = test_decoder(32, 32, 2.0);
        let mut state = VideoEditorState {
            source_duration: Some(2.0),
            segments: vec![
                Segment {
                    id: "seg-slow".into(),
                    original_start: 0.0,
                    original_end: 0.5,
                    trim_min_start: 0.0,
                    trim_max_end: 2.0,
                    speed: Some(0.5),
                },
                Segment {
                    id: "seg-fast".into(),
                    original_start: 0.8,
                    original_end: 1.4,
                    trim_min_start: 0.0,
                    trim_max_end: 2.0,
                    speed: Some(2.0),
                },
            ],
            ..VideoEditorState::default()
        };
        state.wallpaper.enabled = false;
        state.first_frame.enabled = true;
        state.camera_segments = vec![crate::windows::video_editor::model::CameraSegment {
            id: "cam-1".into(),
            start_time: 0.3,
            end_time: 0.9,
        }];
        let video_segments = segments::to_video_segments(&state.segments);
        let mut seq_config = Config::new(64.0, 36.0, state.clone());
        seq_config.fps = 10.0;
        let mut pipe_config = Config::new(64.0, 36.0, state.clone());
        pipe_config.fps = 10.0;
        let mut seq_engine = Engine::new(seq_config);
        let mut pipe_engine = Engine::new(pipe_config);
        let total_duration = seq_engine.total_duration();
        let total_frames = export_frame_count(total_duration, 10);
        let first_frame_duration = seq_engine.first_frame_duration();

        let mut seq_session = Session {
            engine: &mut seq_engine,
            decoder: &decoder,
            camera: Some(&camera),
            video_segments: &video_segments,
            dimensions: Dimensions {
                width: 64,
                height: 36,
                scale: 1.0,
            },
            fps: 10,
            total_frames,
            total_duration,
            source_duration: 2.0,
            video_frame: None,
            camera_frame: None,
            last_video_time: None,
            last_camera_time: None,
        };
        let mut pipe_session = Session {
            engine: &mut pipe_engine,
            decoder: &decoder,
            camera: Some(&camera),
            video_segments: &video_segments,
            dimensions: Dimensions {
                width: 64,
                height: 36,
                scale: 1.0,
            },
            fps: 10,
            total_frames,
            total_duration,
            source_duration: 2.0,
            video_frame: None,
            camera_frame: None,
            last_video_time: None,
            last_camera_time: None,
        };

        let mut pending = (total_frames > 0)
            .then(|| pipe_session.start_decode_for_time(first_frame_duration, 0.0, None, None));
        for index in 0..total_frames {
            let time = index as f64 / 10.0;
            let expected = compose_pixmap(&mut seq_session, first_frame_duration, time).unwrap();
            let current = pending.take().unwrap();
            pipe_session.finish_decode(current).unwrap();
            if index + 1 < total_frames {
                pending = Some(pipe_session.start_decode_for_time(
                    first_frame_duration,
                    (index + 1) as f64 / 10.0,
                    pipe_session.last_video_time,
                    pipe_session.last_camera_time,
                ));
            }
            let actual = pipe_session.render_current(time).unwrap();
            assert_eq!(actual.data(), expected.data(), "frame {index} mismatch");
        }
    }

    fn test_session<'a>(
        engine: &'a mut Engine,
        decoder: &'a VideoDecoder,
        camera: Option<&'a VideoDecoder>,
        video_segments: &'a [VideoSegment],
        width: u32,
        height: u32,
        fps: u32,
        source_duration: f64,
    ) -> Session<'a> {
        let total_duration = engine.total_duration();
        Session {
            engine,
            decoder,
            camera,
            video_segments,
            dimensions: Dimensions {
                width,
                height,
                scale: 1.0,
            },
            fps,
            total_frames: export_frame_count(total_duration, fps),
            total_duration,
            source_duration,
            video_frame: None,
            camera_frame: None,
            last_video_time: None,
            last_camera_time: None,
        }
    }

    #[test]
    fn export_audio_mixer_chunked_matches_build_audio() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("ExportAudio.poratake");
        std::fs::create_dir(&project).unwrap();
        let samples: Vec<i16> = (0..AUDIO_SAMPLE_RATE as usize * 3)
            .flat_map(|f| {
                let s = ((f as f64 * 440.0 * std::f64::consts::TAU / f64::from(AUDIO_SAMPLE_RATE))
                    .sin()
                    * 10_000.0) as i16;
                [s, -s]
            })
            .collect();
        let wav = audio::encode_wav(&samples, AUDIO_SAMPLE_RATE, AUDIO_CHANNELS as u16);
        std::fs::write(project::system_audio_path(&project), wav).unwrap();
        let state = VideoEditorState {
            source_duration: Some(1.5),
            segments: vec![Segment::spanning(1.5)],
            ..VideoEditorState::default()
        };
        let full = build_audio(&project, &state, 1.5, 1.5).expect("full audio");
        let mut mixer = ExportAudioMixer::new(&project, &state, 1.5, 1.5).expect("mixer");
        let mut chunked = vec![0_i16; mixer.total_samples()];
        let mut offset = 0usize;
        while offset < chunked.len() {
            let end = (offset + 12_345).min(chunked.len());
            mixer.render_chunk(offset, &mut chunked[offset..end]);
            offset = end;
        }
        assert_eq!(chunked, full);
    }

    #[test]
    fn cancelling_overlapped_export_stops_and_drops_pending_decode() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let decoder = test_decoder(64, 36, 1.0);
        let state = VideoEditorState {
            source_duration: Some(1.0),
            segments: vec![Segment::spanning(1.0)],
            ..VideoEditorState::default()
        };
        let video_segments = segments::to_video_segments(&state.segments);
        let mut config = Config::new(64.0, 36.0, state.clone());
        config.fps = 10.0;
        let mut engine = Engine::new(config);
        let mut session = test_session(
            &mut engine,
            &decoder,
            None,
            &video_segments,
            64,
            36,
            10,
            1.0,
        );
        let cancelled = AtomicBool::new(false);
        let mut written_frames = 0_usize;
        let result = run_overlapped_frames(
            &mut session,
            0.0,
            &mut |_| {
                written_frames += 1;
                Ok(())
            },
            &mut |_| {
                cancelled.store(true, Ordering::Release);
            },
            &|| cancelled.load(Ordering::Acquire),
        );
        assert_eq!(result, Err("the export was cancelled".to_string()));
        assert_eq!(written_frames, 1);
    }

    #[test]
    fn parallel_export_matches_single_threaded_composition_bit_for_bit() {
        let decoder = test_decoder(96, 54, 1.5);
        let camera = test_decoder(48, 48, 1.5);
        let mut state = VideoEditorState {
            source_duration: Some(1.5),
            segments: vec![
                Segment {
                    id: "seg-1".into(),
                    original_start: 0.0,
                    original_end: 0.6,
                    trim_min_start: 0.0,
                    trim_max_end: 1.5,
                    speed: Some(1.5),
                },
                Segment {
                    id: "seg-2".into(),
                    original_start: 0.6,
                    original_end: 1.4,
                    trim_min_start: 0.0,
                    trim_max_end: 1.5,
                    speed: None,
                },
            ],
            ..VideoEditorState::default()
        };
        state.camera_style.visible = true;
        state.camera_segments = vec![crate::windows::video_editor::model::CameraSegment {
            id: "cam-1".into(),
            start_time: 0.2,
            end_time: 0.9,
        }];
        state.zoom_segments = vec![crate::windows::video_editor::model::ZoomSegment {
            id: "zoom-1".into(),
            start_time: 0.2,
            end_time: 0.8,
            zoom_level: 1.6,
            focus_point: Some(crate::windows::video_editor::model::FocusPoint { x: 0.35, y: 0.6 }),
            ..Default::default()
        }];
        state.wallpaper = crate::windows::video_editor::styles::VideoWallpaperSettings {
            enabled: true,
            padding: 8.0,
            gradient: Some(serde_json::json!({
                "id": "ocean",
                "colors": ["#0ea5e9", "#2563eb"],
                "angle": 135
            })),
            ..Default::default()
        };
        let video_segments = segments::to_video_segments(&state.segments);
        let mut config = Config::new(96.0, 54.0, state.clone());
        config.fps = 12.0;
        let mut seq_engine = Engine::new(config);
        let first_frame_duration = 0.25;
        let mut seq_session = test_session(
            &mut seq_engine,
            &decoder,
            Some(&camera),
            &video_segments,
            96,
            54,
            12,
            1.5,
        );
        let mut expected = Vec::new();
        run_overlapped_frames(
            &mut seq_session,
            first_frame_duration,
            &mut |pixmap| {
                let mut buf = Vec::new();
                bgra_into(&pixmap, &mut buf);
                expected.push(buf);
                Ok(())
            },
            &mut |_| {},
            &|| false,
        )
        .expect("sequential export");

        let mut par_config = Config::new(96.0, 54.0, state);
        par_config.fps = 12.0;
        let mut par_engine = Engine::new(par_config);
        let mut par_session = test_session(
            &mut par_engine,
            &decoder,
            Some(&camera),
            &video_segments,
            96,
            54,
            12,
            1.5,
        );
        let mut actual = Vec::new();
        let mut progress_steps = Vec::new();
        let mut recycle_pool = Vec::new();
        run_parallel_frames(
            &mut par_session,
            first_frame_duration,
            PixelFormat::Bgra,
            3,
            &mut |_index, buf| {
                actual.push(buf.clone());
                recycle_pool.push(buf);
                Ok(recycle_pool.pop().unwrap_or_default())
            },
            &mut |p| progress_steps.push(p),
            &|| false,
        )
        .expect("parallel export");

        assert_eq!(actual.len(), expected.len());
        assert_eq!(actual, expected);
        assert_eq!(progress_steps.len(), expected.len());
        assert!(progress_steps.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn cancelling_and_errors_in_parallel_export_stop_cleanly() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let decoder = test_decoder(64, 36, 1.0);
        let state = VideoEditorState {
            source_duration: Some(1.0),
            segments: vec![Segment::spanning(1.0)],
            ..VideoEditorState::default()
        };
        let video_segments = segments::to_video_segments(&state.segments);
        let make_engine = || {
            let mut config = Config::new(64.0, 36.0, state.clone());
            config.fps = 12.0;
            Engine::new(config)
        };

        let mut engine = make_engine();
        let mut session = test_session(
            &mut engine,
            &decoder,
            None,
            &video_segments,
            64,
            36,
            12,
            1.0,
        );
        let cancelled = AtomicBool::new(false);
        let mut written = 0_usize;
        let result = run_parallel_frames(
            &mut session,
            0.0,
            PixelFormat::Bgra,
            3,
            &mut |_, _| {
                written += 1;
                cancelled.store(true, Ordering::Release);
                Ok(Vec::new())
            },
            &mut |_| {},
            &|| cancelled.load(Ordering::Acquire),
        );
        assert_eq!(result, Err("the export was cancelled".to_string()));
        assert!(written >= 1);

        let mut engine = make_engine();
        let mut session = test_session(
            &mut engine,
            &decoder,
            None,
            &video_segments,
            64,
            36,
            12,
            1.0,
        );
        let err = run_parallel_frames(
            &mut session,
            0.0,
            PixelFormat::Bgra,
            3,
            &mut |_, _| Err("disk full".to_string()),
            &mut |_| {},
            &|| false,
        )
        .unwrap_err();
        assert_eq!(err, "disk full");

        let mut engine = make_engine();
        let mut session = test_session(
            &mut engine,
            &decoder,
            None,
            &video_segments,
            64,
            36,
            12,
            1.0,
        );
        let mut seen = 0_usize;
        let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = run_parallel_frames(
                &mut session,
                0.0,
                PixelFormat::Bgra,
                3,
                &mut |_, _| {
                    seen += 1;
                    if seen == 3 {
                        panic!("boom");
                    }
                    Ok(Vec::new())
                },
                &mut |_| {},
                &|| false,
            );
        }));
        assert!(panic_res.is_err());

        let mut engine = make_engine();
        let mut session = test_session(
            &mut engine,
            &decoder,
            None,
            &video_segments,
            64,
            36,
            12,
            1.0,
        );
        session.total_frames = 0;
        assert!(run_parallel_frames(
            &mut session,
            0.0,
            PixelFormat::Bgra,
            3,
            &mut |_, _| Ok(Vec::new()),
            &mut |_| {},
            &|| false,
        )
        .is_ok());
    }

    #[test]
    fn staged_output_exclusively_reserves_and_cleans_up_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("out.mp4");
        let first = StagedOutput::new(&destination).expect("first stage");
        let second = StagedOutput::new(&destination).expect("second stage");
        assert_ne!(first.path(), second.path());
        assert!(first.path().is_file());
        assert!(second.path().is_file());
        let first_path = first.path().to_path_buf();
        let second_path = second.path().to_path_buf();
        drop(first);
        drop(second);
        assert!(!first_path.exists());
        assert!(!second_path.exists());
    }
}
