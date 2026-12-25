use crate::display_calibration::transfer_for;
use crate::display_color::{DisplayTransfer, capture_pixel_format};
use crate::overlay::{MonitorEntry, bitmap_info, monitors, rect_height, rect_width, to_wide};
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{GENERIC_WRITE, HMODULE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice, IDXGIDevice3};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GdiFlush, GetDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromPoint,
    MonitorFromWindow, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    IWICBitmapFrameEncode, IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage};
use windows::Win32::System::Memory::{
    GetProcessHeap, HEAP_FLAGS, HeapCompact, SETPROCESSWORKINGSETSIZEEX_FLAGS,
    SetProcessWorkingSetSizeEx,
};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{IInspectable, Interface, PCWSTR, factory};

const FRAME_POOL_SIZE: i32 = 1;
const FRAME_TIMEOUT: Duration = Duration::from_secs(3);
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE_CAPTURE_TRIM_DELAY: Duration = Duration::from_secs(2);
const BYTES_PER_PIXEL: usize = 4;
const HDR_BYTES_PER_PIXEL: usize = 8;
const BMP_HEADER_SIZE: usize = 54;
const ROW_BAND_BYTES: usize = 4 * 1024 * 1024;
const MAX_SCANLINE_BYTES: usize = ROW_BAND_BYTES;
const MAX_CACHED_COMPOSITION_PIXELS: u64 = 512 * 1024 * 1024;

pub struct DesktopFrame {
    pub bounds: RECT,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub struct FrozenComposition {
    frames: Arc<[Arc<DesktopFrame>]>,
    bounds: RECT,
    width: u32,
    height: u32,
    mask: Option<DesktopFrame>,
}

#[cfg(test)]
pub fn capture_monitors() -> Vec<DesktopFrame> {
    collect_frames(stream_capture_monitors(None), CAPTURE_TIMEOUT)
}

pub fn stream_capture_monitors(priority: Option<isize>) -> std::sync::mpsc::Receiver<DesktopFrame> {
    let (sender, receiver) = channel();

    run_isolated(CAPTURE_TIMEOUT, move || {
        let mut targets = monitors();
        prune_capture_devices(&targets);
        if let Some(handle) = priority {
            targets.sort_by_key(|entry| entry.handle != handle);
        }
        let transfers: HashMap<isize, Option<Arc<DisplayTransfer>>> = targets
            .iter()
            .map(|monitor| (monitor.handle, transfer_for(&monitor.device)))
            .collect();

        let capture = |monitor: &MonitorEntry| {
            let transfer = transfers.get(&monitor.handle).cloned().flatten();
            capture_one_monitor(monitor, transfer).or_else(|| capture_with_gdi(monitor.rect))
        };

        if targets.len() < 2 {
            for monitor in &targets {
                if let Some(frame) = capture(monitor) {
                    let _ = sender.send(frame);
                }
            }
            return;
        }

        // Each display needs its own capture device and waits a frame for its
        // first sample, so capturing them one after another makes the freeze
        // take as long as the whole set combined.
        std::thread::scope(|scope| {
            for monitor in &targets {
                let sender = sender.clone();
                scope.spawn(move || {
                    if let Some(frame) = capture(monitor) {
                        let _ = sender.send(frame);
                    }
                });
            }
        });
    });

    receiver
}

#[cfg(test)]
fn collect_frames(
    receiver: std::sync::mpsc::Receiver<DesktopFrame>,
    timeout: Duration,
) -> Vec<DesktopFrame> {
    let deadline = std::time::Instant::now() + timeout;
    let mut frames = Vec::new();

    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match receiver.recv_timeout(remaining) {
            Ok(frame) => frames.push(frame),
            Err(_) => break,
        }
    }

    frames
}

fn capture_one_monitor(
    monitor: &MonitorEntry,
    transfer: Option<Arc<DisplayTransfer>>,
) -> Option<DesktopFrame> {
    with_cached_device(monitor, move |device, monitor| {
        capture_monitor_region(device, monitor, transfer.as_deref(), None)
    })
    .ok()
}

unsafe extern "C" {
    fn _heapmin() -> core::ffi::c_int;
}

pub fn reclaim_idle_memory() {
    unsafe {
        if let Ok(heap) = GetProcessHeap() {
            let _ = HeapCompact(heap, HEAP_FLAGS(0));
        }
        let _ = _heapmin();
        let _ = SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
            SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
        );
    }
}

pub fn prewarm_capture() {
    crate::display_calibration::refresh_in_background();
    let _ = std::thread::Builder::new().spawn(|| {
        ensure_multithreaded_apartment();
        if capture_interop().is_err() {
            return;
        }
        let targets = monitors();
        prune_capture_devices(&targets);
        for monitor in &targets {
            if let Some(device) = cached_capture_device(monitor.handle)
                && let Ok(mut device) = device.lock()
            {
                device.trim();
            }
        }
        reclaim_idle_memory();
    });
}

pub fn capture_rect(bounds: RECT) -> Result<DesktopFrame, String> {
    crate::trace::trace("capture_rect enter");
    let monitor = monitor_for_rect(bounds)
        .ok_or_else(|| "The capture area is not on a connected display".to_string())?;
    let monitor_bounds = monitor.rect;
    let transfer = transfer_for(&monitor.device);
    let gdi_bounds = intersect_rects(monitor_bounds, bounds)
        .ok_or_else(|| "The capture area is outside the display bounds".to_string())?;
    crate::trace::trace("monitor resolved, running WGC");

    let captured = run_isolated(CAPTURE_TIMEOUT, move || {
        let monitor = monitor_for_rect(monitor_bounds)
            .ok_or_else(|| "The display is no longer connected".to_string())?;
        with_cached_device(&monitor, |device, monitor| {
            capture_monitor_region(device, monitor, transfer.as_deref(), Some(bounds))
        })
    })
    .unwrap_or_else(|| Err("Timed out while capturing the screen".to_string()));

    crate::trace::trace("WGC finished");

    let result = captured.or_else(|error| {
        crate::trace::trace("GDI fallback starting");
        match run_isolated(CAPTURE_TIMEOUT, move || capture_with_gdi(gdi_bounds)) {
            Some(Some(frame)) => Ok(frame),
            Some(None) => Err(format!("{error}; GDI fallback failed")),
            None => Err(format!("{error}; GDI fallback timed out")),
        }
    });
    crate::trace::trace("capture_rect exit");
    result
}

pub fn capture_window(window: HWND) -> Result<DesktopFrame, String> {
    let handle = window.0 as isize;

    run_isolated(CAPTURE_TIMEOUT, move || {
        let window = HWND(handle as *mut c_void);
        let interop = capture_interop()?;
        let item = unsafe { interop.CreateForWindow(window) }
            .map_err(|error| format!("Failed to open window capture: {error}"))?;
        let monitor = unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) };
        let entry = monitors()
            .into_iter()
            .find(|entry| entry.handle == monitor.0 as isize)
            .ok_or_else(|| "The window is not on a connected display".to_string())?;
        let transfer = transfer_for(&entry.device);

        with_cached_device(&entry, |device, _| {
            capture_item(
                device,
                &item,
                RECT::default(),
                None,
                transfer.as_deref(),
                true,
            )
        })
    })
    .unwrap_or_else(|| Err("Timed out while capturing the window".to_string()))
}

pub fn store_frozen(frames: Vec<Arc<DesktopFrame>>) {
    if let Ok(mut frozen) = frozen_frames().lock() {
        *frozen = Arc::from(frames);
    }
}

pub fn clear_frozen() {
    if let Ok(mut frozen) = frozen_frames().lock() {
        *frozen = Arc::from([]);
    }
    release_cached_staging_textures();
    schedule_idle_cleanup();
}

pub fn frozen_composition(bounds: RECT) -> Result<Option<FrozenComposition>, String> {
    let frames = frozen_snapshot()?;
    if frames.is_empty() {
        return Ok(None);
    }
    let (width, height) = composition_dimensions(bounds)?;
    validate_cached_composition_work(width, height)?;
    scanline_stride(width as u32)?;
    if !frames.iter().any(|frame| {
        intersect_rects(frame.bounds, bounds)
            .is_some_and(|piece| crop_bounds(frame, piece).is_some())
    }) {
        return Err("The capture area does not intersect the frozen displays".to_string());
    }
    Ok(Some(FrozenComposition {
        frames,
        bounds,
        width: width as u32,
        height: height as u32,
        mask: None,
    }))
}

fn frozen_snapshot() -> Result<Arc<[Arc<DesktopFrame>]>, String> {
    frozen_frames()
        .lock()
        .map(|frozen| Arc::clone(&frozen))
        .map_err(|_| "Frozen frame cache is unavailable".to_string())
}

impl FrozenComposition {
    pub(crate) fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub(crate) fn set_alpha_mask(&mut self, mask: DesktopFrame) {
        if mask.width == self.width && mask.height == self.height {
            self.mask = Some(mask);
        }
    }

    pub(crate) fn write_image(&self, path: &str) -> Result<(), String> {
        let stride = scanline_stride(self.width)?;
        if path.to_ascii_lowercase().ends_with(".bmp") {
            return self.write_bmp(path, stride);
        }
        self.write_png(path, stride)
    }

    fn write_bmp(&self, path: &str, stride: usize) -> Result<(), String> {
        let image_size = stride
            .checked_mul(self.height as usize)
            .ok_or_else(|| "The frozen capture is too large for BMP".to_string())?;
        let file_size = BMP_HEADER_SIZE
            .checked_add(image_size)
            .filter(|size| *size <= u32::MAX as usize)
            .ok_or_else(|| "The frozen capture is too large for BMP".to_string())?;
        let mut file = BufWriter::new(
            File::create(path).map_err(|error| format!("Failed to create '{path}': {error}"))?,
        );
        let mut header = Vec::with_capacity(BMP_HEADER_SIZE);
        header.extend_from_slice(b"BM");
        header.extend_from_slice(&(file_size as u32).to_le_bytes());
        header.extend_from_slice(&0u32.to_le_bytes());
        header.extend_from_slice(&(BMP_HEADER_SIZE as u32).to_le_bytes());
        header.extend_from_slice(&40u32.to_le_bytes());
        header.extend_from_slice(&(self.width as i32).to_le_bytes());
        header.extend_from_slice(&(-(self.height as i32)).to_le_bytes());
        header.extend_from_slice(&1u16.to_le_bytes());
        header.extend_from_slice(&32u16.to_le_bytes());
        header.extend_from_slice(&0u32.to_le_bytes());
        header.extend_from_slice(&(image_size as u32).to_le_bytes());
        header.extend_from_slice(&[0u8; 16]);
        file.write_all(&header)
            .map_err(|error| format!("Failed to write '{path}': {error}"))?;
        self.write_bands(stride, |_, _, pixels| {
            file.write_all(pixels)
                .map_err(|error| format!("Failed to write '{path}': {error}"))
        })?;
        file.flush()
            .map_err(|error| format!("Failed to write '{path}': {error}"))
    }

    fn write_png(&self, path: &str, stride: usize) -> Result<(), String> {
        write_png_with(path, self.width, self.height, |encoded_frame| {
            self.write_bands(stride, |rows, _, pixels| unsafe {
                encoded_frame
                    .WritePixels(rows, stride as u32, pixels)
                    .map_err(|error| format!("Failed to write the PNG frame: {error}"))
            })
        })
    }

    fn write_bands(
        &self,
        stride: usize,
        mut write: impl FnMut(u32, u32, &[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        let band_height = row_band_height(stride, self.height)?;
        let band_size = stride
            .checked_mul(band_height as usize)
            .ok_or_else(|| "The frozen capture band is too large".to_string())?;
        let mut band = Vec::new();
        band.try_reserve_exact(band_size)
            .map_err(|error| format!("Failed to allocate frozen capture band: {error}"))?;
        band.resize(band_size, 0);
        let mut top = 0u32;
        while top < self.height {
            let rows = row_band_height(stride, self.height - top)?;
            let bytes = stride * rows as usize;
            self.fill_rows(top, rows, &mut band[..bytes]);
            write(rows, top, &band[..bytes])?;
            top += rows;
        }
        Ok(())
    }

    fn fill_rows(&self, top: u32, rows: u32, pixels: &mut [u8]) {
        pixels.fill(0);
        let width = self.width as usize;
        let stride = width * BYTES_PER_PIXEL;
        for frame in self.frames.iter() {
            let Some(intersection) = intersect_rects(frame.bounds, self.bounds) else {
                continue;
            };
            let Some((left, source_top, right, source_bottom)) = crop_bounds(frame, intersection)
            else {
                continue;
            };
            let destination_x = (intersection.left - self.bounds.left) as usize;
            let destination_y = (intersection.top - self.bounds.top) as u32;
            let destination_width = (intersection.right - intersection.left) as usize;
            let destination_height = (intersection.bottom - intersection.top) as usize;
            let piece_width = (right - left) as usize;
            let piece_height = (source_bottom - source_top) as usize;
            let first_row = top.max(destination_y);
            let last_row = (top + rows).min(destination_y + destination_height as u32);
            if piece_width == destination_width && piece_height == destination_height {
                let row_bytes = destination_width * BYTES_PER_PIXEL;
                let frame_stride = frame.width as usize * BYTES_PER_PIXEL;
                let left_offset = left as usize * BYTES_PER_PIXEL;
                let dst_offset = destination_x * BYTES_PER_PIXEL;
                for y in first_row..last_row {
                    let source_y = source_top as usize + (y - destination_y) as usize;
                    let src_start = source_y * frame_stride + left_offset;
                    let dst_start = (y - top) as usize * stride + dst_offset;
                    pixels[dst_start..dst_start + row_bytes]
                        .copy_from_slice(&frame.pixels[src_start..src_start + row_bytes]);
                }
            } else {
                for y in first_row..last_row {
                    let relative_y = (y - destination_y) as usize;
                    let source_y =
                        source_top as usize + relative_y * piece_height / destination_height;
                    let output_row = (y - top) as usize * stride;
                    for x in 0..destination_width {
                        let source_x = left as usize + x * piece_width / destination_width;
                        let source_offset =
                            (source_y * frame.width as usize + source_x) * BYTES_PER_PIXEL;
                        let destination_offset = output_row + (destination_x + x) * BYTES_PER_PIXEL;
                        pixels[destination_offset..destination_offset + BYTES_PER_PIXEL]
                            .copy_from_slice(
                                &frame.pixels[source_offset..source_offset + BYTES_PER_PIXEL],
                            );
                    }
                }
            }
        }
        if let Some(mask) = &self.mask {
            let mask_stride = mask.width as usize * BYTES_PER_PIXEL;
            for y in 0..rows as usize {
                let mask_row = (top as usize + y) * mask_stride;
                let output_row = y * stride;
                for x in 0..width {
                    pixels[output_row + x * BYTES_PER_PIXEL + 3] =
                        mask.pixels[mask_row + x * BYTES_PER_PIXEL + 3];
                }
            }
        }
    }
}

fn scanline_stride(width: u32) -> Result<usize, String> {
    let stride = (width as usize)
        .checked_mul(BYTES_PER_PIXEL)
        .filter(|stride| *stride <= MAX_SCANLINE_BYTES)
        .ok_or_else(|| "The frozen capture row is too wide to encode".to_string())?;
    if stride > u32::MAX as usize {
        return Err("The frozen capture row is too wide to encode".to_string());
    }
    Ok(stride)
}

fn row_band_height(stride: usize, remaining_rows: u32) -> Result<u32, String> {
    if stride == 0 || stride > MAX_SCANLINE_BYTES {
        return Err("The frozen capture row is too wide to encode".to_string());
    }
    Ok(remaining_rows.min((ROW_BAND_BYTES / stride) as u32))
}

#[cfg(test)]
fn band_count(stride: usize, height: u32) -> Result<usize, String> {
    let rows = row_band_height(stride, height)?;
    Ok((height as usize).div_ceil(rows as usize))
}

fn validate_cached_composition_work(width: i32, height: i32) -> Result<(), String> {
    let pixels = (width as u64)
        .checked_mul(height as u64)
        .ok_or_else(|| "The frozen capture area is too large".to_string())?;
    if pixels > MAX_CACHED_COMPOSITION_PIXELS {
        return Err("The frozen capture area is too large to encode".to_string());
    }
    Ok(())
}

#[cfg(test)]
fn composite_frames<T: std::borrow::Borrow<DesktopFrame>>(
    frames: &[T],
    bounds: RECT,
) -> Result<DesktopFrame, String> {
    if !frames
        .iter()
        .any(|frame| intersect_rects(frame.borrow().bounds, bounds).is_some())
    {
        return Err("The capture area does not intersect the frozen displays".to_string());
    }

    let (width, height) = composition_dimensions(bounds)?;

    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "The frozen capture area is too large".to_string())?;
    let buffer_size = pixel_count
        .checked_mul(BYTES_PER_PIXEL)
        .ok_or_else(|| "The frozen capture area is too large".to_string())?;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(buffer_size)
        .map_err(|error| format!("Failed to allocate frozen capture buffer: {error}"))?;
    pixels.resize(buffer_size, 0);
    let mut copied = false;

    for frame in frames {
        let frame = frame.borrow();
        let Some(intersection) = intersect_rects(frame.bounds, bounds) else {
            continue;
        };
        let Some(piece) = crop(frame, intersection) else {
            continue;
        };

        let destination_x = intersection.left - bounds.left;
        let destination_y = intersection.top - bounds.top;
        let destination_width = rect_width(&intersection);
        let destination_height = rect_height(&intersection);

        for y in 0..destination_height {
            let source_y = y as usize * piece.height as usize / destination_height as usize;
            for x in 0..destination_width {
                let source_x = x as usize * piece.width as usize / destination_width as usize;
                let source_offset = (source_y * piece.width as usize + source_x) * BYTES_PER_PIXEL;
                let destination_offset = ((destination_y + y) as usize * width as usize
                    + (destination_x + x) as usize)
                    * BYTES_PER_PIXEL;
                pixels[destination_offset..destination_offset + BYTES_PER_PIXEL]
                    .copy_from_slice(&piece.pixels[source_offset..source_offset + BYTES_PER_PIXEL]);
            }
        }

        copied = true;
    }

    if !copied {
        return Err("The frozen displays do not cover the capture area".to_string());
    }

    Ok(DesktopFrame {
        bounds,
        width: width as u32,
        height: height as u32,
        pixels,
    })
}

fn composition_dimensions(bounds: RECT) -> Result<(i32, i32), String> {
    let width = rect_width(&bounds);
    let height = rect_height(&bounds);
    if width <= 0 || height <= 0 {
        return Err("The frozen capture area has invalid dimensions".to_string());
    }
    Ok((width, height))
}

fn crop_bounds_for_size(
    frame_bounds: RECT,
    frame_width: u32,
    frame_height: u32,
    bounds: RECT,
) -> Option<(i32, i32, i32, i32)> {
    let source_width = rect_width(&frame_bounds);
    let source_height = rect_height(&frame_bounds);
    if source_width <= 0 || source_height <= 0 {
        return None;
    }
    let scale_x = frame_width as f64 / source_width as f64;
    let scale_y = frame_height as f64 / source_height as f64;
    let left = scaled_offset(bounds.left, frame_bounds.left, scale_x, frame_width as i32);
    let top = scaled_offset(bounds.top, frame_bounds.top, scale_y, frame_height as i32);
    let right = scaled_offset(bounds.right, frame_bounds.left, scale_x, frame_width as i32);
    let bottom = scaled_offset(
        bounds.bottom,
        frame_bounds.top,
        scale_y,
        frame_height as i32,
    );
    (left < right && top < bottom).then_some((left, top, right, bottom))
}

fn crop_bounds(frame: &DesktopFrame, bounds: RECT) -> Option<(i32, i32, i32, i32)> {
    crop_bounds_for_size(frame.bounds, frame.width, frame.height, bounds)
}

fn intersect_rects(left: RECT, right: RECT) -> Option<RECT> {
    let intersection = RECT {
        left: left.left.max(right.left),
        top: left.top.max(right.top),
        right: left.right.min(right.right),
        bottom: left.bottom.min(right.bottom),
    };

    (intersection.left < intersection.right && intersection.top < intersection.bottom)
        .then_some(intersection)
}

pub fn write_image(frame: &DesktopFrame, path: &str) -> Result<(), String> {
    if path.to_ascii_lowercase().ends_with(".bmp") {
        return write_bmp(frame, path);
    }

    write_png(frame, path)
}

fn write_bmp(frame: &DesktopFrame, path: &str) -> Result<(), String> {
    let stride = frame.width as usize * BYTES_PER_PIXEL;
    let image_size = stride * frame.height as usize;
    let mut file = BufWriter::new(
        File::create(path).map_err(|error| format!("Failed to create '{path}': {error}"))?,
    );

    let file_size = (BMP_HEADER_SIZE + image_size) as u32;
    let mut header = Vec::with_capacity(BMP_HEADER_SIZE);
    header.extend_from_slice(b"BM");
    header.extend_from_slice(&file_size.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&(BMP_HEADER_SIZE as u32).to_le_bytes());
    header.extend_from_slice(&40u32.to_le_bytes());
    header.extend_from_slice(&(frame.width as i32).to_le_bytes());
    header.extend_from_slice(&(-(frame.height as i32)).to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&32u16.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&(image_size as u32).to_le_bytes());
    header.extend_from_slice(&[0u8; 16]);

    file.write_all(&header)
        .and_then(|_| file.write_all(&frame.pixels))
        .and_then(|_| file.flush())
        .map_err(|error| format!("Failed to write '{path}': {error}"))
}

fn write_png(frame: &DesktopFrame, path: &str) -> Result<(), String> {
    write_png_with(path, frame.width, frame.height, |encoded_frame| unsafe {
        encoded_frame
            .WritePixels(
                frame.height,
                frame.width * BYTES_PER_PIXEL as u32,
                &frame.pixels,
            )
            .map_err(|error| format!("Failed to write the PNG frame: {error}"))
    })
}

fn write_png_with(
    path: &str,
    width: u32,
    height: u32,
    write_pixels: impl FnOnce(&IWICBitmapFrameEncode) -> Result<(), String>,
) -> Result<(), String> {
    crate::trace::trace("write_png enter");
    // WIC encodes safely on the process MTA. The previous STA-per-worker
    // scheme deadlocked: an STA that never pumps messages blocks any WIC
    // call that needs cross-apartment work, leaving requests unanswered.
    crate::com::retain_process_mta()
        .map_err(|error| format!("Failed to initialize COM: {error}"))?;
    let _apartment = crate::com::MtaGuard::enter()
        .map_err(|error| format!("Failed to join the process MTA: {error}"))?;
    crate::trace::trace("write_png mta ok");

    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|error| format!("Failed to open the image encoder: {error}"))?;
    crate::trace::trace("write_png factory ok");

    let stream = unsafe { factory.CreateStream() }
        .map_err(|error| format!("Failed to open the image stream: {error}"))?;
    let wide_path = to_wide(path);
    unsafe {
        stream
            .InitializeFromFilename(PCWSTR(wide_path.as_ptr()), GENERIC_WRITE.0)
            .map_err(|error| format!("Failed to create '{path}': {error}"))?;
    }
    crate::trace::trace("write_png stream ok");

    let encoder = unsafe { factory.CreateEncoder(&GUID_ContainerFormatPng, null()) }
        .map_err(|error| format!("Failed to create the PNG encoder: {error}"))?;
    unsafe {
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|error| format!("Failed to initialize the PNG encoder: {error}"))?;
    }

    crate::trace::trace("write_png encoder created");
    let mut encoded_frame: Option<IWICBitmapFrameEncode> = None;
    unsafe {
        encoder
            .CreateNewFrame(&mut encoded_frame, null_mut())
            .map_err(|error| format!("Failed to create the PNG frame: {error}"))?;
    }
    let encoded_frame = encoded_frame.ok_or_else(|| "The PNG frame was not created".to_string())?;
    crate::trace::trace("write_png frame created");

    let mut format = GUID_WICPixelFormat32bppBGRA;
    unsafe {
        encoded_frame
            .Initialize(None)
            .map_err(|error| format!("Failed to initialize the PNG frame: {error}"))?;
        encoded_frame
            .SetSize(width, height)
            .map_err(|error| format!("Failed to size the PNG frame: {error}"))?;
        encoded_frame
            .SetPixelFormat(&mut format)
            .map_err(|error| format!("Failed to configure the PNG frame: {error}"))?;
    }
    crate::trace::trace("write_png writing pixels");
    write_pixels(&encoded_frame)?;
    crate::trace::trace("write_png committing");
    unsafe {
        encoded_frame
            .Commit()
            .map_err(|error| format!("Failed to commit the PNG frame: {error}"))?;
        encoder
            .Commit()
            .map_err(|error| format!("Failed to save '{path}': {error}"))?;
    }
    crate::trace::trace("write_png done");

    Ok(())
}

struct CachedStaging {
    width: u32,
    height: u32,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    texture: ID3D11Texture2D,
}

struct CaptureDevice {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
    staging: Option<CachedStaging>,
}

unsafe impl Send for CaptureDevice {}

impl CaptureDevice {
    fn create() -> Result<Self, String> {
        let (device, context) = create_d3d_device(D3D_DRIVER_TYPE_HARDWARE)
            .or_else(|_| create_d3d_device(D3D_DRIVER_TYPE_WARP))?;
        let dxgi_device: IDXGIDevice = device
            .cast()
            .map_err(|error| format!("Failed to access the graphics device: {error}"))?;
        let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }
            .map_err(|error| format!("Failed to create the capture device: {error}"))?;
        let winrt: IDirect3DDevice = inspectable
            .cast()
            .map_err(|error| format!("Failed to access the capture device: {error}"))?;

        Ok(CaptureDevice {
            device,
            context,
            winrt,
            staging: None,
        })
    }

    fn staging_texture(
        &mut self,
        descriptor: &D3D11_TEXTURE2D_DESC,
    ) -> Result<ID3D11Texture2D, String> {
        if let Some(cached) = &self.staging
            && cached.width == descriptor.Width
            && cached.height == descriptor.Height
            && cached.format == descriptor.Format
        {
            return Ok(cached.texture.clone());
        }
        let staging_descriptor = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            ..*descriptor
        };
        let mut created = None;
        unsafe {
            self.device
                .CreateTexture2D(&staging_descriptor, None, Some(&mut created))
                .map_err(|error| format!("Failed to prepare the capture buffer: {error}"))?;
        }
        let texture = created.ok_or_else(|| "The capture buffer was not created".to_string())?;
        self.staging = Some(CachedStaging {
            width: descriptor.Width,
            height: descriptor.Height,
            format: descriptor.Format,
            texture: texture.clone(),
        });
        Ok(texture)
    }

    fn trim(&mut self) {
        self.staging = None;
        unsafe {
            self.context.ClearState();
            self.context.Flush();
            if let Ok(dxgi_device) = self.device.cast::<IDXGIDevice3>() {
                dxgi_device.Trim();
            }
        }
    }
}

fn capture_devices() -> &'static Mutex<HashMap<isize, Arc<Mutex<CaptureDevice>>>> {
    static DEVICES: OnceLock<Mutex<HashMap<isize, Arc<Mutex<CaptureDevice>>>>> = OnceLock::new();
    DEVICES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn release_cached_staging_textures() {
    let devices: Vec<Arc<Mutex<CaptureDevice>>> = capture_devices()
        .lock()
        .map(|devices| devices.values().cloned().collect())
        .unwrap_or_default();
    for device in devices {
        if let Ok(mut device) = device.try_lock() {
            device.staging = None;
        }
    }
}

fn trim_cached_capture_resources() {
    let devices: Vec<Arc<Mutex<CaptureDevice>>> = capture_devices()
        .lock()
        .map(|devices| devices.values().cloned().collect())
        .unwrap_or_default();
    for device in devices {
        if let Ok(mut device) = device.try_lock() {
            device.trim();
        }
    }
    reclaim_idle_memory();
}

struct IdleCleanup {
    state: Mutex<IdleCleanupState>,
    wake: Condvar,
}

struct IdleCleanupState {
    deadline: Option<std::time::Instant>,
    worker_running: bool,
}

fn idle_cleanup() -> &'static IdleCleanup {
    static CLEANUP: OnceLock<IdleCleanup> = OnceLock::new();
    CLEANUP.get_or_init(|| IdleCleanup {
        state: Mutex::new(IdleCleanupState {
            deadline: None,
            worker_running: false,
        }),
        wake: Condvar::new(),
    })
}

fn schedule_idle_cleanup() {
    schedule_idle_cleanup_after(IDLE_CAPTURE_TRIM_DELAY);
}

fn schedule_idle_cleanup_after(delay: Duration) {
    let cleanup = idle_cleanup();
    let mut state = cleanup
        .state
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    state.deadline = Some(std::time::Instant::now() + delay);
    cleanup.wake.notify_all();
    if state.worker_running {
        return;
    }
    state.worker_running = true;
    drop(state);

    let spawned = std::thread::Builder::new()
        .name("capture-idle-reaper".into())
        .spawn(move || run_idle_cleanup_worker(cleanup));
    if spawned.is_err() {
        let mut state = cleanup
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.worker_running = false;
    }
}

fn run_idle_cleanup_worker(cleanup: &IdleCleanup) {
    let mut state = cleanup
        .state
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    loop {
        let Some(deadline) = state.deadline else {
            state.worker_running = false;
            return;
        };
        let now = std::time::Instant::now();
        if now < deadline {
            let remaining = deadline - now;
            let (next_state, _) = cleanup
                .wake
                .wait_timeout(state, remaining)
                .unwrap_or_else(|error| error.into_inner());
            state = next_state;
            continue;
        }
        state.deadline = None;
        let has_frozen = frozen_frames()
            .lock()
            .map(|frames| !frames.is_empty())
            .unwrap_or(false);
        if has_frozen {
            state.worker_running = false;
            return;
        }
        drop(state);
        trim_cached_capture_resources();
        state = cleanup
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.deadline.is_none() {
            state.worker_running = false;
            return;
        }
    }
}

fn cached_capture_device(monitor_handle: isize) -> Option<Arc<Mutex<CaptureDevice>>> {
    if let Ok(devices) = capture_devices().lock()
        && let Some(device) = devices.get(&monitor_handle)
    {
        return Some(Arc::clone(device));
    }

    let device = Arc::new(Mutex::new(CaptureDevice::create().ok()?));
    capture_devices()
        .lock()
        .ok()?
        .insert(monitor_handle, Arc::clone(&device));
    Some(device)
}

fn evict_capture_device(monitor_handle: isize) {
    if let Ok(mut devices) = capture_devices().lock() {
        devices.remove(&monitor_handle);
    }
}

fn prune_capture_devices(targets: &[MonitorEntry]) {
    if let Ok(mut devices) = capture_devices().lock() {
        devices.retain(|handle, _| targets.iter().any(|entry| entry.handle == *handle));
    }
}

fn with_cached_device<T>(
    monitor: &MonitorEntry,
    capture: impl FnOnce(&mut CaptureDevice, &MonitorEntry) -> Result<T, String>,
) -> Result<T, String> {
    let device = cached_capture_device(monitor.handle)
        .ok_or_else(|| "Failed to create the capture device".to_string())?;
    let captured = device
        .lock()
        .map_err(|_| "The capture device is unavailable".to_string())
        .and_then(|mut device| capture(&mut device, monitor));

    if captured.is_err() {
        evict_capture_device(monitor.handle);
    }
    schedule_idle_cleanup();
    captured
}

fn frozen_frames() -> &'static Mutex<Arc<[Arc<DesktopFrame>]>> {
    static FROZEN: OnceLock<Mutex<Arc<[Arc<DesktopFrame>]>>> = OnceLock::new();
    FROZEN.get_or_init(|| Mutex::new(Arc::from([])))
}

fn ensure_multithreaded_apartment() {
    static APARTMENT: OnceLock<bool> = OnceLock::new();

    APARTMENT.get_or_init(|| unsafe { CoIncrementMTAUsage() }.is_ok());
}

struct CaptureGate {
    active: Mutex<Option<u64>>,
    ready: Condvar,
    next_token: AtomicU64,
}

impl CaptureGate {
    fn acquire(&'static self, token: u64, cancelled: &AtomicBool) -> Option<CapturePermit> {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());

        loop {
            if cancelled.load(Ordering::Acquire) {
                return None;
            }

            if active.is_none() {
                *active = Some(token);
                return Some(CapturePermit { gate: self, token });
            }

            active = self
                .ready
                .wait(active)
                .unwrap_or_else(|error| error.into_inner());
        }
    }

    fn cancel(&self, token: u64, cancelled: &AtomicBool) {
        cancelled.store(true, Ordering::Release);

        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if *active == Some(token) {
            *active = None;
        }
        self.ready.notify_all();
    }

    fn release(&self, token: u64) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if *active != Some(token) {
            return;
        }

        *active = None;
        self.ready.notify_all();
    }
}

struct CapturePermit {
    gate: &'static CaptureGate,
    token: u64,
}

impl Drop for CapturePermit {
    fn drop(&mut self) {
        self.gate.release(self.token);
    }
}

fn capture_gate() -> &'static CaptureGate {
    static GATE: OnceLock<CaptureGate> = OnceLock::new();
    GATE.get_or_init(|| CaptureGate {
        active: Mutex::new(None),
        ready: Condvar::new(),
        next_token: AtomicU64::new(1),
    })
}

fn run_isolated<T: Send + 'static>(
    timeout: Duration,
    job: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    ensure_multithreaded_apartment();

    let gate = capture_gate();
    let token = gate.next_token.fetch_add(1, Ordering::Relaxed);
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_cancelled = Arc::clone(&cancelled);
    let (sender, receiver) = channel();
    std::thread::Builder::new()
        .spawn(move || {
            let Some(_permit) = gate.acquire(token, &worker_cancelled) else {
                return;
            };
            if worker_cancelled.load(Ordering::Acquire) {
                return;
            }
            let _ = sender.send(job());
        })
        .ok()?;

    match receiver.recv_timeout(timeout) {
        Ok(result) => Some(result),
        Err(_) => {
            gate.cancel(token, &cancelled);
            None
        }
    }
}

fn capture_interop() -> Result<IGraphicsCaptureItemInterop, String> {
    if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
        return Err("Windows Graphics Capture is not available on this system".to_string());
    }

    factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(|error| format!("Failed to open the capture factory: {error}"))
}

fn capture_monitor_region(
    device: &mut CaptureDevice,
    monitor: &MonitorEntry,
    transfer: Option<&DisplayTransfer>,
    crop_target: Option<RECT>,
) -> Result<DesktopFrame, String> {
    let interop = capture_interop()?;
    let handle = HMONITOR(monitor.handle as *mut c_void);
    let item = unsafe { interop.CreateForMonitor(handle) }
        .map_err(|error| format!("Failed to open display capture: {error}"))?;

    capture_item(device, &item, monitor.rect, crop_target, transfer, false)
}

pub(crate) fn capture_timing_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("PORATAKE_CAPTURE_TIMING").is_some())
}

fn log_capture_timing<F, T>(phase: &str, job: F) -> T
where
    F: FnOnce() -> T,
{
    if !capture_timing_enabled() {
        return job();
    }
    let start = std::time::Instant::now();
    let result = job();
    eprintln!("[capture-timing] {phase}={:?}", start.elapsed());
    result
}

fn capture_item(
    device: &mut CaptureDevice,
    item: &GraphicsCaptureItem,
    bounds: RECT,
    crop_target: Option<RECT>,
    transfer: Option<&DisplayTransfer>,
    preserve_alpha: bool,
) -> Result<DesktopFrame, String> {
    let format = capture_pixel_format(transfer);

    let frame = grab_frame(device, item, format)?;
    let captured = log_capture_timing("read", || {
        read_pixels(
            device,
            &frame,
            bounds,
            crop_target,
            transfer,
            preserve_alpha,
        )
    });

    let (width, height, pixels) = captured?;
    Ok(DesktopFrame {
        bounds: crop_target.unwrap_or(bounds),
        width,
        height,
        pixels,
    })
}

fn grab_frame(
    device: &CaptureDevice,
    item: &GraphicsCaptureItem,
    format: DirectXPixelFormat,
) -> Result<Direct3D11CaptureFrame, String> {
    let setup_start = std::time::Instant::now();
    let size = item
        .Size()
        .map_err(|error| format!("Failed to read the capture size: {error}"))?;
    if size.Width <= 0 || size.Height <= 0 {
        return Err("The capture target has no visible area".to_string());
    }

    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &device.winrt,
        format,
        FRAME_POOL_SIZE,
        size,
    )
    .map_err(|error| format!("Failed to create the capture frame pool: {error}"))?;
    struct GrabGuard<'a> {
        pool: &'a Direct3D11CaptureFramePool,
        session: Option<GraphicsCaptureSession>,
        token: Option<i64>,
    }
    impl Drop for GrabGuard<'_> {
        fn drop(&mut self) {
            if let Some(session) = self.session.take() {
                let _ = session.Close();
            }
            if let Some(token) = self.token.take() {
                let _ = self.pool.RemoveFrameArrived(token);
            }
            let _ = self.pool.Close();
        }
    }
    let mut guard = GrabGuard {
        pool: &pool,
        session: None,
        token: None,
    };
    let session = pool
        .CreateCaptureSession(item)
        .map_err(|error| format!("Failed to create the capture session: {error}"))?;
    guard.session = Some(session.clone());
    let _ = session.SetIsCursorCaptureEnabled(false);
    let _ = session.SetIsBorderRequired(false);

    let (sender, receiver) = channel();
    let handler =
        TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |source, _| {
            let Some(source) = source.as_ref() else {
                return Ok(());
            };
            if let Ok(frame) = source.TryGetNextFrame() {
                let _ = sender.send(frame);
            }
            Ok(())
        });
    let token = pool
        .FrameArrived(&handler)
        .map_err(|error| format!("Failed to subscribe to captured frames: {error}"))?;
    guard.token = Some(token);

    if capture_timing_enabled() {
        eprintln!("[capture-timing] setup={:?}", setup_start.elapsed());
    }

    let captured = session
        .StartCapture()
        .map_err(|error| format!("Failed to start the capture: {error}"))
        .and_then(|_| {
            log_capture_timing("frame", || {
                receiver
                    .recv_timeout(FRAME_TIMEOUT)
                    .map_err(|_| "Timed out while waiting for the screen contents".to_string())
            })
        });

    drop(receiver);
    drop(guard);
    captured
}

pub(crate) struct LinearFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<f32>,
}

pub(crate) fn capture_window_linear(window: HWND) -> Result<LinearFrame, String> {
    ensure_multithreaded_apartment();

    let mut device = CaptureDevice::create()?;
    let interop = capture_interop()?;
    let item = unsafe { interop.CreateForWindow(window) }
        .map_err(|error| format!("Failed to open window capture: {error}"))?;
    let frame = grab_frame(&device, &item, DirectXPixelFormat::R16G16B16A16Float)?;
    let captured = read_linear_pixels(&mut device, &frame);
    device.trim();
    captured
}

fn map_frame<T>(
    device: &mut CaptureDevice,
    frame: &Direct3D11CaptureFrame,
    read: impl FnOnce(&D3D11_TEXTURE2D_DESC, &D3D11_MAPPED_SUBRESOURCE) -> Result<T, String>,
) -> Result<T, String> {
    let surface = frame
        .Surface()
        .map_err(|error| format!("Failed to access the captured surface: {error}"))?;
    let access: IDirect3DDxgiInterfaceAccess = surface
        .cast()
        .map_err(|error| format!("Failed to access the captured surface: {error}"))?;
    let source: ID3D11Texture2D = unsafe { access.GetInterface() }
        .map_err(|error| format!("Failed to access the captured texture: {error}"))?;

    let mut descriptor = D3D11_TEXTURE2D_DESC::default();
    unsafe { source.GetDesc(&mut descriptor) };
    if descriptor.Width == 0 || descriptor.Height == 0 {
        return Err("The capture target has no visible area".to_string());
    }

    let staging = device.staging_texture(&descriptor)?;
    let source_resource: ID3D11Resource = source
        .cast()
        .map_err(|error| format!("Failed to access the captured texture: {error}"))?;
    let target_resource: ID3D11Resource = staging
        .cast()
        .map_err(|error| format!("Failed to access the capture buffer: {error}"))?;
    unsafe {
        device
            .context
            .CopyResource(&target_resource, &source_resource);
    }

    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        device
            .context
            .Map(&target_resource, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|error| format!("Failed to read the capture buffer: {error}"))?;
    }

    let result = read(&descriptor, &mapped);

    unsafe {
        device.context.Unmap(&target_resource, 0);
    }

    result
}

fn read_linear_pixels(
    device: &mut CaptureDevice,
    frame: &Direct3D11CaptureFrame,
) -> Result<LinearFrame, String> {
    map_frame(device, frame, |descriptor, mapped| {
        if mapped.pData.is_null() {
            return Err("Mapped capture buffer pointer is null".to_string());
        }
        let width = descriptor.Width as usize;
        let height = descriptor.Height as usize;
        let pitch = mapped.RowPitch as usize;
        let source_len = pitch
            .checked_mul(height)
            .ok_or_else(|| "Captured frame size overflowed".to_string())?;
        let source = unsafe { std::slice::from_raw_parts(mapped.pData as *const u8, source_len) };
        let pixel_values = width
            .checked_mul(height)
            .and_then(|count| count.checked_mul(4))
            .ok_or_else(|| "Captured frame size overflowed".to_string())?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(pixel_values)
            .map_err(|_| "Not enough memory to read the captured window".to_string())?;

        for row in 0..height {
            for x in 0..width {
                let offset = row * pitch + x * HDR_BYTES_PER_PIXEL;
                let channels = &source[offset..offset + HDR_BYTES_PER_PIXEL];
                pixels.extend_from_slice(&[
                    half_to_f32(u16::from_le_bytes([channels[0], channels[1]])),
                    half_to_f32(u16::from_le_bytes([channels[2], channels[3]])),
                    half_to_f32(u16::from_le_bytes([channels[4], channels[5]])),
                    half_to_f32(u16::from_le_bytes([channels[6], channels[7]])),
                ]);
            }
        }

        Ok(LinearFrame {
            width: descriptor.Width,
            height: descriptor.Height,
            pixels,
        })
    })
}

fn read_pixels(
    device: &mut CaptureDevice,
    frame: &Direct3D11CaptureFrame,
    bounds: RECT,
    crop_target: Option<RECT>,
    transfer: Option<&DisplayTransfer>,
    preserve_alpha: bool,
) -> Result<(u32, u32, Vec<u8>), String> {
    map_frame(device, frame, |descriptor, mapped| {
        let region = match crop_target {
            Some(target) => {
                let (left, top, right, bottom) =
                    crop_bounds_for_size(bounds, descriptor.Width, descriptor.Height, target)
                        .ok_or_else(|| {
                            "The capture area is outside the display bounds".to_string()
                        })?;
                (left as usize, top as usize, right as usize, bottom as usize)
            }
            None => (0, 0, descriptor.Width as usize, descriptor.Height as usize),
        };

        let pixels = convert_pixels_region(mapped, region, transfer, preserve_alpha);
        let width = (region.2 - region.0) as u32;
        let height = (region.3 - region.1) as u32;
        pixels.map(|pixels| (width, height, pixels))
    })
}

#[cfg(test)]
fn convert_pixels(
    mapped: &D3D11_MAPPED_SUBRESOURCE,
    width: usize,
    height: usize,
    transfer: Option<&DisplayTransfer>,
    preserve_alpha: bool,
) -> Result<Vec<u8>, String> {
    convert_pixels_region(mapped, (0, 0, width, height), transfer, preserve_alpha)
}

fn convert_pixels_region(
    mapped: &D3D11_MAPPED_SUBRESOURCE,
    region: (usize, usize, usize, usize),
    transfer: Option<&DisplayTransfer>,
    preserve_alpha: bool,
) -> Result<Vec<u8>, String> {
    let (left, top, right, bottom) = region;
    let width = right - left;
    let height = bottom - top;
    let stride = width * BYTES_PER_PIXEL;
    let pitch = mapped.RowPitch as usize;
    if mapped.pData.is_null() {
        return Err("Mapped capture buffer pointer is null".to_string());
    }
    let source_len = pitch
        .checked_mul(bottom)
        .ok_or_else(|| "Captured frame size overflowed".to_string())?;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(stride * height)
        .map_err(|_| "Not enough memory to read the screen contents".to_string())?;

    let source = unsafe { std::slice::from_raw_parts(mapped.pData as *const u8, source_len) };

    let Some(transfer) = transfer else {
        let row_left = left * BYTES_PER_PIXEL;
        for row in top..bottom {
            let start = row * pitch + row_left;
            pixels.extend_from_slice(&source[start..start + stride]);
        }
        if !preserve_alpha {
            for pixel in pixels.as_chunks_mut::<BYTES_PER_PIXEL>().0 {
                pixel[3] = u8::MAX;
            }
        }
        return Ok(pixels);
    };

    pixels.resize(stride * height, 0);
    let row_left = left * HDR_BYTES_PER_PIXEL;
    let row_hdr_bytes = width * HDR_BYTES_PER_PIXEL;
    for (out_row, row) in (top..bottom).enumerate() {
        let start = row * pitch + row_left;
        let source_row = &source[start..start + row_hdr_bytes];
        let target_row = &mut pixels[out_row * stride..(out_row + 1) * stride];

        for (channels, pixel) in source_row
            .as_chunks::<HDR_BYTES_PER_PIXEL>()
            .0
            .iter()
            .zip(target_row.as_chunks_mut::<BYTES_PER_PIXEL>().0)
        {
            let [red, green, blue] = transfer.encode(
                half_to_f32(u16::from_le_bytes([channels[0], channels[1]])),
                half_to_f32(u16::from_le_bytes([channels[2], channels[3]])),
                half_to_f32(u16::from_le_bytes([channels[4], channels[5]])),
            );
            pixel[0] = blue;
            pixel[1] = green;
            pixel[2] = red;
            pixel[3] = if preserve_alpha {
                (half_to_f32(u16::from_le_bytes([channels[6], channels[7]])).clamp(0.0, 1.0)
                    * u8::MAX as f32)
                    .round() as u8
            } else {
                u8::MAX
            };
        }
    }

    Ok(pixels)
}

fn half_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) as u32) << 31;
    let exponent = ((bits >> 10) & 0x1f) as u32;
    let mantissa = (bits & 0x3ff) as u32;

    let value = match exponent {
        0 if mantissa == 0 => 0,
        0 => {
            let mut exponent = 127 - 15 + 1;
            let mut mantissa = mantissa;
            while mantissa & 0x400 == 0 {
                mantissa <<= 1;
                exponent -= 1;
            }
            (exponent << 23) | ((mantissa & 0x3ff) << 13)
        }
        0x1f => 0x7f80_0000 | (mantissa << 13),
        _ => ((exponent + 112) << 23) | (mantissa << 13),
    };

    f32::from_bits(sign | value)
}

#[cfg(test)]
pub fn crop(frame: &DesktopFrame, bounds: RECT) -> Option<DesktopFrame> {
    let source_width = rect_width(&frame.bounds);
    let source_height = rect_height(&frame.bounds);
    if source_width <= 0 || source_height <= 0 {
        return None;
    }

    let scale_x = frame.width as f64 / source_width as f64;
    let scale_y = frame.height as f64 / source_height as f64;
    let left = scaled_offset(bounds.left, frame.bounds.left, scale_x, frame.width as i32);
    let top = scaled_offset(bounds.top, frame.bounds.top, scale_y, frame.height as i32);
    let right = scaled_offset(bounds.right, frame.bounds.left, scale_x, frame.width as i32);
    let bottom = scaled_offset(
        bounds.bottom,
        frame.bounds.top,
        scale_y,
        frame.height as i32,
    );

    let width = (right - left) as usize;
    let height = (bottom - top) as usize;
    if width == 0 || height == 0 {
        return None;
    }

    let stride = width * BYTES_PER_PIXEL;
    let source_stride = frame.width as usize * BYTES_PER_PIXEL;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(stride * height).ok()?;

    for row in 0..height {
        let offset = (top as usize + row) * source_stride + left as usize * BYTES_PER_PIXEL;
        pixels.extend_from_slice(&frame.pixels[offset..offset + stride]);
    }

    Some(DesktopFrame {
        bounds,
        width: width as u32,
        height: height as u32,
        pixels,
    })
}

#[cfg(test)]
fn apply_alpha_mask(frame: &mut DesktopFrame, mask: &DesktopFrame) -> bool {
    if frame.width != mask.width || frame.height != mask.height {
        return false;
    }

    for (pixel, mask_pixel) in frame
        .pixels
        .as_chunks_mut::<BYTES_PER_PIXEL>()
        .0
        .iter_mut()
        .zip(mask.pixels.as_chunks::<BYTES_PER_PIXEL>().0)
    {
        pixel[3] = mask_pixel[3];
    }

    true
}

fn capture_with_gdi(bounds: RECT) -> Option<DesktopFrame> {
    let width = rect_width(&bounds);
    let height = rect_height(&bounds);
    if width <= 0 || height <= 0 {
        return None;
    }

    let stride = (width as usize).checked_mul(BYTES_PER_PIXEL)?;
    let byte_len = stride.checked_mul(height as usize)?;
    let size_image = u32::try_from(byte_len).ok()?;
    let info = bitmap_info(width, height, size_image);
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(byte_len).ok()?;

    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return None;
        }

        let memory_dc = CreateCompatibleDC(Some(screen_dc));
        if memory_dc.is_invalid() {
            let _ = ReleaseDC(None, screen_dc);
            return None;
        }
        let mut bits: *mut c_void = null_mut();
        let bitmap =
            CreateDIBSection(Some(screen_dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok();

        let captured = match (bitmap, bits.is_null()) {
            (Some(bitmap), false) => {
                let previous = SelectObject(memory_dc, bitmap.into());
                let copied = BitBlt(
                    memory_dc,
                    0,
                    0,
                    width,
                    height,
                    Some(screen_dc),
                    bounds.left,
                    bounds.top,
                    SRCCOPY | CAPTUREBLT,
                )
                .is_ok();

                if copied {
                    let _ = GdiFlush();
                    pixels
                        .extend_from_slice(std::slice::from_raw_parts(bits as *const u8, byte_len));
                }

                SelectObject(memory_dc, previous);
                let _ = DeleteObject(bitmap.into());
                copied
            }
            (Some(bitmap), true) => {
                let _ = DeleteObject(bitmap.into());
                false
            }
            _ => false,
        };

        let _ = DeleteDC(memory_dc);
        ReleaseDC(None, screen_dc);

        if !captured {
            return None;
        }
    }

    for pixel in pixels.as_chunks_mut::<BYTES_PER_PIXEL>().0 {
        pixel[3] = u8::MAX;
    }

    Some(DesktopFrame {
        bounds,
        width: width as u32,
        height: height as u32,
        pixels,
    })
}

fn scaled_offset(coordinate: i32, origin: i32, scale: f64, limit: i32) -> i32 {
    ((i64::from(coordinate) - i64::from(origin)) as f64 * scale)
        .round()
        .clamp(0.0, f64::from(limit)) as i32
}

fn center_of(rect: RECT) -> POINT {
    POINT {
        x: ((i64::from(rect.left) + i64::from(rect.right)) / 2) as i32,
        y: ((i64::from(rect.top) + i64::from(rect.bottom)) / 2) as i32,
    }
}

fn monitor_for_rect(bounds: RECT) -> Option<MonitorEntry> {
    let handle = unsafe { MonitorFromPoint(center_of(bounds), MONITOR_DEFAULTTONEAREST) };
    monitors()
        .into_iter()
        .find(|entry| entry.handle == handle.0 as isize)
}

fn create_d3d_device(
    driver: D3D_DRIVER_TYPE,
) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let mut device = None;
    let mut context = None;

    unsafe {
        D3D11CreateDevice(
            None::<&IDXGIAdapter>,
            driver,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|error| format!("Failed to create the graphics device: {error}"))?;
    }

    let device = device.ok_or_else(|| "The graphics device was not created".to_string())?;
    let context = context.ok_or_else(|| "The graphics context was not created".to_string())?;
    Ok((device, context))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_png_from_a_fresh_worker_apartment() {
        let path = std::env::temp_dir().join(format!(
            "poratake-wic-worker-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .expect("reserve PNG path");
        let worker_path = path.clone();
        std::thread::spawn(move || {
            write_png(
                &DesktopFrame {
                    bounds: RECT::default(),
                    width: 1,
                    height: 1,
                    pixels: vec![0, 0, 0, 255],
                },
                worker_path.to_string_lossy().as_ref(),
            )
        })
        .join()
        .expect("worker")
        .expect("PNG write");

        let bytes = std::fs::read(&path).expect("PNG file");
        let _ = std::fs::remove_file(path);
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    }

    fn frame(width: u32, height: u32, fill: u8) -> DesktopFrame {
        DesktopFrame {
            bounds: RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            },
            width,
            height,
            pixels: vec![fill; (width * height) as usize * BYTES_PER_PIXEL],
        }
    }

    fn patterned_frame(bounds: RECT, width: u32, height: u32, seed: u8) -> DesktopFrame {
        let mut pixels = Vec::with_capacity(width as usize * height as usize * BYTES_PER_PIXEL);
        for y in 0..height {
            for x in 0..width {
                pixels.extend_from_slice(&[
                    seed.wrapping_add(x as u8),
                    seed.wrapping_add(y as u8),
                    seed.wrapping_add(x.wrapping_mul(7) as u8),
                    255,
                ]);
            }
        }
        DesktopFrame {
            bounds,
            width,
            height,
            pixels,
        }
    }

    fn test_composition(frames: Vec<DesktopFrame>, bounds: RECT) -> FrozenComposition {
        let (width, height) = composition_dimensions(bounds).unwrap();
        FrozenComposition {
            frames: frames.into_iter().map(Arc::new).collect(),
            bounds,
            width: width as u32,
            height: height as u32,
            mask: None,
        }
    }

    #[test]
    fn streamed_frozen_rows_match_composition_for_scaled_overlapping_frames_and_padding() {
        let frames = vec![
            patterned_frame(
                RECT {
                    left: -2,
                    top: -1,
                    right: 2,
                    bottom: 2,
                },
                8,
                6,
                10,
            ),
            patterned_frame(
                RECT {
                    left: 1,
                    top: 0,
                    right: 4,
                    bottom: 2,
                },
                3,
                2,
                100,
            ),
        ];
        let bounds = RECT {
            left: -3,
            top: -2,
            right: 5,
            bottom: 3,
        };
        let expected = composite_frames(&frames, bounds).unwrap();
        let composition = test_composition(frames, bounds);
        let mut actual = vec![0; expected.pixels.len()];
        composition.fill_rows(0, composition.height, &mut actual);
        assert_eq!(actual, expected.pixels);
    }

    #[test]
    fn streamed_frozen_rows_apply_only_a_matching_window_alpha_mask() {
        let bounds = RECT {
            left: -1,
            top: 0,
            right: 2,
            bottom: 2,
        };
        let mut composition = test_composition(vec![patterned_frame(bounds, 3, 2, 20)], bounds);
        let mut mask = frame(3, 2, 0);
        for (index, pixel) in mask
            .pixels
            .as_chunks_mut::<BYTES_PER_PIXEL>()
            .0
            .iter_mut()
            .enumerate()
        {
            pixel[3] = [0, 128, 255, 64, 192, 32][index];
        }
        let mut expected = composite_frames(&composition.frames, bounds).unwrap();
        assert!(apply_alpha_mask(&mut expected, &mask));
        composition.set_alpha_mask(mask);
        let mut actual = vec![0; expected.pixels.len()];
        composition.fill_rows(0, composition.height, &mut actual);
        assert_eq!(actual, expected.pixels);

        let mut mismatched = test_composition(vec![patterned_frame(bounds, 3, 2, 20)], bounds);
        mismatched.set_alpha_mask(frame(1, 1, 0));
        let mut without_mask = vec![0; expected.pixels.len()];
        mismatched.fill_rows(0, mismatched.height, &mut without_mask);
        assert_eq!(
            without_mask,
            composite_frames(&mismatched.frames, bounds).unwrap().pixels
        );
    }

    #[test]
    fn frozen_scanline_bands_stay_within_the_scratch_budget() {
        let stride = scanline_stride(17_000).unwrap();
        let rows = row_band_height(stride, 10_000).unwrap();
        let virtual_height = i32::MAX as u32;
        assert!(rows > 1);
        assert!(stride * rows as usize <= ROW_BAND_BYTES);
        assert!(virtual_height > rows);
        assert!(
            stride * row_band_height(stride, virtual_height).unwrap() as usize <= ROW_BAND_BYTES
        );
        assert_eq!(row_band_height(ROW_BAND_BYTES, 10).unwrap(), 1);
        assert!(scanline_stride((ROW_BAND_BYTES / BYTES_PER_PIXEL + 1) as u32).is_err());
    }

    #[test]
    fn cached_composition_pixel_limit_preserves_large_display_layouts() {
        let eight_8k_displays_with_padding = (8 * 7_680 + 3_000, 4_320 + 2_000);
        assert!(
            validate_cached_composition_work(
                eight_8k_displays_with_padding.0,
                eight_8k_displays_with_padding.1,
            )
            .is_ok()
        );
        assert!(scanline_stride(eight_8k_displays_with_padding.0 as u32).is_ok());

        let sixteen_4k_displays = (16 * 3_840, 2_160);
        assert!(
            validate_cached_composition_work(sixteen_4k_displays.0, sixteen_4k_displays.1).is_ok()
        );
    }

    #[test]
    fn cached_composition_pixel_limit_rejects_one_pixel_over_without_allocating() {
        assert!(validate_cached_composition_work(1, MAX_CACHED_COMPOSITION_PIXELS as i32).is_ok());
        let height = MAX_CACHED_COMPOSITION_PIXELS as i32 + 1;
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 1,
            bottom: height,
        };
        let (width, height) = composition_dimensions(bounds).unwrap();
        assert_eq!(
            validate_cached_composition_work(width, height).unwrap_err(),
            "The frozen capture area is too large to encode"
        );
    }

    #[test]
    fn tall_narrow_compositions_keep_band_count_and_scratch_bounded() {
        let stride = scanline_stride(1).unwrap();
        assert_eq!(
            band_count(stride, MAX_CACHED_COMPOSITION_PIXELS as u32).unwrap(),
            512
        );
        assert!(stride * row_band_height(stride, u32::MAX).unwrap() as usize <= ROW_BAND_BYTES);
    }

    #[test]
    fn streamed_mask_matches_contiguous_pixels_across_band_boundary() {
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 1024,
            bottom: 1025,
        };
        let mut composition = test_composition(vec![frame(1024, 1025, 7)], bounds);
        let mut mask = frame(1024, 1025, 0);
        for pixel in mask.pixels[1023 * 1024 * BYTES_PER_PIXEL..1024 * 1024 * BYTES_PER_PIXEL]
            .as_chunks_mut::<BYTES_PER_PIXEL>()
            .0
        {
            pixel[3] = 128;
        }
        for pixel in mask.pixels[1024 * 1024 * BYTES_PER_PIXEL..]
            .as_chunks_mut::<BYTES_PER_PIXEL>()
            .0
        {
            pixel[3] = 255;
        }
        let mut expected = composite_frames(&composition.frames, bounds).unwrap();
        assert!(apply_alpha_mask(&mut expected, &mask));
        composition.set_alpha_mask(mask);
        let mut actual = Vec::with_capacity(expected.pixels.len());
        let mut calls = 0;
        composition
            .write_bands(
                scanline_stride(composition.width).unwrap(),
                |_, top, pixels| {
                    assert_eq!(top, actual.len() as u32 / (composition.width * 4));
                    calls += 1;
                    actual.extend_from_slice(pixels);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(actual, expected.pixels);
    }

    #[test]
    fn frozen_bmp_rejects_unrepresentable_file_size_before_creating_output() {
        let path = std::env::temp_dir().join(format!(
            "poratake-frozen-oversized-{}-{}.bmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let composition = FrozenComposition {
            frames: Arc::from([]),
            bounds: RECT::default(),
            width: 1,
            height: i32::MAX as u32,
            mask: None,
        };
        let error = composition
            .write_image(path.to_string_lossy().as_ref())
            .unwrap_err();
        assert_eq!(error, "The frozen capture is too large for BMP");
        assert!(!path.exists());
    }

    #[test]
    fn frozen_png_accepts_multiple_bands_and_decodes_exactly() {
        use windows::Win32::Foundation::GENERIC_READ;
        use windows::Win32::Graphics::Imaging::{
            GUID_WICPixelFormat32bppBGRA, IWICPalette, WICBitmapDitherTypeNone,
            WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
        };

        let bounds = RECT {
            left: 0,
            top: 0,
            right: 1024,
            bottom: 1280,
        };
        let mut frame = patterned_frame(bounds, 1024, 1280, 40);
        for (index, pixel) in frame
            .pixels
            .as_chunks_mut::<BYTES_PER_PIXEL>()
            .0
            .iter_mut()
            .enumerate()
        {
            pixel[3] = [0, 128, 255][index % 3];
            if pixel[3] == 0 {
                pixel[..3].fill(0);
            }
        }
        let band_rows =
            row_band_height(scanline_stride(frame.width).unwrap(), frame.height).unwrap() as usize;
        for row in [band_rows - 1, band_rows] {
            for (x, alpha) in [0u8, 128, 255].into_iter().enumerate() {
                let start = (row * 1024 + x) * BYTES_PER_PIXEL;
                frame.pixels[start + 3] = alpha;
                if alpha == 0 {
                    frame.pixels[start..start + 3].fill(0);
                }
            }
        }
        let composition = test_composition(vec![frame], bounds);
        assert_eq!(
            band_count(
                scanline_stride(composition.width).unwrap(),
                composition.height
            )
            .unwrap(),
            2
        );
        let path = std::env::temp_dir().join(format!(
            "poratake-frozen-stream-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        composition
            .write_image(path.to_string_lossy().as_ref())
            .expect("write streamed PNG");
        crate::com::retain_process_mta().expect("retain process MTA");
        let _apartment = crate::com::MtaGuard::enter().expect("join process MTA");
        let factory: IWICImagingFactory = unsafe {
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .expect("create WIC factory")
        };
        let wide_path = to_wide(path.to_string_lossy().as_ref());
        let decoder = unsafe {
            factory
                .CreateDecoderFromFilename(
                    PCWSTR(wide_path.as_ptr()),
                    None,
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnLoad,
                )
                .expect("open streamed PNG")
        };
        let decoded = unsafe { decoder.GetFrame(0).expect("read PNG frame") };
        let mut width = 0;
        let mut height = 0;
        unsafe {
            decoded
                .GetSize(&mut width, &mut height)
                .expect("read PNG dimensions");
        }
        let converter = unsafe { factory.CreateFormatConverter().expect("create converter") };
        unsafe {
            converter
                .Initialize(
                    &decoded,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None::<&IWICPalette>,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .expect("convert PNG pixels");
        }
        let mut pixels = vec![0; width as usize * height as usize * BYTES_PER_PIXEL];
        unsafe {
            converter
                .CopyPixels(null(), width * BYTES_PER_PIXEL as u32, &mut pixels)
                .expect("decode PNG pixels");
        }
        let _ = std::fs::remove_file(path);
        assert_eq!((width, height), (1024, 1280));
        assert_eq!(pixels, composition_reference(&composition));
    }

    #[test]
    fn frozen_bmp_bytes_match_the_contiguous_writer() {
        let bounds = RECT {
            left: -2,
            top: -1,
            right: 4,
            bottom: 4,
        };
        let composition = test_composition(vec![patterned_frame(bounds, 6, 5, 30)], bounds);
        let expected = DesktopFrame {
            bounds,
            width: composition.width,
            height: composition.height,
            pixels: composition_reference(&composition),
        };
        let expected_path = std::env::temp_dir().join(format!(
            "poratake-frozen-reference-{}-{}.bmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let actual_path = expected_path.with_file_name(format!(
            "{}-stream.bmp",
            expected_path.file_stem().unwrap().to_string_lossy()
        ));
        write_bmp(&expected, expected_path.to_string_lossy().as_ref()).unwrap();
        composition
            .write_image(actual_path.to_string_lossy().as_ref())
            .unwrap();
        let expected_bytes = std::fs::read(&expected_path).unwrap();
        let actual_bytes = std::fs::read(&actual_path).unwrap();
        let _ = std::fs::remove_file(expected_path);
        let _ = std::fs::remove_file(actual_path);
        assert_eq!(actual_bytes, expected_bytes);
    }

    fn composition_reference(composition: &FrozenComposition) -> Vec<u8> {
        let mut pixels =
            vec![0; composition.width as usize * composition.height as usize * BYTES_PER_PIXEL];
        composition.fill_rows(0, composition.height, &mut pixels);
        pixels
    }

    fn f32_to_half(value: f32) -> u16 {
        let bits = value.to_bits();
        let sign = ((bits >> 16) & 0x8000) as u16;
        let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
        let mantissa = bits & 0x007f_ffff;

        if exponent <= 0 {
            return sign;
        }
        if exponent >= 0x1f {
            return sign | 0x7c00;
        }

        sign | ((exponent as u16) << 10) | ((mantissa >> 13) as u16)
    }

    #[test]
    fn converts_calibrated_hdr_pixels_with_alpha() {
        let transfer = DisplayTransfer::from_reported_white(2.5);
        let input = [
            [2.5f32, 2.5, 2.5, 1.0],
            [0.5, 0.25, 1.0, 0.5],
            [0.0, 0.0, 0.0, 0.0],
        ];
        let mut bytes = Vec::new();
        for pixel in input {
            for channel in pixel {
                bytes.extend_from_slice(&f32_to_half(channel).to_le_bytes());
            }
        }

        let mapped = D3D11_MAPPED_SUBRESOURCE {
            pData: bytes.as_mut_ptr().cast(),
            RowPitch: bytes.len() as u32,
            ..Default::default()
        };
        let pixels =
            convert_pixels(&mapped, 3, 1, Some(&transfer), true).expect("calibrated pixels");

        let white = transfer.encode(2.5, 2.5, 2.5);
        let midtone = transfer.encode(0.5, 0.25, 1.0);
        assert_eq!(pixels[0..4], [white[2], white[1], white[0], 255]);
        assert_eq!(pixels[4..8], [midtone[2], midtone[1], midtone[0], 128]);
        assert_eq!(pixels[8..12], [0, 0, 0, 0]);
    }

    #[test]
    fn converts_half_floats() {
        assert_eq!(half_to_f32(0x0000), 0.0);
        assert_eq!(half_to_f32(0x3c00), 1.0);
        assert_eq!(half_to_f32(0x4000), 2.0);
        assert_eq!(half_to_f32(0xbc00), -1.0);
    }

    #[test]
    fn center_of_handles_extreme_positive_and_negative_bounds() {
        assert_eq!(
            center_of(RECT {
                left: i32::MAX - 2,
                top: i32::MAX - 2,
                right: i32::MAX,
                bottom: i32::MAX,
            }),
            POINT {
                x: i32::MAX - 1,
                y: i32::MAX - 1,
            }
        );
        assert_eq!(
            center_of(RECT {
                left: i32::MIN,
                top: i32::MIN,
                right: i32::MIN + 1,
                bottom: i32::MIN + 1,
            }),
            POINT {
                x: i32::MIN + 1,
                y: i32::MIN + 1,
            }
        );
    }

    #[test]
    fn center_of_handles_mixed_sign_and_negative_origin_bounds() {
        assert_eq!(
            center_of(RECT {
                left: -30,
                top: -21,
                right: 11,
                bottom: 8,
            }),
            POINT { x: -9, y: -6 }
        );
    }

    #[test]
    #[ignore = "benchmarks real screen capture; run with --ignored --nocapture"]
    fn measures_capture_monitor_timings() {
        prewarm_capture();
        #[expect(
            clippy::disallowed_methods,
            reason = "lets the prewarmed capture devices settle before the benchmark"
        )]
        std::thread::sleep(Duration::from_millis(500));

        let start = std::time::Instant::now();
        let frames = capture_monitors();
        let first = start.elapsed();

        let start = std::time::Instant::now();
        let second_frames = capture_monitors();
        let second = start.elapsed();

        let megabytes: usize = frames.iter().map(|f| f.pixels.len()).sum();

        println!(
            "[capture-bench] displays={} first={:?} second={:?} bytes={}MiB second_frames={}",
            frames.len(),
            first,
            second,
            megabytes / (1024 * 1024),
            second_frames.len(),
        );

        assert!(!frames.is_empty(), "expected at least one captured display");
        assert!(!second_frames.is_empty(), "expected a warm capture");
    }

    #[test]
    fn preserves_window_alpha() {
        let mut source = vec![1, 2, 3, 0, 4, 5, 6, 128];
        let mapped = D3D11_MAPPED_SUBRESOURCE {
            pData: source.as_mut_ptr().cast(),
            RowPitch: source.len() as u32,
            ..Default::default()
        };

        let pixels = convert_pixels(&mapped, 2, 1, None, true).expect("pixels");

        assert_eq!(pixels, source);
    }

    #[test]
    fn makes_monitor_capture_opaque() {
        let mut source: Vec<u8> = vec![1, 2, 3, 0, 4, 5, 6, 128];
        let mapped = D3D11_MAPPED_SUBRESOURCE {
            pData: source.as_mut_ptr().cast(),
            RowPitch: source.len() as u32,
            ..Default::default()
        };

        let pixels = convert_pixels(&mapped, 2, 1, None, false).expect("pixels");

        assert_eq!(pixels, vec![1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn converts_cropped_subregion_without_full_frame_copy() {
        let mut source: Vec<u8> = vec![
            1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255, 13, 14, 15, 255, 16, 17, 18,
            255,
        ];
        let mapped = D3D11_MAPPED_SUBRESOURCE {
            pData: source.as_mut_ptr().cast(),
            RowPitch: 12,
            ..Default::default()
        };

        let pixels = convert_pixels_region(&mapped, (1, 1, 3, 2), None, false).expect("cropped");

        assert_eq!(pixels, vec![13, 14, 15, 255, 16, 17, 18, 255]);
    }

    #[test]
    fn reclaim_idle_memory_succeeds_after_large_buffer() {
        let buffer = vec![1u8; 4 * 1024 * 1024];
        std::hint::black_box(&buffer);
        drop(buffer);
        reclaim_idle_memory();
    }

    #[test]
    fn idle_cleanup_runs_and_exits_worker_cleanly() {
        schedule_idle_cleanup_after(Duration::from_millis(15));
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let running = idle_cleanup()
                .state
                .lock()
                .map(|state| state.worker_running)
                .unwrap_or(false);
            if !running {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "idle cleanup worker did not finish in time"
            );
            #[expect(
                clippy::disallowed_methods,
                reason = "the idle cleanup worker exposes no completion signal to tests"
            )]
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(capture_devices().lock().unwrap().is_empty());
    }

    #[test]
    fn applies_window_alpha_to_frozen_pixels() {
        let mut frozen = frame(2, 1, 20);
        let mut mask = frame(2, 1, 30);
        mask.pixels[3] = 0;
        mask.pixels[7] = 128;

        assert!(apply_alpha_mask(&mut frozen, &mask));
        assert_eq!(frozen.pixels, vec![20, 20, 20, 0, 20, 20, 20, 128]);
    }

    #[test]
    fn rejects_a_different_sized_window_mask() {
        let mut frozen = frame(2, 1, 20);
        let mask = frame(1, 1, 30);

        assert!(!apply_alpha_mask(&mut frozen, &mask));
        assert_eq!(frozen.pixels, vec![20; 8]);
    }

    #[test]
    fn crops_inside_the_frame() {
        let source = frame(10, 10, 7);
        let cropped = crop(
            &source,
            RECT {
                left: 2,
                top: 3,
                right: 6,
                bottom: 9,
            },
        )
        .expect("crop");

        assert_eq!(cropped.width, 4);
        assert_eq!(cropped.height, 6);
        assert_eq!(cropped.pixels.len(), 4 * 6 * BYTES_PER_PIXEL);
    }

    #[test]
    fn rejects_extreme_coordinates_outside_a_small_frame() {
        let mut positive_origin = frame(4, 4, 7);
        positive_origin.bounds = RECT {
            left: 100,
            top: 100,
            right: 104,
            bottom: 104,
        };
        assert!(
            crop(
                &positive_origin,
                RECT {
                    left: i32::MIN,
                    top: 100,
                    right: -1,
                    bottom: 104,
                }
            )
            .is_none()
        );

        let mut negative_origin = frame(4, 4, 7);
        negative_origin.bounds = RECT {
            left: -104,
            top: -104,
            right: -100,
            bottom: -100,
        };
        assert!(
            crop(
                &negative_origin,
                RECT {
                    left: 1,
                    top: -104,
                    right: i32::MAX,
                    bottom: -100,
                }
            )
            .is_none()
        );
    }

    #[test]
    fn crops_a_partial_overlap_at_negative_origin() {
        let mut source = frame(4, 4, 0);
        source.bounds = RECT {
            left: -10,
            top: -20,
            right: -6,
            bottom: -16,
        };
        for (index, pixel) in source
            .pixels
            .as_chunks_mut::<BYTES_PER_PIXEL>()
            .0
            .iter_mut()
            .enumerate()
        {
            pixel.copy_from_slice(&[index as u8, 0, 0, u8::MAX]);
        }

        let cropped = crop(
            &source,
            RECT {
                left: -12,
                top: -21,
                right: -8,
                bottom: -18,
            },
        )
        .expect("partial overlap");

        assert_eq!((cropped.width, cropped.height), (2, 2));
        assert_eq!(
            cropped.pixels,
            [
                source.pixels[..2 * BYTES_PER_PIXEL].to_vec(),
                source.pixels[4 * BYTES_PER_PIXEL..6 * BYTES_PER_PIXEL].to_vec()
            ]
            .concat()
        );
    }

    #[test]
    fn clamps_crops_that_leave_the_frame() {
        let source = frame(10, 10, 0);
        let cropped = crop(
            &source,
            RECT {
                left: 8,
                top: 8,
                right: 20,
                bottom: 20,
            },
        )
        .expect("crop");

        assert_eq!(cropped.width, 2);
        assert_eq!(cropped.height, 2);
    }

    #[test]
    fn rejects_empty_crops() {
        let source = frame(10, 10, 0);
        assert!(
            crop(
                &source,
                RECT {
                    left: 12,
                    top: 12,
                    right: 16,
                    bottom: 16,
                }
            )
            .is_none()
        );
    }

    #[test]
    fn composites_frozen_pixels_across_displays() {
        let mut left = frame(4, 2, 10);
        left.bounds = RECT {
            left: -4,
            top: 0,
            right: 0,
            bottom: 2,
        };
        let mut right = frame(4, 2, 20);
        right.bounds = RECT {
            left: 0,
            top: 0,
            right: 4,
            bottom: 2,
        };

        let composed = composite_frames(
            &[left, right],
            RECT {
                left: -2,
                top: 0,
                right: 2,
                bottom: 2,
            },
        )
        .expect("composite");

        assert_eq!(composed.width, 4);
        assert_eq!(composed.height, 2);
        for row in composed.pixels.as_chunks::<{ 4 * BYTES_PER_PIXEL }>().0 {
            assert!(row[..2 * BYTES_PER_PIXEL].iter().all(|value| *value == 10));
            assert!(row[2 * BYTES_PER_PIXEL..].iter().all(|value| *value == 20));
        }
    }

    #[test]
    fn preserves_offscreen_padding_and_gaps_between_displays() {
        let mut left = frame(1, 1, 10);
        left.bounds = RECT {
            left: -1,
            top: 0,
            right: 0,
            bottom: 1,
        };
        let mut right = frame(1, 1, 20);
        right.bounds = RECT {
            left: 2,
            top: 0,
            right: 3,
            bottom: 1,
        };

        let composed = composite_frames(
            &[left, right],
            RECT {
                left: -2,
                top: 0,
                right: 4,
                bottom: 1,
            },
        )
        .expect("composite with padding and a desktop gap");

        assert_eq!(composed.width, 6);
        assert_eq!(
            composed.pixels,
            [[0; 4], [10; 4], [0; 4], [0; 4], [20; 4], [0; 4],].concat()
        );
    }

    #[test]
    fn rejects_a_large_cached_request_before_allocating_when_no_display_intersects() {
        let source = frame(1, 1, 7);
        let error = match composite_frames(
            &[source],
            RECT {
                left: i32::MIN,
                top: i32::MIN,
                right: -1,
                bottom: -1,
            },
        ) {
            Ok(_) => panic!("no intersection must be rejected before allocation"),
            Err(error) => error,
        };

        assert_eq!(
            error,
            "The capture area does not intersect the frozen displays"
        );
    }

    #[test]
    fn rejects_extreme_no_overlap_on_each_axis_without_overflow() {
        let mut source = frame(1, 1, 7);
        source.bounds = RECT {
            left: 100,
            top: 100,
            right: 101,
            bottom: 101,
        };

        for bounds in [
            RECT {
                left: i32::MIN,
                top: 100,
                right: i32::MIN + 10,
                bottom: 101,
            },
            RECT {
                left: 100,
                top: i32::MIN,
                right: 101,
                bottom: i32::MIN + 10,
            },
        ] {
            let error = match composite_frames(std::slice::from_ref(&source), bounds) {
                Ok(_) => panic!("disjoint extreme bounds must be rejected"),
                Err(error) => error,
            };

            assert_eq!(
                error,
                "The capture area does not intersect the frozen displays"
            );
        }
    }

    #[test]
    fn reports_fallible_reservation_for_capacity_overflow() {
        let source = frame(1, 1, 7);
        let error = match composite_frames(
            &[source],
            RECT {
                left: 0,
                top: 0,
                right: i32::MAX,
                bottom: i32::MAX,
            },
        ) {
            Ok(_) => panic!("reservation beyond isize capacity must fail"),
            Err(error) => error,
        };

        assert!(error.starts_with("Failed to allocate frozen capture buffer:"));
    }

    #[test]
    fn timed_out_capture_does_not_block_the_next_job() {
        let (started_sender, started_receiver) = channel();
        let (release_sender, release_receiver) = channel();
        let (finished_sender, finished_receiver) = channel();

        let first = std::thread::spawn(move || {
            run_isolated(Duration::from_millis(500), move || {
                let _ = started_sender.send(());
                let _ = release_receiver.recv();
                let _ = finished_sender.send(());
                1
            })
        });

        started_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("first capture started");
        assert_eq!(first.join().expect("first capture caller"), None);
        assert_eq!(run_isolated(Duration::from_secs(1), || 2), Some(2));

        let _ = release_sender.send(());
        finished_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("timed out worker finished");
    }

    #[test]
    fn queued_timeout_never_runs_after_the_gate_opens() {
        let (started_sender, started_receiver) = channel();
        let (release_sender, release_receiver) = channel();
        let active = std::thread::spawn(move || {
            run_isolated(Duration::from_secs(2), move || {
                let _ = started_sender.send(());
                let _ = release_receiver.recv();
                1
            })
        });
        started_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("active capture started");

        let queued_ran = Arc::new(AtomicBool::new(false));
        let queued_worker_ran = Arc::clone(&queued_ran);
        let queued = std::thread::spawn(move || {
            run_isolated(Duration::from_millis(100), move || {
                queued_worker_ran.store(true, Ordering::Release);
                2
            })
        });
        assert_eq!(queued.join().expect("queued capture caller"), None);

        let next = std::thread::spawn(|| run_isolated(Duration::from_secs(1), || 3));
        let _ = release_sender.send(());

        assert_eq!(active.join().expect("active capture caller"), Some(1));
        assert_eq!(next.join().expect("next capture caller"), Some(3));
        assert!(!queued_ran.load(Ordering::Acquire));
    }

    #[test]
    fn reuses_the_screen_readback_buffer_until_the_frame_shape_changes() {
        ensure_multithreaded_apartment();
        let mut device = CaptureDevice::create().expect("capture device");
        let descriptor = D3D11_TEXTURE2D_DESC {
            Width: 16,
            Height: 8,
            MipLevels: 1,
            ArraySize: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE_DEFAULT,
            BindFlags: 0,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let first = device.staging_texture(&descriptor).expect("staging buffer");
        let reused = device.staging_texture(&descriptor).expect("reused buffer");
        assert_eq!(first.as_raw(), reused.as_raw());

        let resized_descriptor = D3D11_TEXTURE2D_DESC {
            Width: 32,
            ..descriptor
        };
        let resized = device
            .staging_texture(&resized_descriptor)
            .expect("resized buffer");
        assert_ne!(resized.as_raw(), first.as_raw());

        let reformatted_descriptor = D3D11_TEXTURE2D_DESC {
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT,
            ..resized_descriptor
        };
        let reformatted = device
            .staging_texture(&reformatted_descriptor)
            .expect("reformatted buffer");
        assert_ne!(reformatted.as_raw(), resized.as_raw());
    }
}
