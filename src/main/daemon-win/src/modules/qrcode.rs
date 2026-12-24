use crate::com::retain_process_mta;
use crate::protocol::Request;
use crate::router::{Module, Reply, method_not_found};
use poratake_daemon_common::contract::{QRCODE_MODULE, QrCodeMethod};
use poratake_daemon_common::qrcode::{
    QrDetectionGate, detect_payload_from_greyscale, image_buffer_size as qr_image_buffer_size,
    request_path, spawn_detection,
};
use std::ptr::null;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat8bppGray, IWICImagingFactory, IWICPalette,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::core::PCWSTR;

pub struct QrCodeModule {
    gate: QrDetectionGate,
}

impl QrCodeModule {
    pub fn new() -> Self {
        Self {
            gate: QrDetectionGate::default(),
        }
    }
}

impl Module for QrCodeModule {
    fn name(&self) -> &'static str {
        QRCODE_MODULE
    }

    fn handle(&mut self, request: &Request) -> Reply {
        match QrCodeMethod::parse(&request.method) {
            Some(QrCodeMethod::Detect) => self.detect(request),
            None => method_not_found(&request.method),
        }
    }
}

impl QrCodeModule {
    fn detect(&self, request: &Request) -> Reply {
        let image_path = match request_path(request) {
            Ok(path) => path,
            Err(error) => return Reply::Now(Err(error)),
        };
        spawn_detection(&self.gate, request.id.clone(), image_path, detect_qr_code)
    }
}

fn detect_qr_code(image_path: &std::path::Path) -> Result<String, String> {
    let (pixels, width, height) = load_greyscale(image_path)?;
    Ok(detect_payload_from_greyscale(&pixels, width, height))
}

fn load_greyscale(image_path: &std::path::Path) -> Result<(Vec<u8>, usize, usize), String> {
    let _apartment = QrApartment::initialize()?;

    load_greyscale_inner(image_path)
}

struct QrApartment;

impl QrApartment {
    fn initialize() -> Result<Self, String> {
        retain_process_mta()
            .map_err(|error| format!("Failed to retain the process COM apartment: {error}"))?;
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|error| format!("Failed to initialize COM: {error}"))?;
        Ok(Self)
    }
}

impl Drop for QrApartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

fn load_greyscale_inner(image_path: &std::path::Path) -> Result<(Vec<u8>, usize, usize), String> {
    let factory: IWICImagingFactory = unsafe {
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
            .map_err(|_| "Failed to create WIC factory".to_string())?
    };

    let wide_path: Vec<u16> = image_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let decoder = unsafe {
        factory
            .CreateDecoderFromFilename(
                PCWSTR(wide_path.as_ptr()),
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnLoad,
            )
            .map_err(|_| "Failed to decode image data".to_string())?
    };

    let frame = unsafe {
        decoder
            .GetFrame(0)
            .map_err(|_| "Failed to decode image data".to_string())?
    };

    let mut width = 0u32;
    let mut height = 0u32;
    unsafe {
        frame
            .GetSize(&mut width, &mut height)
            .map_err(|_| "Failed to decode image data".to_string())?;
    }

    if width == 0 || height == 0 {
        return Err("Failed to decode image data".to_string());
    }

    let stride = width;
    let buffer_size = qr_image_buffer_size(width, height)?;

    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(buffer_size)
        .map_err(|_| "Failed to decode image data".to_string())?;
    pixels.resize(buffer_size, 0);

    let converter = unsafe {
        factory
            .CreateFormatConverter()
            .map_err(|_| "Failed to decode image data".to_string())?
    };

    unsafe {
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat8bppGray,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|_| "Failed to decode image data".to_string())?;
        converter
            .CopyPixels(null(), stride, &mut pixels)
            .map_err(|_| "Failed to decode image data".to_string())?;
    }

    Ok((pixels, width as usize, height as usize))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    fn fixture_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(name)
    }

    #[test]
    fn detects_payload_from_known_greyscale_qr() {
        let pixels = std::fs::read(fixture_path("qr-hello.gray")).expect("fixture grayscale");
        let payload = detect_payload_from_greyscale(&pixels, 264, 264);
        assert_eq!(payload, "https://example.com/qr-test");
    }

    #[test]
    fn detects_photographed_qr_with_surrounding_controls() {
        let payload =
            detect_qr_code(&fixture_path("qr-window.png")).expect("decode window capture");
        assert_eq!(
            payload,
            r"MEBKM:URL:http\://en.wikipedia.org/wiki/Main_Page;;"
        );
    }

    #[test]
    fn detects_photographed_qr_with_uneven_lighting() {
        let payload = detect_qr_code(&fixture_path("qr-uneven-light.png"))
            .expect("decode photographed QR code");
        assert_eq!(payload, "http://google.com/gwt/n?u=bluenile.com");
    }

    #[test]
    fn detects_low_contrast_photographed_qr() {
        let (pixels, width, height) = load_greyscale(&fixture_path("qr-region-original.png"))
            .expect("load photographed QR code");
        for divisor in [5, 10, 20] {
            for offset in [0, 72, 180] {
                let faded: Vec<_> = pixels
                    .iter()
                    .map(|pixel| offset + pixel / divisor)
                    .collect();
                assert_eq!(
                    detect_payload_from_greyscale(&faded, width, height),
                    "Sean Owen\r\nsrowen@google.com\r\n917-364-2918\r\nhttp://awesome-thoughts.com",
                    "divisor {divisor}, offset {offset}"
                );
            }
        }
        for (name, expected) in [
            (
                "qr-region-histogram.png",
                "http://google.com/gwt/n?u=bluenile.com",
            ),
            (
                "qr-region-framed.png",
                "Sean Owen\r\nsrowen@google.com\r\n917-364-2918\r\nhttp://awesome-thoughts.com",
            ),
            (
                "qr-region-medium.png",
                "Sean Owen\r\nsrowen@google.com\r\n917-364-2918\r\nhttp://awesome-thoughts.com",
            ),
        ] {
            let (pixels, width, height) =
                load_greyscale(&fixture_path(name)).expect("load photographed QR code");
            let faded: Vec<_> = pixels.iter().map(|pixel| 72 + pixel / 10).collect();
            assert_eq!(
                detect_payload_from_greyscale(&faded, width, height),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn detects_rotated_photographed_qr() {
        let (mut pixels, mut width, mut height) =
            load_greyscale(&fixture_path("qr-region-original.png"))
                .expect("load photographed QR code");
        for turn in 1..=3 {
            let mut rotated = vec![0; pixels.len()];
            for y in 0..height {
                for x in 0..width {
                    rotated[x * height + height - y - 1] = pixels[y * width + x];
                }
            }
            pixels = rotated;
            std::mem::swap(&mut width, &mut height);
            assert_eq!(
                detect_payload_from_greyscale(&pixels, width, height),
                "Sean Owen\r\nsrowen@google.com\r\n917-364-2918\r\nhttp://awesome-thoughts.com",
                "quarter turn {turn}"
            );
        }
    }

    #[test]
    fn detects_photographed_qr_after_arbitrary_rotation_and_perspective() {
        let (pixels, width, height) = load_greyscale(&fixture_path("qr-region-original.png"))
            .expect("load photographed QR code");
        let expected =
            "Sean Owen\r\nsrowen@google.com\r\n917-364-2918\r\nhttp://awesome-thoughts.com";

        for degrees in [10.0, 25.0, 45.0] {
            let (rotated, rotated_width, rotated_height) =
                rotate_greyscale(&pixels, width, height, degrees);
            assert_eq!(
                detect_payload_from_greyscale(&rotated, rotated_width, rotated_height),
                expected,
                "rotation {degrees} degrees"
            );
        }

        let (perspective, perspective_width, perspective_height) =
            perspective_greyscale(&pixels, width, height);
        assert_eq!(
            detect_payload_from_greyscale(&perspective, perspective_width, perspective_height),
            expected
        );

        let (rotated, rotated_width, rotated_height) =
            rotate_greyscale(&pixels, width, height, 15.0);
        let (combined, combined_width, combined_height) =
            perspective_greyscale(&rotated, rotated_width, rotated_height);
        assert_eq!(
            detect_payload_from_greyscale(&combined, combined_width, combined_height),
            expected,
            "15-degree rotation with perspective"
        );
    }

    #[test]
    fn detects_valid_qr_beside_another_candidate() {
        let clean = std::fs::read(fixture_path("qr-hello.gray")).expect("fixture grayscale");
        let (photo, photo_width, photo_height) =
            load_greyscale(&fixture_path("qr-region-original.png"))
                .expect("load photographed QR code");
        let width = 264 + 60 + photo_width + 40;
        let height = photo_height.max(264) + 80;
        for damaged in [false, true] {
            let mut screen = vec![255; width * height];
            for y in 0..264 {
                let target = (y + 20) * width + 20;
                screen[target..target + 264].copy_from_slice(&clean[y * 264..(y + 1) * 264]);
            }
            if damaged {
                for y in 90..175 {
                    let target = (y + 20) * width + 20;
                    screen[target + 90..target + 175].fill(255);
                }
            }
            for y in 0..photo_height {
                let target = (y + 20) * width + 264 + 60;
                screen[target..target + photo_width]
                    .copy_from_slice(&photo[y * photo_width..(y + 1) * photo_width]);
            }
            let payload = detect_payload_from_greyscale(&screen, width, height);
            let photo_payload =
                "Sean Owen\r\nsrowen@google.com\r\n917-364-2918\r\nhttp://awesome-thoughts.com";
            if damaged {
                assert_eq!(payload, photo_payload);
            } else {
                assert!(payload == photo_payload || payload == "https://example.com/qr-test");
            }
        }
    }

    #[test]
    fn detects_qr_when_the_finder_ring_blends_into_the_background() {
        let payload = detect_qr_code(&fixture_path("qr-small-block.png"))
            .expect("decode photographed QR code");
        assert_eq!(
            payload,
            r"MEBKM:URL:http\://en.wikipedia.org/wiki/Main_Page;;"
        );
    }

    #[test]
    fn detects_framed_qr_with_uneven_lighting() {
        let payload = detect_qr_code(&fixture_path("qr-large-block.png"))
            .expect("decode photographed QR code");
        assert_eq!(payload, "http://google.com/gwt/n?u=bluenile.com");
    }

    #[test]
    fn detects_photographed_qr_against_distracting_surroundings() {
        for (name, expected) in [
            (
                "qr-region-histogram.png",
                "http://google.com/gwt/n?u=bluenile.com",
            ),
            (
                "qr-region-original.png",
                "Sean Owen\r\nsrowen@google.com\r\n917-364-2918\r\nhttp://awesome-thoughts.com",
            ),
            (
                "qr-region-framed.png",
                "Sean Owen\r\nsrowen@google.com\r\n917-364-2918\r\nhttp://awesome-thoughts.com",
            ),
            (
                "qr-region-coarse.png",
                "Sean Owen\r\nsrowen@google.com\r\n917-364-2918\r\nhttp://awesome-thoughts.com",
            ),
            (
                "qr-region-medium.png",
                "Sean Owen\r\nsrowen@google.com\r\n917-364-2918\r\nhttp://awesome-thoughts.com",
            ),
        ] {
            let payload = detect_qr_code(&fixture_path(name)).expect("decode photographed QR code");
            assert_eq!(payload, expected, "{name}");
        }
    }

    #[test]
    fn detects_photographed_qr_inside_a_4k_capture() {
        let (source, width, height) = load_greyscale(&fixture_path("qr-region-original.png"))
            .expect("load photographed QR code");
        let (screen_width, screen_height) = (3840, 2160);
        for (x, y, background) in [
            (300, 400, 225),
            (1101, 601, 225),
            (2048, 1024, 255),
            (3199, 1679, 225),
        ] {
            let mut screen = vec![background; screen_width * screen_height];
            for row in 0..height {
                let target = (row + y) * screen_width + x;
                screen[target..target + width]
                    .copy_from_slice(&source[row * width..(row + 1) * width]);
            }
            assert_eq!(
                detect_payload_from_greyscale(&screen, screen_width, screen_height),
                "Sean Owen\r\nsrowen@google.com\r\n917-364-2918\r\nhttp://awesome-thoughts.com",
                "position {x},{y} on {background}"
            );
        }
    }

    fn rotate_greyscale(
        pixels: &[u8],
        width: usize,
        height: usize,
        degrees: f64,
    ) -> (Vec<u8>, usize, usize) {
        let radians = degrees.to_radians();
        let (sin, cos) = radians.sin_cos();
        let rotated_width = (width as f64 * cos.abs() + height as f64 * sin.abs()).ceil() as usize;
        let rotated_height = (height as f64 * cos.abs() + width as f64 * sin.abs()).ceil() as usize;
        let mut rotated = vec![255; rotated_width * rotated_height];
        for y in 0..rotated_height {
            for x in 0..rotated_width {
                let dx = x as f64 + 0.5 - rotated_width as f64 / 2.0;
                let dy = y as f64 + 0.5 - rotated_height as f64 / 2.0;
                let source_x = cos * dx + sin * dy + width as f64 / 2.0 - 0.5;
                let source_y = -sin * dx + cos * dy + height as f64 / 2.0 - 0.5;
                rotated[y * rotated_width + x] =
                    sample_greyscale(pixels, width, height, source_x, source_y);
            }
        }
        (rotated, rotated_width, rotated_height)
    }

    fn perspective_greyscale(
        pixels: &[u8],
        width: usize,
        height: usize,
    ) -> (Vec<u8>, usize, usize) {
        let strength = 0.3;
        let perspective_height = (height as f64 / (1.0 + strength)).round() as usize;
        let mut perspective = vec![255; width * perspective_height];
        for y in 0..perspective_height {
            for x in 0..width {
                let dest_y = y as f64 + 0.5;
                let inverse = 1.0 - strength * dest_y / height as f64;
                let source_y = dest_y / inverse - 0.5;
                let source_x =
                    width as f64 / 2.0 + (x as f64 + 0.5 - width as f64 / 2.0) / inverse - 0.5;
                perspective[y * width + x] =
                    sample_greyscale(pixels, width, height, source_x, source_y);
            }
        }
        (perspective, width, perspective_height)
    }

    fn sample_greyscale(pixels: &[u8], width: usize, height: usize, x: f64, y: f64) -> u8 {
        if x < 0.0 || y < 0.0 || x >= width as f64 - 1.0 || y >= height as f64 - 1.0 {
            return 255;
        }
        let left = x.floor() as usize;
        let top = y.floor() as usize;
        let horizontal = x - left as f64;
        let vertical = y - top as f64;
        let top_left = f64::from(pixels[top * width + left]);
        let top_right = f64::from(pixels[top * width + left + 1]);
        let bottom_left = f64::from(pixels[(top + 1) * width + left]);
        let bottom_right = f64::from(pixels[(top + 1) * width + left + 1]);
        let upper = top_left + (top_right - top_left) * horizontal;
        let lower = bottom_left + (bottom_right - bottom_left) * horizontal;
        (upper + (lower - upper) * vertical).round() as u8
    }

    #[test]
    fn returns_empty_payload_when_no_code_present() {
        let white = vec![255u8; 64 * 64];
        let payload = detect_payload_from_greyscale(&white, 64, 64);
        assert_eq!(payload, "");
    }

    #[test]
    fn returns_empty_payload_for_invalid_dimensions() {
        let pixels = vec![0u8; 4];
        assert_eq!(detect_payload_from_greyscale(&pixels, 0, 0), "");
        assert_eq!(detect_payload_from_greyscale(&pixels, 10, 10), "");
    }

    #[test]
    fn rejects_images_above_the_detection_memory_limit() {
        assert_eq!(qr_image_buffer_size(8192, 8192), Ok(64 * 1024 * 1024));
        assert_eq!(
            qr_image_buffer_size(8193, 8192),
            Err("Image dimensions exceed the QR detection limit")
        );
    }

    #[test]
    fn detect_rejects_missing_image_path() {
        let mut module = QrCodeModule::new();
        let request = Request {
            id: "missing-path".to_string(),
            module: "qrcode".to_string(),
            method: "detect".to_string(),
            params: None,
        };
        let Reply::Now(result) = module.handle(&request) else {
            panic!("missing path should respond immediately");
        };
        let err = result.expect_err("missing path");
        assert_eq!(err.0, "INVALID_PARAMS");
    }

    #[test]
    fn detect_rejects_missing_file() {
        let mut module = QrCodeModule::new();
        let mut params = HashMap::new();
        params.insert(
            "imagePath".to_string(),
            json!("C:\\nonexistent\\poratake-qr-missing.png"),
        );
        let request = Request {
            id: "missing-file".to_string(),
            module: "qrcode".to_string(),
            method: "detect".to_string(),
            params: Some(params),
        };
        let Reply::Now(result) = module.handle(&request) else {
            panic!("missing file should respond immediately");
        };
        let err = result.expect_err("missing file should error");
        assert_eq!(err.0, "FILE_NOT_FOUND");
        assert!(err.1.contains("Image file not found"));
    }

    #[test]
    fn rejects_unknown_methods() {
        let mut module = QrCodeModule::new();
        let request = Request {
            id: "unknown".into(),
            module: QRCODE_MODULE.into(),
            method: "unknown".into(),
            params: None,
        };
        let Reply::Now(result) = module.handle(&request) else {
            panic!("unknown method should respond immediately");
        };
        assert_eq!(result.expect_err("unknown method").0, "METHOD_NOT_FOUND");
    }

    #[test]
    fn detect_returns_empty_payload_for_non_qr_image_bytes() {
        let path =
            std::env::temp_dir().join(format!("poratake-qrcode-blank-{}.png", std::process::id()));
        write_minimal_png(&path, 32, 32, 255);
        let payload = detect_qr_code(&path).expect("decode image");
        assert_eq!(payload, "");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn detect_reports_invalid_image_data() {
        let path = std::env::temp_dir().join(format!(
            "poratake-qrcode-invalid-{}.png",
            std::process::id()
        ));
        std::fs::write(&path, b"invalid image").expect("write invalid image");
        let result = detect_qr_code(&path);
        assert!(result.is_err());
        let _ = std::fs::remove_file(path);
    }

    fn write_minimal_png(path: &Path, width: u32, height: u32, gray: u8) {
        let mut raw = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            raw.extend_from_slice(&[gray, gray, gray, 255]);
        }

        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");

        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        write_chunk(&mut png, b"IHDR", &ihdr);

        let mut idat_raw = Vec::new();
        for row in 0..height {
            idat_raw.push(0);
            let start = (row * width * 4) as usize;
            let end = start + (width * 4) as usize;
            for px in raw[start..end].as_chunks::<4>().0 {
                idat_raw.extend_from_slice(&px[..3]);
            }
        }
        let compressed = deflate_store(&idat_raw);
        write_chunk(&mut png, b"IDAT", &compressed);
        write_chunk(&mut png, b"IEND", &[]);

        std::fs::write(path, png).expect("write png");
    }

    fn write_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(data);
        let mut hasher = crc32();
        hasher.update(chunk_type);
        hasher.update(data);
        out.extend_from_slice(&hasher.finalize().to_be_bytes());
    }

    fn deflate_store(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 16);
        out.push(0x78);
        out.push(0x01);

        let mut offset = 0usize;
        while offset < data.len() {
            let remaining = data.len() - offset;
            let block = remaining.min(65535);
            let is_final = offset + block >= data.len();
            out.push(if is_final { 0x01 } else { 0x00 });
            let len = block as u16;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(&data[offset..offset + block]);
            offset += block;
        }

        let adler = adler32(data);
        out.extend_from_slice(&adler.to_be_bytes());
        out
    }

    fn adler32(data: &[u8]) -> u32 {
        let mut a: u32 = 1;
        let mut b: u32 = 0;
        for byte in data {
            a = (a + *byte as u32) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }

    struct Crc32 {
        value: u32,
    }

    fn crc32() -> Crc32 {
        Crc32 { value: 0xffff_ffff }
    }

    impl Crc32 {
        fn update(&mut self, data: &[u8]) {
            for &byte in data {
                self.value ^= u32::from(byte);
                for _ in 0..8 {
                    let mask = if self.value & 1 != 0 { 0xedb8_8320 } else { 0 };
                    self.value = (self.value >> 1) ^ mask;
                }
            }
        }

        fn finalize(self) -> u32 {
            !self.value
        }
    }
}
