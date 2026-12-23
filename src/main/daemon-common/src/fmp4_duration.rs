use crate::fmp4_boxes::{next_child_box, read_u32_be};
use crate::fmp4_fragment::rescale;

const MILLISECONDS: u32 = 1_000;

struct HeaderLayout {
    timescale: usize,
    duration: usize,
    wide: bool,
}

fn media_header_layout(payload: &[u8]) -> Option<HeaderLayout> {
    match *payload.first()? {
        0 => Some(HeaderLayout {
            timescale: 12,
            duration: 16,
            wide: false,
        }),
        1 => Some(HeaderLayout {
            timescale: 20,
            duration: 24,
            wide: true,
        }),
        _ => None,
    }
}

fn write_duration(payload: &mut [u8], offset: usize, wide: bool, ticks: u64) {
    if wide {
        if let Some(target) = payload.get_mut(offset..offset + 8) {
            target.copy_from_slice(&ticks.to_be_bytes());
        }
        return;
    }
    if let Some(target) = payload.get_mut(offset..offset + 4) {
        let ticks = u32::try_from(ticks).unwrap_or(u32::MAX);
        target.copy_from_slice(&ticks.to_be_bytes());
    }
}

fn patch_media_header(payload: &mut [u8], duration_ms: u64) {
    let Some(layout) = media_header_layout(payload) else {
        return;
    };
    let Some(timescale) = read_u32_be(payload, layout.timescale) else {
        return;
    };
    let ticks = rescale(duration_ms, MILLISECONDS, timescale);
    write_duration(payload, layout.duration, layout.wide, ticks);
}

fn patch_track_header(payload: &mut [u8], movie_ticks: u64) {
    match payload.first() {
        Some(0) => write_duration(payload, 20, false, movie_ticks),
        Some(1) => write_duration(payload, 28, true, movie_ticks),
        _ => {}
    }
}

fn patch_fragment_duration(payload: &mut [u8], movie_ticks: u64) {
    match payload.first() {
        Some(0) => write_duration(payload, 4, false, movie_ticks),
        Some(1) => write_duration(payload, 4, true, movie_ticks),
        _ => {}
    }
}

fn movie_timescale(data: &[u8]) -> Option<u32> {
    let mut offset = 0;
    while let Some((span, next)) = next_child_box(data, offset) {
        let payload = &data[offset + span.header_len..next];
        match &span.box_type {
            b"moov" => return movie_timescale(payload),
            b"mvhd" => return read_u32_be(payload, media_header_layout(payload)?.timescale),
            _ => {}
        }
        offset = next;
    }
    None
}

fn patch_children(data: &mut [u8], duration_ms: u64, movie_ticks: u64) {
    let mut offset = 0;
    while let Some((span, next)) = next_child_box(data, offset) {
        let payload = &mut data[offset + span.header_len..next];
        match &span.box_type {
            b"moov" | b"trak" | b"mdia" | b"mvex" => {
                patch_children(payload, duration_ms, movie_ticks);
            }
            b"mvhd" | b"mdhd" => patch_media_header(payload, duration_ms),
            b"tkhd" => patch_track_header(payload, movie_ticks),
            b"mehd" => patch_fragment_duration(payload, movie_ticks),
            _ => {}
        }
        offset = next;
    }
}

pub(crate) fn with_duration(init_segment: &[u8], duration_ms: u64) -> Vec<u8> {
    let mut patched = init_segment.to_vec();
    let Some(timescale) = movie_timescale(&patched) else {
        return patched;
    };
    let movie_ticks = rescale(duration_ms, MILLISECONDS, timescale);
    patch_children(&mut patched, duration_ms, movie_ticks);
    patched
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut bytes = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(payload);
        bytes
    }

    fn full_payload(version: u8, len: usize, timescale: Option<(usize, u32)>) -> Vec<u8> {
        let mut payload = vec![0; len];
        payload[0] = version;
        if let Some((offset, value)) = timescale {
            payload[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
        }
        payload
    }

    fn init(version: u8) -> Vec<u8> {
        let scale = if version == 0 { 12 } else { 20 };
        let mvhd = boxed(b"mvhd", &full_payload(version, 108, Some((scale, 1_000))));
        let tkhd = boxed(b"tkhd", &full_payload(version, 92, None));
        let mdhd = boxed(b"mdhd", &full_payload(version, 36, Some((scale, 90_000))));
        let trak = boxed(b"trak", &[tkhd, boxed(b"mdia", &mdhd)].concat());
        let mvex = boxed(b"mvex", &boxed(b"mehd", &full_payload(version, 12, None)));
        [
            boxed(b"ftyp", b"iso5"),
            boxed(b"moov", &[mvhd, trak, mvex].concat()),
        ]
        .concat()
    }

    fn payload_of<'a>(data: &'a [u8], kind: &[u8; 4]) -> &'a [u8] {
        let start = data.windows(4).position(|bytes| bytes == kind).unwrap() + 4;
        &data[start..]
    }

    #[test]
    fn every_header_reports_the_clip_length_in_its_own_timescale() {
        let patched = with_duration(&init(0), 30_430);
        for (kind, offset, expected) in [
            (b"mvhd", 16, 30_430),
            (b"tkhd", 20, 30_430),
            (b"mdhd", 16, 2_738_700),
            (b"mehd", 4, 30_430),
        ] {
            assert_eq!(
                read_u32_be(payload_of(&patched, kind), offset),
                Some(expected)
            );
        }

        let patched = with_duration(&init(1), 30_430);
        for (kind, offset, expected) in [
            (b"mvhd", 24, 30_430),
            (b"tkhd", 28, 30_430),
            (b"mdhd", 24, 2_738_700),
            (b"mehd", 4, 30_430),
        ] {
            assert_eq!(
                crate::fmp4_boxes::read_u64_be(payload_of(&patched, kind), offset),
                Some(expected)
            );
        }
    }

    #[test]
    fn an_init_segment_without_a_movie_header_is_unchanged() {
        let bytes = boxed(b"ftyp", b"iso5");
        assert_eq!(with_duration(&bytes, 1_000), bytes);
    }
}
