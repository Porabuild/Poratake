use super::recorder_types::{CaptureRect, RecorderError};
use crate::display_color::DisplayTransfer;
use crate::mf::attribute_error;
use crate::tone_map::{FitStage, ToneMapStage, source_view, target_view};
use std::collections::VecDeque;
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
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Multithread, ID3D11RenderTargetView, ID3D11Resource,
    ID3D11ShaderResourceView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIDevice, IDXGIFactory1,
};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, HMONITOR,
};
use windows::Win32::Media::MediaFoundation::{
    ICodecAPI, IMF2DBuffer, IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult,
    IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample, IMFSinkWriter,
    MF_MT_MPEG2_LEVEL, MF_MT_MPEG2_PROFILE, MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_PRIMARIES,
    MF_MT_YUV_MATRIX, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateTrackedSample,
    MFVideoPrimaries_BT709, MFVideoTransFunc_709, MFVideoTransferMatrix_BT709,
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

pub fn create_bgra_textures(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    count: usize,
) -> Result<Vec<ID3D11Texture2D>, RecorderError> {
    let descriptor = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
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

pub struct VideoFrameSurfacePool {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    tone_map: Option<ToneMapStage>,
    fit: Option<FitStage>,
    follows_target: bool,
    scaled_crop: bool,
    frame_size: (u32, u32),
    target_views: Vec<ID3D11RenderTargetView>,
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
            frame_size: (width, height),
            target_views,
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
    }

    pub fn set_fit_transfer(
        &mut self,
        transfer: Option<Arc<DisplayTransfer>>,
    ) -> Result<(), RecorderError> {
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
        let next_fit =
            FitStage::new(&self.device, transfer.as_deref()).map_err(RecorderError::capture)?;
        if self.target_views.is_empty() {
            let mut views = Vec::with_capacity(self.textures.len());
            for texture in &self.textures {
                views.push(target_view(&self.device, texture).map_err(RecorderError::capture)?);
            }
            self.target_views = views;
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
        self.target_views
            .get(slot)
            .cloned()
            .ok_or_else(|| RecorderError::capture("Encoder texture view is missing"))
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
                (
                    self.crop.right - self.crop.left,
                    self.crop.bottom - self.crop.top,
                ),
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
            match (
                self.follows_target,
                self.scaled_crop,
                self.tone_map.is_some(),
            ) {
                (true, _, _) => self.fit_frame(&source, content, slot)?,
                (false, true, _) => self.fit_crop_frame(&source, slot)?,
                (false, false, true) => self.tone_map_frame(&source, slot)?,
                (false, false, false) => {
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
        self.target_views.clear();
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
}
