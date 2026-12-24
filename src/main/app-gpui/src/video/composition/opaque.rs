use tiny_skia::Pixmap;

#[cfg(test)]
pub fn rgba(pixmap: &Pixmap) -> Vec<u8> {
    let mut bytes = Vec::new();
    rgba_into(pixmap, &mut bytes);
    bytes
}

pub fn rgba_into(pixmap: &Pixmap, out: &mut Vec<u8>) {
    let source = pixmap.data();
    out.clear();
    out.extend_from_slice(source);
    for pixel in out.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
}

pub fn bgra(pixmap: &Pixmap) -> Vec<u8> {
    let mut out = Vec::new();
    bgra_into(pixmap, &mut out);
    out
}

pub fn bgra_into(pixmap: &Pixmap, out: &mut Vec<u8>) {
    let source = pixmap.data();
    out.resize(source.len(), 0);
    copy_rgba_to_opaque_bgra(source, out);
}

pub(crate) fn bgra_into_serial(pixmap: &Pixmap, out: &mut Vec<u8>) {
    let source = pixmap.data();
    out.resize(source.len(), 0);
    swap_red_and_blue_slice(source, out, true);
}

pub(crate) fn copy_bgra_to_rgba(source: &[u8], target: &mut [u8]) {
    swap_red_and_blue(source, target, false);
}

pub(crate) fn copy_rgba_to_opaque_bgra(source: &[u8], target: &mut [u8]) {
    swap_red_and_blue(source, target, true);
}

const PARALLEL_SWIZZLE_MIN_PIXELS: usize = 262_144;

fn swap_red_and_blue_slice(source: &[u8], target: &mut [u8], opaque: bool) {
    let alpha_mask = if opaque { 0xFF00_0000 } else { 0 };
    for (out, pixel) in target
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(source.as_chunks::<4>().0)
    {
        let packed = u32::from_le_bytes(*pixel);
        let swapped = (packed & 0xFF00_FF00)
            | ((packed & 0x00FF_0000) >> 16)
            | ((packed & 0x0000_00FF) << 16);
        *out = (swapped | alpha_mask).to_le_bytes();
    }
}

fn swap_red_and_blue(source: &[u8], target: &mut [u8], opaque: bool) {
    let count = source.len().min(target.len()) / 4;
    if count == 0 {
        return;
    }
    let byte_len = count * 4;
    let source = &source[..byte_len];
    let target = &mut target[..byte_len];
    if count < PARALLEL_SWIZZLE_MIN_PIXELS {
        swap_red_and_blue_slice(source, target, opaque);
        return;
    }
    let workers = crate::render::blur::pool_worker_count().max(1);
    let chunk_bytes = count.div_ceil(workers) * 4;
    crate::render::blur::parallel_chunks(target, chunk_bytes, |chunk_index, dst| {
        let start = chunk_index * chunk_bytes;
        swap_red_and_blue_slice(&source[start..start + dst.len()], dst, opaque);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparent_pixels_are_composited_over_black() {
        let mut pixmap = Pixmap::new(3, 1).unwrap();
        pixmap
            .data_mut()
            .copy_from_slice(&[64, 32, 16, 128, 1, 1, 1, 1, 0, 0, 0, 0]);
        assert_eq!(rgba(&pixmap), [64, 32, 16, 255, 1, 1, 1, 255, 0, 0, 0, 255]);
        assert_eq!(bgra(&pixmap), [16, 32, 64, 255, 1, 1, 1, 255, 0, 0, 0, 255]);
        let mut round = [0u8; 12];
        copy_bgra_to_rgba(&[16, 32, 64, 255, 1, 1, 1, 128, 0, 0, 0, 7], &mut round);
        assert_eq!(round, [64, 32, 16, 255, 1, 1, 1, 128, 0, 0, 0, 7]);
        let mut reused = Vec::new();
        bgra_into(&pixmap, &mut reused);
        assert_eq!(reused, [16, 32, 64, 255, 1, 1, 1, 255, 0, 0, 0, 255]);
    }

    #[test]
    fn parallel_swizzle_matches_serial_for_odd_large_buffers() {
        let pixels = PARALLEL_SWIZZLE_MIN_PIXELS + 7;
        let source: Vec<u8> = (0..pixels * 4).map(|i| (i * 37 % 251) as u8).collect();
        for opaque in [true, false] {
            let mut expected = vec![0u8; source.len()];
            let mut actual = vec![0u8; source.len()];
            swap_red_and_blue_slice(&source, &mut expected, opaque);
            swap_red_and_blue(&source, &mut actual, opaque);
            assert_eq!(actual, expected, "mismatch for opaque={opaque}");
        }
    }
}
