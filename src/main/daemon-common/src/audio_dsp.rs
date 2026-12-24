use std::f64::consts::PI;

const SINC_HALF_TAPS: usize = 8;
const SINC_TAPS: usize = SINC_HALF_TAPS * 2;
const POLYPHASE_STEPS: usize = 128;
const SOFT_LIMIT_KNEE: f32 = 0.85;
const SOFT_LIMIT_KNEE_I32: i32 = 27_852;
pub const FADE_FRAMES: usize = 96;

pub struct StereoResampler {
    source_rate: u32,
    target_rate: u32,
    step: f64,
    phase: f64,
    primed: bool,
    history: Vec<(f32, f32)>,
    kernel: Vec<[f32; SINC_TAPS]>,
}

impl StereoResampler {
    pub fn new(source_rate: u32, target_rate: u32) -> Self {
        let source_rate = source_rate.max(1);
        let target_rate = target_rate.max(1);
        let step = f64::from(source_rate) / f64::from(target_rate);
        let kernel = if source_rate == target_rate {
            Vec::new()
        } else {
            build_polyphase_kernel(source_rate, target_rate)
        };
        Self {
            source_rate,
            target_rate,
            step,
            phase: 0.0,
            primed: false,
            history: Vec::new(),
            kernel,
        }
    }

    pub fn is_passthrough(&self) -> bool {
        self.source_rate == self.target_rate
    }

    pub fn reconfigure(&mut self, source_rate: u32, target_rate: u32) {
        let source_rate = source_rate.max(1);
        let target_rate = target_rate.max(1);
        if self.source_rate == source_rate && self.target_rate == target_rate {
            self.reset();
            return;
        }
        *self = Self::new(source_rate, target_rate);
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.primed = false;
        self.history.clear();
    }

    pub fn process(&mut self, input: &[(f32, f32)], output: &mut Vec<(f32, f32)>) {
        output.clear();
        if input.is_empty() {
            return;
        }
        if self.is_passthrough() {
            output.extend_from_slice(input);
            return;
        }

        if !self.primed {
            self.primed = true;
            let lead = input[0];
            self.history.resize(SINC_HALF_TAPS, lead);
            self.phase = SINC_HALF_TAPS as f64;
        }

        self.history.extend_from_slice(input);
        let estimated = ((input.len() as f64) / self.step).ceil() as usize + 4;
        output.reserve(estimated);

        let limit = self.history.len() as f64 - SINC_HALF_TAPS as f64;
        while self.phase < limit {
            let center = self.phase.floor() as usize;
            let frac = self.phase - center as f64;
            let table_pos = frac * POLYPHASE_STEPS as f64;
            let idx0 = (table_pos.floor() as usize).min(POLYPHASE_STEPS - 1);
            let idx1 = (idx0 + 1).min(POLYPHASE_STEPS);
            let mix = (table_pos - idx0 as f64) as f32;
            let k0 = &self.kernel[idx0];
            let k1 = &self.kernel[idx1];
            let start = center + 1 - SINC_HALF_TAPS;

            let mut left = 0.0_f32;
            let mut right = 0.0_f32;
            for tap in 0..SINC_TAPS {
                let weight = k0[tap] + (k1[tap] - k0[tap]) * mix;
                let sample = self.history[start + tap];
                left += sample.0 * weight;
                right += sample.1 * weight;
            }
            output.push((left, right));
            self.phase += self.step;
        }

        let consume = (self.phase.floor() as usize).saturating_sub(SINC_HALF_TAPS);
        if consume > 0 {
            let keep = consume.min(self.history.len());
            self.history.drain(..keep);
            self.phase -= keep as f64;
        }
    }
}

fn build_polyphase_kernel(source_rate: u32, target_rate: u32) -> Vec<[f32; SINC_TAPS]> {
    let cutoff = 0.45 * (f64::from(target_rate) / f64::from(source_rate)).min(1.0);
    let mut table = Vec::with_capacity(POLYPHASE_STEPS + 1);
    for step in 0..=POLYPHASE_STEPS {
        let frac = step as f64 / POLYPHASE_STEPS as f64;
        let mut weights = [0.0_f64; SINC_TAPS];
        let mut sum = 0.0_f64;
        for (tap, weight) in weights.iter_mut().enumerate() {
            let offset = (tap as f64 + 1.0 - SINC_HALF_TAPS as f64) - frac;
            let window_pos = (offset + SINC_HALF_TAPS as f64) / SINC_TAPS as f64;
            let blackman = if !(0.0..=1.0).contains(&window_pos) {
                0.0
            } else {
                0.42 - 0.5 * (2.0 * PI * window_pos).cos() + 0.08 * (4.0 * PI * window_pos).cos()
            };
            let x = 2.0 * cutoff * offset;
            let sinc = if x.abs() < 1e-12 {
                2.0 * cutoff
            } else {
                (PI * x).sin() / (PI * offset)
            };
            *weight = sinc * blackman;
            sum += *weight;
        }
        let inv = if sum.abs() > 1e-12 { 1.0 / sum } else { 1.0 };
        let mut row = [0.0_f32; SINC_TAPS];
        for (dst, src) in row.iter_mut().zip(weights) {
            *dst = (src * inv) as f32;
        }
        table.push(row);
    }
    table
}

pub fn soft_limit_with_knee(sample: f32, knee: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    let magnitude = sample.abs();
    if magnitude <= knee {
        return sample;
    }
    let headroom = 1.0 - knee;
    let compressed = knee + headroom * ((magnitude - knee) / headroom).tanh();
    compressed.copysign(sample)
}

pub fn soft_limit(sample: f32) -> f32 {
    soft_limit_with_knee(sample, SOFT_LIMIT_KNEE)
}

pub fn soft_limit_f32_to_i16(sample: f32) -> i16 {
    let limited = soft_limit(sample);
    (limited * f32::from(i16::MAX))
        .round()
        .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
}

pub fn soft_limit_i32_to_i16(sample: i32) -> i16 {
    if (-SOFT_LIMIT_KNEE_I32..=SOFT_LIMIT_KNEE_I32).contains(&sample) {
        return sample as i16;
    }
    soft_limit_f32_to_i16(sample as f32 / 32_768.0)
}

pub fn apply_fade_in(pcm16: &mut [u8], remaining: &mut usize, total_frames: usize) {
    if *remaining == 0 || total_frames == 0 {
        return;
    }
    let frames = pcm16.len() / 4;
    let count = frames.min(*remaining);
    for index in 0..count {
        let completed = total_frames.saturating_sub(*remaining) + index;
        let gain = (completed + 1) as f32 / total_frames as f32;
        let offset = index * 4;
        let left = i16::from_le_bytes([pcm16[offset], pcm16[offset + 1]]);
        let right = i16::from_le_bytes([pcm16[offset + 2], pcm16[offset + 3]]);
        let out_left = (f32::from(left) * gain).round() as i16;
        let out_right = (f32::from(right) * gain).round() as i16;
        pcm16[offset..offset + 2].copy_from_slice(&out_left.to_le_bytes());
        pcm16[offset + 2..offset + 4].copy_from_slice(&out_right.to_le_bytes());
    }
    *remaining = remaining.saturating_sub(count);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_sine_resampling(source_rate: u32, packet_sizes: &[usize]) {
        let target_rate = 48_000_u32;
        let frequency = 1_000.0_f64;
        let total_source_frames = source_rate as usize / 2;
        let source: Vec<(f32, f32)> = (0..total_source_frames)
            .map(|index| {
                let phase = 2.0 * PI * frequency * index as f64 / f64::from(source_rate);
                let sample = (phase.sin() * 0.6) as f32;
                (sample, -sample)
            })
            .collect();

        let mut resampler = StereoResampler::new(source_rate, target_rate);
        let mut out_all = Vec::new();
        let mut packet_out = Vec::new();
        let mut cursor = 0_usize;
        let mut size_index = 0_usize;
        while cursor < source.len() {
            let size = packet_sizes[size_index % packet_sizes.len()].min(source.len() - cursor);
            size_index += 1;
            resampler.process(&source[cursor..cursor + size], &mut packet_out);
            out_all.extend_from_slice(&packet_out);
            cursor += size;
        }

        let expected_len =
            (total_source_frames as f64 * f64::from(target_rate) / f64::from(source_rate)) as usize;
        assert!(
            out_all.len().abs_diff(expected_len) <= 32,
            "rate={source_rate} got {} expected ~{expected_len}",
            out_all.len()
        );

        let settle = 64_usize;
        let max_expected_slope = (2.0 * PI * frequency / f64::from(target_rate) * 0.6) as f32;
        let max_slope = out_all[settle..]
            .windows(2)
            .map(|pair| (pair[1].0 - pair[0].0).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_slope < max_expected_slope * 1.15,
            "rate={source_rate} discontinuity spike: max_slope={max_slope} expected<={}",
            max_expected_slope * 1.15
        );

        let mut corr_sin = 0.0_f64;
        let mut corr_cos = 0.0_f64;
        let mut energy = 0.0_f64;
        for (i, &(left, right)) in out_all[settle..].iter().enumerate() {
            assert!((left + right).abs() < 1e-4);
            let angle = 2.0 * PI * frequency * (i + settle) as f64 / f64::from(target_rate);
            corr_sin += f64::from(left) * angle.sin();
            corr_cos += f64::from(left) * angle.cos();
            energy += f64::from(left) * f64::from(left);
        }
        let ref_energy = (out_all.len() - settle) as f64 * 0.5;
        let correlation = (corr_sin.hypot(corr_cos)) / (energy.sqrt() * ref_energy.sqrt());
        assert!(
            correlation > 0.999,
            "rate={source_rate} low correlation: {correlation}"
        );
    }

    #[test]
    fn resamples_common_rates_continuously_across_variable_packets() {
        let sizes = [113, 256, 441, 480, 319, 97, 512];
        for rate in [16_000, 44_100, 96_000, 192_000] {
            test_sine_resampling(rate, &sizes);
        }
    }

    #[test]
    fn resampler_passthrough_preserves_exact_samples_at_48k() {
        let mut resampler = StereoResampler::new(48_000, 48_000);
        let input = vec![(0.1, -0.2), (0.3, -0.4), (0.5, -0.6)];
        let mut output = Vec::new();
        resampler.process(&input, &mut output);
        assert_eq!(output, input);
    }

    #[test]
    fn soft_limit_is_linear_below_knee_and_bounded_above() {
        assert_eq!(soft_limit(0.0), 0.0);
        assert_eq!(soft_limit(0.5), 0.5);
        assert_eq!(soft_limit(-0.8), -0.8);
        let high = soft_limit(2.0);
        assert!(high > SOFT_LIMIT_KNEE && high < 1.0);
        let low = soft_limit(-2.0);
        assert!(low < -SOFT_LIMIT_KNEE && low > -1.0);
        assert_eq!(soft_limit_i32_to_i16(15_000), 15_000);
        let summed = soft_limit_i32_to_i16(i32::from(i16::MAX) * 2);
        assert!(summed > 27_852);
        let summed_neg = soft_limit_i32_to_i16(i32::from(i16::MIN) * 2);
        assert!(summed_neg < -27_852);
    }
}
