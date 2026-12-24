use std::path::PathBuf;
use std::sync::Arc;

use crate::video::audio;
#[cfg(test)]
use crate::video::audio::Pcm;
use crate::video::composition::segments;
use crate::video::encoder::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use crate::video::sidecars::KeyboardData;
use crate::windows::video_editor::model::Segment;

pub const SAMPLES_PER_TYPE: u32 = 4;

const FRAME_SIZE: usize = AUDIO_CHANNELS as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyboardClick {
    pub start_sample: usize,
    pub sample_index: usize,
}

#[derive(Clone)]
pub struct KeyboardTimeline {
    total_samples: usize,
    clicks: Arc<[KeyboardClick]>,
    samples: Arc<[Option<Arc<[i16]>>]>,
    max_click_samples: usize,
}

impl KeyboardTimeline {
    pub fn build(
        data: &KeyboardData,
        timeline: &[Segment],
        sound_type: &str,
        duration: f64,
    ) -> Option<Self> {
        if duration <= 0.0 {
            return None;
        }
        let presses = press_times(data, timeline, duration);
        if presses.is_empty() {
            return None;
        }
        let samples: Vec<Option<Arc<[i16]>>> = (0..SAMPLES_PER_TYPE)
            .map(|index| {
                sample_path(sound_type, index + 1)
                    .and_then(|path| audio::decode(&path))
                    .map(Arc::from)
            })
            .collect();
        if samples.iter().all(Option::is_none) {
            return None;
        }
        let frames = (duration * AUDIO_SAMPLE_RATE as f64).round() as usize;
        let total_samples = frames * FRAME_SIZE;
        Self::from_samples(presses, samples, total_samples)
    }

    #[cfg(test)]
    pub(crate) fn from_test_samples(
        presses: Vec<f64>,
        samples: Vec<Option<Arc<[i16]>>>,
        duration: f64,
    ) -> Option<Self> {
        if duration <= 0.0 || presses.is_empty() || samples.iter().all(Option::is_none) {
            return None;
        }
        let frames = (duration * AUDIO_SAMPLE_RATE as f64).round() as usize;
        Self::from_samples(presses, samples, frames * FRAME_SIZE)
    }

    fn from_samples(
        presses: Vec<f64>,
        samples: Vec<Option<Arc<[i16]>>>,
        total_samples: usize,
    ) -> Option<Self> {
        let count = samples.len() as u32;
        let mut clicks = Vec::with_capacity(presses.len());
        for press in presses {
            let start_sample =
                (press * AUDIO_SAMPLE_RATE as f64).round().max(0.0) as usize * FRAME_SIZE;
            if start_sample >= total_samples {
                continue;
            }
            clicks.push(KeyboardClick {
                start_sample,
                sample_index: sample_index(press, count) as usize,
            });
        }
        clicks.sort_by_key(|click| click.start_sample);
        let max_click_samples = samples
            .iter()
            .filter_map(|sample| sample.as_deref().map(<[i16]>::len))
            .max()
            .unwrap_or(0);
        Some(Self {
            total_samples,
            clicks: Arc::from(clicks),
            samples: Arc::from(samples),
            max_click_samples,
        })
    }

    pub fn total_samples(&self) -> usize {
        self.total_samples
    }

    #[cfg(test)]
    pub fn click_count(&self) -> usize {
        self.clicks.len()
    }

    pub fn render_range(&self, start_sample: usize, out: &mut [i16]) {
        if out.is_empty() || start_sample >= self.total_samples {
            out.fill(0);
            return;
        }
        let len = out.len().min(self.total_samples - start_sample);
        let mut first = self.clicks.partition_point(|click| {
            click.start_sample.saturating_add(self.max_click_samples) <= start_sample
        });
        let mut acc = [0.0_f32; 4096];
        let mut offset = 0usize;
        while offset < len {
            let chunk_start = start_sample + offset;
            let chunk_len = (len - offset).min(acc.len());
            let chunk_end = chunk_start + chunk_len;
            while first < self.clicks.len()
                && self.clicks[first]
                    .start_sample
                    .saturating_add(self.max_click_samples)
                    <= chunk_start
            {
                first += 1;
            }
            acc[..chunk_len].fill(0.0);
            let mut idx = first;
            while idx < self.clicks.len() && self.clicks[idx].start_sample < chunk_end {
                let click = self.clicks[idx];
                idx += 1;
                let Some(sample) = self
                    .samples
                    .get(click.sample_index)
                    .and_then(Option::as_ref)
                else {
                    continue;
                };
                let click_end = click.start_sample.saturating_add(sample.len());
                if click_end <= chunk_start {
                    continue;
                }
                let overlap_start = chunk_start.max(click.start_sample);
                let overlap_end = chunk_end.min(click_end);
                let dst = overlap_start - chunk_start;
                let src = overlap_start - click.start_sample;
                let count = overlap_end - overlap_start;
                for (target, value) in acc[dst..dst + count]
                    .iter_mut()
                    .zip(&sample[src..src + count])
                {
                    *target += *value as f32;
                }
            }
            for (target, value) in out[offset..offset + chunk_len]
                .iter_mut()
                .zip(&acc[..chunk_len])
            {
                *target = value.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            }
            offset += chunk_len;
        }
        if len < out.len() {
            out[len..].fill(0);
        }
    }

    #[cfg(test)]
    pub fn render_all(&self) -> Pcm {
        let mut out = vec![0_i16; self.total_samples];
        self.render_range(0, &mut out);
        out
    }
}

pub fn sample_index(timestamp: f64, count: u32) -> u32 {
    if count == 0 {
        return 0;
    }
    let hash = (timestamp * 1000.0).round() * 2_654_435_761.0;
    (hash.abs() % count as f64) as u32
}

pub fn sample_path(sound_type: &str, index: u32) -> Option<PathBuf> {
    crate::util::resources::public_asset_path(&format!(
        "sounds/keyboard/{sound_type}/press-{index}.wav"
    ))
}

pub fn press_times(data: &KeyboardData, timeline: &[Segment], duration: f64) -> Vec<f64> {
    data.events
        .iter()
        .filter(|event| event.kind == "down")
        .map(|event| segments::map_video_to_timeline(event.timestamp, timeline))
        .filter(|time| *time >= 0.0 && *time < duration)
        .collect()
}

#[cfg(test)]
pub fn render(
    data: &KeyboardData,
    timeline: &[Segment],
    sound_type: &str,
    duration: f64,
) -> Option<Pcm> {
    KeyboardTimeline::build(data, timeline, sound_type, duration).map(|track| track.render_all())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::sidecars::KeyboardKeyEvent;

    fn event(timestamp: f64, kind: &str) -> KeyboardKeyEvent {
        KeyboardKeyEvent {
            timestamp,
            kind: kind.to_string(),
            ..KeyboardKeyEvent::default()
        }
    }

    fn segment(start: f64, end: f64) -> Segment {
        Segment {
            id: format!("{start}-{end}"),
            original_start: start,
            original_end: end,
            trim_min_start: start,
            trim_max_end: end,
            speed: None,
        }
    }

    #[test]
    fn only_key_downs_inside_the_timeline_are_clicked() {
        let data = KeyboardData {
            events: vec![
                event(0.5, "down"),
                event(0.6, "up"),
                event(7.0, "down"),
                event(9.5, "down"),
            ],
            ..KeyboardData::default()
        };
        let timeline = [segment(0.0, 2.0), segment(6.0, 8.0)];
        assert_eq!(press_times(&data, &timeline, 4.0), vec![0.5, 3.0]);
    }

    #[test]
    fn the_sample_choice_matches_the_electron_hash() {
        assert_eq!(sample_index(0.0, 4), 0);
        assert_eq!(sample_index(1.234, 4), {
            let hash = 1234.0_f64 * 2_654_435_761.0;
            (hash % 4.0) as u32
        });
        assert!(sample_index(12.345, 4) < 4);
    }

    #[test]
    fn a_project_without_presses_renders_no_track() {
        let data = KeyboardData::default();
        assert!(render(&data, &[segment(0.0, 2.0)], "cherry-blue", 2.0).is_none());
    }

    #[test]
    fn sparse_keyboard_timeline_matches_full_render_across_chunks() {
        let click_a: Arc<[i16]> = Arc::from(vec![10_000, -10_000, 20_000, -20_000, 5_000, -5_000]);
        let click_b: Arc<[i16]> = Arc::from(vec![18_000, 18_000, -12_000, -12_000]);
        let presses = vec![0.001, 0.001, 0.05, 0.1234, 0.9];
        let timeline = KeyboardTimeline::from_test_samples(
            presses,
            vec![Some(click_a), Some(click_b), None, None],
            0.2,
        )
        .expect("timeline");
        let full = timeline.render_all();
        assert_eq!(full.len(), timeline.total_samples());
        let mut chunked = vec![0_i16; full.len()];
        let mut offset = 0usize;
        while offset < chunked.len() {
            let end = (offset + 517).min(chunked.len());
            timeline.render_range(offset, &mut chunked[offset..end]);
            offset = end;
        }
        assert_eq!(chunked, full);
    }

    #[test]
    fn bundled_keyboard_switch_samples_exist_as_valid_wavs() {
        for sound_type in ["cherry-blue", "cherry-brown", "cherry-red"] {
            for index in 1..=SAMPLES_PER_TYPE {
                let path = sample_path(sound_type, index)
                    .unwrap_or_else(|| panic!("missing sample {sound_type}/press-{index}.wav"));
                let bytes = std::fs::read(&path).expect("read wav sample");
                assert!(bytes.len() > 44);
                assert_eq!(&bytes[0..4], b"RIFF");
                assert_eq!(&bytes[8..12], b"WAVE");
            }
        }
    }
}
