use std::io::{BufRead, Cursor, Seek};
use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use image::{ColorType, DynamicImage, ImageDecoder, ImageReader, ImageResult, Limits, RgbaImage};
use moxcms::{ColorProfile, DataColorSpace, Layout, Transform8BitExecutor, TransformExecutor};

const CONVERSION_CHUNK_BYTES: usize = 1 << 20;
const STANDARD_PIXELS_PER_METRE: u32 = 3780;
const PNG_END: [u8; 12] = [0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82];

pub fn open(path: impl AsRef<Path>) -> ImageResult<DynamicImage> {
    decode_reader(ImageReader::open(path)?.with_guessed_format()?, false)
}

pub fn open_rgba8(path: impl AsRef<Path>) -> ImageResult<RgbaImage> {
    decode_reader(ImageReader::open(path)?.with_guessed_format()?, true)
        .map(DynamicImage::into_rgba8)
}

pub fn decode(bytes: &[u8]) -> ImageResult<DynamicImage> {
    decode_reader(
        ImageReader::new(Cursor::new(bytes)).with_guessed_format()?,
        false,
    )
}

pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

pub fn load_source(source: &str) -> Option<DynamicImage> {
    if let Some((_, encoded)) = source.split_once("base64,") {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .ok()?;
        decode(&bytes).ok()
    } else {
        open(source).ok()
    }
}

pub fn is_plain_srgb_png(bytes: &[u8]) -> bool {
    if !bytes.ends_with(&PNG_END) {
        return false;
    }
    let Ok(reader) = png::Decoder::new(Cursor::new(bytes)).read_info() else {
        return false;
    };
    let info = reader.info();
    info.color_type == png::ColorType::Rgba
        && info.bit_depth == png::BitDepth::Eight
        && !info.interlaced
        && info.srgb.is_some()
        && info.pixel_dims.is_none_or(is_standard_density)
        && info.icc_profile.is_none()
        && info.coding_independent_code_points.is_none()
        && info.animation_control.is_none()
        && info.exif_metadata.is_none()
        && info.uncompressed_latin1_text.is_empty()
        && info.compressed_latin1_text.is_empty()
        && info.utf8_text.is_empty()
}

fn is_standard_density(dimensions: png::PixelDimensions) -> bool {
    dimensions.unit == png::Unit::Meter
        && dimensions.xppu.abs_diff(STANDARD_PIXELS_PER_METRE) <= 1
        && dimensions.yppu.abs_diff(STANDARD_PIXELS_PER_METRE) <= 1
}

pub fn encode_srgb_png(image: &RgbaImage) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut writer = srgb_png_writer(&mut bytes, image.width(), image.height())?;
    writer.write_image_data(image.as_raw())?;
    writer.finish()?;
    Ok(bytes)
}

pub(crate) fn encode_bgra_srgb_png(
    width: u32,
    height: u32,
    bgra: &[u8],
) -> anyhow::Result<Vec<u8>> {
    use std::io::Write;

    let mut bytes = Vec::new();
    let mut writer = srgb_png_writer(&mut bytes, width, height)?;
    let mut rgba = vec![0; width as usize * 4];
    let mut stream = writer.stream_writer()?;
    for row in bgra.chunks_exact(rgba.len()) {
        for (source, target) in row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rgba.as_chunks_mut::<4>().0)
        {
            let [blue, green, red, alpha] = *source;
            *target = [red, green, blue, alpha];
        }
        stream.write_all(&rgba)?;
    }
    stream.finish()?;
    writer.finish()?;
    Ok(bytes)
}

fn srgb_png_writer<W: std::io::Write>(
    output: W,
    width: u32,
    height: u32,
) -> Result<png::Writer<W>, png::EncodingError> {
    let mut encoder = png::Encoder::new(output, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.set_filter(png::Filter::Adaptive);
    encoder.set_source_srgb(png::SrgbRenderingIntent::RelativeColorimetric);
    encoder.write_header()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageOutputFormat {
    Png,
    Jpeg,
    Webp,
}

impl ImageOutputFormat {
    pub fn from_config(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "jpeg" | "jpg" => Self::Jpeg,
            "webp" => Self::Webp,
            _ => Self::Png,
        }
    }

    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension.trim().to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "webp" => Some(Self::Webp),
            _ => None,
        }
    }

    pub fn from_path(path: &Path) -> Self {
        path.extension()
            .and_then(|extension| extension.to_str())
            .and_then(Self::from_extension)
            .unwrap_or(Self::Png)
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }

    pub const fn filter_label(self) -> &'static str {
        match self {
            Self::Png => "PNG Image",
            Self::Jpeg => "JPEG Image",
            Self::Webp => "WebP Image",
        }
    }

    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }

    pub fn encode(self, image: &RgbaImage) -> anyhow::Result<Vec<u8>> {
        match self {
            Self::Png => encode_srgb_png(image),
            Self::Jpeg => Ok(encode_jpeg(image, 92)?),
            Self::Webp => encode_webp(image),
        }
    }

    pub fn save(self, image: &RgbaImage, path: &Path) -> anyhow::Result<()> {
        let bytes = self.encode(image)?;
        std::fs::write(path, bytes)?;
        Ok(())
    }
}

pub fn encode_webp(image: &RgbaImage) -> anyhow::Result<Vec<u8>> {
    use image::ImageEncoder as _;

    let mut bytes = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut bytes).write_image(
        image.as_raw(),
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(bytes)
}

pub(crate) fn encode_jpeg(image: &RgbaImage, quality: u8) -> ImageResult<Vec<u8>> {
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality)
        .encode_image(&RgbView(image))?;
    Ok(bytes)
}

struct RgbView<'a>(&'a RgbaImage);

impl image::GenericImageView for RgbView<'_> {
    type Pixel = image::Rgb<u8>;

    fn dimensions(&self) -> (u32, u32) {
        self.0.dimensions()
    }

    fn get_pixel(&self, x: u32, y: u32) -> Self::Pixel {
        let [red, green, blue, _] = self.0.get_pixel(x, y).0;
        image::Rgb([red, green, blue])
    }
}

fn decode_reader(
    reader: ImageReader<impl BufRead + Seek>,
    rgba8: bool,
) -> ImageResult<DynamicImage> {
    let png = reader.format() == Some(image::ImageFormat::Png);
    let mut decoder = reader.into_decoder()?;
    let mut limits = Limits::default();
    let decoded_bytes = decoder.total_bytes();
    limits.reserve(decoded_bytes)?;
    let expand_rgb = rgba8
        && png
        && decoder.color_type() == ColorType::Rgb8
        && limits.reserve(decoded_bytes / 3).is_ok();
    decoder.set_limits(limits)?;
    let profile = decoder
        .icc_profile()
        .ok()
        .flatten()
        .and_then(|bytes| rgb_profile(&bytes));
    let decoded = if expand_rgb {
        let (width, height) = decoder.dimensions();
        let count = decoded_bytes as usize / 3;
        let mut pixels = vec![0; count * 4];
        decoder.read_image(&mut pixels[..count * 3])?;
        for index in (0..count).rev() {
            let src = index * 3;
            let dst = index * 4;
            let rgba = [pixels[src], pixels[src + 1], pixels[src + 2], 255];
            pixels[dst..dst + 4].copy_from_slice(&rgba);
        }
        DynamicImage::ImageRgba8(RgbaImage::from_raw(width, height, pixels).unwrap())
    } else {
        DynamicImage::from_decoder(decoder)?
    };
    Ok(match profile {
        Some(profile) if decoded.color().has_color() => convert_rgb_profile(decoded, &profile),
        _ => decoded,
    })
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
pub fn convert_icc_rgba8_to_srgb(pixels: &mut [u8], icc_profile: &[u8]) {
    let Some(transform) =
        rgb_profile(icc_profile).and_then(|profile| srgb_transform_8bit(&profile))
    else {
        return;
    };
    convert_channels(pixels, transform.as_ref());
}

fn rgb_profile(bytes: &[u8]) -> Option<ColorProfile> {
    ColorProfile::new_from_slice(bytes)
        .ok()
        .filter(|profile| profile.color_space == DataColorSpace::Rgb)
}

fn srgb_transform_8bit(profile: &ColorProfile) -> Option<Arc<Transform8BitExecutor>> {
    profile
        .create_transform_8bit(
            Layout::Rgba,
            &ColorProfile::new_srgb(),
            Layout::Rgba,
            Default::default(),
        )
        .ok()
}

fn convert_rgb_profile(decoded: DynamicImage, profile: &ColorProfile) -> DynamicImage {
    if matches!(decoded.color(), ColorType::Rgb16 | ColorType::Rgba16) {
        let Ok(transform) = profile.create_transform_16bit(
            Layout::Rgba,
            &ColorProfile::new_srgb(),
            Layout::Rgba,
            Default::default(),
        ) else {
            return decoded;
        };
        let mut rgba = decoded.into_rgba16();
        convert_channels(&mut rgba, transform.as_ref());
        return DynamicImage::ImageRgba16(rgba);
    }

    let Some(transform) = srgb_transform_8bit(profile) else {
        return decoded;
    };
    let mut rgba = decoded.into_rgba8();
    convert_channels(&mut rgba, transform.as_ref());
    DynamicImage::ImageRgba8(rgba)
}

fn convert_channels<T: Copy + Default>(pixels: &mut [T], transform: &dyn TransformExecutor<T>) {
    let chunk_len = CONVERSION_CHUNK_BYTES / size_of::<T>() / 4 * 4;
    let mut scratch = vec![T::default(); chunk_len.min(pixels.len())];
    for chunk in pixels.chunks_mut(chunk_len) {
        let source = &mut scratch[..chunk.len()];
        source.copy_from_slice(chunk);
        if transform.transform(source, chunk).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ExtendedColorType, ImageEncoder};

    fn tagged_pixel(profile: Option<ColorProfile>, pixel: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
        if let Some(profile) = profile {
            encoder.set_icc_profile(profile.encode().unwrap()).unwrap();
        }
        encoder
            .write_image(&pixel, 1, 1, ExtendedColorType::Rgba8)
            .unwrap();
        bytes
    }

    #[test]
    fn only_complete_untransformed_srgb_pngs_are_plain() {
        let image = RgbaImage::from_fn(9, 5, |x, y| {
            image::Rgba([(x * 20) as u8, (y * 40) as u8, 90, 255 - x as u8])
        });
        let plain = encode_srgb_png(&image).unwrap();
        assert!(is_plain_srgb_png(&plain));
        assert_eq!(decode(&plain).unwrap().into_rgba8(), image);
        assert!(!is_plain_srgb_png(&plain[..plain.len() - 1]));
        assert!(!is_plain_srgb_png(b"not a png"));

        let encode = |configure: &dyn Fn(&mut png::Encoder<&mut Vec<u8>>), samples: usize| {
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, 9, 5);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_source_srgb(png::SrgbRenderingIntent::RelativeColorimetric);
            configure(&mut encoder);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&vec![7; 45 * samples]).unwrap();
            writer.finish().unwrap();
            bytes
        };
        assert!(is_plain_srgb_png(&encode(&|_| {}, 4)));
        assert!(!is_plain_srgb_png(&encode(
            &|encoder| encoder.set_color(png::ColorType::Rgb),
            3
        )));
        assert!(!is_plain_srgb_png(&encode(
            &|encoder| encoder.set_depth(png::BitDepth::Sixteen),
            8
        )));
        assert!(!is_plain_srgb_png(&encode(
            &|encoder| {
                encoder
                    .add_text_chunk("Author".into(), "someone".into())
                    .unwrap()
            },
            4
        )));

        let density = |pixels_per_metre| {
            encode(
                &|encoder| {
                    encoder.set_pixel_dims(Some(png::PixelDimensions {
                        xppu: pixels_per_metre,
                        yppu: pixels_per_metre,
                        unit: png::Unit::Meter,
                    }))
                },
                4,
            )
        };
        assert!(is_plain_srgb_png(&density(3779)));
        assert!(!is_plain_srgb_png(&density(5669)));

        let mut untagged = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut untagged), image::ImageFormat::Png)
            .unwrap();
        assert!(!is_plain_srgb_png(&untagged));
    }

    #[test]
    fn converts_display_p3_pixels_to_srgb_and_keeps_straight_alpha() {
        let bytes = tagged_pixel(Some(ColorProfile::new_display_p3()), [100, 204, 101, 128]);
        let pixel = decode(&bytes).unwrap().into_rgba8().get_pixel(0, 0).0;
        for (actual, expected) in pixel[..3].iter().zip([39, 207, 86]) {
            assert!(actual.abs_diff(expected) <= 2, "{pixel:?}");
        }
        assert_eq!(pixel[3], 128);
    }

    #[test]
    fn keeps_untagged_and_srgb_pixel_values() {
        let pixel = [35, 108, 207, 127];
        for profile in [None, Some(ColorProfile::new_srgb())] {
            let bytes = tagged_pixel(profile, pixel);
            assert_eq!(
                decode(&bytes).unwrap().into_rgba8().get_pixel(0, 0).0,
                pixel
            );
        }
    }

    #[test]
    fn expands_rgb_to_rgba_without_changing_screenshot_pixels() {
        let pixels = [35, 108, 207, 10, 81, 190, 100, 204, 101, 199, 72, 3];
        for profile in [None, Some(ColorProfile::new_display_p3())] {
            let mut bytes = Vec::new();
            let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
            if let Some(profile) = profile {
                encoder.set_icc_profile(profile.encode().unwrap()).unwrap();
            }
            encoder
                .write_image(&pixels, 2, 2, ExtendedColorType::Rgb8)
                .unwrap();
            let reader = ImageReader::new(Cursor::new(&bytes))
                .with_guessed_format()
                .unwrap();
            let expanded = decode_reader(reader, true).unwrap();
            assert!(expanded.as_rgba8().is_some());
            assert_eq!(expanded.into_rgba8(), decode(&bytes).unwrap().into_rgba8());
        }
    }

    #[test]
    fn reads_dimensions_from_the_header_only() {
        let image = RgbaImage::from_pixel(37, 19, image::Rgba([1, 2, 3, 255]));
        let bytes = encode_srgb_png(&image).unwrap();
        assert_eq!(dimensions(&bytes), Some((37, 19)));
        assert_eq!(dimensions(&bytes[..64]), Some((37, 19)));
        assert_eq!(dimensions(b"not an image"), None);
    }

    #[test]
    fn writes_the_srgb_profile_with_the_original_alpha_and_pixels() {
        let pixel = [39, 207, 86, 128];
        let image = RgbaImage::from_pixel(1, 1, image::Rgba(pixel));
        let bytes = encode_srgb_png(&image).unwrap();
        let decoder = png::Decoder::new(Cursor::new(&bytes)).read_info().unwrap();
        assert_eq!(
            decoder.info().srgb,
            Some(png::SrgbRenderingIntent::RelativeColorimetric)
        );
        assert_eq!(bytes, encode_srgb_png(&image).unwrap());
        assert_eq!(decode(&bytes).unwrap().into_rgba8(), image);
    }

    fn whole_buffer_conversion<T: Copy + Default>(
        source: &[T],
        transform: &dyn TransformExecutor<T>,
    ) -> Vec<T> {
        let mut converted = vec![T::default(); source.len()];
        transform.transform(source, &mut converted).unwrap();
        converted
    }

    #[test]
    fn chunked_conversion_matches_whole_buffer_conversion_for_odd_sizes() {
        let p3 = ColorProfile::new_display_p3();
        let srgb = ColorProfile::new_srgb();
        let eight = p3
            .create_transform_8bit(Layout::Rgba, &srgb, Layout::Rgba, Default::default())
            .unwrap();
        let sixteen = p3
            .create_transform_16bit(Layout::Rgba, &srgb, Layout::Rgba, Default::default())
            .unwrap();
        for (width, height) in [(613usize, 457usize), (1, 3), (1031, 1)] {
            let len = width * height * 4;
            let source8: Vec<u8> = (0..len).map(|index| (index * 37 % 251) as u8).collect();
            let mut chunked8 = source8.clone();
            convert_channels(&mut chunked8, eight.as_ref());
            assert_eq!(chunked8, whole_buffer_conversion(&source8, eight.as_ref()));

            let source16: Vec<u16> = (0..len)
                .map(|index| (index * 4099 % 65_521) as u16)
                .collect();
            let mut chunked16 = source16.clone();
            convert_channels(&mut chunked16, sixteen.as_ref());
            assert_eq!(
                chunked16,
                whole_buffer_conversion(&source16, sixteen.as_ref())
            );
        }
    }

    #[test]
    fn converts_icc_tagged_rgba8_pixels_like_the_decoder() {
        let pixel = [100, 204, 101, 128];
        let bytes = tagged_pixel(Some(ColorProfile::new_display_p3()), pixel);
        let mut pixels = pixel;
        convert_icc_rgba8_to_srgb(
            &mut pixels,
            &ColorProfile::new_display_p3().encode().unwrap(),
        );
        assert_eq!(
            pixels,
            decode(&bytes).unwrap().into_rgba8().get_pixel(0, 0).0
        );

        let mut untouched = pixel;
        convert_icc_rgba8_to_srgb(&mut untouched, b"not a profile");
        assert_eq!(untouched, pixel);
    }

    #[test]
    fn keeps_sixteen_bit_precision_and_alpha() {
        let pixel: [u16; 4] = [25_700, 52_428, 25_957, 32_769];
        let bytes: Vec<u8> = pixel.into_iter().flat_map(u16::to_ne_bytes).collect();
        let mut png = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut png);
        encoder
            .set_icc_profile(ColorProfile::new_display_p3().encode().unwrap())
            .unwrap();
        encoder
            .write_image(&bytes, 1, 1, ExtendedColorType::Rgba16)
            .unwrap();
        let DynamicImage::ImageRgba16(converted) = decode(&png).unwrap() else {
            panic!("The converted image must still hold 16-bit samples");
        };
        let converted = converted.get_pixel(0, 0).0;
        assert!(converted[0] < pixel[0]);
        assert_eq!(converted[3], pixel[3]);
    }

    #[test]
    fn image_output_format_maps_config_extensions_and_round_trips() {
        assert_eq!(
            ImageOutputFormat::from_config("png"),
            ImageOutputFormat::Png
        );
        assert_eq!(
            ImageOutputFormat::from_config("JPEG"),
            ImageOutputFormat::Jpeg
        );
        assert_eq!(
            ImageOutputFormat::from_config("jpg"),
            ImageOutputFormat::Jpeg
        );
        assert_eq!(
            ImageOutputFormat::from_config("WebP"),
            ImageOutputFormat::Webp
        );
        assert_eq!(
            ImageOutputFormat::from_config("unknown"),
            ImageOutputFormat::Png
        );

        assert_eq!(ImageOutputFormat::Png.extension(), "png");
        assert_eq!(ImageOutputFormat::Jpeg.extension(), "jpg");
        assert_eq!(ImageOutputFormat::Webp.extension(), "webp");

        assert_eq!(ImageOutputFormat::Png.mime_type(), "image/png");
        assert_eq!(ImageOutputFormat::Jpeg.mime_type(), "image/jpeg");
        assert_eq!(ImageOutputFormat::Webp.mime_type(), "image/webp");

        assert_eq!(
            ImageOutputFormat::from_path(Path::new("shot.webp")),
            ImageOutputFormat::Webp
        );
        assert_eq!(
            ImageOutputFormat::from_path(Path::new("shot.jpeg")),
            ImageOutputFormat::Jpeg
        );
        assert_eq!(
            ImageOutputFormat::from_path(Path::new("shot")),
            ImageOutputFormat::Png
        );

        let image = RgbaImage::from_fn(4, 3, |x, y| {
            image::Rgba([(x * 50) as u8, (y * 70) as u8, 160, 255])
        });
        for format in [
            ImageOutputFormat::Png,
            ImageOutputFormat::Jpeg,
            ImageOutputFormat::Webp,
        ] {
            let encoded = format.encode(&image).unwrap();
            let decoded = decode(&encoded).unwrap().into_rgba8();
            assert_eq!(decoded.dimensions(), image.dimensions());
            if format != ImageOutputFormat::Jpeg {
                assert_eq!(decoded, image);
            }
        }

        let translucent = RgbaImage::from_pixel(2, 2, image::Rgba([40, 120, 200, 128]));
        let webp = ImageOutputFormat::Webp.encode(&translucent).unwrap();
        assert_eq!(decode(&webp).unwrap().into_rgba8(), translucent);
    }
}
