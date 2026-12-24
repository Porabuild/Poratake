use std::collections::HashMap;
#[cfg(test)]
use std::num::NonZero;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::RwLock;
use poratake_daemon_common::audio_dsp::{soft_limit, StereoResampler};
use rodio::source::{SeekError, Source};
use rodio::{ChannelCount, MixerDeviceSink, Sample, SampleRate};

use crate::video::audio;
use crate::video::audio_tracks::{self, VolumeSource};
use crate::video::encoder::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use crate::video::{keyboard_audio, sidecars};
use crate::windows::video_editor::model::{Segment, VideoEditorState};

const RESYNC_THRESHOLD_SECONDS: f64 = 0.3;
const DECLICK_FRAMES: usize = 240;
const GAIN_SMOOTH_STEP: f32 = 1.0 / 240.0;
const RESAMPLE_CHUNK_FRAMES: usize = 256;

#[cfg(test)]
fn channels() -> ChannelCount {
    NonZero::new(AUDIO_CHANNELS as u16).expect("stereo channels")
}

#[cfg(test)]
fn sample_rate() -> SampleRate {
    NonZero::new(AUDIO_SAMPLE_RATE).expect("audio sample rate")
}

#[derive(Clone)]
pub struct SharedPcm {
    samples: Arc<audio::Pcm>,
    range: Range<usize>,
    silence: usize,
}

impl SharedPcm {
    fn placed(samples: Arc<audio::Pcm>, placement: &audio::Placement) -> Self {
        let range = placement.source_range(&samples);
        let (samples, range) = if placement.changes_speed() {
            let stretched = audio::time_stretch(&samples[range], placement.speed);
            let range = 0..stretched.len();
            (Arc::new(stretched), range)
        } else {
            (samples, range)
        };
        let (silence, length) = placement.output_lengths(range.len());
        Self {
            samples,
            range: range.start..range.start + length,
            silence,
        }
    }

    fn len(&self) -> usize {
        self.silence + self.range.len()
    }

    fn frames(&self) -> usize {
        self.len() / AUDIO_CHANNELS as usize
    }

    fn sample_pair(&self, frame: usize) -> (f32, f32) {
        let position = frame * AUDIO_CHANNELS as usize;
        if position + 1 >= self.len() {
            return (0.0, 0.0);
        }
        if position < self.silence {
            return (0.0, 0.0);
        }
        let slice = &self.samples[self.range.clone()];
        let offset = position - self.silence;
        let left = slice.get(offset).copied().unwrap_or(0) as f32 / 32_768.0;
        let right = slice.get(offset + 1).copied().unwrap_or(0) as f32 / 32_768.0;
        (left, right)
    }

    #[cfg(test)]
    pub(crate) fn iter(&self) -> impl Iterator<Item = i16> + '_ {
        std::iter::repeat_n(0, self.silence).chain(self.samples[self.range.clone()].iter().copied())
    }
}

impl From<Arc<audio::Pcm>> for SharedPcm {
    fn from(samples: Arc<audio::Pcm>) -> Self {
        Self {
            range: 0..samples.len(),
            samples,
            silence: 0,
        }
    }
}

struct LiveStem {
    volume: VolumeSource,
    program: bool,
    samples: SharedPcm,
    target_gain: AtomicU32,
}

impl LiveStem {
    fn gain(&self) -> f32 {
        f32::from_bits(self.target_gain.load(Ordering::Acquire))
    }

    fn set_gain(&self, value: f32) {
        self.target_gain.store(value.to_bits(), Ordering::Release);
    }
}

struct AudioTransport {
    playing: AtomicBool,
    scrub_only: AtomicBool,
    frame_cursor: AtomicU64,
    seek_generation: AtomicU64,
    stems: RwLock<Vec<LiveStem>>,
}

impl AudioTransport {
    fn new(stems: Vec<LiveStem>) -> Self {
        Self {
            playing: AtomicBool::new(false),
            scrub_only: AtomicBool::new(false),
            frame_cursor: AtomicU64::new(0),
            seek_generation: AtomicU64::new(0),
            stems: RwLock::new(stems),
        }
    }

    fn seek_to(&self, offset: f64) {
        let frame = (offset.max(0.0) * f64::from(AUDIO_SAMPLE_RATE)).round() as u64;
        self.frame_cursor.store(frame, Ordering::Release);
        self.seek_generation.fetch_add(1, Ordering::AcqRel);
    }

    fn set_mode(&self, playing: bool, scrub_only: bool) {
        let was_playing = self.playing.swap(playing, Ordering::AcqRel);
        let was_scrub = self.scrub_only.swap(scrub_only, Ordering::AcqRel);
        if (playing && !was_playing) || (scrub_only && !was_scrub) {
            self.seek_generation.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn current_seconds(&self) -> f64 {
        self.frame_cursor.load(Ordering::Acquire) as f64 / f64::from(AUDIO_SAMPLE_RATE)
    }

    fn has_samples(&self) -> bool {
        !self.stems.read().is_empty()
    }

    fn has_program(&self) -> bool {
        self.stems.read().iter().any(|stem| stem.program)
    }

    fn set_stems(&self, stems: Vec<LiveStem>) {
        *self.stems.write() = stems;
        self.seek_generation.fetch_add(1, Ordering::AcqRel);
    }

    fn apply_volumes(&self, state: &VideoEditorState) {
        let stems = self.stems.read();
        for stem in stems.iter() {
            stem.set_gain(stem.volume.resolve(state).clamp(0.0, 4.0) as f32);
        }
    }
}

struct TimelineAudioSource {
    transport: Arc<AudioTransport>,
    output_rate: SampleRate,
    output_channels: ChannelCount,
    channel_index: u16,
    current_frame: (f32, f32),
    last_seek_generation: u64,
    transport_gain: f32,
    fade_in_remaining: usize,
    stem_gains: Vec<f32>,
    resampler: StereoResampler,
    raw_chunk: Vec<(f32, f32)>,
    resampled_chunk: Vec<(f32, f32)>,
    resampled_index: usize,
}

fn ramp_towards(value: &mut f32, target: f32, step: f32) {
    if *value < target {
        *value = (*value + step).min(target);
    } else if *value > target {
        *value = (*value - step).max(target);
    }
}

impl TimelineAudioSource {
    fn new(
        transport: Arc<AudioTransport>,
        output_rate: SampleRate,
        output_channels: ChannelCount,
    ) -> Self {
        let last_seek_generation = transport.seek_generation.load(Ordering::Acquire);
        Self {
            transport,
            output_rate,
            output_channels,
            channel_index: 0,
            current_frame: (0.0, 0.0),
            last_seek_generation,
            transport_gain: 0.0,
            fade_in_remaining: 0,
            stem_gains: Vec::new(),
            resampler: StereoResampler::new(AUDIO_SAMPLE_RATE, output_rate.get()),
            raw_chunk: Vec::with_capacity(RESAMPLE_CHUNK_FRAMES),
            resampled_chunk: Vec::with_capacity(RESAMPLE_CHUNK_FRAMES * 2),
            resampled_index: 0,
        }
    }

    fn mix_one_48k_frame(
        frame_cursor: &AtomicU64,
        transport_gain: &mut f32,
        fade_in_remaining: &mut usize,
        stem_gains: &mut Vec<f32>,
        stems: &[LiveStem],
        active: bool,
        scrub_only: bool,
    ) -> (f32, f32) {
        let target_transport = if active { 1.0 } else { 0.0 };
        ramp_towards(transport_gain, target_transport, GAIN_SMOOTH_STEP);

        if !active && *transport_gain <= 0.0 {
            return (0.0, 0.0);
        }

        if stem_gains.len() != stems.len() {
            stem_gains.resize(stems.len(), 0.0);
            for (current, stem) in stem_gains.iter_mut().zip(stems.iter()) {
                *current = stem.gain();
            }
        }

        let frame = frame_cursor.fetch_add(1, Ordering::AcqRel) as usize;
        let mut left = 0.0_f32;
        let mut right = 0.0_f32;
        for (stem, gain) in stems.iter().zip(stem_gains.iter_mut()) {
            if scrub_only && !stem.program {
                continue;
            }
            if frame >= stem.samples.frames() {
                continue;
            }
            let target = stem.gain();
            ramp_towards(gain, target, GAIN_SMOOTH_STEP);
            if *gain == 0.0 {
                continue;
            }
            let (sl, sr) = stem.samples.sample_pair(frame);
            left += sl * *gain;
            right += sr * *gain;
        }

        let mut env = *transport_gain;
        if *fade_in_remaining > 0 {
            let done = DECLICK_FRAMES - *fade_in_remaining + 1;
            env *= done as f32 / DECLICK_FRAMES as f32;
            *fade_in_remaining -= 1;
        }
        (soft_limit(left * env), soft_limit(right * env))
    }

    fn next_stereo_frame(&mut self) -> (f32, f32) {
        let generation = self.transport.seek_generation.load(Ordering::Acquire);
        if generation != self.last_seek_generation {
            self.last_seek_generation = generation;
            self.resampler.reset();
            self.resampled_chunk.clear();
            self.resampled_index = 0;
            self.fade_in_remaining = DECLICK_FRAMES;
        }

        let playing = self.transport.playing.load(Ordering::Acquire);
        let scrub_only = self.transport.scrub_only.load(Ordering::Acquire);
        let active = playing || scrub_only;
        if !active
            && self.transport_gain <= 0.0
            && self.resampled_index >= self.resampled_chunk.len()
        {
            return (0.0, 0.0);
        }

        let Some(stems) = self.transport.stems.try_read() else {
            return (0.0, 0.0);
        };

        if self.resampler.is_passthrough() {
            return Self::mix_one_48k_frame(
                &self.transport.frame_cursor,
                &mut self.transport_gain,
                &mut self.fade_in_remaining,
                &mut self.stem_gains,
                &stems,
                active,
                scrub_only,
            );
        }

        while self.resampled_index >= self.resampled_chunk.len() {
            self.raw_chunk.clear();
            for _ in 0..RESAMPLE_CHUNK_FRAMES {
                self.raw_chunk.push(Self::mix_one_48k_frame(
                    &self.transport.frame_cursor,
                    &mut self.transport_gain,
                    &mut self.fade_in_remaining,
                    &mut self.stem_gains,
                    &stems,
                    active,
                    scrub_only,
                ));
            }
            self.resampler
                .process(&self.raw_chunk, &mut self.resampled_chunk);
            self.resampled_index = 0;
            if !active && self.transport_gain <= 0.0 && self.resampled_chunk.is_empty() {
                return (0.0, 0.0);
            }
        }
        let frame = self.resampled_chunk[self.resampled_index];
        self.resampled_index += 1;
        frame
    }
}

impl Iterator for TimelineAudioSource {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        let total_channels = self.output_channels.get();
        if self.channel_index == 0 {
            self.current_frame = self.next_stereo_frame();
        }
        let sample = match (total_channels, self.channel_index) {
            (1, _) => (self.current_frame.0 + self.current_frame.1) * 0.5,
            (_, 0) => self.current_frame.0,
            (_, 1) => self.current_frame.1,
            _ => 0.0,
        };
        self.channel_index = (self.channel_index + 1) % total_channels;
        Some(sample)
    }
}

impl Source for TimelineAudioSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        self.output_channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.output_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.transport.seek_to(pos.as_secs_f64());
        Ok(())
    }
}

pub struct RebuildInputs {
    project: PathBuf,
    stems: Vec<audio_tracks::Stem>,
    mic_path: Option<PathBuf>,
    mic_noise_reduction: bool,
    keyboard: Option<KeyboardRequest>,
    cache: HashMap<PathBuf, Arc<Vec<i16>>>,
    signature: StemSignature,
    open_device: bool,
}

struct KeyboardRequest {
    segments: Vec<Segment>,
    sound_type: String,
    duration: f64,
}

impl RebuildInputs {
    pub fn capture(
        project: &Path,
        state: &VideoEditorState,
        cache: &HashMap<PathBuf, Arc<Vec<i16>>>,
        include_embedded_audio: bool,
    ) -> Self {
        let mut sources = audio_tracks::Sources::resolve(project);
        if sources.system_is_embedded && !include_embedded_audio {
            sources.system = None;
            sources.system_is_embedded = false;
        }
        let duration = timeline_duration(state);
        let keyboard = state
            .audio_style
            .keyboard_sound_enabled
            .then(|| KeyboardRequest {
                segments: state.segments.clone(),
                sound_type: state.audio_style.keyboard_sound_type.clone(),
                duration,
            });
        Self {
            project: project.to_path_buf(),
            stems: audio_tracks::stems(&sources, state, state.source_duration.unwrap_or(0.0)),
            mic_path: sources.mic,
            mic_noise_reduction: state.audio_style.mic_noise_reduction,
            keyboard,
            cache: cache.clone(),
            signature: StemSignature::capture(state),
            open_device: false,
        }
    }

    pub fn with_open_device(mut self, open_device: bool) -> Self {
        self.open_device = open_device;
        self
    }
}

fn timeline_duration(state: &VideoEditorState) -> f64 {
    crate::video::composition::segments::total_duration(
        &state.segments,
        state.source_duration.unwrap_or(0.0),
    )
}

pub struct BuiltStem {
    pub volume: VolumeSource,
    pub program: bool,
    pub samples: SharedPcm,
}

pub struct BuiltStems {
    pub stems: Vec<BuiltStem>,
    pub cache: HashMap<PathBuf, Arc<Vec<i16>>>,
    pub signature: StemSignature,
    device: Option<MixerDeviceSink>,
    device_failed: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct TrackSignature {
    id: String,
    source: String,
    file_name: String,
    enabled: bool,
    start_time_bits: u64,
    end_time_bits: u64,
    original_duration_bits: u64,
    trim_start_bits: u64,
    trim_end_bits: u64,
    speed_bits: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StemSignature {
    segments: Vec<Segment>,
    tracks: Vec<TrackSignature>,
    source_duration: Option<f64>,
    system_audio_enabled: bool,
    mic_audio_enabled: bool,
    mic_noise_reduction: bool,
    keyboard_sound_enabled: bool,
    keyboard_sound_type: String,
}

impl StemSignature {
    pub fn capture(state: &VideoEditorState) -> Self {
        let tracks = state
            .music_tracks
            .iter()
            .map(|track| TrackSignature {
                id: track.id.clone(),
                source: track.source.clone(),
                file_name: track.file_name.clone(),
                enabled: track.enabled,
                start_time_bits: track.start_time.to_bits(),
                end_time_bits: track.end_time.to_bits(),
                original_duration_bits: track.original_duration.to_bits(),
                trim_start_bits: track.trim_start.to_bits(),
                trim_end_bits: track.trim_end.to_bits(),
                speed_bits: track.speed.to_bits(),
            })
            .collect();
        Self {
            segments: state.segments.clone(),
            tracks,
            source_duration: state.source_duration,
            system_audio_enabled: state.audio_style.system_audio_enabled,
            mic_audio_enabled: state.audio_style.mic_audio_enabled,
            mic_noise_reduction: state.audio_style.mic_noise_reduction,
            keyboard_sound_enabled: state.audio_style.keyboard_sound_enabled,
            keyboard_sound_type: state.audio_style.keyboard_sound_type.clone(),
        }
    }
}

fn decode_cached(
    path: &Path,
    cache: &mut HashMap<PathBuf, Arc<Vec<i16>>>,
) -> Option<Arc<Vec<i16>>> {
    if let Some(samples) = cache.get(path) {
        return Some(samples.clone());
    }
    let samples = Arc::new(audio::decode(path)?);
    cache.insert(path.to_path_buf(), samples.clone());
    Some(samples)
}

pub fn build_stems(inputs: RebuildInputs) -> BuiltStems {
    let signature = inputs.signature;
    let mut cache = inputs.cache;
    let mut stems = Vec::new();
    let mut processed_mic: Option<Arc<audio::Pcm>> = None;
    for stem in inputs.stems {
        let Some(raw) = decode_cached(&stem.path, &mut cache) else {
            continue;
        };
        let is_mic = matches!(stem.volume, VolumeSource::MicAudio)
            || inputs.mic_path.as_deref() == Some(stem.path.as_path());
        let samples = if inputs.mic_noise_reduction && is_mic {
            processed_mic
                .get_or_insert_with(|| {
                    let mut cleaned = (*raw).clone();
                    audio::apply_voice_clarity_i16(
                        &mut cleaned,
                        AUDIO_SAMPLE_RATE,
                        AUDIO_CHANNELS as usize,
                    );
                    Arc::new(cleaned)
                })
                .clone()
        } else {
            raw
        };
        stems.push(BuiltStem {
            volume: stem.volume,
            program: stem.program,
            samples: SharedPcm::placed(samples, &stem.placement),
        });
    }

    if let Some(keyboard) = inputs.keyboard {
        let clicks = sidecars::load_keyboard(&inputs.project).and_then(|data| {
            keyboard_audio::render(
                &data,
                &keyboard.segments,
                &keyboard.sound_type,
                keyboard.duration,
            )
        });
        if let Some(samples) = clicks {
            stems.push(BuiltStem {
                volume: VolumeSource::Keyboard,
                program: false,
                samples: Arc::new(samples).into(),
            });
        }
    }

    let (device, device_failed) = if inputs.open_device && !stems.is_empty() {
        match rodio::DeviceSinkBuilder::open_default_sink() {
            Ok(mut device) => {
                device.log_on_drop(false);
                (Some(device), false)
            }
            Err(error) => {
                eprintln!("[preview-audio] no audio device: {error}");
                (None, true)
            }
        }
    } else {
        (None, false)
    };

    BuiltStems {
        stems,
        cache,
        signature,
        device,
        device_failed,
    }
}

enum OutputDevice {
    Native(MixerDeviceSink),
    #[cfg(test)]
    Software(rodio::mixer::Mixer),
}

impl OutputDevice {
    fn mixer(&self) -> &rodio::mixer::Mixer {
        match self {
            Self::Native(device) => device.mixer(),
            #[cfg(test)]
            Self::Software(mixer) => mixer,
        }
    }

    fn format(&self) -> (SampleRate, ChannelCount) {
        match self {
            Self::Native(device) => (
                device.config().sample_rate(),
                device.config().channel_count(),
            ),
            #[cfg(test)]
            Self::Software(_) => (sample_rate(), channels()),
        }
    }
}

struct Output {
    transport: Arc<AudioTransport>,
    playing: bool,
    _device: OutputDevice,
}

#[derive(Default)]
pub struct PreviewAudio {
    output: Option<Output>,
    cache: HashMap<PathBuf, Arc<Vec<i16>>>,
    signature: StemSignature,
    built_once: bool,
    device_error_logged: bool,
}

impl PreviewAudio {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cache(&self) -> &HashMap<PathBuf, Arc<Vec<i16>>> {
        &self.cache
    }

    pub fn has_device(&self) -> bool {
        self.output.is_some()
    }

    pub fn invalidate(&mut self, path: &Path) {
        self.cache.remove(path);
        self.built_once = false;
    }

    pub fn needs_rebuild(&self, state: &VideoEditorState) -> bool {
        !self.built_once || self.signature != StemSignature::capture(state)
    }

    pub fn apply_volumes(&self, state: &VideoEditorState) {
        let Some(output) = &self.output else {
            return;
        };
        output.transport.apply_volumes(state);
    }

    pub fn install(&mut self, built: BuiltStems, state: &VideoEditorState, offset: f64) {
        if built.stems.is_empty() {
            self.cache = built.cache;
            self.signature = built.signature;
            self.built_once = true;
            self.output = None;
            return;
        }
        let live_stems: Vec<LiveStem> = built
            .stems
            .into_iter()
            .map(|stem| {
                let gain = stem.volume.resolve(state).clamp(0.0, 4.0) as f32;
                LiveStem {
                    volume: stem.volume,
                    program: stem.program,
                    samples: stem.samples,
                    target_gain: AtomicU32::new(gain.to_bits()),
                }
            })
            .collect();

        if let Some(output) = self.output.as_mut() {
            let playing = output.playing;
            output.transport.set_stems(live_stems);
            if playing {
                output.transport.seek_to(offset);
                output.transport.set_mode(true, false);
            } else {
                output.transport.set_mode(false, false);
            }
            self.cache = built.cache;
            self.signature = built.signature;
            self.built_once = true;
            return;
        }

        let device = match built.device {
            Some(device) => OutputDevice::Native(device),
            None if built.device_failed => {
                self.device_error_logged = true;
                self.cache = built.cache;
                return;
            }
            None => match rodio::DeviceSinkBuilder::open_default_sink() {
                Ok(mut device) => {
                    device.log_on_drop(false);
                    OutputDevice::Native(device)
                }
                Err(error) => {
                    if !self.device_error_logged {
                        self.device_error_logged = true;
                        eprintln!("[preview-audio] no audio device: {error}");
                    }
                    self.cache = built.cache;
                    return;
                }
            },
        };

        let (rate, channel_count) = device.format();
        let transport = Arc::new(AudioTransport::new(live_stems));
        let source = TimelineAudioSource::new(transport.clone(), rate, channel_count);
        device.mixer().add(source);

        transport.seek_to(offset);
        transport.set_mode(false, false);

        self.cache = built.cache;
        self.signature = built.signature;
        self.built_once = true;
        self.output = Some(Output {
            transport,
            playing: false,
            _device: device,
        });
    }

    pub fn transport(&mut self, playing: bool, offset: f64) {
        if !playing || offset < 0.0 || !self.has_samples() {
            self.pause_all();
            return;
        }
        let Some(output) = self.output.as_mut() else {
            return;
        };
        if !output.playing {
            output.playing = true;
            output.transport.seek_to(offset);
            output.transport.set_mode(true, false);
            return;
        }
        let drift = offset - output.transport.current_seconds();
        if drift.abs() > RESYNC_THRESHOLD_SECONDS {
            output.transport.seek_to(offset);
        }
    }

    pub fn scrub_to(&mut self, offset: f64) {
        if !self.has_program() {
            return;
        }
        let Some(output) = self.output.as_mut() else {
            return;
        };
        output.playing = false;
        output.transport.seek_to(offset);
        output.transport.set_mode(false, true);
    }

    pub fn stop_scrub(&mut self) {
        let Some(output) = self.output.as_mut() else {
            return;
        };
        if output.playing {
            return;
        }
        output.transport.set_mode(false, false);
    }

    pub fn pause_all(&mut self) {
        let Some(output) = self.output.as_mut() else {
            return;
        };
        output.playing = false;
        output.transport.set_mode(false, false);
    }

    pub(crate) fn has_samples(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|output| output.transport.has_samples())
    }

    fn has_program(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|output| output.transport.has_program())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::video_editor::model::MusicTrack;

    fn software_preview(
        stems: Vec<LiveStem>,
        playing: bool,
    ) -> (PreviewAudio, rodio::mixer::MixerSource) {
        let (mixer, output) = rodio::mixer::mixer(channels(), sample_rate());
        let transport = Arc::new(AudioTransport::new(stems));
        transport.set_mode(playing, false);
        let source = TimelineAudioSource::new(transport.clone(), sample_rate(), channels());
        mixer.add(source);
        let preview = PreviewAudio {
            output: Some(Output {
                transport,
                playing,
                _device: OutputDevice::Software(mixer),
            }),
            ..PreviewAudio::default()
        };
        (preview, output)
    }

    fn live_stem(volume: VolumeSource, program: bool, samples: SharedPcm, gain: f32) -> LiveStem {
        LiveStem {
            volume,
            program,
            samples,
            target_gain: AtomicU32::new(gain.to_bits()),
        }
    }

    #[test]
    fn timeline_source_reports_no_span_limit() {
        let transport = Arc::new(AudioTransport::new(Vec::new()));
        let source = TimelineAudioSource::new(transport, sample_rate(), channels());
        assert_eq!(source.current_span_len(), None);
        assert_eq!(source.channels(), channels());
        assert_eq!(source.sample_rate(), sample_rate());
    }

    #[test]
    fn installing_new_stems_preserves_playing_and_paused_transport() {
        let state = VideoEditorState::default();
        let build = || BuiltStems {
            stems: vec![BuiltStem {
                volume: VolumeSource::SystemAudio,
                program: true,
                samples: Arc::new(vec![0; AUDIO_SAMPLE_RATE as usize * 2]).into(),
            }],
            cache: HashMap::new(),
            signature: StemSignature::capture(&state),
            device: None,
            device_failed: false,
        };
        let initial = live_stem(
            VolumeSource::SystemAudio,
            true,
            Arc::new(vec![0; AUDIO_SAMPLE_RATE as usize * 2]).into(),
            1.0,
        );
        let (mut preview, _output) = software_preview(vec![initial], true);

        preview.install(build(), &state, 0.25);
        let output = preview.output.as_ref().unwrap();
        assert!(output.playing);
        assert!(output.transport.playing.load(Ordering::Acquire));
        assert!((output.transport.current_seconds() - 0.25).abs() < 1e-4);

        preview.pause_all();
        preview.install(build(), &state, 0.5);
        let output = preview.output.as_ref().unwrap();
        assert!(!output.playing);
        assert!(!output.transport.playing.load(Ordering::Acquire));
    }

    #[test]
    fn a_stem_volume_follows_the_model_it_came_from() {
        let mut state = VideoEditorState::default();
        state.audio_style.system_audio_volume = 0.75;
        assert_eq!(VolumeSource::SystemAudio.resolve(&state), 0.75);
        state.audio_style.system_audio_enabled = false;
        assert_eq!(VolumeSource::SystemAudio.resolve(&state), 0.0);
    }

    #[test]
    fn seek_applies_declick_ramp_and_soft_limits_summed_stems() {
        let frames = 2_000;
        let full_scale: audio::Pcm = vec![i16::MAX; frames * 2];
        let stem_a = live_stem(
            VolumeSource::SystemAudio,
            true,
            Arc::new(full_scale.clone()).into(),
            1.0,
        );
        let stem_b = live_stem(
            VolumeSource::MicAudio,
            true,
            Arc::new(full_scale).into(),
            1.0,
        );
        let transport = Arc::new(AudioTransport::new(vec![stem_a, stem_b]));
        transport.set_mode(true, false);
        let mut source = TimelineAudioSource::new(transport.clone(), sample_rate(), channels());

        let first = source.next().expect("first sample");
        assert!(first.abs() < 0.05);

        let mut peak = 0.0_f32;
        for _ in 0..1_199 {
            peak = peak.max(source.next().expect("sample").abs());
        }
        assert!(peak > 0.85 && peak < 1.0, "peak={peak}");

        transport.seek_to(0.0);
        let after_seek = source.next().expect("sample after seek");
        assert!(after_seek.abs() < 0.05, "after_seek={after_seek}");
    }

    #[test]
    fn seek_mid_frame_preserves_channel_alignment_for_stereo_and_surround() {
        for channel_count in [2u16, 6u16] {
            let frames = 1_000;
            let mut pcm: Vec<i16> = Vec::with_capacity(frames * 2);
            for _ in 0..frames {
                pcm.push(24_000);
                pcm.push(-12_000);
            }
            let stem = live_stem(VolumeSource::SystemAudio, true, Arc::new(pcm).into(), 1.0);
            let transport = Arc::new(AudioTransport::new(vec![stem]));
            transport.set_mode(true, false);
            let channels = NonZero::new(channel_count).expect("channels");
            let mut source = TimelineAudioSource::new(transport.clone(), sample_rate(), channels);

            let _ = source.next().expect("odd first sample");
            transport.seek_to(0.0);

            let remaining = (channel_count - 1) as usize;
            for _ in 0..remaining {
                let _ = source.next().expect("finish pre-seek frame");
            }

            let aligned_left = source.next().expect("post-seek left");
            let aligned_right = source.next().expect("post-seek right");
            assert!(aligned_left > 0.0, "ch={channel_count} left={aligned_left}");
            assert!(
                aligned_right < 0.0,
                "ch={channel_count} right={aligned_right}"
            );
            for ch in 2..channel_count {
                let extra = source.next().expect("surround extra channel");
                assert_eq!(extra, 0.0, "ch={channel_count} idx={ch}");
            }
        }
    }

    #[test]
    fn preview_pcm_matches_export_through_silence_trims_and_speed_changes() {
        let source = Arc::new(
            (0..9600)
                .map(|n| (n * 11 - 30_000) as i16)
                .collect::<Vec<_>>(),
        );
        let placement = audio::Placement {
            start_time: 0.01,
            end_time: 0.05,
            original_duration: 0.1,
            trim_start: 0.02,
            trim_end: 0.01,
            speed: 1.0,
        };
        for (speed, end_time) in [(1.0, 0.05), (1.0, 0.005), (1.0, 0.0), (1.5, 0.05)] {
            let placement = audio::Placement {
                speed,
                end_time,
                ..placement
            };
            let expected = audio::place(&source, &placement);
            let shared = SharedPcm::placed(source.clone(), &placement);
            assert_eq!(Arc::ptr_eq(&shared.samples, &source), speed == 1.0);
            assert!(shared.iter().eq(expected.iter().copied()));
        }
    }

    #[test]
    fn scrubbing_and_replay_play_program_only_then_both() {
        let mut samples = vec![8192; 2400];
        samples.extend(vec![24576; 2400]);
        let samples = Arc::new(samples);
        let program = live_stem(VolumeSource::SystemAudio, true, samples.clone().into(), 1.0);
        let music = live_stem(
            VolumeSource::Track("music".into()),
            false,
            samples.into(),
            1.0,
        );
        let (mut preview, mut output) = software_preview(vec![program, music], false);

        preview.scrub_to(0.025);
        let mut scrub_peak = 0.0_f32;
        for _ in 0..1_200 {
            scrub_peak = scrub_peak.max(output.next().unwrap_or(0.0));
        }
        assert!(
            scrub_peak > 0.6 && scrub_peak < 0.85,
            "scrub_peak={scrub_peak}"
        );

        preview.stop_scrub();
        preview.transport(true, 0.025);
        let mut play_peak = 0.0_f32;
        for _ in 0..1_200 {
            play_peak = play_peak.max(output.next().unwrap_or(0.0));
        }
        assert!(play_peak > 0.85 && play_peak < 1.0, "play_peak={play_peak}");
    }

    fn project_with_every_source() -> (tempfile::TempDir, PathBuf, VideoEditorState) {
        let directory = tempfile::tempdir().expect("temp directory");
        let project = directory.path().join("Take 1.poratake");
        std::fs::create_dir(&project).expect("project folder");
        std::fs::create_dir(project.join("music")).expect("music folder");
        for file in ["system.m4a", "mic.m4a", "recording.mov", "keys.json"] {
            std::fs::write(project.join(file), []).expect("source file");
        }
        std::fs::write(project.join("music/song.mp3"), []).expect("music file");

        let state = VideoEditorState {
            segments: vec![Segment::spanning(4.0)],
            source_duration: Some(4.0),
            music_tracks: vec![MusicTrack {
                id: "music-song".into(),
                file_name: "song.mp3".into(),
                end_time: 4.0,
                original_duration: 4.0,
                ..MusicTrack::default()
            }],
            ..VideoEditorState::default()
        };
        (directory, project, state)
    }

    #[test]
    fn the_preview_renders_the_same_stem_set_the_export_mixes() {
        let (_directory, project, mut state) = project_with_every_source();
        state.audio_style.keyboard_sound_enabled = true;

        let inputs = RebuildInputs::capture(&project, &state, &HashMap::new(), true);
        let sources = audio_tracks::Sources::resolve(&project);
        let expected = audio_tracks::stems(&sources, &state, 4.0);

        assert_eq!(inputs.stems, expected);
        assert_eq!(inputs.stems.len(), 3);
        assert!(inputs
            .stems
            .iter()
            .any(|stem| stem.volume == VolumeSource::SystemAudio));
        assert!(inputs
            .stems
            .iter()
            .any(|stem| stem.volume == VolumeSource::MicAudio));
        assert!(inputs
            .stems
            .iter()
            .any(|stem| stem.volume == VolumeSource::Track("music-song".into())));
        assert!(inputs.keyboard.is_some());
    }

    #[test]
    fn a_muted_music_track_leaves_the_preview_as_it_leaves_the_export() {
        let (_directory, project, mut state) = project_with_every_source();
        state.music_tracks[0].enabled = false;
        let inputs = RebuildInputs::capture(&project, &state, &HashMap::new(), true);
        assert!(inputs
            .stems
            .iter()
            .all(|stem| stem.volume != VolumeSource::Track("music-song".into())));
    }

    #[test]
    fn a_recording_without_a_system_stem_still_has_program_audio() {
        let (_directory, project, state) = project_with_every_source();
        std::fs::remove_file(project.join("system.m4a")).expect("remove system stem");
        std::fs::remove_file(project.join("mic.m4a")).expect("remove mic stem");

        let inputs = RebuildInputs::capture(&project, &state, &HashMap::new(), true);
        let program: Vec<_> = inputs.stems.iter().filter(|stem| stem.program).collect();
        assert_eq!(program.len(), 1);
        assert!(program[0].path.ends_with("recording.mov"));
    }

    #[test]
    fn absent_embedded_audio_skips_only_the_recording_fallback() {
        let (_directory, project, state) = project_with_every_source();
        let sidecar = project.join("system.m4a");
        let inputs = RebuildInputs::capture(&project, &state, &HashMap::new(), false);
        assert!(inputs.stems.iter().any(|stem| stem.path == sidecar));

        std::fs::remove_file(sidecar).unwrap();
        let inputs = RebuildInputs::capture(&project, &state, &HashMap::new(), false);
        assert_eq!(inputs.stems.len(), 2);
        assert!(inputs
            .stems
            .iter()
            .any(|stem| stem.path.ends_with("mic.m4a")));
        assert!(inputs.stems.iter().any(|stem| !stem.program));
        assert!(inputs
            .stems
            .iter()
            .all(|stem| !stem.path.ends_with("recording.mov")));
    }

    #[test]
    fn the_keyboard_click_track_follows_its_setting() {
        let (_directory, project, mut state) = project_with_every_source();
        assert!(
            RebuildInputs::capture(&project, &state, &HashMap::new(), true)
                .keyboard
                .is_none()
        );
        state.audio_style.keyboard_sound_enabled = true;
        assert!(
            RebuildInputs::capture(&project, &state, &HashMap::new(), true)
                .keyboard
                .is_some()
        );
        state.audio_style.keyboard_sound_volume = 0.0;
        assert!(
            RebuildInputs::capture(&project, &state, &HashMap::new(), true)
                .keyboard
                .is_some()
        );
    }

    #[test]
    fn stem_signature_ignores_all_track_and_style_volumes() {
        let first = VideoEditorState {
            segments: vec![Segment::spanning(4.0)],
            music_tracks: vec![MusicTrack {
                id: "track-1".into(),
                volume: 1.0,
                ..MusicTrack::default()
            }],
            ..VideoEditorState::default()
        };
        let mut second = first.clone();
        second.audio_style.system_audio_volume = 0.25;
        second.audio_style.mic_audio_volume = 0.5;
        second.music_tracks[0].volume = 0.1;
        assert_eq!(
            StemSignature::capture(&first),
            StemSignature::capture(&second)
        );
        second.segments[0].original_end = 3.0;
        assert_ne!(
            StemSignature::capture(&first),
            StemSignature::capture(&second)
        );
    }

    #[test]
    fn stem_signature_tracks_mic_noise_reduction_toggle() {
        let first = VideoEditorState {
            segments: vec![Segment::spanning(4.0)],
            ..VideoEditorState::default()
        };
        let mut second = first.clone();
        second.audio_style.mic_noise_reduction = true;
        assert_ne!(
            StemSignature::capture(&first),
            StemSignature::capture(&second)
        );
    }

    #[test]
    fn mic_noise_reduction_filters_only_mic_stem_and_matches_export_dsp() {
        let (_directory, project, mut state) = project_with_every_source();
        state.music_tracks.clear();
        state.source_duration = Some(0.5);
        state.segments = vec![Segment::spanning(0.5)];
        state.audio_style.mic_noise_reduction = true;

        let frames = AUDIO_SAMPLE_RATE as usize / 2;
        let raw_mic: audio::Pcm = (0..frames)
            .flat_map(|frame| {
                let phase =
                    frame as f64 * 40.0 * std::f64::consts::TAU / f64::from(AUDIO_SAMPLE_RATE);
                let sample = (phase.sin() * 10_000.0) as i16;
                [sample, sample]
            })
            .collect();
        let raw_system: audio::Pcm = (0..frames)
            .flat_map(|frame| {
                let phase =
                    frame as f64 * 440.0 * std::f64::consts::TAU / f64::from(AUDIO_SAMPLE_RATE);
                let sample = (phase.sin() * 8_000.0) as i16;
                [sample, sample]
            })
            .collect();

        let mic_path = project.join("mic.m4a");
        let system_path = project.join("system.m4a");
        let mut cache = HashMap::new();
        cache.insert(mic_path.clone(), Arc::new(raw_mic.clone()));
        cache.insert(system_path.clone(), Arc::new(raw_system.clone()));

        let inputs = RebuildInputs::capture(&project, &state, &cache, true);
        let built = build_stems(inputs);

        assert_eq!(built.cache.get(&mic_path).unwrap().as_ref(), &raw_mic);

        let system_stem = built
            .stems
            .iter()
            .find(|stem| stem.volume == VolumeSource::SystemAudio)
            .expect("system stem");
        let mic_stem = built
            .stems
            .iter()
            .find(|stem| stem.volume == VolumeSource::MicAudio)
            .expect("mic stem");

        let system_rendered: Vec<i16> = system_stem.samples.iter().collect();
        assert_eq!(system_rendered, raw_system);

        let mut expected_mic = raw_mic.clone();
        audio::apply_voice_clarity_i16(
            &mut expected_mic,
            AUDIO_SAMPLE_RATE,
            AUDIO_CHANNELS as usize,
        );
        let mic_rendered: Vec<i16> = mic_stem.samples.iter().collect();
        assert_eq!(mic_rendered, expected_mic);
        assert_ne!(mic_rendered, raw_mic);
    }
}
