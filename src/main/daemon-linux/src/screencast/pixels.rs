use std::fmt;

const BYTES_PER_PIXEL: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Bgrx,
    Bgra,
    Rgbx,
    Rgba,
}

impl PixelFormat {
    const fn swaps_red_and_blue(self) -> bool {
        matches!(self, Self::Bgrx | Self::Bgra)
    }

    const fn ignores_alpha(self) -> bool {
        matches!(self, Self::Bgrx | Self::Rgbx)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaneLayout {
    pub width: u32,
    pub height: u32,
    pub offset: u32,
    pub size: u32,
    pub stride: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaneError {
    Empty,
    NegativeStride(i32),
    NarrowStride { stride: usize, row: usize },
    Truncated { needed: usize, available: usize },
}

impl fmt::Display for PlaneError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("the frame has no pixels"),
            Self::NegativeStride(stride) => {
                write!(formatter, "the frame stride {stride} is negative")
            }
            Self::NarrowStride { stride, row } => write!(
                formatter,
                "the frame stride {stride} is shorter than its {row}-byte rows"
            ),
            Self::Truncated { needed, available } => write!(
                formatter,
                "the frame holds {available} bytes, expected at least {needed}"
            ),
        }
    }
}

impl std::error::Error for PlaneError {}

pub fn pack_rgba(
    format: PixelFormat,
    layout: PlaneLayout,
    data: &[u8],
) -> Result<Vec<u8>, PlaneError> {
    let width = layout.width as usize;
    let height = layout.height as usize;
    if width == 0 || height == 0 {
        return Err(PlaneError::Empty);
    }
    let row = width * BYTES_PER_PIXEL;
    let stride = match layout.stride {
        0 => row,
        stride if stride < 0 => return Err(PlaneError::NegativeStride(stride)),
        stride => stride as usize,
    };
    if stride < row {
        return Err(PlaneError::NarrowStride { stride, row });
    }
    let plane = plane(data, layout.offset as usize, layout.size as usize)?;
    let needed = stride * (height - 1) + row;
    if plane.len() < needed {
        return Err(PlaneError::Truncated {
            needed,
            available: plane.len(),
        });
    }
    let mut pixels = Vec::with_capacity(row * height);
    for line in plane.chunks(stride).take(height) {
        pixels.extend_from_slice(&line[..row]);
    }
    normalize(format, &mut pixels);
    Ok(pixels)
}

fn plane(data: &[u8], offset: usize, size: usize) -> Result<&[u8], PlaneError> {
    let end = offset.checked_add(size).ok_or(PlaneError::Truncated {
        needed: usize::MAX,
        available: data.len(),
    })?;
    data.get(offset..end).ok_or(PlaneError::Truncated {
        needed: end,
        available: data.len(),
    })
}

fn normalize(format: PixelFormat, pixels: &mut [u8]) {
    if !format.swaps_red_and_blue() && !format.ignores_alpha() {
        return;
    }
    for pixel in pixels.as_chunks_mut::<BYTES_PER_PIXEL>().0 {
        if format.swaps_red_and_blue() {
            pixel.swap(0, 2);
        }
        if format.ignores_alpha() {
            pixel[3] = u8::MAX;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tight(width: u32, height: u32, data: &[u8]) -> PlaneLayout {
        PlaneLayout {
            width,
            height,
            offset: 0,
            size: data.len() as u32,
            stride: (width * 4) as i32,
        }
    }

    #[test]
    fn converts_every_offered_format_to_rgba() {
        let source = [10, 20, 30, 40];
        let cases = [
            (PixelFormat::Bgrx, [30, 20, 10, 255]),
            (PixelFormat::Bgra, [30, 20, 10, 40]),
            (PixelFormat::Rgbx, [10, 20, 30, 255]),
            (PixelFormat::Rgba, [10, 20, 30, 40]),
        ];
        for (format, expected) in cases {
            assert_eq!(
                pack_rgba(format, tight(1, 1, &source), &source).expect("convert"),
                expected,
                "{format:?}"
            );
        }
    }

    #[test]
    fn drops_row_padding_when_the_stride_is_wider_than_the_row() {
        let data = [
            1, 2, 3, 4, 5, 6, 7, 8, 0xAA, 0xAA, 0xAA, 0xAA, 9, 10, 11, 12, 13, 14, 15, 16, 0xBB,
            0xBB, 0xBB, 0xBB,
        ];
        let layout = PlaneLayout {
            width: 2,
            height: 2,
            offset: 0,
            size: data.len() as u32,
            stride: 12,
        };
        assert_eq!(
            pack_rgba(PixelFormat::Rgba, layout, &data).expect("convert"),
            vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        );
    }

    #[test]
    fn honours_the_chunk_offset_and_a_short_final_row() {
        let data = [
            0xEE, 0xEE, 0xEE, 0xEE, 3, 2, 1, 0, 0xCC, 0xCC, 0xCC, 0xCC, 6, 5, 4, 0,
        ];
        let layout = PlaneLayout {
            width: 1,
            height: 2,
            offset: 4,
            size: 12,
            stride: 8,
        };
        assert_eq!(
            pack_rgba(PixelFormat::Bgrx, layout, &data).expect("convert"),
            vec![1, 2, 3, 255, 4, 5, 6, 255]
        );
    }

    #[test]
    fn treats_a_zero_stride_as_tightly_packed_rows() {
        let data = [1, 2, 3, 4, 5, 6, 7, 8];
        let layout = PlaneLayout {
            stride: 0,
            ..tight(1, 2, &data)
        };
        assert_eq!(
            pack_rgba(PixelFormat::Rgba, layout, &data).expect("convert"),
            data.to_vec()
        );
    }

    #[test]
    fn rejects_planes_that_cannot_hold_the_frame() {
        let data = [0; 8];
        assert_eq!(
            pack_rgba(PixelFormat::Rgba, tight(2, 2, &data), &data),
            Err(PlaneError::Truncated {
                needed: 16,
                available: 8,
            })
        );
        let outside = PlaneLayout {
            offset: 4,
            ..tight(1, 2, &data)
        };
        assert_eq!(
            pack_rgba(PixelFormat::Rgba, outside, &data),
            Err(PlaneError::Truncated {
                needed: 12,
                available: 8,
            })
        );
    }

    #[test]
    fn rejects_invalid_strides_and_empty_frames() {
        let data = [0; 16];
        let negative = PlaneLayout {
            stride: -8,
            ..tight(2, 2, &data)
        };
        assert_eq!(
            pack_rgba(PixelFormat::Rgba, negative, &data),
            Err(PlaneError::NegativeStride(-8))
        );
        let narrow = PlaneLayout {
            stride: 4,
            ..tight(2, 2, &data)
        };
        assert_eq!(
            pack_rgba(PixelFormat::Rgba, narrow, &data),
            Err(PlaneError::NarrowStride { stride: 4, row: 8 })
        );
        assert_eq!(
            pack_rgba(PixelFormat::Rgba, tight(0, 2, &data), &data),
            Err(PlaneError::Empty)
        );
    }
}
