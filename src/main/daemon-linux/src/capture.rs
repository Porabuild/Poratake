use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context as _, Result, anyhow};
use image::{DynamicImage, Rgba, RgbaImage};
use poratake_daemon_common::geometry::fit_rect_pixels;
use poratake_daemon_common::geometry::{
    CaptureAreaRequest, CaptureRect, CaptureWindowRequest, DisplayCaptureContext, DisplayInfo,
    DisplayOrigin, WindowBounds, WindowInfo,
};
use xcb::{
    Xid, XidNew, composite,
    randr::{GetCrtcInfo, GetOutputInfo, GetOutputPrimary, GetScreenResources},
    shm, x,
};

use crate::Backend;

const MIN_WINDOW_SIZE: u16 = 50;

#[derive(Clone)]
pub struct FrozenFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: SharedPixels,
    pub origin: DisplayOrigin,
    #[cfg_attr(
        not(feature = "wayland"),
        expect(dead_code, reason = "only read when wayland capture is enabled")
    )]
    pub logical_size: Option<(u32, u32)>,
}

#[derive(Clone)]
pub struct SharedPixels(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedPixels {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

#[derive(Clone, Default)]
pub struct FrozenFrames(Arc<Mutex<Vec<FrozenFrame>>>);

impl FrozenFrames {
    pub fn replace(&self, frames: Vec<FrozenFrame>) {
        *self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = frames;
    }

    pub fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    fn crop(&self, capture: &DisplayCaptureContext) -> Option<RgbaImage> {
        let frames = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        frames.iter().find_map(|frame| {
            #[cfg(feature = "wayland")]
            if let Some(logical_size) = frame.logical_size {
                let extent = crate::screencast::SourceExtent {
                    pixel_size: (frame.width, frame.height),
                    logical_size: Some(logical_size),
                };
                return crate::screencast::capture_crop_on(capture, extent, Some(frame.origin))
                    .ok()
                    .and_then(|pixel_rect| {
                        crop_frozen_frame(
                            frame,
                            CaptureRect {
                                x: frame.origin.x + pixel_rect.x as i32,
                                y: frame.origin.y + pixel_rect.y as i32,
                                width: pixel_rect.width as i32,
                                height: pixel_rect.height as i32,
                            },
                        )
                    });
            }
            contains_region(
                frame.origin,
                (frame.width as i32, frame.height as i32),
                capture.rect,
            )
            .then(|| crop_frozen_frame(frame, capture.rect))
            .flatten()
        })
    }
}

pub(crate) fn x11_connection() -> Result<(xcb::Connection, usize)> {
    let (connection, screen_number) = xcb::Connection::connect_with_extensions(
        None,
        &[xcb::Extension::RandR],
        &[xcb::Extension::Composite, xcb::Extension::Shm],
    )
    .context("could not connect to the X11 display")?;
    Ok((connection, screen_number as usize))
}

/// The screen a connection was opened on, for root-window operations.
pub(crate) fn x11_screen(connection: &xcb::Connection, screen_number: usize) -> Result<&x::Screen> {
    connection
        .get_setup()
        .roots()
        .nth(screen_number)
        .ok_or_else(|| anyhow!("X11 did not expose a screen"))
}

pub fn list_displays(backend: Backend) -> Result<Vec<DisplayInfo>> {
    match backend {
        Backend::Wayland => {
            #[cfg(feature = "wayland")]
            {
                return crate::screencast::list_displays();
            }
            #[cfg(not(feature = "wayland"))]
            return Err(anyhow!(
                "Wayland capture support was not included in this build"
            ));
        }
        Backend::X11 => {}
        Backend::Headless => {
            return Err(anyhow!(
                "display discovery is only available in X11 or Wayland sessions"
            ));
        }
    }
    let (connection, screen_number) = x11_connection()?;
    let screen = x11_screen(&connection, screen_number)?;
    let resources = connection
        .wait_for_reply(connection.send_request(&GetScreenResources {
            window: screen.root(),
        }))
        .context("could not list X11 displays")?;
    let primary = connection
        .wait_for_reply(connection.send_request(&GetOutputPrimary {
            window: screen.root(),
        }))
        .context("could not identify the primary X11 display")?
        .output();
    let mut displays = Vec::new();
    for output in resources.outputs() {
        let info = connection
            .wait_for_reply(connection.send_request(&GetOutputInfo {
                output: *output,
                config_timestamp: resources.config_timestamp(),
            }))
            .context("could not read an X11 display")?;
        if info.connection() != xcb::randr::Connection::Connected || info.crtc().resource_id() == 0
        {
            continue;
        }
        let crtc = connection
            .wait_for_reply(connection.send_request(&GetCrtcInfo {
                crtc: info.crtc(),
                config_timestamp: resources.config_timestamp(),
            }))
            .context("could not read X11 display geometry")?;
        displays.push(DisplayInfo {
            rect: CaptureRect {
                x: crtc.x() as i32,
                y: crtc.y() as i32,
                width: crtc.width() as i32,
                height: crtc.height() as i32,
            },
            primary: *output == primary,
        });
    }
    if displays.is_empty() {
        return Err(anyhow!("X11 did not expose a connected display"));
    }
    Ok(displays)
}

pub fn capture_area_to_file(
    backend: Backend,
    capture: &CaptureAreaRequest,
    frozen: &FrozenFrames,
) -> Result<()> {
    let rect = capture.capture.rect;
    if !rect.has_positive_size() {
        return Err(anyhow!("capture area must have positive dimensions"));
    }

    if capture.cached
        && let Some(image) = frozen.crop(&capture.capture)
    {
        return save_png(image, &capture.path);
    }

    let cropped = match backend {
        Backend::Wayland => capture_wayland_area(&capture.capture)?,
        Backend::X11 => {
            let (image, origin) = capture_x11_frame(rect)?;
            crop_on_display(&image, rect, origin)?
        }
        Backend::Headless => {
            return Err(anyhow!("Linux capture needs an X11 or Wayland session"));
        }
    };

    save_png(cropped, &capture.path)
}

pub fn capture_area_pixels(backend: Backend, rect: CaptureRect) -> Result<RgbaImage> {
    if backend != Backend::X11 {
        return Err(anyhow!("scroll capture is only available in X11 sessions"));
    }
    if !rect.has_positive_size() {
        return Err(anyhow!("capture area must have positive dimensions"));
    }
    let (image, origin) = capture_x11_frame(rect)?;
    crop_on_display(&image, rect, origin)
}

pub fn capture_display_frames(backend: Backend) -> Result<Vec<FrozenFrame>> {
    match backend {
        Backend::Wayland => {
            #[cfg(feature = "wayland")]
            {
                crate::screencast::capture_display_frames().map(|frames| {
                    frames
                        .into_iter()
                        .map(|(image, origin, logical)| {
                            let (width, height) = image.dimensions();
                            FrozenFrame {
                                width,
                                height,
                                pixels: SharedPixels(Arc::new(image.into_raw())),
                                origin,
                                logical_size: Some(logical),
                            }
                        })
                        .collect()
                })
            }
            #[cfg(not(feature = "wayland"))]
            Err(anyhow!(
                "Wayland capture support was not included in this build"
            ))
        }
        Backend::X11 => list_displays(backend)?
            .into_iter()
            .map(|display| {
                let (image, origin) = capture_x11_frame(display.rect)?;
                let width = image.width();
                let height = image.height();
                Ok(FrozenFrame {
                    width,
                    height,
                    pixels: SharedPixels(Arc::new(image.into_raw())),
                    origin,
                    logical_size: None,
                })
            })
            .collect(),
        Backend::Headless => Err(anyhow!("freeze screen needs an X11 or Wayland session")),
    }
}

pub struct X11FreezeOverlay {
    connection: Arc<xcb::Connection>,
    windows: Vec<x::Window>,
}

impl Drop for X11FreezeOverlay {
    fn drop(&mut self) {
        for window in self.windows.drain(..) {
            self.connection.send_request(&x::DestroyWindow { window });
        }
        let _ = self.connection.flush();
        let _ = self
            .connection
            .wait_for_reply(self.connection.send_request(&x::GetInputFocus {}));
    }
}

pub enum FreezeOverlay {
    X11 { _overlay: X11FreezeOverlay },
    Wayland,
}

pub fn present_frozen_frames(backend: Backend, frames: &[FrozenFrame]) -> Result<FreezeOverlay> {
    match backend {
        Backend::X11 => {
            let (connection, screen_number) = x11_connection()?;
            present_frozen_frames_on(Arc::new(connection), screen_number, frames)
                .map(|_overlay| FreezeOverlay::X11 { _overlay })
        }
        Backend::Wayland => Ok(FreezeOverlay::Wayland),
        Backend::Headless => Err(anyhow!("freeze screen needs an X11 or Wayland session")),
    }
}

fn present_frozen_frames_on(
    connection: Arc<xcb::Connection>,
    screen_number: usize,
    frames: &[FrozenFrame],
) -> Result<X11FreezeOverlay> {
    let mut overlay = X11FreezeOverlay {
        connection,
        windows: Vec::with_capacity(frames.len()),
    };
    let connection = &overlay.connection;
    {
        let screen = x11_screen(connection, screen_number)?;
        let format = x11_pixel_format(
            connection,
            screen,
            screen.root_depth(),
            screen.root_visual(),
        )?;
        for frame in frames {
            let width = u16::try_from(frame.width).context("freeze frame was too wide for X11")?;
            let height =
                u16::try_from(frame.height).context("freeze frame was too tall for X11")?;
            let x = i16::try_from(frame.origin.x).context("freeze frame x was outside X11")?;
            let y = i16::try_from(frame.origin.y).context("freeze frame y was outside X11")?;
            let pixmap: x::Pixmap = connection.generate_id();
            let create_pixmap = connection.send_request_checked(&x::CreatePixmap {
                depth: screen.root_depth(),
                pid: pixmap,
                drawable: x::Drawable::Window(screen.root()),
                width,
                height,
            });
            connection
                .check_request(create_pixmap)
                .context("could not create the X11 freeze pixmap")?;
            let gc: x::Gcontext = connection.generate_id();
            let create_gc = connection.send_request_checked(&x::CreateGc {
                cid: gc,
                drawable: x::Drawable::Pixmap(pixmap),
                value_list: &[],
            });
            connection
                .check_request(create_gc)
                .context("could not create the X11 freeze graphics context")?;
            let (native, row_bytes) =
                rgba_to_x11(frame.width, frame.height, frame.pixels.as_ref(), format)?;
            let request_bytes = connection.get_maximum_request_length() as usize * 4;
            let rows_per_request = ((request_bytes.saturating_sub(32)) / row_bytes)
                .max(1)
                .min(frame.height as usize);
            let mut image_requests = Vec::new();
            for (index, rows) in native.chunks(row_bytes * rows_per_request).enumerate() {
                let row_count = u16::try_from(rows.len() / row_bytes)
                    .context("freeze image chunk was too tall")?;
                image_requests.push(
                    connection.send_request_checked(&x::PutImage {
                        format: x::ImageFormat::ZPixmap,
                        drawable: x::Drawable::Pixmap(pixmap),
                        gc,
                        width,
                        height: row_count,
                        dst_x: 0,
                        dst_y: i16::try_from(index * rows_per_request)
                            .context("freeze image chunk was outside X11")?,
                        left_pad: 0,
                        depth: screen.root_depth(),
                        data: rows,
                    }),
                );
            }
            for request in image_requests {
                connection
                    .check_request(request)
                    .context("could not upload the X11 freeze image")?;
            }
            connection.send_request(&x::FreeGc { gc });

            let window: x::Window = connection.generate_id();
            let create_window = connection.send_request_checked(&x::CreateWindow {
                depth: screen.root_depth(),
                wid: window,
                parent: screen.root(),
                x,
                y,
                width,
                height,
                border_width: 0,
                class: x::WindowClass::InputOutput,
                visual: screen.root_visual(),
                value_list: &[x::Cw::BackPixmap(pixmap), x::Cw::OverrideRedirect(true)],
            });
            connection
                .check_request(create_window)
                .context("could not create the X11 freeze window")?;
            connection.send_request(&x::ChangeProperty {
                mode: x::PropMode::Replace,
                window,
                property: x::ATOM_WM_NAME,
                r#type: x::ATOM_STRING,
                data: b"Poratake Freeze Screen",
            });
            connection.send_request(&x::MapWindow { window });
            connection.send_request(&x::FreePixmap { pixmap });
            overlay.windows.push(window);
        }
    }
    connection
        .flush()
        .context("could not show X11 freeze windows")?;
    connection
        .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
        .context("could not synchronize X11 freeze windows")?;
    Ok(overlay)
}

#[cfg(feature = "wayland")]
fn capture_wayland_area(capture: &DisplayCaptureContext) -> Result<RgbaImage> {
    crate::screencast::capture_area(capture)
}

#[cfg(not(feature = "wayland"))]
fn capture_wayland_area(_: &DisplayCaptureContext) -> Result<RgbaImage> {
    Err(anyhow!(
        "Wayland capture support was not included in this build"
    ))
}

fn capture_x11_frame(rect: CaptureRect) -> Result<(RgbaImage, DisplayOrigin)> {
    let source = x11_region_source(rect)?;
    let screen = source.screen()?;
    let image = capture_x11_drawable(
        &source.connection,
        screen,
        x::Drawable::Window(screen.root()),
        source.crtc_x,
        source.crtc_y,
        source.crtc_width,
        source.crtc_height,
    )?;
    Ok((image, source.origin))
}

/// The X11 resources needed to grab a display region repeatedly: a live
/// connection, the screen it belongs to, and the output geometry the region
/// sits on. The recorder holds one of these for its frame pump.
pub(crate) struct X11RegionSource {
    pub(crate) connection: Arc<xcb::Connection>,
    pub(crate) screen_number: usize,
    /// The full output (CRTC) rectangle the capture region sits on.
    pub(crate) crtc_x: i16,
    pub(crate) crtc_y: i16,
    pub(crate) crtc_width: u16,
    pub(crate) crtc_height: u16,
    pub(crate) origin: DisplayOrigin,
    shm: Arc<Mutex<X11ShmGrabber>>,
}

impl X11RegionSource {
    pub(crate) fn screen(&self) -> Result<&x::Screen> {
        x11_screen(&self.connection, self.screen_number)
    }
}

impl Drop for X11RegionSource {
    fn drop(&mut self) {
        unregister_x11_shm_session(&self.connection);
        self.shm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }
}

/// Resolves the X11 output whose display contains `rect`, keeping the
/// connection open so callers can grab the region per frame.
pub(crate) fn x11_region_source(rect: CaptureRect) -> Result<X11RegionSource> {
    let (connection, screen_number) = x11_connection()?;
    let connection = Arc::new(connection);
    let screen = x11_screen(&connection, screen_number)?;
    let resources = connection
        .wait_for_reply(connection.send_request(&GetScreenResources {
            window: screen.root(),
        }))
        .context("could not list X11 displays")?;

    for output in resources.outputs() {
        let info = connection
            .wait_for_reply(connection.send_request(&GetOutputInfo {
                output: *output,
                config_timestamp: resources.config_timestamp(),
            }))
            .context("could not read an X11 display")?;
        if info.connection() != xcb::randr::Connection::Connected {
            continue;
        }

        let crtc = info.crtc();
        if crtc.resource_id() == 0 {
            continue;
        }
        let crtc_info = connection
            .wait_for_reply(connection.send_request(&GetCrtcInfo {
                crtc,
                config_timestamp: resources.config_timestamp(),
            }))
            .context("could not read X11 display geometry")?;
        let origin = DisplayOrigin {
            x: crtc_info.x() as i32,
            y: crtc_info.y() as i32,
        };
        if !contains_region(
            origin,
            (crtc_info.width() as i32, crtc_info.height() as i32),
            rect,
        ) {
            continue;
        }

        let shm = Arc::new(Mutex::new(X11ShmGrabber::new(connection.clone())));
        register_x11_shm_session(&connection, shm.clone());
        return Ok(X11RegionSource {
            connection,
            screen_number,
            crtc_x: crtc_info.x(),
            crtc_y: crtc_info.y(),
            crtc_width: crtc_info.width(),
            crtc_height: crtc_info.height(),
            origin,
            shm,
        });
    }

    Err(anyhow!("capture area did not fit an X11 display"))
}

static X11_SHM_SESSIONS: OnceLock<Mutex<HashMap<usize, Arc<Mutex<X11ShmGrabber>>>>> =
    OnceLock::new();

fn x11_shm_sessions() -> &'static Mutex<HashMap<usize, Arc<Mutex<X11ShmGrabber>>>> {
    X11_SHM_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_x11_shm_session(connection: &xcb::Connection, grabber: Arc<Mutex<X11ShmGrabber>>) {
    let key = connection.get_raw_conn() as usize;
    x11_shm_sessions()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(key, grabber);
}

fn unregister_x11_shm_session(connection: &xcb::Connection) {
    let key = connection.get_raw_conn() as usize;
    if let Some(sessions) = X11_SHM_SESSIONS.get() {
        sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&key);
    }
}

fn lookup_x11_shm_session(connection: &xcb::Connection) -> Option<Arc<Mutex<X11ShmGrabber>>> {
    let key = connection.get_raw_conn() as usize;
    X11_SHM_SESSIONS
        .get()?
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&key)
        .cloned()
}

struct X11ShmAttachment {
    connection: Arc<xcb::Connection>,
    shmseg: shm::Seg,
}

struct X11ShmBuffer {
    shmid: libc::c_int,
    ptr: NonNull<u8>,
    capacity: usize,
    attachment: Option<X11ShmAttachment>,
}

unsafe impl Send for X11ShmBuffer {}

impl X11ShmBuffer {
    fn allocate(capacity: usize) -> Result<Self> {
        if capacity == 0 {
            return Err(anyhow!("X11 shared memory size must be positive"));
        }
        let shmid = unsafe { libc::shmget(libc::IPC_PRIVATE, capacity, libc::IPC_CREAT | 0o600) };
        if shmid < 0 {
            return Err(std::io::Error::last_os_error())
                .context("could not allocate SysV shared memory segment");
        }
        let raw = unsafe { libc::shmat(shmid, std::ptr::null(), 0) };
        if raw.is_null() || raw.addr() == usize::MAX {
            let error = std::io::Error::last_os_error();
            unsafe {
                libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
            }
            return Err(error).context("could not attach SysV shared memory segment");
        }
        let removed = unsafe { libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut()) };
        if removed < 0 {
            let error = std::io::Error::last_os_error();
            unsafe {
                libc::shmdt(raw);
            }
            return Err(error).context("could not mark SysV shared memory segment for removal");
        }
        let Some(ptr) = NonNull::new(raw.cast::<u8>()) else {
            unsafe {
                libc::shmdt(raw);
            }
            return Err(anyhow!("SysV shared memory attachment returned null"));
        };
        Ok(Self {
            shmid,
            ptr,
            capacity,
            attachment: None,
        })
    }

    fn attach_to_x11(connection: Arc<xcb::Connection>, capacity: usize) -> Result<Self> {
        let mut buffer = Self::allocate(capacity)?;
        let shmid = u32::try_from(buffer.shmid).context("SysV shared memory id was invalid")?;
        let shmseg: shm::Seg = connection.generate_id();
        let attach = connection.send_request_checked(&shm::Attach {
            shmseg,
            shmid,
            read_only: false,
        });
        connection
            .check_request(attach)
            .map_err(|error| anyhow!("could not attach X11 MIT-SHM segment: {error:?}"))?;
        buffer.attachment = Some(X11ShmAttachment { connection, shmseg });
        Ok(buffer)
    }

    fn capacity(&self) -> usize {
        self.capacity
    }

    fn needs_resize(&self, required_bytes: usize) -> bool {
        required_bytes > self.capacity
    }

    fn shmseg(&self) -> Option<shm::Seg> {
        self.attachment.as_ref().map(|attachment| attachment.shmseg)
    }

    fn as_slice(&self, len: usize) -> Result<&[u8]> {
        if len > self.capacity {
            return Err(anyhow!(
                "X11 MIT-SHM frame required {len} bytes, buffer capacity is {}",
                self.capacity
            ));
        }
        Ok(unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), len) })
    }

    #[cfg(test)]
    fn as_mut_slice(&mut self, len: usize) -> Result<&mut [u8]> {
        if len > self.capacity {
            return Err(anyhow!(
                "X11 MIT-SHM write required {len} bytes, buffer capacity is {}",
                self.capacity
            ));
        }
        Ok(unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), len) })
    }

    #[cfg(test)]
    fn shmid(&self) -> libc::c_int {
        self.shmid
    }
}

impl Drop for X11ShmBuffer {
    fn drop(&mut self) {
        if let Some(attachment) = self.attachment.take() {
            attachment.connection.send_request(&shm::Detach {
                shmseg: attachment.shmseg,
            });
            let _ = attachment.connection.flush();
        }
        unsafe {
            libc::shmdt(self.ptr.as_ptr().cast());
        }
    }
}

fn x11_row_bytes(width: u32, bits_per_pixel: u8, scanline_pad: u8) -> Option<usize> {
    if bits_per_pixel == 0 || scanline_pad == 0 {
        return None;
    }
    let width = usize::try_from(width).ok()?;
    let row_bits = width.checked_mul(usize::from(bits_per_pixel))?;
    let pad = usize::from(scanline_pad);
    Some(row_bits.div_ceil(pad).checked_mul(pad)? / 8)
}

fn x11_image_byte_size(
    width: u32,
    height: u32,
    bits_per_pixel: u8,
    scanline_pad: u8,
) -> Option<usize> {
    let row_bytes = x11_row_bytes(width, bits_per_pixel, scanline_pad)?;
    let height = usize::try_from(height).ok()?;
    row_bytes.checked_mul(height)
}

fn max_x11_shm_byte_size(connection: &xcb::Connection, width: u16, height: u16) -> Option<usize> {
    connection
        .get_setup()
        .pixmap_formats()
        .iter()
        .filter_map(|format| {
            x11_image_byte_size(
                u32::from(width),
                u32::from(height),
                format.bits_per_pixel(),
                format.scanline_pad(),
            )
        })
        .max()
}

fn next_shm_capacity(current_capacity: usize, required_bytes: usize) -> usize {
    if required_bytes <= current_capacity {
        return current_capacity;
    }
    if current_capacity == 0 {
        return required_bytes;
    }
    required_bytes.max(current_capacity.saturating_add(current_capacity / 2))
}

fn probe_x11_shm(connection: &xcb::Connection) -> bool {
    if !connection
        .active_extensions()
        .any(|extension| extension == xcb::Extension::Shm)
    {
        return false;
    }
    connection
        .wait_for_reply(connection.send_request(&shm::QueryVersion {}))
        .is_ok()
}

fn is_x11_drawable_error(error: &xcb::Error) -> bool {
    matches!(
        error,
        xcb::Error::Protocol(xcb::ProtocolError::X(
            x::Error::Drawable(_) | x::Error::Window(_) | x::Error::Match(_),
            _
        ))
    )
}

struct X11ShmGrabber {
    connection: Arc<xcb::Connection>,
    available: bool,
    buffer: Option<X11ShmBuffer>,
}

impl X11ShmGrabber {
    fn new(connection: Arc<xcb::Connection>) -> Self {
        let available = probe_x11_shm(&connection);
        Self {
            connection,
            available,
            buffer: None,
        }
    }

    fn clear(&mut self) {
        self.buffer = None;
    }

    fn disable(&mut self) {
        self.available = false;
        self.buffer = None;
    }

    fn ensure_shmseg(&mut self, required_bytes: usize) -> Option<shm::Seg> {
        if !self.available || required_bytes == 0 {
            return None;
        }
        let needs_alloc = self
            .buffer
            .as_ref()
            .is_none_or(|buffer| buffer.needs_resize(required_bytes));
        if needs_alloc {
            let current_capacity = self.buffer.as_ref().map_or(0, X11ShmBuffer::capacity);
            let target_capacity = next_shm_capacity(current_capacity, required_bytes);
            self.buffer = None;
            match X11ShmBuffer::attach_to_x11(self.connection.clone(), target_capacity) {
                Ok(buffer) => self.buffer = Some(buffer),
                Err(_) => {
                    self.disable();
                    return None;
                }
            }
        }
        self.buffer.as_ref().and_then(X11ShmBuffer::shmseg)
    }

    fn capture_drawable(
        &mut self,
        screen: &x::Screen,
        drawable: x::Drawable,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    ) -> Result<RgbaImage> {
        if let Some(image) = self.try_capture_shm(screen, drawable, x, y, width, height)? {
            return Ok(image);
        }
        capture_x11_drawable_get_image(&self.connection, screen, drawable, x, y, width, height)
    }

    fn try_capture_shm(
        &mut self,
        screen: &x::Screen,
        drawable: x::Drawable,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    ) -> Result<Option<RgbaImage>> {
        let Some(required_bytes) =
            max_x11_shm_byte_size(&self.connection, width, height).filter(|size| *size > 0)
        else {
            return Ok(None);
        };
        let Some(shmseg) = self.ensure_shmseg(required_bytes) else {
            return Ok(None);
        };
        let reply =
            match self
                .connection
                .wait_for_reply(self.connection.send_request(&shm::GetImage {
                    drawable,
                    x,
                    y,
                    width,
                    height,
                    plane_mask: u32::MAX,
                    format: x::ImageFormat::ZPixmap as u8,
                    shmseg,
                    offset: 0,
                })) {
                Ok(reply) => reply,
                Err(error) if is_x11_drawable_error(&error) => {
                    return Err(error).context("could not read X11 pixels");
                }
                Err(_) => {
                    self.disable();
                    return Ok(None);
                }
            };
        let byte_len = reply.size() as usize;
        let data = match self.buffer.as_ref().map(|buffer| buffer.as_slice(byte_len)) {
            Some(Ok(data)) => data,
            _ => {
                self.disable();
                return Ok(None);
            }
        };
        decode_x11_frame(
            &self.connection,
            screen,
            u32::from(width),
            u32::from(height),
            reply.depth(),
            reply.visual(),
            data,
        )
        .map(Some)
    }
}

pub fn desktop_wallpaper(backend: Backend) -> Result<RgbaImage> {
    if backend != Backend::X11 {
        return Err(anyhow!(
            "desktop wallpaper is only available in X11 sessions"
        ));
    }
    let (connection, screen_number) = x11_connection()?;
    let screen = x11_screen(&connection, screen_number)?;
    for name in ["_XROOTPMAP_ID", "ESETROOT_PMAP_ID"] {
        let Ok(atom) = x11_atom(&connection, name) else {
            continue;
        };
        let Ok(property) = x11_property(&connection, screen.root(), atom) else {
            continue;
        };
        if property.r#type() != x::ATOM_PIXMAP || property.format() != 32 {
            continue;
        }
        let Some(pixmap) = property
            .value::<u32>()
            .first()
            .copied()
            .filter(|id| *id != 0)
        else {
            continue;
        };
        let pixmap = x::Pixmap::new(pixmap);
        let Ok(geometry) = connection.wait_for_reply(connection.send_request(&x::GetGeometry {
            drawable: x::Drawable::Pixmap(pixmap),
        })) else {
            continue;
        };
        if geometry.width() == 0 || geometry.height() == 0 {
            continue;
        }
        if let Ok(image) = capture_x11_drawable(
            &connection,
            screen,
            x::Drawable::Pixmap(pixmap),
            0,
            0,
            geometry.width(),
            geometry.height(),
        ) {
            return Ok(image);
        }
    }
    Err(anyhow!("X11 desktop wallpaper pixmap is unavailable"))
}

pub(crate) fn capture_x11_drawable(
    connection: &xcb::Connection,
    screen: &x::Screen,
    drawable: x::Drawable,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) -> Result<RgbaImage> {
    if let Some(grabber) = lookup_x11_shm_session(connection) {
        return grabber
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .capture_drawable(screen, drawable, x, y, width, height);
    }
    capture_x11_drawable_get_image(connection, screen, drawable, x, y, width, height)
}

fn capture_x11_drawable_get_image(
    connection: &xcb::Connection,
    screen: &x::Screen,
    drawable: x::Drawable,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) -> Result<RgbaImage> {
    let frame = connection
        .wait_for_reply(connection.send_request(&x::GetImage {
            format: x::ImageFormat::ZPixmap,
            drawable,
            x,
            y,
            width,
            height,
            plane_mask: u32::MAX,
        }))
        .context("could not read X11 pixels")?;
    decode_x11_frame(
        connection,
        screen,
        u32::from(width),
        u32::from(height),
        frame.depth(),
        frame.visual(),
        frame.data(),
    )
}

fn decode_x11_frame(
    connection: &xcb::Connection,
    screen: &x::Screen,
    width: u32,
    height: u32,
    depth: u8,
    visual: x::Visualid,
    data: &[u8],
) -> Result<RgbaImage> {
    let visual_id = if visual == 0 {
        screen.root_visual()
    } else {
        visual
    };
    x11_to_rgba(
        width,
        height,
        data,
        x11_pixel_format(connection, screen, depth, visual_id)?,
    )
}

fn x11_pixel_format(
    connection: &xcb::Connection,
    screen: &x::Screen,
    depth: u8,
    visual_id: x::Visualid,
) -> Result<X11PixelFormat> {
    let setup = connection.get_setup();
    let pixmap = setup
        .pixmap_formats()
        .iter()
        .find(|format| format.depth() == depth)
        .ok_or_else(|| anyhow!("X11 did not report the captured pixel format"))?;
    let visual = screen
        .allowed_depths()
        .flat_map(|depth| depth.visuals().iter())
        .find(|visual| visual.visual_id() == visual_id)
        .ok_or_else(|| anyhow!("X11 did not report the captured visual"))?;
    Ok(X11PixelFormat {
        bits_per_pixel: pixmap.bits_per_pixel(),
        scanline_pad: pixmap.scanline_pad(),
        lsb_first: setup.image_byte_order() == x::ImageOrder::LsbFirst,
        red_mask: visual.red_mask(),
        green_mask: visual.green_mask(),
        blue_mask: visual.blue_mask(),
    })
}

fn save_png(image: RgbaImage, path: &std::path::Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).context("could not create screenshot directory")?;
    }
    DynamicImage::ImageRgba8(image)
        .save(path)
        .context("could not save Linux screenshot")
}

pub(crate) fn x11_atom(connection: &xcb::Connection, name: &str) -> Result<x::Atom> {
    connection
        .wait_for_reply(connection.send_request(&x::InternAtom {
            only_if_exists: false,
            name: name.as_bytes(),
        }))
        .map(|reply| reply.atom())
        .map_err(|error| anyhow!("could not resolve X11 atom {name}: {error:?}"))
}

pub(crate) fn x11_property(
    connection: &xcb::Connection,
    window: x::Window,
    property: x::Atom,
) -> Result<x::GetPropertyReply> {
    connection
        .wait_for_reply(connection.send_request(&x::GetProperty {
            delete: false,
            window,
            property,
            r#type: x::ATOM_ANY,
            long_offset: 0,
            long_length: 4096,
        }))
        .map_err(|error| anyhow!("could not read X11 window property: {error:?}"))
}

fn x11_text_property(
    connection: &xcb::Connection,
    window: x::Window,
    property: x::Atom,
) -> Result<String> {
    let reply = x11_property(connection, window, property)?;
    Ok(String::from_utf8_lossy(reply.value())
        .trim_matches(char::from(0))
        .trim()
        .to_string())
}

fn x11_window_candidates(
    connection: &xcb::Connection,
    root: x::Window,
    stacking_atom: x::Atom,
) -> Result<Vec<x::Window>> {
    let mut windows = x11_property(connection, root, stacking_atom)?
        .value::<x::Window>()
        .to_vec();
    if windows.is_empty() {
        windows = connection
            .wait_for_reply(connection.send_request(&x::QueryTree { window: root }))
            .context("could not list X11 windows")?
            .children()
            .to_vec();
    }
    windows.reverse();
    Ok(windows)
}

struct WindowAtoms {
    name: x::Atom,
    wm_name: x::Atom,
    class: x::Atom,
    pid: x::Atom,
    window_type: x::Atom,
    desktop_type: x::Atom,
    dock_type: x::Atom,
    stacking: x::Atom,
}

impl WindowAtoms {
    fn new(connection: &xcb::Connection) -> Result<Self> {
        Ok(Self {
            name: x11_atom(connection, "_NET_WM_NAME")?,
            wm_name: x11_atom(connection, "WM_NAME")?,
            class: x11_atom(connection, "WM_CLASS")?,
            pid: x11_atom(connection, "_NET_WM_PID")?,
            window_type: x11_atom(connection, "_NET_WM_WINDOW_TYPE")?,
            desktop_type: x11_atom(connection, "_NET_WM_WINDOW_TYPE_DESKTOP")?,
            dock_type: x11_atom(connection, "_NET_WM_WINDOW_TYPE_DOCK")?,
            stacking: x11_atom(connection, "_NET_CLIENT_LIST_STACKING")?,
        })
    }
}

fn x11_window_info(
    connection: &xcb::Connection,
    root: x::Window,
    window: x::Window,
    atoms: &WindowAtoms,
) -> Result<Option<WindowInfo>> {
    let attributes = connection
        .wait_for_reply(connection.send_request(&x::GetWindowAttributes { window }))
        .context("could not read X11 window attributes")?;
    if attributes.map_state() != x::MapState::Viewable || attributes.override_redirect() {
        return Ok(None);
    }

    let types = x11_property(connection, window, atoms.window_type)?;
    if types
        .value::<x::Atom>()
        .iter()
        .any(|kind| *kind == atoms.desktop_type || *kind == atoms.dock_type)
    {
        return Ok(None);
    }

    let bounds = x11_window_bounds(connection, root, window)?;
    if bounds.width < i32::from(MIN_WINDOW_SIZE) || bounds.height < i32::from(MIN_WINDOW_SIZE) {
        return Ok(None);
    }

    let owner_pid = x11_property(connection, window, atoms.pid)?
        .value::<u32>()
        .first()
        .copied()
        .unwrap_or_default();
    let owner_name = x11_text_property(connection, window, atoms.class)?
        .split(char::from(0))
        .rfind(|value| !value.is_empty())
        .unwrap_or("Unknown")
        .to_string();
    let mut title = x11_text_property(connection, window, atoms.name)?;
    if title.is_empty() {
        title = x11_text_property(connection, window, atoms.wm_name)?;
    }
    if title.is_empty() {
        title.clone_from(&owner_name);
    }

    Ok(Some(WindowInfo {
        window_id: i64::from(window.resource_id()),
        title,
        owner_name,
        owner_pid: i64::from(owner_pid),
        bounds: WindowBounds {
            x: f64::from(bounds.x),
            y: f64::from(bounds.y),
            width: f64::from(bounds.width),
            height: f64::from(bounds.height),
        },
    }))
}

pub(crate) fn x11_window_bounds(
    connection: &xcb::Connection,
    root: x::Window,
    client: x::Window,
) -> Result<CaptureRect> {
    x11_window_geometry(connection, root, client).map(|(bounds, _)| bounds)
}

pub(crate) fn x11_window_bounds_opt(window_id: u32) -> Option<CaptureRect> {
    let (connection, screen_number) = x11_connection().ok()?;
    let screen = x11_screen(&connection, screen_number).ok()?;
    let window = x::Window::new(window_id);
    let attributes = connection
        .wait_for_reply(connection.send_request(&x::GetWindowAttributes { window }))
        .ok()?;
    if attributes.map_state() != x::MapState::Viewable {
        return None;
    }
    let bounds = x11_window_bounds(&connection, screen.root(), window).ok()?;
    bounds.has_positive_size().then_some(bounds)
}

fn x11_window_geometry(
    connection: &xcb::Connection,
    root: x::Window,
    client: x::Window,
) -> Result<(CaptureRect, x::Window)> {
    let frame_window = x11_frame_window(connection, root, client)?;
    Ok((
        x11_frame_bounds(connection, root, frame_window)?,
        frame_window,
    ))
}

fn x11_frame_bounds(
    connection: &xcb::Connection,
    root: x::Window,
    frame_window: x::Window,
) -> Result<CaptureRect> {
    let geometry_cookie = connection.send_request(&x::GetGeometry {
        drawable: x::Drawable::Window(frame_window),
    });
    let position_cookie = connection.send_request(&x::TranslateCoordinates {
        src_window: frame_window,
        dst_window: root,
        src_x: 0,
        src_y: 0,
    });
    let geometry = connection.wait_for_reply(geometry_cookie);
    let position = connection.wait_for_reply(position_cookie);
    let geometry = geometry.context("could not read X11 window geometry")?;
    let position = position.context("could not translate X11 window coordinates")?;
    Ok(CaptureRect {
        x: i32::from(position.dst_x()),
        y: i32::from(position.dst_y()),
        width: i32::from(geometry.width()),
        height: i32::from(geometry.height()),
    })
}

fn x11_frame_window(
    connection: &xcb::Connection,
    root: x::Window,
    client: x::Window,
) -> Result<x::Window> {
    let mut current = client;
    loop {
        let tree = connection
            .wait_for_reply(connection.send_request(&x::QueryTree { window: current }))
            .context("could not resolve the X11 window frame")?;
        if tree.parent() == root || tree.parent().resource_id() == 0 {
            return Ok(current);
        }
        current = tree.parent();
    }
}

struct RedirectedPixmap<'a> {
    connection: &'a xcb::Connection,
    window: x::Window,
    pixmap: x::Pixmap,
}

impl RedirectedPixmap<'_> {
    fn drawable(&self) -> x::Drawable {
        x::Drawable::Pixmap(self.pixmap)
    }
}

impl Drop for RedirectedPixmap<'_> {
    fn drop(&mut self) {
        self.connection.send_request(&x::FreePixmap {
            pixmap: self.pixmap,
        });
        self.connection.send_request(&composite::UnredirectWindow {
            window: self.window,
            update: composite::Redirect::Automatic,
        });
        let _ = self.connection.flush();
    }
}

fn x11_redirected_pixmap(
    connection: &xcb::Connection,
    window: x::Window,
) -> Result<RedirectedPixmap<'_>> {
    let redirect = connection.send_request_checked(&composite::RedirectWindow {
        window,
        update: composite::Redirect::Automatic,
    });
    connection
        .check_request(redirect)
        .context("could not redirect the X11 window for capture")?;
    let pixmap = connection.generate_id();
    let name = connection.send_request_checked(&composite::NameWindowPixmap { window, pixmap });
    if let Err(error) = connection.check_request(name) {
        connection.send_request(&composite::UnredirectWindow {
            window,
            update: composite::Redirect::Automatic,
        });
        let _ = connection.flush();
        return Err(error).context("could not access the composited X11 window pixels");
    }
    Ok(RedirectedPixmap {
        connection,
        window,
        pixmap,
    })
}

#[derive(Debug)]
pub(crate) struct X11WindowClosed;

impl std::fmt::Display for X11WindowClosed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the recorded X11 window was closed")
    }
}

impl std::error::Error for X11WindowClosed {}

pub(crate) struct X11WindowSource {
    connection: Arc<xcb::Connection>,
    screen_number: usize,
    root: x::Window,
    client: x::Window,
    frame: x::Window,
    pixmap: Option<x::Pixmap>,
    redirected: bool,
    refresh_pixmap: bool,
    bounds_dirty: bool,
    width: u16,
    height: u16,
    bounds: Arc<Mutex<CaptureRect>>,
    resolve_frame: bool,
    shm: X11ShmGrabber,
}

impl X11WindowSource {
    pub(crate) fn new(window_id: i64) -> Result<Self> {
        let window_id = u32::try_from(window_id).context("X11 window id was invalid")?;
        let client = x::Window::new(window_id);
        let (connection, screen_number) = x11_connection()?;
        let connection = Arc::new(connection);
        ensure_x11_composite(&connection)?;
        let screen = x11_screen(&connection, screen_number)?;
        let root = screen.root();
        let attributes = connection
            .wait_for_reply(connection.send_request(&x::GetWindowAttributes { window: client }))
            .context("could not read X11 window attributes")?;
        if attributes.map_state() != x::MapState::Viewable {
            return Err(anyhow!("X11 window is not visible"));
        }
        let (bounds, frame) = x11_window_geometry(&connection, root, client)?;
        if bounds.width <= 0 || bounds.height <= 0 {
            return Err(anyhow!("X11 window has no drawable area"));
        }
        for observed_window in [client, frame] {
            connection
                .send_and_check_request(&x::ChangeWindowAttributes {
                    window: observed_window,
                    value_list: &[x::Cw::EventMask(x::EventMask::STRUCTURE_NOTIFY)],
                })
                .context("could not observe X11 window changes")?;
        }
        let pixmap = name_x11_window_pixmap(&connection, frame)?;
        let shm = X11ShmGrabber::new(connection.clone());
        Ok(Self {
            connection,
            screen_number,
            root,
            client,
            frame,
            pixmap: Some(pixmap),
            redirected: true,
            refresh_pixmap: false,
            bounds_dirty: false,
            width: bounds.width as u16,
            height: bounds.height as u16,
            bounds: Arc::new(Mutex::new(bounds)),
            resolve_frame: false,
            shm,
        })
    }

    pub(crate) fn bounds(&self) -> CaptureRect {
        *self.bounds.lock().unwrap()
    }

    pub(crate) fn bounds_tracker(&self) -> Arc<Mutex<CaptureRect>> {
        self.bounds.clone()
    }

    pub(crate) fn capture_frame(&mut self, target: (u32, u32)) -> Result<RgbaImage> {
        self.poll_events()?;
        self.sync_geometry_and_pixmap()?;
        let image = match self.grab_pixmap_image() {
            Ok(image) => image,
            Err(error)
                if has_bad_drawable(&error) || has_bad_window(&error) || has_bad_match(&error) =>
            {
                self.poll_events()?;
                self.resolve_frame = true;
                self.bounds_dirty = true;
                self.refresh_pixmap = true;
                self.sync_geometry_and_pixmap()?;
                let retried = self.grab_pixmap_image()?;
                self.poll_events()?;
                return Ok(fit_window_frame(retried, target));
            }
            Err(error) => return Err(error),
        };
        self.poll_events()?;
        if self.needs_resync() {
            let pixmap_changed = self.sync_geometry_and_pixmap()?;
            if pixmap_changed {
                let refreshed = self.grab_pixmap_image()?;
                self.poll_events()?;
                return Ok(fit_window_frame(refreshed, target));
            }
        }
        Ok(fit_window_frame(image, target))
    }

    fn needs_resync(&self) -> bool {
        self.resolve_frame || self.bounds_dirty || self.refresh_pixmap || self.pixmap.is_none()
    }

    fn query_geometry(&mut self) -> Result<(CaptureRect, x::Window)> {
        let mut geometry = if self.resolve_frame {
            x11_window_geometry(&self.connection, self.root, self.client)
                .map_err(|error| map_window_geometry_error(&self.connection, self.client, error))?
        } else {
            match x11_frame_bounds(&self.connection, self.root, self.frame) {
                Ok(bounds) => (bounds, self.frame),
                Err(error) if has_bad_window(&error) || has_bad_drawable(&error) => {
                    match x11_window_geometry(&self.connection, self.root, self.client) {
                        Ok((bounds, frame)) if frame != self.frame => (bounds, frame),
                        Ok(_) => return Err(error),
                        Err(error) => {
                            return Err(map_window_geometry_error(
                                &self.connection,
                                self.client,
                                error,
                            ));
                        }
                    }
                }
                Err(error) => return Err(error),
            }
        };
        self.poll_events()?;
        if self.resolve_frame {
            geometry = x11_window_geometry(&self.connection, self.root, self.client)
                .map_err(|error| map_window_geometry_error(&self.connection, self.client, error))?;
        }
        Ok(geometry)
    }

    fn sync_geometry_and_pixmap(&mut self) -> Result<bool> {
        if !self.needs_resync() {
            return Ok(false);
        }
        let mut pixmap_changed = false;
        if self.resolve_frame || self.bounds_dirty {
            let (bounds, frame) = self.query_geometry()?;
            self.resolve_frame = false;
            self.bounds_dirty = false;
            if bounds.width <= 0 || bounds.height <= 0 {
                return Err(anyhow!("X11 window has no drawable area"));
            }
            let width = bounds.width as u16;
            let height = bounds.height as u16;
            if frame != self.frame {
                self.release_pixmap();
                self.frame = frame;
                self.connection
                    .send_and_check_request(&x::ChangeWindowAttributes {
                        window: frame,
                        value_list: &[x::Cw::EventMask(x::EventMask::STRUCTURE_NOTIFY)],
                    })
                    .context("could not observe the X11 window frame")?;
                self.width = width;
                self.height = height;
                self.refresh_pixmap = true;
            } else if width != self.width || height != self.height {
                self.width = width;
                self.height = height;
                self.refresh_pixmap = true;
            }
            *self.bounds.lock().unwrap() = bounds;
        }
        if self.refresh_pixmap || self.pixmap.is_none() {
            self.ensure_pixmap()?;
            pixmap_changed = true;
        }
        Ok(pixmap_changed)
    }

    fn ensure_pixmap(&mut self) -> Result<()> {
        self.free_pixmap();
        let pixmap = if self.redirected {
            name_redirected_x11_window_pixmap(&self.connection, self.frame)?
        } else {
            let pixmap = name_x11_window_pixmap(&self.connection, self.frame)?;
            self.redirected = true;
            pixmap
        };
        self.pixmap = Some(pixmap);
        self.refresh_pixmap = false;
        Ok(())
    }

    fn grab_pixmap_image(&mut self) -> Result<RgbaImage> {
        let Some(pixmap) = self.pixmap else {
            return Err(anyhow!("X11 window pixmap is unavailable"));
        };
        let screen = x11_screen(&self.connection, self.screen_number)?;
        self.shm.capture_drawable(
            screen,
            x::Drawable::Pixmap(pixmap),
            0,
            0,
            self.width,
            self.height,
        )
    }

    fn poll_events(&mut self) -> Result<()> {
        while let Some(event) = self.connection.poll_for_event()? {
            match event {
                xcb::Event::X(x::Event::DestroyNotify(event)) if event.window() == self.client => {
                    return Err(anyhow::Error::new(X11WindowClosed));
                }
                xcb::Event::X(x::Event::ReparentNotify(event))
                    if event.window() == self.client || event.window() == self.frame =>
                {
                    self.resolve_frame = true;
                }
                xcb::Event::X(x::Event::ConfigureNotify(event))
                    if event.window() == self.client || event.window() == self.frame =>
                {
                    self.bounds_dirty = true;
                }
                xcb::Event::X(x::Event::MapNotify(event))
                    if event.window() == self.client || event.window() == self.frame =>
                {
                    self.refresh_pixmap = true;
                }
                xcb::Event::X(x::Event::UnmapNotify(event)) if event.window() == self.frame => {}
                _ => {}
            }
        }
        Ok(())
    }

    fn release_pixmap(&mut self) {
        self.free_pixmap();
        if self.redirected {
            self.connection.send_request(&composite::UnredirectWindow {
                window: self.frame,
                update: composite::Redirect::Automatic,
            });
            self.redirected = false;
        }
        let _ = self.connection.flush();
    }

    fn free_pixmap(&mut self) {
        if let Some(pixmap) = self.pixmap.take() {
            self.connection.send_request(&x::FreePixmap { pixmap });
        }
    }
}

impl Drop for X11WindowSource {
    fn drop(&mut self) {
        self.shm.clear();
        self.release_pixmap();
    }
}

fn name_x11_window_pixmap(connection: &xcb::Connection, window: x::Window) -> Result<x::Pixmap> {
    let redirect = connection.send_request_checked(&composite::RedirectWindow {
        window,
        update: composite::Redirect::Automatic,
    });
    connection
        .check_request(redirect)
        .context("could not redirect the X11 window for recording")?;
    match name_redirected_x11_window_pixmap(connection, window) {
        Ok(pixmap) => Ok(pixmap),
        Err(error) => {
            connection.send_request(&composite::UnredirectWindow {
                window,
                update: composite::Redirect::Automatic,
            });
            let _ = connection.flush();
            Err(error)
        }
    }
}

fn ensure_x11_composite(connection: &xcb::Connection) -> Result<()> {
    if connection
        .active_extensions()
        .any(|extension| extension == xcb::Extension::Composite)
    {
        return Ok(());
    }
    Err(anyhow!("X11 window capture needs the Composite extension"))
}

fn name_redirected_x11_window_pixmap(
    connection: &xcb::Connection,
    window: x::Window,
) -> Result<x::Pixmap> {
    let pixmap = connection.generate_id();
    let name = connection.send_request_checked(&composite::NameWindowPixmap { window, pixmap });
    connection
        .check_request(name)
        .context("could not access the composited X11 window pixels")?;
    Ok(pixmap)
}

fn is_bad_window(error: &xcb::ProtocolError) -> bool {
    matches!(error, xcb::ProtocolError::X(x::Error::Window(_), _))
}

fn is_bad_drawable(error: &xcb::ProtocolError) -> bool {
    matches!(error, xcb::ProtocolError::X(x::Error::Drawable(_), _))
}

fn is_bad_match(error: &xcb::ProtocolError) -> bool {
    matches!(error, xcb::ProtocolError::X(x::Error::Match(_), _))
}

fn has_bad_drawable(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<xcb::ProtocolError>()
            .is_some_and(is_bad_drawable)
    })
}

fn has_bad_window(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<xcb::ProtocolError>()
            .is_some_and(is_bad_window)
    })
}

fn has_bad_match(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<xcb::ProtocolError>()
            .is_some_and(is_bad_match)
    })
}

fn map_window_geometry_error(
    connection: &xcb::Connection,
    client: x::Window,
    error: anyhow::Error,
) -> anyhow::Error {
    if !has_bad_window(&error) {
        return error;
    }
    match connection
        .wait_for_reply(connection.send_request(&x::GetWindowAttributes { window: client }))
    {
        Err(xcb::Error::Protocol(error)) if is_bad_window(&error) => {
            anyhow::Error::new(X11WindowClosed)
        }
        Err(error) => anyhow!("could not verify X11 window after geometry error: {error}"),
        Ok(_) => error,
    }
}

fn fit_window_frame(image: RgbaImage, target: (u32, u32)) -> RgbaImage {
    if image.dimensions() == target {
        return image;
    }
    let fit = fit_rect_pixels(image.dimensions(), target);
    let mut frame = RgbaImage::from_pixel(target.0, target.1, Rgba([0, 0, 0, 255]));
    if fit.width == 0 || fit.height == 0 {
        return frame;
    }
    if fit.width == image.width() && fit.height == image.height() {
        image::imageops::overlay(&mut frame, &image, i64::from(fit.x), i64::from(fit.y));
        return frame;
    }
    let resized = image::imageops::resize(
        &image,
        fit.width,
        fit.height,
        image::imageops::FilterType::Triangle,
    );
    image::imageops::overlay(&mut frame, &resized, i64::from(fit.x), i64::from(fit.y));
    frame
}

pub(crate) fn even_video_dimensions(size: (u32, u32)) -> (u32, u32) {
    (size.0 + size.0 % 2, size.1 + size.1 % 2)
}

pub(crate) fn pad_video_frame(image: Arc<RgbaImage>, target: (u32, u32)) -> Result<Arc<RgbaImage>> {
    if image.width() > target.0 || image.height() > target.1 {
        return Err(anyhow!(
            "captured frame is larger than its encoded dimensions"
        ));
    }
    if image.dimensions() == target {
        return Ok(image);
    }
    let mut frame = RgbaImage::from_pixel(target.0, target.1, Rgba([0, 0, 0, 255]));
    image::imageops::overlay(&mut frame, image.as_ref(), 0, 0);
    Ok(Arc::new(frame))
}

pub fn list_windows(backend: Backend) -> Result<Vec<WindowInfo>> {
    match backend {
        Backend::Wayland => return crate::wayland_windows::list_windows(),
        Backend::X11 => {}
        Backend::Headless => {
            return Err(anyhow!(
                "window discovery is only available in X11 or Wayland sessions"
            ));
        }
    }
    let (connection, screen_number) = x11_connection()?;
    let screen = x11_screen(&connection, screen_number)?;
    let atoms = WindowAtoms::new(&connection)?;
    let candidates = x11_window_candidates(&connection, screen.root(), atoms.stacking)?;
    Ok(candidates
        .into_iter()
        .filter_map(|window| {
            x11_window_info(&connection, screen.root(), window, &atoms)
                .ok()
                .flatten()
        })
        .collect())
}

#[cfg(feature = "wayland")]
fn wayland_window_capture_context(
    bounds: CaptureRect,
    outputs: &[crate::screencast::WaylandOutput],
) -> Option<DisplayCaptureContext> {
    if !bounds.has_positive_size() || outputs.is_empty() {
        return None;
    }
    let center_x = bounds.x + bounds.width / 2;
    let center_y = bounds.y + bounds.height / 2;
    let output = outputs
        .iter()
        .find(|output| {
            let right = output.position.x + output.logical_size.0 as i32;
            let bottom = output.position.y + output.logical_size.1 as i32;
            center_x >= output.position.x
                && center_x < right
                && center_y >= output.position.y
                && center_y < bottom
        })
        .or_else(|| {
            outputs
                .iter()
                .filter_map(|output| {
                    let ox1 = output.position.x;
                    let oy1 = output.position.y;
                    let ox2 = ox1 + output.logical_size.0 as i32;
                    let oy2 = oy1 + output.logical_size.1 as i32;
                    let ix = (bounds.x + bounds.width).min(ox2) - bounds.x.max(ox1);
                    let iy = (bounds.y + bounds.height).min(oy2) - bounds.y.max(oy1);
                    (ix > 0 && iy > 0).then_some((i64::from(ix) * i64::from(iy), output))
                })
                .max_by_key(|(area, _)| *area)
                .map(|(_, output)| output)
        })?;
    let out_x = output.position.x;
    let out_y = output.position.y;
    let out_w = output.logical_size.0 as i32;
    let out_h = output.logical_size.1 as i32;
    let left = bounds.x.clamp(out_x, out_x + out_w.saturating_sub(1));
    let top = bounds.y.clamp(out_y, out_y + out_h.saturating_sub(1));
    let right = (bounds.x + bounds.width).clamp(left + 1, out_x + out_w);
    let bottom = (bounds.y + bounds.height).clamp(top + 1, out_y + out_h);
    let scale = output
        .physical_size
        .map(|(pw, _)| f64::from(pw) / f64::from(output.logical_size.0.max(1)))
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(1.0);
    let scaled_rect = CaptureRect {
        x: (f64::from(left) * scale).round() as i32,
        y: (f64::from(top) * scale).round() as i32,
        width: (f64::from(right - left) * scale).round().max(1.0) as i32,
        height: (f64::from(bottom - top) * scale).round().max(1.0) as i32,
    };
    let scaled_origin = DisplayOrigin {
        x: (f64::from(out_x) * scale).round() as i32,
        y: (f64::from(out_y) * scale).round() as i32,
    };
    Some(DisplayCaptureContext::new(
        scaled_rect,
        scale,
        scaled_origin,
        None,
    ))
}

#[cfg(feature = "wayland")]
fn capture_wayland_window(window_id: i64) -> Result<RgbaImage> {
    if let Some(bounds) = crate::wayland_windows::window_bounds(window_id) {
        let outputs = crate::screencast::list_outputs();
        if let Some(context) = wayland_window_capture_context(bounds, &outputs) {
            return capture_wayland_area(&context);
        }
    }
    crate::screencast::capture_window()
}

pub fn capture_window_to_file(backend: Backend, capture: &CaptureWindowRequest) -> Result<()> {
    match backend {
        Backend::Wayland => {
            #[cfg(feature = "wayland")]
            {
                let image = capture_wayland_window(capture.window_id)?;
                return save_png(image, &capture.path);
            }
            #[cfg(not(feature = "wayland"))]
            return Err(anyhow!(
                "Wayland capture support was not included in this build"
            ));
        }
        Backend::X11 => {}
        Backend::Headless => {
            return Err(anyhow!(
                "window capture is only available in X11 or Wayland sessions"
            ));
        }
    }
    let window_id = u32::try_from(capture.window_id).context("X11 window id was invalid")?;
    let window = x::Window::new(window_id);
    let (connection, screen_number) = x11_connection()?;
    ensure_x11_composite(&connection)?;
    let screen = x11_screen(&connection, screen_number)?;
    let frame_window = x11_frame_window(&connection, screen.root(), window)?;
    let attributes = connection
        .wait_for_reply(connection.send_request(&x::GetWindowAttributes { window }))
        .context("could not read X11 window attributes")?;
    if attributes.map_state() != x::MapState::Viewable {
        return Err(anyhow!("X11 window is not visible"));
    }
    let geometry = connection
        .wait_for_reply(connection.send_request(&x::GetGeometry {
            drawable: x::Drawable::Window(frame_window),
        }))
        .context("could not read X11 window geometry")?;
    if geometry.width() == 0 || geometry.height() == 0 {
        return Err(anyhow!("X11 window has no drawable area"));
    }
    let pixmap = x11_redirected_pixmap(&connection, frame_window)?;
    let image = capture_x11_drawable(
        &connection,
        screen,
        pixmap.drawable(),
        0,
        0,
        geometry.width(),
        geometry.height(),
    )?;
    save_png(image, &capture.path)
}

#[derive(Clone, Copy)]
struct X11PixelFormat {
    bits_per_pixel: u8,
    scanline_pad: u8,
    lsb_first: bool,
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
}

fn x11_to_rgba(width: u32, height: u32, data: &[u8], format: X11PixelFormat) -> Result<RgbaImage> {
    let bytes_per_pixel = usize::from(format.bits_per_pixel).div_ceil(8);
    if bytes_per_pixel == 0 || bytes_per_pixel > 4 || format.scanline_pad == 0 {
        return Err(anyhow!("X11 returned an unsupported pixel format"));
    }
    let row_bytes = x11_row_bytes(width, format.bits_per_pixel, format.scanline_pad)
        .ok_or_else(|| anyhow!("X11 returned an unsupported pixel format"))?;
    let expected = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| anyhow!("X11 frame dimensions overflowed"))?;
    if data.len() < expected {
        return Err(anyhow!(
            "X11 frame contained {} bytes, expected at least {expected}",
            data.len()
        ));
    }
    if width == 0 || height == 0 {
        return RgbaImage::from_raw(width, height, Vec::new())
            .ok_or_else(|| anyhow!("X11 frame was invalid"));
    }

    let w = width as usize;
    let h = height as usize;
    let r = channel_byte_index(format.red_mask, bytes_per_pixel, format.lsb_first);
    let g = channel_byte_index(format.green_mask, bytes_per_pixel, format.lsb_first);
    let b = channel_byte_index(format.blue_mask, bytes_per_pixel, format.lsb_first);
    let rgba = match (format.bits_per_pixel, r, g, b) {
        (32, Some(2), Some(1), Some(0)) => decode_packed_fast::<4, 2, 1, 0>(data, row_bytes, w, h),
        (32, Some(0), Some(1), Some(2)) => decode_packed_fast::<4, 0, 1, 2>(data, row_bytes, w, h),
        (32, Some(1), Some(2), Some(3)) => decode_packed_fast::<4, 1, 2, 3>(data, row_bytes, w, h),
        (32, Some(3), Some(2), Some(1)) => decode_packed_fast::<4, 3, 2, 1>(data, row_bytes, w, h),
        (24, Some(2), Some(1), Some(0)) => decode_packed_fast::<3, 2, 1, 0>(data, row_bytes, w, h),
        (24, Some(0), Some(1), Some(2)) => decode_packed_fast::<3, 0, 1, 2>(data, row_bytes, w, h),
        (32, Some(r), Some(g), Some(b)) => {
            decode_packed_indexed::<4>(data, row_bytes, w, h, r, g, b)
        }
        (24, Some(r), Some(g), Some(b)) => {
            decode_packed_indexed::<3>(data, row_bytes, w, h, r, g, b)
        }
        _ => x11_to_rgba_generic(w, h, data, row_bytes, bytes_per_pixel, format),
    };
    RgbaImage::from_raw(width, height, rgba).ok_or_else(|| anyhow!("X11 frame was invalid"))
}

fn channel_byte_index(mask: u32, bytes_per_pixel: usize, lsb_first: bool) -> Option<usize> {
    let shift = match mask {
        0x0000_00ff => 0,
        0x0000_ff00 => 1,
        0x00ff_0000 => 2,
        0xff00_0000 => 3,
        _ => return None,
    };
    if shift >= bytes_per_pixel {
        return None;
    }
    Some(if lsb_first {
        shift
    } else {
        bytes_per_pixel - 1 - shift
    })
}

fn decode_packed_fast<const BPP: usize, const R: usize, const G: usize, const B: usize>(
    data: &[u8],
    row_bytes: usize,
    width: usize,
    height: usize,
) -> Vec<u8> {
    let mut rgba = vec![0u8; width * height * 4];
    let dst_row_bytes = width * 4;
    for (src_row, dst_row) in data
        .chunks_exact(row_bytes)
        .take(height)
        .zip(rgba.chunks_exact_mut(dst_row_bytes))
    {
        for (src, dst) in src_row
            .as_chunks::<BPP>()
            .0
            .iter()
            .take(width)
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
        {
            *dst = [src[R], src[G], src[B], 255];
        }
    }
    rgba
}

fn decode_packed_indexed<const BPP: usize>(
    data: &[u8],
    row_bytes: usize,
    width: usize,
    height: usize,
    r: usize,
    g: usize,
    b: usize,
) -> Vec<u8> {
    let mut rgba = vec![0u8; width * height * 4];
    let dst_row_bytes = width * 4;
    for (src_row, dst_row) in data
        .chunks_exact(row_bytes)
        .take(height)
        .zip(rgba.chunks_exact_mut(dst_row_bytes))
    {
        for (src, dst) in src_row
            .as_chunks::<BPP>()
            .0
            .iter()
            .take(width)
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
        {
            *dst = [src[r], src[g], src[b], 255];
        }
    }
    rgba
}

fn x11_to_rgba_generic(
    width: usize,
    height: usize,
    data: &[u8],
    row_bytes: usize,
    bytes_per_pixel: usize,
    format: X11PixelFormat,
) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(width * height * 4);
    for row in data.chunks_exact(row_bytes).take(height) {
        for pixel in row.chunks_exact(bytes_per_pixel).take(width) {
            let value = if format.lsb_first {
                pixel.iter().enumerate().fold(0u32, |value, (index, byte)| {
                    value | (u32::from(*byte) << (index * 8))
                })
            } else {
                pixel
                    .iter()
                    .fold(0u32, |value, byte| (value << 8) | u32::from(*byte))
            };
            rgba.extend_from_slice(&[
                masked_channel(value, format.red_mask),
                masked_channel(value, format.green_mask),
                masked_channel(value, format.blue_mask),
                255,
            ]);
        }
    }
    rgba
}

fn rgba_to_x11(
    width: u32,
    height: u32,
    rgba: &[u8],
    format: X11PixelFormat,
) -> Result<(Vec<u8>, usize)> {
    let bytes_per_pixel = usize::from(format.bits_per_pixel).div_ceil(8);
    if bytes_per_pixel == 0 || bytes_per_pixel > 4 || format.scanline_pad == 0 {
        return Err(anyhow!("X11 returned an unsupported pixel format"));
    }
    let expected = width as usize * height as usize * 4;
    if rgba.len() != expected {
        return Err(anyhow!(
            "RGBA frame contained {} bytes, expected {expected}",
            rgba.len()
        ));
    }
    let row_bytes = x11_row_bytes(width, format.bits_per_pixel, format.scanline_pad)
        .ok_or_else(|| anyhow!("X11 returned an unsupported pixel format"))?;
    let mut native = vec![0; row_bytes * height as usize];
    for (row, pixels) in rgba.chunks_exact(width as usize * 4).enumerate() {
        let output = &mut native[row * row_bytes..][..row_bytes];
        for (column, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
            let value = channel_to_mask(pixel[0], format.red_mask)
                | channel_to_mask(pixel[1], format.green_mask)
                | channel_to_mask(pixel[2], format.blue_mask);
            let offset = column * bytes_per_pixel;
            if format.lsb_first {
                output[offset..offset + bytes_per_pixel]
                    .copy_from_slice(&value.to_le_bytes()[..bytes_per_pixel]);
            } else {
                output[offset..offset + bytes_per_pixel]
                    .copy_from_slice(&value.to_be_bytes()[4 - bytes_per_pixel..]);
            }
        }
    }
    Ok((native, row_bytes))
}

fn masked_channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let maximum = mask >> shift;
    let channel = (value & mask) >> shift;
    ((u64::from(channel) * 255 + u64::from(maximum) / 2) / u64::from(maximum)) as u8
}

fn channel_to_mask(channel: u8, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let maximum = mask >> shift;
    (((u64::from(channel) * u64::from(maximum) + 127) / 255) as u32) << shift
}

fn contains_region(
    display_origin: DisplayOrigin,
    display_size: (i32, i32),
    region: CaptureRect,
) -> bool {
    region.x >= display_origin.x
        && region.y >= display_origin.y
        && region.x + region.width <= display_origin.x + display_size.0
        && region.y + region.height <= display_origin.y + display_size.1
}

fn crop(image: &RgbaImage, rect: CaptureRect) -> Result<RgbaImage> {
    let x = u32::try_from(rect.x).context("capture area starts outside the selected display")?;
    let y = u32::try_from(rect.y).context("capture area starts outside the selected display")?;
    let width = u32::try_from(rect.width).context("capture area width was invalid")?;
    let height = u32::try_from(rect.height).context("capture area height was invalid")?;
    if x + width > image.width() || y + height > image.height() {
        return Err(anyhow!(
            "capture area does not fit the portal source; select the same display in the system prompt"
        ));
    }
    Ok(image::imageops::crop_imm(image, x, y, width, height).to_image())
}

fn crop_on_display(
    image: &RgbaImage,
    rect: CaptureRect,
    display_origin: DisplayOrigin,
) -> Result<RgbaImage> {
    crop(
        image,
        CaptureRect {
            x: rect.x - display_origin.x,
            y: rect.y - display_origin.y,
            ..rect
        },
    )
}

fn crop_frozen_frame(frame: &FrozenFrame, rect: CaptureRect) -> Option<RgbaImage> {
    let x = usize::try_from(rect.x - frame.origin.x).ok()?;
    let y = usize::try_from(rect.y - frame.origin.y).ok()?;
    let width = usize::try_from(rect.width).ok()?;
    let height = usize::try_from(rect.height).ok()?;
    let stride = frame.width as usize * 4;
    let mut pixels = Vec::with_capacity(width * height * 4);
    for row in y..y + height {
        let start = row * stride + x * 4;
        pixels.extend_from_slice(&frame.pixels.as_ref()[start..start + width * 4]);
    }
    RgbaImage::from_raw(width as u32, height as u32, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an X11 display"]
    fn failed_freeze_presentation_closes_created_windows() {
        let (connection, screen_number) = x11_connection().expect("connect to X11");
        let connection = Arc::new(connection);
        let root = x11_screen(&connection, screen_number)
            .expect("X11 screen")
            .root();
        connection
            .check_request(connection.send_request_checked(&x::ChangeWindowAttributes {
                window: root,
                value_list: &[x::Cw::EventMask(x::EventMask::SUBSTRUCTURE_NOTIFY)],
            }))
            .expect("observe X11 windows");
        let frames = [
            FrozenFrame {
                width: 2,
                height: 2,
                pixels: SharedPixels(Arc::new(vec![255; 16])),
                origin: DisplayOrigin { x: 0, y: 0 },
                logical_size: None,
            },
            FrozenFrame {
                width: 2,
                height: 2,
                pixels: SharedPixels(Arc::new(Vec::new())),
                origin: DisplayOrigin { x: 2, y: 0 },
                logical_size: None,
            },
        ];
        let error = match present_frozen_frames_on(connection.clone(), screen_number, &frames) {
            Ok(_) => panic!("the second frame must fail"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("RGBA frame contained 0 bytes"));
        let tree = connection
            .wait_for_reply(connection.send_request(&x::QueryTree { window: root }))
            .expect("query X11 windows");
        let mut mapped = Vec::new();
        let mut destroyed = Vec::new();
        while let Some(event) = connection.poll_for_event().expect("read X11 event") {
            match event {
                xcb::Event::X(x::Event::MapNotify(event)) => mapped.push(event.window()),
                xcb::Event::X(x::Event::DestroyNotify(event)) => destroyed.push(event.window()),
                _ => {}
            }
        }
        assert!(!mapped.is_empty());
        assert!(
            mapped
                .iter()
                .all(|window| { destroyed.contains(window) && !tree.children().contains(window) })
        );
    }

    fn rect(x: i32, y: i32, width: i32, height: i32) -> CaptureRect {
        CaptureRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn crops_the_requested_region() {
        let image = RgbaImage::from_raw(
            2,
            2,
            vec![1, 0, 0, 255, 2, 0, 0, 255, 3, 0, 0, 255, 4, 0, 0, 255],
        )
        .expect("image");
        let cropped = crop(&image, rect(1, 0, 1, 2)).expect("crop");
        assert_eq!(cropped.into_raw(), vec![2, 0, 0, 255, 4, 0, 0, 255]);
    }

    #[test]
    fn pads_odd_area_frames_without_moving_or_resizing_the_captured_pixels() {
        let image = Arc::new(RgbaImage::from_raw(3, 3, [9, 8, 7, 255].repeat(9)).expect("image"));
        let padded = pad_video_frame(image, even_video_dimensions((3, 3))).expect("padded frame");

        assert_eq!(padded.dimensions(), (4, 4));
        assert_eq!(padded.get_pixel(2, 2).0, [9, 8, 7, 255]);
        assert_eq!(padded.get_pixel(3, 2).0, [0, 0, 0, 255]);
        assert_eq!(padded.get_pixel(2, 3).0, [0, 0, 0, 255]);
    }

    #[test]
    fn fits_resized_window_frames_into_even_encoder_dimensions() {
        let image = RgbaImage::from_pixel(4, 2, Rgba([255, 0, 0, 255]));
        let fitted = fit_window_frame(image, (4, 4));

        assert_eq!(fitted.dimensions(), (4, 4));
        assert_eq!(fitted.get_pixel(1, 0).0, [0, 0, 0, 255]);
        assert_eq!(fitted.get_pixel(1, 1).0, [255, 0, 0, 255]);
        assert_eq!(fitted.get_pixel(1, 2).0, [255, 0, 0, 255]);
        assert_eq!(fitted.get_pixel(1, 3).0, [0, 0, 0, 255]);
    }

    #[test]
    fn leaves_unchanged_window_frames_unallocated() {
        let image = RgbaImage::from_pixel(2, 2, Rgba([1, 2, 3, 255]));
        let pixels = image.as_ptr();

        let fitted = fit_window_frame(image, (2, 2));

        assert_eq!(fitted.as_ptr(), pixels);
    }

    #[test]
    fn keeps_odd_size_window_pixels_when_the_integer_fit_needs_no_resize() {
        let image = RgbaImage::from_pixel(3, 4, Rgba([1, 2, 3, 255]));
        let fitted = fit_window_frame(image, (4, 4));

        assert_eq!(fitted.dimensions(), (4, 4));
        assert_eq!(fitted.get_pixel(2, 3).0, [1, 2, 3, 255]);
        assert_eq!(fitted.get_pixel(3, 3).0, [0, 0, 0, 255]);
    }

    #[test]
    #[ignore = "requires an X11 display"]
    fn window_source_tracks_moves_resizes_and_closure_at_a_fixed_frame_size() {
        let (connection, screen_number) = x11_connection().expect("connect to X11");
        let screen = x11_screen(&connection, screen_number).expect("X11 screen");
        let window: x::Window = connection.generate_id();
        connection
            .check_request(connection.send_request_checked(&x::CreateWindow {
                depth: x::COPY_FROM_PARENT as u8,
                wid: window,
                parent: screen.root(),
                x: 20,
                y: 30,
                width: 80,
                height: 40,
                border_width: 0,
                class: x::WindowClass::InputOutput,
                visual: screen.root_visual(),
                value_list: &[x::Cw::BackPixel(0x00ff_0000)],
            }))
            .expect("create test window");
        connection.send_request(&x::MapWindow { window });
        connection.send_request(&x::ClearArea {
            exposures: false,
            window,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
        connection
            .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
            .expect("synchronize test window");

        let mut source =
            X11WindowSource::new(i64::from(window.resource_id())).expect("create recording source");
        let original = source
            .capture_frame((80, 40))
            .expect("capture original window");
        assert_eq!(original.dimensions(), (80, 40));
        assert_eq!(original.get_pixel(40, 20).0, [255, 0, 0, 255]);

        connection.send_request(&x::UnmapWindow { window });
        connection.send_request(&x::ChangeWindowAttributes {
            window,
            value_list: &[x::Cw::BackPixel(0x0000_ff00)],
        });
        connection.send_request(&x::ClearArea {
            exposures: false,
            window,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
        connection
            .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
            .expect("synchronize unmapped window");
        let unmapped = source
            .capture_frame((80, 40))
            .expect("capture last unmapped frame");
        assert_eq!(unmapped.get_pixel(40, 20).0, [255, 0, 0, 255]);

        connection.send_request(&x::MapWindow { window });
        connection.send_request(&x::ClearArea {
            exposures: false,
            window,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
        connection
            .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
            .expect("synchronize remapped window");
        let remapped = source
            .capture_frame((80, 40))
            .expect("capture remapped window");
        assert_eq!(remapped.get_pixel(40, 20).0, [0, 255, 0, 255]);
        connection.send_request(&x::ChangeWindowAttributes {
            window,
            value_list: &[x::Cw::BackPixel(0x00ff_0000)],
        });
        connection.send_request(&x::ClearArea {
            exposures: false,
            window,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
        connection
            .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
            .expect("synchronize restored window");
        assert_eq!(
            source
                .capture_frame((80, 40))
                .expect("capture restored window")
                .get_pixel(40, 20)
                .0,
            [255, 0, 0, 255]
        );

        connection.send_request(&x::ConfigureWindow {
            window,
            value_list: &[x::ConfigWindow::X(90), x::ConfigWindow::Y(100)],
        });
        connection
            .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
            .expect("synchronize moved window");
        source
            .capture_frame((80, 40))
            .expect("capture moved window");
        assert_eq!((source.bounds().x, source.bounds().y), (90, 100));

        let frame: x::Window = connection.generate_id();
        connection
            .check_request(connection.send_request_checked(&x::CreateWindow {
                depth: x::COPY_FROM_PARENT as u8,
                wid: frame,
                parent: screen.root(),
                x: 100,
                y: 110,
                width: 80,
                height: 40,
                border_width: 0,
                class: x::WindowClass::InputOutput,
                visual: screen.root_visual(),
                value_list: &[x::Cw::BackPixel(0x0000_ff00)],
            }))
            .expect("create replacement frame");
        connection.send_request(&x::MapWindow { window: frame });
        connection.send_request(&x::ConfigureWindow {
            window,
            value_list: &[x::ConfigWindow::Width(40), x::ConfigWindow::Height(40)],
        });
        connection.send_request(&x::ReparentWindow {
            window,
            parent: frame,
            x: 0,
            y: 0,
        });
        connection.send_request(&x::ClearArea {
            exposures: false,
            window: frame,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
        connection
            .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
            .expect("synchronize reparented window");
        let reparented = source
            .capture_frame((80, 40))
            .expect("capture reparented window");
        assert_eq!((source.bounds().x, source.bounds().y), (100, 110));
        assert_eq!(reparented.get_pixel(60, 20).0, [0, 255, 0, 255]);

        let client_pixmap = source.pixmap.expect("named frame pixmap");
        connection.send_request(&x::UnmapWindow { window });
        connection.send_request(&x::ChangeWindowAttributes {
            window,
            value_list: &[x::Cw::BackPixel(0x00ff_ffff)],
        });
        connection.send_request(&x::MapWindow { window });
        connection.send_request(&x::ClearArea {
            exposures: false,
            window,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
        connection
            .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
            .expect("synchronize remapped client");
        let remapped_client = source
            .capture_frame((80, 40))
            .expect("capture remapped client");
        assert_ne!(
            source.pixmap.expect("refreshed frame pixmap"),
            client_pixmap
        );
        assert_eq!(remapped_client.get_pixel(10, 20).0, [255, 255, 255, 255]);
        connection.send_request(&x::ChangeWindowAttributes {
            window,
            value_list: &[x::Cw::BackPixel(0x00ff_0000)],
        });
        connection.send_request(&x::ClearArea {
            exposures: false,
            window,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
        connection
            .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
            .expect("synchronize restored client");

        connection.send_request(&x::UnmapWindow { window: frame });
        connection.send_request(&x::ChangeWindowAttributes {
            window: frame,
            value_list: &[x::Cw::BackPixel(0x0000_00ff)],
        });
        connection.send_request(&x::ClearArea {
            exposures: false,
            window: frame,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
        connection
            .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
            .expect("synchronize unmapped frame");
        let unmapped_frame = source
            .capture_frame((80, 40))
            .expect("capture last unmapped frame");
        assert_eq!(unmapped_frame.get_pixel(60, 20).0, [0, 255, 0, 255]);

        connection.send_request(&x::MapWindow { window: frame });
        connection.send_request(&x::ClearArea {
            exposures: false,
            window: frame,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
        connection
            .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
            .expect("synchronize remapped frame");
        let remapped_frame = source
            .capture_frame((80, 40))
            .expect("capture remapped frame");
        assert_eq!(remapped_frame.get_pixel(60, 20).0, [0, 0, 255, 255]);

        connection.send_request(&x::ConfigureWindow {
            window: frame,
            value_list: &[x::ConfigWindow::Width(40), x::ConfigWindow::Height(40)],
        });
        connection.send_request(&x::ChangeWindowAttributes {
            window: frame,
            value_list: &[x::Cw::BackPixel(0x0000_ff00)],
        });
        connection.send_request(&x::ClearArea {
            exposures: false,
            window: frame,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
        connection
            .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
            .expect("synchronize resized window");
        let resized = source
            .capture_frame((80, 40))
            .expect("capture resized window");
        assert_eq!(resized.dimensions(), (80, 40));
        assert_eq!(resized.get_pixel(10, 20).0, [0, 0, 0, 255]);
        assert_eq!(resized.get_pixel(20, 20).0, [255, 0, 0, 255]);
        assert_eq!(resized.get_pixel(59, 20).0, [255, 0, 0, 255]);
        assert_eq!(resized.get_pixel(60, 20).0, [0, 0, 0, 255]);

        connection.send_request(&x::DestroyWindow { window: frame });
        connection
            .wait_for_reply(connection.send_request(&x::GetInputFocus {}))
            .expect("synchronize closed window");
        let error = source
            .capture_frame((80, 40))
            .expect_err("closed target should end frame capture");
        assert!(error.downcast_ref::<X11WindowClosed>().is_some());
    }

    #[test]
    #[ignore = "requires Xvfb started without the Composite extension"]
    fn x11_connection_keeps_working_when_composite_is_unavailable() {
        let (connection, _) = x11_connection().expect("connect to X11 without Composite");

        assert!(
            !connection
                .active_extensions()
                .any(|extension| extension == xcb::Extension::Composite)
        );
        assert!(
            ensure_x11_composite(&connection)
                .expect_err("window capture requires Composite")
                .to_string()
                .contains("Composite extension")
        );
    }

    #[test]
    fn rejects_a_region_outside_the_captured_source() {
        let image = RgbaImage::new(10, 10);
        assert!(crop(&image, rect(8, 8, 3, 3)).is_err());
    }

    #[test]
    fn normalizes_a_secondary_display_region_to_the_portal_source() {
        let image = RgbaImage::from_raw(2, 1, vec![1, 0, 0, 255, 2, 0, 0, 255]).expect("image");
        let cropped = crop_on_display(&image, rect(1921, 0, 1, 1), DisplayOrigin { x: 1920, y: 0 })
            .expect("crop");
        assert_eq!(cropped.into_raw(), vec![2, 0, 0, 255]);
    }

    #[test]
    fn frozen_frames_crop_in_virtual_desktop_coordinates() {
        let frozen = FrozenFrames::default();
        frozen.replace(vec![FrozenFrame {
            width: 2,
            height: 1,
            pixels: SharedPixels(Arc::new(vec![1, 0, 0, 255, 2, 0, 0, 255])),
            origin: DisplayOrigin { x: -2, y: 5 },
            logical_size: None,
        }]);

        let context =
            DisplayCaptureContext::new(rect(-1, 5, 1, 1), 1.0, DisplayOrigin::default(), None);
        let cropped = frozen.crop(&context).expect("cached crop");
        assert_eq!(cropped.into_raw(), vec![2, 0, 0, 255]);
    }

    #[cfg(feature = "wayland")]
    #[test]
    fn wayland_frozen_frames_crop_with_fractional_scale_and_display_origin() {
        let mut pixels = vec![0_u8; 300 * 200 * 4];
        for y in 0..200_usize {
            for x in 0..300_usize {
                let offset = (y * 300 + x) * 4;
                pixels[offset] = (x % 256) as u8;
                pixels[offset + 1] = (y % 256) as u8;
                pixels[offset + 2] = 77;
                pixels[offset + 3] = 255;
            }
        }
        let frozen = FrozenFrames::default();
        frozen.replace(vec![FrozenFrame {
            width: 300,
            height: 200,
            pixels: SharedPixels(Arc::new(pixels)),
            origin: DisplayOrigin { x: 1000, y: 0 },
            logical_size: Some((200, 133)),
        }]);

        let context = DisplayCaptureContext::new(
            rect(1650, 75, 60, 45),
            1.5,
            DisplayOrigin { x: 1500, y: 0 },
            None,
        );
        let cropped = frozen.crop(&context).expect("wayland fractional crop");
        assert_eq!(cropped.dimensions(), (60, 45));
        assert_eq!(cropped.get_pixel(0, 0).0, [150, 75, 77, 255]);
    }

    #[cfg(feature = "wayland")]
    #[test]
    fn wayland_frozen_frames_crop_selects_second_monitor_on_mixed_dpi() {
        let primary_pixels = RgbaImage::from_pixel(3840, 2160, Rgba([10, 20, 30, 255])).into_raw();
        let secondary_pixels =
            RgbaImage::from_pixel(2560, 1440, Rgba([200, 100, 50, 255])).into_raw();
        let frozen = FrozenFrames::default();
        frozen.replace(vec![
            FrozenFrame {
                width: 3840,
                height: 2160,
                pixels: SharedPixels(Arc::new(primary_pixels)),
                origin: DisplayOrigin { x: 0, y: 0 },
                logical_size: Some((1920, 1080)),
            },
            FrozenFrame {
                width: 2560,
                height: 1440,
                pixels: SharedPixels(Arc::new(secondary_pixels)),
                origin: DisplayOrigin { x: 1920, y: 0 },
                logical_size: Some((2560, 1440)),
            },
        ]);

        let context = DisplayCaptureContext::new(
            rect(2000, 100, 400, 300),
            1.0,
            DisplayOrigin { x: 1920, y: 0 },
            None,
        );
        let cropped = frozen
            .crop(&context)
            .expect("mixed-dpi secondary monitor crop");
        assert_eq!(cropped.dimensions(), (400, 300));
        assert_eq!(cropped.get_pixel(0, 0).0, [200, 100, 50, 255]);
    }

    #[test]
    fn matches_a_region_to_its_x11_display() {
        assert!(contains_region(
            DisplayOrigin { x: 1920, y: 0 },
            (2560, 1440),
            rect(2000, 100, 800, 600),
        ));
        assert!(!contains_region(
            DisplayOrigin { x: 1920, y: 0 },
            (2560, 1440),
            rect(1800, 100, 800, 600),
        ));
    }

    #[test]
    fn decodes_little_endian_rgb565() {
        let image = x11_to_rgba(
            1,
            1,
            &[0x00, 0xf8],
            X11PixelFormat {
                bits_per_pixel: 16,
                scanline_pad: 16,
                lsb_first: true,
                red_mask: 0xf800,
                green_mask: 0x07e0,
                blue_mask: 0x001f,
            },
        )
        .expect("decode RGB565");

        assert_eq!(image.into_raw(), vec![255, 0, 0, 255]);
    }

    #[test]
    fn x11_round_trip_preserves_checker_pixels_and_padding() {
        let format = X11PixelFormat {
            bits_per_pixel: 32,
            scanline_pad: 32,
            lsb_first: true,
            red_mask: 0x00ff_0000,
            green_mask: 0x0000_ff00,
            blue_mask: 0x0000_00ff,
        };
        let rgba = vec![255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255];
        let (native, _) = rgba_to_x11(3, 1, &rgba, format).expect("encode X11");
        let decoded = x11_to_rgba(3, 1, &native, format).expect("decode X11");

        assert_eq!(decoded.into_raw(), rgba);
    }

    #[test]
    fn decodes_ten_bit_x11_channels() {
        let value = 0x3ff0_0000u32;
        let image = x11_to_rgba(
            1,
            1,
            &value.to_le_bytes(),
            X11PixelFormat {
                bits_per_pixel: 32,
                scanline_pad: 32,
                lsb_first: true,
                red_mask: 0x3ff0_0000,
                green_mask: 0x000f_fc00,
                blue_mask: 0x0000_03ff,
            },
        )
        .expect("decode 30-bit color");

        assert_eq!(image.into_raw(), vec![255, 0, 0, 255]);
    }

    #[cfg(feature = "wayland")]
    #[test]
    fn builds_scaled_wayland_window_capture_context_across_monitors() {
        let outputs = vec![
            crate::screencast::WaylandOutput {
                name: "DP-1".into(),
                position: DisplayOrigin { x: 0, y: 0 },
                logical_size: (1920, 1080),
                physical_size: Some((1920, 1080)),
            },
            crate::screencast::WaylandOutput {
                name: "DP-2".into(),
                position: DisplayOrigin { x: 1920, y: 0 },
                logical_size: (1600, 900),
                physical_size: Some((2000, 1125)),
            },
        ];

        let primary = wayland_window_capture_context(
            CaptureRect {
                x: 100,
                y: 80,
                width: 800,
                height: 600,
            },
            &outputs,
        )
        .expect("1x context");
        assert_eq!(primary.scale_factor, 1.0);
        assert_eq!(primary.rect.x, 100);
        assert_eq!(primary.rect.width, 800);
        assert_eq!(primary.display_origin(), DisplayOrigin { x: 0, y: 0 });

        let scaled = wayland_window_capture_context(
            CaptureRect {
                x: 2020,
                y: 100,
                width: 800,
                height: 400,
            },
            &outputs,
        )
        .expect("1.25x multi-monitor context");
        assert!((scaled.scale_factor - 1.25).abs() < 1e-6);
        assert_eq!(
            scaled.rect,
            CaptureRect {
                x: 2525,
                y: 125,
                width: 1000,
                height: 500,
            }
        );
        assert_eq!(scaled.display_origin(), DisplayOrigin { x: 2400, y: 0 });
    }

    #[test]
    fn fast_x11_to_rgba_matches_generic_masked_channel_across_24_and_32_bit_visuals() {
        let formats = [
            X11PixelFormat {
                bits_per_pixel: 32,
                scanline_pad: 32,
                lsb_first: true,
                red_mask: 0x00ff_0000,
                green_mask: 0x0000_ff00,
                blue_mask: 0x0000_00ff,
            },
            X11PixelFormat {
                bits_per_pixel: 32,
                scanline_pad: 32,
                lsb_first: false,
                red_mask: 0x00ff_0000,
                green_mask: 0x0000_ff00,
                blue_mask: 0x0000_00ff,
            },
            X11PixelFormat {
                bits_per_pixel: 32,
                scanline_pad: 32,
                lsb_first: true,
                red_mask: 0x0000_00ff,
                green_mask: 0x0000_ff00,
                blue_mask: 0x00ff_0000,
            },
            X11PixelFormat {
                bits_per_pixel: 32,
                scanline_pad: 32,
                lsb_first: false,
                red_mask: 0x0000_00ff,
                green_mask: 0x0000_ff00,
                blue_mask: 0x00ff_0000,
            },
            X11PixelFormat {
                bits_per_pixel: 32,
                scanline_pad: 64,
                lsb_first: true,
                red_mask: 0xff00_0000,
                green_mask: 0x00ff_0000,
                blue_mask: 0x0000_ff00,
            },
            X11PixelFormat {
                bits_per_pixel: 32,
                scanline_pad: 64,
                lsb_first: false,
                red_mask: 0xff00_0000,
                green_mask: 0x00ff_0000,
                blue_mask: 0x0000_ff00,
            },
            X11PixelFormat {
                bits_per_pixel: 32,
                scanline_pad: 32,
                lsb_first: true,
                red_mask: 0x0000_ff00,
                green_mask: 0x00ff_0000,
                blue_mask: 0xff00_0000,
            },
            X11PixelFormat {
                bits_per_pixel: 24,
                scanline_pad: 32,
                lsb_first: true,
                red_mask: 0x00ff_0000,
                green_mask: 0x0000_ff00,
                blue_mask: 0x0000_00ff,
            },
            X11PixelFormat {
                bits_per_pixel: 24,
                scanline_pad: 32,
                lsb_first: false,
                red_mask: 0x00ff_0000,
                green_mask: 0x0000_ff00,
                blue_mask: 0x0000_00ff,
            },
            X11PixelFormat {
                bits_per_pixel: 24,
                scanline_pad: 16,
                lsb_first: true,
                red_mask: 0x0000_00ff,
                green_mask: 0x0000_ff00,
                blue_mask: 0x00ff_0000,
            },
            X11PixelFormat {
                bits_per_pixel: 24,
                scanline_pad: 8,
                lsb_first: false,
                red_mask: 0x0000_00ff,
                green_mask: 0x0000_ff00,
                blue_mask: 0x00ff_0000,
            },
            X11PixelFormat {
                bits_per_pixel: 24,
                scanline_pad: 32,
                lsb_first: true,
                red_mask: 0x0000_ff00,
                green_mask: 0x00ff_0000,
                blue_mask: 0x0000_00ff,
            },
        ];

        let width = 17_u32;
        let height = 16_u32;
        for format in formats {
            let bpp = usize::from(format.bits_per_pixel).div_ceil(8);
            let row_bits = width as usize * usize::from(format.bits_per_pixel);
            let pad = usize::from(format.scanline_pad);
            let row_bytes = row_bits.div_ceil(pad) * pad / 8;
            let mut data = vec![0u8; row_bytes * height as usize];
            for (index, byte) in data.iter_mut().enumerate() {
                *byte = ((index * 37 + 13) & 0xff) as u8;
            }
            let fast = x11_to_rgba(width, height, &data, format).expect("fast x11 decode");
            let expected = x11_to_rgba_generic(
                width as usize,
                height as usize,
                &data,
                row_bytes,
                bpp,
                format,
            );
            assert_eq!(
                fast.into_raw(),
                expected,
                "mismatch for bpp={} pad={} lsb={} masks=({:#x},{:#x},{:#x})",
                format.bits_per_pixel,
                format.scanline_pad,
                format.lsb_first,
                format.red_mask,
                format.green_mask,
                format.blue_mask,
            );
        }
    }

    #[test]
    fn pad_video_frame_reuses_arc_when_dimensions_already_match() {
        let image = Arc::new(RgbaImage::from_pixel(4, 4, Rgba([5, 6, 7, 255])));
        let same = pad_video_frame(image.clone(), (4, 4)).expect("same size");
        assert!(Arc::ptr_eq(&image, &same));

        let odd = Arc::new(RgbaImage::from_pixel(3, 3, Rgba([5, 6, 7, 255])));
        let padded = pad_video_frame(odd.clone(), (4, 4)).expect("padded size");
        assert!(!Arc::ptr_eq(&odd, &padded));
        assert_eq!(padded.dimensions(), (4, 4));
        assert_eq!(padded.get_pixel(2, 2).0, [5, 6, 7, 255]);
        assert_eq!(padded.get_pixel(3, 3).0, [0, 0, 0, 255]);
    }

    #[test]
    fn x11_shm_byte_size_handles_padding_formats_and_zero_dimensions() {
        assert_eq!(x11_image_byte_size(1920, 1080, 32, 32), Some(8_294_400));
        assert_eq!(x11_image_byte_size(17, 16, 24, 32), Some(832));
        assert_eq!(x11_image_byte_size(3, 2, 16, 16), Some(12));
        assert_eq!(x11_image_byte_size(3, 2, 32, 64), Some(32));
        assert_eq!(x11_image_byte_size(0, 1080, 32, 32), Some(0));
        assert_eq!(x11_image_byte_size(1920, 0, 32, 32), Some(0));
        assert_eq!(x11_image_byte_size(100, 100, 0, 32), None);
        assert_eq!(x11_image_byte_size(100, 100, 32, 0), None);
    }

    #[test]
    fn x11_shm_buffer_resize_and_reuse_triggers_only_when_frame_grows() {
        assert_eq!(next_shm_capacity(0, 4096), 4096);
        assert_eq!(next_shm_capacity(4096, 2048), 4096);
        assert_eq!(next_shm_capacity(4096, 4096), 4096);
        assert_eq!(next_shm_capacity(4096, 4097), 6144);
        assert_eq!(next_shm_capacity(4096, 16_384), 16_384);

        assert!(X11ShmBuffer::allocate(0).is_err());

        let buffer = X11ShmBuffer::allocate(4096).expect("allocate SysV SHM buffer");
        assert_eq!(buffer.capacity(), 4096);
        assert!(!buffer.needs_resize(1024));
        assert!(!buffer.needs_resize(4096));
        assert!(buffer.needs_resize(4097));
    }

    #[test]
    fn x11_shm_buffer_allocates_round_trips_bytes_and_reclaims_on_drop() {
        let mut buffer = X11ShmBuffer::allocate(4096).expect("allocate SysV SHM buffer");
        let shmid = buffer.shmid();
        let pattern: Vec<u8> = (0..256).map(|index| (index * 7 + 3) as u8).collect();
        buffer
            .as_mut_slice(pattern.len())
            .expect("mutable SHM slice")
            .copy_from_slice(&pattern);
        assert_eq!(
            buffer.as_slice(pattern.len()).expect("read SHM slice"),
            pattern.as_slice()
        );
        assert!(buffer.as_slice(4097).is_err());

        let mut stat: libc::shmid_ds = unsafe { std::mem::zeroed() };
        let live_status = unsafe { libc::shmctl(shmid, libc::IPC_STAT, &mut stat) };
        assert_eq!(live_status, 0);
        assert!(stat.shm_nattch >= 1);
        assert!(stat.shm_segsz >= 4096);

        drop(buffer);

        let mut after_drop: libc::shmid_ds = unsafe { std::mem::zeroed() };
        let reclaimed_status = unsafe { libc::shmctl(shmid, libc::IPC_STAT, &mut after_drop) };
        assert_eq!(reclaimed_status, -1);
    }

    #[test]
    fn fit_window_frame_scales_with_bilinear_filter_and_centers_letterboxing() {
        let wide = RgbaImage::from_pixel(160, 80, Rgba([12, 180, 240, 255]));
        let wide_fitted = fit_window_frame(wide, (80, 80));
        assert_eq!(wide_fitted.dimensions(), (80, 80));
        assert_eq!(wide_fitted.get_pixel(40, 0).0, [0, 0, 0, 255]);
        assert_eq!(wide_fitted.get_pixel(40, 19).0, [0, 0, 0, 255]);
        assert_eq!(wide_fitted.get_pixel(0, 20).0, [12, 180, 240, 255]);
        assert_eq!(wide_fitted.get_pixel(40, 40).0, [12, 180, 240, 255]);
        assert_eq!(wide_fitted.get_pixel(79, 59).0, [12, 180, 240, 255]);
        assert_eq!(wide_fitted.get_pixel(40, 60).0, [0, 0, 0, 255]);
        assert_eq!(wide_fitted.get_pixel(40, 79).0, [0, 0, 0, 255]);

        let tall = RgbaImage::from_pixel(60, 120, Rgba([220, 40, 90, 255]));
        let tall_fitted = fit_window_frame(tall, (100, 60));
        assert_eq!(tall_fitted.dimensions(), (100, 60));
        assert_eq!(tall_fitted.get_pixel(0, 30).0, [0, 0, 0, 255]);
        assert_eq!(tall_fitted.get_pixel(34, 30).0, [0, 0, 0, 255]);
        assert_eq!(tall_fitted.get_pixel(35, 0).0, [220, 40, 90, 255]);
        assert_eq!(tall_fitted.get_pixel(50, 30).0, [220, 40, 90, 255]);
        assert_eq!(tall_fitted.get_pixel(64, 59).0, [220, 40, 90, 255]);
        assert_eq!(tall_fitted.get_pixel(65, 30).0, [0, 0, 0, 255]);
        assert_eq!(tall_fitted.get_pixel(99, 30).0, [0, 0, 0, 255]);

        let mut split = RgbaImage::new(4, 2);
        for y in 0..2 {
            for x in 0..4 {
                let value = if x < 2 { 0 } else { 255 };
                split.put_pixel(x, y, Rgba([value, value, value, 255]));
            }
        }
        let upscaled = fit_window_frame(split, (16, 16));
        assert_eq!(upscaled.dimensions(), (16, 16));
        assert_eq!(upscaled.get_pixel(8, 3).0, [0, 0, 0, 255]);
        assert_eq!(upscaled.get_pixel(8, 12).0, [0, 0, 0, 255]);
        assert_eq!(upscaled.get_pixel(0, 8).0, [0, 0, 0, 255]);
        assert_eq!(upscaled.get_pixel(15, 8).0, [255, 255, 255, 255]);
        assert!(upscaled.get_pixel(7, 8).0[0] > 0 && upscaled.get_pixel(7, 8).0[0] < 255);
    }

    #[test]
    #[ignore = "requires an X11 display"]
    fn x11_shm_capture_matches_get_image_and_reuses_buffer_across_frames() {
        let region = x11_region_source(rect(0, 0, 64, 48)).expect("open X11 region source");
        let screen = region.screen().expect("X11 screen");
        let root = x::Drawable::Window(screen.root());

        let first = capture_x11_drawable(&region.connection, screen, root, 0, 0, 64, 48)
            .expect("first MIT-SHM capture");
        let fallback =
            capture_x11_drawable_get_image(&region.connection, screen, root, 0, 0, 64, 48)
                .expect("GetImage reference capture");
        assert_eq!(first.dimensions(), (64, 48));
        assert_eq!(first.as_raw(), fallback.as_raw());

        let first_shmid = region
            .shm
            .lock()
            .unwrap()
            .buffer
            .as_ref()
            .map(X11ShmBuffer::shmid);

        let smaller = capture_x11_drawable(&region.connection, screen, root, 0, 0, 32, 32)
            .expect("smaller reused MIT-SHM capture");
        assert_eq!(smaller.dimensions(), (32, 32));
        let reused_shmid = region
            .shm
            .lock()
            .unwrap()
            .buffer
            .as_ref()
            .map(X11ShmBuffer::shmid);
        assert_eq!(first_shmid, reused_shmid);

        let larger = capture_x11_drawable(&region.connection, screen, root, 0, 0, 128, 96)
            .expect("larger resized MIT-SHM capture");
        assert_eq!(larger.dimensions(), (128, 96));
        let grown_shmid = region
            .shm
            .lock()
            .unwrap()
            .buffer
            .as_ref()
            .map(X11ShmBuffer::shmid);
        if first_shmid.is_some() {
            assert_ne!(first_shmid, grown_shmid);
        }
    }
}
