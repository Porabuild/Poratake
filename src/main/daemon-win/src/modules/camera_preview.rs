use super::camera_devices::{enumerate_cameras, select_camera};
use crate::com::{MtaGuard, MtaInterface, retain_process_mta};
use crate::overlay::{
    create_popup_window, default_wndproc, disable_window_transitions, ensure_window_class,
    monitors, scale_for_dpi,
};
use crate::protocol::{Request, params, respond_error, respond_success};
use crate::router::{Module, Reply, method_not_found};
use crate::ui::run_on_ui;
use poratake_daemon_common::contract::{
    CAMERA_PREVIEW_MODULE, CameraPreviewMethod, CameraPreviewRequest, CameraPreviewUpdateRequest,
    ContentProtectionRequest, UpdateField,
};
use serde_json::json;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, COLORONCOLOR, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateRoundRectRgn, CreateSolidBrush, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, EndPaint, FillRect, HALFTONE, HBITMAP, HBRUSH, HDC, HGDIOBJ, InvalidateRect,
    PAINTSTRUCT, SRCCOPY, SelectObject, SetStretchBltMode, StretchDIBits,
};
use windows::Win32::Media::MediaFoundation::{
    IMFMediaSource, IMFSample, IMFSourceReader, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION,
    MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromMediaSource, MFMediaType_Video,
    MFSTARTUP_FULL, MFShutdown, MFStartup, MFVideoFormat_RGB32,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, GetClientRect, GetWindowRect, HTCAPTION, HWND_TOPMOST, LWA_ALPHA, PostMessageW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_APP,
    WM_DESTROY, WM_DPICHANGED, WM_EXITSIZEMOVE, WM_NCHITTEST, WM_PAINT, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

const CLASS_NAME: &str = "PoratakeCameraPreview";
const PREVIEW_SIZE: i32 = 230;
const SHADOW_PADDING: i32 = 20;
const TOTAL_SIZE: i32 = PREVIEW_SIZE + SHADOW_PADDING * 2;
const WM_CAMERA_FRAME: u32 = WM_APP + 32;
const MAX_POOLED_FRAMES: usize = 2;
const MAX_POOLED_FRAME_BYTES: usize = 8 * 1024 * 1024;

type FramePool = Arc<Mutex<Vec<Vec<u8>>>>;

struct PooledPixels {
    data: Vec<u8>,
    pool: FramePool,
}

impl Drop for PooledPixels {
    fn drop(&mut self) {
        let data = std::mem::take(&mut self.data);
        if data.capacity() == 0 || data.capacity() > MAX_POOLED_FRAME_BYTES {
            return;
        }
        if let Ok(mut pool) = self.pool.lock()
            && pool.len() < MAX_POOLED_FRAMES
        {
            pool.push(data);
        }
    }
}

#[derive(Clone)]
enum FramePixels {
    Shared(Arc<[u8]>),
    Pooled(Arc<PooledPixels>),
}

impl FramePixels {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Shared(pixels) => pixels,
            Self::Pooled(pixels) => &pixels.data,
        }
    }

    fn len(&self) -> usize {
        self.as_slice().len()
    }

    fn as_ptr(&self) -> *const u8 {
        self.as_slice().as_ptr()
    }
}

impl From<Arc<[u8]>> for FramePixels {
    fn from(pixels: Arc<[u8]>) -> Self {
        Self::Shared(pixels)
    }
}

#[derive(Clone, PartialEq)]
struct CameraConfig {
    device_id: Option<String>,
    device_name: Option<String>,
    resolution: String,
    flipped: bool,
    content_protected: bool,
}

impl Default for CameraConfig {
    fn default() -> Self {
        Self {
            device_id: None,
            device_name: None,
            resolution: "720p".to_string(),
            flipped: false,
            content_protected: false,
        }
    }
}

#[derive(Clone)]
struct CameraFrame {
    pixels: FramePixels,
    width: i32,
    height: i32,
}

pub(crate) struct CameraRuntime {
    lifecycle: Mutex<CameraLifecycle>,
    capture: Mutex<Option<CaptureSession>>,
    transition: Mutex<()>,
    position: Mutex<Option<(i32, i32)>>,
    frame: Arc<Mutex<Option<CameraFrame>>>,
    preview_edge: Arc<AtomicI32>,
    config: Mutex<CameraConfig>,
    ownership: Mutex<Option<RecordingOwnership>>,
    next_token: AtomicU64,
}

#[derive(Clone, Copy)]
struct PreviewHandoff {
    generation: u64,
    wanted: bool,
    synced: bool,
}

struct RecordingOwnership {
    token: u64,
    handoff: PreviewHandoff,
}

pub(crate) struct RecordingPreview {
    runtime: Arc<CameraRuntime>,
    token: u64,
    post_pending: Arc<AtomicBool>,
}

static SHARED_RUNTIME: std::sync::LazyLock<Arc<CameraRuntime>> =
    std::sync::LazyLock::new(|| Arc::new(CameraRuntime::new()));

pub(crate) fn shared_runtime() -> Arc<CameraRuntime> {
    SHARED_RUNTIME.clone()
}

#[derive(Clone, Copy)]
struct CameraLifecycle {
    generation: u64,
    starting: bool,
    running: bool,
    visible: bool,
}

struct CaptureInterrupt {
    reader: MtaInterface<IMFSourceReader>,
    source: MtaInterface<IMFMediaSource>,
}

struct CaptureSession {
    generation: u64,
    stop: Arc<AtomicBool>,
    interrupt: Arc<Mutex<Option<CaptureInterrupt>>>,
    thread: JoinHandle<()>,
}

#[derive(Clone, Copy)]
enum CaptureTransitionOutcome {
    Current,
    Replaced,
    Failed,
}

enum CameraWindowError {
    Create,
    ContentProtection,
}

impl CameraWindowError {
    fn code(&self) -> &'static str {
        match self {
            Self::Create => "WINDOW_ERROR",
            Self::ContentProtection => "CONTENT_PROTECTION_ERROR",
        }
    }

    fn message(&self) -> &'static str {
        match self {
            Self::Create => "Failed to create camera preview window",
            Self::ContentProtection => "Failed to update camera preview content protection",
        }
    }
}

fn respond_window_error(request_id: &str, error: CameraWindowError) {
    respond_error(request_id, error.code(), error.message());
}

fn respond_camera_cancelled(request_id: Option<&str>) {
    if let Some(request_id) = request_id {
        respond_error(
            request_id,
            "CAMERA_CANCELLED",
            "Camera preview was replaced",
        );
    }
}

impl CameraRuntime {
    fn new() -> Self {
        Self {
            lifecycle: Mutex::new(CameraLifecycle {
                generation: 0,
                starting: false,
                running: false,
                visible: false,
            }),
            capture: Mutex::new(None),
            transition: Mutex::new(()),
            position: Mutex::new(None),
            frame: Arc::new(Mutex::new(None)),
            preview_edge: Arc::new(AtomicI32::new(PREVIEW_SIZE)),
            config: Mutex::new(CameraConfig::default()),
            ownership: Mutex::new(None),
            next_token: AtomicU64::new(1),
        }
    }

    fn advance_generation(&self) -> u64 {
        let Ok(mut ownership) = self.ownership.lock() else {
            return 0;
        };
        let Ok(mut lifecycle) = self.lifecycle.lock() else {
            return 0;
        };
        lifecycle.generation = lifecycle.generation.wrapping_add(1);
        lifecycle.starting = false;
        lifecycle.running = false;
        lifecycle.visible = false;
        if let Some(ownership) = ownership.as_mut() {
            ownership.handoff.generation = lifecycle.generation;
            ownership.handoff.wanted = false;
        }
        lifecycle.generation
    }

    fn generation(&self) -> u64 {
        self.lifecycle
            .lock()
            .map(|lifecycle| lifecycle.generation)
            .unwrap_or(0)
    }

    fn is_generation(&self, generation: u64) -> bool {
        self.lifecycle
            .lock()
            .map(|lifecycle| lifecycle.generation == generation)
            .unwrap_or(false)
    }

    fn update_lifecycle(
        &self,
        generation: u64,
        running: Option<bool>,
        visible: Option<bool>,
    ) -> bool {
        let Ok(mut lifecycle) = self.lifecycle.lock() else {
            return false;
        };
        if lifecycle.generation != generation {
            return false;
        }
        if let Some(running) = running {
            lifecycle.running = running;
            lifecycle.starting = false;
        }
        if let Some(visible) = visible {
            lifecycle.visible = visible;
        }
        true
    }

    fn lifecycle(&self) -> CameraLifecycle {
        self.lifecycle
            .lock()
            .map(|lifecycle| *lifecycle)
            .unwrap_or(CameraLifecycle {
                generation: 0,
                starting: false,
                running: false,
                visible: false,
            })
    }

    fn mark_visible(&self, generation: u64) -> bool {
        let Ok(mut lifecycle) = self.lifecycle.lock() else {
            return false;
        };
        if lifecycle.generation != generation || !lifecycle.running {
            return false;
        }
        lifecycle.visible = true;
        true
    }

    fn mark_starting(&self, generation: u64) -> bool {
        let Ok(mut lifecycle) = self.lifecycle.lock() else {
            return false;
        };
        if lifecycle.generation != generation {
            return false;
        }
        lifecycle.starting = true;
        lifecycle.running = false;
        lifecycle.visible = false;
        true
    }

    fn frame_slot(&self) -> Arc<Mutex<Option<CameraFrame>>> {
        self.frame.clone()
    }

    fn frame(&self) -> Option<CameraFrame> {
        self.frame.lock().ok().and_then(|frame| frame.clone())
    }

    fn set_frame(&self, frame: Option<CameraFrame>) {
        if let Ok(mut current) = self.frame.lock() {
            *current = frame;
        }
    }

    fn remember_config(&self, config: &CameraConfig) {
        if let Ok(mut stored) = self.config.lock() {
            *stored = config.clone();
        }
    }

    fn config_snapshot(&self) -> CameraConfig {
        self.config
            .lock()
            .map(|config| config.clone())
            .unwrap_or_default()
    }

    fn has_capture(&self) -> bool {
        self.capture
            .lock()
            .map(|capture| capture.is_some())
            .unwrap_or(false)
    }

    fn recording_owned(&self) -> bool {
        self.ownership
            .lock()
            .map(|ownership| ownership.is_some())
            .unwrap_or(false)
    }

    fn stop_standalone_lifecycle(&self, generation: u64) -> bool {
        let Ok(ownership) = self.ownership.lock() else {
            return false;
        };
        if ownership.is_some() {
            return false;
        }
        let Ok(mut lifecycle) = self.lifecycle.lock() else {
            return false;
        };
        if lifecycle.generation != generation {
            return false;
        }
        lifecycle.starting = false;
        lifecycle.running = false;
        lifecycle.visible = false;
        true
    }

    fn recording_generation(&self) -> Option<u64> {
        self.ownership.lock().ok().and_then(|ownership| {
            ownership
                .as_ref()
                .map(|ownership| ownership.handoff.generation)
        })
    }

    fn recording_wanted(&self) -> Option<bool> {
        self.ownership
            .lock()
            .ok()
            .and_then(|ownership| ownership.as_ref().map(|ownership| ownership.handoff.wanted))
    }

    fn recording_requested(&self, generation: u64) -> bool {
        self.ownership
            .lock()
            .ok()
            .and_then(|ownership| {
                ownership.as_ref().map(|ownership| {
                    ownership.handoff.generation == generation && ownership.handoff.wanted
                })
            })
            .unwrap_or(false)
    }

    fn request_recording_preview(&self, generation: u64) -> bool {
        let Ok(mut ownership) = self.ownership.lock() else {
            return false;
        };
        let Some(ownership) = ownership.as_mut() else {
            return false;
        };
        if ownership.handoff.generation != generation {
            return false;
        }
        ownership.handoff.wanted = true;
        true
    }

    fn set_recording_wanted(&self, wanted: bool) {
        if let Ok(mut ownership) = self.ownership.lock()
            && let Some(ownership) = ownership.as_mut()
        {
            ownership.handoff.wanted = wanted;
        }
    }

    #[cfg(test)]
    fn handoff(&self) -> Option<PreviewHandoff> {
        self.ownership
            .lock()
            .ok()
            .and_then(|ownership| ownership.as_ref().map(|ownership| ownership.handoff))
    }

    fn release_ownership(&self, token: u64) -> Option<(PreviewHandoff, CameraLifecycle)> {
        let mut ownership = self.ownership.lock().ok()?;
        let current = ownership.as_ref()?;
        if current.token != token {
            return None;
        }
        let handoff = ownership.take()?.handoff;
        let mut lifecycle = self.lifecycle.lock().ok()?;
        if lifecycle.generation == handoff.generation {
            lifecycle.running = false;
        }
        Some((handoff, *lifecycle))
    }
}

impl PreviewHandoff {
    fn begin(lifecycle: CameraLifecycle) -> Self {
        Self {
            generation: lifecycle.generation,
            wanted: lifecycle.visible,
            synced: false,
        }
    }

    fn adopt_pending(&mut self, pending_generation: Option<u64>, lifecycle: CameraLifecycle) {
        if pending_generation == Some(self.generation)
            && (lifecycle.starting || lifecycle.running || lifecycle.visible)
        {
            self.wanted = true;
        }
    }

    fn should_restore(self, lifecycle: CameraLifecycle, capture_active: bool) -> bool {
        !self.synced && self.wanted && !capture_active && lifecycle.generation == self.generation
    }
}

impl RecordingPreview {
    pub(crate) fn acquire() -> Result<Self, String> {
        Self::acquire_runtime(shared_runtime())
    }

    fn acquire_runtime(runtime: Arc<CameraRuntime>) -> Result<Self, String> {
        let transition = runtime
            .transition
            .lock()
            .map_err(|_| "Camera preview state is unavailable".to_string())?;
        let session = {
            let ownership = runtime
                .ownership
                .lock()
                .map_err(|_| "Camera preview state is unavailable".to_string())?;
            if ownership.is_some() {
                return Err("Camera preview is already used by a recording".to_string());
            }
            take_capture(&runtime)
        };
        let pending_generation = session.as_ref().map(|session| session.generation);
        let token = {
            let mut ownership = runtime
                .ownership
                .lock()
                .map_err(|_| "Camera preview state is unavailable".to_string())?;
            let mut lifecycle = runtime
                .lifecycle
                .lock()
                .map_err(|_| "Camera preview state is unavailable".to_string())?;
            let token = runtime.next_token.fetch_add(1, Ordering::AcqRel);
            let mut handoff = PreviewHandoff::begin(*lifecycle);
            handoff.adopt_pending(pending_generation, *lifecycle);
            *ownership = Some(RecordingOwnership { token, handoff });
            lifecycle.starting = false;
            lifecycle.running = true;
            token
        };
        if let Some(session) = session {
            stop_capture_session(session);
        }
        drop(transition);
        Ok(Self {
            runtime,
            token,
            post_pending: Arc::new(AtomicBool::new(false)),
        })
    }

    pub(crate) fn publish(&self, pixels: Arc<[u8]>, width: i32, height: i32) {
        if pixels.is_empty() {
            return;
        }
        {
            let Ok(ownership) = self.runtime.ownership.lock() else {
                return;
            };
            let Some(ownership) = ownership.as_ref() else {
                return;
            };
            if ownership.token != self.token {
                return;
            }
            let generation = ownership.handoff.generation;
            let Ok(lifecycle) = self.runtime.lifecycle.lock() else {
                return;
            };
            if lifecycle.generation != generation || !lifecycle.visible {
                return;
            }
            self.runtime.set_frame(Some(CameraFrame {
                pixels: pixels.into(),
                width,
                height,
            }));
        }
        if self
            .post_pending
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let runtime = self.runtime.clone();
        let token = self.token;
        let pending = self.post_pending.clone();
        run_on_ui(move || {
            pending.store(false, Ordering::Release);
            post_recording_frame(&runtime, token);
        });
    }

    pub(crate) fn mark_started(&self) {
        if let Ok(mut ownership) = self.runtime.ownership.lock()
            && let Some(ownership) = ownership.as_mut()
            && ownership.token == self.token
        {
            ownership.handoff.synced = true;
        }
    }
}

fn post_recording_frame(runtime: &Arc<CameraRuntime>, token: u64) {
    let Ok(ownership) = runtime.ownership.lock() else {
        return;
    };
    let Some(ownership) = ownership.as_ref() else {
        return;
    };
    if ownership.token != token {
        return;
    }
    let generation = ownership.handoff.generation;
    let Ok(lifecycle) = runtime.lifecycle.lock() else {
        return;
    };
    if lifecycle.generation != generation || !lifecycle.visible {
        return;
    }
    let window = STATE.with(|state| {
        let state = state.borrow();
        match &state.runtime {
            Some(panel) if Arc::ptr_eq(panel, runtime) => state.window,
            _ => None,
        }
    });
    if let Some(window) = window {
        unsafe {
            let _ = PostMessageW(Some(window), WM_CAMERA_FRAME, WPARAM(0), LPARAM(0));
        }
    }
}

impl Drop for RecordingPreview {
    fn drop(&mut self) {
        let Ok(_transition) = self.runtime.transition.lock() else {
            return;
        };
        let Some((handoff, lifecycle)) = self.runtime.release_ownership(self.token) else {
            return;
        };
        let capture_active = self.runtime.has_capture();
        if !handoff.should_restore(lifecycle, capture_active) {
            return;
        }
        let runtime = self.runtime.clone();
        run_on_ui(move || restore_standalone_preview(&runtime, handoff.generation));
    }
}

struct PreviewSurface {
    dc: HDC,
    bitmap: HBITMAP,
    previous_bitmap: HGDIOBJ,
    brush: HBRUSH,
    width: i32,
    height: i32,
}

impl PreviewSurface {
    unsafe fn new(reference_dc: HDC, width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let dc = unsafe { CreateCompatibleDC(Some(reference_dc)) };
        if dc.is_invalid() {
            return None;
        }
        let bitmap = unsafe { CreateCompatibleBitmap(reference_dc, width, height) };
        if bitmap.is_invalid() {
            unsafe {
                let _ = DeleteDC(dc);
            }
            return None;
        }
        let brush = unsafe { CreateSolidBrush(COLORREF(0)) };
        if brush.is_invalid() {
            unsafe {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
            }
            return None;
        }
        let previous_bitmap = unsafe { SelectObject(dc, bitmap.into()) };
        Some(Self {
            dc,
            bitmap,
            previous_bitmap,
            brush,
            width,
            height,
        })
    }
}

impl Drop for PreviewSurface {
    fn drop(&mut self) {
        unsafe {
            if !self.previous_bitmap.is_invalid() {
                let _ = SelectObject(self.dc, self.previous_bitmap);
            }
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteObject(self.brush.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

struct CameraUiState {
    window: Option<HWND>,
    runtime: Option<Arc<CameraRuntime>>,
    surface: Option<PreviewSurface>,
    flipped: bool,
    content_protected: bool,
}

thread_local! {
    static STATE: RefCell<CameraUiState> = const { RefCell::new(CameraUiState {
        window: None,
        runtime: None,
        surface: None,
        flipped: false,
        content_protected: false,
    }) };
}

unsafe extern "system" fn wndproc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            paint(window);
            LRESULT(0)
        }
        WM_CAMERA_FRAME => {
            unsafe {
                let _ = InvalidateRect(Some(window), None, false);
            }
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTCAPTION as isize),
        WM_EXITSIZEMOVE => {
            emit_position(window);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let suggested = unsafe { &*(lparam.0 as *const RECT) };
            unsafe {
                let _ = SetWindowPos(
                    window,
                    Some(HWND_TOPMOST),
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOACTIVATE,
                );
            }
            update_region(window);
            let dpi = unsafe { GetDpiForWindow(window) };
            STATE.with(|state| {
                if let Some(runtime) = &state.borrow().runtime {
                    sync_preview_edge_for_dpi(runtime, dpi);
                }
            });
            emit_position(window);
            LRESULT(0)
        }
        WM_DESTROY => {
            STATE.with(|state| {
                let mut state = state.borrow_mut();
                if state.window == Some(window) {
                    state.surface = None;
                }
            });
            default_wndproc(window, message, wparam, lparam)
        }
        _ => default_wndproc(window, message, wparam, lparam),
    }
}

fn paint(window: HWND) {
    let (runtime, flipped, mut cached_surface) = STATE.with(|state| {
        let mut state = state.borrow_mut();
        (state.runtime.clone(), state.flipped, state.surface.take())
    });
    let frame = runtime.and_then(|runtime| runtime.frame());

    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(window, &mut paint);
        let mut bounds = RECT::default();
        let _ = GetClientRect(window, &mut bounds);
        let needs_new_surface = cached_surface
            .as_ref()
            .is_none_or(|surface| surface.width != bounds.right || surface.height != bounds.bottom);
        if needs_new_surface {
            cached_surface = PreviewSurface::new(dc, bounds.right, bounds.bottom);
        }
        if let Some(surface) = cached_surface.as_ref() {
            FillRect(surface.dc, &bounds, surface.brush);

            if let Some(frame) = frame
                && has_valid_rgb_frame(&frame)
            {
                let dpi = GetDpiForWindow(window).max(96);
                let padding = scale_for_dpi(SHADOW_PADDING, dpi);
                let preview = scale_for_dpi(PREVIEW_SIZE, dpi);
                let crop = frame.width.min(frame.height);
                let source_x = (frame.width - crop) / 2;
                let source_y = (frame.height - crop) / 2;
                let (destination_x, destination_width) = if flipped {
                    (padding + preview, -preview)
                } else {
                    (padding, preview)
                };
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: frame.width,
                        biHeight: -frame.height,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        biSizeImage: frame.pixels.len() as u32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let stretch_mode = if crop == preview {
                    COLORONCOLOR
                } else {
                    HALFTONE
                };
                let _ = SetStretchBltMode(surface.dc, stretch_mode);
                let _ = StretchDIBits(
                    surface.dc,
                    destination_x,
                    padding,
                    destination_width,
                    preview,
                    source_x,
                    source_y,
                    crop,
                    crop,
                    Some(frame.pixels.as_ptr().cast()),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
            let _ = BitBlt(
                dc,
                0,
                0,
                bounds.right,
                bounds.bottom,
                Some(surface.dc),
                0,
                0,
                SRCCOPY,
            );
        }
        let _ = EndPaint(window, &paint);
    }

    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.window == Some(window) {
            state.surface = cached_surface;
        }
    });
}

fn update_region(window: HWND) {
    let dpi = unsafe { GetDpiForWindow(window) }.max(96);
    let padding = scale_for_dpi(SHADOW_PADDING, dpi);
    let preview = scale_for_dpi(PREVIEW_SIZE, dpi);
    let radius = scale_for_dpi(130, dpi);
    unsafe {
        let region = CreateRoundRectRgn(
            padding,
            padding,
            padding + preview + 1,
            padding + preview + 1,
            radius,
            radius,
        );
        crate::overlay::apply_window_region(window, region);
    }
}

fn emit_position(window: HWND) {
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(window, &mut rect) }.is_err() {
        return;
    }
    STATE.with(|state| {
        if let Some(runtime) = &state.borrow().runtime
            && let Ok(mut position) = runtime.position.lock()
        {
            *position = Some((rect.left, rect.top));
        }
    });
    crate::protocol::send_event(
        "camera-preview:position-changed",
        Some(json!({ "x": rect.left, "y": rect.top })),
    );
}

fn set_content_protection(window: HWND, enabled: bool) -> bool {
    let affinity = if enabled {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    unsafe { SetWindowDisplayAffinity(window, affinity).is_ok() }
}

fn default_position(size: i32) -> (i32, i32) {
    let monitor = monitors()
        .into_iter()
        .find(|monitor| monitor.is_primary)
        .or_else(|| monitors().into_iter().next());
    let Some(monitor) = monitor else {
        return (100, 100);
    };
    (
        monitor.rect.right - size - 32,
        monitor.rect.bottom - size - 32,
    )
}

fn sync_preview_edge_for_dpi(runtime: &CameraRuntime, dpi: u32) {
    runtime
        .preview_edge
        .store(scale_for_dpi(PREVIEW_SIZE, dpi.max(96)), Ordering::Release);
}

fn create_or_update_window(
    runtime: Arc<CameraRuntime>,
    x: Option<i32>,
    y: Option<i32>,
    flipped: bool,
    content_protected: bool,
) -> Result<HWND, CameraWindowError> {
    if let Some(window) = STATE.with(|state| state.borrow().window) {
        if !set_content_protection(window, content_protected) {
            return Err(CameraWindowError::ContentProtection);
        }
        if let (Some(x), Some(y)) = (x, y) {
            unsafe {
                let _ = SetWindowPos(
                    window,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    0,
                    0,
                    SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
                );
            }
            if let Ok(mut position) = runtime.position.lock() {
                *position = Some((x, y));
            }
        }
        sync_preview_edge_for_dpi(&runtime, unsafe { GetDpiForWindow(window) });
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.runtime = Some(runtime);
            state.flipped = flipped;
            state.content_protected = content_protected;
        });
        return Ok(window);
    }

    ensure_window_class(CLASS_NAME, Some(wndproc), None);
    let rect = RECT {
        left: x.unwrap_or(100),
        top: y.unwrap_or(100),
        right: x.unwrap_or(100) + TOTAL_SIZE,
        bottom: y.unwrap_or(100) + TOTAL_SIZE,
    };
    let styles = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED;
    let window = create_popup_window(CLASS_NAME, styles, &rect).ok_or(CameraWindowError::Create)?;
    let _ = disable_window_transitions(window);
    let dpi = unsafe { GetDpiForWindow(window) }.max(96);
    let size = scale_for_dpi(TOTAL_SIZE, dpi);
    let position = match (x, y) {
        (Some(x), Some(y)) => (x, y),
        _ => runtime
            .position
            .lock()
            .ok()
            .and_then(|position| *position)
            .unwrap_or_else(|| default_position(size)),
    };
    unsafe {
        let _ = SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            position.0,
            position.1,
            size,
            size,
            SWP_NOACTIVATE,
        );
        let _ = SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA);
    }
    if !set_content_protection(window, content_protected) {
        unsafe {
            let _ = DestroyWindow(window);
        }
        return Err(CameraWindowError::ContentProtection);
    }
    update_region(window);
    sync_preview_edge_for_dpi(&runtime, unsafe { GetDpiForWindow(window) });
    if let Ok(mut stored) = runtime.position.lock() {
        *stored = Some(position);
    }
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.runtime = Some(runtime);
        state.flipped = flipped;
        state.content_protected = content_protected;
        state.window = Some(window);
    });
    Ok(window)
}

fn show_window(window: HWND, runtime: &CameraRuntime, generation: u64) -> bool {
    if !runtime.mark_visible(generation) {
        return false;
    }
    unsafe {
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
        );
    }
    true
}

fn hide_window_only(runtime: &CameraRuntime, generation: u64) {
    if !runtime.update_lifecycle(generation, None, Some(false)) {
        return;
    }
    if let Some(window) = STATE.with(|state| state.borrow().window) {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                window,
                windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
            );
        }
    }
}

fn hide_standalone_window(runtime: &CameraRuntime, generation: u64) {
    if runtime.recording_wanted() == Some(true) {
        return;
    }
    hide_window_only(runtime, generation);
}

fn destroy_preview_panel(runtime: &CameraRuntime) {
    let window = STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.runtime = None;
        state.surface = None;
        state.window.take()
    });
    if let Some(window) = window {
        unsafe {
            let _ = DestroyWindow(window);
        }
    }
    runtime.set_frame(None);
}

fn hide_recording_panel(runtime: &CameraRuntime, generation: u64) -> bool {
    if !runtime.update_lifecycle(generation, None, Some(false)) {
        return false;
    }
    runtime.set_recording_wanted(false);
    destroy_preview_panel(runtime);
    true
}

fn teardown_window(runtime: &CameraRuntime, generation: u64) -> bool {
    if runtime.recording_owned() {
        if runtime.lifecycle().visible {
            return false;
        }
        return hide_recording_panel(runtime, generation);
    }
    if !runtime.update_lifecycle(generation, Some(false), Some(false)) {
        return false;
    }
    destroy_preview_panel(runtime);
    if let Ok(mut position) = runtime.position.lock() {
        *position = None;
    }
    true
}

fn restore_standalone_preview(runtime: &Arc<CameraRuntime>, generation: u64) {
    if runtime.recording_owned() || !runtime.is_generation(generation) || runtime.has_capture() {
        return;
    }
    let config = runtime.config_snapshot();
    let content_protected = STATE.with(|state| state.borrow().content_protected);
    let window = match create_or_update_window(
        runtime.clone(),
        None,
        None,
        config.flipped,
        content_protected,
    ) {
        Ok(window) => window,
        Err(_) => return,
    };
    start_capture(config, runtime.clone(), window, generation, None);
}

fn requested_size(resolution: &str) -> (u32, u32) {
    match resolution {
        "1080p" => (1920, 1080),
        "480p" => (640, 480),
        "4k" => (3840, 2160),
        _ => (1280, 720),
    }
}

fn rgb_frame_byte_len(width: i32, height: i32) -> Option<usize> {
    let width = usize::try_from(width).ok().filter(|&w| w > 0)?;
    let height = usize::try_from(height).ok().filter(|&h| h > 0)?;
    width.checked_mul(height)?.checked_mul(4)
}

fn has_valid_rgb_frame(frame: &CameraFrame) -> bool {
    rgb_frame_byte_len(frame.width, frame.height)
        .is_some_and(|expected| frame.pixels.len() >= expected)
}

fn crop_and_downscale_bgra(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    target_edge: usize,
    dst: &mut Vec<u8>,
) -> Option<(i32, i32)> {
    let expected = src_w.checked_mul(src_h)?.checked_mul(4)?;
    if src_w == 0 || src_h == 0 || src.len() < expected {
        return None;
    }
    let crop = src_w.min(src_h);
    let out_edge = target_edge.max(1).min(crop);
    let out_len = out_edge.checked_mul(out_edge)?.checked_mul(4)?;
    let out_i32 = i32::try_from(out_edge).ok()?;
    dst.resize(out_len, 0);

    let src_x0 = (src_w - crop) / 2;
    let src_y0 = (src_h - crop) / 2;
    let src_stride = src_w * 4;
    let dst_stride = out_edge * 4;

    if out_edge == crop {
        for y in 0..crop {
            let src_row = (src_y0 + y) * src_stride + src_x0 * 4;
            let dst_row = y * dst_stride;
            dst[dst_row..dst_row + dst_stride].copy_from_slice(&src[src_row..src_row + dst_stride]);
        }
        return Some((out_i32, out_i32));
    }

    for oy in 0..out_edge {
        let sy0 = src_y0 + (oy * crop) / out_edge;
        let sy1 = (src_y0 + ((oy + 1) * crop) / out_edge)
            .max(sy0 + 1)
            .min(src_y0 + crop);
        let dst_row = oy * dst_stride;
        for ox in 0..out_edge {
            let sx0 = src_x0 + (ox * crop) / out_edge;
            let sx1 = (src_x0 + ((ox + 1) * crop) / out_edge)
                .max(sx0 + 1)
                .min(src_x0 + crop);
            let mut sum_b = 0u32;
            let mut sum_g = 0u32;
            let mut sum_r = 0u32;
            let mut sum_a = 0u32;
            let mut count = 0u32;
            for sy in sy0..sy1 {
                let row = sy * src_stride;
                for sx in sx0..sx1 {
                    let idx = row + sx * 4;
                    sum_b += u32::from(src[idx]);
                    sum_g += u32::from(src[idx + 1]);
                    sum_r += u32::from(src[idx + 2]);
                    sum_a += u32::from(src[idx + 3]);
                    count += 1;
                }
            }
            let out_idx = dst_row + ox * 4;
            dst[out_idx] = (sum_b / count) as u8;
            dst[out_idx + 1] = (sum_g / count) as u8;
            dst[out_idx + 2] = (sum_r / count) as u8;
            dst[out_idx + 3] = (sum_a / count) as u8;
        }
    }
    Some((out_i32, out_i32))
}

fn take_pooled_buffer(pool: &FramePool) -> Vec<u8> {
    pool.lock()
        .ok()
        .and_then(|mut buffers| buffers.pop())
        .unwrap_or_default()
}

fn sample_frame(
    sample: IMFSample,
    width: i32,
    height: i32,
    target_edge: i32,
    pool: &FramePool,
) -> Result<CameraFrame, String> {
    let expected = rgb_frame_byte_len(width, height)
        .ok_or_else(|| "Camera returned invalid frame dimensions".to_string())?;
    let buffer =
        unsafe { sample.ConvertToContiguousBuffer() }.map_err(|error| error.to_string())?;
    let mut pointer = std::ptr::null_mut();
    let mut length = 0;
    unsafe { buffer.Lock(&mut pointer, None, Some(&mut length)) }
        .map_err(|error| error.to_string())?;
    if pointer.is_null() || (length as usize) < expected {
        let _ = unsafe { buffer.Unlock() };
        return Err("Camera returned an incomplete frame".to_string());
    }
    let src = unsafe { std::slice::from_raw_parts(pointer, expected) };
    let mut data = take_pooled_buffer(pool);
    let edge = usize::try_from(target_edge.max(PREVIEW_SIZE)).unwrap_or(PREVIEW_SIZE as usize);
    let scaled = crop_and_downscale_bgra(src, width as usize, height as usize, edge, &mut data);
    let _ = unsafe { buffer.Unlock() };
    let (out_width, out_height) =
        scaled.ok_or_else(|| "Camera returned invalid frame dimensions".to_string())?;
    Ok(CameraFrame {
        pixels: FramePixels::Pooled(Arc::new(PooledPixels {
            data,
            pool: pool.clone(),
        })),
        width: out_width,
        height: out_height,
    })
}

struct MfGuard;

impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

fn capture_loop(
    config: CameraConfig,
    stop: Arc<AtomicBool>,
    interrupt: Arc<Mutex<Option<CaptureInterrupt>>>,
    frame: Arc<Mutex<Option<CameraFrame>>>,
    preview_edge: Arc<AtomicI32>,
    window_value: isize,
    ready: impl FnOnce(Result<(), String>),
) {
    if let Err(error) = retain_process_mta() {
        ready(Err(error.to_string()));
        return;
    }
    let _mta = MtaGuard::try_enter();
    if let Err(error) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
        ready(Err(error.to_string()));
        return;
    }
    let _mf = MfGuard;

    let result = (|| -> Result<(IMFMediaSource, IMFSourceReader, i32, i32), String> {
        let selected = select_camera(
            enumerate_cameras()?,
            config.device_id.as_deref(),
            config.device_name.as_deref(),
        )
        .map_err(|error| error.to_string())?;
        let activate = selected.activation;
        let source: IMFMediaSource =
            unsafe { activate.ActivateObject() }.map_err(|error| error.to_string())?;
        let mut attributes = None;
        unsafe { MFCreateAttributes(&mut attributes, 2) }.map_err(|error| error.to_string())?;
        let attributes =
            attributes.ok_or_else(|| "Source reader attributes unavailable".to_string())?;
        unsafe { attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) }
            .map_err(|error| error.to_string())?;
        unsafe { attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1) }
            .map_err(|error| error.to_string())?;
        let reader = unsafe { MFCreateSourceReaderFromMediaSource(&source, &attributes) }
            .map_err(|error| error.to_string())?;
        let media_type = unsafe { MFCreateMediaType() }.map_err(|error| error.to_string())?;
        let (width, height) = requested_size(&config.resolution);
        unsafe { media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video) }
            .map_err(|error| error.to_string())?;
        unsafe { media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32) }
            .map_err(|error| error.to_string())?;
        unsafe { media_type.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64) }
            .map_err(|error| error.to_string())?;
        unsafe {
            reader.SetCurrentMediaType(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                None,
                &media_type,
            )
        }
        .map_err(|error| error.to_string())?;
        let active_type =
            unsafe { reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32) }
                .map_err(|error| error.to_string())?;
        let packed = unsafe { active_type.GetUINT64(&MF_MT_FRAME_SIZE) }
            .map_err(|error| error.to_string())?;
        Ok((source, reader, (packed >> 32) as i32, packed as u32 as i32))
    })();

    let (source, reader, width, height) = match result {
        Ok(value) => value,
        Err(error) => {
            ready(Err(error));
            return;
        }
    };

    let Ok(mut active) = interrupt.lock() else {
        ready(Err("Camera interrupt state unavailable".to_string()));
        let _ = unsafe { source.Shutdown() };
        return;
    };
    *active = Some(CaptureInterrupt {
        reader: MtaInterface::new(reader.clone()),
        source: MtaInterface::new(source.clone()),
    });
    drop(active);
    if stop.load(Ordering::Acquire) {
        ready(Err("Camera preview was cancelled".to_string()));
        if let Ok(mut active) = interrupt.lock() {
            active.take();
        }
        let _ = unsafe { source.Shutdown() };
        return;
    }

    ready(Ok(()));
    let window = HWND(window_value as *mut core::ffi::c_void);
    let pool: FramePool = Arc::new(Mutex::new(Vec::with_capacity(MAX_POOLED_FRAMES)));
    while !stop.load(Ordering::Acquire) {
        let mut flags = 0u32;
        let mut sample = None;
        let read = unsafe {
            reader.ReadSample(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                0,
                None,
                Some(&mut flags),
                None,
                Some(&mut sample),
            )
        };
        if read.is_err() || flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break;
        }
        let Some(sample) = sample else {
            continue;
        };
        let target_edge = preview_edge.load(Ordering::Acquire);
        let Ok(next_frame) = sample_frame(sample, width, height, target_edge, &pool) else {
            continue;
        };
        if let Ok(mut current) = frame.lock() {
            *current = Some(next_frame);
        }
        if unsafe { PostMessageW(Some(window), WM_CAMERA_FRAME, WPARAM(0), LPARAM(0)) }.is_err() {
            break;
        }
    }

    if let Ok(mut active) = interrupt.lock() {
        active.take();
    }
    let _ = unsafe { source.Shutdown() };
}

fn take_capture(runtime: &CameraRuntime) -> Option<CaptureSession> {
    runtime
        .capture
        .lock()
        .ok()
        .and_then(|mut capture| capture.take())
}

fn take_capture_generation(runtime: &CameraRuntime, generation: u64) -> Option<CaptureSession> {
    let Ok(mut capture) = runtime.capture.lock() else {
        return None;
    };
    if capture
        .as_ref()
        .map(|session| session.generation != generation)
        .unwrap_or(true)
    {
        return None;
    }
    capture.take()
}

fn stop_capture_session(session: CaptureSession) {
    session.stop.store(true, Ordering::Release);
    let interrupt = session
        .interrupt
        .lock()
        .ok()
        .and_then(|mut interrupt| interrupt.take());
    if let Some(interrupt) = interrupt {
        let interrupter = std::thread::spawn(move || {
            let mta = MtaGuard::try_enter();
            if mta.is_entered() {
                unsafe {
                    interrupt.reader.with(|reader| {
                        let _ = reader.Flush(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32);
                    });
                    interrupt.source.with(|source| {
                        let _ = source.Shutdown();
                    });
                }
            }
            drop(interrupt);
        });
        let _ = interrupter.join();
    }
    let _ = session.thread.join();
}

fn stop_capture_session_async(runtime: Arc<CameraRuntime>, session: CaptureSession) {
    std::thread::spawn(move || {
        let Ok(_transition) = runtime.transition.lock() else {
            stop_capture_session(session);
            return;
        };
        stop_capture_session(session);
    });
}

fn stop_capture_async(
    runtime: Arc<CameraRuntime>,
    generation: u64,
    completion: impl FnOnce(Arc<CameraRuntime>, CaptureTransitionOutcome) + Send + 'static,
) {
    std::thread::spawn(move || {
        let outcome = match runtime.transition.lock() {
            Ok(_transition) => {
                if !runtime.is_generation(generation) {
                    CaptureTransitionOutcome::Replaced
                } else {
                    if let Some(session) = take_capture(&runtime) {
                        stop_capture_session(session);
                    }
                    if runtime.is_generation(generation) {
                        CaptureTransitionOutcome::Current
                    } else {
                        CaptureTransitionOutcome::Replaced
                    }
                }
            }
            Err(_) => CaptureTransitionOutcome::Failed,
        };
        let ui_runtime = runtime.clone();
        run_on_ui(move || {
            let outcome = match outcome {
                CaptureTransitionOutcome::Current if !ui_runtime.is_generation(generation) => {
                    CaptureTransitionOutcome::Replaced
                }
                outcome => outcome,
            };
            completion(ui_runtime, outcome);
        });
    });
}

fn show_adopted_preview(runtime: &CameraRuntime, generation: u64, window: HWND) -> bool {
    if !runtime.recording_requested(generation) {
        return false;
    }
    if !runtime.update_lifecycle(generation, Some(true), None) {
        return false;
    }
    show_window(window, runtime, generation)
}

fn respond_adopted_preview(
    runtime: &CameraRuntime,
    generation: u64,
    window: HWND,
    request_id: &Option<String>,
) {
    if show_adopted_preview(runtime, generation, window) {
        if let Some(request_id) = request_id {
            respond_success(request_id, json!({ "visible": true }));
        }
        return;
    }
    respond_camera_cancelled(request_id.as_deref());
}

fn complete_adopted_preview(
    runtime: Arc<CameraRuntime>,
    generation: u64,
    window_value: isize,
    request_id: Option<String>,
) {
    run_on_ui(move || {
        let window = HWND(window_value as *mut core::ffi::c_void);
        respond_adopted_preview(&runtime, generation, window, &request_id);
    });
}

fn start_capture(
    config: CameraConfig,
    runtime: Arc<CameraRuntime>,
    window: HWND,
    generation: u64,
    request_id: Option<String>,
) {
    let _transition = match runtime.transition.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            if !runtime.is_generation(generation) {
                respond_camera_cancelled(request_id.as_deref());
                return;
            }
            let window_value = window.0 as isize;
            let wait_runtime = runtime.clone();
            let resume_runtime = runtime.clone();
            std::thread::spawn(move || {
                let _guard = wait_runtime.transition.lock();
                if !wait_runtime.is_generation(generation) {
                    respond_camera_cancelled(request_id.as_deref());
                    return;
                }
                drop(_guard);
                run_on_ui(move || {
                    if !resume_runtime.is_generation(generation) {
                        respond_camera_cancelled(request_id.as_deref());
                        return;
                    }
                    let window = HWND(window_value as *mut core::ffi::c_void);
                    if !unsafe {
                        windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(window)).as_bool()
                    } {
                        respond_camera_cancelled(request_id.as_deref());
                        return;
                    }
                    start_capture(config, resume_runtime, window, generation, request_id);
                });
            });
            return;
        }
        Err(std::sync::TryLockError::Poisoned(_)) => {
            if let Some(request_id) = request_id {
                respond_error(
                    &request_id,
                    "CAMERA_ERROR",
                    "Camera transition state unavailable",
                );
            }
            return;
        }
    };
    if runtime.recording_owned() {
        if runtime.request_recording_preview(generation) {
            if !runtime.lifecycle().visible {
                runtime.set_frame(None);
            }
            respond_adopted_preview(&runtime, generation, window, &request_id);
            return;
        }
        respond_camera_cancelled(request_id.as_deref());
        return;
    }
    let preserve_frame = runtime.lifecycle().visible;
    if !runtime.update_lifecycle(generation, Some(false), Some(false)) {
        respond_camera_cancelled(request_id.as_deref());
        return;
    }
    if !preserve_frame {
        runtime.set_frame(None);
    }
    let frame = runtime.frame_slot();
    if !runtime.mark_starting(generation) {
        respond_camera_cancelled(request_id.as_deref());
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let interrupt = Arc::new(Mutex::new(None));
    let window_value = window.0 as isize;
    let thread_stop = stop.clone();
    let thread_interrupt = interrupt.clone();
    let thread_runtime = runtime.clone();
    let thread = std::thread::spawn(move || {
        let ready_runtime = thread_runtime.clone();
        let finished_runtime = thread_runtime.clone();
        let ready_stop = thread_stop.clone();
        capture_loop(
            config,
            thread_stop,
            thread_interrupt,
            frame,
            thread_runtime.preview_edge.clone(),
            window_value,
            move |result| match result {
                Ok(()) => {
                    if ready_runtime.recording_owned() {
                        complete_adopted_preview(
                            ready_runtime.clone(),
                            generation,
                            window_value,
                            request_id,
                        );
                        return;
                    }
                    if ready_stop.load(Ordering::Acquire)
                        || ready_runtime.generation() != generation
                    {
                        if ready_runtime.recording_owned() {
                            complete_adopted_preview(
                                ready_runtime.clone(),
                                generation,
                                window_value,
                                request_id,
                            );
                            return;
                        }
                        respond_camera_cancelled(request_id.as_deref());
                        return;
                    }
                    if !ready_runtime.update_lifecycle(generation, Some(true), None) {
                        respond_camera_cancelled(request_id.as_deref());
                        return;
                    }
                    let runtime = ready_runtime.clone();
                    run_on_ui(move || {
                        let window = HWND(window_value as *mut core::ffi::c_void);
                        if runtime.recording_owned() {
                            respond_adopted_preview(&runtime, generation, window, &request_id);
                            return;
                        }
                        let lifecycle = runtime.lifecycle();
                        if lifecycle.generation != generation || !lifecycle.running {
                            if let Some(request_id) = request_id {
                                respond_error(
                                    &request_id,
                                    "CAMERA_ERROR",
                                    "Camera stopped before preview became visible",
                                );
                            }
                            return;
                        }
                        if show_window(window, &runtime, generation) {
                            if let Some(request_id) = request_id.as_deref() {
                                respond_success(request_id, json!({ "visible": true }));
                            }
                        } else {
                            respond_camera_cancelled(request_id.as_deref());
                        }
                    });
                }
                Err(error) => {
                    if ready_runtime.recording_owned() {
                        complete_adopted_preview(
                            ready_runtime.clone(),
                            generation,
                            window_value,
                            request_id,
                        );
                        return;
                    }
                    let current = ready_runtime.stop_standalone_lifecycle(generation);
                    if let Some(request_id) = request_id {
                        respond_error(&request_id, "CAMERA_ERROR", &error);
                    }
                    if current {
                        let runtime = ready_runtime.clone();
                        run_on_ui(move || hide_standalone_window(&runtime, generation));
                    }
                }
            },
        );
        if finished_runtime.stop_standalone_lifecycle(generation) {
            let runtime = finished_runtime.clone();
            run_on_ui(move || hide_standalone_window(&runtime, generation));
        }
    });
    let session = CaptureSession {
        generation,
        stop,
        interrupt,
        thread,
    };
    let stored = match runtime.capture.lock() {
        Ok(mut capture) => {
            let replaced = capture.replace(session);
            drop(capture);
            if let Some(replaced) = replaced {
                stop_capture_session_async(runtime.clone(), replaced);
            }
            true
        }
        Err(_) => {
            session.stop.store(true, Ordering::Release);
            stop_capture_session_async(runtime.clone(), session);
            false
        }
    };
    if stored
        && !runtime.is_generation(generation)
        && let Some(session) = take_capture_generation(&runtime, generation)
    {
        stop_capture_session_async(runtime.clone(), session);
    }
}

fn show_preview_request(
    runtime: Arc<CameraRuntime>,
    config: CameraConfig,
    changed: bool,
    x: Option<i32>,
    y: Option<i32>,
    request_id: String,
) {
    if runtime.recording_owned() {
        show_recording_panel(runtime, config, x, y, request_id);
        return;
    }
    let lifecycle = runtime.lifecycle();
    let restart = changed || !lifecycle.running;
    let generation = if restart {
        runtime.advance_generation()
    } else {
        lifecycle.generation
    };
    if !runtime.is_generation(generation) {
        respond_camera_cancelled(Some(&request_id));
        return;
    }
    if !restart {
        let content_protected = STATE.with(|state| state.borrow().content_protected);
        let window =
            match create_or_update_window(runtime.clone(), x, y, config.flipped, content_protected)
            {
                Ok(window) => window,
                Err(error) => {
                    respond_window_error(&request_id, error);
                    return;
                }
            };
        if show_window(window, &runtime, generation) {
            respond_success(&request_id, json!({ "visible": true }));
        } else {
            respond_camera_cancelled(Some(&request_id));
        }
        return;
    }
    hide_standalone_window(&runtime, generation);
    stop_capture_async(runtime, generation, move |runtime, outcome| match outcome {
        CaptureTransitionOutcome::Replaced => respond_camera_cancelled(Some(&request_id)),
        CaptureTransitionOutcome::Failed => respond_error(
            &request_id,
            "CAMERA_ERROR",
            "Camera transition state unavailable",
        ),
        CaptureTransitionOutcome::Current => {
            let content_protected = STATE.with(|state| state.borrow().content_protected);
            let window = match create_or_update_window(
                runtime.clone(),
                x,
                y,
                config.flipped,
                content_protected,
            ) {
                Ok(window) => window,
                Err(error) => {
                    let _ = teardown_window(&runtime, generation);
                    respond_window_error(&request_id, error);
                    return;
                }
            };
            start_capture(config, runtime, window, generation, Some(request_id));
        }
    });
}

fn show_recording_panel(
    runtime: Arc<CameraRuntime>,
    config: CameraConfig,
    x: Option<i32>,
    y: Option<i32>,
    request_id: String,
) {
    let Some(generation) = runtime.recording_generation() else {
        show_preview_request(runtime, config, false, x, y, request_id);
        return;
    };
    runtime.set_recording_wanted(true);
    if !runtime.update_lifecycle(generation, Some(true), None) {
        respond_camera_cancelled(Some(&request_id));
        return;
    }
    let content_protected = STATE.with(|state| state.borrow().content_protected);
    let window =
        match create_or_update_window(runtime.clone(), x, y, config.flipped, content_protected) {
            Ok(window) => window,
            Err(error) => {
                respond_window_error(&request_id, error);
                return;
            }
        };
    if show_window(window, &runtime, generation) {
        respond_success(&request_id, json!({ "visible": true }));
    } else {
        respond_camera_cancelled(Some(&request_id));
    }
}

fn hide_preview_request(runtime: Arc<CameraRuntime>, request_id: String) {
    let generation = runtime.advance_generation();
    if runtime.recording_owned() {
        if hide_recording_panel(&runtime, generation) {
            respond_success(&request_id, json!({ "visible": false }));
        } else {
            respond_camera_cancelled(Some(&request_id));
        }
        return;
    }
    if !runtime.is_generation(generation) {
        respond_camera_cancelled(Some(&request_id));
        return;
    }
    hide_window_only(&runtime, generation);
    stop_capture_async(runtime, generation, move |runtime, outcome| match outcome {
        CaptureTransitionOutcome::Replaced => respond_camera_cancelled(Some(&request_id)),
        CaptureTransitionOutcome::Failed => respond_error(
            &request_id,
            "CAMERA_ERROR",
            "Camera transition state unavailable",
        ),
        CaptureTransitionOutcome::Current => {
            if teardown_window(&runtime, generation) {
                respond_success(&request_id, json!({ "visible": false }));
            } else {
                respond_camera_cancelled(Some(&request_id));
            }
        }
    });
}

fn update_preview_request(
    runtime: Arc<CameraRuntime>,
    config: CameraConfig,
    changed: bool,
    x: Option<i32>,
    y: Option<i32>,
) {
    if runtime.recording_owned() {
        if STATE.with(|state| state.borrow().window.is_none()) {
            return;
        }
        let content_protected = STATE.with(|state| state.borrow().content_protected);
        let _ = create_or_update_window(runtime.clone(), x, y, config.flipped, content_protected);
        return;
    }
    let lifecycle = runtime.lifecycle();
    let generation = if changed {
        runtime.advance_generation()
    } else {
        lifecycle.generation
    };
    if !runtime.is_generation(generation) {
        return;
    }
    if STATE.with(|state| state.borrow().window.is_none()) {
        return;
    }
    if changed {
        hide_standalone_window(&runtime, generation);
        stop_capture_async(runtime, generation, move |runtime, outcome| {
            if !matches!(outcome, CaptureTransitionOutcome::Current) {
                return;
            }
            if STATE.with(|state| state.borrow().window.is_none()) {
                return;
            }
            let content_protected = STATE.with(|state| state.borrow().content_protected);
            let window = match create_or_update_window(
                runtime.clone(),
                x,
                y,
                config.flipped,
                content_protected,
            ) {
                Ok(window) => window,
                Err(_) => {
                    let _ = teardown_window(&runtime, generation);
                    return;
                }
            };
            start_capture(config, runtime, window, generation, None);
        });
        return;
    }
    let content_protected = STATE.with(|state| state.borrow().content_protected);
    let _ = create_or_update_window(runtime.clone(), x, y, config.flipped, content_protected);
}

pub struct CameraPreviewModule {
    config: CameraConfig,
    runtime: Arc<CameraRuntime>,
}

impl CameraPreviewModule {
    pub fn new() -> Self {
        Self {
            config: CameraConfig::default(),
            runtime: shared_runtime(),
        }
    }
}

impl Module for CameraPreviewModule {
    fn name(&self) -> &'static str {
        CAMERA_PREVIEW_MODULE
    }

    fn handle(&mut self, request: &Request) -> Reply {
        match CameraPreviewMethod::parse(&request.method) {
            Some(CameraPreviewMethod::Show) => {
                let request_params: CameraPreviewRequest = match params(request) {
                    Ok(params) => params,
                    Err(error) => return Reply::Now(Err(error)),
                };
                let previous = self.config.clone();
                self.config.device_id = request_params.device_id;
                self.config.device_name = request_params.device_name;
                self.config.resolution = request_params.resolution.unwrap_or_else(|| "720p".into());
                self.config.flipped = request_params.flipped.unwrap_or(false);
                let changed = previous.device_id != self.config.device_id
                    || previous.device_name != self.config.device_name
                    || previous.resolution != self.config.resolution;
                let config = self.config.clone();
                self.runtime.remember_config(&config);
                let x = request_params.x;
                let y = request_params.y;
                let request_id = request.id.clone();
                let runtime = self.runtime.clone();
                run_on_ui(move || {
                    show_preview_request(runtime, config, changed, x, y, request_id);
                });
                Reply::Deferred
            }
            Some(CameraPreviewMethod::Hide) => {
                let request_id = request.id.clone();
                let runtime = self.runtime.clone();
                run_on_ui(move || hide_preview_request(runtime, request_id));
                Reply::Deferred
            }
            Some(CameraPreviewMethod::Update) => {
                let request_params: CameraPreviewUpdateRequest = match params(request) {
                    Ok(params) => params,
                    Err(error) => return Reply::Now(Err(error)),
                };
                let mut changed = false;
                if let UpdateField::Value(value) = request_params.device_id {
                    changed |= value != self.config.device_id;
                    self.config.device_id = value;
                }
                if let UpdateField::Value(value) = request_params.device_name {
                    changed |= value != self.config.device_name;
                    self.config.device_name = value;
                }
                if let Some(resolution) = request_params.resolution {
                    changed |= resolution != self.config.resolution;
                    self.config.resolution = resolution;
                }
                if let Some(flipped) = request_params.flipped {
                    self.config.flipped = flipped;
                }
                let x = request_params.x;
                let y = request_params.y;
                let config = self.config.clone();
                self.runtime.remember_config(&config);
                let runtime = self.runtime.clone();
                run_on_ui(move || {
                    update_preview_request(runtime, config, changed, x, y);
                });
                Reply::Now(Ok(Some(json!({ "updated": true }))))
            }
            Some(CameraPreviewMethod::SetContentProtection) => {
                let content_protection: ContentProtectionRequest = match params(request) {
                    Ok(params) => params,
                    Err(error) => return Reply::Now(Err(error)),
                };
                self.config.content_protected = content_protection.enabled;
                let enabled = self.config.content_protected;
                let request_id = request.id.clone();
                run_on_ui(move || {
                    if let Some(window) = STATE.with(|state| state.borrow().window)
                        && !set_content_protection(window, enabled)
                    {
                        respond_error(
                            &request_id,
                            "CONTENT_PROTECTION_ERROR",
                            "Failed to update camera preview content protection",
                        );
                        return;
                    }
                    STATE.with(|state| state.borrow_mut().content_protected = enabled);
                    respond_success(&request_id, json!({ "protected": enabled }));
                });
                Reply::Deferred
            }
            None => method_not_found(&request.method),
        }
    }
}

#[cfg(test)]
mod handoff_tests {
    use super::*;

    fn live_runtime() -> (Arc<CameraRuntime>, u64) {
        let runtime = Arc::new(CameraRuntime::new());
        let generation = runtime.advance_generation();
        runtime.update_lifecycle(generation, Some(true), Some(true));
        runtime.set_frame(Some(CameraFrame {
            pixels: FramePixels::Shared(Arc::from(vec![9u8; 16])),
            width: 2,
            height: 2,
        }));
        (runtime, generation)
    }

    #[test]
    fn recording_handoff_keeps_preview_and_retains_frame() {
        let (runtime, generation) = live_runtime();
        let preview = RecordingPreview::acquire_runtime(runtime.clone()).expect("handoff");

        let handoff = runtime.handoff().expect("ownership");
        assert_eq!(handoff.generation, generation);
        assert!(handoff.should_restore(runtime.lifecycle(), false));
        assert!(runtime.recording_owned());
        let lifecycle = runtime.lifecycle();
        assert!(lifecycle.running);
        assert!(lifecycle.visible);

        let retained = runtime.frame().expect("retained frame");
        assert_eq!((retained.width, retained.height), (2, 2));
        assert_eq!(retained.pixels.len(), 16);

        preview.mark_started();
        assert!(
            !runtime
                .handoff()
                .expect("ownership")
                .should_restore(runtime.lifecycle(), false)
        );
        drop(preview);

        assert!(!runtime.recording_owned());
        let lifecycle = runtime.lifecycle();
        assert!(!lifecycle.running);
        assert!(lifecycle.visible);
        assert!(runtime.frame().is_some());
    }

    #[test]
    fn recording_handoff_restore_uses_wanted_not_visible() {
        let (runtime, generation) = live_runtime();
        let preview = RecordingPreview::acquire_runtime(runtime.clone()).expect("handoff");

        let handoff = runtime.handoff().expect("ownership");
        assert!(handoff.should_restore(runtime.lifecycle(), false));

        runtime.set_recording_wanted(false);
        let hidden = runtime.handoff().expect("ownership");
        assert!(!hidden.should_restore(runtime.lifecycle(), false));

        runtime.set_recording_wanted(true);
        runtime.update_lifecycle(generation, None, Some(false));
        let pending = runtime.handoff().expect("ownership");
        assert!(pending.should_restore(runtime.lifecycle(), false));

        runtime.update_lifecycle(generation, None, Some(true));
        assert!(runtime.frame().is_some());
        assert!(
            !PreviewHandoff {
                generation: generation.wrapping_add(1),
                wanted: true,
                synced: false,
            }
            .should_restore(runtime.lifecycle(), false)
        );

        preview.mark_started();
        assert!(
            !runtime
                .handoff()
                .expect("ownership")
                .should_restore(runtime.lifecycle(), false)
        );
        drop(preview);
        assert!(!runtime.recording_owned());
    }

    fn pending_session(generation: u64) -> CaptureSession {
        CaptureSession {
            generation,
            stop: Arc::new(AtomicBool::new(false)),
            interrupt: Arc::new(Mutex::new(None)),
            thread: std::thread::spawn(|| {}),
        }
    }

    #[test]
    fn recording_handoff_adopts_only_a_matching_pending_generation() {
        let runtime = Arc::new(CameraRuntime::new());
        let generation = runtime.advance_generation();
        assert!(runtime.mark_starting(generation));
        *runtime.capture.lock().expect("capture") = Some(pending_session(generation));
        let preview = RecordingPreview::acquire_runtime(runtime.clone()).expect("handoff");
        let handoff = runtime.handoff().expect("ownership");
        assert_eq!(handoff.generation, generation);
        assert!(handoff.wanted);
        assert!(!runtime.lifecycle().visible);
        assert!(handoff.should_restore(runtime.lifecycle(), false));
        preview.mark_started();
        drop(preview);

        let runtime = Arc::new(CameraRuntime::new());
        let generation = runtime.advance_generation();
        assert!(runtime.mark_starting(generation));
        *runtime.capture.lock().expect("capture") =
            Some(pending_session(generation.wrapping_add(1)));
        let preview = RecordingPreview::acquire_runtime(runtime.clone()).expect("handoff");
        assert!(!runtime.handoff().expect("ownership").wanted);
        preview.mark_started();
        drop(preview);
    }

    #[test]
    fn stopped_standalone_session_is_not_adopted() {
        let runtime = Arc::new(CameraRuntime::new());
        let generation = runtime.advance_generation();
        *runtime.capture.lock().expect("capture") = Some(pending_session(generation));
        let preview = RecordingPreview::acquire_runtime(runtime.clone()).expect("handoff");
        let handoff = runtime.handoff().expect("ownership");
        assert_eq!(handoff.generation, generation);
        assert!(!handoff.wanted);
        assert!(!handoff.should_restore(runtime.lifecycle(), false));
        preview.mark_started();
        drop(preview);
        assert!(!runtime.recording_owned());
    }

    #[test]
    fn recording_hide_releases_cached_frame_and_keeps_position() {
        let (runtime, visible_generation) = live_runtime();
        let preview = RecordingPreview::acquire_runtime(runtime.clone()).expect("handoff");
        if let Ok(mut position) = runtime.position.lock() {
            *position = Some((11, 22));
        }

        let hidden_generation = runtime.advance_generation();
        assert!(hide_recording_panel(&runtime, hidden_generation));
        assert!(!runtime.mark_visible(visible_generation));
        assert!(runtime.frame().is_none());
        assert!(!runtime.lifecycle().visible);
        assert!(runtime.recording_owned());

        preview.publish(Arc::from(vec![1u8; 16]), 2, 2);
        assert!(runtime.frame().is_none());

        let position = *runtime.position.lock().expect("position");
        assert_eq!(position, Some((11, 22)));

        preview.mark_started();
        drop(preview);
    }

    #[test]
    fn generation_advance_clears_old_restore_intent() {
        let (runtime, generation) = live_runtime();
        let preview = RecordingPreview::acquire_runtime(runtime.clone()).expect("handoff");
        assert!(runtime.handoff().expect("ownership").wanted);

        let advanced = runtime.advance_generation();
        let handoff = runtime.handoff().expect("ownership");
        assert_eq!(handoff.generation, advanced);
        assert_ne!(advanced, generation);
        assert!(!handoff.wanted);
        assert!(!handoff.should_restore(runtime.lifecycle(), false));
        assert!(
            PreviewHandoff {
                generation: advanced,
                wanted: true,
                synced: false,
            }
            .should_restore(runtime.lifecycle(), false)
        );
        assert!(!runtime.mark_visible(generation));

        preview.mark_started();
        drop(preview);
        assert!(!runtime.recording_owned());
    }

    #[test]
    fn handoff_rejects_a_stale_standalone_stop_and_hide() {
        let (runtime, generation) = live_runtime();
        let preview = RecordingPreview::acquire_runtime(runtime.clone()).expect("handoff");

        assert!(!runtime.stop_standalone_lifecycle(generation));
        hide_standalone_window(&runtime, generation);
        let lifecycle = runtime.lifecycle();
        assert!(lifecycle.running);
        assert!(lifecycle.visible);

        preview.mark_started();
        drop(preview);
        assert!(!runtime.lifecycle().running);
        assert!(runtime.lifecycle().visible);
    }

    #[test]
    fn recording_handoff_rejects_a_second_owner() {
        let (runtime, _) = live_runtime();
        let preview = RecordingPreview::acquire_runtime(runtime.clone()).expect("handoff");
        assert!(RecordingPreview::acquire_runtime(runtime.clone()).is_err());
        preview.mark_started();
        drop(preview);
        assert!(!runtime.recording_owned());
    }

    #[test]
    fn rgb_frame_validation_rejects_short_or_invalid_dimensions() {
        assert!(has_valid_rgb_frame(&CameraFrame {
            pixels: FramePixels::Shared(Arc::from(vec![0u8; 4 * 2 * 4])),
            width: 4,
            height: 2,
        }));
        assert!(!has_valid_rgb_frame(&CameraFrame {
            pixels: FramePixels::Shared(Arc::from(vec![0u8; 4 * 2 * 4 - 1])),
            width: 4,
            height: 2,
        }));
        assert!(!has_valid_rgb_frame(&CameraFrame {
            pixels: FramePixels::Shared(Arc::from(vec![0u8; 16])),
            width: 0,
            height: 2,
        }));
        assert!(!has_valid_rgb_frame(&CameraFrame {
            pixels: FramePixels::Shared(Arc::from(vec![0u8; 16])),
            width: -4,
            height: 2,
        }));
        assert!(!has_valid_rgb_frame(&CameraFrame {
            pixels: FramePixels::Shared(Arc::from(vec![0u8; 16])),
            width: i32::MAX,
            height: i32::MAX,
        }));
    }

    #[test]
    fn crop_and_downscale_bgra_center_crops_and_averages() {
        let mut src = vec![0u8; 8 * 4 * 4];
        for y in 0..4 {
            for x in 0..8 {
                let idx = (y * 8 + x) * 4;
                if (2..6).contains(&x) {
                    src[idx..idx + 4].copy_from_slice(&[20, 40, 80, 255]);
                } else {
                    src[idx..idx + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
        let mut dst = Vec::new();
        assert_eq!(
            crop_and_downscale_bgra(&src, 8, 4, 2, &mut dst),
            Some((2, 2))
        );
        assert_eq!(dst.len(), 2 * 2 * 4);
        assert!(
            dst.as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [20, 40, 80, 255])
        );
    }

    #[test]
    fn preview_edge_tracks_post_move_dpi() {
        let runtime = CameraRuntime::new();
        sync_preview_edge_for_dpi(&runtime, 0);
        assert_eq!(runtime.preview_edge.load(Ordering::Acquire), PREVIEW_SIZE);
        sync_preview_edge_for_dpi(&runtime, 192);
        assert_eq!(
            runtime.preview_edge.load(Ordering::Acquire),
            PREVIEW_SIZE * 2
        );
    }

    #[test]
    fn pooled_pixels_return_buffer_to_pool_on_drop() {
        let pool: FramePool = Arc::new(Mutex::new(Vec::new()));
        let mut data = take_pooled_buffer(&pool);
        data.resize(64, 7);
        let original_ptr = data.as_ptr();
        let frame = FramePixels::Pooled(Arc::new(PooledPixels {
            data,
            pool: pool.clone(),
        }));
        assert_eq!(frame.len(), 64);
        drop(frame);
        let recycled = take_pooled_buffer(&pool);
        assert_eq!(recycled.as_ptr(), original_ptr);
    }
}
