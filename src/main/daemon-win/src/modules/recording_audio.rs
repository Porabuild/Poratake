use super::audio_device_watch::AudioDeviceWatcher;
use super::recorder_types::{RecorderError, RecordingConfig, StagedAsset};
use crate::com::MtaGuard;
use crate::mf::{create_attributes, wide_path};
use poratake_daemon_common::audio_dsp::{
    FADE_FRAMES, StereoResampler, apply_fade_in, soft_limit, soft_limit_i32_to_i16,
};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_EVENT, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK, DEVICE_STATE_ACTIVE,
    EDataFlow, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eCapture, eMultimedia, eRender,
};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFByteStream, IMFSinkWriter, MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
    MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_SINK_WRITER_DISABLE_THROTTLING, MF_VERSION, MFAudioFormat_AAC, MFAudioFormat_Float,
    MFAudioFormat_PCM, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFCreateSinkWriterFromURL, MFMediaType_Audio, MFSTARTUP_FULL, MFShutdown, MFStartup,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::PCWSTR;

pub(super) const HNS_PER_SECOND: i64 = 10_000_000;
const AAC_SAMPLE_RATE: u32 = 48_000;
const AAC_CHANNELS: u32 = 2;
const AAC_BIT_RATE: u32 = 192_000;
const AAC_BITS_PER_SAMPLE: u32 = 16;
const AAC_BLOCK_ALIGN: u32 = AAC_CHANNELS * AAC_BITS_PER_SAMPLE / 8;
const CAPTURE_WAIT_MS: u32 = 100;
const SILENCE_CHUNK_FRAMES: u32 = 4_096;
const AAC_FRAME_FRAMES: u64 = 1_024;
const MIX_LATENCY_FRAMES: u64 = 9_600;
const JITTER_DEADBAND_HNS: i64 = 50_000;
const WASAPI_BUFFER_DURATION_HNS: i64 = 2_000_000;
const MAX_MIXER_STAGING_FRAMES: usize = 480_000;
const MAX_PENDING_AUDIO_BYTES: usize = 16 * 1024 * 1024;
const SYSTEM_AUDIO_FILE: &str = "system.m4a";
const MICROPHONE_AUDIO_FILE: &str = "mic.m4a";
const IDLE_COMMAND_WAIT: Duration = Duration::from_millis(CAPTURE_WAIT_MS as u64);
const RECONFIGURE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
pub(super) enum AudioKind {
    System,
    Microphone,
}

impl AudioKind {
    fn label(self) -> &'static str {
        match self {
            Self::System => "system audio",
            Self::Microphone => "microphone",
        }
    }

    fn flow(self) -> EDataFlow {
        match self {
            Self::System => eRender,
            Self::Microphone => eCapture,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::System => 0,
            Self::Microphone => 1,
        }
    }
}

#[derive(Clone, Default, Debug, Eq, PartialEq)]
pub struct AudioDevice {
    pub id: Option<String>,
    pub name: Option<String>,
}

impl AudioDevice {
    fn follows_default(&self) -> bool {
        microphone_selectors(self.id.as_deref(), self.name.as_deref()) == [None, None]
    }
}

enum AudioCommand {
    Reconfigure(Option<AudioDevice>, Sender<Result<(), RecorderError>>),
    Stop(f64),
    Abort,
}

#[derive(Clone, Default)]
struct AudioClockState {
    origin: Option<i64>,
    pauses: Vec<(i64, i64)>,
    pause_start: Option<i64>,
}

impl AudioClockState {
    fn sync(&mut self, source_time: i64) {
        if self.origin.is_none() {
            self.origin = Some(source_time);
        }
    }

    fn pause(&mut self, source_time: i64) {
        if self.pause_start.is_none() {
            self.pause_start = Some(source_time);
        }
    }

    fn resume(&mut self, source_time: i64) {
        let Some(start) = self.pause_start.take() else {
            return;
        };
        self.pauses.push((start, source_time.max(start)));
    }

    fn visible_segments(
        &self,
        packet_start: i64,
        frame_count: u32,
        sample_rate: u32,
    ) -> Vec<AudioSegment> {
        let Some(origin) = self.origin else {
            return Vec::new();
        };
        let packet_duration = frames_to_hns(frame_count, sample_rate);
        let packet_end = packet_start.saturating_add(packet_duration);
        if packet_end <= origin {
            return Vec::new();
        }

        let mut pauses = self.pauses.clone();
        if let Some(start) = self.pause_start {
            pauses.push((start, i64::MAX));
        }
        pauses.sort_unstable_by_key(|pause| pause.0);

        let mut ranges = Vec::new();
        let mut cursor = packet_start.max(origin);
        for (pause_start, pause_end) in &pauses {
            if *pause_end <= cursor {
                continue;
            }
            if *pause_start >= packet_end {
                break;
            }
            if *pause_start > cursor {
                ranges.push((cursor, (*pause_start).min(packet_end)));
            }
            cursor = cursor.max(*pause_end);
            if cursor >= packet_end {
                break;
            }
        }
        if cursor < packet_end {
            ranges.push((cursor, packet_end));
        }

        ranges
            .into_iter()
            .filter_map(|(start, end)| {
                let first_frame =
                    hns_to_frames_ceil(start.saturating_sub(packet_start), sample_rate)
                        .min(frame_count);
                let end_frame = hns_to_frames_floor(end.saturating_sub(packet_start), sample_rate)
                    .min(frame_count);
                if end_frame <= first_frame {
                    return None;
                }
                let actual_source =
                    packet_start.saturating_add(frames_to_hns(first_frame, sample_rate));
                Some(AudioSegment {
                    first_frame,
                    frame_count: end_frame - first_frame,
                    timestamp: self.map_source(actual_source, origin),
                })
            })
            .collect()
    }

    fn map_source(&self, source_time: i64, origin: i64) -> i64 {
        let mut pause_duration = 0_i64;
        for (start, end) in &self.pauses {
            if *start >= source_time {
                continue;
            }
            pause_duration = pause_duration
                .saturating_add((*end).min(source_time).saturating_sub((*start).max(origin)));
        }
        source_time
            .saturating_sub(origin)
            .saturating_sub(pause_duration)
            .max(0)
    }
}

struct AudioSegment {
    first_frame: u32,
    frame_count: u32,
    timestamp: i64,
}

pub struct MuxedAudioChunk {
    pub timestamp_hns: i64,
    pub duration_hns: i64,
    pub frames: u32,
    pub pcm16: Vec<u8>,
}

#[derive(Default)]
struct MixerTrackState {
    active: bool,
    last_end_frame: u64,
}

pub(super) struct MuxedAudioMixer {
    emitted_frames: u64,
    staging: VecDeque<(i32, i32)>,
    tracks: [MixerTrackState; 2],
}

impl MuxedAudioMixer {
    pub(super) fn new() -> Self {
        Self {
            emitted_frames: 0,
            staging: VecDeque::new(),
            tracks: [MixerTrackState::default(), MixerTrackState::default()],
        }
    }

    pub(super) fn set_active(&mut self, kind: AudioKind, active: bool) {
        let track = &mut self.tracks[kind.index()];
        if active && !track.active {
            track.last_end_frame = track.last_end_frame.max(self.emitted_frames);
        }
        track.active = active;
    }

    pub(super) fn push_silence(&mut self, kind: AudioKind, timestamp_hns: i64, frames: u32) {
        if frames == 0 {
            return;
        }
        let raw_start = hns_to_frames_round_u64(timestamp_hns, AAC_SAMPLE_RATE);
        let track = &mut self.tracks[kind.index()];
        let start_frame =
            if track.last_end_frame > 0 && raw_start.abs_diff(track.last_end_frame) <= 1 {
                track.last_end_frame
            } else {
                raw_start
            };
        track.last_end_frame = track
            .last_end_frame
            .max(start_frame.saturating_add(u64::from(frames)));
    }

    pub(super) fn push_pcm(&mut self, kind: AudioKind, timestamp_hns: i64, pcm16: &[u8]) {
        let frame_count = (pcm16.len() / AAC_BLOCK_ALIGN as usize) as u64;
        if frame_count == 0 {
            return;
        }
        let raw_start = hns_to_frames_round_u64(timestamp_hns, AAC_SAMPLE_RATE);
        let track = &mut self.tracks[kind.index()];
        let mut start_frame =
            if track.last_end_frame > 0 && raw_start.abs_diff(track.last_end_frame) <= 1 {
                track.last_end_frame
            } else {
                raw_start
            };
        let mut skip_frames = 0_u64;
        if start_frame < track.last_end_frame {
            skip_frames = track.last_end_frame - start_frame;
            start_frame = track.last_end_frame;
        }
        if start_frame < self.emitted_frames {
            let delta = self.emitted_frames - start_frame;
            skip_frames = skip_frames.saturating_add(delta);
            start_frame = self.emitted_frames;
        }
        if skip_frames >= frame_count {
            track.last_end_frame = track
                .last_end_frame
                .max(raw_start.saturating_add(frame_count));
            return;
        }

        let write_frames = frame_count - skip_frames;
        let start_offset = (start_frame - self.emitted_frames) as usize;
        if start_offset >= MAX_MIXER_STAGING_FRAMES {
            return;
        }
        let clamped_write = (write_frames as usize).min(MAX_MIXER_STAGING_FRAMES - start_offset);
        let needed = start_offset + clamped_write;
        if self.staging.len() < needed {
            self.staging.resize(needed, (0, 0));
        }

        for index in 0..clamped_write {
            let byte_offset = (skip_frames as usize + index) * AAC_BLOCK_ALIGN as usize;
            let left = i16::from_le_bytes([pcm16[byte_offset], pcm16[byte_offset + 1]]);
            let right = i16::from_le_bytes([pcm16[byte_offset + 2], pcm16[byte_offset + 3]]);
            let slot = &mut self.staging[start_offset + index];
            slot.0 = slot.0.saturating_add(i32::from(left));
            slot.1 = slot.1.saturating_add(i32::from(right));
        }
        track.last_end_frame = track
            .last_end_frame
            .max(start_frame.saturating_add(clamped_write as u64));
    }

    pub(super) fn drain_chunks(
        &mut self,
        timeline_hns: i64,
        flush_all: bool,
    ) -> Vec<MuxedAudioChunk> {
        let target_frame = hns_to_frames_round_u64(timeline_hns, AAC_SAMPLE_RATE);
        let emit_until = if flush_all {
            target_frame
        } else {
            let active_watermark = self
                .tracks
                .iter()
                .filter(|track| track.active)
                .map(|track| track.last_end_frame)
                .min();
            match active_watermark {
                Some(min_watermark) => min_watermark
                    .max(target_frame.saturating_sub(MIX_LATENCY_FRAMES))
                    .min(target_frame),
                None => target_frame,
            }
        };

        let mut chunks = Vec::new();
        while self.emitted_frames < emit_until {
            let remaining = emit_until - self.emitted_frames;
            let chunk_frames = if flush_all {
                remaining.min(u64::from(SILENCE_CHUNK_FRAMES)) as u32
            } else {
                let aligned = (remaining / AAC_FRAME_FRAMES) * AAC_FRAME_FRAMES;
                if aligned == 0 {
                    break;
                }
                aligned.min(u64::from(SILENCE_CHUNK_FRAMES)) as u32
            };
            let mut pcm16 = Vec::with_capacity(chunk_frames as usize * AAC_BLOCK_ALIGN as usize);
            for _ in 0..chunk_frames {
                let (left_sum, right_sum) = self.staging.pop_front().unwrap_or((0, 0));
                let left = soft_limit_i32_to_i16(left_sum);
                let right = soft_limit_i32_to_i16(right_sum);
                pcm16.extend_from_slice(&left.to_le_bytes());
                pcm16.extend_from_slice(&right.to_le_bytes());
            }
            let timestamp_hns = u64_frames_to_hns_round(self.emitted_frames, AAC_SAMPLE_RATE);
            let next_emitted = self.emitted_frames.saturating_add(u64::from(chunk_frames));
            let end_hns = u64_frames_to_hns_round(next_emitted, AAC_SAMPLE_RATE);
            let duration_hns = end_hns.saturating_sub(timestamp_hns).max(1);
            self.emitted_frames = next_emitted;
            chunks.push(MuxedAudioChunk {
                timestamp_hns,
                duration_hns,
                frames: chunk_frames,
                pcm16,
            });
        }
        if flush_all {
            self.staging.clear();
        }
        chunks
    }
}

enum AudioOutputMode {
    SeparateFiles { parent: PathBuf },
    Muxed(Arc<Mutex<MuxedAudioMixer>>),
    MuxedDisabled,
}

enum AudioTrackTarget {
    File(PathBuf),
    Muxed(Arc<Mutex<MuxedAudioMixer>>),
}

pub struct AudioCaptureSet {
    mode: AudioOutputMode,
    clock: Arc<Mutex<AudioClockState>>,
    system: Option<AudioTrack>,
    microphone: Option<AudioTrack>,
}

impl AudioCaptureSet {
    pub fn start(config: &RecordingConfig) -> Result<Self, RecorderError> {
        let mode = if config.mux_audio {
            AudioOutputMode::Muxed(Arc::new(Mutex::new(MuxedAudioMixer::new())))
        } else {
            let parent = config
                .output_path
                .parent()
                .ok_or_else(|| {
                    RecorderError::configuration("Recording output has no parent directory")
                })?
                .to_path_buf();
            AudioOutputMode::SeparateFiles { parent }
        };
        Self::start_with_mode(config, mode)
    }

    pub fn start_instant_replay(config: &RecordingConfig) -> Result<Self, RecorderError> {
        let mode = if config.mux_audio {
            AudioOutputMode::Muxed(Arc::new(Mutex::new(MuxedAudioMixer::new())))
        } else {
            AudioOutputMode::MuxedDisabled
        };
        Self::start_with_mode(config, mode)
    }

    fn start_with_mode(
        config: &RecordingConfig,
        mode: AudioOutputMode,
    ) -> Result<Self, RecorderError> {
        let mut set = Self {
            mode,
            clock: Arc::new(Mutex::new(AudioClockState::default())),
            system: None,
            microphone: None,
        };

        if let Err(error) = set.open_initial_tracks(config) {
            set.abort_tracks();
            return Err(error);
        }

        Ok(set)
    }

    fn open_initial_tracks(&mut self, config: &RecordingConfig) -> Result<(), RecorderError> {
        if config.include_audio {
            self.set_system_audio(true)?;
        }
        if !config.mic_enabled {
            return Ok(());
        }
        self.set_microphone(Some(AudioDevice {
            id: config.mic_device_id.clone(),
            name: config.mic_device_name.clone(),
        }))
    }

    pub fn sync_with_first_frame(&self, source_time: i64) {
        if let Ok(mut clock) = self.clock.lock() {
            clock.sync(source_time);
        }
    }

    pub fn pause(&self, source_time: i64) {
        if let Ok(mut clock) = self.clock.lock() {
            clock.pause(source_time);
        }
    }

    pub fn resume(&self, source_time: i64) {
        if let Ok(mut clock) = self.clock.lock() {
            clock.resume(source_time);
        }
    }

    pub fn set_microphone(&mut self, device: Option<AudioDevice>) -> Result<(), RecorderError> {
        if let Some(track) = &self.microphone {
            return track.reconfigure(device);
        }

        let Some(device) = device else {
            return Ok(());
        };
        self.microphone =
            Some(self.open_track(AudioKind::Microphone, MICROPHONE_AUDIO_FILE, device)?);
        Ok(())
    }

    pub fn set_system_audio(&mut self, enabled: bool) -> Result<(), RecorderError> {
        if let Some(track) = &self.system {
            return track.reconfigure(enabled.then(AudioDevice::default));
        }

        if !enabled {
            return Ok(());
        }
        self.system =
            Some(self.open_track(AudioKind::System, SYSTEM_AUDIO_FILE, AudioDevice::default())?);
        Ok(())
    }

    fn open_track(
        &self,
        kind: AudioKind,
        file_name: &str,
        device: AudioDevice,
    ) -> Result<AudioTrack, RecorderError> {
        let target = match &self.mode {
            AudioOutputMode::SeparateFiles { parent } => {
                AudioTrackTarget::File(parent.join(file_name))
            }
            AudioOutputMode::Muxed(mixer) => AudioTrackTarget::Muxed(mixer.clone()),
            AudioOutputMode::MuxedDisabled => {
                return Err(RecorderError::invalid_state(
                    "Cannot enable audio while Instant Replay is running without an audio stream",
                ));
            }
        };
        AudioTrack::start(kind, target, device, self.clock.clone())
    }

    pub fn drain_muxed_chunks(&self, timeline_hns: i64, flush_all: bool) -> Vec<MuxedAudioChunk> {
        let AudioOutputMode::Muxed(mixer) = &self.mode else {
            return Vec::new();
        };
        let Ok(mut mixer) = mixer.lock() else {
            return Vec::new();
        };
        mixer.drain_chunks(timeline_hns, flush_all)
    }

    pub fn try_error(&self) -> Option<RecorderError> {
        self.tracks().find_map(AudioTrack::try_error)
    }

    pub fn finish(
        mut self,
        duration: f64,
        end_timestamp_hns: i64,
    ) -> Result<AudioAssetPaths, RecorderError> {
        if let Some(track) = &self.system {
            track.request_stop(duration);
        }
        if let Some(track) = &self.microphone {
            track.request_stop(duration);
        }
        let system = self.system.take().map(AudioTrack::wait_for_finish);
        let microphone = self.microphone.take().map(AudioTrack::wait_for_finish);
        let system_audio = transpose_track(system);
        let microphone_audio = transpose_track(microphone);
        match (system_audio, microphone_audio) {
            (Ok(system_audio), Ok(microphone_audio)) => {
                let final_muxed_chunks = self.drain_muxed_chunks(end_timestamp_hns, true);
                Ok(AudioAssetPaths {
                    system_audio,
                    microphone_audio,
                    final_muxed_chunks,
                })
            }
            (Err(error), Ok(Some(asset))) => {
                let _ = std::fs::remove_file(asset.temporary_path);
                Err(error)
            }
            (Ok(Some(asset)), Err(error)) => {
                let _ = std::fs::remove_file(asset.temporary_path);
                Err(error)
            }
            (Err(error), _) | (_, Err(error)) => Err(error),
        }
    }

    pub fn abort(mut self) {
        self.abort_tracks();
    }

    fn abort_tracks(&mut self) {
        if let Some(track) = self.system.take() {
            track.abort();
        }
        if let Some(track) = self.microphone.take() {
            track.abort();
        }
    }

    fn tracks(&self) -> impl Iterator<Item = &AudioTrack> {
        self.system.iter().chain(self.microphone.iter())
    }
}

pub struct AudioAssetPaths {
    pub system_audio: Option<StagedAsset>,
    pub microphone_audio: Option<StagedAsset>,
    pub final_muxed_chunks: Vec<MuxedAudioChunk>,
}

fn transpose_track(
    result: Option<Result<Option<StagedAsset>, RecorderError>>,
) -> Result<Option<StagedAsset>, RecorderError> {
    match result {
        Some(result) => result,
        None => Ok(None),
    }
}

struct AudioTrack {
    commands: Sender<AudioCommand>,
    completion: Receiver<Result<Option<StagedAsset>, RecorderError>>,
    health: Receiver<RecorderError>,
    thread: Option<JoinHandle<()>>,
}

impl AudioTrack {
    fn start(
        kind: AudioKind,
        target: AudioTrackTarget,
        device: AudioDevice,
        clock: Arc<Mutex<AudioClockState>>,
    ) -> Result<Self, RecorderError> {
        let (command_sender, command_receiver) = std::sync::mpsc::channel();
        let (ready_sender, ready_receiver) = std::sync::mpsc::channel();
        let (completion_sender, completion_receiver) = std::sync::mpsc::channel();
        let (health_sender, health_receiver) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            run_audio_worker(
                kind,
                target,
                device,
                command_receiver,
                ready_sender,
                completion_sender,
                health_sender,
                clock,
            );
        });

        match ready_receiver.recv() {
            Ok(Ok(())) => Ok(Self {
                commands: command_sender,
                completion: completion_receiver,
                health: health_receiver,
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.join();
                Err(RecorderError::start(format!(
                    "{} capture worker did not start",
                    kind.label()
                )))
            }
        }
    }

    fn reconfigure(&self, device: Option<AudioDevice>) -> Result<(), RecorderError> {
        let (response_sender, response_receiver) = std::sync::mpsc::channel();
        self.commands
            .send(AudioCommand::Reconfigure(device, response_sender))
            .map_err(|_| RecorderError::capture("Audio capture worker is unavailable"))?;
        response_receiver
            .recv_timeout(RECONFIGURE_TIMEOUT)
            .map_err(|_| RecorderError::capture("Audio device did not switch in time"))?
    }

    fn request_stop(&self, duration: f64) {
        let _ = self.commands.send(AudioCommand::Stop(duration));
    }

    fn try_error(&self) -> Option<RecorderError> {
        match self.health.try_recv() {
            Ok(error) => Some(error),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(RecorderError::capture(
                "Audio capture health channel disconnected",
            )),
        }
    }

    fn wait_for_finish(mut self) -> Result<Option<StagedAsset>, RecorderError> {
        let result = self.completion.recv().map_err(|_| {
            RecorderError::stop("Audio capture worker stopped without finalizing its asset")
        })?;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        result
    }

    fn abort(mut self) {
        let _ = self.commands.send(AudioCommand::Abort);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for AudioTrack {
    fn drop(&mut self) {
        if self.thread.is_none() {
            return;
        }
        let _ = self.commands.send(AudioCommand::Abort);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run_audio_worker(
    kind: AudioKind,
    target: AudioTrackTarget,
    device: AudioDevice,
    commands: Receiver<AudioCommand>,
    ready: Sender<Result<(), RecorderError>>,
    completion: Sender<Result<Option<StagedAsset>, RecorderError>>,
    health: Sender<RecorderError>,
    clock: Arc<Mutex<AudioClockState>>,
) {
    let _apartment = match MtaGuard::enter() {
        Ok(apartment) => apartment,
        Err(error) => {
            let failure = RecorderError::start(format!(
                "Failed to initialize {} capture: {error}",
                kind.label()
            ));
            let _ = ready.send(Err(failure.clone()));
            let _ = completion.send(Err(failure));
            return;
        }
    };

    let watcher = match watch_devices(kind) {
        Ok(watcher) => watcher,
        Err(error) => {
            let _ = ready.send(Err(error.clone()));
            let _ = completion.send(Err(error));
            return;
        }
    };
    let mut capture = match WasapiCapture::new(kind, device.id.as_deref(), device.name.as_deref()) {
        Ok(capture) => capture,
        Err(error) => {
            let _ = ready.send(Err(error.clone()));
            let _ = completion.send(Err(error));
            return;
        }
    };
    let sink = match target {
        AudioTrackTarget::File(output_path) => match AudioEncoder::new(&output_path) {
            Ok(encoder) => AudioSink::File(encoder),
            Err(error) => {
                let _ = ready.send(Err(error.clone()));
                let _ = completion.send(Err(error));
                return;
            }
        },
        AudioTrackTarget::Muxed(mixer) => AudioSink::Muxed { kind, mixer },
    };

    if let Err(error) = capture.start() {
        let _ = ready.send(Err(error.clone()));
        let _ = completion.send(Err(error));
        sink.abort();
        return;
    }

    let mut processor = AudioProcessor::new(sink, capture.format, clock);
    processor.set_active(true);
    let _ = ready.send(Ok(()));
    let mut capture = Some(capture);
    let mut selected = Some(device);
    let mut fatal = false;
    let result = loop {
        match receive_audio_command(&commands, capture.is_some()) {
            Ok(Some(AudioCommand::Reconfigure(device, response))) => {
                let result = apply_reconfigure_command(
                    device,
                    &mut capture,
                    &mut selected,
                    &mut processor,
                    |target| open_wasapi_capture(kind, target),
                );
                let _ = response.send(result);
                continue;
            }
            Ok(Some(AudioCommand::Stop(duration))) => {
                drop(capture.take());
                break processor.finish(duration);
            }
            Ok(Some(AudioCommand::Abort)) => {
                drop(capture.take());
                processor.abort();
                break Err(RecorderError::stop("Audio recording was aborted"));
            }
            Ok(None) => {}
            Err(error) => {
                drop(capture.take());
                processor.abort();
                fatal = true;
                break Err(error);
            }
        }

        if let Some(device) = &selected
            && should_reopen(device, capture.is_some(), &watcher)
        {
            let _ = reconfigure_capture(kind, Some(device.clone()), &mut capture, &mut processor);
            continue;
        }

        let Some(active) = capture.as_ref() else {
            continue;
        };

        let wait = unsafe { WaitForSingleObject(active.event.handle, CAPTURE_WAIT_MS) };
        if !should_drain(wait) {
            drop(capture.take());
            processor.abort();
            fatal = true;
            break Err(RecorderError::capture(format!(
                "{} capture event failed",
                kind.label()
            )));
        }
        match active.drain(&mut processor) {
            Ok(()) => {}
            Err(DrainError::DeviceLost) => {
                capture = None;
                processor.set_active(false);
                let _ = reconfigure_capture(kind, selected.clone(), &mut capture, &mut processor);
            }
            Err(DrainError::Processing(error)) => {
                drop(capture.take());
                processor.abort();
                fatal = true;
                break Err(error);
            }
        }
    };

    if fatal && let Err(error) = &result {
        let _ = health.send(error.clone());
    }
    let _ = completion.send(result);
}

fn receive_audio_command(
    commands: &Receiver<AudioCommand>,
    is_capturing: bool,
) -> Result<Option<AudioCommand>, RecorderError> {
    if is_capturing {
        return match commands.try_recv() {
            Ok(command) => Ok(Some(command)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(audio_controller_disconnected()),
        };
    }

    match commands.recv_timeout(IDLE_COMMAND_WAIT) {
        Ok(command) => Ok(Some(command)),
        Err(RecvTimeoutError::Timeout) => Ok(None),
        Err(RecvTimeoutError::Disconnected) => Err(audio_controller_disconnected()),
    }
}

fn audio_controller_disconnected() -> RecorderError {
    RecorderError::stop("Audio recording controller disconnected")
}

fn device_enumerator() -> Result<IMMDeviceEnumerator, RecorderError> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|error| {
        RecorderError::configuration(format!("Failed to open Windows audio devices: {error}"))
    })
}

fn watch_devices(kind: AudioKind) -> Result<AudioDeviceWatcher, RecorderError> {
    AudioDeviceWatcher::register(device_enumerator()?, kind.flow()).map_err(|error| {
        RecorderError::configuration(format!("Failed to watch Windows audio devices: {error}"))
    })
}

fn should_reopen(device: &AudioDevice, is_capturing: bool, watcher: &AudioDeviceWatcher) -> bool {
    if is_capturing {
        return device.follows_default() && watcher.take_default_change();
    }
    watcher.take_change()
}

fn should_drain(wait: WAIT_EVENT) -> bool {
    matches!(wait, WAIT_OBJECT_0 | WAIT_TIMEOUT)
}

fn reconfigure_with<C, F>(
    device: Option<AudioDevice>,
    capture: &mut Option<C>,
    processor: &mut AudioProcessor,
    open: F,
) -> Result<(), RecorderError>
where
    F: FnOnce(&AudioDevice) -> Result<(C, AudioFormat), RecorderError>,
{
    let Some(device) = device else {
        *capture = None;
        processor.set_active(false);
        return Ok(());
    };

    let (active, format) = open(&device)?;
    *capture = None;
    processor.set_active(false);
    processor.switch_format(format);
    processor.set_active(true);
    *capture = Some(active);
    Ok(())
}

fn apply_reconfigure_command<C, F>(
    device: Option<AudioDevice>,
    capture: &mut Option<C>,
    selected: &mut Option<AudioDevice>,
    processor: &mut AudioProcessor,
    open: F,
) -> Result<(), RecorderError>
where
    F: FnOnce(&AudioDevice) -> Result<(C, AudioFormat), RecorderError>,
{
    let result = reconfigure_with(device.clone(), capture, processor, open);
    if result.is_ok() {
        *selected = device;
    }
    result
}

fn open_wasapi_capture(
    kind: AudioKind,
    device: &AudioDevice,
) -> Result<(WasapiCapture, AudioFormat), RecorderError> {
    let mut active = WasapiCapture::new(kind, device.id.as_deref(), device.name.as_deref())?;
    active.start()?;
    let format = active.format;
    Ok((active, format))
}

fn reconfigure_capture(
    kind: AudioKind,
    device: Option<AudioDevice>,
    capture: &mut Option<WasapiCapture>,
    processor: &mut AudioProcessor,
) -> Result<(), RecorderError> {
    reconfigure_with(device, capture, processor, |target| {
        open_wasapi_capture(kind, target)
    })
}

#[derive(Clone, Copy)]
pub(super) struct AudioFormat {
    pub(super) sample_rate: u32,
    pub(super) channels: u32,
    pub(super) bits_per_sample: u32,
    pub(super) valid_bits_per_sample: u32,
    pub(super) block_align: u32,
    pub(super) channel_mask: Option<u32>,
    pub(super) floating_point: bool,
}

enum DrainError {
    DeviceLost,
    Processing(RecorderError),
}

struct WasapiCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: OwnedHandle,
    format: AudioFormat,
    started: bool,
}

impl WasapiCapture {
    fn new(
        kind: AudioKind,
        device_id: Option<&str>,
        device_name: Option<&str>,
    ) -> Result<Self, RecorderError> {
        let enumerator = device_enumerator()?;
        let device = select_device(&enumerator, kind, device_id, device_name)?;
        let client: IAudioClient =
            unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|error| {
                RecorderError::configuration(format!(
                    "Failed to open {} device: {error}",
                    kind.label()
                ))
            })?;
        let mix_format = unsafe { client.GetMixFormat() }.map_err(|error| {
            RecorderError::configuration(format!("Failed to read {} format: {error}", kind.label()))
        })?;
        if mix_format.is_null() {
            return Err(RecorderError::configuration(format!(
                "{} device did not provide a capture format",
                kind.label()
            )));
        }

        let format = unsafe { parse_audio_format(mix_format) };
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | if matches!(kind, AudioKind::System) {
                AUDCLNT_STREAMFLAGS_LOOPBACK
            } else {
                0
            };
        let initialize = unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                WASAPI_BUFFER_DURATION_HNS,
                0,
                mix_format,
                None,
            )
        };
        unsafe {
            CoTaskMemFree(Some(mix_format as *const c_void));
        }
        let format = format?;
        initialize.map_err(|error| {
            RecorderError::configuration(format!(
                "Failed to initialize {} capture: {error}",
                kind.label()
            ))
        })?;

        let event = OwnedHandle::new(
            unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.map_err(|error| {
                RecorderError::capture(format!(
                    "Failed to create {} capture event: {error}",
                    kind.label()
                ))
            })?,
        );
        unsafe { client.SetEventHandle(event.handle) }.map_err(|error| {
            RecorderError::capture(format!(
                "Failed to attach {} capture event: {error}",
                kind.label()
            ))
        })?;
        let capture: IAudioCaptureClient = unsafe { client.GetService() }.map_err(|error| {
            RecorderError::capture(format!(
                "Failed to open {} capture client: {error}",
                kind.label()
            ))
        })?;

        Ok(Self {
            client,
            capture,
            event,
            format,
            started: false,
        })
    }

    fn start(&mut self) -> Result<(), RecorderError> {
        unsafe { self.client.Start() }.map_err(|error| {
            RecorderError::start(format!("Failed to start Windows audio capture: {error}"))
        })?;
        self.started = true;
        Ok(())
    }

    fn stop(&mut self) {
        if !self.started {
            return;
        }
        unsafe {
            let _ = self.client.Stop();
        }
        self.started = false;
    }

    fn drain(&self, processor: &mut AudioProcessor) -> Result<(), DrainError> {
        loop {
            let packet_size =
                unsafe { self.capture.GetNextPacketSize() }.map_err(|_| DrainError::DeviceLost)?;
            if packet_size == 0 {
                return Ok(());
            }

            let mut data = std::ptr::null_mut();
            let mut frames = 0;
            let mut flags = 0;
            let mut device_position = 0;
            let mut qpc_position = 0;
            unsafe {
                self.capture.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    Some(&mut device_position),
                    Some(&mut qpc_position),
                )
            }
            .map_err(|_| DrainError::DeviceLost)?;

            let result = processor.process(AudioPacket {
                data,
                frames,
                flags,
                qpc_position: qpc_position.min(i64::MAX as u64) as i64,
            });
            let release =
                unsafe { self.capture.ReleaseBuffer(frames) }.map_err(|_| DrainError::DeviceLost);
            result.map_err(DrainError::Processing)?;
            release?;
        }
    }
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) struct OwnedHandle {
    pub(super) handle: HANDLE,
}

impl OwnedHandle {
    pub(super) fn new(handle: HANDLE) -> Self {
        Self { handle }
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

pub(super) fn select_device(
    enumerator: &IMMDeviceEnumerator,
    kind: AudioKind,
    device_id: Option<&str>,
    device_name: Option<&str>,
) -> Result<IMMDevice, RecorderError> {
    if matches!(kind, AudioKind::System) {
        return unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }.map_err(
            |error| {
                RecorderError::configuration(format!(
                    "No active system audio output is available: {error}"
                ))
            },
        );
    }

    for selector in microphone_selectors(device_id, device_name)
        .into_iter()
        .flatten()
    {
        match selector {
            MicrophoneSelector::Id(device_id) => {
                let wide = wide_string(device_id);
                let device = unsafe { enumerator.GetDevice(PCWSTR(wide.as_ptr())) };
                if let Ok(device) = device
                    && unsafe { device.GetState() }.is_ok_and(|state| state == DEVICE_STATE_ACTIVE)
                {
                    return Ok(device);
                }
            }
            MicrophoneSelector::Name(device_name) => {
                let device = find_device_by_name(enumerator, device_name)?;
                if let Some(device) = device {
                    return Ok(device);
                }
            }
        }
    }

    unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eMultimedia) }.map_err(|error| {
        RecorderError::configuration(format!("No active microphone is available: {error}"))
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MicrophoneSelector<'a> {
    Id(&'a str),
    Name(&'a str),
}

fn microphone_selectors<'a>(
    device_id: Option<&'a str>,
    device_name: Option<&'a str>,
) -> [Option<MicrophoneSelector<'a>>; 2] {
    [
        device_id
            .filter(|value| !value.trim().is_empty())
            .map(MicrophoneSelector::Id),
        device_name
            .filter(|value| !value.trim().is_empty())
            .map(MicrophoneSelector::Name),
    ]
}

fn find_device_by_name(
    enumerator: &IMMDeviceEnumerator,
    requested_name: &str,
) -> Result<Option<IMMDevice>, RecorderError> {
    let collection = unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) }
        .map_err(|error| {
            RecorderError::configuration(format!("Failed to list microphones: {error}"))
        })?;
    let count = unsafe { collection.GetCount() }.map_err(|error| {
        RecorderError::configuration(format!("Failed to count microphones: {error}"))
    })?;
    let requested = requested_name.to_lowercase();
    let mut partial = None;

    for index in 0..count {
        let device = unsafe { collection.Item(index) }.map_err(|error| {
            RecorderError::configuration(format!("Failed to inspect microphone: {error}"))
        })?;
        let Ok(Some(name)) = device_friendly_name(&device) else {
            continue;
        };
        let candidate = name.to_lowercase();
        if candidate == requested {
            return Ok(Some(device));
        }
        if partial.is_none() && (candidate.contains(&requested) || requested.contains(&candidate)) {
            partial = Some(device);
        }
    }
    Ok(partial)
}

fn device_friendly_name(device: &IMMDevice) -> Result<Option<String>, RecorderError> {
    let store = unsafe { device.OpenPropertyStore(STGM_READ) }.map_err(|error| {
        RecorderError::configuration(format!("Failed to open microphone properties: {error}"))
    })?;
    let mut value = unsafe { store.GetValue(&PKEY_Device_FriendlyName) }.map_err(|error| {
        RecorderError::configuration(format!("Failed to read microphone name: {error}"))
    })?;
    let text = unsafe { PropVariantToStringAlloc(&value) };
    unsafe {
        let _ = PropVariantClear(&mut value);
    }
    let text = match text {
        Ok(text) => text,
        Err(_) => return Ok(None),
    };
    let result = if text.0.is_null() {
        None
    } else {
        unsafe { text.to_string() }.ok()
    };
    unsafe {
        CoTaskMemFree(Some(text.0 as *const c_void));
    }
    Ok(result)
}

pub(super) unsafe fn parse_audio_format(
    format: *const WAVEFORMATEX,
) -> Result<AudioFormat, RecorderError> {
    let wave = unsafe { std::ptr::read_unaligned(format) };
    if wave.nSamplesPerSec == 0 || wave.nChannels == 0 || wave.nBlockAlign == 0 {
        return Err(RecorderError::configuration(
            "Audio device reported an invalid capture format",
        ));
    }

    let mut floating_point = wave.wFormatTag == 3;
    let mut channel_mask = None;
    let mut valid_bits_per_sample = u32::from(wave.wBitsPerSample);
    if wave.wFormatTag == 0xfffe && usize::from(wave.cbSize) >= 22 {
        let extensible = format as *const WAVEFORMATEXTENSIBLE;
        let subtype =
            unsafe { std::ptr::read_unaligned(std::ptr::addr_of!((*extensible).SubFormat)) };
        let mask =
            unsafe { std::ptr::read_unaligned(std::ptr::addr_of!((*extensible).dwChannelMask)) };
        let samples =
            unsafe { std::ptr::read_unaligned(std::ptr::addr_of!((*extensible).Samples)) };
        floating_point = subtype == MFAudioFormat_Float;
        if subtype != MFAudioFormat_Float && subtype != MFAudioFormat_PCM {
            return Err(RecorderError::configuration(
                "Audio device uses an unsupported capture sample format",
            ));
        }
        channel_mask = Some(mask);
        let valid_bits = unsafe { samples.wValidBitsPerSample };
        if valid_bits > 0 {
            valid_bits_per_sample = u32::from(valid_bits);
        }
    } else if wave.wFormatTag != 1 && wave.wFormatTag != 3 {
        return Err(RecorderError::configuration(
            "Audio device uses an unsupported capture sample format",
        ));
    }
    if floating_point && wave.wBitsPerSample != 32 {
        return Err(RecorderError::configuration(
            "Audio device uses an unsupported floating-point format",
        ));
    }
    if !floating_point && !matches!(wave.wBitsPerSample, 8 | 16 | 24 | 32) {
        return Err(RecorderError::configuration(
            "Audio device uses an unsupported PCM sample width",
        ));
    }
    if valid_bits_per_sample == 0 || valid_bits_per_sample > u32::from(wave.wBitsPerSample) {
        return Err(RecorderError::configuration(
            "Audio device reported invalid sample precision",
        ));
    }
    if wave.nBlockAlign % wave.nChannels != 0 {
        return Err(RecorderError::configuration(
            "Audio device reported invalid channel alignment",
        ));
    }
    let bytes_per_channel = u32::from(wave.nBlockAlign) / u32::from(wave.nChannels);
    if bytes_per_channel < u32::from(wave.wBitsPerSample).div_ceil(8) {
        return Err(RecorderError::configuration(
            "Audio device reported invalid sample alignment",
        ));
    }

    Ok(AudioFormat {
        sample_rate: wave.nSamplesPerSec,
        channels: u32::from(wave.nChannels),
        bits_per_sample: u32::from(wave.wBitsPerSample),
        valid_bits_per_sample,
        block_align: u32::from(wave.nBlockAlign),
        channel_mask,
        floating_point,
    })
}

#[derive(Clone, Copy)]
struct AudioPacket {
    data: *mut u8,
    frames: u32,
    flags: u32,
    qpc_position: i64,
}

struct BufferedAudioPacket {
    data: Vec<u8>,
    frames: u32,
    flags: u32,
    qpc_position: i64,
}

enum AudioSink {
    File(AudioEncoder),
    Muxed {
        kind: AudioKind,
        mixer: Arc<Mutex<MuxedAudioMixer>>,
    },
}

impl AudioSink {
    fn set_active(&self, active: bool) {
        if let Self::Muxed { kind, mixer } = self
            && let Ok(mut mixer) = mixer.lock()
        {
            mixer.set_active(*kind, active);
        }
    }

    fn write_silence(&mut self, frames: u32, timestamp: i64) -> Result<(), RecorderError> {
        match self {
            Self::File(encoder) => encoder.write_silence(frames, timestamp),
            Self::Muxed { kind, mixer } => {
                let mut mixer = mixer
                    .lock()
                    .map_err(|_| RecorderError::capture("Audio mixer is unavailable"))?;
                mixer.push_silence(*kind, timestamp, frames);
                Ok(())
            }
        }
    }

    fn write(&self, data: &[u8], frames: u32, timestamp: i64) -> Result<(), RecorderError> {
        match self {
            Self::File(encoder) => encoder.write(data, frames, timestamp),
            Self::Muxed { kind, mixer } => {
                let mut mixer = mixer
                    .lock()
                    .map_err(|_| RecorderError::capture("Audio mixer is unavailable"))?;
                mixer.push_pcm(*kind, timestamp, data);
                Ok(())
            }
        }
    }

    fn finish(self) -> Result<Option<StagedAsset>, RecorderError> {
        match self {
            Self::File(encoder) => encoder.finish().map(Some),
            Self::Muxed { kind, mixer } => {
                if let Ok(mut mixer) = mixer.lock() {
                    mixer.set_active(kind, false);
                }
                Ok(None)
            }
        }
    }

    fn abort(self) {
        match self {
            Self::File(encoder) => encoder.abort(),
            Self::Muxed { kind, mixer } => {
                if let Ok(mut mixer) = mixer.lock() {
                    mixer.set_active(kind, false);
                }
            }
        }
    }
}

struct AudioProcessor {
    sink: Option<AudioSink>,
    format: AudioFormat,
    clock: Arc<Mutex<AudioClockState>>,
    emitted_frames: u64,
    last_source_end: Option<i64>,
    pending: VecDeque<BufferedAudioPacket>,
    pending_bytes: usize,
    pcm_scratch: Vec<u8>,
    stereo_scratch: Vec<(f32, f32)>,
    resampled_scratch: Vec<(f32, f32)>,
    resampler: StereoResampler,
    fade_in_remaining: usize,
}

impl AudioProcessor {
    fn new(sink: AudioSink, format: AudioFormat, clock: Arc<Mutex<AudioClockState>>) -> Self {
        Self {
            sink: Some(sink),
            format,
            clock,
            emitted_frames: 0,
            last_source_end: None,
            pending: VecDeque::new(),
            pending_bytes: 0,
            pcm_scratch: Vec::new(),
            stereo_scratch: Vec::new(),
            resampled_scratch: Vec::new(),
            resampler: StereoResampler::new(format.sample_rate, AAC_SAMPLE_RATE),
            fade_in_remaining: 0,
        }
    }

    fn expected_time_hns(&self) -> i64 {
        u64_frames_to_hns_round(self.emitted_frames, AAC_SAMPLE_RATE)
    }

    fn set_active(&self, active: bool) {
        if let Some(sink) = self.sink.as_ref() {
            sink.set_active(active);
        }
    }

    fn switch_format(&mut self, format: AudioFormat) {
        self.format = format;
        self.last_source_end = None;
        self.pending.clear();
        self.pending_bytes = 0;
        self.resampler
            .reconfigure(format.sample_rate, AAC_SAMPLE_RATE);
        self.fade_in_remaining = FADE_FRAMES;
    }

    fn process(&mut self, packet: AudioPacket) -> Result<(), RecorderError> {
        if packet.frames == 0 {
            return Ok(());
        }
        let clock = self
            .clock
            .lock()
            .map_err(|_| RecorderError::capture("Audio timeline is unavailable"))?
            .clone();
        if clock.origin.is_none() {
            self.buffer_pending(packet)?;
            return Ok(());
        }
        self.flush_pending_with_clock(&clock)?;
        self.process_with_clock(packet, &clock)
    }

    fn process_with_clock(
        &mut self,
        packet: AudioPacket,
        clock: &AudioClockState,
    ) -> Result<(), RecorderError> {
        let timestamp_error = packet.flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0;
        let packet_start = if timestamp_error {
            self.last_source_end.unwrap_or(packet.qpc_position)
        } else {
            packet.qpc_position
        };
        self.last_source_end = Some(
            packet_start.saturating_add(frames_to_hns(packet.frames, self.format.sample_rate)),
        );
        let segments = clock.visible_segments(packet_start, packet.frames, self.format.sample_rate);
        let silent = packet.flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
        let discontinuity = packet.flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0;

        for segment in segments {
            let expected = self.expected_time_hns();
            let delta = segment.timestamp.saturating_sub(expected);
            if discontinuity {
                self.resampler.reset();
                self.fade_in_remaining = FADE_FRAMES;
                if delta > 0 {
                    self.fill_until(segment.timestamp)?;
                }
            } else if delta > JITTER_DEADBAND_HNS {
                self.resampler.reset();
                self.fill_until(segment.timestamp)?;
                self.fade_in_remaining = FADE_FRAMES;
            }
            let effective_discontinuity = discontinuity || delta.abs() > JITTER_DEADBAND_HNS;
            self.write_segment(&packet, segment, silent, effective_discontinuity)?;
        }
        Ok(())
    }

    fn buffer_pending(&mut self, packet: AudioPacket) -> Result<(), RecorderError> {
        let silent = packet.flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
        let length = usize::try_from(packet.frames)
            .unwrap_or(usize::MAX)
            .checked_mul(self.format.block_align as usize)
            .ok_or_else(|| RecorderError::capture("Captured audio packet is too large"))?;
        let data = if silent {
            Vec::new()
        } else {
            if packet.data.is_null() {
                return Err(RecorderError::capture("Captured audio packet is invalid"));
            }
            unsafe { std::slice::from_raw_parts(packet.data, length) }.to_vec()
        };
        self.pending_bytes = self.pending_bytes.saturating_add(data.len());
        self.pending.push_back(BufferedAudioPacket {
            data,
            frames: packet.frames,
            flags: packet.flags,
            qpc_position: packet.qpc_position,
        });
        while self.pending_bytes > MAX_PENDING_AUDIO_BYTES {
            let Some(oldest) = self.pending.pop_front() else {
                break;
            };
            self.pending_bytes = self.pending_bytes.saturating_sub(oldest.data.len());
        }
        Ok(())
    }

    fn flush_pending(&mut self) -> Result<(), RecorderError> {
        let clock = self
            .clock
            .lock()
            .map_err(|_| RecorderError::capture("Audio timeline is unavailable"))?
            .clone();
        self.flush_pending_with_clock(&clock)
    }

    fn flush_pending_with_clock(&mut self, clock: &AudioClockState) -> Result<(), RecorderError> {
        let pending = std::mem::take(&mut self.pending);
        self.pending_bytes = 0;
        for mut buffered in pending {
            let data = if buffered.data.is_empty() {
                std::ptr::null_mut()
            } else {
                buffered.data.as_mut_ptr()
            };
            self.process_with_clock(
                AudioPacket {
                    data,
                    frames: buffered.frames,
                    flags: buffered.flags,
                    qpc_position: buffered.qpc_position,
                },
                clock,
            )?;
        }
        Ok(())
    }

    fn write_segment(
        &mut self,
        packet: &AudioPacket,
        mut segment: AudioSegment,
        silent: bool,
        allow_trim: bool,
    ) -> Result<(), RecorderError> {
        let expected = self.expected_time_hns();
        if !allow_trim {
            segment.timestamp = expected;
        } else if segment.timestamp < expected {
            let overlap = expected - segment.timestamp;
            let trim =
                hns_to_frames_ceil(overlap, self.format.sample_rate).min(segment.frame_count);
            segment.first_frame += trim;
            segment.frame_count -= trim;
            segment.timestamp = expected;
            self.resampler.reset();
            self.fade_in_remaining = FADE_FRAMES;
        }
        if segment.frame_count == 0 {
            return Ok(());
        }

        let sink = self
            .sink
            .as_mut()
            .ok_or_else(|| RecorderError::capture("Audio encoder is unavailable"))?;
        let output_frames = if silent {
            let frames = resampled_frame_count(segment.frame_count, self.format.sample_rate);
            if frames == 0 {
                return Ok(());
            }
            self.resampler.reset();
            sink.write_silence(frames, expected)?;
            frames
        } else {
            let byte_offset = usize::try_from(segment.first_frame)
                .unwrap_or(usize::MAX)
                .saturating_mul(self.format.block_align as usize);
            let byte_length = usize::try_from(segment.frame_count)
                .unwrap_or(usize::MAX)
                .saturating_mul(self.format.block_align as usize);
            if packet.data.is_null() || byte_length > u32::MAX as usize {
                return Err(RecorderError::capture("Captured audio packet is invalid"));
            }
            let data =
                unsafe { std::slice::from_raw_parts(packet.data.add(byte_offset), byte_length) };
            let frames = if self.resampler.is_passthrough() {
                convert_to_pcm16_passthrough(
                    data,
                    segment.frame_count,
                    self.format,
                    &mut self.pcm_scratch,
                )?;
                segment.frame_count
            } else {
                decode_to_stereo_f32(
                    data,
                    segment.frame_count,
                    self.format,
                    &mut self.stereo_scratch,
                )?;
                self.resampler
                    .process(&self.stereo_scratch, &mut self.resampled_scratch);
                encode_stereo_f32_to_pcm16(&self.resampled_scratch, &mut self.pcm_scratch);
                self.resampled_scratch.len() as u32
            };
            if frames == 0 {
                return Ok(());
            }
            apply_fade_in(
                &mut self.pcm_scratch,
                &mut self.fade_in_remaining,
                FADE_FRAMES,
            );
            sink.write(&self.pcm_scratch, frames, expected)?;
            frames
        };
        self.emitted_frames = self.emitted_frames.saturating_add(u64::from(output_frames));
        Ok(())
    }

    fn fill_until(&mut self, target: i64) -> Result<(), RecorderError> {
        loop {
            let expected = self.expected_time_hns();
            if expected >= target {
                break;
            }
            let missing = target - expected;
            let frames = match self.sink.as_ref() {
                Some(AudioSink::Muxed { .. }) => hns_to_frames_floor(missing, AAC_SAMPLE_RATE),
                _ => hns_to_frames_floor(missing, AAC_SAMPLE_RATE).min(SILENCE_CHUNK_FRAMES),
            };
            if frames == 0 {
                break;
            }
            self.sink
                .as_mut()
                .ok_or_else(|| RecorderError::capture("Audio encoder is unavailable"))?
                .write_silence(frames, expected)?;
            self.emitted_frames = self.emitted_frames.saturating_add(u64::from(frames));
        }
        Ok(())
    }

    fn finish(mut self, duration: f64) -> Result<Option<StagedAsset>, RecorderError> {
        self.flush_pending()?;
        let target = seconds_to_hns(duration);
        self.fill_until(target)?;
        let sink = self
            .sink
            .take()
            .ok_or_else(|| RecorderError::stop("Audio encoder is unavailable"))?;
        sink.finish()
    }

    fn abort(mut self) {
        if let Some(sink) = self.sink.take() {
            sink.abort();
        }
    }
}

pub(super) fn configure_aac_audio_stream(writer: &IMFSinkWriter) -> Result<u32, RecorderError> {
    let output_type = unsafe { MFCreateMediaType() }.map_err(|error| {
        RecorderError::capture(format!("Failed to create AAC media type: {error}"))
    })?;
    unsafe {
        output_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(audio_attribute_error)?;
        output_type
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
            .map_err(audio_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AAC_CHANNELS)
            .map_err(audio_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AAC_SAMPLE_RATE)
            .map_err(audio_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_BIT_RATE / 8)
            .map_err(audio_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 1)
            .map_err(audio_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, AAC_BITS_PER_SAMPLE)
            .map_err(audio_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)
            .map_err(audio_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)
            .map_err(audio_attribute_error)?;
    }
    let stream_index = unsafe { writer.AddStream(&output_type) }.map_err(|error| {
        RecorderError::capture(format!("Failed to add AAC audio stream: {error}"))
    })?;

    let input_type = unsafe { MFCreateMediaType() }.map_err(|error| {
        RecorderError::capture(format!("Failed to create PCM media type: {error}"))
    })?;
    unsafe {
        input_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(audio_attribute_error)?;
        input_type
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
            .map_err(audio_attribute_error)?;
        input_type
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AAC_CHANNELS)
            .map_err(audio_attribute_error)?;
        input_type
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AAC_SAMPLE_RATE)
            .map_err(audio_attribute_error)?;
        input_type
            .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, AAC_BITS_PER_SAMPLE)
            .map_err(audio_attribute_error)?;
        input_type
            .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, AAC_BLOCK_ALIGN)
            .map_err(audio_attribute_error)?;
        input_type
            .SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                AAC_SAMPLE_RATE * AAC_BLOCK_ALIGN,
            )
            .map_err(audio_attribute_error)?;
        writer
            .SetInputMediaType(stream_index, &input_type, None::<&IMFAttributes>)
            .map_err(|error| {
                RecorderError::capture(format!("Failed to configure AAC input conversion: {error}"))
            })?;
    }
    Ok(stream_index)
}

pub(super) fn write_pcm16_audio_sample(
    writer: &IMFSinkWriter,
    stream_index: u32,
    data: &[u8],
    frames: u32,
    timestamp: i64,
    duration_hns: Option<i64>,
) -> Result<(), RecorderError> {
    let length = u32::try_from(data.len())
        .map_err(|_| RecorderError::capture("Captured audio packet is too large"))?;
    let buffer = unsafe { MFCreateMemoryBuffer(length) }.map_err(|error| {
        RecorderError::capture(format!("Failed to create AAC input buffer: {error}"))
    })?;
    let mut destination = std::ptr::null_mut();
    unsafe { buffer.Lock(&mut destination, None, None) }.map_err(|error| {
        RecorderError::capture(format!("Failed to lock AAC input buffer: {error}"))
    })?;
    if destination.is_null() {
        unsafe {
            let _ = buffer.Unlock();
        }
        return Err(RecorderError::capture("AAC input buffer is unavailable"));
    }
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), destination, data.len());
    }
    unsafe { buffer.Unlock() }.map_err(|error| {
        RecorderError::capture(format!("Failed to unlock AAC input buffer: {error}"))
    })?;
    unsafe { buffer.SetCurrentLength(length) }.map_err(|error| {
        RecorderError::capture(format!("Failed to size AAC input buffer: {error}"))
    })?;

    let sample = unsafe { MFCreateSample() }.map_err(|error| {
        RecorderError::capture(format!("Failed to create AAC input sample: {error}"))
    })?;
    unsafe {
        sample.AddBuffer(&buffer).map_err(|error| {
            RecorderError::capture(format!("Failed to attach AAC input buffer: {error}"))
        })?;
        sample.SetSampleTime(timestamp).map_err(|error| {
            RecorderError::capture(format!("Failed to set AAC sample time: {error}"))
        })?;
        sample
            .SetSampleDuration(
                duration_hns
                    .unwrap_or_else(|| frames_to_hns(frames, AAC_SAMPLE_RATE))
                    .max(1),
            )
            .map_err(|error| {
                RecorderError::capture(format!("Failed to set AAC sample duration: {error}"))
            })?;
        writer.WriteSample(stream_index, &sample).map_err(|error| {
            RecorderError::capture(format!("Failed to encode AAC sample: {error}"))
        })?;
    }
    Ok(())
}

struct AudioEncoder {
    writer: Option<IMFSinkWriter>,
    stream_index: u32,
    output_path: PathBuf,
    temporary_path: PathBuf,
    block_align: u32,
    silence_scratch: Vec<u8>,
    mf_started: bool,
    committed: bool,
}

impl AudioEncoder {
    fn new(output_path: &Path) -> Result<Self, RecorderError> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(|error| {
            RecorderError::capture(format!("Failed to start Media Foundation audio: {error}"))
        })?;
        let temporary_path = match temporary_audio_path(output_path) {
            Ok(path) => path,
            Err(error) => {
                unsafe {
                    let _ = MFShutdown();
                }
                return Err(error);
            }
        };
        if temporary_path.exists()
            && let Err(error) = std::fs::remove_file(&temporary_path)
        {
            unsafe {
                let _ = MFShutdown();
            }
            return Err(RecorderError::capture(format!(
                "Failed to replace temporary audio asset: {error}"
            )));
        }
        let result = Self::create(output_path, temporary_path.clone());
        if result.is_err() {
            unsafe {
                let _ = MFShutdown();
            }
            let _ = std::fs::remove_file(temporary_path);
        }
        result
    }

    fn create(output_path: &Path, temporary_path: PathBuf) -> Result<Self, RecorderError> {
        let attributes = create_attributes(2)?;
        unsafe {
            attributes
                .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
                .map_err(audio_attribute_error)?;
            attributes
                .SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)
                .map_err(audio_attribute_error)?;
        }
        let wide_path = wide_path(&temporary_path);
        let writer = unsafe {
            MFCreateSinkWriterFromURL(
                PCWSTR(wide_path.as_ptr()),
                None::<&IMFByteStream>,
                Some(&attributes),
            )
        }
        .map_err(|error| {
            RecorderError::capture(format!("Failed to create AAC sink writer: {error}"))
        })?;

        let stream_index = configure_aac_audio_stream(&writer)?;
        unsafe {
            writer.BeginWriting().map_err(|error| {
                RecorderError::capture(format!("Failed to begin AAC encoding: {error}"))
            })?;
        }

        Ok(Self {
            writer: Some(writer),
            stream_index,
            output_path: output_path.to_path_buf(),
            temporary_path,
            block_align: AAC_BLOCK_ALIGN,
            silence_scratch: Vec::new(),
            mf_started: true,
            committed: false,
        })
    }

    fn write_silence(&mut self, frames: u32, timestamp: i64) -> Result<(), RecorderError> {
        let length = frames
            .checked_mul(self.block_align)
            .ok_or_else(|| RecorderError::capture("Silent audio packet is too large"))?
            as usize;
        if self.silence_scratch.len() < length {
            self.silence_scratch.resize(length, 0);
        }
        self.write(&self.silence_scratch[..length], frames, timestamp)
    }

    fn write(&self, data: &[u8], frames: u32, timestamp: i64) -> Result<(), RecorderError> {
        let writer = self
            .writer
            .as_ref()
            .ok_or_else(|| RecorderError::capture("AAC sink writer is unavailable"))?;
        write_pcm16_audio_sample(writer, self.stream_index, data, frames, timestamp, None)
    }

    fn finish(mut self) -> Result<StagedAsset, RecorderError> {
        let writer = self
            .writer
            .take()
            .ok_or_else(|| RecorderError::stop("AAC sink writer is unavailable"))?;
        unsafe { writer.Finalize() }.map_err(|error| {
            RecorderError::stop(format!("Failed to finalize AAC recording: {error}"))
        })?;
        drop(writer);
        self.committed = true;
        self.shutdown_media_foundation();
        Ok(StagedAsset {
            temporary_path: self.temporary_path.clone(),
            output_path: self.output_path.clone(),
        })
    }

    fn abort(mut self) {
        self.writer.take();
        self.shutdown_media_foundation();
        let _ = std::fs::remove_file(&self.temporary_path);
    }

    fn shutdown_media_foundation(&mut self) {
        if !self.mf_started {
            return;
        }
        unsafe {
            let _ = MFShutdown();
        }
        self.mf_started = false;
    }
}

impl Drop for AudioEncoder {
    fn drop(&mut self) {
        self.writer.take();
        self.shutdown_media_foundation();
        if !self.committed {
            let _ = std::fs::remove_file(&self.temporary_path);
        }
    }
}

fn audio_attribute_error(error: windows::core::Error) -> RecorderError {
    RecorderError::capture(format!("Failed to configure AAC media type: {error}"))
}

const MAX_PRECOMPUTED_CHANNELS: usize = 32;

fn resampled_frame_count(source_frames: u32, source_rate: u32) -> u32 {
    if source_rate == AAC_SAMPLE_RATE {
        return source_frames;
    }
    let frames = u64::from(source_frames)
        .saturating_mul(u64::from(AAC_SAMPLE_RATE))
        .saturating_add(u64::from(source_rate) / 2)
        / u64::from(source_rate).max(1);
    frames.min(u64::from(u32::MAX)) as u32
}

fn is_standard_stereo(format: AudioFormat) -> bool {
    format.channels == AAC_CHANNELS && matches!(format.channel_mask, None | Some(0) | Some(0x3))
}

fn convert_to_pcm16_passthrough(
    data: &[u8],
    source_frames: u32,
    format: AudioFormat,
    output: &mut Vec<u8>,
) -> Result<(), RecorderError> {
    output.clear();
    let source_bytes = usize::try_from(source_frames)
        .unwrap_or(usize::MAX)
        .saturating_mul(format.block_align as usize);
    if data.len() < source_bytes {
        return Err(RecorderError::capture("Captured audio packet is truncated"));
    }
    if source_frames == 0 {
        return Ok(());
    }
    let output_bytes = usize::try_from(source_frames)
        .unwrap_or(usize::MAX)
        .checked_mul(AAC_BLOCK_ALIGN as usize)
        .ok_or_else(|| RecorderError::capture("Converted audio packet is too large"))?;
    output.reserve(output_bytes);
    if is_standard_stereo(format) {
        return convert_stereo_48k_to_pcm16(&data[..source_bytes], source_frames, format, output);
    }
    let mix = ChannelMixTable::for_format(format);
    for frame in 0..source_frames {
        let (left, right) = stereo_sample(data, frame, format, &mix)?;
        output.extend_from_slice(&float_to_i16(left).to_le_bytes());
        output.extend_from_slice(&float_to_i16(right).to_le_bytes());
    }
    Ok(())
}

fn decode_to_stereo_f32(
    data: &[u8],
    source_frames: u32,
    format: AudioFormat,
    output: &mut Vec<(f32, f32)>,
) -> Result<(), RecorderError> {
    output.clear();
    let source_bytes = usize::try_from(source_frames)
        .unwrap_or(usize::MAX)
        .saturating_mul(format.block_align as usize);
    if data.len() < source_bytes {
        return Err(RecorderError::capture("Captured audio packet is truncated"));
    }
    if source_frames == 0 {
        return Ok(());
    }
    output.reserve(source_frames as usize);
    let mix = ChannelMixTable::for_format(format);
    for frame in 0..source_frames {
        output.push(stereo_sample(data, frame, format, &mix)?);
    }
    Ok(())
}

fn encode_stereo_f32_to_pcm16(input: &[(f32, f32)], output: &mut Vec<u8>) {
    output.clear();
    output.reserve(input.len() * AAC_BLOCK_ALIGN as usize);
    for &(left, right) in input {
        output.extend_from_slice(
            &poratake_daemon_common::audio_dsp::soft_limit_f32_to_i16(left).to_le_bytes(),
        );
        output.extend_from_slice(
            &poratake_daemon_common::audio_dsp::soft_limit_f32_to_i16(right).to_le_bytes(),
        );
    }
}

#[cfg(test)]
fn convert_to_pcm16(
    data: &[u8],
    source_frames: u32,
    format: AudioFormat,
    output_frames: u32,
    output: &mut Vec<u8>,
) -> Result<(), RecorderError> {
    if format.sample_rate == AAC_SAMPLE_RATE && source_frames == output_frames {
        return convert_to_pcm16_passthrough(data, source_frames, format, output);
    }
    let mut stereo = Vec::new();
    decode_to_stereo_f32(data, source_frames, format, &mut stereo)?;
    let mut resampler = StereoResampler::new(format.sample_rate, AAC_SAMPLE_RATE);
    let mut resampled = Vec::new();
    resampler.process(&stereo, &mut resampled);
    encode_stereo_f32_to_pcm16(&resampled, output);
    Ok(())
}

fn convert_stereo_48k_to_pcm16(
    data: &[u8],
    source_frames: u32,
    format: AudioFormat,
    output: &mut Vec<u8>,
) -> Result<(), RecorderError> {
    if format.floating_point && format.bits_per_sample == 32 && format.block_align == 8 {
        for chunk in data.as_chunks::<8>().0 {
            let left = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            let right = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            output.extend_from_slice(&float_to_i16(left).to_le_bytes());
            output.extend_from_slice(&float_to_i16(right).to_le_bytes());
        }
        return Ok(());
    }
    if !format.floating_point
        && format.bits_per_sample == 16
        && format.valid_bits_per_sample == 16
        && format.block_align == 4
    {
        output.extend_from_slice(data);
        return Ok(());
    }
    for frame in 0..source_frames {
        let left = channel_sample(data, frame, 0, format)?;
        let right = channel_sample(data, frame, 1, format)?;
        output.extend_from_slice(&float_to_i16(left).to_le_bytes());
        output.extend_from_slice(&float_to_i16(right).to_le_bytes());
    }
    Ok(())
}

struct ChannelMixTable {
    gains: [(f32, f32); MAX_PRECOMPUTED_CHANNELS],
    len: usize,
}

impl ChannelMixTable {
    fn for_format(format: AudioFormat) -> Self {
        let mut gains = [(0.0_f32, 0.0_f32); MAX_PRECOMPUTED_CHANNELS];
        let len = (format.channels as usize).min(MAX_PRECOMPUTED_CHANNELS);
        let mut left_sum = 0.0_f32;
        let mut right_sum = 0.0_f32;
        for (index, entry) in gains.iter_mut().take(len).enumerate() {
            let gain = channel_gains(format, index as u32);
            left_sum += gain.0.abs();
            right_sum += gain.1.abs();
            *entry = gain;
        }
        if format.channels > 2 {
            let max_sum = left_sum.max(right_sum);
            if max_sum > 1.0 {
                let scale = 1.0 / max_sum;
                for entry in gains.iter_mut().take(len) {
                    entry.0 *= scale;
                    entry.1 *= scale;
                }
            }
        }
        Self { gains, len }
    }

    fn gains(&self, format: AudioFormat, channel: u32) -> (f32, f32) {
        let index = channel as usize;
        if index < self.len {
            return self.gains[index];
        }
        channel_gains(format, channel)
    }
}

fn channel_gains(format: AudioFormat, channel: u32) -> (f32, f32) {
    let speaker = format
        .channel_mask
        .and_then(|mask| channel_speaker(mask, channel));
    match speaker {
        Some(0) => (1.0, 0.0),
        Some(1) => (0.0, 1.0),
        Some(2) => (0.707, 0.707),
        Some(3) => (0.25, 0.25),
        Some(4 | 9) => (0.707, 0.0),
        Some(5 | 10) => (0.0, 0.707),
        Some(8) => (0.5, 0.5),
        Some(_) => (0.35, 0.35),
        None if channel == 0 => (1.0, 0.0),
        None if channel == 1 => (0.0, 1.0),
        None => (0.25, 0.25),
    }
}

fn stereo_sample(
    data: &[u8],
    frame: u32,
    format: AudioFormat,
    mix: &ChannelMixTable,
) -> Result<(f32, f32), RecorderError> {
    if format.channels == 1 {
        let sample = channel_sample(data, frame, 0, format)?;
        return Ok((sample, sample));
    }

    let mut left = 0.0_f32;
    let mut right = 0.0_f32;
    for channel in 0..format.channels {
        let sample = channel_sample(data, frame, channel, format)?;
        let (left_gain, right_gain) = mix.gains(format, channel);
        left += sample * left_gain;
        right += sample * right_gain;
    }
    Ok((soft_limit(left), soft_limit(right)))
}

fn channel_speaker(mask: u32, channel: u32) -> Option<u32> {
    let mut index = 0;
    for bit in 0..32 {
        if mask & (1 << bit) == 0 {
            continue;
        }
        if index == channel {
            return Some(bit);
        }
        index += 1;
    }
    None
}

pub(super) fn channel_sample(
    data: &[u8],
    frame: u32,
    channel: u32,
    format: AudioFormat,
) -> Result<f32, RecorderError> {
    let channel_stride = format.block_align / format.channels;
    let offset = usize::try_from(frame)
        .unwrap_or(usize::MAX)
        .saturating_mul(format.block_align as usize)
        .saturating_add(
            usize::try_from(channel)
                .unwrap_or(usize::MAX)
                .saturating_mul(channel_stride as usize),
        );
    let width = format.bits_per_sample.div_ceil(8) as usize;
    let end = offset.saturating_add(width);
    let sample = data
        .get(offset..end)
        .ok_or_else(|| RecorderError::capture("Captured audio sample is truncated"))?;

    if format.floating_point {
        return Ok(
            f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]).clamp(-1.0, 1.0),
        );
    }
    if format.bits_per_sample == 8 {
        return Ok((f32::from(sample[0]) - 128.0) / 128.0);
    }

    let mut value = 0_i64;
    for (index, byte) in sample.iter().enumerate() {
        value |= i64::from(*byte) << (index * 8);
    }
    let container_bits = format.bits_per_sample;
    let sign_bit = 1_i64 << (container_bits - 1);
    if value & sign_bit != 0 {
        value |= !0_i64 << container_bits;
    }
    if format.valid_bits_per_sample < container_bits {
        value >>= container_bits - format.valid_bits_per_sample;
    }
    let scale = (1_u64 << (format.valid_bits_per_sample - 1)) as f32;
    Ok((value as f32 / scale).clamp(-1.0, 1.0))
}

fn float_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
}

fn temporary_audio_path(output_path: &Path) -> Result<PathBuf, RecorderError> {
    let name = output_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| RecorderError::configuration("Audio asset path has an invalid file name"))?;
    Ok(output_path.with_file_name(format!(".{name}.poratake-partial.m4a")))
}

fn wide_string(value: &str) -> Vec<u16> {
    std::ffi::OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn frames_to_hns(frames: u32, sample_rate: u32) -> i64 {
    i64::from(frames)
        .saturating_mul(HNS_PER_SECOND)
        .saturating_div(i64::from(sample_rate).max(1))
}

fn u64_frames_to_hns_round(frames: u64, sample_rate: u32) -> i64 {
    let rate = u128::from(sample_rate.max(1));
    let hns = (u128::from(frames).saturating_mul(HNS_PER_SECOND as u128) + rate / 2) / rate;
    hns.min(i64::MAX as u128) as i64
}

fn hns_to_frames_floor(duration: i64, sample_rate: u32) -> u32 {
    if duration <= 0 {
        return 0;
    }
    let frames = duration
        .saturating_mul(i64::from(sample_rate))
        .saturating_div(HNS_PER_SECOND);
    frames.clamp(0, i64::from(u32::MAX)) as u32
}

fn hns_to_frames_round_u64(duration: i64, sample_rate: u32) -> u64 {
    if duration <= 0 {
        return 0;
    }
    let half = (HNS_PER_SECOND / 2) as u128;
    let frames = (duration as u128)
        .saturating_mul(u128::from(sample_rate))
        .saturating_add(half)
        / (HNS_PER_SECOND as u128);
    frames.min(u128::from(u64::MAX)) as u64
}

fn hns_to_frames_ceil(duration: i64, sample_rate: u32) -> u32 {
    if duration <= 0 {
        return 0;
    }
    let numerator = duration.saturating_mul(i64::from(sample_rate));
    let frames = numerator
        .saturating_add(HNS_PER_SECOND - 1)
        .saturating_div(HNS_PER_SECOND);
    frames.clamp(0, i64::from(u32::MAX)) as u32
}

fn seconds_to_hns(seconds: f64) -> i64 {
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    (seconds * HNS_PER_SECOND as f64)
        .round()
        .clamp(0.0, i64::MAX as f64) as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::WAIT_FAILED;

    #[test]
    fn microphone_selection_prefers_endpoint_id_before_friendly_name() {
        assert_eq!(
            microphone_selectors(Some("endpoint-id"), Some("Microphone")),
            [
                Some(MicrophoneSelector::Id("endpoint-id")),
                Some(MicrophoneSelector::Name("Microphone")),
            ]
        );
    }

    #[test]
    fn microphone_selection_ignores_empty_values() {
        assert_eq!(microphone_selectors(Some(" "), Some("")), [None, None]);
    }

    #[test]
    fn only_unselected_devices_follow_the_windows_default() {
        assert!(AudioDevice::default().follows_default());
        assert!(
            !AudioDevice {
                id: Some("endpoint-id".to_string()),
                name: None,
            }
            .follows_default()
        );
    }

    #[test]
    fn a_quiet_endpoint_is_still_checked_for_a_lost_device() {
        assert!(should_drain(WAIT_OBJECT_0));
        assert!(should_drain(WAIT_TIMEOUT));
        assert!(!should_drain(WAIT_FAILED));
    }

    #[test]
    fn direct_mode_starts_muxed_audio_when_both_tracks_start_off() {
        let config = RecordingConfig {
            capture_rect: None,
            display_id: None,
            window_id: None,
            frame_rate: 30,
            output_path: std::env::temp_dir().join("poratake-direct-muted.mp4"),
            keyboard_enabled: false,
            include_audio: false,
            mic_enabled: false,
            mic_device_id: None,
            mic_device_name: None,
            camera_enabled: false,
            camera_device_id: None,
            camera_device_name: None,
            container: "mp4".to_string(),
            codec: "h264".to_string(),
            rate_control: None,
            bitrate_kbps: None,
            quality_level: None,
            quality_preset: None,
            output_width: None,
            output_height: None,
            mux_audio: true,
            capture_cursor: true,
            track_cursor: false,
        };

        let mut direct = AudioCaptureSet::start(&config).expect("direct mode starts muxed mixer");
        let chunks = direct.drain_muxed_chunks(frames_to_hns(2_048, AAC_SAMPLE_RATE), false);
        assert_eq!(chunks.iter().map(|chunk| chunk.frames).sum::<u32>(), 2_048);
        assert!(
            chunks
                .iter()
                .flat_map(|chunk| chunk.pcm16.iter())
                .all(|&byte| byte == 0)
        );
        assert!(direct.set_system_audio(false).is_ok());
        assert!(direct.set_microphone(None).is_ok());
        direct.abort();

        let mut replay_config = config.clone();
        replay_config.mux_audio = false;
        let mut replay = AudioCaptureSet::start_instant_replay(&replay_config)
            .expect("instant replay starts without audio stream");
        let system_error = replay
            .set_system_audio(true)
            .expect_err("instant replay without audio stream rejects system audio");
        assert_eq!(system_error.code, "INVALID_STATE");
        let mic_error = replay
            .set_microphone(Some(AudioDevice::default()))
            .expect_err("instant replay without audio stream rejects microphone");
        assert_eq!(mic_error.code, "INVALID_STATE");
        replay.abort();
    }

    fn stereo_48k_i16_format() -> AudioFormat {
        AudioFormat {
            sample_rate: AAC_SAMPLE_RATE,
            channels: AAC_CHANNELS,
            bits_per_sample: AAC_BITS_PER_SAMPLE,
            valid_bits_per_sample: AAC_BITS_PER_SAMPLE,
            block_align: AAC_BLOCK_ALIGN,
            channel_mask: Some(0x3),
            floating_point: false,
        }
    }

    fn muxed_system_processor() -> (Arc<Mutex<MuxedAudioMixer>>, AudioProcessor) {
        let mixer = Arc::new(Mutex::new(MuxedAudioMixer::new()));
        let clock = Arc::new(Mutex::new(AudioClockState::default()));
        clock.lock().expect("lock clock").sync(0);
        let processor = AudioProcessor::new(
            AudioSink::Muxed {
                kind: AudioKind::System,
                mixer: mixer.clone(),
            },
            stereo_48k_i16_format(),
            clock,
        );
        (mixer, processor)
    }

    #[test]
    fn reconfigure_failure_preserves_prior_capture_and_selection() {
        let good = AudioDevice {
            id: Some("mic-a".into()),
            name: Some("Mic A".into()),
        };
        let bad = AudioDevice {
            id: Some("mic-b".into()),
            name: Some("Mic B".into()),
        };

        let (mixer, mut processor) = muxed_system_processor();
        let mut capture: Option<u32> = None;
        let mut selected: Option<AudioDevice> = None;
        let muted_error = apply_reconfigure_command(
            Some(bad.clone()),
            &mut capture,
            &mut selected,
            &mut processor,
            |_| Err(RecorderError::configuration("device unavailable")),
        )
        .expect_err("failed enable from muted returns error");
        assert_eq!(muted_error.code, "CONFIGURATION_ERROR");
        assert_eq!(capture, None);
        assert_eq!(selected, None);
        assert!(!mixer.lock().expect("lock mixer").tracks[AudioKind::System.index()].active);

        let mut capture = Some(1_u32);
        let mut selected = Some(good.clone());
        processor.set_active(true);
        let switch_error = apply_reconfigure_command(
            Some(bad),
            &mut capture,
            &mut selected,
            &mut processor,
            |_| Err(RecorderError::configuration("device unavailable")),
        )
        .expect_err("failed switch from active returns error");
        assert_eq!(switch_error.code, "CONFIGURATION_ERROR");
        assert_eq!(capture, Some(1_u32));
        assert_eq!(selected, Some(good.clone()));
        assert!(mixer.lock().expect("lock mixer").tracks[AudioKind::System.index()].active);

        capture = None;
        processor.set_active(false);
        let reopen_error = reconfigure_with(selected.clone(), &mut capture, &mut processor, |_| {
            Err(RecorderError::configuration("device still missing"))
        })
        .expect_err("failed device-lost reopen returns error");
        assert_eq!(reopen_error.code, "CONFIGURATION_ERROR");
        assert_eq!(capture, None);
        assert_eq!(selected, Some(good));
        assert!(!mixer.lock().expect("lock mixer").tracks[AudioKind::System.index()].active);
    }

    #[test]
    fn muxed_audio_processor_supports_late_start_mute_and_resume_across_long_gaps() {
        let format = stereo_48k_i16_format();
        let (mixer, mut processor) = muxed_system_processor();
        let pre_start_frames = 96 * AAC_FRAME_FRAMES;
        let initial = mixer.lock().expect("lock mixer").drain_chunks(
            u64_frames_to_hns_round(pre_start_frames, AAC_SAMPLE_RATE),
            false,
        );
        assert_eq!(
            initial
                .iter()
                .map(|chunk| u64::from(chunk.frames))
                .sum::<u64>(),
            pre_start_frames
        );

        processor.set_active(true);

        let tone_frames = 480_u32;
        let first_tone_start = pre_start_frames + 960;
        let mut tone = encode_pcm16_pairs(&vec![(5_000, -5_000); tone_frames as usize]);
        processor
            .process(AudioPacket {
                data: tone.as_mut_ptr(),
                frames: tone_frames,
                flags: 0,
                qpc_position: u64_frames_to_hns_round(first_tone_start, AAC_SAMPLE_RATE),
            })
            .expect("process late-start tone");
        assert_eq!(
            processor.emitted_frames,
            first_tone_start + u64::from(tone_frames)
        );

        processor.set_active(false);
        let after_mute_end = pre_start_frames + 144 * AAC_FRAME_FRAMES;
        let first_drain = mixer.lock().expect("lock mixer").drain_chunks(
            u64_frames_to_hns_round(after_mute_end, AAC_SAMPLE_RATE),
            false,
        );
        let first_pairs: Vec<(i16, i16)> = first_drain
            .iter()
            .flat_map(|chunk| pcm16_pairs(&chunk.pcm16))
            .collect();
        assert!(first_pairs[..960].iter().all(|&pair| pair == (0, 0)));
        assert_eq!(first_pairs[960 + 479], (5_000, -5_000));
        assert!(
            first_pairs[960 + tone_frames as usize..]
                .iter()
                .all(|&pair| pair == (0, 0))
        );

        processor.switch_format(format);
        processor.set_active(true);
        let second_tone_start = after_mute_end + 960;
        let mut second_tone = encode_pcm16_pairs(&vec![(7_000, -7_000); tone_frames as usize]);
        processor
            .process(AudioPacket {
                data: second_tone.as_mut_ptr(),
                frames: tone_frames,
                flags: 0,
                qpc_position: u64_frames_to_hns_round(second_tone_start, AAC_SAMPLE_RATE),
            })
            .expect("process resumed tone");
        let second_drain = mixer.lock().expect("lock mixer").drain_chunks(
            u64_frames_to_hns_round(second_tone_start + u64::from(tone_frames), AAC_SAMPLE_RATE),
            true,
        );
        let second_pairs: Vec<(i16, i16)> = second_drain
            .iter()
            .flat_map(|chunk| pcm16_pairs(&chunk.pcm16))
            .collect();
        assert_eq!(second_pairs.len(), 960 + tone_frames as usize);
        assert!(second_pairs[..960].iter().all(|&pair| pair == (0, 0)));
        assert_eq!(second_pairs[960 + 479], (7_000, -7_000));

        let (long_gap_mixer, mut long_gap_processor) = muxed_system_processor();
        long_gap_processor
            .fill_until(seconds_to_hns(600.0))
            .expect("fill 600s muxed silence gap");
        let expected_frames = 600_u64 * u64::from(AAC_SAMPLE_RATE);
        assert_eq!(long_gap_processor.emitted_frames, expected_frames);
        assert_eq!(
            long_gap_mixer.lock().expect("lock mixer").tracks[AudioKind::System.index()]
                .last_end_frame,
            expected_frames
        );
    }

    #[test]
    #[ignore = "requires an active Windows audio output device"]
    fn system_audio_reopens_the_live_endpoint() {
        let _apartment = MtaGuard::enter().expect("initialize audio MTA");
        let clock = Arc::new(Mutex::new(AudioClockState::default()));
        clock.lock().expect("lock audio clock").sync(0);
        let mixer = Arc::new(Mutex::new(MuxedAudioMixer::new()));
        let open = || {
            let mut capture =
                WasapiCapture::new(AudioKind::System, None, None).expect("open system audio");
            capture.start().expect("start system audio");
            capture
        };
        let capture = open();
        let sink = AudioSink::Muxed {
            kind: AudioKind::System,
            mixer: mixer.clone(),
        };
        let mut processor = AudioProcessor::new(sink, capture.format, clock.clone());
        processor.set_active(true);
        let mut capture = Some(capture);
        for _ in 0..3 {
            let active = capture.as_ref().expect("capture is open");
            let wait = unsafe { WaitForSingleObject(active.event.handle, CAPTURE_WAIT_MS) };
            assert!(should_drain(wait));
            assert!(active.drain(&mut processor).is_ok());
            reconfigure_capture(
                AudioKind::System,
                Some(AudioDevice::default()),
                &mut capture,
                &mut processor,
            )
            .expect("reopen system audio");
            assert!(capture.is_some());
            assert!(mixer.lock().expect("lock mixer").tracks[AudioKind::System.index()].active);
        }

        let track = AudioTrack::start(
            AudioKind::System,
            AudioTrackTarget::Muxed(mixer),
            AudioDevice::default(),
            clock,
        )
        .expect("start system audio worker");
        assert!(track.reconfigure(None).is_ok());
        assert!(track.reconfigure(Some(AudioDevice::default())).is_ok());
        assert!(track.try_error().is_none());
        track.request_stop(0.);
        assert!(track.wait_for_finish().is_ok());
    }

    fn stereo_48k_f32_format(channel_mask: Option<u32>) -> AudioFormat {
        AudioFormat {
            sample_rate: AAC_SAMPLE_RATE,
            channels: 2,
            bits_per_sample: 32,
            valid_bits_per_sample: 32,
            block_align: 8,
            channel_mask,
            floating_point: true,
        }
    }

    fn pcm16_pairs(bytes: &[u8]) -> Vec<(i16, i16)> {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| {
                (
                    i16::from_le_bytes([chunk[0], chunk[1]]),
                    i16::from_le_bytes([chunk[2], chunk[3]]),
                )
            })
            .collect()
    }

    fn encode_pcm16_pairs(pairs: &[(i16, i16)]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(pairs.len() * 4);
        for (left, right) in pairs {
            bytes.extend_from_slice(&left.to_le_bytes());
            bytes.extend_from_slice(&right.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn convert_to_pcm16_fast_path_converts_48khz_f32_stereo_and_reuses_scratch() {
        let format = stereo_48k_f32_format(Some(0x3));
        let samples: [(f32, f32); 4] = [(0.0, 1.0), (-1.0, 0.5), (1.5, -1.5), (-0.25, 0.25)];
        let mut input = Vec::with_capacity(samples.len() * 8);
        for (left, right) in samples {
            input.extend_from_slice(&left.to_le_bytes());
            input.extend_from_slice(&right.to_le_bytes());
        }

        let mut scratch = Vec::new();
        convert_to_pcm16(&input, 4, format, 4, &mut scratch).expect("first 48k stereo conversion");
        assert_eq!(
            pcm16_pairs(&scratch),
            vec![
                (0, i16::MAX),
                (-i16::MAX, float_to_i16(0.5)),
                (i16::MAX, -i16::MAX),
                (float_to_i16(-0.25), float_to_i16(0.25)),
            ]
        );

        let capacity_after_first = scratch.capacity();
        let ptr_after_first = scratch.as_ptr();
        convert_to_pcm16(&input[..16], 2, format, 2, &mut scratch)
            .expect("second 48k stereo conversion");
        assert_eq!(scratch.len(), 8);
        assert_eq!(scratch.capacity(), capacity_after_first);
        assert_eq!(scratch.as_ptr(), ptr_after_first);
        assert_eq!(
            pcm16_pairs(&scratch),
            vec![(0, i16::MAX), (-i16::MAX, float_to_i16(0.5))]
        );
    }

    #[test]
    fn convert_to_pcm16_fast_path_copies_48khz_i16_stereo_losslessly() {
        let format = AudioFormat {
            sample_rate: AAC_SAMPLE_RATE,
            channels: 2,
            bits_per_sample: 16,
            valid_bits_per_sample: 16,
            block_align: 4,
            channel_mask: Some(0x3),
            floating_point: false,
        };
        let pairs: [(i16, i16); 3] = [(i16::MIN, i16::MAX), (-1234, 5678), (0, -1)];
        let mut input = Vec::with_capacity(pairs.len() * 4);
        for (left, right) in pairs {
            input.extend_from_slice(&left.to_le_bytes());
            input.extend_from_slice(&right.to_le_bytes());
        }

        let mut scratch = Vec::new();
        convert_to_pcm16(&input, 3, format, 3, &mut scratch).expect("48k pcm16 copy");
        assert_eq!(scratch, input);
    }

    #[test]
    fn convert_to_pcm16_preserves_non_lr_channel_mask_and_resampling() {
        let exotic = stereo_48k_f32_format(Some(0xC));
        let mut input = Vec::new();
        input.extend_from_slice(&1.0_f32.to_le_bytes());
        input.extend_from_slice(&0.0_f32.to_le_bytes());

        let mut scratch = Vec::new();
        convert_to_pcm16(&input, 1, exotic, 1, &mut scratch).expect("exotic mask mix");
        let expected = float_to_i16(0.707);
        assert_eq!(pcm16_pairs(&scratch), vec![(expected, expected)]);

        let rate_24k = AudioFormat {
            sample_rate: 24_000,
            channels: 2,
            bits_per_sample: 32,
            valid_bits_per_sample: 32,
            block_align: 8,
            channel_mask: Some(0x3),
            floating_point: true,
        };
        let mut ramp = Vec::new();
        for index in 0..32_u32 {
            let value = index as f32 / 31.0;
            ramp.extend_from_slice(&value.to_le_bytes());
            ramp.extend_from_slice(&(1.0 - value).to_le_bytes());
        }
        let output_frames = resampled_frame_count(32, rate_24k.sample_rate);
        convert_to_pcm16(&ramp, 32, rate_24k, output_frames, &mut scratch)
            .expect("24k to 48k resample");
        let resampled = pcm16_pairs(&scratch);
        assert!(resampled.len() >= 40);
        assert!(resampled.last().unwrap().0 > resampled.first().unwrap().0);
        assert!(resampled.last().unwrap().1 < resampled.first().unwrap().1);
    }

    #[test]
    fn surround_downmix_normalizes_gain_without_hard_clipping() {
        let format_5_1 = AudioFormat {
            sample_rate: AAC_SAMPLE_RATE,
            channels: 6,
            bits_per_sample: 32,
            valid_bits_per_sample: 32,
            block_align: 24,
            channel_mask: Some(0x3F),
            floating_point: true,
        };
        let mut input = Vec::with_capacity(24);
        for _ in 0..6 {
            input.extend_from_slice(&1.0_f32.to_le_bytes());
        }
        let mut scratch = Vec::new();
        convert_to_pcm16(&input, 1, format_5_1, 1, &mut scratch).expect("5.1 downmix");
        let (left, right) = pcm16_pairs(&scratch)[0];
        assert!(left > 20_000 && left < i16::MAX);
        assert!(right > 20_000 && right < i16::MAX);
    }

    #[test]
    fn muxed_audio_mixer_sums_and_soft_limits_system_and_mic_stereo_pcm() {
        let mut mixer = MuxedAudioMixer::new();
        mixer.set_active(AudioKind::System, true);
        mixer.set_active(AudioKind::Microphone, true);

        let system = encode_pcm16_pairs(&[
            (10_000, -10_000),
            (30_000, -30_000),
            (500, -500),
            (i16::MAX, i16::MIN),
        ]);
        let mic = encode_pcm16_pairs(&[
            (5_000, 2_000),
            (20_000, -20_000),
            (-500, 500),
            (1_000, -1_000),
        ]);
        mixer.push_pcm(AudioKind::System, 0, &system);
        mixer.push_pcm(AudioKind::Microphone, 0, &mic);

        let live = mixer.drain_chunks(frames_to_hns(4, AAC_SAMPLE_RATE), false);
        assert!(live.is_empty());

        let chunks = mixer.drain_chunks(frames_to_hns(4, AAC_SAMPLE_RATE), true);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].timestamp_hns, 0);
        assert_eq!(chunks[0].frames, 4);
        assert_eq!(
            pcm16_pairs(&chunks[0].pcm16),
            vec![
                (15_000, -8_000),
                (
                    soft_limit_i32_to_i16(50_000),
                    soft_limit_i32_to_i16(-50_000)
                ),
                (0, 0),
                (
                    soft_limit_i32_to_i16(i32::from(i16::MAX) + 1_000),
                    soft_limit_i32_to_i16(i32::from(i16::MIN) - 1_000)
                ),
            ]
        );
    }

    #[test]
    fn muxed_audio_mixer_emits_1024_frame_contiguous_chunks_and_absorbs_late_packets() {
        let mut mixer = MuxedAudioMixer::new();
        mixer.set_active(AudioKind::System, true);
        mixer.set_active(AudioKind::Microphone, true);

        let late_frames = 5_760_u64;
        let system_pairs = vec![(1_000_i16, -1_000_i16); late_frames as usize];
        mixer.push_pcm(AudioKind::System, 0, &encode_pcm16_pairs(&system_pairs));
        let early_drain =
            mixer.drain_chunks(u64_frames_to_hns_round(late_frames, AAC_SAMPLE_RATE), false);
        assert!(early_drain.is_empty());

        mixer.push_pcm(AudioKind::Microphone, 0, &encode_pcm16_pairs(&system_pairs));
        let chunks =
            mixer.drain_chunks(u64_frames_to_hns_round(late_frames, AAC_SAMPLE_RATE), false);
        assert_eq!(chunks.len(), 2);
        let mut expected_time = 0_i64;
        for chunk in &chunks {
            assert_eq!(chunk.frames % AAC_FRAME_FRAMES as u32, 0);
            assert_eq!(chunk.timestamp_hns, expected_time);
            expected_time += chunk.duration_hns;
        }
        assert_eq!(pcm16_pairs(&chunks[0].pcm16)[0], (2_000, -2_000));
    }

    #[test]
    fn muxed_audio_mixer_drains_mic_when_system_loopback_is_silent() {
        let mut mixer = MuxedAudioMixer::new();
        mixer.set_active(AudioKind::System, true);
        mixer.set_active(AudioKind::Microphone, true);

        let total_frames = (MIX_LATENCY_FRAMES + 1_200) as usize;
        let mic_pairs = vec![(1_200_i16, -1_200_i16); total_frames];
        mixer.push_pcm(AudioKind::Microphone, 0, &encode_pcm16_pairs(&mic_pairs));

        let live_chunks = mixer.drain_chunks(
            u64_frames_to_hns_round(total_frames as u64, AAC_SAMPLE_RATE),
            false,
        );
        assert_eq!(live_chunks.len(), 1);
        assert_eq!(live_chunks[0].timestamp_hns, 0);
        assert_eq!(live_chunks[0].frames, 1_024);
        assert_eq!(pcm16_pairs(&live_chunks[0].pcm16)[0], (1_200, -1_200));

        let flush_chunks = mixer.drain_chunks(
            u64_frames_to_hns_round(total_frames as u64, AAC_SAMPLE_RATE),
            true,
        );
        let flushed_frames: u32 = flush_chunks.iter().map(|chunk| chunk.frames).sum();
        assert_eq!(flushed_frames, (MIX_LATENCY_FRAMES + 176) as u32);
        assert_eq!(
            flush_chunks[0].timestamp_hns,
            u64_frames_to_hns_round(1_024, AAC_SAMPLE_RATE)
        );
    }

    #[test]
    fn muxed_audio_mixer_fills_gaps_and_keeps_chunks_monotonic_on_flush() {
        let mut mixer = MuxedAudioMixer::new();
        mixer.set_active(AudioKind::System, true);

        let offset_hns = frames_to_hns(2, AAC_SAMPLE_RATE);
        mixer.push_silence(AudioKind::System, 0, 2);
        mixer.push_pcm(
            AudioKind::System,
            offset_hns,
            &encode_pcm16_pairs(&[(4_000, -4_000), (8_000, -8_000)]),
        );

        let chunks = mixer.drain_chunks(frames_to_hns(6, AAC_SAMPLE_RATE), true);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].timestamp_hns, 0);
        assert_eq!(chunks[0].frames, 6);
        assert_eq!(
            pcm16_pairs(&chunks[0].pcm16),
            vec![
                (0, 0),
                (0, 0),
                (4_000, -4_000),
                (8_000, -8_000),
                (0, 0),
                (0, 0),
            ]
        );
    }

    #[test]
    fn muxed_audio_mixer_handles_mid_recording_mute_and_splits_large_drains() {
        let mut mixer = MuxedAudioMixer::new();
        mixer.set_active(AudioKind::System, true);
        mixer.set_active(AudioKind::Microphone, false);

        let first_end = u64::from(SILENCE_CHUNK_FRAMES) + 1_200;
        let system_samples = vec![(2_500_i16, -2_500_i16); first_end as usize];
        mixer.push_pcm(AudioKind::System, 0, &encode_pcm16_pairs(&system_samples));

        let chunks = mixer.drain_chunks(u64_frames_to_hns_round(first_end, AAC_SAMPLE_RATE), false);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].frames, SILENCE_CHUNK_FRAMES);
        assert_eq!(chunks[0].timestamp_hns, 0);
        assert_eq!(chunks[1].frames, 1_024);
        assert_eq!(
            chunks[1].timestamp_hns,
            u64_frames_to_hns_round(u64::from(SILENCE_CHUNK_FRAMES), AAC_SAMPLE_RATE)
        );

        mixer.set_active(AudioKind::System, false);
        let muted_end = first_end + 1_024;
        let muted_chunks =
            mixer.drain_chunks(u64_frames_to_hns_round(muted_end, AAC_SAMPLE_RATE), false);
        assert_eq!(muted_chunks.len(), 1);
        assert_eq!(muted_chunks[0].frames, 1_024);
        let muted_pairs = pcm16_pairs(&muted_chunks[0].pcm16);
        assert!(muted_pairs[..176].iter().all(|&p| p == (2_500, -2_500)));
        assert!(muted_pairs[176..].iter().all(|&p| p == (0, 0)));

        mixer.set_active(AudioKind::Microphone, true);
        let mic_start = u64::from(SILENCE_CHUNK_FRAMES) + 2_048;
        let mic_start_hns = u64_frames_to_hns_round(mic_start, AAC_SAMPLE_RATE);
        mixer.push_pcm(
            AudioKind::Microphone,
            mic_start_hns,
            &encode_pcm16_pairs(&[(9_000, -9_000), (3_000, -3_000)]),
        );
        let resumed_chunks = mixer.drain_chunks(
            u64_frames_to_hns_round(mic_start + 2, AAC_SAMPLE_RATE),
            true,
        );
        assert_eq!(resumed_chunks.len(), 1);
        assert_eq!(resumed_chunks[0].timestamp_hns, mic_start_hns);
        assert_eq!(
            pcm16_pairs(&resumed_chunks[0].pcm16),
            vec![(9_000, -9_000), (3_000, -3_000)]
        );
    }

    #[test]
    fn audio_processor_absorbs_small_qpc_jitter_without_trimming_or_silence() {
        let mixer = Arc::new(Mutex::new(MuxedAudioMixer::new()));
        let clock = Arc::new(Mutex::new(AudioClockState::default()));
        clock.lock().expect("lock").sync(0);
        let format = AudioFormat {
            sample_rate: AAC_SAMPLE_RATE,
            channels: AAC_CHANNELS,
            bits_per_sample: AAC_BITS_PER_SAMPLE,
            valid_bits_per_sample: AAC_BITS_PER_SAMPLE,
            block_align: AAC_BLOCK_ALIGN,
            channel_mask: Some(0x3),
            floating_point: false,
        };
        let sink = AudioSink::Muxed {
            kind: AudioKind::System,
            mixer: mixer.clone(),
        };
        let mut processor = AudioProcessor::new(sink, format, clock);
        processor.set_active(true);

        let jitter_hns = [0_i64, -1, 500, -20_000, 20_000, -5_000, 1];
        let packet_frames = 480_u32;
        let mut total_frames = 0_u64;
        for (index, &jitter) in jitter_hns.iter().enumerate() {
            let mut pairs = Vec::with_capacity(packet_frames as usize);
            for frame in 0..packet_frames {
                let sample = ((index as u32 * packet_frames + frame) % 10_000 + 1_000) as i16;
                pairs.push((sample, -sample));
            }
            let mut bytes = encode_pcm16_pairs(&pairs);
            let qpc = u64_frames_to_hns_round(total_frames, AAC_SAMPLE_RATE).saturating_add(jitter);
            processor
                .process(AudioPacket {
                    data: bytes.as_mut_ptr(),
                    frames: packet_frames,
                    flags: 0,
                    qpc_position: qpc.max(0),
                })
                .expect("process jittered packet");
            total_frames += u64::from(packet_frames);
        }
        assert_eq!(processor.emitted_frames, total_frames);
        let chunks = mixer
            .lock()
            .expect("lock mixer")
            .drain_chunks(u64_frames_to_hns_round(total_frames, AAC_SAMPLE_RATE), true);
        let out_frames: u32 = chunks.iter().map(|c| c.frames).sum();
        assert_eq!(u64::from(out_frames), total_frames);
        for chunk in chunks {
            for (left, right) in pcm16_pairs(&chunk.pcm16) {
                assert_ne!(left, 0);
                assert_eq!(left, -right);
            }
        }
    }

    #[test]
    #[ignore = "requires the hosted two-stage system-audio preview/export fixture"]
    fn writes_a_system_audio_m4a_fixture() {
        assert_eq!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
        let output_path = std::env::var_os("PORATAKE_SYSTEM_AUDIO_FIXTURE")
            .map(PathBuf::from)
            .expect("hosted system-audio fixture path");
        let runner_temp = std::env::var_os("RUNNER_TEMP")
            .map(PathBuf::from)
            .expect("hosted runner temporary directory");
        assert_eq!(
            output_path
                .extension()
                .and_then(|extension| extension.to_str()),
            Some("m4a")
        );
        assert!(
            !output_path.exists(),
            "refusing to replace an existing fixture"
        );
        let runner_temp = std::fs::canonicalize(runner_temp).expect("resolve runner temp");
        let output_parent = std::fs::canonicalize(output_path.parent().expect("fixture parent"))
            .expect("resolve fixture parent");
        assert!(
            output_parent.starts_with(&runner_temp),
            "refusing to write outside runner temp: {}",
            output_path.display()
        );

        let _apartment = MtaGuard::enter().expect("initialize Media Foundation MTA");
        let encoder = AudioEncoder::new(&output_path).expect("create AAC audio-only writer");
        let clock = Arc::new(Mutex::new(AudioClockState::default()));
        clock.lock().expect("lock fixture audio clock").sync(0);
        let format = AudioFormat {
            sample_rate: AAC_SAMPLE_RATE,
            channels: AAC_CHANNELS,
            bits_per_sample: AAC_BITS_PER_SAMPLE,
            valid_bits_per_sample: AAC_BITS_PER_SAMPLE,
            block_align: AAC_BLOCK_ALIGN,
            channel_mask: Some(0x3),
            floating_point: false,
        };
        let mut processor = AudioProcessor::new(AudioSink::File(encoder), format, clock);
        let duration_frames = AAC_SAMPLE_RATE * 2;
        let chunk_frames = AAC_SAMPLE_RATE / 10;
        for start in (0..duration_frames).step_by(chunk_frames as usize) {
            let frames = chunk_frames.min(duration_frames - start);
            let mut pcm = Vec::with_capacity(frames as usize * AAC_BLOCK_ALIGN as usize);
            let mut frequency_for_packet = None;
            for frame in start..start + frames {
                let time = frame as f64 / f64::from(AAC_SAMPLE_RATE);
                let frequency = if (0.2..0.7).contains(&time) {
                    Some(440.0)
                } else if (1.0..1.5).contains(&time) {
                    Some(880.0)
                } else {
                    None
                };
                if frequency_for_packet.is_none() && frequency.is_some() {
                    frequency_for_packet = frequency;
                }
                let sample = frequency
                    .map(|frequency| {
                        let phase = frame as f64 * frequency * std::f64::consts::TAU
                            / f64::from(AAC_SAMPLE_RATE);
                        (phase.sin() * 10_000.0) as i16
                    })
                    .unwrap_or(0);
                pcm.extend_from_slice(&sample.to_le_bytes());
                pcm.extend_from_slice(&sample.to_le_bytes());
            }
            if frequency_for_packet.is_none()
                && (AAC_SAMPLE_RATE * 8 / 10..AAC_SAMPLE_RATE * 9 / 10).contains(&start)
            {
                processor
                    .process(AudioPacket {
                        data: std::ptr::null_mut(),
                        frames,
                        flags: AUDCLNT_BUFFERFLAGS_SILENT.0 as u32,
                        qpc_position: frames_to_hns(start, AAC_SAMPLE_RATE),
                    })
                    .expect("write a silent loopback packet");
                assert_eq!(
                    processor.expected_time_hns(),
                    frames_to_hns(start + frames, AAC_SAMPLE_RATE)
                );
                continue;
            }
            if frequency_for_packet.is_none() {
                continue;
            }
            processor
                .process(AudioPacket {
                    data: pcm.as_mut_ptr(),
                    frames,
                    flags: 0,
                    qpc_position: frames_to_hns(start, AAC_SAMPLE_RATE),
                })
                .expect("process deterministic system-audio fixture tone");
        }
        let staged = processor
            .finish(2.0)
            .expect("finalize processed audio-only M4A fixture")
            .expect("staged audio-only M4A fixture");
        assert_eq!(staged.output_path, output_path);
        std::fs::rename(&staged.temporary_path, &staged.output_path)
            .expect("publish audio-only M4A fixture");
        assert!(
            std::fs::metadata(&output_path)
                .expect("read fixture metadata")
                .len()
                > 0
        );
    }
}
