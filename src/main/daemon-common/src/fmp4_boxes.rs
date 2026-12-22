const MAX_BOX_SIZE: usize = 256 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(crate) struct BoxSpan {
    pub(crate) box_type: [u8; 4],
    pub(crate) header_len: usize,
    pub(crate) total_len: usize,
}

pub(crate) enum BoxHeaderStatus {
    Incomplete,
    Invalid,
    Valid(BoxSpan),
}

pub(crate) fn parse_box_header(data: &[u8]) -> BoxHeaderStatus {
    if data.len() < 8 {
        return BoxHeaderStatus::Incomplete;
    }
    let size32 = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    let box_type = [data[4], data[5], data[6], data[7]];
    if !box_type.iter().all(|&byte| (0x20..=0x7E).contains(&byte)) {
        return BoxHeaderStatus::Invalid;
    }
    let (header_len, total_u64) = match size32 {
        0 => return BoxHeaderStatus::Invalid,
        1 => {
            if data.len() < 16 {
                return BoxHeaderStatus::Incomplete;
            }
            let size64 = u64::from_be_bytes([
                data[8], data[9], data[10], data[11], data[12], data[13], data[14], data[15],
            ]);
            if size64 < 16 {
                return BoxHeaderStatus::Invalid;
            }
            (16_usize, size64)
        }
        2..=7 => return BoxHeaderStatus::Invalid,
        other => (8_usize, u64::from(other)),
    };
    let Ok(total_len) = usize::try_from(total_u64) else {
        return BoxHeaderStatus::Invalid;
    };
    if total_len > MAX_BOX_SIZE {
        return BoxHeaderStatus::Invalid;
    }
    BoxHeaderStatus::Valid(BoxSpan {
        box_type,
        header_len,
        total_len,
    })
}

fn is_known_top_level_box(box_type: &[u8; 4]) -> bool {
    matches!(
        box_type,
        b"ftyp" | b"moov" | b"moof" | b"mdat" | b"styp" | b"sidx" | b"free" | b"skip" | b"mfra"
    )
}

pub(crate) fn find_next_known_top_level_box(data: &[u8], start: usize) -> Option<usize> {
    if data.len() < start.saturating_add(8) {
        return None;
    }
    (start..=data.len() - 8).find(|&index| {
        matches!(
            parse_box_header(&data[index..]),
            BoxHeaderStatus::Valid(span) if is_known_top_level_box(&span.box_type)
        )
    })
}

pub(crate) fn next_child_box(data: &[u8], offset: usize) -> Option<(BoxSpan, usize)> {
    let slice = data.get(offset..)?;
    let BoxHeaderStatus::Valid(span) = parse_box_header(slice) else {
        return None;
    };
    let next_offset = offset.checked_add(span.total_len)?;
    if next_offset > data.len() {
        return None;
    }
    Some((span, next_offset))
}

pub(crate) fn read_u32_be(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

pub(crate) fn read_u64_be(data: &[u8], offset: usize) -> Option<u64> {
    let bytes: [u8; 8] = data.get(offset..offset.checked_add(8)?)?.try_into().ok()?;
    Some(u64::from_be_bytes(bytes))
}

pub(crate) fn read_u24_be(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(3)?)?;
    Some(u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]))
}

pub(crate) fn parse_tfdt(payload: &[u8]) -> Option<u64> {
    match *payload.first()? {
        0 => read_u32_be(payload, 4).map(u64::from),
        1 => read_u64_be(payload, 4),
        _ => None,
    }
}
