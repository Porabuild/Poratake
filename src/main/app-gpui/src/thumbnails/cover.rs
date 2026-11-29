use std::fs::File;
use std::io::{BufRead, BufReader, Seek};
use std::path::Path;

use image::RgbaImage;

const OUTPUT_CHANNELS: usize = 4;

struct Tap {
    source: usize,
    target: usize,
    weight: f32,
}

pub fn decode_cover_rgba(path: &Path, target_width: u32, target_height: u32) -> Option<RgbaImage> {
    if target_width == 0 || target_height == 0 {
        return None;
    }
    let mut decoder = png::Decoder::new(BufReader::new(File::open(path).ok()?));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().ok()?;
    let channels = streamable_channels(&reader)?;
    let (width, height) = (reader.info().width, reader.info().height);
    let (scaled_width, scaled_height) =
        cover_scaled_size(width, height, target_width, target_height)?;
    let columns = area_taps(width, target_width, scaled_width);
    let rows = area_taps(height, target_height, scaled_height);

    let stride = target_width as usize * OUTPUT_CHANNELS;
    let mut accumulator = vec![0f32; stride * target_height as usize];
    let mut sums = vec![0f32; stride];
    let mut pending = rows.as_slice();
    for source_row in 0..height as usize {
        if pending.is_empty() {
            break;
        }
        let row = reader.next_row().ok()??;
        let count = pending
            .iter()
            .take_while(|tap| tap.source == source_row)
            .count();
        if count == 0 {
            continue;
        }
        let (current, rest) = pending.split_at(count);
        pending = rest;
        sum_columns(row.data(), channels, &columns, &mut sums);
        for tap in current {
            let target = &mut accumulator[tap.target * stride..][..stride];
            for (value, sum) in target.iter_mut().zip(&sums) {
                *value += sum * tap.weight;
            }
        }
    }

    let mut pixels: Vec<u8> = accumulator
        .iter()
        .map(|value| value.round().clamp(0.0, 255.0) as u8)
        .collect();
    if let Some(icc_profile) = reader.info().icc_profile.as_deref() {
        crate::render::images::convert_icc_rgba8_to_srgb(&mut pixels, icc_profile);
    }
    RgbaImage::from_raw(target_width, target_height, pixels)
}

fn streamable_channels<R: BufRead + Seek>(reader: &png::Reader<R>) -> Option<usize> {
    if reader.info().interlaced {
        return None;
    }
    match reader.output_color_type() {
        (png::ColorType::Rgb, png::BitDepth::Eight) => Some(3),
        (png::ColorType::Rgba, png::BitDepth::Eight) => Some(4),
        _ => None,
    }
}

fn cover_scaled_size(
    width: u32,
    height: u32,
    target_width: u32,
    target_height: u32,
) -> Option<(u32, u32)> {
    if width == 0 || height == 0 {
        return None;
    }
    let scale = (f64::from(target_width) / f64::from(width))
        .max(f64::from(target_height) / f64::from(height));
    if scale > 1.0 {
        return None;
    }
    let scaled = |len: u32| ((f64::from(len) * scale).round() as u32).max(1);
    Some((scaled(width), scaled(height)))
}

fn area_taps(source_len: u32, target_len: u32, scaled_len: u32) -> Vec<Tap> {
    let span = f64::from(source_len) / f64::from(scaled_len);
    let skipped = (scaled_len.saturating_sub(target_len) / 2) as usize;
    (0..target_len as usize)
        .flat_map(|target| {
            let start = (skipped + target) as f64 * span;
            let end = start + span;
            (start.floor() as usize..(end.ceil() as usize).min(source_len as usize)).filter_map(
                move |source| {
                    let overlap = end.min(source as f64 + 1.0) - start.max(source as f64);
                    (overlap > 0.0).then_some(Tap {
                        source,
                        target,
                        weight: (overlap / span) as f32,
                    })
                },
            )
        })
        .collect()
}

fn sum_columns(row: &[u8], channels: usize, columns: &[Tap], sums: &mut [f32]) {
    sums.fill(0.0);
    for tap in columns {
        let pixel = &row[tap.source * channels..][..channels];
        let sum = &mut sums[tap.target * OUTPUT_CHANNELS..][..OUTPUT_CHANNELS];
        for (value, &sample) in sum.iter_mut().zip(pixel) {
            *value += f32::from(sample) * tap.weight;
        }
        if channels < OUTPUT_CHANNELS {
            sum[3] += 255.0 * tap.weight;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ExtendedColorType, ImageEncoder, Rgba};
    use moxcms::ColorProfile;

    const WIDTH: u32 = 200;
    const HEIGHT: u32 = 140;

    fn write_png(
        path: &Path,
        pixels: &[u8],
        size: (u32, u32),
        color: ExtendedColorType,
        icc: bool,
    ) {
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
        if icc {
            encoder
                .set_icc_profile(ColorProfile::new_display_p3().encode().unwrap())
                .unwrap();
        }
        encoder.write_image(pixels, size.0, size.1, color).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn previous_path(path: &Path) -> RgbaImage {
        crate::render::images::open(path)
            .unwrap()
            .resize_to_fill(WIDTH, HEIGHT, image::imageops::FilterType::Triangle)
            .into_rgba8()
    }

    fn channel_differences(actual: &RgbaImage, expected: &RgbaImage) -> (u8, f64) {
        assert_eq!(actual.dimensions(), expected.dimensions());
        let differences: Vec<u8> = actual
            .as_raw()
            .iter()
            .zip(expected.as_raw())
            .map(|(left, right)| left.abs_diff(*right))
            .collect();
        let max = differences.iter().copied().max().unwrap();
        let mean = differences
            .iter()
            .map(|value| f64::from(*value))
            .sum::<f64>()
            / differences.len() as f64;
        (max, mean)
    }

    fn gradient(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            Rgba([
                (x * 255 / width) as u8,
                (y * 255 / height) as u8,
                ((x + y) * 255 / (width + height)) as u8,
                (64 + y * 191 / height) as u8,
            ])
        })
    }

    #[test]
    fn matches_the_previous_path_on_gradients() {
        let directory = tempfile::tempdir().unwrap();
        for (index, (width, height, icc)) in [
            (1200, 800, false),
            (1200, 800, true),
            (701, 1403, true),
            (3440, 1440, false),
            (200, 140, true),
        ]
        .into_iter()
        .enumerate()
        {
            let path = directory.path().join(format!("gradient-{index}.png"));
            let source = gradient(width, height);
            write_png(
                &path,
                source.as_raw(),
                (width, height),
                ExtendedColorType::Rgba8,
                icc,
            );
            let streamed = decode_cover_rgba(&path, WIDTH, HEIGHT).unwrap();
            let (max, mean) = channel_differences(&streamed, &previous_path(&path));
            assert!(
                max <= 8 && mean <= 0.5,
                "{width}x{height} icc={icc}: max {max}, mean {mean}"
            );
        }
    }

    #[test]
    fn matches_the_previous_path_on_opaque_rgb_patterns() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("pattern.png");
        let source = DynamicImage::ImageRgba8(RgbaImage::from_fn(1920, 1080, |x, y| {
            let block = (x / 96 + y / 96) % 2 == 0;
            let shade = if block { 230 } else { 20 };
            Rgba([shade, (y * 255 / 1080) as u8, 255 - shade, 255])
        }))
        .into_rgb8();
        write_png(
            &path,
            source.as_raw(),
            (1920, 1080),
            ExtendedColorType::Rgb8,
            false,
        );
        let streamed = decode_cover_rgba(&path, WIDTH, HEIGHT).unwrap();
        let previous = previous_path(&path);
        let (max, mean) = channel_differences(&streamed, &previous);
        assert!(max <= 64 && mean <= 2.0, "max {max}, mean {mean}");
        assert!(streamed.pixels().all(|pixel| pixel[3] == 255));
        assert_eq!(streamed.get_pixel(100, 70), previous.get_pixel(100, 70));
    }

    #[test]
    fn crops_the_centre_for_non_matching_aspect_ratios() {
        let directory = tempfile::tempdir().unwrap();
        for (index, (width, height)) in [(3440, 1440), (1080, 1920)].into_iter().enumerate() {
            let path = directory.path().join(format!("aspect-{index}.png"));
            let source = RgbaImage::from_fn(width, height, |x, y| {
                let edge = x < width / 8 || x >= width - width / 8;
                let edge = edge || y < height / 8 || y >= height - height / 8;
                Rgba(if edge {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                })
            });
            write_png(
                &path,
                source.as_raw(),
                (width, height),
                ExtendedColorType::Rgba8,
                false,
            );
            let streamed = decode_cover_rgba(&path, WIDTH, HEIGHT).unwrap();
            assert_eq!(streamed.dimensions(), (WIDTH, HEIGHT));
            let (_, mean) = channel_differences(&streamed, &previous_path(&path));
            assert!(mean <= 1.0, "{width}x{height}: mean {mean}");
        }
    }

    #[test]
    fn falls_back_for_upscaled_sixteen_bit_and_grayscale_sources() {
        let directory = tempfile::tempdir().unwrap();
        let tiny = directory.path().join("tiny.png");
        write_png(
            &tiny,
            gradient(90, 240).as_raw(),
            (90, 240),
            ExtendedColorType::Rgba8,
            false,
        );
        let wide = directory.path().join("wide.png");
        write_png(
            &wide,
            gradient(1000, 100).as_raw(),
            (1000, 100),
            ExtendedColorType::Rgba8,
            false,
        );
        let sixteen = directory.path().join("sixteen.png");
        let samples: Vec<u8> = (0..400 * 300 * 4 * 2).map(|index| index as u8).collect();
        write_png(
            &sixteen,
            &samples,
            (400, 300),
            ExtendedColorType::Rgba16,
            false,
        );
        let gray = directory.path().join("gray.png");
        let samples: Vec<u8> = (0..400 * 300).map(|index| index as u8).collect();
        write_png(&gray, &samples, (400, 300), ExtendedColorType::L8, false);
        for path in [tiny, wide, sixteen, gray] {
            assert!(
                decode_cover_rgba(&path, WIDTH, HEIGHT).is_none(),
                "{path:?}"
            );
        }
        assert!(decode_cover_rgba(Path::new("/nonexistent.png"), WIDTH, HEIGHT).is_none());
    }

    #[test]
    fn spreads_every_source_column_across_the_cover_crop() {
        let taps = area_taps(12, 4, 6);
        assert_eq!(
            taps.iter().map(|tap| tap.source).collect::<Vec<_>>(),
            (2..10).collect::<Vec<_>>()
        );
        assert!(taps.iter().all(|tap| tap.weight == 0.5));
        let fractional = area_taps(5, 2, 2);
        assert_eq!(fractional.len(), 6);
        for target in 0..2 {
            let weight: f32 = fractional
                .iter()
                .filter(|tap| tap.target == target)
                .map(|tap| tap.weight)
                .sum();
            assert_eq!(weight, 1.0);
        }
        assert_eq!(cover_scaled_size(3440, 1440, 200, 140), Some((334, 140)));
        assert_eq!(cover_scaled_size(90, 240, 200, 140), None);
    }
}
