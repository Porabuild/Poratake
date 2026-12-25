use std::collections::HashMap;

use crate::fmp4_boxes::{next_child_box, parse_tfdt, read_u24_be, read_u32_be, read_u64_be};

const NON_SYNC_SAMPLE_FLAG: u32 = 0x01_0000;
const TFHD_BASE_DATA_OFFSET: u32 = 0x00_0001;
const TFHD_DESCRIPTION_INDEX: u32 = 0x00_0002;
const TFHD_DEFAULT_DURATION: u32 = 0x00_0008;
const TFHD_DEFAULT_SIZE: u32 = 0x00_0010;
const TFHD_DEFAULT_FLAGS: u32 = 0x00_0020;
const TFHD_DEFAULT_BASE_IS_MOOF: u32 = 0x02_0000;
const TRUN_DATA_OFFSET: u32 = 0x00_0001;
const TRUN_FIRST_SAMPLE_FLAGS: u32 = 0x00_0004;
const TRUN_SAMPLE_DURATION: u32 = 0x00_0100;
const TRUN_SAMPLE_SIZE: u32 = 0x00_0200;
const TRUN_SAMPLE_FLAGS: u32 = 0x00_0400;
const TRUN_SAMPLE_COMPOSITION: u32 = 0x00_0800;
const TRUN_ALL_SAMPLE_FIELDS: u32 =
    TRUN_SAMPLE_DURATION | TRUN_SAMPLE_SIZE | TRUN_SAMPLE_FLAGS | TRUN_SAMPLE_COMPOSITION;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SampleDefaults {
    pub(crate) duration: u32,
    pub(crate) size: u32,
    pub(crate) flags: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Keyframe {
    pub(crate) index: usize,
    pub(crate) ticks_before: u64,
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    duration: u32,
    size: u32,
    flags: u32,
    composition_offset: u32,
    data_start: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct TrackSamples {
    pub(crate) track_id: u32,
    pub(crate) decode_time: Option<u64>,
    samples: Vec<Sample>,
}

impl TrackSamples {
    pub(crate) fn duration_ticks(&self) -> u64 {
        self.samples
            .iter()
            .map(|sample| u64::from(sample.duration))
            .sum()
    }

    fn drop_leading(&mut self, count: usize) {
        let dropped = self
            .samples
            .drain(..count.min(self.samples.len()))
            .map(|sample| u64::from(sample.duration))
            .sum::<u64>();
        self.decode_time = self.decode_time.map(|time| time.saturating_add(dropped));
    }

    fn samples_starting_before(&self, time: u64) -> usize {
        let mut start = self.decode_time.unwrap_or(0);
        self.samples
            .iter()
            .take_while(|sample| {
                let starts_before = start < time;
                start = start.saturating_add(u64::from(sample.duration));
                starts_before
            })
            .count()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct FragmentSamples {
    pub(crate) tracks: Vec<TrackSamples>,
    self_contained: bool,
}

impl FragmentSamples {
    pub(crate) fn parse(
        fragment: &[u8],
        stream_offset: u64,
        defaults: &HashMap<u32, SampleDefaults>,
    ) -> Option<Self> {
        let (moof, moof_end) = next_child_box(fragment, 0)?;
        if moof.box_type != *b"moof" {
            return None;
        }
        let payload = &fragment[moof.header_len..moof_end];
        let mut parsed = Self {
            tracks: Vec::new(),
            self_contained: true,
        };
        let mut previous_end = 0_usize;
        let mut remaining_implicit = MAX_TRUN_IMPLICIT_SAMPLES;
        let mut offset = 0_usize;
        while let Some((span, next_offset)) = next_child_box(payload, offset) {
            if span.box_type == *b"traf" {
                let traf = &payload[offset + span.header_len..next_offset];
                previous_end = parsed.parse_traf(
                    traf,
                    stream_offset,
                    previous_end,
                    defaults,
                    &mut remaining_implicit,
                )?;
            }
            offset = next_offset;
        }
        let in_bounds = parsed.tracks.iter().all(|track| {
            track.samples.iter().all(|sample| {
                sample
                    .data_start
                    .checked_add(sample.size as usize)
                    .is_some_and(|end| end <= fragment.len())
            })
        });
        in_bounds.then_some(parsed)
    }

    fn parse_traf(
        &mut self,
        traf: &[u8],
        stream_offset: u64,
        previous_end: usize,
        defaults: &HashMap<u32, SampleDefaults>,
        remaining_implicit: &mut usize,
    ) -> Option<usize> {
        let mut header = None;
        let mut decode_time = None;
        let mut runs = Vec::new();
        let mut offset = 0_usize;
        while let Some((span, next_offset)) = next_child_box(traf, offset) {
            let payload = &traf[offset + span.header_len..next_offset];
            match &span.box_type {
                b"tfhd" => header = Some(TrackHeader::parse(payload, defaults)?),
                b"tfdt" => decode_time = parse_tfdt(payload),
                b"trun" => runs.push(payload),
                _ => {}
            }
            offset = next_offset;
        }
        let header = header?;
        self.self_contained &= header.base_data_offset.is_none() && decode_time.is_some();
        let base = match header.base_data_offset {
            Some(absolute) => usize::try_from(absolute.checked_sub(stream_offset)?).ok()?,
            None if header.base_is_moof => 0,
            None => previous_end,
        };
        let mut track = TrackSamples {
            track_id: header.track_id,
            decode_time,
            samples: Vec::new(),
        };
        let mut data_end = base;
        for run in runs {
            data_end = parse_run(
                run,
                base,
                data_end,
                header.defaults,
                remaining_implicit,
                &mut track.samples,
            )?;
        }
        self.tracks.push(track);
        Some(data_end)
    }

    pub(crate) fn is_self_contained(&self) -> bool {
        self.self_contained
    }

    pub(crate) fn first_keyframe(&self, track_id: u32) -> Option<Keyframe> {
        let samples = &self
            .tracks
            .iter()
            .find(|track| track.track_id == track_id)?
            .samples;
        let index = samples
            .iter()
            .position(|sample| sample.flags & NON_SYNC_SAMPLE_FLAG == 0)?;
        let ticks_before = samples[..index]
            .iter()
            .map(|sample| u64::from(sample.duration))
            .sum();
        Some(Keyframe {
            index,
            ticks_before,
        })
    }

    pub(crate) fn drop_before_sample(
        &mut self,
        track_id: u32,
        index: usize,
        timescales: &HashMap<u32, u32>,
    ) {
        let Some(reference) = self
            .tracks
            .iter_mut()
            .find(|track| track.track_id == track_id)
        else {
            return;
        };
        reference.drop_leading(index);
        let start = reference.decode_time.unwrap_or(0);
        let Some(&reference_scale) = timescales.get(&track_id) else {
            return;
        };
        for track in &mut self.tracks {
            if track.track_id == track_id {
                continue;
            }
            let Some(&timescale) = timescales.get(&track.track_id) else {
                continue;
            };
            let count = track.samples_starting_before(rescale(start, reference_scale, timescale));
            track.drop_leading(count);
        }
    }

    pub(crate) fn serialize(&self, source: &[u8]) -> Vec<u8> {
        let tracks: Vec<&TrackSamples> = self
            .tracks
            .iter()
            .filter(|track| !track.samples.is_empty())
            .collect();
        let moof_len = 8
            + 16
            + tracks
                .iter()
                .map(|track| 8 + 16 + 20 + 20 + 16 * track.samples.len())
                .sum::<usize>();
        let mdat_len: usize = tracks
            .iter()
            .flat_map(|track| &track.samples)
            .map(|sample| sample.size as usize)
            .sum();
        let mut output = write_moof(&tracks, moof_len + 8);
        debug_assert_eq!(output.len(), moof_len);
        output.reserve(8 + mdat_len);
        let mdat = output.len();
        output.extend_from_slice(&[0; 4]);
        output.extend_from_slice(b"mdat");
        for sample in tracks.iter().flat_map(|track| &track.samples) {
            output.extend_from_slice(
                &source[sample.data_start..sample.data_start + sample.size as usize],
            );
        }
        close_box(&mut output, mdat);
        output
    }
}

struct TrackHeader {
    track_id: u32,
    base_data_offset: Option<u64>,
    base_is_moof: bool,
    defaults: SampleDefaults,
}

impl TrackHeader {
    fn parse(payload: &[u8], defaults: &HashMap<u32, SampleDefaults>) -> Option<Self> {
        let flags = read_u24_be(payload, 1)?;
        let track_id = read_u32_be(payload, 4)?;
        let mut defaults = defaults.get(&track_id).copied().unwrap_or_default();
        let mut cursor = 8_usize;
        let mut base_data_offset = None;
        if flags & TFHD_BASE_DATA_OFFSET != 0 {
            base_data_offset = Some(read_u64_be(payload, cursor)?);
            cursor += 8;
        }
        if flags & TFHD_DESCRIPTION_INDEX != 0 {
            cursor += 4;
        }
        for (flag, value) in [
            (TFHD_DEFAULT_DURATION, &mut defaults.duration),
            (TFHD_DEFAULT_SIZE, &mut defaults.size),
            (TFHD_DEFAULT_FLAGS, &mut defaults.flags),
        ] {
            if flags & flag != 0 {
                *value = read_u32_be(payload, cursor)?;
                cursor += 4;
            }
        }
        Some(Self {
            track_id,
            base_data_offset,
            base_is_moof: flags & TFHD_DEFAULT_BASE_IS_MOOF != 0,
            defaults,
        })
    }
}

const MAX_TRUN_IMPLICIT_SAMPLES: usize = 1_000_000;

fn parse_run(
    payload: &[u8],
    base: usize,
    previous_end: usize,
    defaults: SampleDefaults,
    remaining_implicit: &mut usize,
    samples: &mut Vec<Sample>,
) -> Option<usize> {
    let flags = read_u24_be(payload, 1)?;
    let count = read_u32_be(payload, 4)?;
    let mut cursor = 8_usize;
    let mut data_start = previous_end;
    if flags & TRUN_DATA_OFFSET != 0 {
        let relative = read_u32_be(payload, cursor)? as i32;
        data_start = base.checked_add_signed(isize::try_from(relative).ok()?)?;
        cursor += 4;
    }
    let mut first_flags = None;
    if flags & TRUN_FIRST_SAMPLE_FLAGS != 0 {
        first_flags = Some(read_u32_be(payload, cursor)?);
        cursor += 4;
    }
    let count_usize = usize::try_from(count).ok()?;
    let entry_size = [
        TRUN_SAMPLE_DURATION,
        TRUN_SAMPLE_SIZE,
        TRUN_SAMPLE_FLAGS,
        TRUN_SAMPLE_COMPOSITION,
    ]
    .into_iter()
    .filter(|flag| flags & flag != 0)
    .count()
        * 4;
    let remaining = payload.len().checked_sub(cursor)?;
    if entry_size > 0 && count_usize > remaining / entry_size {
        return None;
    }
    if entry_size == 0 {
        *remaining_implicit = remaining_implicit.checked_sub(count_usize)?;
    }
    for index in 0..count {
        let mut sample = Sample {
            duration: defaults.duration,
            size: defaults.size,
            flags: defaults.flags,
            composition_offset: 0,
            data_start,
        };
        if let Some(first_flags) = first_flags.filter(|_| index == 0) {
            sample.flags = first_flags;
        }
        for (flag, value) in [
            (TRUN_SAMPLE_DURATION, &mut sample.duration),
            (TRUN_SAMPLE_SIZE, &mut sample.size),
            (TRUN_SAMPLE_FLAGS, &mut sample.flags),
            (TRUN_SAMPLE_COMPOSITION, &mut sample.composition_offset),
        ] {
            if flags & flag != 0 {
                *value = read_u32_be(payload, cursor)?;
                cursor += 4;
            }
        }
        data_start = data_start.checked_add(sample.size as usize)?;
        samples.push(sample);
    }
    Some(data_start)
}

pub(crate) fn rescale(ticks: u64, from: u32, to: u32) -> u64 {
    if from == 0 {
        return 0;
    }
    (u128::from(ticks) * u128::from(to) / u128::from(from)) as u64
}

fn write_moof(tracks: &[&TrackSamples], data_offset: usize) -> Vec<u8> {
    let mut output = Vec::new();
    let moof = open_box(&mut output, b"moof");
    let mfhd = open_full_box(&mut output, b"mfhd", 0, 0);
    output.extend_from_slice(&1_u32.to_be_bytes());
    close_box(&mut output, mfhd);
    let mut data_offset = data_offset;
    for track in tracks {
        let traf = open_box(&mut output, b"traf");
        let tfhd = open_full_box(&mut output, b"tfhd", 0, TFHD_DEFAULT_BASE_IS_MOOF);
        output.extend_from_slice(&track.track_id.to_be_bytes());
        close_box(&mut output, tfhd);
        let tfdt = open_full_box(&mut output, b"tfdt", 1, 0);
        output.extend_from_slice(&track.decode_time.unwrap_or(0).to_be_bytes());
        close_box(&mut output, tfdt);
        let trun = open_full_box(
            &mut output,
            b"trun",
            1,
            TRUN_DATA_OFFSET | TRUN_ALL_SAMPLE_FIELDS,
        );
        output.extend_from_slice(&(track.samples.len() as u32).to_be_bytes());
        output.extend_from_slice(&(data_offset as u32).to_be_bytes());
        for sample in &track.samples {
            for value in [
                sample.duration,
                sample.size,
                sample.flags,
                sample.composition_offset,
            ] {
                output.extend_from_slice(&value.to_be_bytes());
            }
            data_offset += sample.size as usize;
        }
        close_box(&mut output, trun);
        close_box(&mut output, traf);
    }
    close_box(&mut output, moof);
    output
}

fn open_box(output: &mut Vec<u8>, box_type: &[u8; 4]) -> usize {
    let start = output.len();
    output.extend_from_slice(&[0; 4]);
    output.extend_from_slice(box_type);
    start
}

fn open_full_box(output: &mut Vec<u8>, box_type: &[u8; 4], version: u8, flags: u32) -> usize {
    let start = open_box(output, box_type);
    output.extend_from_slice(&(u32::from(version) << 24 | flags).to_be_bytes());
    start
}

fn close_box(output: &mut [u8], start: usize) {
    let len = (output.len() - start) as u32;
    output[start..start + 4].copy_from_slice(&len.to_be_bytes());
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::{TFHD_BASE_DATA_OFFSET, TRUN_ALL_SAMPLE_FIELDS, TRUN_DATA_OFFSET};
    use super::{close_box, open_box, open_full_box};

    pub(crate) const KEY: u32 = 0x0200_0000;
    pub(crate) const DELTA: u32 = 0x0101_0000;

    pub(crate) struct SinkTrack<'a> {
        pub(crate) track_id: u32,
        pub(crate) samples: &'a [(u32, u32, u8)],
    }

    pub(crate) fn media_foundation_fragment(position: u64, tracks: &[SinkTrack<'_>]) -> Vec<u8> {
        let moof_len = moof(0, tracks).len() as u64;
        let mut output = moof(position + moof_len + 8, tracks);
        let mdat = open_box(&mut output, b"mdat");
        for &(_, _, fill) in tracks.iter().flat_map(|track| track.samples) {
            output.extend_from_slice(&[fill; 4]);
        }
        close_box(&mut output, mdat);
        output
    }

    fn moof(base_data_offset: u64, tracks: &[SinkTrack<'_>]) -> Vec<u8> {
        let mut output = Vec::new();
        let moof = open_box(&mut output, b"moof");
        let mfhd = open_full_box(&mut output, b"mfhd", 0, 0);
        output.extend_from_slice(&1_u32.to_be_bytes());
        close_box(&mut output, mfhd);
        let mut data_offset = 0_u32;
        for track in tracks {
            let traf = open_box(&mut output, b"traf");
            let tfhd = open_full_box(&mut output, b"tfhd", 0, TFHD_BASE_DATA_OFFSET);
            output.extend_from_slice(&track.track_id.to_be_bytes());
            output.extend_from_slice(&base_data_offset.to_be_bytes());
            close_box(&mut output, tfhd);
            if !track.samples.is_empty() {
                let flags = TRUN_DATA_OFFSET | TRUN_ALL_SAMPLE_FIELDS;
                let trun = open_full_box(&mut output, b"trun", 1, flags);
                output.extend_from_slice(&(track.samples.len() as u32).to_be_bytes());
                output.extend_from_slice(&data_offset.to_be_bytes());
                for &(duration, flags, _) in track.samples {
                    for value in [duration, 4, flags, 0] {
                        output.extend_from_slice(&value.to_be_bytes());
                    }
                    data_offset += 4;
                }
                close_box(&mut output, trun);
            }
            close_box(&mut output, traf);
        }
        close_box(&mut output, moof);
        output
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::{DELTA, KEY, SinkTrack, media_foundation_fragment};
    use super::*;

    fn payloads(fragment: &[u8]) -> Vec<(u32, Option<u64>, Vec<u8>)> {
        FragmentSamples::parse(fragment, 0, &HashMap::new())
            .expect("parse fragment")
            .tracks
            .iter()
            .map(|track| {
                let bytes = track
                    .samples
                    .iter()
                    .map(|sample| fragment[sample.data_start])
                    .collect();
                (track.track_id, track.decode_time, bytes)
            })
            .collect()
    }

    fn sink_fragment(position: u64) -> Vec<u8> {
        media_foundation_fragment(
            position,
            &[
                SinkTrack {
                    track_id: 1,
                    samples: &[(100, DELTA, 1), (100, KEY, 2), (100, DELTA, 3)],
                },
                SinkTrack {
                    track_id: 2,
                    samples: &[(80, 0, 7), (80, 0, 8), (80, 0, 9)],
                },
            ],
        )
    }

    #[test]
    fn absolute_sink_offsets_become_relative_to_the_fragment() {
        let source = sink_fragment(9_000);
        let mut samples = FragmentSamples::parse(&source, 9_000, &HashMap::new()).unwrap();
        assert!(!samples.is_self_contained());
        for track in &mut samples.tracks {
            track.decode_time = Some(500);
        }

        let output = samples.serialize(&source);

        assert!(
            FragmentSamples::parse(&output, 0, &HashMap::new())
                .unwrap()
                .is_self_contained()
        );
        assert_eq!(
            payloads(&output),
            [(1, Some(500), vec![1, 2, 3]), (2, Some(500), vec![7, 8, 9])]
        );
    }

    #[test]
    fn dropping_to_a_keyframe_trims_every_track_to_the_same_time() {
        let source = sink_fragment(0);
        let mut samples = FragmentSamples::parse(&source, 0, &HashMap::new()).unwrap();
        for track in &mut samples.tracks {
            track.decode_time = Some(0);
        }
        let keyframe = samples.first_keyframe(1).unwrap();
        assert_eq!(
            keyframe,
            Keyframe {
                index: 1,
                ticks_before: 100
            }
        );

        samples.drop_before_sample(1, keyframe.index, &HashMap::from([(1, 1_000), (2, 1_000)]));

        assert_eq!(
            payloads(&samples.serialize(&source)),
            [(1, Some(100), vec![2, 3]), (2, Some(160), vec![9])]
        );
    }

    #[test]
    fn offsets_outside_the_fragment_are_rejected() {
        let source = sink_fragment(9_000);
        assert!(FragmentSamples::parse(&source, 0, &HashMap::new()).is_none());
        assert!(FragmentSamples::parse(&source, 90_000, &HashMap::new()).is_none());
    }

    #[test]
    fn trun_rejects_oversized_sample_counts() {
        let mut with_fields = vec![0, 0, 0x03, 0x00];
        with_fields.extend_from_slice(&u32::MAX.to_be_bytes());
        with_fields.extend_from_slice(&[0; 8]);
        let mut samples = Vec::new();
        let mut budget = MAX_TRUN_IMPLICIT_SAMPLES;
        assert!(
            parse_run(
                &with_fields,
                0,
                0,
                SampleDefaults::default(),
                &mut budget,
                &mut samples
            )
            .is_none()
        );
        assert!(samples.is_empty());

        let mut implicit = vec![0, 0, 0x00, 0x00];
        implicit.extend_from_slice(&((MAX_TRUN_IMPLICIT_SAMPLES as u32) + 1).to_be_bytes());
        let mut budget = MAX_TRUN_IMPLICIT_SAMPLES;
        assert!(
            parse_run(
                &implicit,
                0,
                0,
                SampleDefaults::default(),
                &mut budget,
                &mut samples
            )
            .is_none()
        );
        assert!(samples.is_empty());

        let mut half = vec![0, 0, 0x00, 0x00];
        half.extend_from_slice(&((MAX_TRUN_IMPLICIT_SAMPLES as u32) / 2 + 1).to_be_bytes());
        let mut budget = MAX_TRUN_IMPLICIT_SAMPLES;
        let mut first = Vec::new();
        assert!(
            parse_run(
                &half,
                0,
                0,
                SampleDefaults::default(),
                &mut budget,
                &mut first
            )
            .is_some()
        );
        assert!(
            parse_run(
                &half,
                0,
                0,
                SampleDefaults::default(),
                &mut budget,
                &mut samples
            )
            .is_none()
        );
    }
}
