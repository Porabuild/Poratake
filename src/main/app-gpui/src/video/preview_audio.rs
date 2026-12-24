use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
#[cfg(test)]
use std::num::NonZero;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock, Weak};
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
const DEVICE_RETRY_COOLDOWN: Duration = Duration::from_secs(2);
const IN_MEMORY_MAX_SAMPLES: usize = 7_200_000 * AUDIO_CHANNELS as usize;
const PAGED_CHUNK_SAMPLES: usize = 16 * AUDIO_SAMPLE_RATE as usize * AUDIO_CHANNELS as usize;
const PAGED_MAX_CHUNKS: usize = 4;
const STREAM_CHUNK_FRAMES: usize = 2048;
const STREAM_CHUNK_SAMPLES: usize = STREAM_CHUNK_FRAMES * AUDIO_CHANNELS as usize;
const VOICE_CLARITY_PREROLL_SAMPLES: usize = AUDIO_SAMPLE_RATE as usize * AUDIO_CHANNELS as usize;
const DECLICK_FRAMES: usize = 240;
const GAIN_SMOOTH_STEP: f32 = 1.0 / 240.0;
const RESAMPLE_CHUNK_FRAMES: usize = 256;

static NEXT_PAGED_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
fn channels() -> ChannelCount {
    NonZero::new(AUDIO_CHANNELS as u16).expect("stereo channels")
}

#[cfg(test)]
fn sample_rate() -> SampleRate {
    NonZero::new(AUDIO_SAMPLE_RATE).expect("audio sample rate")
}

pub struct PagedAudioInner {
    path: PathBuf,
    total_samples: usize,
    file: Mutex<File>,
    chunks: RwLock<VecDeque<(usize, Arc<[i16]>)>>,
    in_flight: parking_lot::Mutex<Vec<usize>>,
}

struct InFlightGuard<'a> {
    inner: &'a PagedAudioInner,
    chunk_index: usize,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        let mut in_flight = self.inner.in_flight.lock();
        if let Some(pos) = in_flight.iter().position(|&idx| idx == self.chunk_index) {
            in_flight.swap_remove(pos);
        }
    }
}

impl Drop for PagedAudioInner {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

struct PrefetchQueue {
    tx: mpsc::SyncSender<(Weak<PagedAudioInner>, usize)>,
}

fn prefetch_queue() -> &'static PrefetchQueue {
    static QUEUE: OnceLock<PrefetchQueue> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<(Weak<PagedAudioInner>, usize)>(64);
        let _ = std::thread::Builder::new()
            .name("preview-audio-prefetch".into())
            .spawn(move || {
                while let Ok((weak, chunk_index)) = rx.recv() {
                    if let Some(inner) = weak.upgrade() {
                        let _ = inner.load_chunk(chunk_index);
                    }
                }
            });
        PrefetchQueue { tx }
    })
}

struct PagedAudioWriter {
    path: Option<PathBuf>,
    file: Option<File>,
    total_samples: usize,
    bytes: Vec<u8>,
}

impl Drop for PagedAudioWriter {
    fn drop(&mut self) {
        self.file.take();
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl PagedAudioWriter {
    fn create() -> Option<Self> {
        let id = NEXT_PAGED_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("poratake-audio-{}-{id}.s16le", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .ok()?;
        Some(Self {
            path: Some(path),
            file: Some(file),
            total_samples: 0,
            bytes: Vec::with_capacity(65_536),
        })
    }

    fn write_samples(&mut self, samples: &[i16]) -> std::io::Result<()> {
        let Some(file) = self.file.as_mut() else {
            return Err(std::io::Error::other("paged writer already finalized"));
        };
        for chunk in samples.chunks(32_768) {
            self.bytes.clear();
            for &sample in chunk {
                self.bytes.extend_from_slice(&sample.to_le_bytes());
            }
            file.write_all(&self.bytes)?;
        }
        self.total_samples = self.total_samples.saturating_add(samples.len());
        Ok(())
    }

    fn finish(mut self) -> Option<PagedAudioInner> {
        let mut file = self.file.take()?;
        if file.flush().is_err() {
            return None;
        }
        let path = self.path.take()?;
        let total_samples = self.total_samples;
        Some(PagedAudioInner {
            path,
            total_samples,
            file: Mutex::new(file),
            chunks: RwLock::new(VecDeque::with_capacity(PAGED_MAX_CHUNKS)),
            in_flight: parking_lot::Mutex::new(Vec::new()),
        })
    }
}

impl PagedAudioInner {
    #[cfg(test)]
    fn create(samples: &[i16]) -> Option<Self> {
        let mut writer = PagedAudioWriter::create()?;
        writer.write_samples(samples).ok()?;
        writer.finish()
    }

    fn is_chunk_cached(&self, chunk_index: usize) -> bool {
        self.chunks
            .try_read()
            .is_some_and(|chunks| chunks.iter().any(|(idx, _)| *idx == chunk_index))
    }

    fn enqueue_prefetch(
        self: &Arc<Self>,
        chunk_index: usize,
        cached_guard: Option<&VecDeque<(usize, Arc<[i16]>)>>,
    ) {
        if chunk_index.saturating_mul(PAGED_CHUNK_SAMPLES) >= self.total_samples {
            return;
        }
        let already_cached = match cached_guard {
            Some(chunks) => chunks.iter().any(|(idx, _)| *idx == chunk_index),
            None => self.is_chunk_cached(chunk_index),
        };
        if already_cached {
            return;
        }
        let Some(mut in_flight) = self.in_flight.try_lock() else {
            return;
        };
        if in_flight.contains(&chunk_index) {
            return;
        }
        in_flight.push(chunk_index);
        drop(in_flight);
        if prefetch_queue()
            .tx
            .try_send((Arc::downgrade(self), chunk_index))
            .is_err()
        {
            let mut in_flight = self.in_flight.lock();
            if let Some(pos) = in_flight.iter().position(|&idx| idx == chunk_index) {
                in_flight.swap_remove(pos);
            }
        }
    }

    pub(crate) fn prefetch_at(self: &Arc<Self>, sample_pos: usize) {
        if sample_pos >= self.total_samples {
            return;
        }
        let chunk_index = sample_pos / PAGED_CHUNK_SAMPLES;
        self.enqueue_prefetch(chunk_index, None);
        self.enqueue_prefetch(chunk_index + 1, None);
    }

    fn load_chunk(&self, chunk_index: usize) -> Arc<[i16]> {
        let _in_flight_guard = InFlightGuard {
            inner: self,
            chunk_index,
        };
        {
            let chunks = self.chunks.read();
            if let Some((_, data)) = chunks.iter().find(|(idx, _)| *idx == chunk_index) {
                return data.clone();
            }
        }
        let sample_start = chunk_index * PAGED_CHUNK_SAMPLES;
        let sample_len = self
            .total_samples
            .saturating_sub(sample_start)
            .min(PAGED_CHUNK_SAMPLES);
        let mut pcm = vec![0_i16; sample_len];
        if sample_len > 0 {
            if let Ok(mut file) = self.file.lock() {
                if file
                    .seek(SeekFrom::Start((sample_start as u64) * 2))
                    .is_ok()
                {
                    let mut byte_buf = [0_u8; 65_536];
                    let mut written = 0usize;
                    let mut carry: Option<u8> = None;
                    while written < sample_len {
                        let remaining_bytes = (sample_len - written) * 2;
                        let carry_len = usize::from(carry.is_some());
                        let want = remaining_bytes
                            .saturating_sub(carry_len)
                            .min(byte_buf.len() - carry_len);
                        if want == 0 {
                            break;
                        }
                        if let Some(byte) = carry.take() {
                            byte_buf[0] = byte;
                        }
                        let read = match file.read(&mut byte_buf[carry_len..carry_len + want]) {
                            Ok(0) => break,
                            Ok(n) => carry_len + n,
                            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        };
                        let even = read & !1;
                        let pairs = byte_buf[..even].as_chunks::<2>().0;
                        let take = pairs.len().min(sample_len - written);
                        for (dst, pair) in pcm[written..written + take].iter_mut().zip(pairs) {
                            *dst = i16::from_le_bytes(*pair);
                        }
                        written += take;
                        if read & 1 == 1 {
                            carry = Some(byte_buf[even]);
                        }
                    }
                }
            }
        }
        let data: Arc<[i16]> = Arc::from(pcm);
        {
            let mut chunks = self.chunks.write();
            if let Some(pos) = chunks.iter().position(|(idx, _)| *idx == chunk_index) {
                chunks.remove(pos);
            } else if chunks.len() >= PAGED_MAX_CHUNKS {
                chunks.pop_front();
            }
            chunks.push_back((chunk_index, data.clone()));
        }
        data
    }

    fn read_range_nonblocking(self: &Arc<Self>, start: usize, out: &mut [i16]) {
        if out.is_empty() || start >= self.total_samples {
            out.fill(0);
            return;
        }
        let available = out.len().min(self.total_samples - start);
        let mut written = 0usize;
        let guard = self.chunks.try_read();
        let cached_ref = guard.as_deref();
        while written < available {
            let pos = start + written;
            let chunk_index = pos / PAGED_CHUNK_SAMPLES;
            let chunk_offset = pos % PAGED_CHUNK_SAMPLES;
            let next_boundary = (chunk_index + 1)
                .saturating_mul(PAGED_CHUNK_SAMPLES)
                .min(self.total_samples);
            let span = (available - written).min(next_boundary - pos);
            let copied = cached_ref.is_some_and(|chunks| {
                chunks
                    .iter()
                    .find(|(idx, _)| *idx == chunk_index)
                    .is_some_and(|(_, chunk)| {
                        if chunk_offset >= chunk.len() {
                            return false;
                        }
                        let take = span.min(chunk.len() - chunk_offset);
                        out[written..written + take]
                            .copy_from_slice(&chunk[chunk_offset..chunk_offset + take]);
                        if take < span {
                            out[written + take..written + span].fill(0);
                        }
                        true
                    })
            });
            if !copied {
                out[written..written + span].fill(0);
                self.enqueue_prefetch(chunk_index, cached_ref);
            }
            self.enqueue_prefetch(chunk_index + 1, cached_ref);
            written += span;
        }
        if available < out.len() {
            out[available..].fill(0);
        }
    }

    fn read_range(&self, start: usize, out: &mut [i16]) {
        if out.is_empty() || start >= self.total_samples {
            out.fill(0);
            return;
        }
        let available = out.len().min(self.total_samples - start);
        let mut written = 0usize;
        while written < available {
            let pos = start + written;
            let chunk_index = pos / PAGED_CHUNK_SAMPLES;
            let chunk_offset = pos % PAGED_CHUNK_SAMPLES;
            let chunk = self.load_chunk(chunk_index);
            if chunk_offset >= chunk.len() {
                out[written..available].fill(0);
                break;
            }
            let take = (available - written).min(chunk.len() - chunk_offset);
            out[written..written + take].copy_from_slice(&chunk[chunk_offset..chunk_offset + take]);
            written += take;
        }
        if available < out.len() {
            out[available..].fill(0);
        }
    }
}

#[derive(Clone)]
pub enum AudioBuffer {
    InMemory(Arc<audio::Pcm>),
    Paged(Arc<PagedAudioInner>),
}

struct AudioBufferBuilder {
    in_memory_limit: usize,
    memory: Vec<i16>,
    writer: Option<PagedAudioWriter>,
    spill_unavailable: bool,
    failed: bool,
}

impl AudioBufferBuilder {
    fn new(in_memory_limit: usize) -> Self {
        Self {
            in_memory_limit,
            memory: Vec::new(),
            writer: None,
            spill_unavailable: false,
            failed: false,
        }
    }

    fn push(&mut self, chunk: &[i16]) -> bool {
        if let Some(paged) = self.writer.as_mut() {
            if paged.write_samples(chunk).is_err() {
                self.failed = true;
                return false;
            }
            return true;
        }
        if !self.spill_unavailable
            && self.memory.len().saturating_add(chunk.len()) > self.in_memory_limit
        {
            if let Some(mut paged) = PagedAudioWriter::create() {
                if (!self.memory.is_empty() && paged.write_samples(&self.memory).is_err())
                    || paged.write_samples(chunk).is_err()
                {
                    self.failed = true;
                    return false;
                }
                self.memory = Vec::new();
                self.writer = Some(paged);
                return true;
            }
            self.spill_unavailable = true;
        }
        self.memory.extend_from_slice(chunk);
        true
    }

    fn finish(self) -> Option<AudioBuffer> {
        if self.failed {
            return None;
        }
        if let Some(paged) = self.writer {
            let inner = Arc::new(paged.finish()?);
            if inner.total_samples == 0 {
                return None;
            }
            return Some(AudioBuffer::Paged(inner));
        }
        (!self.memory.is_empty()).then(|| AudioBuffer::InMemory(Arc::new(self.memory)))
    }
}

impl AudioBuffer {
    pub fn decode_from_path(path: &Path) -> Option<Self> {
        Self::decode_from_path_with_limit(path, IN_MEMORY_MAX_SAMPLES)
    }

    pub(crate) fn decode_from_path_with_limit(path: &Path, in_memory_limit: usize) -> Option<Self> {
        let mut builder = AudioBufferBuilder::new(in_memory_limit);
        let ok = audio::decode_streaming(path, &mut |chunk| builder.push(chunk));
        if !ok {
            return None;
        }
        builder.finish()
    }

    #[cfg(test)]
    pub(crate) fn from_pcm_paged(samples: &[i16]) -> Option<Self> {
        PagedAudioInner::create(samples).map(|paged| Self::Paged(Arc::new(paged)))
    }

    pub fn len(&self) -> usize {
        match self {
            Self::InMemory(samples) => samples.len(),
            Self::Paged(paged) => paged.total_samples,
        }
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn read_range(&self, start: usize, out: &mut [i16]) {
        match self {
            Self::InMemory(samples) => {
                if out.is_empty() || start >= samples.len() {
                    out.fill(0);
                    return;
                }
                let take = out.len().min(samples.len() - start);
                out[..take].copy_from_slice(&samples[start..start + take]);
                if take < out.len() {
                    out[take..].fill(0);
                }
            }
            Self::Paged(paged) => paged.read_range(start, out),
        }
    }

    pub(crate) fn read_range_nonblocking(&self, start: usize, out: &mut [i16]) {
        match self {
            Self::InMemory(samples) => {
                if out.is_empty() || start >= samples.len() {
                    out.fill(0);
                    return;
                }
                let take = out.len().min(samples.len() - start);
                out[..take].copy_from_slice(&samples[start..start + take]);
                if take < out.len() {
                    out[take..].fill(0);
                }
            }
            Self::Paged(paged) => paged.read_range_nonblocking(start, out),
        }
    }

    pub(crate) fn prefetch_at(&self, sample_pos: usize) {
        if let Self::Paged(paged) = self {
            paged.prefetch_at(sample_pos);
        }
    }

    fn source_range(&self, placement: &audio::Placement) -> Range<usize> {
        placement.source_range_len(self.len())
    }

    #[cfg(test)]
    fn shares_arc(&self, other: &Arc<audio::Pcm>) -> bool {
        match self {
            Self::InMemory(samples) => Arc::ptr_eq(samples, other),
            Self::Paged(_) => false,
        }
    }
}

impl From<Arc<audio::Pcm>> for AudioBuffer {
    fn from(samples: Arc<audio::Pcm>) -> Self {
        Self::InMemory(samples)
    }
}

#[derive(Clone)]
pub(crate) struct ClipDescriptor {
    buffer: AudioBuffer,
    source_start: usize,
    timeline_start: usize,
    length: usize,
    voice_clarity: bool,
}

impl ClipDescriptor {
    fn end(&self) -> usize {
        self.timeline_start.saturating_add(self.length)
    }
}

#[derive(Clone)]
enum SharedPcmInner {
    Clips {
        clips: Arc<[ClipDescriptor]>,
        total_len: usize,
    },
    Keyboard(keyboard_audio::KeyboardTimeline),
}

#[derive(Clone)]
pub struct SharedPcm {
    inner: SharedPcmInner,
}

impl SharedPcm {
    #[cfg(test)]
    fn placed_with_clarity(
        buffer: AudioBuffer,
        placement: &audio::Placement,
        voice_clarity: bool,
    ) -> Self {
        let clip = build_clip(buffer, placement, voice_clarity);
        Self::from_clips(vec![clip])
    }

    #[cfg(test)]
    fn placed(samples: Arc<audio::Pcm>, placement: &audio::Placement) -> Self {
        Self::placed_with_clarity(AudioBuffer::from(samples), placement, false)
    }

    fn from_clips(clips: Vec<ClipDescriptor>) -> Self {
        let total_len = clips.iter().map(ClipDescriptor::end).max().unwrap_or(0);
        Self {
            inner: SharedPcmInner::Clips {
                clips: Arc::from(clips),
                total_len,
            },
        }
    }

    pub(crate) fn from_keyboard(timeline: keyboard_audio::KeyboardTimeline) -> Self {
        Self {
            inner: SharedPcmInner::Keyboard(timeline),
        }
    }

    pub(crate) fn stream_from_shared(shared: SharedPcm) -> SharedPcmReader {
        SharedPcmReader::new(shared)
    }

    pub(crate) fn stream_from_keyboard(
        timeline: keyboard_audio::KeyboardTimeline,
    ) -> SharedPcmReader {
        SharedPcmReader::new(Self::from_keyboard(timeline))
    }

    fn len(&self) -> usize {
        match &self.inner {
            SharedPcmInner::Clips { total_len, .. } => *total_len,
            SharedPcmInner::Keyboard(timeline) => timeline.total_samples(),
        }
    }

    #[cfg(test)]
    fn shares_buffer(&self, other: &Arc<audio::Pcm>) -> bool {
        match &self.inner {
            SharedPcmInner::Clips { clips, .. } => {
                clips.len() == 1 && clips[0].buffer.shares_arc(other)
            }
            SharedPcmInner::Keyboard(_) => false,
        }
    }

    fn prefetch_at(&self, sample_pos: usize) {
        if let SharedPcmInner::Clips { clips, .. } = &self.inner {
            for clip in clips.iter() {
                if clip.length == 0 {
                    continue;
                }
                if sample_pos >= clip.timeline_start && sample_pos < clip.end() {
                    clip.buffer
                        .prefetch_at(clip.source_start + (sample_pos - clip.timeline_start));
                } else if clip.timeline_start > sample_pos
                    && clip.timeline_start - sample_pos <= PAGED_CHUNK_SAMPLES
                {
                    clip.buffer.prefetch_at(clip.source_start);
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn iter(&self) -> impl Iterator<Item = i16> {
        SharedPcmReader::new(self.clone())
    }
}

fn build_clip(
    buffer: AudioBuffer,
    placement: &audio::Placement,
    voice_clarity: bool,
) -> ClipDescriptor {
    build_clip_with_limit(buffer, placement, voice_clarity, IN_MEMORY_MAX_SAMPLES)
}

fn preroll_voice_clarity(
    filter: &mut audio::VoiceClarityFilter,
    target_start: usize,
    preroll_buf: &mut Vec<i16>,
    float_buf: &mut Vec<f32>,
    mut read: impl FnMut(usize, &mut [i16]),
) {
    let preroll_start = target_start.saturating_sub(VOICE_CLARITY_PREROLL_SAMPLES) & !1;
    let mut cursor = preroll_start;
    if cursor < target_start {
        preroll_buf.resize(STREAM_CHUNK_SAMPLES, 0);
    }
    while cursor < target_start {
        let take = (target_start - cursor).min(STREAM_CHUNK_SAMPLES);
        read(cursor, &mut preroll_buf[..take]);
        float_buf.clear();
        float_buf.extend(
            preroll_buf[..take]
                .iter()
                .map(|&sample| f32::from(sample) / 32_768.0),
        );
        filter.process(float_buf);
        cursor += take;
    }
}

fn build_clip_with_limit(
    buffer: AudioBuffer,
    placement: &audio::Placement,
    voice_clarity: bool,
    in_memory_limit: usize,
) -> ClipDescriptor {
    let range = buffer.source_range(placement);
    if placement.changes_speed() {
        let channels = AUDIO_CHANNELS as usize;
        let total_source_frames = range.len() / channels;
        let mut builder = AudioBufferBuilder::new(in_memory_limit);
        let mut float_buf = Vec::new();
        let mut filter = voice_clarity.then(|| {
            let mut filter = audio::VoiceClarityFilter::new(AUDIO_SAMPLE_RATE, channels);
            let mut preroll_buf = Vec::new();
            preroll_voice_clarity(
                &mut filter,
                range.start,
                &mut preroll_buf,
                &mut float_buf,
                |start, dst| buffer.read_range(start, dst),
            );
            filter
        });
        audio::time_stretch_streaming(
            total_source_frames,
            placement.speed,
            |start_frame, out| {
                buffer.read_range(range.start + start_frame * channels, out);
                if let Some(filter) = filter.as_mut() {
                    filter.process_i16(out, &mut float_buf);
                }
            },
            |chunk| builder.push(chunk),
        );
        let stretched = builder
            .finish()
            .unwrap_or_else(|| AudioBuffer::InMemory(Arc::new(Vec::new())));
        let (silence, length) = placement.output_lengths(stretched.len());
        return ClipDescriptor {
            buffer: stretched,
            source_start: 0,
            timeline_start: silence,
            length,
            voice_clarity: false,
        };
    }
    let (silence, length) = placement.output_lengths(range.len());
    ClipDescriptor {
        buffer,
        source_start: range.start,
        timeline_start: silence,
        length,
        voice_clarity,
    }
}

impl From<Arc<audio::Pcm>> for SharedPcm {
    fn from(samples: Arc<audio::Pcm>) -> Self {
        let len = samples.len();
        Self::from_clips(vec![ClipDescriptor {
            buffer: AudioBuffer::InMemory(samples),
            source_start: 0,
            timeline_start: 0,
            length: len,
            voice_clarity: false,
        }])
    }
}

struct ActiveFilter {
    clip_index: usize,
    next_source_sample: usize,
    filter: audio::VoiceClarityFilter,
}

pub(crate) struct SharedPcmReader {
    shared: SharedPcm,
    position: usize,
    chunk_start: usize,
    chunk_len: usize,
    chunk: Vec<i16>,
    scratch: Vec<i16>,
    preroll_buf: Vec<i16>,
    acc: Vec<f32>,
    float_buf: Vec<f32>,
    filter_states: Vec<ActiveFilter>,
    realtime: bool,
}

impl SharedPcmReader {
    fn new(shared: SharedPcm) -> Self {
        Self::with_realtime(shared, false)
    }

    fn new_realtime(shared: SharedPcm) -> Self {
        Self::with_realtime(shared, true)
    }

    fn with_realtime(shared: SharedPcm, realtime: bool) -> Self {
        Self {
            shared,
            position: 0,
            chunk_start: 0,
            chunk_len: 0,
            chunk: vec![0_i16; STREAM_CHUNK_SAMPLES],
            scratch: Vec::new(),
            preroll_buf: Vec::new(),
            acc: Vec::new(),
            float_buf: Vec::new(),
            filter_states: Vec::new(),
            realtime,
        }
    }

    fn frames(&self) -> usize {
        self.shared.len() / AUDIO_CHANNELS as usize
    }

    fn read_pair(&mut self, frame: usize) -> (f32, f32) {
        let pos = frame * AUDIO_CHANNELS as usize;
        if pos + 1 >= self.shared.len() {
            return (0.0, 0.0);
        }
        if pos < self.chunk_start || pos + 1 >= self.chunk_start + self.chunk_len {
            let aligned = pos & !1;
            self.seek(aligned);
            self.fill_chunk();
        }
        let offset = pos - self.chunk_start;
        if offset + 1 >= self.chunk_len {
            return (0.0, 0.0);
        }
        (
            self.chunk[offset] as f32 / 32_768.0,
            self.chunk[offset + 1] as f32 / 32_768.0,
        )
    }

    pub(crate) fn read_samples(&mut self, start_sample: usize, out: &mut [i16]) {
        if out.is_empty() {
            return;
        }
        let total = self.shared.len();
        if start_sample >= total {
            out.fill(0);
            self.position = total;
            return;
        }
        self.seek(start_sample);
        let available = out.len().min(total - start_sample);
        let mut written = 0usize;
        while written < available {
            if self.position < self.chunk_start
                || self.position >= self.chunk_start + self.chunk_len
            {
                self.fill_chunk();
                if self.chunk_len == 0 {
                    break;
                }
            }
            let offset = self.position - self.chunk_start;
            let take = (available - written).min(self.chunk_len - offset);
            out[written..written + take].copy_from_slice(&self.chunk[offset..offset + take]);
            written += take;
            self.position += take;
        }
        if written < out.len() {
            out[written..].fill(0);
        }
    }

    fn seek(&mut self, sample_pos: usize) {
        let clamped = sample_pos.min(self.shared.len());
        if clamped >= self.chunk_start && clamped < self.chunk_start + self.chunk_len {
            self.position = clamped;
            return;
        }
        self.position = clamped;
        self.chunk_start = clamped;
        self.chunk_len = 0;
    }

    fn clip_overlap(clip: &ClipDescriptor, aligned: usize, end: usize) -> (usize, usize, usize) {
        let overlap_start = aligned.max(clip.timeline_start);
        let overlap_end = end.min(clip.end());
        let dst_start = overlap_start - aligned;
        let count = overlap_end - overlap_start;
        let source_start = clip.source_start + (overlap_start - clip.timeline_start);
        (dst_start, count, source_start)
    }

    fn fill_chunk(&mut self) {
        let total = self.shared.len();
        if self.position >= total {
            self.chunk_start = total;
            self.chunk_len = 0;
            return;
        }
        let aligned = self.position & !1;
        let len = (total - aligned).min(STREAM_CHUNK_SAMPLES);
        match &self.shared.inner {
            SharedPcmInner::Keyboard(timeline) => {
                timeline.render_range(aligned, &mut self.chunk[..len]);
            }
            SharedPcmInner::Clips { clips, .. } => {
                let end = aligned + len;
                let mut active = [0usize; 4];
                let mut active_count = 0usize;
                let mut overflow = Vec::new();
                for (index, clip) in clips.iter().enumerate() {
                    if clip.length == 0 || clip.end() <= aligned || clip.timeline_start >= end {
                        continue;
                    }
                    if active_count < active.len() {
                        active[active_count] = index;
                    } else {
                        overflow.push(index);
                    }
                    active_count += 1;
                }
                self.filter_states.retain(|state| {
                    active[..active_count.min(active.len())].contains(&state.clip_index)
                        || overflow.contains(&state.clip_index)
                });
                match active_count {
                    0 => {
                        self.chunk[..len].fill(0);
                    }
                    1 => {
                        let clip_index = active[0];
                        let clip = &clips[clip_index];
                        self.chunk[..len].fill(0);
                        let (dst_start, count, source_start) =
                            Self::clip_overlap(clip, aligned, end);
                        Self::read_clip_slice(
                            clip_index,
                            clip,
                            source_start,
                            &mut self.chunk[dst_start..dst_start + count],
                            &mut self.preroll_buf,
                            &mut self.float_buf,
                            &mut self.filter_states,
                            self.realtime,
                        );
                    }
                    _ => {
                        self.acc.clear();
                        self.acc.resize(len, 0.0);
                        self.scratch.resize(len, 0);
                        for idx in active
                            .iter()
                            .copied()
                            .take(active_count.min(active.len()))
                            .chain(overflow)
                        {
                            let clip = &clips[idx];
                            let (dst_start, count, source_start) =
                                Self::clip_overlap(clip, aligned, end);
                            Self::read_clip_slice(
                                idx,
                                clip,
                                source_start,
                                &mut self.scratch[..count],
                                &mut self.preroll_buf,
                                &mut self.float_buf,
                                &mut self.filter_states,
                                self.realtime,
                            );
                            for (dst, src) in self.acc[dst_start..dst_start + count]
                                .iter_mut()
                                .zip(&self.scratch[..count])
                            {
                                *dst += f32::from(*src);
                            }
                        }
                        for (dst, value) in self.chunk[..len].iter_mut().zip(&self.acc) {
                            *dst = value.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                        }
                    }
                }
            }
        }
        self.chunk_start = aligned;
        self.chunk_len = len;
    }

    fn read_clip_slice(
        clip_index: usize,
        clip: &ClipDescriptor,
        source_start: usize,
        out: &mut [i16],
        preroll_buf: &mut Vec<i16>,
        float_buf: &mut Vec<f32>,
        filter_states: &mut Vec<ActiveFilter>,
        realtime: bool,
    ) {
        let read = |start: usize, dst: &mut [i16]| {
            if realtime {
                clip.buffer.read_range_nonblocking(start, dst);
            } else {
                clip.buffer.read_range(start, dst);
            }
        };
        if !clip.voice_clarity {
            read(source_start, out);
            return;
        }
        let existing_pos = filter_states
            .iter()
            .position(|state| state.clip_index == clip_index);
        let state_index = match existing_pos {
            Some(pos) if filter_states[pos].next_source_sample == source_start => pos,
            other => {
                if let Some(pos) = other {
                    filter_states.swap_remove(pos);
                }
                let mut filter =
                    audio::VoiceClarityFilter::new(AUDIO_SAMPLE_RATE, AUDIO_CHANNELS as usize);
                preroll_voice_clarity(&mut filter, source_start, preroll_buf, float_buf, &read);
                filter_states.push(ActiveFilter {
                    clip_index,
                    next_source_sample: source_start,
                    filter,
                });
                filter_states.len() - 1
            }
        };
        read(source_start, out);
        let state = &mut filter_states[state_index];
        state.filter.process_i16(out, float_buf);
        state.next_source_sample = source_start + out.len();
    }
}

impl Iterator for SharedPcmReader {
    type Item = i16;

    fn next(&mut self) -> Option<i16> {
        if self.position >= self.shared.len() {
            return None;
        }
        if self.position < self.chunk_start || self.position >= self.chunk_start + self.chunk_len {
            self.fill_chunk();
        }
        let offset = self.position - self.chunk_start;
        if offset >= self.chunk_len {
            return None;
        }
        self.position += 1;
        Some(self.chunk[offset])
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.shared.len().saturating_sub(self.position);
        (remaining, Some(remaining))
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
    stems_generation: AtomicU64,
    stems: RwLock<Vec<LiveStem>>,
}

impl AudioTransport {
    fn new(stems: Vec<LiveStem>) -> Self {
        for stem in &stems {
            stem.samples.prefetch_at(0);
        }
        Self {
            playing: AtomicBool::new(false),
            scrub_only: AtomicBool::new(false),
            frame_cursor: AtomicU64::new(0),
            seek_generation: AtomicU64::new(0),
            stems_generation: AtomicU64::new(0),
            stems: RwLock::new(stems),
        }
    }

    fn seek_to(&self, offset: f64) {
        let frame = (offset.max(0.0) * f64::from(AUDIO_SAMPLE_RATE)).round() as u64;
        self.frame_cursor.store(frame, Ordering::Release);
        self.seek_generation.fetch_add(1, Ordering::AcqRel);
        let sample_pos = (frame as usize).saturating_mul(AUDIO_CHANNELS as usize);
        if let Some(stems) = self.stems.try_read() {
            for stem in stems.iter() {
                stem.samples.prefetch_at(sample_pos);
            }
        }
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
        let sample_pos = (self.frame_cursor.load(Ordering::Acquire) as usize)
            .saturating_mul(AUDIO_CHANNELS as usize);
        for stem in &stems {
            stem.samples.prefetch_at(sample_pos);
        }
        *self.stems.write() = stems;
        self.stems_generation.fetch_add(1, Ordering::AcqRel);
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
    last_stems_generation: u64,
    readers: Vec<SharedPcmReader>,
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
        let last_stems_generation = transport.stems_generation.load(Ordering::Acquire);
        let readers = transport
            .stems
            .read()
            .iter()
            .map(|stem| SharedPcmReader::new_realtime(stem.samples.clone()))
            .collect();
        Self {
            transport,
            output_rate,
            output_channels,
            channel_index: 0,
            current_frame: (0.0, 0.0),
            last_seek_generation,
            last_stems_generation,
            readers,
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
        readers: &mut [SharedPcmReader],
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
        for ((stem, reader), gain) in stems
            .iter()
            .zip(readers.iter_mut())
            .zip(stem_gains.iter_mut())
        {
            if scrub_only && !stem.program {
                continue;
            }
            if frame >= reader.frames() {
                continue;
            }
            let target = stem.gain();
            ramp_towards(gain, target, GAIN_SMOOTH_STEP);
            if *gain == 0.0 {
                continue;
            }
            let (sl, sr) = reader.read_pair(frame);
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

        let stems_gen = self.transport.stems_generation.load(Ordering::Acquire);
        if stems_gen != self.last_stems_generation || self.readers.len() != stems.len() {
            self.last_stems_generation = stems_gen;
            self.readers = stems
                .iter()
                .map(|stem| SharedPcmReader::new_realtime(stem.samples.clone()))
                .collect();
            self.stem_gains.clear();
        }

        if self.resampler.is_passthrough() {
            return Self::mix_one_48k_frame(
                &self.transport.frame_cursor,
                &mut self.transport_gain,
                &mut self.fade_in_remaining,
                &mut self.stem_gains,
                &mut self.readers,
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
                    &mut self.readers,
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
    cache: HashMap<PathBuf, AudioBuffer>,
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
        cache: &HashMap<PathBuf, AudioBuffer>,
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
    pub cache: HashMap<PathBuf, AudioBuffer>,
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

fn decode_cached(path: &Path, cache: &mut HashMap<PathBuf, AudioBuffer>) -> Option<AudioBuffer> {
    if let Some(samples) = cache.get(path) {
        return Some(samples.clone());
    }
    let samples = AudioBuffer::decode_from_path(path)?;
    cache.insert(path.to_path_buf(), samples.clone());
    Some(samples)
}

pub(crate) fn group_stems(
    stems: Vec<audio_tracks::Stem>,
    mic_path: Option<&Path>,
    mic_noise_reduction: bool,
    cache: &mut HashMap<PathBuf, AudioBuffer>,
    mut include_volume: impl FnMut(&VolumeSource) -> bool,
) -> Vec<BuiltStem> {
    let mut grouped: Vec<(VolumeSource, bool, Vec<ClipDescriptor>)> = Vec::new();
    for stem in stems {
        if !include_volume(&stem.volume) {
            continue;
        }
        let Some(raw) = decode_cached(&stem.path, cache) else {
            continue;
        };
        let is_mic =
            matches!(stem.volume, VolumeSource::MicAudio) || mic_path == Some(stem.path.as_path());
        let voice_clarity = mic_noise_reduction && is_mic;
        let clip = build_clip(raw, &stem.placement, voice_clarity);
        if let Some((_, _, clips)) = grouped
            .iter_mut()
            .find(|(volume, program, _)| *volume == stem.volume && *program == stem.program)
        {
            clips.push(clip);
        } else {
            grouped.push((stem.volume, stem.program, vec![clip]));
        }
    }
    grouped
        .into_iter()
        .map(|(volume, program, clips)| BuiltStem {
            volume,
            program,
            samples: SharedPcm::from_clips(clips),
        })
        .collect()
}

pub fn build_stems(inputs: RebuildInputs) -> BuiltStems {
    let signature = inputs.signature;
    let mut cache = inputs.cache;
    let mut stems = group_stems(
        inputs.stems,
        inputs.mic_path.as_deref(),
        inputs.mic_noise_reduction,
        &mut cache,
        |_| true,
    );

    if let Some(keyboard) = inputs.keyboard {
        let clicks = sidecars::load_keyboard(&inputs.project).and_then(|data| {
            keyboard_audio::KeyboardTimeline::build(
                &data,
                &keyboard.segments,
                &keyboard.sound_type,
                keyboard.duration,
            )
        });
        if let Some(timeline) = clicks {
            stems.push(BuiltStem {
                volume: VolumeSource::Keyboard,
                program: false,
                samples: SharedPcm::from_keyboard(timeline),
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
    device: Option<OutputDevice>,
}

#[derive(Default)]
pub struct PreviewAudio {
    output: Option<Output>,
    cache: HashMap<PathBuf, AudioBuffer>,
    signature: StemSignature,
    built_once: bool,
    device_error_logged: bool,
    last_device_error: Option<std::time::Instant>,
}

impl PreviewAudio {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cache(&self) -> &HashMap<PathBuf, AudioBuffer> {
        &self.cache
    }

    #[cfg(test)]
    pub fn has_device(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|output| output.device.is_some())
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

    fn attach_device(output: &mut Output, device: OutputDevice) {
        let (rate, channel_count) = device.format();
        let source = TimelineAudioSource::new(output.transport.clone(), rate, channel_count);
        device.mixer().add(source);
        output.device = Some(device);
    }

    fn ensure_device(&mut self) -> bool {
        let Some(output) = self.output.as_mut() else {
            return false;
        };
        if output.device.is_some() {
            return true;
        }
        if self
            .last_device_error
            .is_some_and(|at| at.elapsed() < DEVICE_RETRY_COOLDOWN)
        {
            return false;
        }
        match rodio::DeviceSinkBuilder::open_default_sink() {
            Ok(mut device) => {
                device.log_on_drop(false);
                Self::attach_device(output, OutputDevice::Native(device));
                self.device_error_logged = false;
                self.last_device_error = None;
                true
            }
            Err(error) => {
                self.last_device_error = Some(std::time::Instant::now());
                if !self.device_error_logged {
                    self.device_error_logged = true;
                    eprintln!("[preview-audio] no audio device: {error}");
                }
                false
            }
        }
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
                output.device = None;
            }
            self.cache = built.cache;
            self.signature = built.signature;
            self.built_once = true;
            return;
        }

        let transport = Arc::new(AudioTransport::new(live_stems));
        transport.seek_to(offset);
        transport.set_mode(false, false);
        if built.device_failed {
            self.last_device_error = Some(std::time::Instant::now());
            if !self.device_error_logged {
                self.device_error_logged = true;
            }
        }
        drop(built.device);

        self.cache = built.cache;
        self.signature = built.signature;
        self.built_once = true;
        self.output = Some(Output {
            transport,
            playing: false,
            device: None,
        });
    }

    pub fn transport(&mut self, playing: bool, offset: f64) {
        if !playing || offset < 0.0 || !self.has_samples() {
            self.pause_all();
            return;
        }
        if !self.ensure_device() {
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
        if !self.ensure_device() {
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
        output.device = None;
    }

    pub fn pause_all(&mut self) {
        let Some(output) = self.output.as_mut() else {
            return;
        };
        output.playing = false;
        output.transport.set_mode(false, false);
        output.device = None;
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
                device: Some(OutputDevice::Software(mixer)),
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
            assert_eq!(shared.shares_buffer(&source), speed == 1.0);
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
        cache.insert(
            mic_path.clone(),
            AudioBuffer::from(Arc::new(raw_mic.clone())),
        );
        cache.insert(
            system_path.clone(),
            AudioBuffer::from(Arc::new(raw_system.clone())),
        );

        let inputs = RebuildInputs::capture(&project, &state, &cache, true);
        let built = build_stems(inputs);

        let mut cached_mic = vec![0_i16; raw_mic.len()];
        built
            .cache
            .get(&mic_path)
            .unwrap()
            .read_range(0, &mut cached_mic);
        assert_eq!(cached_mic, raw_mic);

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

    #[test]
    fn paged_audio_buffer_matches_in_memory_and_cleans_up_on_drop() {
        let samples: audio::Pcm = (0..PAGED_CHUNK_SAMPLES + 1234)
            .map(|index| ((index as i64 * 17 - 12_345) & 0x7fff) as i16)
            .collect();
        let in_mem = AudioBuffer::from(Arc::new(samples.clone()));
        let paged = AudioBuffer::from_pcm_paged(&samples).expect("paged buffer");
        let paged_path = match &paged {
            AudioBuffer::Paged(inner) => inner.path.clone(),
            AudioBuffer::InMemory(_) => panic!("expected paged buffer"),
        };
        assert!(paged_path.is_file());
        assert_eq!(paged.len(), in_mem.len());
        assert!(!paged.is_empty());

        for (start, len) in [
            (0usize, 1024usize),
            (PAGED_CHUNK_SAMPLES - 256, 512),
            (samples.len() - 100, 200),
            (samples.len() + 10, 64),
        ] {
            let mut expected = vec![0_i16; len];
            let mut actual = vec![0_i16; len];
            in_mem.read_range(start, &mut expected);
            paged.read_range(start, &mut actual);
            assert_eq!(actual, expected);
        }

        drop(paged);
        assert!(!paged_path.exists());
    }

    #[test]
    fn streaming_audio_buffer_spills_to_paged_and_cleans_up_temp_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let wav_path = dir.path().join("stream.wav");
        let samples: audio::Pcm = (0..40_000_usize)
            .map(|index| ((index as i64 * 23 - 10_000) & 0x7fff) as i16)
            .collect();
        let wav = audio::encode_wav(&samples, AUDIO_SAMPLE_RATE, AUDIO_CHANNELS as u16);
        std::fs::write(&wav_path, wav).expect("write wav");

        let in_mem =
            AudioBuffer::decode_from_path_with_limit(&wav_path, samples.len()).expect("in-memory");
        assert!(matches!(in_mem, AudioBuffer::InMemory(_)));
        assert_eq!(in_mem.len(), samples.len());

        let spilled =
            AudioBuffer::decode_from_path_with_limit(&wav_path, 16_000).expect("spilled buffer");
        let temp_path = match &spilled {
            AudioBuffer::Paged(inner) => inner.path.clone(),
            AudioBuffer::InMemory(_) => panic!("expected spilled paged buffer"),
        };
        assert!(temp_path.is_file());
        assert_eq!(spilled.len(), samples.len());
        let mut round_trip = vec![0_i16; samples.len()];
        spilled.read_range(0, &mut round_trip);
        assert_eq!(round_trip, samples);
        drop(spilled);
        assert!(!temp_path.exists());

        let mut aborted = PagedAudioWriter::create().expect("create writer");
        aborted.write_samples(&[1, 2, 3, 4]).expect("write");
        let aborted_path = aborted.path.clone().expect("path");
        assert!(aborted_path.is_file());
        drop(aborted);
        assert!(!aborted_path.exists());
    }

    #[test]
    fn grouped_multi_segment_stems_produce_one_player_and_match_export_mix() {
        let (_directory, project, mut state) = project_with_every_source();
        state.music_tracks.clear();
        state.source_duration = Some(0.4);
        state.segments = vec![
            Segment {
                id: "seg-1".into(),
                original_start: 0.0,
                original_end: 0.1,
                trim_min_start: 0.0,
                trim_max_end: 0.4,
                speed: None,
            },
            Segment {
                id: "seg-2".into(),
                original_start: 0.2,
                original_end: 0.35,
                trim_min_start: 0.0,
                trim_max_end: 0.4,
                speed: None,
            },
        ];

        let frames = (0.4 * f64::from(AUDIO_SAMPLE_RATE)).round() as usize;
        let system: audio::Pcm = (0..frames)
            .flat_map(|f| [((f * 3) as i16).wrapping_mul(7), -((f * 5) as i16)])
            .collect();
        let mic: audio::Pcm = (0..frames)
            .flat_map(|f| [((f * 11) as i16), ((f * 13) as i16).wrapping_sub(500)])
            .collect();
        let mut cache = HashMap::new();
        cache.insert(
            project.join("system.m4a"),
            AudioBuffer::from(Arc::new(system.clone())),
        );
        cache.insert(
            project.join("mic.m4a"),
            AudioBuffer::from(Arc::new(mic.clone())),
        );

        let inputs = RebuildInputs::capture(&project, &state, &cache, true);
        let raw_stems = inputs.stems.clone();
        let built = build_stems(inputs);
        assert_eq!(built.stems.len(), 2);

        let expected_system_tracks: Vec<audio::Track> = raw_stems
            .iter()
            .filter(|s| s.volume == VolumeSource::SystemAudio)
            .map(|s| audio::Track {
                samples: audio::place(&system, &s.placement),
                volume: 1.0,
            })
            .collect();
        let expected_mic_tracks: Vec<audio::Track> = raw_stems
            .iter()
            .filter(|s| s.volume == VolumeSource::MicAudio)
            .map(|s| audio::Track {
                samples: audio::place(&mic, &s.placement),
                volume: 1.0,
            })
            .collect();
        let out_frames = (0.25 * f64::from(AUDIO_SAMPLE_RATE)).round() as usize;
        let sys_stem = built
            .stems
            .iter()
            .find(|s| s.volume == VolumeSource::SystemAudio)
            .unwrap();
        let mic_stem = built
            .stems
            .iter()
            .find(|s| s.volume == VolumeSource::MicAudio)
            .unwrap();
        assert_eq!(
            sys_stem.samples.iter().collect::<Vec<_>>(),
            audio::mix(&expected_system_tracks, out_frames)
        );
        assert_eq!(
            mic_stem.samples.iter().collect::<Vec<_>>(),
            audio::mix(&expected_mic_tracks, out_frames)
        );
    }

    #[test]
    fn streaming_voice_clarity_matches_full_filter_from_start_and_after_seek() {
        let frames = AUDIO_SAMPLE_RATE as usize * 3;
        let raw: audio::Pcm = (0..frames)
            .flat_map(|frame| {
                let t = frame as f64 / f64::from(AUDIO_SAMPLE_RATE);
                let low = (t * 45.0 * std::f64::consts::TAU).sin() * 8_000.0;
                let voice = (t * 440.0 * std::f64::consts::TAU).sin() * 12_000.0;
                let sample = (low + voice) as i16;
                [sample, sample]
            })
            .collect();
        let mut expected = raw.clone();
        audio::apply_voice_clarity_i16(&mut expected, AUDIO_SAMPLE_RATE, AUDIO_CHANNELS as usize);

        let placement = audio::Placement {
            start_time: 0.0,
            end_time: 3.0,
            original_duration: 3.0,
            trim_start: 0.0,
            trim_end: 0.0,
            speed: 1.0,
        };
        let shared =
            SharedPcm::placed_with_clarity(AudioBuffer::from(Arc::new(raw)), &placement, true);
        let full_stream: Vec<i16> = shared.iter().collect();
        assert_eq!(full_stream, expected);

        let seek_frame = AUDIO_SAMPLE_RATE as usize * 2;
        let mut reader = SharedPcmReader::new(shared);
        reader.seek(seek_frame * AUDIO_CHANNELS as usize);
        let tail: Vec<i16> = reader.by_ref().take(2048).collect();
        let max_diff = tail
            .iter()
            .zip(&expected[seek_frame * 2..seek_frame * 2 + 2048])
            .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs())
            .max()
            .unwrap_or(0);
        assert!(
            max_diff <= 2,
            "expected post-seek convergence, max_diff={max_diff}"
        );

        let backward_frame = AUDIO_SAMPLE_RATE as usize;
        reader.seek(backward_frame * AUDIO_CHANNELS as usize);
        let back: Vec<i16> = reader.take(1024).collect();
        let back_diff = back
            .iter()
            .zip(&expected[backward_frame * 2..backward_frame * 2 + 1024])
            .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs())
            .max()
            .unwrap_or(0);
        assert!(
            back_diff <= 2,
            "expected backward-seek convergence, back_diff={back_diff}"
        );

        let trimmed_stretched = audio::Placement {
            start_time: 0.1,
            end_time: 1.1,
            original_duration: 3.0,
            trim_start: 1.5,
            trim_end: 0.5,
            speed: 1.5,
        };
        let stretched_clip = build_clip(
            AudioBuffer::from(Arc::new(
                (0..frames)
                    .flat_map(|frame| {
                        let t = frame as f64 / f64::from(AUDIO_SAMPLE_RATE);
                        let low = (t * 45.0 * std::f64::consts::TAU).sin() * 8_000.0;
                        let voice = (t * 440.0 * std::f64::consts::TAU).sin() * 12_000.0;
                        let sample = (low + voice) as i16;
                        [sample, sample]
                    })
                    .collect::<Vec<_>>(),
            )),
            &trimmed_stretched,
            true,
        );
        assert!(!stretched_clip.voice_clarity);
        assert!(stretched_clip.length > 0);
    }

    #[test]
    fn sparse_keyboard_stem_matches_full_render() {
        let click_a: Arc<[i16]> = Arc::from(vec![12_000, -12_000, 6_000, -6_000]);
        let click_b: Arc<[i16]> = Arc::from(vec![-8_000, 8_000, 4_000, -4_000]);
        let timeline = keyboard_audio::KeyboardTimeline::from_test_samples(
            vec![0.01, 0.05, 0.05, 0.19],
            vec![Some(click_a), Some(click_b), None, None],
            0.25,
        )
        .expect("timeline");
        let expected = timeline.render_all();
        let shared = SharedPcm::from_keyboard(timeline);
        let actual: Vec<i16> = shared.iter().collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn long_timeline_memory_budget_stays_far_below_naive_full_buffers() {
        let sixty_min_frames = 3600usize * AUDIO_SAMPLE_RATE as usize;
        let naive_bytes_per_stem = sixty_min_frames * AUDIO_CHANNELS as usize * 2;
        let naive_total = naive_bytes_per_stem * 3;
        let paged_resident_budget = PAGED_MAX_CHUNKS * PAGED_CHUNK_SAMPLES * 2;
        let presses: Vec<f64> = (0..5_000).map(|i| i as f64 * 0.7).collect();
        let click: Arc<[i16]> = Arc::from(vec![1_000_i16; 2_048]);
        let timeline = keyboard_audio::KeyboardTimeline::from_test_samples(
            presses,
            vec![Some(click), None, None, None],
            3600.0,
        )
        .expect("keyboard timeline");
        assert_eq!(timeline.click_count(), 5_000);
        let keyboard_bytes = timeline.click_count()
            * std::mem::size_of::<keyboard_audio::KeyboardClick>()
            + 2_048 * 2;
        let streaming_total = paged_resident_budget * 2 + keyboard_bytes;
        assert!(
            streaming_total < naive_total / 10,
            "streaming={streaming_total} naive={naive_total}"
        );
    }

    #[test]
    fn nonblocking_paged_reads_trigger_prefetch_and_serve_after_warmup() {
        let sample_count = PAGED_CHUNK_SAMPLES * 2 + 128;
        let samples: Vec<i16> = (0..sample_count)
            .map(|i| ((i * 13) % 30_000) as i16 - 15_000)
            .collect();
        let paged = Arc::new(PagedAudioInner::create(&samples).expect("paged"));

        let mut cold = vec![1_i16; 64];
        paged.read_range_nonblocking(0, &mut cold);
        assert!(cold.iter().all(|&s| s == 0));

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !paged.is_chunk_cached(0) || !paged.is_chunk_cached(1) {
            assert!(std::time::Instant::now() < deadline, "prefetch timed out");
            std::thread::yield_now();
        }

        let mut warm = vec![0_i16; 64];
        paged.read_range_nonblocking(0, &mut warm);
        assert_eq!(warm, samples[..64]);

        let boundary = PAGED_CHUNK_SAMPLES - 32;
        let mut cross = vec![0_i16; 64];
        paged.read_range_nonblocking(boundary, &mut cross);
        assert_eq!(cross, samples[boundary..boundary + 64]);

        let shared = SharedPcm::from_clips(vec![ClipDescriptor {
            buffer: AudioBuffer::Paged(paged.clone()),
            source_start: 0,
            timeline_start: 0,
            length: sample_count,
            voice_clarity: false,
        }]);
        let transport = Arc::new(AudioTransport::new(vec![live_stem(
            VolumeSource::SystemAudio,
            true,
            shared,
            1.0,
        )]));
        let seek_frame = (PAGED_CHUNK_SAMPLES * 2) / AUDIO_CHANNELS as usize;
        transport.seek_to(seek_frame as f64 / f64::from(AUDIO_SAMPLE_RATE));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !paged.is_chunk_cached(2) {
            assert!(
                std::time::Instant::now() < deadline,
                "seek prefetch timed out"
            );
            std::thread::yield_now();
        }
        let mut tail = vec![0_i16; 64];
        paged.read_range_nonblocking(PAGED_CHUNK_SAMPLES * 2, &mut tail);
        assert_eq!(
            tail,
            samples[PAGED_CHUNK_SAMPLES * 2..PAGED_CHUNK_SAMPLES * 2 + 64]
        );
    }

    #[test]
    fn speed_stretched_build_clip_streams_and_spills_to_paged_buffer() {
        let frames = AUDIO_SAMPLE_RATE as usize;
        let samples: Vec<i16> = (0..frames)
            .flat_map(|i| {
                let t = i as f64 / f64::from(AUDIO_SAMPLE_RATE);
                let val = ((t * 320.0 * std::f64::consts::TAU).sin() * 10_000.0) as i16;
                [val, val]
            })
            .collect();
        let source = AudioBuffer::from(Arc::new(samples.clone()));
        for speed in [0.5, 1.5, 2.0] {
            let placement = audio::Placement {
                start_time: 0.0,
                end_time: 0.0,
                original_duration: 1.0,
                trim_start: 0.0,
                trim_end: 0.0,
                speed,
            };
            let clip = build_clip_with_limit(source.clone(), &placement, false, 1024);
            assert!(matches!(clip.buffer, AudioBuffer::Paged(_)));
            let expected = audio::time_stretch(&samples, speed);
            assert_eq!(clip.length, expected.len());
            let mut actual = vec![0_i16; expected.len()];
            clip.buffer.read_range(0, &mut actual);
            assert_eq!(actual, expected, "speed={speed}");
        }

        let placement = audio::Placement {
            start_time: 0.0,
            end_time: 0.0,
            original_duration: 1.0,
            trim_start: 0.0,
            trim_end: 0.0,
            speed: 1.5,
        };
        let mut expected_vc = samples;
        audio::apply_voice_clarity_i16(
            &mut expected_vc,
            AUDIO_SAMPLE_RATE,
            AUDIO_CHANNELS as usize,
        );
        let expected_vc = audio::time_stretch(&expected_vc, 1.5);
        let clip_vc = build_clip_with_limit(source, &placement, true, 1024);
        assert!(matches!(clip_vc.buffer, AudioBuffer::Paged(_)));
        let mut actual_vc = vec![0_i16; expected_vc.len()];
        clip_vc.buffer.read_range(0, &mut actual_vc);
        assert_eq!(actual_vc, expected_vc);
    }

    #[test]
    fn install_stays_lazy_and_persists_signature_when_device_fails() {
        let state = VideoEditorState::default();
        let mut preview = PreviewAudio::new();
        assert!(preview.needs_rebuild(&state));
        let built = BuiltStems {
            stems: vec![BuiltStem {
                volume: VolumeSource::SystemAudio,
                program: true,
                samples: Arc::new(vec![0; AUDIO_SAMPLE_RATE as usize * 2]).into(),
            }],
            cache: HashMap::new(),
            signature: StemSignature::capture(&state),
            device: None,
            device_failed: true,
        };
        preview.install(built, &state, 0.0);
        assert!(!preview.needs_rebuild(&state));
        assert!(preview.device_error_logged);
        assert!(!preview.has_device());
        preview.pause_all();
        assert!(!preview.has_device());
        preview.stop_scrub();
        assert!(!preview.has_device());
    }
}
