use crate::windows::video_editor::model::Segment;

const TIMELINE_RESOLUTION: f64 = 0.001;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoSegment {
    pub start_time: f64,
    pub end_time: f64,
    pub timeline_start: f64,
    pub speed: f64,
}

impl VideoSegment {
    pub fn timeline_end(&self) -> f64 {
        self.timeline_start + ((self.end_time - self.start_time) / self.speed).max(0.0)
    }
}

pub fn to_video_segments(segments: &[Segment]) -> Vec<VideoSegment> {
    let mut timeline_start = 0.0;
    segments
        .iter()
        .map(|segment| {
            let converted = VideoSegment {
                start_time: segment.original_start,
                end_time: segment.original_end,
                timeline_start,
                speed: segment.playback_speed(),
            };
            timeline_start += segment.timeline_duration();
            converted
        })
        .collect()
}

pub fn map_timeline_to_video_time(timeline_time: f64, segments: &[VideoSegment]) -> Option<f64> {
    segments
        .iter()
        .find(|segment| {
            timeline_time >= segment.timeline_start && timeline_time < segment.timeline_end()
        })
        .map(|segment| {
            segment.start_time + (timeline_time - segment.timeline_start) * segment.speed
        })
}

pub fn map_video_range_to_timeline(
    start: f64,
    end: f64,
    segments: &[VideoSegment],
    first_frame_duration: f64,
) -> Vec<(f64, f64)> {
    if !start.is_finite() || !end.is_finite() || end < start || end < 0.0 {
        return Vec::new();
    }
    let start = start.max(0.0);
    if segments.is_empty() {
        return vec![(first_frame_duration + start, first_frame_duration + end)];
    }

    let is_instant = start == end;
    let mut ranges: Vec<(f64, f64)> = Vec::new();
    for segment in segments {
        let from = start.max(segment.start_time);
        let to = end.min(segment.end_time);
        let is_visible = if is_instant {
            (segment.start_time..segment.end_time).contains(&start)
        } else {
            from < to
        };
        if !is_visible {
            continue;
        }
        let timeline_time = |video_time: f64| {
            first_frame_duration
                + segment.timeline_start
                + (video_time - segment.start_time) / segment.speed
        };
        let (from, to) = (timeline_time(from), timeline_time(to));
        match ranges.last_mut() {
            Some(previous) if from - previous.1 < TIMELINE_RESOLUTION => previous.1 = to,
            _ => ranges.push((from, to)),
        }
    }
    ranges.retain(|(from, to)| is_instant || to - from >= TIMELINE_RESOLUTION);
    ranges
}

pub fn map_video_to_timeline(video_time: f64, segments: &[Segment]) -> f64 {
    let mut accumulated = 0.0;
    for segment in segments {
        if video_time >= segment.original_start && video_time <= segment.original_end {
            return accumulated + (video_time - segment.original_start) / segment.playback_speed();
        }
        accumulated += segment.timeline_duration();
    }
    accumulated
}

/// The total timeline duration of `segments`, falling back to the source
/// duration when the project has not been split yet.
pub fn total_duration(segments: &[Segment], fallback: f64) -> f64 {
    if segments.is_empty() {
        return fallback.max(0.0);
    }
    segments.iter().map(Segment::timeline_duration).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(start: f64, end: f64, speed: Option<f64>) -> Segment {
        Segment {
            id: format!("{start}-{end}"),
            original_start: start,
            original_end: end,
            trim_min_start: start,
            trim_max_end: end,
            speed,
        }
    }

    #[test]
    fn timeline_starts_accumulate_effective_durations() {
        let converted = to_video_segments(&[
            segment(0.0, 4.0, None),
            segment(10.0, 14.0, Some(2.0)),
            segment(20.0, 21.0, None),
        ]);
        assert_eq!(converted[0].timeline_start, 0.0);
        assert_eq!(converted[1].timeline_start, 4.0);
        assert_eq!(converted[2].timeline_start, 6.0);
    }

    #[test]
    fn a_double_speed_segment_advances_video_time_twice_as_fast() {
        let converted =
            to_video_segments(&[segment(0.0, 4.0, None), segment(10.0, 14.0, Some(2.0))]);
        assert_eq!(map_timeline_to_video_time(1.0, &converted), Some(1.0));
        assert_eq!(map_timeline_to_video_time(5.0, &converted), Some(12.0));
    }

    #[test]
    fn a_position_past_the_last_segment_has_no_video_time() {
        let converted = to_video_segments(&[segment(0.0, 4.0, None)]);
        assert_eq!(map_timeline_to_video_time(4.0, &converted), None);
        assert_eq!(map_timeline_to_video_time(-1.0, &converted), None);
    }

    const SPEEDS: [Option<f64>; 8] = [
        None,
        Some(-1.0),
        Some(0.0),
        Some(0.005),
        Some(0.5),
        Some(1.0),
        Some(2.0),
        Some(4.0),
    ];
    const RANGES: [(f64, f64); 4] = [(0.0, 4.0), (6.0, 9.0), (12.0, 13.0), (20.0, 18.0)];

    fn timelines() -> impl Iterator<Item = Vec<Segment>> {
        (1..=RANGES.len()).flat_map(|count| {
            (0..SPEEDS.len().pow(count as u32)).map(move |code| {
                RANGES[..count]
                    .iter()
                    .enumerate()
                    .map(|(index, &(start, end))| {
                        let speed = SPEEDS[code / SPEEDS.len().pow(index as u32) % SPEEDS.len()];
                        segment(start, end, speed)
                    })
                    .collect()
            })
        })
    }

    #[test]
    fn playback_covers_exactly_the_timeline_the_editor_draws() {
        for segments in timelines() {
            let video = to_video_segments(&segments);
            let total = total_duration(&segments, 0.0);
            let mut start = 0.0;
            for (index, segment) in segments.iter().enumerate() {
                let length = segment.timeline_duration();
                assert!(
                    (video[index].timeline_start - start).abs() < 1e-9,
                    "segment {index} of {segments:?} starts at {} instead of {start}",
                    video[index].timeline_start
                );
                assert!(
                    (video[index].timeline_end() - (start + length)).abs() < 1e-9,
                    "segment {index} of {segments:?} plays audio until {} instead of {}",
                    video[index].timeline_end(),
                    start + length
                );
                for fraction in [0.0, 0.25, 0.5, 0.999] {
                    let time = start + length * fraction;
                    if length == 0.0 {
                        continue;
                    }
                    let source = map_timeline_to_video_time(time, &video)
                        .unwrap_or_else(|| panic!("no frame at {time} in {segments:?}"));
                    assert!(
                        (segment.original_start..=segment.original_end).contains(&source),
                        "{time} played {source} outside segment {index} of {segments:?}"
                    );
                    let back = map_video_to_timeline(source, &segments);
                    assert!(
                        (back - time).abs() < 1e-6 * total.max(1.0),
                        "{time} played {source}, which maps back to {back} in {segments:?}"
                    );
                }
                start += length;
            }
            assert_eq!(map_timeline_to_video_time(total + 1e-6, &video), None);
        }
    }

    #[test]
    fn video_ranges_land_exactly_where_playback_shows_them() {
        const FIRST_FRAME: f64 = 1.0 / 24.0;
        let timeline = to_video_segments(&[
            segment(12.0, 16.0, Some(2.0)),
            segment(1.0, 4.0, None),
            segment(4.0, 5.0, Some(0.5)),
            segment(7.0, 9.0, None),
        ]);
        let total = timeline.last().unwrap().timeline_end();
        for (start, end) in [
            (0.0, 0.9),
            (0.0, 2.0),
            (3.0, 4.5),
            (3.5, 8.0),
            (5.2, 6.8),
            (8.5, 13.0),
            (0.0, 20.0),
            (15.0, 30.0),
        ] {
            let ranges = map_video_range_to_timeline(start, end, &timeline, FIRST_FRAME);
            assert!(ranges.windows(2).all(|pair| pair[0].1 < pair[1].0));
            for step in 0..1000 {
                let time = (f64::from(step) + 0.37) * (total + 0.5) / 1000.0;
                let expected = map_timeline_to_video_time(time - FIRST_FRAME, &timeline)
                    .is_some_and(|source| (start..end).contains(&source));
                let covered = ranges.iter().any(|(from, to)| (*from..*to).contains(&time));
                assert_eq!(covered, expected, "{start}..{end} at {time}: {ranges:?}");
            }
        }
    }

    #[test]
    fn video_ranges_split_only_where_the_timeline_separates_them() {
        let split = to_video_segments(&[segment(0.0, 4.0, None), segment(4.0, 10.0, None)]);
        assert_eq!(
            map_video_range_to_timeline(3.0, 6.0, &split, 0.5),
            [(3.5, 6.5)]
        );

        let cut = to_video_segments(&[segment(0.0, 4.0, None), segment(6.0, 10.0, Some(2.0))]);
        assert_eq!(
            map_video_range_to_timeline(3.0, 8.0, &cut, 0.0),
            [(3.0, 5.0)]
        );
        assert!(map_video_range_to_timeline(4.5, 5.5, &cut, 0.0).is_empty());

        let reordered = to_video_segments(&[
            segment(4.0, 8.0, None),
            segment(10.0, 12.0, None),
            segment(0.0, 4.0, None),
        ]);
        assert_eq!(
            map_video_range_to_timeline(3.0, 5.0, &reordered, 0.0),
            [(0.0, 1.0), (9.0, 10.0)]
        );
    }

    #[test]
    fn video_ranges_handle_instants_unsplit_projects_and_invalid_bounds() {
        let trimmed = to_video_segments(&[segment(2.0, 4.0, None)]);
        assert_eq!(
            map_video_range_to_timeline(3.0, 3.0, &trimmed, 0.0),
            [(1.0, 1.0)]
        );
        assert!(map_video_range_to_timeline(4.0, 4.0, &trimmed, 0.0).is_empty());
        assert!(map_video_range_to_timeline(3.0, 2.5, &trimmed, 0.0).is_empty());
        assert!(map_video_range_to_timeline(f64::NAN, 3.0, &trimmed, 0.0).is_empty());
        assert_eq!(
            map_video_range_to_timeline(-1.0, 3.0, &[], 0.5),
            [(0.5, 3.5)]
        );
    }

    #[test]
    fn an_empty_timeline_falls_back_to_the_source_duration() {
        assert_eq!(total_duration(&[], 12.5), 12.5);
        assert_eq!(total_duration(&[segment(0.0, 4.0, Some(2.0))], 0.0), 2.0);
    }
}
