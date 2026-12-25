use std::ops::Range;
use std::path::Path;

use crate::video::encoder::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};

/// Interleaved stereo 16-bit samples at [`AUDIO_SAMPLE_RATE`].
pub type Pcm = Vec<i16>;

const FRAME_SIZE: usize = AUDIO_CHANNELS as usize;

/// One decoded source and how loudly it should sit in the mix.
#[cfg(test)]
pub struct Track {
    pub samples: Pcm,
    pub volume: f64,
}

/// Decodes any file Media Foundation can read into the encoder's format.
/// Returns `None` when the file is missing or has no audio.
pub fn decode(path: &Path) -> Option<Pcm> {
    if !path.is_file() {
        return None;
    }
    let mut samples = Vec::new();
    let ok = backend::decode_streaming(path, &mut |chunk| {
        samples.extend_from_slice(chunk);
        true
    });
    (ok && !samples.is_empty()).then_some(samples)
}

pub(crate) fn encode_wav_header(data_len: u32, sample_rate: u32, channels: u16) -> [u8; 44] {
    let byte_rate = sample_rate * u32::from(channels) * 2;
    let block_align = channels * 2;
    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(36u32.saturating_add(data_len)).to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes());
    header[22..24].copy_from_slice(&channels.to_le_bytes());
    header[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    header[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    header[32..34].copy_from_slice(&block_align.to_le_bytes());
    header[34..36].copy_from_slice(&16u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_len.to_le_bytes());
    header
}

#[cfg(test)]
pub(crate) fn encode_wav(samples: &[i16], sample_rate: u32, channels: u16) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(&encode_wav_header(data_len, sample_rate, channels));
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

pub(crate) fn decode_streaming(
    path: &Path,
    on_chunk: &mut (dyn FnMut(&[i16]) -> bool + Send),
) -> bool {
    if !path.is_file() {
        return false;
    }
    backend::decode_streaming(path, on_chunk)
}

fn frames(samples: &[i16]) -> usize {
    samples.len() / FRAME_SIZE
}

fn frames_for(seconds: f64) -> usize {
    (seconds.max(0.0) * AUDIO_SAMPLE_RATE as f64).round() as usize
}

/// Sums tracks, scaling each by its volume and clipping at the 16-bit range.
/// The result is `length_frames` long, padded with silence.
#[cfg(test)]
pub fn mix(tracks: &[Track], length_frames: usize) -> Pcm {
    let mut accumulator = vec![0.0_f32; length_frames * FRAME_SIZE];
    for track in tracks {
        let volume = track.volume.clamp(0.0, 4.0) as f32;
        if volume == 0.0 {
            continue;
        }
        let count = accumulator.len().min(track.samples.len());
        for (accumulator, sample) in accumulator[..count].iter_mut().zip(&track.samples[..count]) {
            *accumulator += *sample as f32 * volume;
        }
    }
    accumulator
        .into_iter()
        .map(|value| value.clamp(i16::MIN as f32, i16::MAX as f32) as i16)
        .collect()
}

/// Little-endian bytes, the layout the encoder's PCM input type expects.
pub fn to_bytes(samples: &[i16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placement {
    pub start_time: f64,
    pub end_time: f64,
    pub original_duration: f64,
    pub trim_start: f64,
    pub trim_end: f64,
    pub speed: f64,
}

impl Placement {
    pub fn of(track: &crate::windows::video_editor::model::MusicTrack) -> Self {
        Self {
            start_time: track.start_time,
            end_time: track.end_time,
            original_duration: track.original_duration,
            trim_start: track.trim_start,
            trim_end: track.trim_end,
            speed: track.speed,
        }
    }

    #[cfg(test)]
    pub(super) fn source_range(&self, samples: &[i16]) -> Range<usize> {
        self.source_range_len(samples.len())
    }

    pub(super) fn source_range_len(&self, sample_count: usize) -> Range<usize> {
        let available = sample_count / FRAME_SIZE;
        let start = frames_for(self.trim_start).min(available);
        let end =
            frames_for(self.original_duration.max(0.0) - self.trim_end).clamp(start, available);
        start * FRAME_SIZE..end * FRAME_SIZE
    }

    pub(super) fn changes_speed(&self) -> bool {
        (self.speed - 1.0).abs() > f64::EPSILON
    }

    pub(super) fn output_lengths(&self, samples: usize) -> (usize, usize) {
        let silence = frames_for(self.start_time) * FRAME_SIZE;
        let limit = frames_for(self.end_time) * FRAME_SIZE;
        if limit == 0 {
            return (silence, samples);
        }
        let silence = silence.min(limit);
        (silence, samples.min(limit - silence))
    }
}

#[cfg(test)]
pub fn place(samples: &[i16], placement: &Placement) -> Pcm {
    let source = &samples[placement.source_range(samples)];
    let stretched;
    let source = if placement.changes_speed() {
        stretched = time_stretch(source, placement.speed);
        &stretched
    } else {
        source
    };
    let (silence, length) = placement.output_lengths(source.len());
    let mut placed = Vec::with_capacity(silence + length);
    placed.resize(silence, 0);
    placed.extend_from_slice(&source[..length]);
    placed
}

const STRETCH_WINDOW_FRAMES: usize = 1024;
const STRETCH_OVERLAP_FRAMES: usize = 768;
const STRETCH_SEARCH_FRAMES: usize = AUDIO_SAMPLE_RATE as usize / 100;

fn dot_product(a: &[i16], b: &[i16]) -> i64 {
    a.iter()
        .zip(b)
        .map(|(a, b)| i64::from(*a) * i64::from(*b))
        .sum()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn dot_product_avx2(a: &[i16], b: &[i16]) -> i64 {
    use std::arch::x86_64::*;

    let mut lo = _mm256_setzero_si256();
    let mut hi = _mm256_setzero_si256();
    let min = _mm256_set1_epi16(i16::MIN);
    let two = _mm256_set1_epi32(2);
    let correction = _mm256_set1_epi64x(1_i64 << 32);
    let mut i = 0;
    while i + 16 <= a.len() {
        let x = _mm256_loadu_si256(a.as_ptr().add(i).cast());
        let y = _mm256_loadu_si256(b.as_ptr().add(i).cast());
        let pairs = _mm256_madd_epi16(x, y);
        let both = _mm256_and_si256(_mm256_cmpeq_epi16(x, min), _mm256_cmpeq_epi16(y, min));
        let overflow = _mm256_cmpeq_epi32(_mm256_madd_epi16(both, both), two);
        let lower = _mm256_add_epi64(
            _mm256_cvtepi32_epi64(_mm256_castsi256_si128(pairs)),
            _mm256_and_si256(
                _mm256_cvtepi32_epi64(_mm256_castsi256_si128(overflow)),
                correction,
            ),
        );
        let upper = _mm256_add_epi64(
            _mm256_cvtepi32_epi64(_mm256_extracti128_si256::<1>(pairs)),
            _mm256_and_si256(
                _mm256_cvtepi32_epi64(_mm256_extracti128_si256::<1>(overflow)),
                correction,
            ),
        );
        lo = _mm256_add_epi64(lo, lower);
        hi = _mm256_add_epi64(hi, upper);
        i += 16;
    }
    let mut lanes = [0_i64; 4];
    _mm256_storeu_si256(lanes.as_mut_ptr().cast(), _mm256_add_epi64(lo, hi));
    lanes.into_iter().sum::<i64>() + dot_product(&a[i..], &b[i..])
}

fn aligned_start(
    samples: &[i16],
    reference: usize,
    expected: usize,
    overlap: usize,
    minimum: usize,
    previous: usize,
) -> usize {
    let total = frames(samples);
    if overlap == 0 || reference + overlap > total || expected + overlap > total {
        return expected.max(previous).min(total - 1);
    }
    let reference = &samples[reference * FRAME_SIZE..(reference + overlap) * FRAME_SIZE];
    if reference.iter().all(|sample| *sample == 0) {
        return expected.max(previous).min(total - 1);
    }
    let first = expected.saturating_sub(STRETCH_SEARCH_FRAMES).max(minimum);
    let last = expected
        .saturating_add(STRETCH_SEARCH_FRAMES)
        .min(total - overlap);
    if first > last {
        return expected.max(minimum).min(total - 1);
    }
    let mut energy: i64 = samples[first * FRAME_SIZE..(first + overlap) * FRAME_SIZE]
        .iter()
        .map(|sample| i64::from(*sample).pow(2))
        .sum();
    let mut best = expected.clamp(first, last);
    let mut best_score = f64::NEG_INFINITY;
    #[cfg(target_arch = "x86_64")]
    let vectorized = std::is_x86_feature_detected!("avx2");
    for candidate in first..=last {
        if energy > 0 {
            let input = &samples[candidate * FRAME_SIZE..(candidate + overlap) * FRAME_SIZE];
            #[cfg(target_arch = "x86_64")]
            let dot = if vectorized {
                unsafe { dot_product_avx2(reference, input) }
            } else {
                dot_product(reference, input)
            };
            #[cfg(not(target_arch = "x86_64"))]
            let dot = dot_product(reference, input);
            let score = dot as f64 / (energy as f64).sqrt();
            if score > best_score
                || (score == best_score && candidate.abs_diff(expected) < best.abs_diff(expected))
            {
                best = candidate;
                best_score = score;
            }
        }
        if candidate < last {
            for channel in 0..FRAME_SIZE {
                let leaving = i64::from(samples[candidate * FRAME_SIZE + channel]);
                let entering = i64::from(samples[(candidate + overlap) * FRAME_SIZE + channel]);
                energy += entering * entering - leaving * leaving;
            }
        }
    }
    best
}

fn hann_window(length: usize) -> Vec<f32> {
    if length <= 1 {
        return vec![1.0; length];
    }
    let denom = (length - 1) as f32;
    (0..length)
        .map(|frame| {
            let phase = frame as f32 / denom;
            0.5 - 0.5 * (std::f32::consts::TAU * phase).cos()
        })
        .collect()
}

const STRETCH_READ_CHUNK_FRAMES: usize = 8192;

pub(crate) fn time_stretch_streaming(
    total_source_frames: usize,
    speed: f64,
    mut read_source: impl FnMut(usize, &mut [i16]),
    mut on_output: impl FnMut(&[i16]) -> bool,
) -> bool {
    let speed = speed.clamp(0.05, 20.0);
    if total_source_frames == 0 {
        return true;
    }
    if (speed - 1.0).abs() <= f64::EPSILON {
        let mut buf = vec![0_i16; STRETCH_READ_CHUNK_FRAMES * FRAME_SIZE];
        let mut offset = 0usize;
        while offset < total_source_frames {
            let take = (total_source_frames - offset).min(STRETCH_READ_CHUNK_FRAMES);
            let slice = &mut buf[..take * FRAME_SIZE];
            read_source(offset, slice);
            if !on_output(slice) {
                return false;
            }
            offset += take;
        }
        return true;
    }

    let window = STRETCH_WINDOW_FRAMES.min(total_source_frames.max(1));
    let overlap = STRETCH_OVERLAP_FRAMES.min(window.saturating_sub(1));
    let hop_out = window - overlap;
    let output_frames = ((total_source_frames as f64) / speed).round().max(1.0) as usize;

    let full_window = hann_window(window);
    let mut tail_window = Vec::new();

    struct SlidingSource<F> {
        in_buf: Vec<i16>,
        in_start: usize,
        in_frames: usize,
        total_source_frames: usize,
        read_source: F,
    }

    impl<F: FnMut(usize, &mut [i16])> SlidingSource<F> {
        fn ensure(&mut self, keep_from: usize, need_end: usize) {
            let keep_from = keep_from.min(self.total_source_frames);
            let need_end = need_end.min(self.total_source_frames);
            if keep_from > self.in_start {
                let drop_frames = (keep_from - self.in_start).min(self.in_frames);
                if drop_frames > 0 {
                    let remaining = self.in_frames - drop_frames;
                    self.in_buf
                        .copy_within(drop_frames * FRAME_SIZE..self.in_frames * FRAME_SIZE, 0);
                    self.in_frames = remaining;
                    self.in_buf.truncate(remaining * FRAME_SIZE);
                    self.in_start += drop_frames;
                }
                if self.in_frames == 0 {
                    self.in_start = keep_from;
                }
            }
            let current_end = self.in_start + self.in_frames;
            if current_end < need_end {
                let target_end =
                    (need_end + STRETCH_READ_CHUNK_FRAMES).min(self.total_source_frames);
                let add_frames = target_end - current_end;
                let old_len = self.in_frames * FRAME_SIZE;
                let new_len = (self.in_frames + add_frames) * FRAME_SIZE;
                self.in_buf.resize(new_len, 0);
                (self.read_source)(current_end, &mut self.in_buf[old_len..new_len]);
                self.in_frames += add_frames;
            }
        }
    }

    let mut source = SlidingSource {
        in_buf: Vec::new(),
        in_start: 0,
        in_frames: 0,
        total_source_frames,
        read_source,
    };

    let mut output = vec![0.0_f32; window * FRAME_SIZE];
    let mut weights = vec![0.0_f32; window];
    let mut out_chunk = Vec::with_capacity(hop_out.max(1) * FRAME_SIZE);

    let mut flush_frames = |count: usize,
                            output: &mut Vec<f32>,
                            weights: &mut Vec<f32>,
                            out_chunk: &mut Vec<i16>|
     -> bool {
        if count == 0 {
            return true;
        }
        out_chunk.clear();
        for frame in 0..count {
            let weight = weights[frame].max(0.0001);
            for channel in 0..FRAME_SIZE {
                let value = output[frame * FRAME_SIZE + channel] / weight;
                out_chunk.push(value.clamp(i16::MIN as f32, i16::MAX as f32) as i16);
            }
        }
        if !on_output(out_chunk) {
            return false;
        }
        let rem = window - count;
        output.copy_within(count * FRAME_SIZE..window * FRAME_SIZE, 0);
        output[rem * FRAME_SIZE..].fill(0.0);
        weights.copy_within(count..window, 0);
        weights[rem..].fill(0.0);
        true
    };

    let mut previous = None;
    let mut write = 0usize;
    while write < output_frames {
        let expected = (write as f64 * speed).round() as usize;
        if expected >= total_source_frames {
            break;
        }
        let first = expected.saturating_sub(STRETCH_SEARCH_FRAMES);
        let keep_from = previous
            .map_or(first, |prev| first.min(prev))
            .max(source.in_start);
        let max_search_end = expected
            .saturating_add(STRETCH_SEARCH_FRAMES)
            .saturating_add(window);
        let max_ref_end = previous.map_or(0, |prev| {
            prev.saturating_add(hop_out).saturating_add(overlap)
        });
        let max_prev_end = previous.map_or(0, |prev| prev.saturating_add(window));
        source.ensure(keep_from, max_search_end.max(max_ref_end).max(max_prev_end));

        let local_total = source.in_frames;
        let local_expected = expected.saturating_sub(source.in_start);
        let read = previous.map_or(expected, |prev| {
            let local_prev = prev.saturating_sub(source.in_start);
            let local_ref = local_prev + hop_out;
            let local_min = if speed >= 1.0 { local_prev } else { 0 };
            if overlap == 0
                || local_ref + overlap > local_total
                || prev + hop_out + overlap > total_source_frames
                || expected + overlap > total_source_frames
            {
                return expected.max(prev).min(total_source_frames - 1);
            }
            let local_read = aligned_start(
                &source.in_buf[..local_total * FRAME_SIZE],
                local_ref,
                local_expected,
                overlap,
                local_min,
                local_prev,
            );
            source.in_start + local_read
        });
        let length = window
            .min(total_source_frames - read)
            .min(output_frames - write);
        let envelopes = if length == window {
            full_window.as_slice()
        } else {
            if tail_window.len() != length {
                tail_window = hann_window(length);
            }
            tail_window.as_slice()
        };
        let local_read = read.saturating_sub(source.in_start);
        source.ensure(source.in_start, read + length);
        for (frame, &envelope) in envelopes.iter().enumerate() {
            let src = (local_read + frame) * FRAME_SIZE;
            let target = frame * FRAME_SIZE;
            for channel in 0..FRAME_SIZE {
                output[target + channel] += source.in_buf[src + channel] as f32 * envelope;
            }
            weights[frame] += envelope;
        }
        let emit = hop_out.min(output_frames - write);
        if !flush_frames(emit, &mut output, &mut weights, &mut out_chunk) {
            return false;
        }
        previous = Some(read);
        write += emit;
    }

    let mut remaining = output_frames.saturating_sub(write);
    while remaining > 0 {
        let take = remaining.min(window);
        if !flush_frames(take, &mut output, &mut weights, &mut out_chunk) {
            return false;
        }
        remaining -= take;
    }
    true
}

#[cfg(test)]
pub fn time_stretch(samples: &[i16], speed: f64) -> Pcm {
    let speed = speed.clamp(0.05, 20.0);
    let total = frames(samples);
    if total == 0 || (speed - 1.0).abs() <= f64::EPSILON {
        return samples.to_vec();
    }
    let output_frames = ((total as f64) / speed).round().max(1.0) as usize;
    let mut result = Vec::with_capacity(output_frames * FRAME_SIZE);
    time_stretch_streaming(
        total,
        speed,
        |start_frame, out| {
            let start = start_frame * FRAME_SIZE;
            let end = start + out.len();
            out.copy_from_slice(&samples[start..end]);
        },
        |chunk| {
            result.extend_from_slice(chunk);
            true
        },
    );
    result
}

const VOICE_CLARITY_HPF_HZ: f64 = 85.0;
const VOICE_CLARITY_PRESENCE_HZ: f64 = 3000.0;
const VOICE_CLARITY_PRESENCE_GAIN_DB: f64 = 2.5;
const VOICE_CLARITY_PRESENCE_Q: f64 = 1.0;
const VOICE_CLARITY_RMS_SECONDS: f64 = 0.010;
const VOICE_CLARITY_ATTACK_SECONDS: f64 = 0.005;
const VOICE_CLARITY_RELEASE_SECONDS: f64 = 0.080;
const VOICE_CLARITY_FLOOR_DOWN_SECONDS: f64 = 0.050;
const VOICE_CLARITY_FLOOR_UP_SECONDS: f64 = 0.400;
const VOICE_CLARITY_MIN_NOISE_FLOOR: f64 = 0.0015;
const VOICE_CLARITY_MAX_NOISE_FLOOR: f64 = 0.035;
const VOICE_CLARITY_INITIAL_NOISE_FLOOR: f64 = 0.008;
const VOICE_CLARITY_GATE_RATIO: f64 = 2.2;
const VOICE_CLARITY_FLOOR_GAIN: f64 = 0.12;
const VOICE_CLARITY_LIMITER_THRESHOLD: f32 = 0.95;

#[derive(Clone, Copy, Debug)]
struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl BiquadCoeffs {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }

    fn butterworth_high_pass(cutoff_hz: f64, sample_rate: f64) -> Self {
        if !sample_rate.is_finite() || sample_rate <= 0.0 {
            return Self::identity();
        }
        let clamped_hz = cutoff_hz.clamp(1.0, sample_rate * 0.45);
        let w0 = std::f64::consts::TAU * clamped_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: -(1.0 + cos_w0) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    fn peaking_eq(center_hz: f64, gain_db: f64, q: f64, sample_rate: f64) -> Self {
        if !sample_rate.is_finite() || sample_rate <= center_hz * 2.2 || q <= 0.0 {
            return Self::identity();
        }
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = std::f64::consts::TAU * center_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: (-2.0 * cos_w0) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha / a) / a0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

impl BiquadState {
    fn process(&mut self, coeffs: BiquadCoeffs, input: f64) -> f64 {
        let output = coeffs.b0 * input + self.z1;
        self.z1 = coeffs.b1 * input - coeffs.a1 * output + self.z2;
        self.z2 = coeffs.b2 * input - coeffs.a2 * output;
        output
    }
}

fn smoothing_coeff(time_seconds: f64, sample_rate: f64) -> f64 {
    if !sample_rate.is_finite() || sample_rate <= 0.0 || time_seconds <= 0.0 {
        return 1.0;
    }
    1.0 - (-1.0 / (time_seconds * sample_rate)).exp()
}

fn soft_limit(sample: f32) -> f32 {
    poratake_daemon_common::audio_dsp::soft_limit_with_knee(sample, VOICE_CLARITY_LIMITER_THRESHOLD)
}

#[derive(Clone, Debug)]
pub struct VoiceClarityFilter {
    channels: usize,
    hpf_coeffs: BiquadCoeffs,
    presence_coeffs: BiquadCoeffs,
    hpf_states: Vec<BiquadState>,
    presence_states: Vec<BiquadState>,
    rms_coeff: f64,
    attack_coeff: f64,
    release_coeff: f64,
    floor_down_coeff: f64,
    floor_up_coeff: f64,
    rms_energy: f64,
    noise_floor: f64,
    gain: f64,
}

impl VoiceClarityFilter {
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        let channels = channels.max(1);
        let fs = f64::from(sample_rate.max(1));
        Self {
            channels,
            hpf_coeffs: BiquadCoeffs::butterworth_high_pass(VOICE_CLARITY_HPF_HZ, fs),
            presence_coeffs: BiquadCoeffs::peaking_eq(
                VOICE_CLARITY_PRESENCE_HZ,
                VOICE_CLARITY_PRESENCE_GAIN_DB,
                VOICE_CLARITY_PRESENCE_Q,
                fs,
            ),
            hpf_states: vec![BiquadState::default(); channels],
            presence_states: vec![BiquadState::default(); channels],
            rms_coeff: smoothing_coeff(VOICE_CLARITY_RMS_SECONDS, fs),
            attack_coeff: smoothing_coeff(VOICE_CLARITY_ATTACK_SECONDS, fs),
            release_coeff: smoothing_coeff(VOICE_CLARITY_RELEASE_SECONDS, fs),
            floor_down_coeff: smoothing_coeff(VOICE_CLARITY_FLOOR_DOWN_SECONDS, fs),
            floor_up_coeff: smoothing_coeff(VOICE_CLARITY_FLOOR_UP_SECONDS, fs),
            rms_energy: 0.0,
            noise_floor: VOICE_CLARITY_INITIAL_NOISE_FLOOR,
            gain: 1.0,
        }
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        if samples.is_empty() || self.channels == 0 {
            return;
        }
        let channels = self.channels;
        for frame in samples.chunks_mut(channels) {
            let mut frame_energy = 0.0_f64;
            for (channel, sample) in frame.iter_mut().enumerate() {
                let clean = if sample.is_finite() {
                    f64::from(*sample)
                } else {
                    0.0
                };
                let high_passed = self.hpf_states[channel].process(self.hpf_coeffs, clean);
                *sample = high_passed as f32;
                frame_energy += high_passed * high_passed;
            }
            let mean_sq = frame_energy / frame.len() as f64;
            self.rms_energy += self.rms_coeff * (mean_sq - self.rms_energy);
            let rms = self.rms_energy.max(0.0).sqrt();

            if rms < self.noise_floor {
                self.noise_floor += self.floor_down_coeff * (rms - self.noise_floor);
            } else if rms <= VOICE_CLARITY_MAX_NOISE_FLOOR * 1.5 {
                let target_floor = rms.min(VOICE_CLARITY_MAX_NOISE_FLOOR);
                self.noise_floor += self.floor_up_coeff * (target_floor - self.noise_floor);
            }
            self.noise_floor = self
                .noise_floor
                .clamp(VOICE_CLARITY_MIN_NOISE_FLOOR, VOICE_CLARITY_MAX_NOISE_FLOOR);

            let threshold = (self.noise_floor * VOICE_CLARITY_GATE_RATIO).clamp(0.006, 0.055);
            let target_gain = if rms >= threshold {
                1.0
            } else {
                let ratio = (rms / threshold).clamp(0.0, 1.0);
                VOICE_CLARITY_FLOOR_GAIN + (1.0 - VOICE_CLARITY_FLOOR_GAIN) * ratio.powf(2.5)
            };
            let gain_coeff = if target_gain > self.gain {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.gain += gain_coeff * (target_gain - self.gain);

            for (channel, sample) in frame.iter_mut().enumerate() {
                let gated = f64::from(*sample) * self.gain;
                let enhanced = self.presence_states[channel].process(self.presence_coeffs, gated);
                *sample = soft_limit(enhanced as f32);
            }
        }
    }

    pub fn process_i16(&mut self, samples: &mut [i16], scratch: &mut Vec<f32>) {
        if samples.is_empty() || self.channels == 0 {
            return;
        }
        scratch.clear();
        scratch.extend(samples.iter().map(|&sample| f32::from(sample) / 32768.0));
        self.process(scratch);
        for (target, sample) in samples.iter_mut().zip(scratch.iter()) {
            let clamped = (sample * 32767.0)
                .round()
                .clamp(f32::from(i16::MIN), f32::from(i16::MAX));
            *target = clamped as i16;
        }
    }
}

#[cfg(test)]
pub fn apply_voice_clarity_pcm(samples: &mut [f32], sample_rate: u32, channels: usize) {
    if samples.is_empty() || sample_rate == 0 || channels == 0 {
        return;
    }
    let mut filter = VoiceClarityFilter::new(sample_rate, channels);
    filter.process(samples);
}

#[cfg(test)]
pub fn apply_voice_clarity_i16(samples: &mut [i16], sample_rate: u32, channels: usize) {
    if samples.is_empty() || sample_rate == 0 || channels == 0 {
        return;
    }
    let mut filter = VoiceClarityFilter::new(sample_rate, channels);
    let chunk_samples = 4_096 * channels;
    let mut buffer = Vec::with_capacity(samples.len().min(chunk_samples));
    for chunk in samples.chunks_mut(chunk_samples) {
        filter.process_i16(chunk, &mut buffer);
    }
}

#[cfg(test)]
pub(crate) fn tone_strength(samples: &[i16], frequency: f64) -> f64 {
    let (real, imaginary, power) = samples.as_chunks::<2>().0.iter().enumerate().fold(
        (0_f64, 0_f64, 0_f64),
        |(real, imaginary, power), (frame, sample)| {
            let value = f64::from(sample[0]);
            let phase =
                frame as f64 * frequency * std::f64::consts::TAU / f64::from(AUDIO_SAMPLE_RATE);
            (
                real + value * phase.cos(),
                imaginary + value * phase.sin(),
                power + value.powi(2),
            )
        },
    );
    ((real * real + imaginary * imaginary) * 2. / (power * frames(samples) as f64)).sqrt()
}

#[cfg(windows)]
mod backend {
    use std::path::Path;

    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Media::MediaFoundation::*;

    use super::Pcm;
    use crate::video::encoder::{AUDIO_BITS_PER_SAMPLE, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};

    /// Media Foundation interfaces are not agile, so decoding runs entirely on
    /// one short-lived thread and only the samples cross back.
    pub fn decode_streaming(
        path: &Path,
        on_chunk: &mut (dyn FnMut(&[i16]) -> bool + Send),
    ) -> bool {
        let owned = path.to_path_buf();
        std::thread::scope(|scope| {
            let handle = std::thread::Builder::new()
                .name("audio-decoder".into())
                .spawn_scoped(scope, || unsafe {
                    decode_streaming_on_thread(&owned, on_chunk)
                });
            match handle {
                Ok(handle) => handle.join().unwrap_or(false),
                Err(_) => false,
            }
        })
    }

    unsafe fn decode_streaming_on_thread(
        path: &Path,
        on_chunk: &mut dyn FnMut(&[i16]) -> bool,
    ) -> bool {
        let _com = crate::video::ComGuard::init();
        if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
            return false;
        }
        let ok = read_all_streaming(path, on_chunk);
        let _ = MFShutdown();
        ok
    }

    unsafe fn read_all_streaming(path: &Path, on_chunk: &mut dyn FnMut(&[i16]) -> bool) -> bool {
        use poratake_daemon_common::audio_dsp::StereoResampler;

        struct DecodedFormat {
            sample_rate: u32,
            channels: u32,
            bits_per_sample: u32,
            floating_point: bool,
        }

        unsafe fn describe_audio_format(reader: &IMFSourceReader) -> Option<DecodedFormat> {
            let media_type = reader
                .GetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32)
                .ok()?;
            let subtype = media_type.GetGUID(&MF_MT_SUBTYPE).ok()?;
            let floating_point = subtype == MFAudioFormat_Float;
            if !floating_point && subtype != MFAudioFormat_PCM {
                return None;
            }
            let sample_rate = media_type
                .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                .ok()?
                .max(1);
            let channels = media_type.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).ok()?.max(1);
            let bits_per_sample = media_type
                .GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)
                .ok()?
                .max(8);
            Some(DecodedFormat {
                sample_rate,
                channels,
                bits_per_sample,
                floating_point,
            })
        }

        fn read_sample_f32(chunk: &[u8], format: &DecodedFormat) -> f32 {
            if format.floating_point && chunk.len() >= 4 {
                return f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            }
            match format.bits_per_sample {
                8 if !chunk.is_empty() => (f32::from(chunk[0]) - 128.0) / 128.0,
                16 if chunk.len() >= 2 => {
                    f32::from(i16::from_le_bytes([chunk[0], chunk[1]])) / 32_768.0
                }
                24 if chunk.len() >= 3 => {
                    let raw = (i32::from(chunk[0])
                        | (i32::from(chunk[1]) << 8)
                        | (i32::from(chunk[2]) << 16))
                        << 8
                        >> 8;
                    raw as f32 / 8_388_608.0
                }
                32 if chunk.len() >= 4 => {
                    i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f32
                        / 2_147_483_648.0
                }
                _ => 0.0,
            }
        }

        fn decode_chunk_to_stereo(bytes: &[u8], format: &DecodedFormat, out: &mut Vec<(f32, f32)>) {
            out.clear();
            let bytes_per_sample = (format.bits_per_sample.div_ceil(8) as usize).max(1);
            let channels = format.channels as usize;
            let frame_bytes = bytes_per_sample.saturating_mul(channels);
            if frame_bytes == 0 {
                return;
            }
            let frames = bytes.len() / frame_bytes;
            out.reserve(frames);
            let downmix_scale = if channels > 2 {
                1.0 / (channels as f32 * 0.5).max(1.0)
            } else {
                1.0
            };
            for frame_index in 0..frames {
                let base = frame_index * frame_bytes;
                let pair = match channels {
                    1 => {
                        let sample = read_sample_f32(&bytes[base..base + bytes_per_sample], format);
                        (sample, sample)
                    }
                    2 => {
                        let left = read_sample_f32(&bytes[base..base + bytes_per_sample], format);
                        let right_offset = base + bytes_per_sample;
                        let right = read_sample_f32(
                            &bytes[right_offset..right_offset + bytes_per_sample],
                            format,
                        );
                        (left, right)
                    }
                    _ => {
                        let mut left =
                            read_sample_f32(&bytes[base..base + bytes_per_sample], format);
                        let right_offset = base + bytes_per_sample;
                        let mut right = read_sample_f32(
                            &bytes[right_offset..right_offset + bytes_per_sample],
                            format,
                        );
                        for channel in 2..channels {
                            let offset = base + channel * bytes_per_sample;
                            let sample =
                                read_sample_f32(&bytes[offset..offset + bytes_per_sample], format);
                            match channel {
                                2 => {
                                    left += sample * 0.707;
                                    right += sample * 0.707;
                                }
                                c if c % 2 == 0 => left += sample * 0.5,
                                _ => right += sample * 0.5,
                            }
                        }
                        (left * downmix_scale, right * downmix_scale)
                    }
                };
                out.push(pair);
            }
        }

        let wide = HSTRING::from(path.as_os_str());
        let Ok(reader) = MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None) else {
            return false;
        };

        if reader
            .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
            .is_err()
        {
            return false;
        }
        if reader
            .SetStreamSelection(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, true)
            .is_err()
        {
            return false;
        }

        let block_align = AUDIO_CHANNELS * AUDIO_BITS_PER_SAMPLE / 8;
        let Ok(output) = MFCreateMediaType() else {
            return false;
        };
        if output
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .is_err()
            || output.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).is_err()
            || output
                .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, AUDIO_BITS_PER_SAMPLE)
                .is_err()
            || output
                .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)
                .is_err()
            || output
                .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS)
                .is_err()
            || output
                .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)
                .is_err()
            || output
                .SetUINT32(
                    &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                    AUDIO_SAMPLE_RATE * block_align,
                )
                .is_err()
            || reader
                .SetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, None, &output)
                .is_err()
        {
            return false;
        }

        let Some(mut format) = describe_audio_format(&reader) else {
            return false;
        };
        let mut resampler = StereoResampler::new(format.sample_rate, AUDIO_SAMPLE_RATE);
        let mut stereo_scratch = Vec::new();
        let mut resampled_scratch = Vec::new();
        let mut pcm_chunk: Pcm = Vec::new();
        let mut emitted = false;

        loop {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            if reader
                .ReadSample(
                    MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut flags),
                    None,
                    Some(&mut sample),
                )
                .is_err()
            {
                return false;
            }
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                return false;
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                if let Some(updated) = describe_audio_format(&reader) {
                    format = updated;
                    resampler.reconfigure(format.sample_rate, AUDIO_SAMPLE_RATE);
                }
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
            let Some(sample) = sample else {
                continue;
            };
            let Ok(buffer) = sample.ConvertToContiguousBuffer() else {
                return false;
            };
            let mut data = std::ptr::null_mut();
            let mut length = 0u32;
            if buffer.Lock(&mut data, None, Some(&mut length)).is_err() {
                return false;
            }
            let bytes = std::slice::from_raw_parts(data, length as usize);

            pcm_chunk.clear();
            let fast_pcm16_stereo = !format.floating_point
                && format.bits_per_sample == 16
                && format.channels == AUDIO_CHANNELS
                && format.sample_rate == AUDIO_SAMPLE_RATE;
            if fast_pcm16_stereo {
                pcm_chunk.extend(
                    bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|pair| i16::from_le_bytes([pair[0], pair[1]])),
                );
            } else {
                decode_chunk_to_stereo(bytes, &format, &mut stereo_scratch);
                resampler.process(&stereo_scratch, &mut resampled_scratch);
                pcm_chunk.reserve(resampled_scratch.len() * 2);
                for &(left, right) in &resampled_scratch {
                    pcm_chunk.push(poratake_daemon_common::audio_dsp::soft_limit_f32_to_i16(
                        left,
                    ));
                    pcm_chunk.push(poratake_daemon_common::audio_dsp::soft_limit_f32_to_i16(
                        right,
                    ));
                }
            }
            let _ = buffer.Unlock();
            if !pcm_chunk.is_empty() {
                emitted = true;
                if !on_chunk(&pcm_chunk) {
                    return true;
                }
            }
        }

        emitted
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod backend {
    use std::io::{self, Read};
    use std::path::Path;
    use std::process::Stdio;

    #[cfg(test)]
    use super::Pcm;

    const PCM_READ_CHUNK_BYTES: usize = 64 * 1024;

    pub fn decode_streaming(
        path: &Path,
        on_chunk: &mut (dyn FnMut(&[i16]) -> bool + Send),
    ) -> bool {
        let emitted = std::sync::atomic::AtomicBool::new(false);
        let mut tracked = |chunk: &[i16]| {
            if !chunk.is_empty() {
                emitted.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            on_chunk(chunk)
        };
        if decode_wav_streaming(path, &mut tracked) {
            return true;
        }
        if emitted.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            if crate::video::macos_avf::decode_audio_streaming(path, &mut tracked) {
                return true;
            }
            if emitted.load(std::sync::atomic::Ordering::Relaxed) {
                return false;
            }
        }
        decode_with_ffmpeg_streaming(&crate::video::ffmpeg_path(), path, &mut tracked)
    }

    fn decode_wav_streaming(path: &Path, on_chunk: &mut dyn FnMut(&[i16]) -> bool) -> bool {
        use std::io::{Seek, SeekFrom};

        let Ok(mut file) = std::fs::File::open(path) else {
            return false;
        };
        let mut header = [0u8; 12];
        if file.read_exact(&mut header).is_err() {
            return false;
        }
        if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
            return false;
        }
        let mut chunk_header = [0u8; 8];
        let mut format_ok = false;
        while file.read_exact(&mut chunk_header).is_ok() {
            let id = &chunk_header[0..4];
            let Ok(size_bytes) = chunk_header[4..8].try_into() else {
                return false;
            };
            let size = u32::from_le_bytes(size_bytes) as u64;
            match id {
                b"fmt " if size >= 16 => {
                    let mut fmt = [0u8; 16];
                    if file.read_exact(&mut fmt).is_err() {
                        return false;
                    }
                    let audio_format = u16::from_le_bytes([fmt[0], fmt[1]]);
                    let channels = u16::from_le_bytes([fmt[2], fmt[3]]);
                    let Ok(sr_bytes) = fmt[4..8].try_into() else {
                        return false;
                    };
                    let sample_rate = u32::from_le_bytes(sr_bytes);
                    let bits_per_sample = u16::from_le_bytes([fmt[14], fmt[15]]);
                    if audio_format != 1
                        || u32::from(channels) != crate::video::encoder::AUDIO_CHANNELS
                        || sample_rate != crate::video::encoder::AUDIO_SAMPLE_RATE
                        || u32::from(bits_per_sample)
                            != crate::video::encoder::AUDIO_BITS_PER_SAMPLE
                    {
                        return false;
                    }
                    let remaining = (size - 16).saturating_add(size & 1);
                    if remaining > 0 && file.seek(SeekFrom::Current(remaining as i64)).is_err() {
                        return false;
                    }
                    format_ok = true;
                }
                b"data" if format_ok => {
                    let mut limited = file.take(size);
                    return read_pcm_s16le_streaming(&mut limited, on_chunk).unwrap_or(false);
                }
                _ => {
                    let skip = size.saturating_add(size & 1);
                    if file.seek(SeekFrom::Current(skip as i64)).is_err() {
                        return false;
                    }
                }
            }
        }
        false
    }

    fn read_pcm_s16le_streaming(
        reader: &mut impl Read,
        on_chunk: &mut dyn FnMut(&[i16]) -> bool,
    ) -> io::Result<bool> {
        let mut buffer = vec![0u8; PCM_READ_CHUNK_BYTES];
        let mut chunk_samples = Vec::with_capacity(PCM_READ_CHUNK_BYTES / 2);
        let mut carry = 0usize;
        let mut emitted = false;
        loop {
            let read = match reader.read(&mut buffer[carry..]) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            let total = carry + read;
            let even = total & !1;
            chunk_samples.clear();
            chunk_samples.extend(
                buffer[..even]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| i16::from_le_bytes(*pair)),
            );
            carry = total - even;
            if carry == 1 {
                buffer[0] = buffer[even];
            }
            if !chunk_samples.is_empty() {
                emitted = true;
                if !on_chunk(&chunk_samples) {
                    return Ok(true);
                }
            }
        }
        Ok(emitted)
    }

    #[cfg(test)]
    fn read_pcm_s16le(reader: &mut impl Read) -> io::Result<Pcm> {
        let mut samples = Vec::new();
        let _ = read_pcm_s16le_streaming(reader, &mut |chunk| {
            samples.extend_from_slice(chunk);
            true
        })?;
        Ok(samples)
    }

    #[cfg(test)]
    fn decode_with_ffmpeg(ffmpeg: &Path, path: &Path) -> Option<Pcm> {
        let mut samples = Vec::new();
        let ok = decode_with_ffmpeg_streaming(ffmpeg, path, &mut |chunk| {
            samples.extend_from_slice(chunk);
            true
        });
        (ok && !samples.is_empty()).then_some(samples)
    }

    fn decode_with_ffmpeg_streaming(
        ffmpeg: &Path,
        path: &Path,
        on_chunk: &mut dyn FnMut(&[i16]) -> bool,
    ) -> bool {
        decode_with_ffmpeg_streaming_with_timeout(
            ffmpeg,
            path,
            std::time::Duration::from_secs(120),
            on_chunk,
        )
    }

    fn decode_with_ffmpeg_streaming_with_timeout(
        ffmpeg: &Path,
        path: &Path,
        timeout: std::time::Duration,
        on_chunk: &mut dyn FnMut(&[i16]) -> bool,
    ) -> bool {
        use std::os::unix::process::CommandExt as _;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Condvar, Mutex};

        let mut command = crate::util::process::command(ffmpeg);
        command
            .args(["-hide_banner", "-loglevel", "error", "-threads", "0", "-i"])
            .arg(path)
            .args([
                "-vn",
                "-sn",
                "-dn",
                "-f",
                "s16le",
                "-acodec",
                "pcm_s16le",
                "-ar",
                "48000",
                "-ac",
                "2",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(_) => return false,
        };
        let pid = child.id();
        let Some(mut stdout) = child.stdout.take() else {
            crate::video::kill_process_group(pid);
            let _ = child.kill();
            let _ = child.wait();
            return false;
        };
        let done = (Mutex::new(false), Condvar::new());
        let timed_out = AtomicBool::new(false);
        let mut caller_stopped = false;
        let (read_result, status) = std::thread::scope(|scope| {
            let watchdog = scope.spawn(|| {
                let (lock, cvar) = &done;
                let deadline = std::time::Instant::now() + timeout;
                let mut finished = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                while !*finished {
                    let Some(remaining) =
                        deadline.checked_duration_since(std::time::Instant::now())
                    else {
                        timed_out.store(true, Ordering::Release);
                        crate::video::kill_process_group(pid);
                        break;
                    };
                    let (next, _) = cvar
                        .wait_timeout(finished, remaining)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    finished = next;
                }
            });
            let read_result = read_pcm_s16le_streaming(&mut stdout, &mut |chunk| {
                if timed_out.load(Ordering::Acquire) {
                    return false;
                }
                if !on_chunk(chunk) {
                    caller_stopped = true;
                    return false;
                }
                true
            });
            drop(stdout);
            if caller_stopped {
                crate::video::kill_process_group(pid);
                let _ = child.kill();
            }
            let status = child.wait();
            {
                let (lock, cvar) = &done;
                let mut finished = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *finished = true;
                cvar.notify_all();
            }
            let _ = watchdog.join();
            (read_result, status)
        });
        let was_timed_out = timed_out.load(Ordering::Acquire);
        if was_timed_out {
            return false;
        }
        let emitted = read_result.unwrap_or(false);
        if caller_stopped {
            return emitted;
        }
        matches!(status, Ok(status) if status.success()) && emitted
    }

    #[cfg(test)]
    mod tests {
        use std::os::unix::fs::PermissionsExt as _;

        use super::*;

        #[test]
        fn streaming_ffmpeg_timeout_kills_hung_process_promptly() {
            let dir = tempfile::tempdir().expect("temp dir");
            let fake = dir.path().join("fake-ffmpeg.sh");
            std::fs::write(&fake, "#!/bin/sh\nsleep 5\n").expect("write script");
            let mut perms = std::fs::metadata(&fake).expect("meta").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake, perms).expect("chmod");
            let media = dir.path().join("input.mp4");
            std::fs::write(&media, b"fake").expect("write media");

            let start = std::time::Instant::now();
            let ok = decode_with_ffmpeg_streaming_with_timeout(
                &fake,
                &media,
                std::time::Duration::from_millis(200),
                &mut |_| true,
            );
            assert!(!ok);
            assert!(start.elapsed() < std::time::Duration::from_secs(2));
        }

        #[test]
        fn streaming_ffmpeg_early_stop_reaps_child_and_returns_true() {
            let dir = tempfile::tempdir().expect("temp dir");
            let fake = dir.path().join("fake-ffmpeg-pcm.sh");
            std::fs::write(
                &fake,
                "#!/bin/sh\nwhile true; do head -c 8192 /dev/zero; done\n",
            )
            .expect("write script");
            let mut perms = std::fs::metadata(&fake).expect("meta").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake, perms).expect("chmod");
            let media = dir.path().join("input.mp4");
            std::fs::write(&media, b"fake").expect("write media");

            let mut chunks = 0_usize;
            let start = std::time::Instant::now();
            let ok = decode_with_ffmpeg_streaming_with_timeout(
                &fake,
                &media,
                std::time::Duration::from_secs(5),
                &mut |_| {
                    chunks += 1;
                    false
                },
            );
            assert!(ok);
            assert_eq!(chunks, 1);
            assert!(start.elapsed() < std::time::Duration::from_secs(2));
        }

        struct OddChunkReader<'a> {
            bytes: &'a [u8],
            offset: usize,
        }

        impl Read for OddChunkReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.offset >= self.bytes.len() {
                    return Ok(0);
                }
                let take = 3.min(buf.len()).min(self.bytes.len() - self.offset);
                buf[..take].copy_from_slice(&self.bytes[self.offset..self.offset + take]);
                self.offset += take;
                Ok(take)
            }
        }

        #[test]
        fn chunked_pcm_reader_handles_odd_boundaries_and_trailing_byte() {
            let raw = [0x01, 0x00, 0xff, 0xff, 0x34, 0x12, 0xaa];
            let mut reader = OddChunkReader {
                bytes: &raw,
                offset: 0,
            };
            assert_eq!(read_pcm_s16le(&mut reader).unwrap(), vec![1, -1, 0x1234]);
        }

        #[test]
        fn unix_ffmpeg_process_decodes_stereo_pcm() {
            let directory = tempfile::tempdir().expect("temp directory");
            let ffmpeg = directory.path().join("ffmpeg");
            std::fs::write(&ffmpeg, "#!/bin/sh\nprintf '\\001\\000\\377\\377'\n")
                .expect("fake FFmpeg");
            let mut permissions = std::fs::metadata(&ffmpeg)
                .expect("fake FFmpeg metadata")
                .permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&ffmpeg, permissions).expect("fake FFmpeg permissions");
            let source = directory.path().join("source.m4a");
            std::fs::write(&source, []).expect("source file");

            assert_eq!(decode_with_ffmpeg(&ffmpeg, &source), Some(vec![1, -1]));
        }

        #[test]
        fn unix_streaming_decoder_stops_early_when_callback_returns_false() {
            let raw = [0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x04, 0x00];
            let mut reader = OddChunkReader {
                bytes: &raw,
                offset: 0,
            };
            let mut collected = Vec::new();
            let ok = read_pcm_s16le_streaming(&mut reader, &mut |chunk| {
                collected.extend_from_slice(chunk);
                false
            })
            .expect("streaming read");
            assert!(ok);
            assert_eq!(collected, vec![1]);
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod backend {
    use std::path::Path;

    pub fn decode_streaming(
        _path: &Path,
        _on_chunk: &mut (dyn FnMut(&[i16]) -> bool + Send),
    ) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize, amplitude: i16) -> Pcm {
        (0..frames)
            .flat_map(|frame| {
                let phase = frame as f32 / 48.0 * std::f32::consts::TAU;
                let value = (phase.sin() * amplitude as f32) as i16;
                [value, value]
            })
            .collect()
    }

    #[test]
    fn mixing_sums_and_clips() {
        let loud = Track {
            samples: vec![20_000, 20_000],
            volume: 1.0,
        };
        let louder = Track {
            samples: vec![20_000, 20_000],
            volume: 1.0,
        };
        let mixed = mix(&[loud, louder], 1);
        assert_eq!(mixed, vec![i16::MAX, i16::MAX]);
    }

    #[test]
    fn a_silent_track_is_skipped() {
        let track = Track {
            samples: vec![1000, 1000],
            volume: 0.0,
        };
        assert_eq!(mix(&[track], 1), vec![0, 0]);
    }

    #[test]
    fn the_mix_is_padded_to_the_requested_length() {
        let track = Track {
            samples: vec![100, 100],
            volume: 1.0,
        };
        let mixed = mix(&[track], 3);
        assert_eq!(mixed.len(), 6);
        assert_eq!(&mixed[2..], &[0, 0, 0, 0]);
    }

    #[test]
    fn stretching_preserves_the_signal_level() {
        let samples = tone(AUDIO_SAMPLE_RATE as usize, 8000);
        let stretched = time_stretch(&samples, 0.5);
        assert!(frames(&stretched) > frames(&samples));

        let peak = stretched.iter().map(|value| value.abs()).max().unwrap_or(0);
        assert!((6000..=9000).contains(&peak), "{peak}");
    }

    #[test]
    fn stretching_preserves_stereo_pitch_across_speeds() {
        for frequency in [50., 100., 440., 880., 12_000.] {
            let source: Pcm = (0..AUDIO_SAMPLE_RATE)
                .flat_map(|frame| {
                    let phase = f64::from(frame) * frequency * std::f64::consts::TAU
                        / f64::from(AUDIO_SAMPLE_RATE);
                    let sample = (phase.sin() * 5000.) as i16;
                    [sample, -sample]
                })
                .collect();
            for speed in [0.5, 0.75, 1.25, 1.5, 2., 3., 4.] {
                let stretched = time_stretch(&source, speed);
                assert_eq!(
                    frames(&stretched),
                    (f64::from(AUDIO_SAMPLE_RATE) / speed).round() as usize
                );
                assert!(stretched
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .all(|frame| frame[0] == -frame[1]));
                let start = AUDIO_SAMPLE_RATE as usize / 10 * FRAME_SIZE;
                let end = AUDIO_SAMPLE_RATE as usize / 5 * FRAME_SIZE;
                let strength = tone_strength(&stretched[start..end], frequency);
                assert!(strength > 0.9, "{frequency} Hz at {speed}x: {strength}");
            }
        }
    }

    #[test]
    fn stretching_keeps_short_sounds_near_their_timeline_positions() {
        let rate = AUDIO_SAMPLE_RATE as usize;
        let mut source: Pcm = (0..rate * 5)
            .flat_map(|frame| {
                let phase = frame as f64 * 20. * std::f64::consts::TAU / rate as f64;
                let sample = (phase.sin() * 3000.) as i16;
                [sample, sample]
            })
            .collect();
        for index in 1..=9 {
            let start = index * rate / 2;
            for frame in 0..rate / 100 {
                let phase = frame as f64 * 440. * std::f64::consts::TAU / rate as f64;
                let sample = (phase.sin() * 15_000.) as i16;
                source[(start + frame) * FRAME_SIZE] += sample;
                source[(start + frame) * FRAME_SIZE + 1] += sample;
            }
        }
        for speed in [0.5, 0.75, 1.25, 1.5, 2., 3., 4.] {
            let stretched = time_stretch(&source, speed);
            for index in 1..=9 {
                let center = (index as f64 * 0.5 / speed * rate as f64) as usize;
                let start = center.saturating_sub(rate / 25);
                let end = (center + rate / 25).min(frames(&stretched));
                let peak = stretched[start * FRAME_SIZE..end * FRAME_SIZE]
                    .iter()
                    .map(|sample| sample.unsigned_abs())
                    .max()
                    .unwrap_or(0);
                assert!(peak > 6000, "sound {index} at {speed}x: peak {peak}");
            }
        }
    }

    #[test]
    fn slowing_a_short_sound_at_the_end_or_before_silence_does_not_split_it() {
        let rate = AUDIO_SAMPLE_RATE as usize;
        for (tone_end, start) in [(rate * 5, rate * 498 / 100), (rate, rate * 99 / 100)] {
            let mut source: Pcm = (0..rate * 5)
                .flat_map(|frame| {
                    let phase = frame as f64 * 20. * std::f64::consts::TAU / rate as f64;
                    let sample = if frame < tone_end {
                        (phase.sin() * 3000.) as i16
                    } else {
                        0
                    };
                    [sample, sample]
                })
                .collect();
            for frame in 0..rate / 100 {
                let phase = frame as f64 * 440. * std::f64::consts::TAU / rate as f64;
                let sample = (phase.sin() * 15_000.) as i16;
                source[(start + frame) * FRAME_SIZE] += sample;
                source[(start + frame) * FRAME_SIZE + 1] += sample;
            }
            let stretched = time_stretch(&source, 0.5);
            let mut groups = 0;
            let mut last = None;
            let end = (start * 2 + rate / 10).min(frames(&stretched));
            for frame in start * 2 - rate / 10..end {
                if stretched[frame * FRAME_SIZE].unsigned_abs() <= 6000 {
                    continue;
                }
                if last.is_none_or(|previous| frame - previous > rate / 200) {
                    groups += 1;
                }
                last = Some(frame);
            }
            assert_eq!(groups, 1, "short sound at frame {start}");
        }
    }

    #[test]
    fn a_unit_speed_stretch_is_the_identity() {
        let samples = tone(1000, 5000);
        assert_eq!(time_stretch(&samples, 1.0), samples);
    }

    #[test]
    fn stretching_short_silence_keeps_the_expected_duration() {
        for length in [0, 1, 128, 1024] {
            let samples = vec![0; length * FRAME_SIZE];
            for speed in [0.5, 1.5, 2., 4.] {
                let stretched = time_stretch(&samples, speed);
                let expected = if length == 0 {
                    0
                } else {
                    (length as f64 / speed).round().max(1.) as usize
                };
                assert_eq!(frames(&stretched), expected);
                assert!(stretched.iter().all(|sample| *sample == 0));
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn vectorized_alignment_matches_scalar_at_signed_extremes() {
        if !std::is_x86_feature_detected!("avx2") {
            return;
        }
        let mut seed = 1_u64;
        for length in [0, 1, 2, 15, 16, 17, 31, 32, 255, 768, 1536] {
            let mut a = Vec::with_capacity(length);
            let mut b = Vec::with_capacity(length);
            for _ in 0..length {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                a.push((seed >> 32) as i16);
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                b.push((seed >> 32) as i16);
            }
            assert_eq!(unsafe { dot_product_avx2(&a, &b) }, dot_product(&a, &b));
        }
        for a in [i16::MIN, i16::MIN + 1, i16::MAX] {
            for b in [i16::MIN, i16::MIN + 1, i16::MAX] {
                let a = vec![a; 1536];
                let b = vec![b; 1536];
                assert_eq!(unsafe { dot_product_avx2(&a, &b) }, dot_product(&a, &b));
            }
        }
    }

    #[test]
    fn bytes_are_little_endian_pairs() {
        assert_eq!(to_bytes(&[1, -1]), vec![0x01, 0x00, 0xff, 0xff]);
    }

    #[test]
    fn a_music_track_is_trimmed_and_placed_at_its_start() {
        use crate::windows::video_editor::model::MusicTrack;

        let samples = tone(AUDIO_SAMPLE_RATE as usize, 8000);
        let track = MusicTrack {
            start_time: 1.0,
            end_time: 1.5,
            original_duration: 1.0,
            trim_start: 0.25,
            trim_end: 0.25,
            ..MusicTrack::default()
        };
        let placed = place(&samples, &Placement::of(&track));
        assert_eq!(frames(&placed), frames_for(1.5));
        // Everything before the start is silence.
        assert!(placed[..frames_for(1.0) * FRAME_SIZE]
            .iter()
            .all(|value| *value == 0));
        assert!(placed[frames_for(1.1) * FRAME_SIZE..]
            .iter()
            .any(|value| *value != 0));
    }

    #[test]
    fn a_missing_file_decodes_to_nothing() {
        assert!(decode(&crate::util::test_paths::unique_temp(
            "poratake-missing.m4a"
        ))
        .is_none());
    }

    fn rms(samples: &[f32]) -> f64 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum: f64 = samples
            .iter()
            .map(|&sample| {
                let value = f64::from(sample);
                value * value
            })
            .sum();
        (sum / samples.len() as f64).sqrt()
    }

    fn stereo_sine_f32(
        frames: usize,
        frequency: f64,
        amplitude: f32,
        sample_rate: u32,
    ) -> Vec<f32> {
        (0..frames)
            .flat_map(|frame| {
                let phase =
                    frame as f64 * frequency * std::f64::consts::TAU / f64::from(sample_rate);
                let sample = phase.sin() as f32 * amplitude;
                [sample, sample]
            })
            .collect()
    }

    #[test]
    fn voice_clarity_attenuates_low_frequency_rumble_and_preserves_midband() {
        let rate = AUDIO_SAMPLE_RATE;
        let frames = rate as usize;
        let steady_start = frames / 2 * 2;

        let mut rumble = stereo_sine_f32(frames, 40.0, 0.3, rate);
        let rumble_in = rms(&rumble[steady_start..]);
        apply_voice_clarity_pcm(&mut rumble, rate, 2);
        let rumble_out = rms(&rumble[steady_start..]);

        let mut passband = stereo_sine_f32(frames, 1000.0, 0.3, rate);
        let passband_in = rms(&passband[steady_start..]);
        apply_voice_clarity_pcm(&mut passband, rate, 2);
        let passband_out = rms(&passband[steady_start..]);

        let mut presence = stereo_sine_f32(frames, 3000.0, 0.2, rate);
        let presence_in = rms(&presence[steady_start..]);
        apply_voice_clarity_pcm(&mut presence, rate, 2);
        let presence_out = rms(&presence[steady_start..]);

        let rumble_ratio = rumble_out / rumble_in;
        let passband_ratio = passband_out / passband_in;
        let presence_ratio = presence_out / presence_in;

        assert!(
            rumble_ratio < 0.30,
            "40 Hz rumble should be strongly attenuated: ratio={rumble_ratio:.4}"
        );
        assert!(
            (0.90..=1.15).contains(&passband_ratio),
            "1 kHz passband should be preserved: ratio={passband_ratio:.4}"
        );
        assert!(
            presence_ratio > passband_ratio && presence_ratio > 1.20,
            "3 kHz presence should be gently boosted: presence={presence_ratio:.4}, mid={passband_ratio:.4}"
        );
    }

    #[test]
    fn voice_clarity_attenuates_low_level_noise_floor_while_preserving_speech() {
        let rate = AUDIO_SAMPLE_RATE;
        let frames = rate as usize;
        let steady_start = frames / 2 * 2;

        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut hiss = Vec::with_capacity(frames * 2);
        for _ in 0..frames {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let unit = ((seed >> 33) as f32 / (u32::MAX >> 1) as f32) * 2.0 - 1.0;
            let sample = unit * 0.014;
            hiss.push(sample);
            hiss.push(sample);
        }
        let noise_in = rms(&hiss[steady_start..]);
        apply_voice_clarity_pcm(&mut hiss, rate, 2);
        let noise_out = rms(&hiss[steady_start..]);

        let mut speech = stereo_sine_f32(frames, 600.0, 0.28, rate);
        let speech_in = rms(&speech[steady_start..]);
        apply_voice_clarity_pcm(&mut speech, rate, 2);
        let speech_out = rms(&speech[steady_start..]);

        let noise_ratio = noise_out / noise_in;
        let speech_ratio = speech_out / speech_in;

        assert!(
            noise_ratio < 0.45,
            "low-level noise floor should be attenuated: ratio={noise_ratio:.4}"
        );
        assert!(
            speech_ratio > 0.90,
            "speech-level signal should be preserved: ratio={speech_ratio:.4}"
        );
    }

    #[test]
    fn voice_clarity_prevents_clipping_and_sanitizes_non_finite_samples() {
        let mut samples = vec![
            0.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            2.5,
            -3.0,
            1.8,
            -1.8,
            0.99,
            -0.99,
            0.25,
            -0.25,
        ];
        apply_voice_clarity_pcm(&mut samples, AUDIO_SAMPLE_RATE, 2);
        for &sample in &samples {
            assert!(sample.is_finite(), "non-finite sample {sample}");
            assert!(
                (-1.0..=1.0).contains(&sample),
                "sample exceeded [-1.0, 1.0]: {sample}"
            );
        }
        let peak = samples.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        assert!(peak > 0.90 && peak <= 1.0, "peak={peak}");
    }

    #[test]
    fn voice_clarity_streaming_chunks_match_full_buffer_processing() {
        let rate = AUDIO_SAMPLE_RATE;
        let mut full = stereo_sine_f32(1200, 440.0, 0.25, rate);
        let mut chunked = full.clone();

        apply_voice_clarity_pcm(&mut full, rate, 2);

        let mut filter = VoiceClarityFilter::new(rate, 2);
        let mut offset = 0;
        for chunk_frames in [17, 63, 240, 512, 368] {
            let end = (offset + chunk_frames * 2).min(chunked.len());
            filter.process(&mut chunked[offset..end]);
            offset = end;
        }
        assert_eq!(offset, chunked.len());
        assert_eq!(full, chunked);
    }

    #[test]
    fn voice_clarity_i16_reduces_rumble_and_stays_in_range() {
        let rate = AUDIO_SAMPLE_RATE;
        let frames = rate as usize / 2;
        let mut rumble: Pcm = stereo_sine_f32(frames, 40.0, 0.35, rate)
            .into_iter()
            .map(|sample| (sample * 32767.0) as i16)
            .collect();
        let before_peak = rumble[frames..]
            .iter()
            .map(|sample| sample.unsigned_abs())
            .max()
            .unwrap_or(0);
        apply_voice_clarity_i16(&mut rumble, rate, 2);
        let after_peak = rumble[frames..]
            .iter()
            .map(|sample| sample.unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(
            after_peak < before_peak / 3,
            "before={before_peak}, after={after_peak}"
        );
    }

    #[test]
    fn streaming_time_stretch_matches_across_speeds() {
        let samples: Pcm = (0..48_000)
            .flat_map(|i| {
                let t = i as f64 / f64::from(AUDIO_SAMPLE_RATE);
                let l = ((t * 220.0 * std::f64::consts::TAU).sin() * 14_000.0) as i16;
                let r = ((t * 330.0 * std::f64::consts::TAU).sin() * 10_000.0) as i16;
                [l, r]
            })
            .collect();
        for speed in [0.5, 0.75, 1.0, 1.25, 1.5, 2.0] {
            let expected = time_stretch(&samples, speed);
            let mut streamed = Vec::new();
            let ok = time_stretch_streaming(
                samples.len() / FRAME_SIZE,
                speed,
                |start, out| {
                    let s = start * FRAME_SIZE;
                    out.copy_from_slice(&samples[s..s + out.len()]);
                },
                |chunk| {
                    streamed.extend_from_slice(chunk);
                    true
                },
            );
            assert!(ok);
            assert_eq!(streamed, expected, "speed={speed}");
        }
    }
}
