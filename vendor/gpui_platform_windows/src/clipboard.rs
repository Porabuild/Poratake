use std::{sync::LazyLock, time::Duration};

use anyhow::Result;
use gpui_util::collections::FxHashMap;
use itertools::Itertools;
use windows::Win32::{
    Foundation::{HANDLE, HGLOBAL},
    System::{
        DataExchange::{
            CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats,
            GetClipboardData, GetClipboardFormatNameW, OpenClipboard, RegisterClipboardFormatW,
            SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT},
    },
    UI::Shell::{DragQueryFileW, HDROP},
};
use windows::core::{Owned, PCWSTR};

use gpui::{
    ClipboardEntry, ClipboardItem, ClipboardString, ExternalPaths, Image, ImageFormat, hash,
};

const DRAGDROP_GET_FILES_COUNT: u32 = 0xFFFFFFFF;

static CLIPBOARD_HASH_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("GPUI internal text hash")));
static CLIPBOARD_METADATA_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("GPUI internal metadata")));
static CLIPBOARD_SVG_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("image/svg+xml")));
static CLIPBOARD_GIF_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("GIF")));
static CLIPBOARD_PNG_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("PNG")));
static CLIPBOARD_JPG_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("JFIF")));

static IMAGE_FORMATS_MAP: LazyLock<FxHashMap<u32, ImageFormat>> = LazyLock::new(|| {
    let mut map = FxHashMap::default();
    map.insert(*CLIPBOARD_PNG_FORMAT, ImageFormat::Png);
    map.insert(*CLIPBOARD_GIF_FORMAT, ImageFormat::Gif);
    map.insert(*CLIPBOARD_JPG_FORMAT, ImageFormat::Jpeg);
    map.insert(*CLIPBOARD_SVG_FORMAT, ImageFormat::Svg);
    map
});

fn register_clipboard_format(format: PCWSTR) -> u32 {
    let ret = unsafe { RegisterClipboardFormatW(format) };
    if ret == 0 {
        panic!(
            "Error when registering clipboard format: {}",
            std::io::Error::last_os_error()
        );
    }
    log::debug!(
        "Registered clipboard format {} as {}",
        unsafe { format.display() },
        ret
    );
    ret
}

fn get_clipboard_data(format: u32) -> Option<LockedGlobal> {
    let global = HGLOBAL(unsafe { GetClipboardData(format).ok() }?.0);
    LockedGlobal::lock(global)
}

pub(crate) fn write_to_clipboard(item: ClipboardItem) {
    let Some(_clip) = ClipboardGuard::open() else {
        return;
    };

    let result: Result<()> = (|| {
        unsafe { EmptyClipboard()? };
        for entry in item.entries() {
            match entry {
                ClipboardEntry::String(string) => write_string(string)?,
                ClipboardEntry::Image(image) => write_image(image)?,
                ClipboardEntry::ExternalPaths(_) => {}
            }
        }
        Ok(())
    })();

    if let Err(e) = result {
        log::error!("Failed to write to clipboard: {e}");
    }
}

pub(crate) fn read_from_clipboard() -> Option<ClipboardItem> {
    let _clip = ClipboardGuard::open()?;

    let mut entries = Vec::new();
    let mut have_text = false;
    let mut have_image = false;
    let mut have_files = false;

    let count = unsafe { CountClipboardFormats() };
    let mut format = 0;
    for _ in 0..count {
        format = unsafe { EnumClipboardFormats(format) };
        if format == 0 {
            break;
        }

        if !have_text && format == CF_UNICODETEXT.0 as u32 {
            if let Some(entry) = read_string() {
                entries.push(entry);
                have_text = true;
            }
        } else if !have_image && is_image_format(format) {
            if let Some(entry) = read_image(format) {
                entries.push(entry);
                have_image = true;
            }
        } else if !have_files && format == CF_HDROP.0 as u32 {
            if let Some(entry) = read_files() {
                entries.push(entry);
                have_files = true;
            }
        }
    }

    if entries.is_empty() {
        log_unsupported_clipboard_formats();
        return None;
    }
    Some(ClipboardItem { entries })
}

pub(crate) fn with_file_names<F>(hdrop: HDROP, mut f: F)
where
    F: FnMut(String),
{
    let file_count = unsafe { DragQueryFileW(hdrop, DRAGDROP_GET_FILES_COUNT, None) };
    for file_index in 0..file_count {
        let filename_length = unsafe { DragQueryFileW(hdrop, file_index, None) } as usize;
        let mut buffer = vec![0u16; filename_length + 1];
        let ret = unsafe { DragQueryFileW(hdrop, file_index, Some(buffer.as_mut_slice())) };
        if ret == 0 {
            log::error!("unable to read file name of dragged file");
            continue;
        }
        match String::from_utf16(&buffer[0..filename_length]) {
            Ok(file_name) => f(file_name),
            Err(e) => log::error!("dragged file name is not UTF-16: {}", e),
        }
    }
}

fn set_clipboard_bytes<T>(data: &[T], format: u32) -> Result<()> {
    unsafe {
        let global = Owned::new(GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(data))?);
        let ptr = GlobalLock(*global);
        anyhow::ensure!(!ptr.is_null(), "GlobalLock returned null");
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as _, data.len());
        GlobalUnlock(*global).ok();
        SetClipboardData(format, Some(HANDLE(global.0)))?;
        // SetClipboardData succeeded — the system now owns the memory.
        std::mem::forget(global);
    }
    Ok(())
}

fn get_clipboard_string(format: u32) -> Option<String> {
    let locked = get_clipboard_data(format)?;
    let bytes = locked.as_bytes();
    let words_len = bytes.len() / std::mem::size_of::<u16>();
    if words_len == 0 {
        return Some(String::new());
    }
    let slice = unsafe { std::slice::from_raw_parts(bytes.as_ptr() as *const u16, words_len) };
    let actual_len = slice.iter().position(|&c| c == 0).unwrap_or(words_len);
    Some(String::from_utf16_lossy(&slice[..actual_len]))
}

fn is_dib_format(format: u32) -> bool {
    format == CF_DIB.0 as u32 || format == CF_DIBV5.0 as u32
}

fn is_image_format(format: u32) -> bool {
    IMAGE_FORMATS_MAP.contains_key(&format) || is_dib_format(format)
}

fn write_string(item: &ClipboardString) -> Result<()> {
    // CF_UNICODETEXT is null-terminated, so replace embedded NUL characters with spaces.
    let text = item.text.replace('\0', " ").replace("\r\n", "\n");
    // Windows applications expect CRLF line endings in CF_UNICODETEXT.
    let wide: Vec<u16> = text
        .replace('\n', "\r\n")
        .encode_utf16()
        .chain(Some(0))
        .collect_vec();
    set_clipboard_bytes(&wide, CF_UNICODETEXT.0 as u32)?;

    if let Some(metadata) = item.metadata.as_ref() {
        let hash_bytes = ClipboardString::text_hash(&text).to_ne_bytes();
        set_clipboard_bytes(&hash_bytes, *CLIPBOARD_HASH_FORMAT)?;

        let wide: Vec<u16> = metadata.encode_utf16().chain(Some(0)).collect_vec();
        set_clipboard_bytes(&wide, *CLIPBOARD_METADATA_FORMAT)?;
    }
    Ok(())
}

fn write_image(item: &Image) -> Result<()> {
    let native_format = match item.format {
        ImageFormat::Svg => Some(*CLIPBOARD_SVG_FORMAT),
        ImageFormat::Gif => Some(*CLIPBOARD_GIF_FORMAT),
        ImageFormat::Png => Some(*CLIPBOARD_PNG_FORMAT),
        ImageFormat::Jpeg => Some(*CLIPBOARD_JPG_FORMAT),
        _ => None,
    };
    if let Some(format) = native_format {
        set_clipboard_bytes(item.bytes(), format)?;
    }

    // Also provide a PNG copy for broad compatibility.
    // SVG can't be rasterized by the image crate, so skip it.
    if item.format != ImageFormat::Svg && native_format != Some(*CLIPBOARD_PNG_FORMAT) {
        if let Some(png_bytes) = convert_to_png(item.bytes(), item.format) {
            set_clipboard_bytes(&png_bytes, *CLIPBOARD_PNG_FORMAT)?;
        }
    }
    if item.format != ImageFormat::Svg {
        write_dib_to_clipboard(item.bytes(), item.format);
    }
    Ok(())
}

fn convert_to_png(bytes: &[u8], format: ImageFormat) -> Option<Vec<u8>> {
    let img_format = gpui_to_image_format(format)?;
    let image = image::load_from_memory_with_format(bytes, img_format)
        .map_err(|e| log::warn!("Failed to decode image for PNG conversion: {e}"))
        .ok()?;
    let mut buf = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .map_err(|e| log::warn!("Failed to encode PNG: {e}"))
        .ok()?;
    Some(buf)
}

const DIB_V5_HEADER_SIZE: usize = 124;
const BI_BITFIELDS: u32 = 3;
const LCS_SRGB: u32 = 0x7352_4742;
const LCS_GM_IMAGES: u32 = 4;

fn write_dib_v5(rgba: &image::RgbaImage, dst: &mut [u8]) {
    let width = rgba.width();
    let height = rgba.height();
    let row_bytes = width as usize * 4;
    let pixel_bytes = row_bytes * height as usize;

    let header = &mut dst[..DIB_V5_HEADER_SIZE];
    header.fill(0);
    header[0..4].copy_from_slice(&(DIB_V5_HEADER_SIZE as u32).to_le_bytes());
    header[4..8].copy_from_slice(&(width as i32).to_le_bytes());
    header[8..12].copy_from_slice(&(height as i32).to_le_bytes());
    header[12..14].copy_from_slice(&1u16.to_le_bytes());
    header[14..16].copy_from_slice(&32u16.to_le_bytes());
    header[16..20].copy_from_slice(&BI_BITFIELDS.to_le_bytes());
    header[20..24].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());
    header[40..44].copy_from_slice(&0x00ff_0000u32.to_le_bytes());
    header[44..48].copy_from_slice(&0x0000_ff00u32.to_le_bytes());
    header[48..52].copy_from_slice(&0x0000_00ffu32.to_le_bytes());
    header[52..56].copy_from_slice(&0xff00_0000u32.to_le_bytes());
    header[56..60].copy_from_slice(&LCS_SRGB.to_le_bytes());
    header[108..112].copy_from_slice(&LCS_GM_IMAGES.to_le_bytes());

    let raw = rgba.as_raw();
    let dst_pixels = &mut dst[DIB_V5_HEADER_SIZE..DIB_V5_HEADER_SIZE + pixel_bytes];
    for y in 0..height as usize {
        let src_row = &raw[(height as usize - 1 - y) * row_bytes..][..row_bytes];
        let dst_row = &mut dst_pixels[y * row_bytes..][..row_bytes];
        for (src, dst) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        }
    }
}

fn dib_v5_total_bytes(rgba: &image::RgbaImage) -> Option<usize> {
    let width = rgba.width();
    let height = rgba.height();
    let _ = (i32::try_from(width).ok()?, i32::try_from(height).ok()?);
    let pixel_bytes = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let _ = u32::try_from(pixel_bytes).ok()?;
    DIB_V5_HEADER_SIZE.checked_add(pixel_bytes)
}

#[cfg(test)]
fn convert_to_dib(bytes: &[u8], format: ImageFormat) -> Option<Vec<u8>> {
    let img_format = gpui_to_image_format(format)?;
    let rgba = image::load_from_memory_with_format(bytes, img_format)
        .map_err(|e| log::warn!("Failed to decode image for bitmap conversion: {e}"))
        .ok()?
        .into_rgba8();
    let total_bytes = dib_v5_total_bytes(&rgba)?;
    let mut dib = vec![0u8; total_bytes];
    write_dib_v5(&rgba, &mut dib);
    Some(dib)
}

fn write_dib_to_clipboard(bytes: &[u8], format: ImageFormat) {
    let Some(img_format) = gpui_to_image_format(format) else {
        return;
    };
    let Ok(image) = image::load_from_memory_with_format(bytes, img_format)
        .map_err(|e| log::warn!("Failed to decode image for bitmap conversion: {e}"))
    else {
        return;
    };
    let rgba = image.into_rgba8();
    let Some(total_bytes) = dib_v5_total_bytes(&rgba) else {
        return;
    };

    let result: Result<()> = (|| unsafe {
        let global = Owned::new(GlobalAlloc(GMEM_MOVEABLE, total_bytes)?);
        let ptr = GlobalLock(*global) as *mut u8;
        anyhow::ensure!(!ptr.is_null(), "GlobalLock returned null");
        let dst = std::slice::from_raw_parts_mut(ptr, total_bytes);
        write_dib_v5(&rgba, dst);
        GlobalUnlock(*global).ok();
        SetClipboardData(CF_DIBV5.0 as u32, Some(HANDLE(global.0)))?;
        std::mem::forget(global);
        Ok(())
    })();
    if let Err(e) = result {
        log::warn!("Failed to write clipboard bitmap: {e}");
    }
}

fn read_string() -> Option<ClipboardEntry> {
    // Normalize to LF so that apps the same line endings on every platform.
    let text = get_clipboard_string(CF_UNICODETEXT.0 as u32)?.replace("\r\n", "\n");
    let metadata = read_clipboard_metadata(&text);
    Some(ClipboardEntry::String(ClipboardString { text, metadata }))
}

fn read_clipboard_metadata(text: &str) -> Option<String> {
    let locked = get_clipboard_data(*CLIPBOARD_HASH_FORMAT)?;
    let hash_bytes: [u8; 8] = locked.as_bytes().get(..8)?.try_into().ok()?;
    let hash = u64::from_ne_bytes(hash_bytes);
    if hash != ClipboardString::text_hash(text) {
        return None;
    }
    get_clipboard_string(*CLIPBOARD_METADATA_FORMAT)
}

fn read_image(format: u32) -> Option<ClipboardEntry> {
    let locked = get_clipboard_data(format)?;
    let (bytes, image_format) = if is_dib_format(format) {
        (convert_dib_to_bmp(locked.as_bytes())?, ImageFormat::Bmp)
    } else {
        let image_format = *IMAGE_FORMATS_MAP.get(&format)?;
        (locked.as_bytes().to_vec(), image_format)
    };
    let id = hash(&bytes);
    Some(ClipboardEntry::Image(Image {
        format: image_format,
        bytes,
        id,
    }))
}

fn read_files() -> Option<ClipboardEntry> {
    let handle = unsafe { GetClipboardData(CF_HDROP.0 as u32).ok() }?;
    let hdrop = HDROP(handle.0);
    let mut filenames = Vec::new();
    with_file_names(hdrop, |name| filenames.push(std::path::PathBuf::from(name)));
    Some(ClipboardEntry::ExternalPaths(ExternalPaths(
        filenames.into(),
    )))
}

/// DIB is BMP without the 14-byte BITMAPFILEHEADER. Prepend one.
fn convert_dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }

    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?);
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);

    let color_table_size = if bit_count <= 8 {
        let colors_used = u32::from_le_bytes(dib[32..36].try_into().ok()?);
        (if colors_used == 0 {
            1u32 << bit_count
        } else {
            colors_used
        })
        .checked_mul(4)?
    } else if compression == 3 && header_size == 40 {
        12 // BI_BITFIELDS
    } else {
        0
    };

    let pixel_offset = 14_u32
        .checked_add(header_size)?
        .checked_add(color_table_size)?;
    let file_size = u32::try_from(dib.len()).ok()?.checked_add(14)?;
    if pixel_offset > file_size {
        return None;
    }

    let mut bmp = Vec::with_capacity(file_size as usize);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&[0u8; 4]); // reserved
    bmp.extend_from_slice(&pixel_offset.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

fn log_unsupported_clipboard_formats() {
    let count = unsafe { CountClipboardFormats() };
    let mut format = 0;
    for _ in 0..count {
        format = unsafe { EnumClipboardFormats(format) };
        if format == 0 {
            break;
        }
        let mut buffer = [0u16; 64];
        unsafe { GetClipboardFormatNameW(format, &mut buffer) };
        let format_name = String::from_utf16_lossy(&buffer);
        log::warn!(
            "Try to paste with unsupported clipboard format: {}, {}.",
            format,
            format_name
        );
    }
}

fn gpui_to_image_format(value: ImageFormat) -> Option<image::ImageFormat> {
    match value {
        ImageFormat::Png => Some(image::ImageFormat::Png),
        ImageFormat::Jpeg => Some(image::ImageFormat::Jpeg),
        ImageFormat::Webp => Some(image::ImageFormat::WebP),
        ImageFormat::Gif => Some(image::ImageFormat::Gif),
        ImageFormat::Bmp => Some(image::ImageFormat::Bmp),
        ImageFormat::Tiff => Some(image::ImageFormat::Tiff),
        other => {
            log::warn!("No image crate equivalent for format: {other:?}");
            None
        }
    }
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> Option<Self> {
        for attempt in 0..5 {
            match unsafe { OpenClipboard(None) } {
                Ok(()) => return Some(Self),
                Err(e) if attempt == 4 => log::error!("Failed to open clipboard: {e}"),
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        None
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        if let Err(e) = unsafe { CloseClipboard() } {
            log::error!("Failed to close clipboard: {e}");
        }
    }
}

struct LockedGlobal {
    global: HGLOBAL,
    ptr: *const u8,
    size: usize,
}

impl LockedGlobal {
    fn lock(global: HGLOBAL) -> Option<Self> {
        let size = unsafe { GlobalSize(global) };
        let ptr = unsafe { GlobalLock(global) };
        if ptr.is_null() {
            return None;
        }
        Some(Self {
            global,
            ptr: ptr as *const u8,
            size,
        })
    }

    fn as_bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.size) }
    }
}

impl Drop for LockedGlobal {
    fn drop(&mut self) {
        unsafe { GlobalUnlock(self.global).ok() };
    }
}

#[cfg(test)]
pub(crate) fn read_raw_clipboard_text() -> Option<String> {
    let _clip = ClipboardGuard::open()?;
    get_clipboard_string(CF_UNICODETEXT.0 as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{
        System::DataExchange::IsClipboardFormatAvailable,
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WINDOW_STYLE},
    };

    #[test]
    #[ignore = "requires an isolated Windows clipboard"]
    fn native_clipboard_round_trips_text_png_and_dib() {
        assert_eq!(
            std::env::var("PORATAKE_ISOLATED_CLIPBOARD_TEST")
                .as_deref()
                .ok(),
            Some("1"),
            "this test replaces clipboard contents and needs an isolated session"
        );
        let text =
            ClipboardItem::new_string(format!("Poratake clipboard test {}", std::process::id()));
        write_to_clipboard(text.clone());
        assert_eq!(read_from_clipboard(), Some(text));

        let expected = image::RgbaImage::from_fn(3, 2, |x, y| {
            image::Rgba([x as u8 * 80, y as u8 * 90, 180, 64 + x as u8 * 80])
        });
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(expected.clone())
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Png,
            png.clone(),
        )));

        let (dib, dib_v5) = {
            let _guard = ClipboardGuard::open().expect("open clipboard after writing image");
            assert!(unsafe { IsClipboardFormatAvailable(*CLIPBOARD_PNG_FORMAT) }.is_ok());
            assert!(unsafe { IsClipboardFormatAvailable(CF_DIBV5.0 as u32) }.is_ok());
            assert!(unsafe { IsClipboardFormatAvailable(CF_DIB.0 as u32) }.is_ok());
            let stored_png = get_clipboard_data(*CLIPBOARD_PNG_FORMAT).unwrap();
            assert!(stored_png.as_bytes().starts_with(&png));
            let dib = get_clipboard_data(CF_DIB.0 as u32)
                .unwrap()
                .as_bytes()
                .to_vec();
            let dib_v5 = get_clipboard_data(CF_DIBV5.0 as u32)
                .unwrap()
                .as_bytes()
                .to_vec();
            (dib, dib_v5)
        };
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(
            u32::from_le_bytes(dib_v5[0..4].try_into().unwrap()),
            DIB_V5_HEADER_SIZE as u32
        );
        let decoded_v5 = convert_dib_to_bmp(&dib_v5).unwrap();
        assert_eq!(
            image::load_from_memory_with_format(&decoded_v5, image::ImageFormat::Bmp)
                .unwrap()
                .to_rgba8(),
            expected
        );

        let owner = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::w!("STATIC"),
                windows::core::w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
        }
        .expect("create clipboard owner");
        for (format, bytes, expected_format, decoder) in [
            (
                *CLIPBOARD_PNG_FORMAT,
                png.as_slice(),
                ImageFormat::Png,
                image::ImageFormat::Png,
            ),
            (
                CF_DIBV5.0 as u32,
                dib_v5.as_slice(),
                ImageFormat::Bmp,
                image::ImageFormat::Bmp,
            ),
            (
                CF_DIB.0 as u32,
                dib.as_slice(),
                ImageFormat::Bmp,
                image::ImageFormat::Bmp,
            ),
        ] {
            unsafe {
                OpenClipboard(Some(owner)).expect("open clipboard for image source");
                EmptyClipboard().expect("clear clipboard for image source");
            }
            set_clipboard_bytes(bytes, format).expect("write single-format image source");
            unsafe { CloseClipboard().expect("close image source") };
            let image = read_from_clipboard()
                .expect("read single-format clipboard")
                .into_entries()
                .find_map(|entry| match entry {
                    ClipboardEntry::Image(image) => Some(image),
                    _ => None,
                })
                .expect("clipboard contains an image");
            assert_eq!(image.format, expected_format);
            let actual = image::load_from_memory_with_format(image.bytes(), decoder)
                .unwrap()
                .to_rgba8();
            if format == CF_DIB.0 as u32 {
                assert_eq!(
                    actual
                        .pixels()
                        .map(|p| [p[0], p[1], p[2]])
                        .collect::<Vec<_>>(),
                    expected
                        .pixels()
                        .map(|p| [p[0], p[1], p[2]])
                        .collect::<Vec<_>>()
                );
            } else {
                assert_eq!(actual, expected);
            }
        }
        let sample_path =
            std::env::temp_dir().join(format!("poratake-clip-{}.txt", std::process::id()));
        let mut hdrop_bytes = Vec::new();
        hdrop_bytes.extend_from_slice(&20_u32.to_le_bytes());
        hdrop_bytes.extend_from_slice(&0_i32.to_le_bytes());
        hdrop_bytes.extend_from_slice(&0_i32.to_le_bytes());
        hdrop_bytes.extend_from_slice(&0_u32.to_le_bytes());
        hdrop_bytes.extend_from_slice(&1_u32.to_le_bytes());
        for unit in sample_path.to_string_lossy().encode_utf16() {
            hdrop_bytes.extend_from_slice(&unit.to_le_bytes());
        }
        hdrop_bytes.extend_from_slice(&0_u16.to_le_bytes());
        hdrop_bytes.extend_from_slice(&0_u16.to_le_bytes());
        unsafe {
            OpenClipboard(Some(owner)).expect("open clipboard for file list");
            EmptyClipboard().expect("clear clipboard for file list");
        }
        set_clipboard_bytes(&hdrop_bytes, CF_HDROP.0 as u32).expect("write CF_HDROP");
        unsafe { CloseClipboard().expect("close clipboard for file list") };
        let read_paths = read_from_clipboard()
            .expect("read CF_HDROP clipboard")
            .into_entries()
            .find_map(|entry| match entry {
                ClipboardEntry::ExternalPaths(paths) => Some(paths.0.to_vec()),
                _ => None,
            })
            .expect("clipboard contains external paths");
        assert_eq!(read_paths, vec![sample_path]);

        unsafe { DestroyWindow(owner).expect("destroy clipboard owner") };
    }

    #[test]
    fn reads_a_bitmap_with_embedded_color_masks() {
        let expected = image::RgbaImage::from_fn(3, 2, |x, y| {
            image::Rgba([x as u8 * 80, y as u8 * 90, 180, 64 + x as u8 * 80])
        });
        let mut bmp = Vec::new();
        image::DynamicImage::ImageRgba8(expected.clone())
            .write_to(&mut std::io::Cursor::new(&mut bmp), image::ImageFormat::Bmp)
            .unwrap();
        let restored = convert_dib_to_bmp(&bmp[14..]).unwrap();
        assert_eq!(
            image::load_from_memory_with_format(&restored, image::ImageFormat::Bmp)
                .unwrap()
                .to_rgba8(),
            expected
        );
    }

    #[test]
    fn reads_a_bitmap_with_appended_color_masks() {
        let mut dib = vec![0; 40];
        dib[0..4].copy_from_slice(&40_u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1_i32.to_le_bytes());
        dib[8..12].copy_from_slice(&1_i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1_u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32_u16.to_le_bytes());
        dib[16..20].copy_from_slice(&3_u32.to_le_bytes());
        dib[20..24].copy_from_slice(&4_u32.to_le_bytes());
        for mask in [0x00ff0000_u32, 0x0000ff00, 0x000000ff] {
            dib.extend_from_slice(&mask.to_le_bytes());
        }
        dib.extend_from_slice(&[3, 2, 1, 255]);
        let bmp = convert_dib_to_bmp(&dib).unwrap();
        assert_eq!(
            image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp)
                .unwrap()
                .to_rgb8()
                .get_pixel(0, 0)
                .0,
            [1, 2, 3]
        );
    }

    #[test]
    fn converts_png_to_a_bitmap_with_matching_pixels() {
        let expected = image::RgbaImage::from_fn(3, 2, |x, y| {
            image::Rgba([x as u8 * 80, y as u8 * 90, 180, 64 + x as u8 * 80])
        });
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(expected.clone())
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let dib = convert_to_dib(&png, ImageFormat::Png).unwrap();
        assert_eq!(
            u32::from_le_bytes(dib[0..4].try_into().unwrap()),
            DIB_V5_HEADER_SIZE as u32
        );
        assert_eq!(
            u32::from_le_bytes(dib[16..20].try_into().unwrap()),
            BI_BITFIELDS
        );
        assert_eq!(
            u32::from_le_bytes(dib[56..60].try_into().unwrap()),
            LCS_SRGB
        );
        assert_eq!(
            u32::from_le_bytes(dib[108..112].try_into().unwrap()),
            LCS_GM_IMAGES
        );
        let bmp = convert_dib_to_bmp(&dib).unwrap();
        assert_eq!(
            image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp)
                .unwrap()
                .to_rgba8(),
            expected
        );
    }

    #[test]
    fn converts_sixteen_bit_png_to_an_eight_bit_bitmap() {
        let expected =
            image::ImageBuffer::from_pixel(1, 1, image::Rgba([0_u16, 32768, 65535, 65535]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba16(expected)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let dib = convert_to_dib(&png, ImageFormat::Png).unwrap();
        let bmp = convert_dib_to_bmp(&dib).unwrap();
        assert_eq!(
            image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp)
                .unwrap()
                .to_rgba8()
                .get_pixel(0, 0)
                .0,
            [0, 128, 255, 255]
        );
    }

    #[test]
    fn rejects_bitmap_headers_with_overflowing_offsets() {
        let mut dib = vec![0; 40];
        dib[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(convert_dib_to_bmp(&dib).is_none());
        dib[0..4].copy_from_slice(&40_u32.to_le_bytes());
        dib[14..16].copy_from_slice(&8_u16.to_le_bytes());
        dib[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(convert_dib_to_bmp(&dib).is_none());
    }
}
