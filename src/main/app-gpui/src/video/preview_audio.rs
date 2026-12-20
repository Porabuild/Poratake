use std::collections::HashMap;
use std::num::NonZero;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rodio::source::{SeekError, Source};
use rodio::{ChannelCount, MixerDeviceSink, Player, Sample, SampleRate};

use crate::video::audio;
use crate::video::audio_tracks::{self, VolumeSource};
use crate::video::encoder::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use crate::video::{keyboard_audio, sidecars};
use crate::windows::video_editor::model::{MusicTrack, Segment, VideoEditorState};

const RESYNC_THRESHOLD_SECONDS: f64 = 0.3;

fn channels() -> ChannelCount {
    NonZero::new(AUDIO_CHANNELS as u16).expect("stereo channels")
}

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

    fn get(&self, position: usize) -> Option<i16> {
        if position < self.silence {
            return Some(0);
        }
        self.samples[self.range.clone()]
            .get(position - self.silence)
            .copied()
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

/// Interleaved stereo 16-bit samples as a seekable rodio source, converting
/// to float on the fly so long timelines do not pay the `f32` copy.
struct PcmSource {
    samples: SharedPcm,
    position: usize,
}

impl PcmSource {
    fn at(samples: SharedPcm, offset: Duration) -> Self {
        let mut source = Self {
            samples,
            position: 0,
        };
        let _ = source.try_seek(offset);
        source
    }
}

impl Iterator for PcmSource {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        let sample = self.samples.get(self.position)?;
        self.position += 1;
        Some(sample as f32 / 32768.0)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.samples.len().saturating_sub(self.position);
        (remaining, Some(remaining))
    }
}

impl Source for PcmSource {
    fn current_span_len(&self) -> Option<usize> {
        if self.position >= self.samples.len() {
            return Some(0);
        }
        Some(self.samples.len())
    }

    fn channels(&self) -> ChannelCount {
        channels()
    }

    fn sample_rate(&self) -> SampleRate {
        sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        let frames = self.samples.len() / AUDIO_CHANNELS as usize;
        Some(Duration::from_secs_f64(
            frames as f64 / AUDIO_SAMPLE_RATE as f64,
        ))
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let channels = AUDIO_CHANNELS as usize;
        let frame = (pos.as_secs_f64() * AUDIO_SAMPLE_RATE as f64).round() as usize;
        let frames = self.samples.len() / channels;
        self.position = frame.min(frames) * channels;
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
        }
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
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StemSignature {
    segments: Vec<Segment>,
    music_tracks: Vec<MusicTrack>,
    source_duration: Option<f64>,
    system_audio_enabled: bool,
    mic_audio_enabled: bool,
    mic_noise_reduction: bool,
    keyboard_sound_enabled: bool,
    keyboard_sound_type: String,
}

impl StemSignature {
    pub fn capture(state: &VideoEditorState) -> Self {
        Self {
            segments: state.segments.clone(),
            music_tracks: state.music_tracks.clone(),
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

    BuiltStems {
        stems,
        cache,
        signature,
    }
}

struct Stem {
    player: Player,
    samples: SharedPcm,
}

impl Stem {
    fn seek(&self, offset: f64) {
        let position = Duration::from_secs_f64(offset.max(0.0));
        if !self.player.empty() {
            let _ = self.player.try_seek(position);
        }
        if self.player.empty() {
            self.player
                .append(PcmSource::at(self.samples.clone(), position));
        }
    }

    fn play_from(&self, offset: f64) {
        self.seek(offset);
        self.player.play();
    }
}

struct Playing {
    volume: VolumeSource,
    program: bool,
    stem: Stem,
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
}

struct Output {
    stems: Vec<Playing>,
    anchor: Option<(Instant, f64)>,
    playing: bool,
    device: OutputDevice,
}

impl Output {
    fn program(&self) -> impl Iterator<Item = &Playing> {
        self.stems.iter().filter(|stem| stem.program)
    }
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

    pub fn invalidate(&mut self, path: &Path) {
        self.cache.remove(path);
        self.built_once = false;
    }

    pub fn needs_rebuild(&self, state: &VideoEditorState) -> bool {
        !self.built_once || self.signature != StemSignature::capture(state)
    }

    /// `element.volume = enabled ? volume : 0` on the same state changes.
    pub fn apply_volumes(&self, state: &VideoEditorState) {
        let Some(output) = &self.output else {
            return;
        };
        for stem in &output.stems {
            stem.stem
                .player
                .set_volume(stem.volume.resolve(state).clamp(0.0, 4.0) as f32);
        }
    }

    /// Installs freshly rendered stems, replacing the players. Keeps the
    /// previous transport state so a rebuild mid-playback resumes in place.
    /// A stem-less project records the build and stays silent without holding
    /// an audio device.
    pub fn install(&mut self, built: BuiltStems, state: &VideoEditorState, offset: f64) {
        if built.stems.is_empty() {
            self.cache = built.cache;
            self.signature = built.signature;
            self.built_once = true;
            self.output = None;
            return;
        }
        let playing = self.output.as_ref().is_some_and(|output| output.playing);
        let device = match self.take_or_open_device() {
            Some(device) => device,
            None => {
                self.cache = built.cache;
                return;
            }
        };
        self.cache = built.cache;
        self.signature = built.signature;
        self.built_once = true;
        let mut output = Output {
            stems: Vec::new(),
            anchor: None,
            playing,
            device,
        };
        for stem in built.stems {
            let player = connect(&output.device, stem.samples);
            output.stems.push(Playing {
                volume: stem.volume,
                program: stem.program,
                stem: player,
            });
        }
        self.output = Some(output);
        self.apply_volumes(state);
        if playing {
            self.seek_all(offset);
            self.set_playing(true);
        } else {
            self.pause_all();
        }
    }

    /// Follows the playhead while playing: starts, pauses through the silent
    /// first-frame section, and re-anchors on jumps or drift.
    pub fn transport(&mut self, playing: bool, offset: f64) {
        if !playing || offset < 0.0 || !self.has_samples() {
            self.pause_all();
            return;
        }
        let Some(output) = self.output.as_mut() else {
            return;
        };
        match output.anchor {
            None => {
                self.seek_all(offset);
                self.set_playing(true);
            }
            Some((at, anchor)) => {
                let drift = (offset - anchor) - at.elapsed().as_secs_f64();
                if drift.abs() > RESYNC_THRESHOLD_SECONDS {
                    self.seek_all(offset);
                    self.set_playing(true);
                }
            }
        }
    }

    /// Plays the program stems at the scrub position while paused. Music
    /// stays silent, matching `useMusicPlayback`, which only syncs while
    /// playing.
    pub fn scrub_to(&mut self, offset: f64) {
        if !self.has_program() {
            return;
        }
        let Some(output) = self.output.as_mut() else {
            return;
        };
        output.anchor = None;
        output.playing = false;
        for stem in output.stems.iter().filter(|stem| stem.program) {
            stem.stem.play_from(offset);
        }
    }

    pub fn stop_scrub(&mut self) {
        let Some(output) = self.output.as_mut() else {
            return;
        };
        if output.playing {
            return;
        }
        for stem in output.stems.iter().filter(|stem| stem.program) {
            stem.stem.player.pause();
        }
    }

    pub fn pause_all(&mut self) {
        let Some(output) = self.output.as_mut() else {
            return;
        };
        output.anchor = None;
        output.playing = false;
        self.pause_players();
    }

    fn pause_players(&self) {
        let Some(output) = &self.output else {
            return;
        };
        for stem in &output.stems {
            stem.stem.player.pause();
        }
    }

    fn seek_all(&mut self, offset: f64) {
        let Some(output) = self.output.as_mut() else {
            return;
        };
        output.anchor = Some((Instant::now(), offset.max(0.0)));
        for stem in &output.stems {
            stem.stem.seek(offset);
        }
    }

    fn set_playing(&mut self, playing: bool) {
        let Some(output) = self.output.as_mut() else {
            return;
        };
        output.playing = playing;
        if !playing {
            self.pause_players();
            return;
        }
        for stem in &output.stems {
            stem.stem.player.play();
        }
    }

    pub(crate) fn has_samples(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|output| !output.stems.is_empty())
    }

    fn has_program(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|output| output.program().next().is_some())
    }

    fn take_or_open_device(&mut self) -> Option<OutputDevice> {
        if let Some(output) = self.output.take() {
            return Some(output.device);
        }
        match rodio::DeviceSinkBuilder::open_default_sink() {
            Ok(device) => Some(OutputDevice::Native(device)),
            Err(error) => {
                if !self.device_error_logged {
                    self.device_error_logged = true;
                    eprintln!("[preview-audio] no audio device: {error}");
                }
                None
            }
        }
    }
}

fn connect(device: &OutputDevice, samples: SharedPcm) -> Stem {
    let player = Player::connect_new(device.mixer());
    player.append(PcmSource::at(samples.clone(), Duration::ZERO));
    player.pause();
    Stem { player, samples }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installing_new_stems_preserves_playing_and_paused_transport() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct MixerThread {
            stop: Arc<AtomicBool>,
            worker: Option<std::thread::JoinHandle<()>>,
        }

        impl Drop for MixerThread {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Release);
                if let Some(worker) = self.worker.take() {
                    worker.join().unwrap();
                }
            }
        }

        let (mixer, mut source) = rodio::mixer::mixer(channels(), sample_rate());
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let _worker = MixerThread {
            stop,
            worker: Some(std::thread::spawn(move || {
                while !worker_stop.load(Ordering::Acquire) {
                    let _ = source.next();
                    std::thread::yield_now();
                }
            })),
        };
        let state = VideoEditorState::default();
        let build = || BuiltStems {
            stems: vec![BuiltStem {
                volume: VolumeSource::SystemAudio,
                program: true,
                samples: Arc::new(vec![0; AUDIO_SAMPLE_RATE as usize * 2]).into(),
            }],
            cache: HashMap::new(),
            signature: StemSignature::capture(&state),
        };
        let device = OutputDevice::Software(mixer);
        let original = connect(
            &device,
            Arc::new(vec![0; AUDIO_SAMPLE_RATE as usize * 2]).into(),
        );
        original.player.play();
        let mut preview = PreviewAudio {
            output: Some(Output {
                stems: vec![Playing {
                    volume: VolumeSource::SystemAudio,
                    program: true,
                    stem: original,
                }],
                anchor: None,
                playing: true,
                device,
            }),
            ..PreviewAudio::default()
        };

        preview.install(build(), &state, 0.25);
        let output = preview.output.as_ref().unwrap();
        assert!(output.playing);
        assert_eq!(output.anchor.unwrap().1, 0.25);
        assert!(!output.stems[0].stem.player.is_paused());

        preview.pause_all();
        preview.install(build(), &state, 0.5);
        let output = preview.output.as_ref().unwrap();
        assert!(!output.playing);
        assert!(output.anchor.is_none());
        assert!(output.stems[0].stem.player.is_paused());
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
    fn pcm_source_converts_and_seeks_on_frame_boundaries() {
        let samples = Arc::new(vec![0i16, 32767, -32768, 16384]);
        let mut source = PcmSource::at(samples.into(), Duration::ZERO);
        assert_eq!(source.channels(), channels());
        assert_eq!(source.sample_rate(), sample_rate());
        assert_eq!(source.next(), Some(0.0));
        assert!((source.next().expect("sample") - 0.9999695).abs() < 1e-6);
        source
            .try_seek(Duration::from_secs_f64(1.0 / AUDIO_SAMPLE_RATE as f64))
            .expect("seek");
        assert_eq!(source.next(), Some(-1.0));
        assert_eq!(source.next(), Some(0.5));
        assert_eq!(source.next(), None);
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
            let length = expected.len() / 2;
            for frame in [0, 479, 480, length, length + 1] {
                let offset = Duration::from_secs_f64(frame as f64 / f64::from(AUDIO_SAMPLE_RATE));
                let preview = PcmSource::at(shared.clone(), offset);
                let first = frame.min(length) * 2;
                assert!(preview.eq(expected[first..]
                    .iter()
                    .map(|&sample| sample as f32 / 32768.0)));
            }
        }
    }

    #[test]
    fn an_ended_stem_can_play_again_from_a_seek() {
        let (mixer, mut output) = rodio::mixer::mixer(channels(), sample_rate());
        let device = OutputDevice::Software(mixer);
        let stem = connect(&device, Arc::new(vec![16384; 4800]).into());
        stem.player.play();
        let mut heard_initial = false;
        for _ in 0..100_000 {
            heard_initial |= output.next().is_some_and(|sample| sample > 0.1);
            if stem.player.empty() {
                break;
            }
        }
        assert!(heard_initial && stem.player.empty());
        stem.play_from(0.0);
        assert!(!stem.player.empty(), "a finished stem must be requeued");
        assert!((0..100_000).any(|_| output.next().is_some_and(|sample| sample > 0.1)));
    }

    #[test]
    fn scrubbing_and_replay_restore_ended_program_and_music_stems() {
        let (mixer, mut output) = rodio::mixer::mixer(channels(), sample_rate());
        let device = OutputDevice::Software(mixer);
        let mut samples = vec![8192; 2400];
        samples.extend(vec![24576; 2400]);
        let samples = Arc::new(samples);
        let program = connect(&device, samples.clone().into());
        let music = connect(&device, samples.into());
        program.player.play();
        music.player.play();
        let mut preview = PreviewAudio {
            output: Some(Output {
                stems: vec![
                    Playing {
                        volume: VolumeSource::SystemAudio,
                        program: true,
                        stem: program,
                    },
                    Playing {
                        volume: VolumeSource::Track("music".into()),
                        program: false,
                        stem: music,
                    },
                ],
                anchor: None,
                playing: false,
                device,
            }),
            ..PreviewAudio::default()
        };
        for _ in 0..100_000 {
            let _ = output.next();
            if preview
                .output
                .as_ref()
                .unwrap()
                .stems
                .iter()
                .all(|stem| stem.stem.player.empty())
            {
                break;
            }
        }
        assert!(preview
            .output
            .as_ref()
            .unwrap()
            .stems
            .iter()
            .all(|stem| stem.stem.player.empty()));
        for _ in 0..100 {
            let _ = output.next();
        }
        preview.scrub_to(0.025);
        let stems = &preview.output.as_ref().unwrap().stems;
        assert!(!stems[0].stem.player.empty());
        assert!(stems[1].stem.player.empty());
        assert!((0..100_000).any(|_| output.next().is_some_and(|sample| sample > 0.7)));
        for _ in 0..100_000 {
            let _ = output.next();
            if preview.output.as_ref().unwrap().stems[0]
                .stem
                .player
                .empty()
            {
                break;
            }
        }
        assert!(preview.output.as_ref().unwrap().stems[0]
            .stem
            .player
            .empty());
        preview.stop_scrub();
        preview.transport(true, 0.025);
        assert!(preview
            .output
            .as_ref()
            .unwrap()
            .stems
            .iter()
            .all(|stem| !stem.stem.player.empty()));
        assert!((0..100_000).any(|_| output.next().is_some_and(|sample| sample > 1.0)));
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
    fn stem_signature_ignores_volumes() {
        let first = VideoEditorState {
            segments: vec![Segment::spanning(4.0)],
            ..VideoEditorState::default()
        };
        let mut second = first.clone();
        second.audio_style.system_audio_volume = 0.25;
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
