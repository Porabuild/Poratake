use super::recorder_types::{CaptureRect, RecorderError};
use crate::display_color::DisplayTransfer;
use crate::mf::attribute_error;
use crate::tone_map::{
    FitStage, Nv12TargetViews, ToneMapStage, nv12_target_views, source_view, target_view,
};
use poratake_daemon_common::geometry::fit_rect;
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;
use windows::Foundation::TimeSpan;
use windows::Graphics::Capture::Direct3D11CaptureFrame;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
    D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_FORMAT_SUPPORT_RENDER_TARGET, D3D11_FORMAT_SUPPORT_TEXTURE2D, D3D11_SDK_VERSION,
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_VIDEO_COLOR, D3D11_VIDEO_COLOR_0, D3D11_VIDEO_COLOR_YCbCrA,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT,
    D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Multithread, ID3D11RenderTargetView, ID3D11Resource, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoContext1, ID3D11VideoDevice,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIDevice, IDXGIFactory1,
};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, HMONITOR,
};
use windows::Win32::Media::MediaFoundation::{
    ICodecAPI, IMF2DBuffer, IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult,
    IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample, IMFSinkWriter,
    MF_MT_MPEG2_LEVEL, MF_MT_MPEG2_PROFILE, MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE,
    MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer,
    MFCreateTrackedSample, MFNominalRange_16_235, MFVideoPrimaries_BT709, MFVideoTransFunc_709,
    MFVideoTransferMatrix_BT709,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::core::{GUID, IUnknown, Interface, PCWSTR, implement};

pub const HNS_PER_SECOND: f64 = 10_000_000.0;
pub const HNS_PER_SECOND_I64: i64 = 10_000_000;
pub const UNPACED_UPDATES_PER_FRAME: i64 = 4;
pub const ENCODER_BACKPRESSURE_TIMEOUT: Duration = Duration::from_secs(30);
pub const ENCODER_TEXTURE_COUNT: usize = 6;
pub const MAX_SOURCE_VIEWS: usize = 8;

pub struct TextureSlotPool {
    available: VecDeque<usize>,
    in_flight: Vec<bool>,
}

impl TextureSlotPool {
    pub fn new(count: usize) -> Self {
        Self {
            available: (0..count).collect(),
            in_flight: vec![false; count],
        }
    }

    pub fn acquire(&mut self) -> Option<usize> {
        let slot = self.available.pop_front()?;
        self.in_flight[slot] = true;
        Some(slot)
    }

    pub fn release(&mut self, slot: usize) -> bool {
        let Some(in_flight) = self.in_flight.get_mut(slot) else {
            return false;
        };
        if !*in_flight {
            return false;
        }
        *in_flight = false;
        self.available.push_back(slot);
        true
    }
}

#[implement(IMFAsyncCallback)]
pub struct TextureReleaseCallback {
    pub slot: usize,
    pub releases: Sender<usize>,
}

impl IMFAsyncCallback_Impl for TextureReleaseCallback_Impl {
    fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> windows::core::Result<()> {
        Err(windows::core::Error::from_hresult(
            windows::Win32::Foundation::E_NOTIMPL,
        ))
    }

    fn Invoke(&self, _result: windows::core::Ref<'_, IMFAsyncResult>) -> windows::core::Result<()> {
        let _ = self.releases.send(self.slot);
        Ok(())
    }
}

pub struct BoundedViewCache<K, V> {
    capacity: usize,
    entries: Vec<(K, V)>,
}

impl<K: Clone + Eq, V: Clone> BoundedViewCache<K, V> {
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            capacity,
            entries: Vec::with_capacity(capacity),
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn get_or_insert_with<E>(
        &mut self,
        key: &K,
        build: impl FnOnce() -> Result<V, E>,
    ) -> Result<V, E> {
        if let Some(index) = self.entries.iter().position(|(cached, _)| cached == key) {
            let last = self.entries.len() - 1;
            if index != last {
                let entry = self.entries.remove(index);
                self.entries.push(entry);
            }
            return Ok(self.entries[last].1.clone());
        }

        let value = build()?;
        if self.entries.len() >= self.capacity {
            self.entries.remove(0);
        }
        self.entries.push((key.clone(), value.clone()));
        Ok(value)
    }
}

pub struct VideoTimeline {
    frame_rate: i64,
    frame_duration: i64,
    step_rem: i64,
    jitter_tolerance: i64,
    first_source: Option<i64>,
    last_source: i64,
    pause_start: Option<i64>,
    total_pause: i64,
    last_written: Option<i64>,
    next_due_hns: i64,
    next_due_rem: i64,
}

impl VideoTimeline {
    pub fn new(frame_rate: u32) -> Self {
        let frame_rate = i64::from(frame_rate.max(1));
        let frame_duration = (HNS_PER_SECOND_I64 / frame_rate).max(1);
        let step_rem = if HNS_PER_SECOND_I64 >= frame_rate {
            HNS_PER_SECOND_I64 % frame_rate
        } else {
            0
        };
        Self {
            frame_rate,
            frame_duration,
            step_rem,
            jitter_tolerance: frame_duration / 8,
            first_source: None,
            last_source: 0,
            pause_start: None,
            total_pause: 0,
            last_written: None,
            next_due_hns: 0,
            next_due_rem: 0,
        }
    }

    pub fn observe(&mut self, source_time: i64) {
        self.last_source = self.last_source.max(source_time);
    }

    pub fn pause(&mut self) {
        self.pause_start = Some(self.last_source);
    }

    #[cfg(test)]
    pub fn is_paused(&self) -> bool {
        self.pause_start.is_some()
    }

    pub fn timestamp_for(&mut self, source_time: i64) -> Option<i64> {
        self.resume(source_time);
        let first = *self.first_source.get_or_insert(source_time);

        let timestamp = source_time
            .saturating_sub(first)
            .saturating_sub(self.total_pause)
            .max(0);
        let Some(last) = self.last_written else {
            return Some(timestamp);
        };
        let earliest = self.next_due_hns.saturating_sub(self.jitter_tolerance);
        if timestamp <= last || timestamp < earliest {
            return None;
        }
        Some(timestamp)
    }

    pub fn commit(&mut self, timestamp: i64) {
        let is_first = self.last_written.is_none();
        self.last_written = Some(timestamp);
        if is_first {
            self.next_due_hns = timestamp.saturating_add(self.frame_duration);
            self.next_due_rem = self.step_rem;
            return;
        }

        let total_rem = self.next_due_rem + self.step_rem;
        self.next_due_hns = self
            .next_due_hns
            .saturating_add(self.frame_duration)
            .saturating_add(total_rem / self.frame_rate);
        self.next_due_rem = total_rem % self.frame_rate;
        if self.next_due_hns <= timestamp {
            self.next_due_hns = timestamp.saturating_add(self.frame_duration);
            self.next_due_rem = self.step_rem;
        }
    }

    pub fn frame_duration(&self) -> i64 {
        self.frame_duration
    }

    pub fn source_time(&self) -> i64 {
        self.last_source
    }

    pub fn resume(&mut self, source_time: i64) {
        self.observe(source_time);
        if let Some(pause_start) = self.pause_start.take() {
            self.total_pause = self
                .total_pause
                .saturating_add(source_time.saturating_sub(pause_start));
        }
    }

    pub fn pause_duration(&self) -> i64 {
        self.total_pause.saturating_add(
            self.pause_start
                .map_or(0, |start| self.last_source.saturating_sub(start)),
        )
    }

    pub fn duration(&self) -> f64 {
        self.end_timestamp() as f64 / HNS_PER_SECOND
    }

    pub fn end_timestamp(&self) -> i64 {
        let elapsed = self
            .first_source
            .map(|first| {
                self.pause_start
                    .unwrap_or(self.last_source)
                    .saturating_sub(first)
                    .saturating_sub(self.total_pause)
            })
            .unwrap_or(0);
        self.last_written
            .map(|timestamp| timestamp.saturating_add(self.frame_duration))
            .unwrap_or(0)
            .max(elapsed)
    }
}

pub fn monitor_contains(rect: RECT, area: CaptureRect) -> bool {
    area.x >= rect.left
        && area.y >= rect.top
        && area.right().is_some_and(|right| right <= rect.right)
        && area.bottom().is_some_and(|bottom| bottom <= rect.bottom)
}

pub fn display_refresh_rate(device: &[u16]) -> u32 {
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let available =
        unsafe { EnumDisplaySettingsW(PCWSTR(device.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) };
    if available.as_bool() && mode.dmDisplayFrequency > 1 {
        mode.dmDisplayFrequency
    } else {
        60
    }
}

pub fn capture_update_interval(frame_rate: u32, refresh_rate: u32) -> TimeSpan {
    let frame_rate = frame_rate.max(1);
    let frame_duration = HNS_PER_SECOND_I64 / i64::from(frame_rate);
    let skips_whole_refreshes =
        refresh_rate > frame_rate && refresh_rate.is_multiple_of(frame_rate);
    let duration = if skips_whole_refreshes {
        frame_duration - frame_duration / 16
    } else {
        frame_duration / UNPACED_UPDATES_PER_FRAME
    };
    TimeSpan { Duration: duration }
}

pub struct WindowPoolRefresh {
    pub recreated: bool,
    pub transfer: Option<Arc<DisplayTransfer>>,
    pub transfer_changed: bool,
}

impl WindowPoolRefresh {
    pub fn unchanged(transfer: Option<Arc<DisplayTransfer>>) -> Self {
        Self {
            recreated: false,
            transfer,
            transfer_changed: false,
        }
    }
}

pub struct WindowPoolState {
    pub monitor_handle: isize,
    pub display_generation: u64,
    pub format: DirectXPixelFormat,
    pub pool_size: SizeInt32,
    pub transfer: Option<Arc<DisplayTransfer>>,
}

impl WindowPoolState {
    pub fn refresh<Resolve, Recreate>(
        &mut self,
        next_monitor: isize,
        current_display_generation: u64,
        content: SizeInt32,
        resolve_transfer: Resolve,
        recreate_pool: Recreate,
    ) -> Result<WindowPoolRefresh, RecorderError>
    where
        Resolve: FnOnce() -> Result<Option<Arc<DisplayTransfer>>, RecorderError>,
        Recreate: FnOnce(DirectXPixelFormat, SizeInt32) -> Result<(), RecorderError>,
    {
        let monitor_changed = next_monitor != self.monitor_handle;
        let display_changed = current_display_generation != self.display_generation;
        let next_transfer = if monitor_changed || display_changed {
            resolve_transfer()?
        } else {
            self.transfer.clone()
        };
        let next_format = crate::display_color::capture_pixel_format(next_transfer.as_deref());
        let transfer_changed = next_transfer != self.transfer;
        if !pool_needs_recreation(
            self.monitor_handle,
            self.pool_size,
            self.format,
            next_monitor,
            content,
            next_format,
        ) {
            self.display_generation = current_display_generation;
            if transfer_changed {
                self.transfer = next_transfer.clone();
                return Ok(WindowPoolRefresh {
                    recreated: false,
                    transfer: next_transfer,
                    transfer_changed: true,
                });
            }
            return Ok(WindowPoolRefresh::unchanged(self.transfer.clone()));
        }

        recreate_pool(next_format, content)?;
        self.monitor_handle = next_monitor;
        self.display_generation = current_display_generation;
        self.format = next_format;
        self.pool_size = content;
        self.transfer = next_transfer.clone();
        Ok(WindowPoolRefresh {
            recreated: true,
            transfer: next_transfer,
            transfer_changed,
        })
    }
}

pub fn apply_window_pool_refresh<T>(
    target: &mut T,
    refresh: WindowPoolRefresh,
    set_transfer: impl FnOnce(&mut T, Option<Arc<DisplayTransfer>>) -> Result<(), RecorderError>,
    forget_views: impl FnOnce(&mut T),
) -> Result<bool, RecorderError> {
    if refresh.transfer_changed {
        set_transfer(target, refresh.transfer)?;
    }
    if refresh.recreated {
        forget_views(target);
    }
    Ok(refresh.recreated)
}

pub fn pool_needs_recreation(
    current_monitor: isize,
    current_size: SizeInt32,
    current_format: DirectXPixelFormat,
    next_monitor: isize,
    next_size: SizeInt32,
    next_format: DirectXPixelFormat,
) -> bool {
    current_monitor != next_monitor
        || current_size.Width != next_size.Width
        || current_size.Height != next_size.Height
        || current_format != next_format
}

pub fn enable_multithread_protection(device: &ID3D11Device) -> Result<(), RecorderError> {
    let multithread: ID3D11Multithread = device.cast().map_err(|error| {
        RecorderError::capture(format!(
            "Failed to access D3D11 multithread protection: {error}"
        ))
    })?;
    unsafe {
        let _ = multithread.SetMultithreadProtected(true);
    }
    Ok(())
}

pub fn create_d3d_device(
    target_monitor: Option<HMONITOR>,
) -> Result<(ID3D11Device, ID3D11DeviceContext, IDirect3DDevice), RecorderError> {
    let matched_adapter = target_monitor.and_then(adapter_for_monitor);
    let (device, context) = create_d3d_device_with_fallback(matched_adapter.as_ref())?;
    enable_multithread_protection(&device)?;
    let dxgi_device: IDXGIDevice = device.cast().map_err(|error| {
        RecorderError::capture(format!(
            "Failed to access the DXGI recording device: {error}"
        ))
    })?;
    let inspectable =
        unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }.map_err(|error| {
            RecorderError::capture(format!("Failed to create WinRT graphics device: {error}"))
        })?;
    let winrt_device: IDirect3DDevice = inspectable.cast().map_err(|error| {
        RecorderError::capture(format!("Failed to access WinRT graphics device: {error}"))
    })?;
    Ok((device, context, winrt_device))
}

pub fn create_dxgi_device_manager(
    device: &ID3D11Device,
) -> Result<IMFDXGIDeviceManager, RecorderError> {
    let mut manager = None;
    let mut reset_token = 0;
    unsafe {
        MFCreateDXGIDeviceManager(&mut reset_token, &mut manager).map_err(|error| {
            RecorderError::capture(format!(
                "Failed to create Media Foundation device manager: {error}"
            ))
        })?;
    }
    let manager: IMFDXGIDeviceManager = manager
        .ok_or_else(|| RecorderError::capture("Media Foundation device manager was not created"))?;
    unsafe {
        manager.ResetDevice(device, reset_token).map_err(|error| {
            RecorderError::capture(format!("Failed to attach D3D11 device: {error}"))
        })?;
    }
    Ok(manager)
}

pub fn adapter_for_monitor(target_monitor: HMONITOR) -> Option<IDXGIAdapter> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    let mut adapter_index = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(adapter_index) } {
        let mut output_index = 0;
        while let Ok(output) = unsafe { adapter.EnumOutputs(output_index) } {
            if let Ok(desc) = unsafe { output.GetDesc() }
                && desc.Monitor == target_monitor
            {
                return Some(adapter.into());
            }
            output_index += 1;
        }
        adapter_index += 1;
    }
    None
}

pub fn create_d3d_device_with_fallback(
    adapter: Option<&IDXGIAdapter>,
) -> Result<(ID3D11Device, ID3D11DeviceContext), RecorderError> {
    if let Some(adapter) = adapter
        && let Ok(result) = create_d3d_device_for_adapter(Some(adapter), D3D_DRIVER_TYPE_UNKNOWN)
    {
        return Ok(result);
    }
    if let Ok(result) = create_d3d_device_for_adapter(None, D3D_DRIVER_TYPE_HARDWARE) {
        return Ok(result);
    }
    create_d3d_device_for_adapter(None, D3D_DRIVER_TYPE_WARP)
}

pub fn create_d3d_device_for_adapter(
    adapter: Option<&IDXGIAdapter>,
    driver: D3D_DRIVER_TYPE,
) -> Result<(ID3D11Device, ID3D11DeviceContext), RecorderError> {
    match create_d3d_device_with_levels(
        adapter,
        driver,
        &[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0],
    ) {
        Ok(device) => Ok(device),
        Err(_) => create_d3d_device_with_levels(adapter, driver, &[D3D_FEATURE_LEVEL_11_0]),
    }
}

pub fn create_d3d_device_with_levels(
    adapter: Option<&IDXGIAdapter>,
    driver: D3D_DRIVER_TYPE,
    levels: &[D3D_FEATURE_LEVEL],
) -> Result<(ID3D11Device, ID3D11DeviceContext), RecorderError> {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            adapter,
            driver,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|error| {
            RecorderError::capture(format!("Failed to create D3D11 device: {error}"))
        })?;
    }
    let device = device.ok_or_else(|| RecorderError::capture("D3D11 device was not created"))?;
    let context = context.ok_or_else(|| RecorderError::capture("D3D11 context was not created"))?;
    Ok((device, context))
}

pub fn texture_resource(texture: &ID3D11Texture2D) -> Result<ID3D11Resource, RecorderError> {
    texture.cast().map_err(|error| {
        RecorderError::capture(format!("Failed to access texture resource: {error}"))
    })
}

fn create_encoder_textures(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    count: usize,
    format: DXGI_FORMAT,
) -> Result<Vec<ID3D11Texture2D>, RecorderError> {
    let descriptor = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut textures = Vec::with_capacity(count);
    for _ in 0..count {
        let mut texture = None;
        unsafe {
            device
                .CreateTexture2D(&descriptor, None, Some(&mut texture))
                .map_err(|error| {
                    RecorderError::capture(format!("Failed to create encoder texture: {error}"))
                })?;
        }
        textures.push(
            texture.ok_or_else(|| RecorderError::capture("Encoder texture was not created"))?,
        );
    }
    Ok(textures)
}

pub fn create_bgra_textures(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    count: usize,
) -> Result<Vec<ID3D11Texture2D>, RecorderError> {
    create_encoder_textures(device, width, height, count, DXGI_FORMAT_B8G8R8A8_UNORM)
}

pub fn nv12_surface_supported(device: &ID3D11Device, width: u32, height: u32) -> bool {
    if width < 2 || height < 2 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return false;
    }
    let Ok(support) = (unsafe { device.CheckFormatSupport(DXGI_FORMAT_NV12) }) else {
        return false;
    };
    let required = (D3D11_FORMAT_SUPPORT_TEXTURE2D.0 | D3D11_FORMAT_SUPPORT_RENDER_TARGET.0) as u32;
    (support & required) == required
}

pub fn create_nv12_textures(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    count: usize,
) -> Result<Vec<ID3D11Texture2D>, RecorderError> {
    if !nv12_surface_supported(device, width, height) {
        return Err(RecorderError::capture(
            "Direct3D11 device does not support NV12 render target textures",
        ));
    }
    create_encoder_textures(device, width, height, count, DXGI_FORMAT_NV12)
}

pub fn cached_texture_length(
    lengths: &mut [Option<u32>],
    slot: usize,
    buffer: &IMFMediaBuffer,
) -> Result<u32, RecorderError> {
    if let Some(cached) = lengths.get(slot).copied().flatten() {
        return Ok(cached);
    }
    let plane: IMF2DBuffer = buffer.cast().map_err(|error| {
        RecorderError::capture(format!("Failed to access encoder texture planes: {error}"))
    })?;
    let measured = unsafe { plane.GetContiguousLength() }.map_err(|error| {
        RecorderError::capture(format!("Failed to measure the encoder texture: {error}"))
    })?;
    if let Some(entry) = lengths.get_mut(slot) {
        *entry = Some(measured);
    }
    Ok(measured)
}

pub fn create_tracked_texture_sample(
    texture: &ID3D11Texture2D,
    callback: &IMFAsyncCallback,
    texture_lengths: &mut [Option<u32>],
    slot: usize,
    timestamp: i64,
    duration: i64,
) -> Result<IMFSample, RecorderError> {
    let buffer = unsafe { MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false) }
        .map_err(|error| {
            RecorderError::capture(format!("Failed to wrap encoder texture: {error}"))
        })?;
    let length = cached_texture_length(texture_lengths, slot, &buffer)?;
    unsafe {
        buffer.SetCurrentLength(length).map_err(|error| {
            RecorderError::capture(format!("Failed to size the encoder buffer: {error}"))
        })?;
    }
    let tracked = unsafe { MFCreateTrackedSample() }.map_err(|error| {
        RecorderError::capture(format!("Failed to create tracked video sample: {error}"))
    })?;
    let sample: IMFSample = tracked.cast().map_err(|error| {
        RecorderError::capture(format!("Failed to access tracked video sample: {error}"))
    })?;
    unsafe {
        sample.AddBuffer(&buffer).map_err(|error| {
            RecorderError::capture(format!("Failed to attach video buffer: {error}"))
        })?;
        sample.SetSampleTime(timestamp).map_err(|error| {
            RecorderError::capture(format!("Failed to set video timestamp: {error}"))
        })?;
        sample.SetSampleDuration(duration).map_err(|error| {
            RecorderError::capture(format!("Failed to set frame duration: {error}"))
        })?;
        tracked
            .SetAllocator(callback, None::<&IUnknown>)
            .map_err(|error| {
                RecorderError::capture(format!(
                    "Failed to track encoder texture ownership: {error}"
                ))
            })?;
    }
    Ok(sample)
}

pub fn create_release_callbacks(count: usize) -> (Vec<IMFAsyncCallback>, Receiver<usize>) {
    let (sender, receiver) = std::sync::mpsc::channel();
    let callbacks = (0..count)
        .map(|slot| {
            let callback: IMFAsyncCallback = TextureReleaseCallback {
                slot,
                releases: sender.clone(),
            }
            .into();
            callback
        })
        .collect();
    (callbacks, receiver)
}

struct SdrVideoProcessor {
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    output_views: Vec<ID3D11VideoProcessorOutputView>,
    input_views: BoundedViewCache<ID3D11Texture2D, ID3D11VideoProcessorInputView>,
    output_size: (u32, u32),
    max_input_size: (u32, u32),
}

impl SdrVideoProcessor {
    fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        targets: &[ID3D11Texture2D],
        output_size: (u32, u32),
        input_size: (u32, u32),
    ) -> Option<Self> {
        let video_device: ID3D11VideoDevice = device.cast().ok()?;
        let video_context: ID3D11VideoContext = context.cast().ok()?;
        let (enumerator, processor) =
            Self::create_processor(&video_device, &video_context, output_size, input_size)?;
        let output_views = Self::create_output_views(&video_device, &enumerator, targets)?;
        Some(Self {
            video_device,
            video_context,
            enumerator,
            processor,
            output_views,
            input_views: BoundedViewCache::new(MAX_SOURCE_VIEWS),
            output_size,
            max_input_size: input_size,
        })
    }

    fn create_processor(
        video_device: &ID3D11VideoDevice,
        video_context: &ID3D11VideoContext,
        output_size: (u32, u32),
        input_size: (u32, u32),
    ) -> Option<(ID3D11VideoProcessorEnumerator, ID3D11VideoProcessor)> {
        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputWidth: input_size.0.max(2),
            InputHeight: input_size.1.max(2),
            OutputWidth: output_size.0.max(2),
            OutputHeight: output_size.1.max(2),
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            ..Default::default()
        };
        let enumerator =
            unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc) }.ok()?;
        let input_support =
            unsafe { enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_B8G8R8A8_UNORM) }.ok()?;
        let output_support =
            unsafe { enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_NV12) }.ok()?;
        if (input_support & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32) == 0
            || (output_support & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32) == 0
        {
            return None;
        }
        let processor = unsafe { video_device.CreateVideoProcessor(&enumerator, 0) }.ok()?;
        unsafe {
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            if let Ok(context1) = video_context.cast::<ID3D11VideoContext1>() {
                context1.VideoProcessorSetStreamColorSpace1(
                    &processor,
                    0,
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                );
                context1.VideoProcessorSetOutputColorSpace1(
                    &processor,
                    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                );
            } else {
                let input_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
                let output_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: (1 << 2) | (1 << 4),
                };
                video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &input_cs);
                video_context.VideoProcessorSetOutputColorSpace(&processor, &output_cs);
            }
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    YCbCr: D3D11_VIDEO_COLOR_YCbCrA {
                        Y: 16.0 / 255.0,
                        Cb: 128.0 / 255.0,
                        Cr: 128.0 / 255.0,
                        A: 1.0,
                    },
                },
            };
            video_context.VideoProcessorSetOutputBackgroundColor(&processor, true, &black);
        }
        Some((enumerator, processor))
    }

    fn create_output_views(
        video_device: &ID3D11VideoDevice,
        enumerator: &ID3D11VideoProcessorEnumerator,
        targets: &[ID3D11Texture2D],
    ) -> Option<Vec<ID3D11VideoProcessorOutputView>> {
        let view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut views = Vec::with_capacity(targets.len());
        for texture in targets {
            let mut view = None;
            unsafe {
                video_device
                    .CreateVideoProcessorOutputView(
                        texture,
                        enumerator,
                        &view_desc,
                        Some(&mut view),
                    )
                    .ok()?;
            }
            views.push(view?);
        }
        Some(views)
    }

    fn clear_input_views(&mut self) {
        self.input_views.clear();
    }

    fn blit(
        &mut self,
        source: &ID3D11Texture2D,
        source_size: (u32, u32),
        targets: &[ID3D11Texture2D],
        slot: usize,
        source_rect: RECT,
        dest_rect: RECT,
    ) -> Result<(), String> {
        if source_size.0 > self.max_input_size.0 || source_size.1 > self.max_input_size.1 {
            let next_input = (
                source_size.0.max(self.max_input_size.0),
                source_size.1.max(self.max_input_size.1),
            );
            let Some((enumerator, processor)) = Self::create_processor(
                &self.video_device,
                &self.video_context,
                self.output_size,
                next_input,
            ) else {
                return Err("recreate video processor failed".to_string());
            };
            let Some(output_views) =
                Self::create_output_views(&self.video_device, &enumerator, targets)
            else {
                return Err("recreate video processor output views failed".to_string());
            };
            self.enumerator = enumerator;
            self.processor = processor;
            self.output_views = output_views;
            self.input_views.clear();
            self.max_input_size = next_input;
        }

        let output_view = self
            .output_views
            .get(slot)
            .ok_or_else(|| "missing output view".to_string())?;
        let video_device = &self.video_device;
        let enumerator = &self.enumerator;
        let input_view = self.input_views.get_or_insert_with(source, || {
            let view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut view = None;
            unsafe {
                video_device
                    .CreateVideoProcessorInputView(source, enumerator, &view_desc, Some(&mut view))
                    .map_err(|error| format!("CreateVideoProcessorInputView failed: {error}"))?;
            }
            view.ok_or_else(|| "CreateVideoProcessorInputView returned null".to_string())
        })?;

        let target_rect = RECT {
            left: 0,
            top: 0,
            right: self.output_size.0 as i32,
            bottom: self.output_size.1 as i32,
        };
        let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(input_view)),
            ..Default::default()
        }];
        let blit_result = unsafe {
            self.video_context.VideoProcessorSetStreamSourceRect(
                &self.processor,
                0,
                true,
                Some(&source_rect),
            );
            self.video_context.VideoProcessorSetStreamDestRect(
                &self.processor,
                0,
                true,
                Some(&dest_rect),
            );
            self.video_context.VideoProcessorSetOutputTargetRect(
                &self.processor,
                true,
                Some(&target_rect),
            );
            self.video_context
                .VideoProcessorBlt(&self.processor, output_view, 0, &streams)
        };
        unsafe {
            ManuallyDrop::drop(&mut streams[0].pInputSurface);
        }
        blit_result.map_err(|error| format!("VideoProcessorBlt failed: {error}"))
    }
}

enum SurfaceTargets {
    Bgra(Vec<ID3D11RenderTargetView>),
    Nv12 {
        views: Vec<Nv12TargetViews>,
        video_processor: Option<SdrVideoProcessor>,
    },
}

pub struct VideoFrameSurfacePool {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    tone_map: Option<ToneMapStage>,
    fit: Option<FitStage>,
    follows_target: bool,
    scaled_crop: bool,
    has_transfer: bool,
    frame_size: (u32, u32),
    targets: SurfaceTargets,
    source_views: BoundedViewCache<ID3D11Texture2D, ID3D11ShaderResourceView>,
    textures: Vec<ID3D11Texture2D>,
    texture_lengths: Vec<Option<u32>>,
    texture_slots: TextureSlotPool,
    texture_releases: Receiver<usize>,
    release_callbacks: Vec<IMFAsyncCallback>,
    crop: D3D11_BOX,
}

impl VideoFrameSurfacePool {
    pub fn new(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        width: u32,
        height: u32,
        crop: D3D11_BOX,
        transfer: Option<Arc<DisplayTransfer>>,
        follows_target: bool,
        scaled_crop: bool,
    ) -> Result<Self, RecorderError> {
        let textures = create_bgra_textures(&device, width, height, ENCODER_TEXTURE_COUNT)?;
        let (release_callbacks, texture_releases) = create_release_callbacks(ENCODER_TEXTURE_COUNT);
        let uses_fit = follows_target || scaled_crop;
        let has_transfer = transfer.is_some();
        let fit = match uses_fit {
            true => {
                Some(FitStage::new(&device, transfer.as_deref()).map_err(RecorderError::capture)?)
            }
            false => None,
        };
        let tone_map = match (uses_fit, transfer.as_deref()) {
            (false, Some(transfer)) => {
                Some(ToneMapStage::new(&device, transfer).map_err(RecorderError::capture)?)
            }
            _ => None,
        };
        let mut target_views = Vec::new();
        if tone_map.is_some() || fit.is_some() {
            for texture in &textures {
                target_views.push(target_view(&device, texture).map_err(RecorderError::capture)?);
            }
        }
        Ok(Self {
            device,
            context,
            tone_map,
            fit,
            follows_target,
            scaled_crop,
            has_transfer,
            frame_size: (width, height),
            targets: SurfaceTargets::Bgra(target_views),
            source_views: BoundedViewCache::new(MAX_SOURCE_VIEWS),
            texture_lengths: vec![None; textures.len()],
            textures,
            texture_slots: TextureSlotPool::new(ENCODER_TEXTURE_COUNT),
            texture_releases,
            release_callbacks,
            crop,
        })
    }

    pub fn new_nv12(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        width: u32,
        height: u32,
        crop: D3D11_BOX,
        transfer: Option<Arc<DisplayTransfer>>,
        follows_target: bool,
        scaled_crop: bool,
    ) -> Result<Self, RecorderError> {
        let textures = create_nv12_textures(&device, width, height, ENCODER_TEXTURE_COUNT)?;
        let (release_callbacks, texture_releases) = create_release_callbacks(ENCODER_TEXTURE_COUNT);
        let uses_fit = follows_target || scaled_crop;
        let has_transfer = transfer.is_some();
        let fit = match uses_fit {
            true => {
                Some(FitStage::new(&device, transfer.as_deref()).map_err(RecorderError::capture)?)
            }
            false => None,
        };
        let tone_map = match uses_fit {
            true => None,
            false => Some(
                ToneMapStage::new_optional(&device, transfer.as_deref())
                    .map_err(RecorderError::capture)?,
            ),
        };
        let mut views = Vec::with_capacity(textures.len());
        for texture in &textures {
            views.push(nv12_target_views(&device, texture).map_err(RecorderError::capture)?);
        }
        let input_hint = (crop.right.max(width).max(2), crop.bottom.max(height).max(2));
        let video_processor = if !has_transfer || follows_target {
            SdrVideoProcessor::new(&device, &context, &textures, (width, height), input_hint)
        } else {
            None
        };
        Ok(Self {
            device,
            context,
            tone_map,
            fit,
            follows_target,
            scaled_crop,
            has_transfer,
            frame_size: (width, height),
            targets: SurfaceTargets::Nv12 {
                views,
                video_processor,
            },
            source_views: BoundedViewCache::new(MAX_SOURCE_VIEWS),
            texture_lengths: vec![None; textures.len()],
            textures,
            texture_slots: TextureSlotPool::new(ENCODER_TEXTURE_COUNT),
            texture_releases,
            release_callbacks,
            crop,
        })
    }

    pub fn forget_source_views(&mut self) {
        self.source_views.clear();
        if let SurfaceTargets::Nv12 {
            video_processor: Some(processor),
            ..
        } = &mut self.targets
        {
            processor.clear_input_views();
        }
    }

    pub fn set_fit_transfer(
        &mut self,
        transfer: Option<Arc<DisplayTransfer>>,
    ) -> Result<(), RecorderError> {
        self.has_transfer = transfer.is_some();
        let Some(stage) = self.fit.as_mut() else {
            return Ok(());
        };
        stage
            .set_transfer(&self.device, transfer.as_deref())
            .map_err(RecorderError::capture)
    }

    pub fn set_follows_target(
        &mut self,
        follows_target: bool,
        transfer: Option<Arc<DisplayTransfer>>,
    ) -> Result<(), RecorderError> {
        if !follows_target {
            self.follows_target = false;
            return Ok(());
        }
        self.has_transfer = transfer.is_some();
        let next_fit =
            FitStage::new(&self.device, transfer.as_deref()).map_err(RecorderError::capture)?;
        if let SurfaceTargets::Bgra(target_views) = &mut self.targets
            && target_views.is_empty()
        {
            let mut views = Vec::with_capacity(self.textures.len());
            for texture in &self.textures {
                views.push(target_view(&self.device, texture).map_err(RecorderError::capture)?);
            }
            *target_views = views;
        }
        self.fit = Some(next_fit);
        self.follows_target = true;
        Ok(())
    }

    fn cached_source_view(
        &mut self,
        source: &ID3D11Texture2D,
    ) -> Result<ID3D11ShaderResourceView, RecorderError> {
        self.source_views.get_or_insert_with(source, || {
            source_view(&self.device, source).map_err(RecorderError::capture)
        })
    }

    fn shaded_target_view(&self, slot: usize) -> Result<ID3D11RenderTargetView, RecorderError> {
        match &self.targets {
            SurfaceTargets::Bgra(views) => views
                .get(slot)
                .cloned()
                .ok_or_else(|| RecorderError::capture("Encoder texture view is missing")),
            SurfaceTargets::Nv12 { .. } => Err(RecorderError::capture(
                "BGRA render target view requested for NV12 pool",
            )),
        }
    }

    fn nv12_target_view(&self, slot: usize) -> Result<Nv12TargetViews, RecorderError> {
        match &self.targets {
            SurfaceTargets::Nv12 { views, .. } => views
                .get(slot)
                .cloned()
                .ok_or_else(|| RecorderError::capture("NV12 encoder texture view is missing")),
            SurfaceTargets::Bgra(_) => Err(RecorderError::capture(
                "NV12 render target view requested for BGRA pool",
            )),
        }
    }

    fn try_sdr_nv12_blit(
        &mut self,
        source: &ID3D11Texture2D,
        source_size: (u32, u32),
        slot: usize,
        source_rect: RECT,
        dest_rect: RECT,
    ) -> bool {
        if self.has_transfer {
            return false;
        }
        let SurfaceTargets::Nv12 {
            video_processor, ..
        } = &mut self.targets
        else {
            return false;
        };
        let Some(processor) = video_processor.as_mut() else {
            return false;
        };
        processor
            .blit(
                source,
                source_size,
                &self.textures,
                slot,
                source_rect,
                dest_rect,
            )
            .is_ok()
    }

    fn tone_map_frame(
        &mut self,
        source: &ID3D11Texture2D,
        slot: usize,
    ) -> Result<(), RecorderError> {
        let view = self.cached_source_view(source)?;
        let target = self.shaded_target_view(slot)?;
        let stage = self
            .tone_map
            .as_ref()
            .ok_or_else(|| RecorderError::capture("Tone mapping is not enabled"))?;
        stage
            .run(
                &self.context,
                &view,
                &target,
                (self.crop.left, self.crop.top),
                (
                    self.crop.right - self.crop.left,
                    self.crop.bottom - self.crop.top,
                ),
            )
            .map_err(RecorderError::capture)
    }

    fn convert_crop_nv12(
        &mut self,
        source: &ID3D11Texture2D,
        slot: usize,
    ) -> Result<(), RecorderError> {
        let mut descriptor = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut descriptor) };
        let source_rect = RECT {
            left: self.crop.left as i32,
            top: self.crop.top as i32,
            right: self.crop.right as i32,
            bottom: self.crop.bottom as i32,
        };
        let dest_rect = RECT {
            left: 0,
            top: 0,
            right: self.frame_size.0 as i32,
            bottom: self.frame_size.1 as i32,
        };
        if self.try_sdr_nv12_blit(
            source,
            (descriptor.Width, descriptor.Height),
            slot,
            source_rect,
            dest_rect,
        ) {
            return Ok(());
        }
        let view = self.cached_source_view(source)?;
        let target = self.nv12_target_view(slot)?;
        let stage = self
            .tone_map
            .as_ref()
            .ok_or_else(|| RecorderError::capture("NV12 conversion stage is not enabled"))?;
        stage
            .run_nv12(
                &self.context,
                &view,
                &target,
                (self.crop.left, self.crop.top),
                (
                    self.crop.right - self.crop.left,
                    self.crop.bottom - self.crop.top,
                ),
            )
            .map_err(RecorderError::capture)
    }

    fn fit_frame(
        &mut self,
        source: &ID3D11Texture2D,
        content: SizeInt32,
        slot: usize,
    ) -> Result<(), RecorderError> {
        let mut descriptor = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut descriptor) };
        let visible = (
            (content.Width.max(0) as u32).min(descriptor.Width),
            (content.Height.max(0) as u32).min(descriptor.Height),
        );
        if matches!(self.targets, SurfaceTargets::Nv12 { .. }) {
            let fit = fit_rect(visible, self.frame_size);
            if fit.width > 0.0 && fit.height > 0.0 {
                let source_rect = RECT {
                    left: 0,
                    top: 0,
                    right: visible.0 as i32,
                    bottom: visible.1 as i32,
                };
                let dest_rect = RECT {
                    left: fit.x.round() as i32,
                    top: fit.y.round() as i32,
                    right: (fit.x + fit.width).round() as i32,
                    bottom: (fit.y + fit.height).round() as i32,
                };
                if self.try_sdr_nv12_blit(
                    source,
                    (descriptor.Width, descriptor.Height),
                    slot,
                    source_rect,
                    dest_rect,
                ) {
                    return Ok(());
                }
            }
            let view = self.cached_source_view(source)?;
            let target = self.nv12_target_view(slot)?;
            let stage = self
                .fit
                .as_ref()
                .ok_or_else(|| RecorderError::capture("Window scaling is not enabled"))?;
            return stage
                .run_nv12(
                    &self.context,
                    &view,
                    &target,
                    visible,
                    (descriptor.Width, descriptor.Height),
                    self.frame_size,
                )
                .map_err(RecorderError::capture);
        }
        let view = self.cached_source_view(source)?;
        let target = self.shaded_target_view(slot)?;
        let stage = self
            .fit
            .as_ref()
            .ok_or_else(|| RecorderError::capture("Window scaling is not enabled"))?;
        stage
            .run(
                &self.context,
                &view,
                &target,
                visible,
                (descriptor.Width, descriptor.Height),
                self.frame_size,
            )
            .map_err(RecorderError::capture)
    }

    fn fit_crop_frame(
        &mut self,
        source: &ID3D11Texture2D,
        slot: usize,
    ) -> Result<(), RecorderError> {
        let mut descriptor = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut descriptor) };
        let content = (
            self.crop.right - self.crop.left,
            self.crop.bottom - self.crop.top,
        );
        if matches!(self.targets, SurfaceTargets::Nv12 { .. }) {
            let fit = fit_rect(content, self.frame_size);
            if fit.width > 0.0 && fit.height > 0.0 {
                let source_rect = RECT {
                    left: self.crop.left as i32,
                    top: self.crop.top as i32,
                    right: self.crop.right as i32,
                    bottom: self.crop.bottom as i32,
                };
                let dest_rect = RECT {
                    left: fit.x.round() as i32,
                    top: fit.y.round() as i32,
                    right: (fit.x + fit.width).round() as i32,
                    bottom: (fit.y + fit.height).round() as i32,
                };
                if self.try_sdr_nv12_blit(
                    source,
                    (descriptor.Width, descriptor.Height),
                    slot,
                    source_rect,
                    dest_rect,
                ) {
                    return Ok(());
                }
            }
            let view = self.cached_source_view(source)?;
            let target = self.nv12_target_view(slot)?;
            let stage = self
                .fit
                .as_ref()
                .ok_or_else(|| RecorderError::capture("Output scaling is not enabled"))?;
            return stage
                .run_region_nv12(
                    &self.context,
                    &view,
                    &target,
                    (self.crop.left, self.crop.top),
                    content,
                    (descriptor.Width, descriptor.Height),
                    self.frame_size,
                )
                .map_err(RecorderError::capture);
        }
        let view = self.cached_source_view(source)?;
        let target = self.shaded_target_view(slot)?;
        let stage = self
            .fit
            .as_ref()
            .ok_or_else(|| RecorderError::capture("Output scaling is not enabled"))?;
        stage
            .run_region(
                &self.context,
                &view,
                &target,
                (self.crop.left, self.crop.top),
                content,
                (descriptor.Width, descriptor.Height),
                self.frame_size,
            )
            .map_err(RecorderError::capture)
    }

    pub fn acquire_texture(&mut self) -> Result<usize, RecorderError> {
        loop {
            while let Ok(slot) = self.texture_releases.try_recv() {
                self.texture_slots.release(slot);
            }
            if let Some(slot) = self.texture_slots.acquire() {
                return Ok(slot);
            }
            let slot = self
                .texture_releases
                .recv_timeout(ENCODER_BACKPRESSURE_TIMEOUT)
                .map_err(|_| {
                    RecorderError::capture(
                        "Timed out waiting for Media Foundation to release an encoder texture",
                    )
                })?;
            self.texture_slots.release(slot);
        }
    }

    pub fn sample_capture_frame(
        &mut self,
        frame: &Direct3D11CaptureFrame,
        content: SizeInt32,
        timestamp: i64,
        duration: i64,
        resized_error: &str,
    ) -> Result<(usize, IMFSample), RecorderError> {
        if !self.follows_target
            && (content.Width < self.crop.right as i32 || content.Height < self.crop.bottom as i32)
        {
            return Err(RecorderError::capture(resized_error));
        }
        let slot = self.acquire_texture()?;
        let result = (|| -> Result<IMFSample, RecorderError> {
            let surface = frame.Surface().map_err(|error| {
                RecorderError::capture(format!("Failed to access captured surface: {error}"))
            })?;
            let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(|error| {
                RecorderError::capture(format!("Failed to access captured DXGI surface: {error}"))
            })?;
            let source: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(|error| {
                RecorderError::capture(format!("Failed to access captured D3D11 texture: {error}"))
            })?;
            let is_nv12 = matches!(self.targets, SurfaceTargets::Nv12 { .. });
            match (
                self.follows_target,
                self.scaled_crop,
                is_nv12,
                self.tone_map.is_some(),
            ) {
                (true, _, _, _) => self.fit_frame(&source, content, slot)?,
                (false, true, _, _) => self.fit_crop_frame(&source, slot)?,
                (false, false, true, _) => self.convert_crop_nv12(&source, slot)?,
                (false, false, false, true) => self.tone_map_frame(&source, slot)?,
                (false, false, false, false) => {
                    let source_resource = texture_resource(&source)?;
                    let target_resource = texture_resource(&self.textures[slot])?;
                    unsafe {
                        self.context.CopySubresourceRegion(
                            &target_resource,
                            0,
                            0,
                            0,
                            0,
                            &source_resource,
                            0,
                            Some(&self.crop),
                        );
                    }
                }
            }
            create_tracked_texture_sample(
                &self.textures[slot],
                &self.release_callbacks[slot],
                &mut self.texture_lengths,
                slot,
                timestamp,
                duration,
            )
        })();
        let sample = release_slot_on_err(&mut self.texture_slots, slot, result)?;
        Ok((slot, sample))
    }

    pub fn repeat_slot(
        &mut self,
        last_slot: usize,
        timestamp: i64,
        duration: i64,
    ) -> Result<(usize, IMFSample), RecorderError> {
        let slot = self.acquire_texture()?;
        let result = (|| -> Result<IMFSample, RecorderError> {
            let source = texture_resource(&self.textures[last_slot])?;
            let target = texture_resource(&self.textures[slot])?;
            unsafe { self.context.CopyResource(&target, &source) };
            create_tracked_texture_sample(
                &self.textures[slot],
                &self.release_callbacks[slot],
                &mut self.texture_lengths,
                slot,
                timestamp,
                duration,
            )
        })();
        let sample = release_slot_on_err(&mut self.texture_slots, slot, result)?;
        Ok((slot, sample))
    }

    pub fn release_media_resources(&mut self) {
        self.release_callbacks.clear();
        self.source_views.clear();
        match &mut self.targets {
            SurfaceTargets::Bgra(views) => views.clear(),
            SurfaceTargets::Nv12 {
                views,
                video_processor,
            } => {
                video_processor.take();
                views.clear();
            }
        }
        self.textures.clear();
        self.fit.take();
        self.tone_map.take();
    }
}

pub fn codec_api_for_stream(writer: &IMFSinkWriter, stream_index: u32) -> Option<ICodecAPI> {
    let mut service = std::ptr::null_mut();
    unsafe {
        writer
            .GetServiceForStream(stream_index, &GUID::zeroed(), &ICodecAPI::IID, &mut service)
            .ok()?;
        (!service.is_null()).then(|| ICodecAPI::from_raw(service))
    }
}

pub fn mf_attribute_error(error: windows::core::Error) -> RecorderError {
    attribute_error(error)
}

pub fn apply_h264_profile_and_level(
    output_type: &IMFMediaType,
    width: u32,
    height: u32,
    frame_rate: u32,
    bitrate: u32,
) -> Result<(), RecorderError> {
    let level = h264_level_override(width, height, frame_rate, bitrate)?;
    unsafe {
        output_type
            .SetUINT32(&MF_MT_MPEG2_PROFILE, 100)
            .map_err(mf_attribute_error)?;
        if let Some(level) = level {
            output_type
                .SetUINT32(&MF_MT_MPEG2_LEVEL, level)
                .map_err(mf_attribute_error)?;
        }
    }
    Ok(())
}

pub fn apply_bt709_colorimetry(media_type: &IMFMediaType) {
    unsafe {
        let _ = media_type.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
        let _ = media_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
        let _ = media_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
    }
}

pub fn apply_bt709_nv12_colorimetry(media_type: &IMFMediaType) {
    apply_bt709_colorimetry(media_type);
    unsafe {
        let _ = media_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
    }
}

pub fn effective_video_bitrate_for_codec(
    width: u32,
    height: u32,
    frame_rate: u32,
    requested_codec: &str,
    active_codec: &str,
    quality_preset: Option<&str>,
    bitrate_kbps: Option<u32>,
) -> u32 {
    poratake_daemon_common::contract::effective_video_bitrate_kbps(
        width,
        height,
        frame_rate,
        requested_codec,
        active_codec,
        quality_preset,
        bitrate_kbps,
    )
    .saturating_mul(1_000)
}

#[cfg(test)]
pub fn effective_video_bitrate(
    width: u32,
    height: u32,
    frame_rate: u32,
    bitrate_kbps: Option<u32>,
) -> u32 {
    effective_video_bitrate_for_codec(
        width,
        height,
        frame_rate,
        "h264",
        "h264",
        None,
        bitrate_kbps,
    )
}

struct H264LevelLimits {
    level: u32,
    max_macroblock_rate: u64,
    max_frame_macroblocks: u64,
    max_bitrate: u64,
}

const H264_AUTO_LEVEL_LIMIT: H264LevelLimits = H264LevelLimits {
    level: 52,
    max_macroblock_rate: 2_073_600,
    max_frame_macroblocks: 36_864,
    max_bitrate: 300_000_000,
};

const H264_EXTENDED_LEVELS: [H264LevelLimits; 3] = [
    H264LevelLimits {
        level: 60,
        max_macroblock_rate: 4_177_920,
        max_frame_macroblocks: 139_264,
        max_bitrate: 300_000_000,
    },
    H264LevelLimits {
        level: 61,
        max_macroblock_rate: 8_355_840,
        max_frame_macroblocks: 139_264,
        max_bitrate: 600_000_000,
    },
    H264LevelLimits {
        level: 62,
        max_macroblock_rate: 16_711_680,
        max_frame_macroblocks: 139_264,
        max_bitrate: 1_000_000_000,
    },
];

fn fits_h264_level(
    limits: &H264LevelLimits,
    macroblock_width: u64,
    macroblock_height: u64,
    macroblock_rate: u64,
    bitrate: u64,
) -> bool {
    let frame_macroblocks = macroblock_width.saturating_mul(macroblock_height);
    let dimension_cap = limits.max_frame_macroblocks.saturating_mul(8);
    macroblock_rate <= limits.max_macroblock_rate
        && frame_macroblocks <= limits.max_frame_macroblocks
        && macroblock_width.saturating_mul(macroblock_width) <= dimension_cap
        && macroblock_height.saturating_mul(macroblock_height) <= dimension_cap
        && bitrate <= limits.max_bitrate
}

pub fn h264_level_override(
    width: u32,
    height: u32,
    frame_rate: u32,
    bitrate: u32,
) -> Result<Option<u32>, RecorderError> {
    let macroblock_width = u64::from(width.div_ceil(16));
    let macroblock_height = u64::from(height.div_ceil(16));
    let macroblock_rate = macroblock_width
        .saturating_mul(macroblock_height)
        .saturating_mul(u64::from(frame_rate));
    let bitrate = u64::from(bitrate);
    if fits_h264_level(
        &H264_AUTO_LEVEL_LIMIT,
        macroblock_width,
        macroblock_height,
        macroblock_rate,
        bitrate,
    ) {
        return Ok(None);
    }
    for limits in H264_EXTENDED_LEVELS {
        if fits_h264_level(
            &limits,
            macroblock_width,
            macroblock_height,
            macroblock_rate,
            bitrate,
        ) {
            return Ok(Some(limits.level));
        }
    }
    Err(RecorderError::configuration(format!(
        "{width}x{height} at {frame_rate} FPS exceeds H.264 encoding limits; record a smaller area or lower the frame rate in recording settings"
    )))
}

fn release_slot_on_err<T>(
    slots: &mut TextureSlotPool,
    slot: usize,
    result: Result<T, RecorderError>,
) -> Result<T, RecorderError> {
    if result.is_err() {
        let _ = slots.release(slot);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SUBRESOURCE_DATA,
        D3D11_USAGE_STAGING,
    };

    #[test]
    fn release_slot_on_err_returns_slot_only_when_operation_fails() {
        let mut slots = TextureSlotPool::new(1);
        let slot = slots.acquire().expect("slot");
        let ok: Result<u32, RecorderError> = release_slot_on_err(&mut slots, slot, Ok(42));
        assert_eq!(ok.unwrap(), 42);
        assert_eq!(slots.acquire(), None);

        let err: Result<u32, RecorderError> =
            release_slot_on_err(&mut slots, slot, Err(RecorderError::capture("boom")));
        assert!(err.is_err());
        assert_eq!(slots.acquire(), Some(slot));
    }

    #[test]
    fn sdr_video_processor_converts_bgra_to_bt709_studio_nv12_and_letterboxes() {
        let Ok((device, context)) = create_d3d_device_with_fallback(None) else {
            eprintln!("skipping: no D3D11 device available");
            return;
        };
        if !nv12_surface_supported(&device, 128, 64) {
            eprintln!("skipping: NV12 render target not supported");
            return;
        }
        let targets = create_nv12_textures(&device, 128, 64, 1).expect("nv12 target");
        let Some(mut processor) =
            SdrVideoProcessor::new(&device, &context, &targets, (128, 64), (64, 64))
        else {
            eprintln!("skipping: D3D11 video processor unavailable");
            return;
        };

        let mut pixels = Vec::with_capacity(64 * 64 * 4);
        for y in 0..64 {
            for x in 0..64 {
                let bgra = match (x < 32, y < 32) {
                    (true, true) => [0_u8, 0, 255, 255],
                    (false, true) => [0, 255, 0, 255],
                    (true, false) => [255, 0, 0, 255],
                    (false, false) => [255, 255, 255, 255],
                };
                pixels.extend_from_slice(&bgra);
            }
        }
        let src_desc = D3D11_TEXTURE2D_DESC {
            Width: 64,
            Height: 64,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let initial = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: 64 * 4,
            SysMemSlicePitch: 0,
        };
        let mut source = None;
        unsafe {
            device
                .CreateTexture2D(&src_desc, Some(&initial), Some(&mut source))
                .expect("bgra source");
        }
        let source = source.expect("bgra source");

        processor
            .blit(
                &source,
                (64, 64),
                &targets,
                0,
                RECT {
                    left: 0,
                    top: 0,
                    right: 64,
                    bottom: 64,
                },
                RECT {
                    left: 32,
                    top: 0,
                    right: 96,
                    bottom: 64,
                },
            )
            .expect("video processor blit");

        let mut target_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { targets[0].GetDesc(&mut target_desc) };
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..target_desc
        };
        let mut staging = None;
        unsafe {
            device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .expect("staging");
        }
        let staging = staging.expect("staging");
        let staging_res: ID3D11Resource = staging.clone().into();
        let target_res: ID3D11Resource = targets[0].clone().into();
        unsafe {
            context.CopyResource(&staging_res, &target_res);
            context.Flush();
        }
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context
                .Map(&staging_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("map");
        }
        let bytes = unsafe {
            std::slice::from_raw_parts(mapped.pData as *const u8, (mapped.RowPitch * 96) as usize)
        };
        let y_at = |x: u32, y: u32| bytes[(y * mapped.RowPitch + x) as usize];
        let uv_at = |ux: u32, uy: u32| {
            let off = ((64 + uy) * mapped.RowPitch + ux * 2) as usize;
            [bytes[off], bytes[off + 1]]
        };

        assert_eq!(y_at(8, 8), 16);
        assert_eq!(y_at(120, 56), 16);
        assert_eq!(uv_at(4, 4), [128, 128]);
        assert_eq!(uv_at(60, 28), [128, 128]);
        assert!(y_at(48, 16).abs_diff(63) <= 2, "red Y={}", y_at(48, 16));
        assert!(y_at(80, 16).abs_diff(173) <= 2, "green Y={}", y_at(80, 16));
        assert!(y_at(48, 48).abs_diff(32) <= 2, "blue Y={}", y_at(48, 48));
        assert!(y_at(80, 48).abs_diff(235) <= 2, "white Y={}", y_at(80, 48));
        let white_uv = uv_at(40, 24);
        assert!(white_uv[0].abs_diff(128) <= 2 && white_uv[1].abs_diff(128) <= 2);

        unsafe {
            context.Unmap(&staging_res, 0);
        }
    }

    #[test]
    fn window_pool_refresh_keeps_display_generation_when_recreate_fails() {
        let size = SizeInt32 {
            Width: 1280,
            Height: 720,
        };
        let hdr = Arc::new(DisplayTransfer::from_reported_white(3.0));
        let mut state = WindowPoolState {
            monitor_handle: 10,
            display_generation: 1,
            format: DirectXPixelFormat::B8G8R8A8UIntNormalized,
            pool_size: size,
            transfer: None,
        };

        let failed = state.refresh(
            10,
            2,
            size,
            || Ok(Some(hdr.clone())),
            |_, _| Err(RecorderError::capture("transient mode switch")),
        );
        assert!(failed.is_err());
        assert_eq!(state.display_generation, 1);
        assert_eq!(state.format, DirectXPixelFormat::B8G8R8A8UIntNormalized);
        assert!(state.transfer.is_none());

        let mut recreated_format = None;
        let retried = state
            .refresh(
                10,
                2,
                size,
                || Ok(Some(hdr.clone())),
                |format, _| {
                    recreated_format = Some(format);
                    Ok(())
                },
            )
            .expect("retry succeeds");
        assert!(retried.recreated);
        assert!(retried.transfer_changed);
        assert_eq!(
            recreated_format,
            Some(DirectXPixelFormat::R16G16B16A16Float)
        );
        assert_eq!(state.display_generation, 2);
        assert_eq!(state.format, DirectXPixelFormat::R16G16B16A16Float);
        assert!(state.transfer == Some(hdr));
    }

    #[test]
    fn window_pool_refresh_updates_same_monitor_transfer_without_recreating_pool() {
        let size = SizeInt32 {
            Width: 1280,
            Height: 720,
        };
        let hdr_low = Arc::new(DisplayTransfer::from_reported_white(2.5));
        let hdr_high = Arc::new(DisplayTransfer::from_reported_white(4.0));
        let mut state = WindowPoolState {
            monitor_handle: 10,
            display_generation: 1,
            format: DirectXPixelFormat::R16G16B16A16Float,
            pool_size: size,
            transfer: Some(hdr_low),
        };
        let mut recreated = false;
        let refresh = state
            .refresh(
                10,
                2,
                size,
                || Ok(Some(hdr_high.clone())),
                |_, _| {
                    recreated = true;
                    Ok(())
                },
            )
            .expect("transfer refresh");
        assert!(!recreated);
        assert!(!refresh.recreated);
        assert!(refresh.transfer_changed);
        assert_eq!(state.display_generation, 2);
        assert!(state.transfer == Some(hdr_high.clone()));

        struct FakeEncoder {
            updated_transfer: Option<Option<Arc<DisplayTransfer>>>,
            forgot_views: bool,
        }
        let mut encoder = FakeEncoder {
            updated_transfer: None,
            forgot_views: false,
        };
        let should_drop = apply_window_pool_refresh(
            &mut encoder,
            refresh,
            |target, transfer| {
                target.updated_transfer = Some(transfer);
                Ok(())
            },
            |target| {
                target.forgot_views = true;
            },
        )
        .expect("apply transfer-only refresh");
        assert!(!should_drop);
        assert!(!encoder.forgot_views);
        assert!(encoder.updated_transfer == Some(Some(hdr_high)));

        let should_drop_recreated = apply_window_pool_refresh(
            &mut encoder,
            WindowPoolRefresh {
                recreated: true,
                transfer: None,
                transfer_changed: true,
            },
            |target, transfer| {
                target.updated_transfer = Some(transfer);
                Ok(())
            },
            |target| {
                target.forgot_views = true;
            },
        )
        .expect("apply recreated refresh");
        assert!(should_drop_recreated);
        assert!(encoder.forgot_views);
    }
}
