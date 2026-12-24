use std::path::{Path, PathBuf};

use md5::{Digest, Md5};

#[cfg(windows)]
use windows::Win32::Graphics::Imaging::IWICImagingFactory;

use crate::config::store::config_dir;
use crate::history_store::HistoryItemType;

#[cfg(any(target_os = "macos", target_os = "linux", test))]
mod cover;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use cover::decode_cover_rgba;

const THUMBNAIL_WIDTH: u32 = 300;
const THUMBNAIL_QUALITY: u8 = 80;

pub fn thumbnails_dir() -> PathBuf {
    config_dir().join("thumbnails")
}

pub fn thumbnail_path(original: &Path) -> PathBuf {
    let mut hasher = Md5::new();
    hasher.update(original.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    thumbnails_dir().join(format!("{}.jpg", crate::cloud::sigv4::hex(&digest)))
}

pub(crate) fn screenshot_thumbnail_path(original: &Path) -> PathBuf {
    thumbnail_path(original).with_extension("srgb.jpg")
}

pub fn cached(original: &Path) -> Option<PathBuf> {
    let path = thumbnail_path(original);
    path.is_file().then_some(path)
}

pub fn ensure(original: &Path, kind: HistoryItemType) -> Option<PathBuf> {
    if kind == HistoryItemType::Video {
        if let Some(path) = cached(original) {
            return Some(path);
        }
        let target = thumbnail_path(original);
        if generate_video_thumbnail(original, &target) {
            return Some(target);
        }
        return None;
    }
    let target = screenshot_thumbnail_path(original);
    if target.is_file() {
        return Some(target);
    }
    if original.is_file() && generate(original, &target) {
        return Some(target);
    }
    cached(original)
}

#[cfg(target_os = "macos")]
fn generate_native_thumbnail(original: &Path, target: &Path) -> Option<Vec<u8>> {
    use std::ffi::{c_char, c_void, CString};

    const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const CF_NUMBER_SINT32: isize = 3;
    const CF_NUMBER_FLOAT64: isize = 6;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        static kCFBooleanTrue: *const c_void;
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: *const c_void,
            buffer: *const u8,
            buf_len: isize,
            is_directory: u8,
        ) -> *const c_void;
        fn CFNumberCreate(
            allocator: *const c_void,
            the_type: isize,
            value_ptr: *const c_void,
        ) -> *const c_void;
        fn CFDataCreateMutable(allocator: *const c_void, capacity: isize) -> *mut c_void;
        fn CFDataGetLength(the_data: *const c_void) -> isize;
        fn CFDataGetBytePtr(the_data: *const c_void) -> *const u8;
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "ImageIO", kind = "framework")]
    unsafe extern "C" {
        static kCGImageSourceThumbnailMaxPixelSize: *const c_void;
        static kCGImageSourceCreateThumbnailFromImageAlways: *const c_void;
        static kCGImageSourceCreateThumbnailWithTransform: *const c_void;
        static kCGImageDestinationLossyCompressionQuality: *const c_void;
        fn CGImageSourceCreateWithURL(url: *const c_void, options: *const c_void) -> *const c_void;
        fn CGImageSourceCreateThumbnailAtIndex(
            isrc: *const c_void,
            index: usize,
            options: *const c_void,
        ) -> *const c_void;
        fn CGImageDestinationCreateWithData(
            data: *mut c_void,
            type_id: *const c_void,
            count: usize,
            options: *const c_void,
        ) -> *mut c_void;
        fn CGImageDestinationAddImage(
            idst: *mut c_void,
            image: *const c_void,
            properties: *const c_void,
        );
        fn CGImageDestinationFinalize(idst: *mut c_void) -> u8;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGImageRelease(image: *const c_void);
    }

    struct CfRef(*const c_void);
    impl Drop for CfRef {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    let _ = target;
    let raw_path = original.to_str()?;
    let bytes_path = raw_path.as_bytes();
    unsafe {
        let url = CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            bytes_path.as_ptr(),
            bytes_path.len() as isize,
            0,
        );
        if url.is_null() {
            return None;
        }
        let _url = CfRef(url);

        let source = CGImageSourceCreateWithURL(url, std::ptr::null());
        if source.is_null() {
            return None;
        }
        let _source = CfRef(source);

        let max_px = i32::try_from(THUMBNAIL_WIDTH).ok()?;
        let max_px_cf = CFNumberCreate(
            std::ptr::null(),
            CF_NUMBER_SINT32,
            (&max_px as *const i32).cast(),
        );
        if max_px_cf.is_null() {
            return None;
        }
        let _max_px_cf = CfRef(max_px_cf);

        let thumb_keys = [
            kCGImageSourceThumbnailMaxPixelSize,
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceCreateThumbnailWithTransform,
        ];
        let thumb_values = [max_px_cf, kCFBooleanTrue, kCFBooleanTrue];
        let thumb_opts = CFDictionaryCreate(
            std::ptr::null(),
            thumb_keys.as_ptr(),
            thumb_values.as_ptr(),
            thumb_keys.len() as isize,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        if thumb_opts.is_null() {
            return None;
        }
        let _thumb_opts = CfRef(thumb_opts);

        let image = CGImageSourceCreateThumbnailAtIndex(source, 0, thumb_opts);
        if image.is_null() {
            return None;
        }
        struct ImageRef(*const c_void);
        impl Drop for ImageRef {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe { CGImageRelease(self.0) };
                }
            }
        }
        let _image = ImageRef(image);

        let jpeg_uti_c = CString::new("public.jpeg").ok()?;
        let jpeg_uti = CFStringCreateWithCString(
            std::ptr::null(),
            jpeg_uti_c.as_ptr(),
            CF_STRING_ENCODING_UTF8,
        );
        if jpeg_uti.is_null() {
            return None;
        }
        let _jpeg_uti = CfRef(jpeg_uti);

        let out_data = CFDataCreateMutable(std::ptr::null(), 0);
        if out_data.is_null() {
            return None;
        }
        let _out_data = CfRef(out_data.cast());

        let dest = CGImageDestinationCreateWithData(out_data, jpeg_uti, 1, std::ptr::null());
        if dest.is_null() {
            return None;
        }
        let _dest = CfRef(dest.cast());

        let quality = f64::from(THUMBNAIL_QUALITY) / 100.0;
        let quality_cf = CFNumberCreate(
            std::ptr::null(),
            CF_NUMBER_FLOAT64,
            (&quality as *const f64).cast(),
        );
        if quality_cf.is_null() {
            return None;
        }
        let _quality_cf = CfRef(quality_cf);

        let dest_keys = [kCGImageDestinationLossyCompressionQuality];
        let dest_values = [quality_cf];
        let dest_opts = CFDictionaryCreate(
            std::ptr::null(),
            dest_keys.as_ptr(),
            dest_values.as_ptr(),
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        if dest_opts.is_null() {
            return None;
        }
        let _dest_opts = CfRef(dest_opts);

        CGImageDestinationAddImage(dest, image, dest_opts);
        if CGImageDestinationFinalize(dest) == 0 {
            return None;
        }
        let len = CFDataGetLength(out_data.cast());
        if len <= 0 {
            return None;
        }
        let ptr = CFDataGetBytePtr(out_data.cast());
        Some(std::slice::from_raw_parts(ptr, len as usize).to_vec())
    }
}

#[cfg(any(windows, test))]
fn scaled_thumbnail_size(width: u32, height: u32, max_dimension: u32) -> (u32, u32) {
    if width == 0 || height == 0 || max_dimension == 0 {
        return (1, 1);
    }
    let longest = width.max(height);
    if longest <= max_dimension {
        return (width, height);
    }
    let scale = max_dimension as f64 / longest as f64;
    let target_w = ((width as f64 * scale).round() as u32).max(1);
    let target_h = ((height as f64 * scale).round() as u32).max(1);
    (target_w, target_h)
}

#[cfg(any(windows, test))]
fn cover_crop_rect(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Option<(u32, u32, u32, u32)> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    let lhs = u64::from(src_w) * u64::from(dst_h);
    let rhs = u64::from(src_h) * u64::from(dst_w);
    if lhs > rhs {
        let crop_w = ((u64::from(src_h) * u64::from(dst_w) + u64::from(dst_h) / 2)
            / u64::from(dst_h))
        .clamp(1, u64::from(src_w)) as u32;
        let x = (src_w - crop_w) / 2;
        Some((x, 0, crop_w, src_h))
    } else {
        let crop_h = ((u64::from(src_w) * u64::from(dst_h) + u64::from(dst_w) / 2)
            / u64::from(dst_w))
        .clamp(1, u64::from(src_h)) as u32;
        let y = (src_h - crop_h) / 2;
        Some((0, y, src_w, crop_h))
    }
}

#[cfg(windows)]
pub fn decode_cover_rgba(
    path: &Path,
    target_width: u32,
    target_height: u32,
) -> Option<image::RgbaImage> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Graphics::Imaging::{
        GUID_WICPixelFormat32bppRGBA, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
        WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand, WICRect,
    };

    if target_width == 0 || target_height == 0 {
        return None;
    }
    with_wic_factory(|factory| unsafe {
        let wide_path = HSTRING::from(path.as_os_str());
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(wide_path.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let mut width = 0u32;
        let mut height = 0u32;
        frame.GetSize(&mut width, &mut height).ok()?;
        let (crop_x, crop_y, crop_w, crop_h) =
            cover_crop_rect(width, height, target_width, target_height)?;

        let clipper = factory.CreateBitmapClipper().ok()?;
        let rect = WICRect {
            X: i32::try_from(crop_x).ok()?,
            Y: i32::try_from(crop_y).ok()?,
            Width: i32::try_from(crop_w).ok()?,
            Height: i32::try_from(crop_h).ok()?,
        };
        clipper.Initialize(&frame, &rect).ok()?;

        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(
                &clipper,
                target_width,
                target_height,
                WICBitmapInterpolationModeFant,
            )
            .ok()?;

        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;

        let stride = target_width.checked_mul(4)?;
        let len = (stride as usize).checked_mul(target_height as usize)?;
        let mut pixels = vec![0u8; len];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut pixels)
            .ok()?;
        image::RgbaImage::from_raw(target_width, target_height, pixels)
    })
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn decode_cover_rgba(
    _path: &Path,
    _target_width: u32,
    _target_height: u32,
) -> Option<image::RgbaImage> {
    None
}

#[cfg(windows)]
fn with_wic_factory<T>(f: impl FnOnce(&IWICImagingFactory) -> Option<T>) -> Option<T> {
    use windows::Win32::Graphics::Imaging::CLSID_WICImagingFactory;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let _guard = ComGuard(initialized);
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok()?;
    f(&factory)
}

#[cfg(windows)]
fn generate_native_thumbnail(original: &Path, _target: &Path) -> Option<Vec<u8>> {
    use windows::core::{Interface as _, HSTRING, PCWSTR};
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Graphics::Imaging::{
        GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR, WICBitmapInterpolationModeFant,
        WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        CreateStreamOnHGlobal, GetHGlobalFromStream, PROPBAG2,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Variant::VARIANT;

    with_wic_factory(|factory| unsafe {
        let wide_path = HSTRING::from(original.as_os_str());
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(wide_path.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let mut width = 0u32;
        let mut height = 0u32;
        frame.GetSize(&mut width, &mut height).ok()?;
        let (target_w, target_h) = scaled_thumbnail_size(width, height, THUMBNAIL_WIDTH);

        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&frame, target_w, target_h, WICBitmapInterpolationModeFant)
            .ok()?;

        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &scaler,
                &GUID_WICPixelFormat24bppBGR,
                windows::Win32::Graphics::Imaging::WICBitmapDitherTypeNone,
                None,
                0.0,
                windows::Win32::Graphics::Imaging::WICBitmapPaletteTypeCustom,
            )
            .ok()?;

        let stream = CreateStreamOnHGlobal(Default::default(), true).ok()?;
        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
            .ok()?;
        encoder
            .Initialize(
                &stream,
                windows::Win32::Graphics::Imaging::WICBitmapEncoderNoCache,
            )
            .ok()?;

        let mut out_frame = None;
        let mut props = None;
        encoder.CreateNewFrame(&mut out_frame, &mut props).ok()?;
        let out_frame = out_frame?;
        if let Some(props) = props {
            let mut quality_name: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
            let bag = PROPBAG2 {
                pstrName: windows::core::PWSTR(quality_name.as_mut_ptr()),
                ..Default::default()
            };
            let quality = VARIANT::from(f32::from(THUMBNAIL_QUALITY) / 100.0);
            let _ = props.Write(1, &bag, &quality);
            out_frame.Initialize(&props).ok()?;
        } else {
            out_frame.Initialize(None).ok()?;
        }
        out_frame.SetSize(target_w, target_h).ok()?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        out_frame.SetPixelFormat(&mut format).ok()?;
        let source: windows::Win32::Graphics::Imaging::IWICBitmapSource = converter.cast().ok()?;
        out_frame.WriteSource(&source, std::ptr::null()).ok()?;
        out_frame.Commit().ok()?;
        encoder.Commit().ok()?;

        let hglobal = GetHGlobalFromStream(&stream).ok()?;
        let len = GlobalSize(hglobal);
        if len == 0 {
            return None;
        }
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec();
        let _ = GlobalUnlock(hglobal);
        Some(bytes)
    })
}

fn generate(original: &Path, target: &Path) -> bool {
    let Some(parent) = target.parent() else {
        return false;
    };
    if let Err(error) = std::fs::create_dir_all(parent) {
        eprintln!(
            "[thumbnails] failed to create {}: {error}",
            parent.display()
        );
        return false;
    }

    #[cfg(any(target_os = "macos", windows))]
    if let Some(bytes) = generate_native_thumbnail(original, target) {
        if let Err(error) = crate::util::atomic_file::write(target, &bytes) {
            eprintln!("[thumbnails] failed to save {}: {error}", target.display());
            return false;
        }
        return true;
    }

    let decoded = match crate::render::images::open(original) {
        Ok(decoded) => decoded,
        Err(error) => {
            eprintln!(
                "[thumbnails] failed to read {}: {error}",
                original.display()
            );
            return false;
        }
    };
    write_jpeg_thumbnail(decoded, target)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn extract_video_thumbnail_ffmpeg(source: &Path) -> Option<image::DynamicImage> {
    let ffmpeg = crate::video::ffmpeg_path();
    let png_bytes =
        poratake_daemon_common::ffmpeg::extract_frame_png(&ffmpeg, source, THUMBNAIL_WIDTH)?;
    match image::load_from_memory_with_format(&png_bytes, image::ImageFormat::Png) {
        Ok(image) => Some(image),
        Err(error) => {
            eprintln!(
                "[thumbnails] failed to decode video frame for {}: {error}",
                source.display()
            );
            None
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn generate_video_thumbnail(original: &Path, target: &Path) -> bool {
    let Some(source) = resolve_video_source(original).filter(|path| path.is_file()) else {
        return false;
    };
    #[cfg(target_os = "macos")]
    let decoded = crate::video::macos_avf::AvfVideoDecoder::first_frame_scaled(
        &source,
        (THUMBNAIL_WIDTH, THUMBNAIL_WIDTH),
    )
    .and_then(|frame| decoded_frame_to_image(&frame))
    .or_else(|| extract_video_thumbnail_ffmpeg(&source));
    #[cfg(target_os = "linux")]
    let decoded = extract_video_thumbnail_ffmpeg(&source);
    let Some(decoded) = decoded else {
        return false;
    };
    save_video_thumbnail(decoded, target)
}

#[cfg(windows)]
fn generate_video_thumbnail(original: &Path, target: &Path) -> bool {
    let Some(source) = resolve_video_source(original).filter(|path| path.is_file()) else {
        return false;
    };
    let Some(decoder) = crate::video::decoder::VideoDecoder::open(&source) else {
        return false;
    };
    let Some(frame) = decoder.first_frame() else {
        return false;
    };
    let Some(decoded) = decoded_frame_to_image(&frame) else {
        return false;
    };
    save_video_thumbnail(decoded, target)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn generate_video_thumbnail(_original: &Path, _target: &Path) -> bool {
    false
}

#[cfg(any(target_os = "macos", windows, test))]
fn decoded_frame_to_image(
    frame: &crate::video::decoder::DecodedFrame,
) -> Option<image::DynamicImage> {
    if frame.width == 0 || frame.height == 0 {
        return None;
    }
    let expected_len = (frame.width as usize)
        .checked_mul(frame.height as usize)?
        .checked_mul(4)?;
    if frame.bgra.len() != expected_len {
        return None;
    }
    let mut rgba = vec![0u8; expected_len];
    crate::video::composition::opaque::copy_bgra_to_rgba(&frame.bgra, &mut rgba);
    image::RgbaImage::from_raw(frame.width, frame.height, rgba).map(image::DynamicImage::ImageRgba8)
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn save_video_thumbnail(decoded: image::DynamicImage, target: &Path) -> bool {
    let Some(parent) = target.parent() else {
        return false;
    };
    if let Err(error) = std::fs::create_dir_all(parent) {
        eprintln!(
            "[thumbnails] failed to create {}: {error}",
            parent.display()
        );
        return false;
    }
    write_jpeg_thumbnail(decoded, target)
}

#[cfg(any(target_os = "macos", target_os = "linux", windows, test))]
fn resolve_video_source(original: &Path) -> Option<PathBuf> {
    let project_video = crate::video::project::recording_video_path(original);
    if project_video.is_file() {
        return Some(project_video);
    }
    original.is_file().then(|| original.to_path_buf())
}

fn write_jpeg_thumbnail(decoded: image::DynamicImage, target: &Path) -> bool {
    let resized = decoded
        .thumbnail(THUMBNAIL_WIDTH, THUMBNAIL_WIDTH)
        .to_rgb8();

    let mut bytes = Vec::new();
    let mut encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, THUMBNAIL_QUALITY);
    if let Err(error) = encoder.encode_image(&resized) {
        eprintln!(
            "[thumbnails] failed to encode {}: {error}",
            target.display()
        );
        return false;
    }
    if let Err(error) = crate::util::atomic_file::write(target, &bytes) {
        eprintln!("[thumbnails] failed to save {}: {error}", target.display());
        return false;
    }
    true
}

pub fn remove(original: &Path) {
    for path in [
        thumbnail_path(original),
        screenshot_thumbnail_path(original),
    ] {
        if path.is_file() {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub fn rekey(old: &Path, new: &Path) {
    let pairs = [
        (thumbnail_path(old), thumbnail_path(new)),
        (
            screenshot_thumbnail_path(old),
            screenshot_thumbnail_path(new),
        ),
    ];
    for (old_thumbnail, new_thumbnail) in pairs {
        if !old_thumbnail.is_file() {
            continue;
        }
        if let Some(parent) = new_thumbnail.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::rename(old_thumbnail, new_thumbnail);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_thumbnails_by_md5_of_the_source_path() {
        let path = thumbnail_path(Path::new("/tmp/example.png"));
        let name = path.file_name().and_then(|value| value.to_str()).unwrap();
        assert_eq!(name.len(), 36);
        assert!(name.ends_with(".jpg"));
        assert_eq!(path, thumbnail_path(Path::new("/tmp/example.png")));
        assert_ne!(path, thumbnail_path(Path::new("/tmp/other.png")));
    }

    #[test]
    fn generates_bounded_jpeg_thumbnail_from_large_png() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("source.png");
        let target = dir.path().join("thumb.srgb.jpg");
        image::RgbaImage::from_pixel(1200, 800, image::Rgba([20, 120, 220, 255]))
            .save(&source)
            .expect("save source");
        assert!(generate(&source, &target));
        let thumb = image::open(&target).expect("open thumbnail");
        assert!(thumb.width() <= THUMBNAIL_WIDTH);
        assert!(thumb.height() <= THUMBNAIL_WIDTH);
    }

    #[test]
    fn scales_thumbnail_dimensions_preserving_aspect_ratio() {
        assert_eq!(scaled_thumbnail_size(3840, 2160, 300), (300, 169));
        assert_eq!(scaled_thumbnail_size(1080, 1920, 300), (169, 300));
        assert_eq!(scaled_thumbnail_size(200, 150, 300), (200, 150));
        assert_eq!(scaled_thumbnail_size(0, 100, 300), (1, 1));
    }

    #[test]
    fn computes_centered_cover_crop_rect() {
        assert_eq!(
            cover_crop_rect(3440, 1440, 200, 140),
            Some((691, 0, 2057, 1440))
        );
        assert_eq!(
            cover_crop_rect(1080, 1920, 200, 140),
            Some((0, 582, 1080, 756))
        );
        assert_eq!(cover_crop_rect(200, 140, 200, 140), Some((0, 0, 200, 140)));
        assert_eq!(cover_crop_rect(0, 100, 200, 140), None);
    }

    #[test]
    fn encodes_bounded_jpeg_thumbnail_from_video_frame_helper() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("video-thumb.jpg");
        let frame = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            640,
            360,
            image::Rgba([40, 140, 220, 255]),
        ));
        assert!(write_jpeg_thumbnail(frame, &target));
        let saved = image::open(&target).expect("open video jpeg");
        assert!(saved.width() <= THUMBNAIL_WIDTH);
        assert!(saved.height() <= THUMBNAIL_WIDTH);
    }

    #[test]
    fn resolves_video_source_for_direct_file_or_project_bundle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let video = dir.path().join("capture.mov");
        std::fs::write(&video, b"mov").expect("seed video");
        assert_eq!(resolve_video_source(&video), Some(video.clone()));

        let project = dir.path().join("Clip.poratake");
        let project_video = crate::video::project::recording_video_path(&project);
        std::fs::create_dir_all(project_video.parent().expect("parent")).expect("create bundle");
        std::fs::write(&project_video, b"bundle mov").expect("seed bundle video");
        assert_eq!(resolve_video_source(&project), Some(project_video));
    }

    #[test]
    fn converts_decoded_bgra_frame_into_rgba_thumbnail_image() {
        let frame = crate::video::decoder::DecodedFrame {
            width: 2,
            height: 1,
            bgra: vec![220, 140, 40, 255, 10, 20, 30, 255].into(),
        };
        let image = decoded_frame_to_image(&frame).expect("converted frame");
        let rgba = image.to_rgba8();
        assert_eq!(rgba.get_pixel(0, 0).0, [40, 140, 220, 255]);
        assert_eq!(rgba.get_pixel(1, 0).0, [30, 20, 10, 255]);

        let mismatched = crate::video::decoder::DecodedFrame {
            width: 2,
            height: 2,
            bgra: vec![0u8; 4].into(),
        };
        assert!(decoded_frame_to_image(&mismatched).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn generates_bounded_video_thumbnail_natively_on_macos() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("capture.mov");
        let target = dir.path().join("video-thumb.jpg");
        std::fs::write(&source, include_bytes!("ui/parity/fixtures/capture.mov"))
            .expect("write video fixture");
        let info = crate::video::macos_avf::AvfVideoDecoder::open(&source)
            .expect("open video fixture")
            .info();
        let frame = crate::video::macos_avf::AvfVideoDecoder::first_frame_scaled(
            &source,
            (THUMBNAIL_WIDTH, THUMBNAIL_WIDTH),
        )
        .expect("native scaled frame");
        assert!(frame.width <= THUMBNAIL_WIDTH);
        assert!(frame.height <= THUMBNAIL_WIDTH);
        let expected_aspect = f64::from(info.width) / f64::from(info.height);
        let actual_aspect = f64::from(frame.width) / f64::from(frame.height);
        assert!(
            (actual_aspect - expected_aspect).abs() < 0.05,
            "expected aspect {expected_aspect:.3}, got {actual_aspect:.3} ({}x{} vs {}x{})",
            frame.width,
            frame.height,
            info.width,
            info.height
        );
        assert!(generate_video_thumbnail(&source, &target));
        let thumb = image::open(&target).expect("open native video thumbnail");
        assert!(thumb.width() <= THUMBNAIL_WIDTH);
        assert!(thumb.height() <= THUMBNAIL_WIDTH);
        assert_eq!((thumb.width(), thumb.height()), (frame.width, frame.height));
    }
}
