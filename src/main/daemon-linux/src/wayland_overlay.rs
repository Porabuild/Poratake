use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::thread::JoinHandle;
use std::time::Duration;

use poratake_daemon_common::geometry::CaptureRect;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

use crate::screencast::WaylandOutput;

const BORDER_THICKNESS: u32 = 2;
const BORDER_OUTSET: i32 = 3;
const POLL_INTERVAL_MS: i32 = 33;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OutputPlacement {
    pub output_index: usize,
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

pub(crate) fn output_local_placement(
    frame: CaptureRect,
    outputs: &[WaylandOutput],
) -> Option<OutputPlacement> {
    if !frame.has_positive_size() || outputs.is_empty() {
        return None;
    }
    let center_x = frame.x + frame.width / 2;
    let center_y = frame.y + frame.height / 2;
    let chosen = outputs
        .iter()
        .enumerate()
        .find(|(_, output)| {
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
                .enumerate()
                .filter_map(|(index, output)| {
                    let ox1 = output.position.x;
                    let oy1 = output.position.y;
                    let ox2 = ox1 + output.logical_size.0 as i32;
                    let oy2 = oy1 + output.logical_size.1 as i32;
                    let ix = (frame.x + frame.width).min(ox2) - frame.x.max(ox1);
                    let iy = (frame.y + frame.height).min(oy2) - frame.y.max(oy1);
                    (ix > 0 && iy > 0).then_some((i64::from(ix) * i64::from(iy), (index, output)))
                })
                .max_by_key(|(area, _)| *area)
                .map(|(_, pair)| pair)
        })?;

    let (output_index, output) = chosen;
    let out_w = output.logical_size.0 as i32;
    let out_h = output.logical_size.1 as i32;
    let rel_left = (frame.x - output.position.x).clamp(0, out_w.saturating_sub(1));
    let rel_top = (frame.y - output.position.y).clamp(0, out_h.saturating_sub(1));
    let rel_right = (frame.x + frame.width - output.position.x).clamp(rel_left + 1, out_w);
    let rel_bottom = (frame.y + frame.height - output.position.y).clamp(rel_top + 1, out_h);
    Some(OutputPlacement {
        output_index,
        left: rel_left,
        top: rel_top,
        width: (rel_right - rel_left) as u32,
        height: (rel_bottom - rel_top) as u32,
    })
}

pub(crate) fn render_border_argb8888(
    width: u32,
    height: u32,
    thickness: u32,
    rgb: (u8, u8, u8),
) -> Vec<u8> {
    let pixel_count = (width as usize).saturating_mul(height as usize);
    let mut bytes = vec![0u8; pixel_count.saturating_mul(4)];
    if width == 0 || height == 0 || thickness == 0 {
        return bytes;
    }
    for y in 0..height {
        for x in 0..width {
            let on_edge = x < thickness
                || y < thickness
                || x >= width.saturating_sub(thickness)
                || y >= height.saturating_sub(thickness);
            if !on_edge {
                continue;
            }
            let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
            bytes[idx] = rgb.2;
            bytes[idx + 1] = rgb.1;
            bytes[idx + 2] = rgb.0;
            bytes[idx + 3] = 255;
        }
    }
    bytes
}

fn color_to_rgb(color: (f64, f64, f64)) -> (u8, u8, u8) {
    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    (byte(color.0), byte(color.1), byte(color.2))
}

fn highlight_frame(bounds: CaptureRect) -> CaptureRect {
    CaptureRect {
        x: bounds.x.saturating_sub(BORDER_OUTSET),
        y: bounds.y.saturating_sub(BORDER_OUTSET),
        width: bounds.width.saturating_add(BORDER_OUTSET * 2),
        height: bounds.height.saturating_add(BORDER_OUTSET * 2),
    }
}

#[derive(Default)]
struct OutputSlot {
    position: Option<(i32, i32)>,
    logical_size: Option<(i32, i32)>,
    physical_size: Option<(u32, u32)>,
    name: Option<String>,
}

#[derive(Default)]
struct OverlayState {
    slots: Vec<OutputSlot>,
    configured: bool,
    closed: bool,
}

impl Dispatch<WlRegistry, GlobalListContents> for OverlayState {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlOutput, usize> for OverlayState {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        &index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(slot) = state.slots.get_mut(index) else {
            return;
        };
        if let wl_output::Event::Mode {
            flags,
            width,
            height,
            ..
        } = event
        {
            let is_current = matches!(
                flags,
                wayland_client::WEnum::Value(mode_flags)
                    if mode_flags.contains(wl_output::Mode::Current)
            );
            if (is_current || slot.physical_size.is_none()) && width > 0 && height > 0 {
                slot.physical_size = Some((width as u32, height as u32));
            }
        }
    }
}

impl Dispatch<ZxdgOutputV1, usize> for OverlayState {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        &index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(slot) = state.slots.get_mut(index) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                slot.position = Some((x, y));
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                slot.logical_size = Some((width, height));
            }
            zxdg_output_v1::Event::Name { name } => {
                slot.name = Some(name);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for OverlayState {
    fn event(
        state: &mut Self,
        surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, .. } => {
                surface.ack_configure(serial);
                state.configured = true;
            }
            zwlr_layer_surface_v1::Event::Closed => {
                state.closed = true;
            }
            _ => {}
        }
    }
}

delegate_noop!(OverlayState: ignore WlCompositor);
delegate_noop!(OverlayState: ignore WlRegion);
delegate_noop!(OverlayState: ignore WlShm);
delegate_noop!(OverlayState: ignore WlShmPool);
delegate_noop!(OverlayState: ignore WlBuffer);
delegate_noop!(OverlayState: ignore WlSurface);
delegate_noop!(OverlayState: ignore ZxdgOutputManagerV1);
delegate_noop!(OverlayState: ignore ZwlrLayerShellV1);

struct ShmBuffer {
    _file: File,
    pool: WlShmPool,
    buffer: WlBuffer,
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
    }
}

fn create_border_buffer(
    shm: &WlShm,
    qh: &QueueHandle<OverlayState>,
    width: u32,
    height: u32,
    rgb: (u8, u8, u8),
) -> Option<ShmBuffer> {
    let pixels = render_border_argb8888(width, height, BORDER_THICKNESS, rgb);
    let byte_len = pixels.len();
    if byte_len == 0 {
        return None;
    }
    let raw_fd = unsafe { libc::memfd_create(c"poratake-overlay".as_ptr(), libc::MFD_CLOEXEC) };
    if raw_fd < 0 {
        return None;
    }
    let owned_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let mut file = File::from(owned_fd);
    if file.write_all(&pixels).is_err() {
        return None;
    }
    let stride = (width.saturating_mul(4)) as i32;
    let pool = shm.create_pool(file.as_fd(), byte_len as i32, qh, ());
    let buffer = pool.create_buffer(
        0,
        width as i32,
        height as i32,
        stride,
        Format::Argb8888,
        qh,
        (),
    );
    Some(ShmBuffer {
        _file: file,
        pool,
        buffer,
    })
}

struct ActiveWorker {
    stop: Arc<AtomicBool>,
    join: JoinHandle<()>,
}

#[derive(Default)]
pub struct WaylandOverlay {
    active: Option<ActiveWorker>,
}

impl Drop for WaylandOverlay {
    fn drop(&mut self) {
        self.hide();
    }
}

impl WaylandOverlay {
    pub fn show(&mut self, frame: CaptureRect, color: (f64, f64, f64)) -> bool {
        self.spawn_worker(frame, color_to_rgb(color), None)
    }

    pub fn show_window(&mut self, window_id: i64, color: (f64, f64, f64)) -> bool {
        let Some(bounds) = crate::wayland_windows::window_bounds(window_id) else {
            self.hide();
            return false;
        };
        self.spawn_worker(
            highlight_frame(bounds),
            color_to_rgb(color),
            Some(window_id),
        )
    }

    pub fn hide(&mut self) {
        if let Some(worker) = self.active.take() {
            worker.stop.store(true, Ordering::Release);
            let _ = worker.join.join();
        }
    }

    fn spawn_worker(
        &mut self,
        initial_frame: CaptureRect,
        rgb: (u8, u8, u8),
        track_window_id: Option<i64>,
    ) -> bool {
        self.hide();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let (ready_tx, ready_rx) = sync_channel(1);
        let Ok(join) = std::thread::Builder::new()
            .name("wayland-overlay".into())
            .spawn(move || {
                run_overlay_loop(initial_frame, rgb, track_window_id, worker_stop, ready_tx);
            })
        else {
            return false;
        };
        let visible = ready_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or(false);
        if visible {
            self.active = Some(ActiveWorker { stop, join });
            return true;
        }
        stop.store(true, Ordering::Release);
        let _ = join.join();
        false
    }
}

fn run_overlay_loop(
    initial_frame: CaptureRect,
    rgb: (u8, u8, u8),
    track_window_id: Option<i64>,
    stop: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::SyncSender<bool>,
) {
    let Ok(connection) = Connection::connect_to_env() else {
        let _ = ready_tx.send(false);
        return;
    };
    let Ok((globals, mut queue)) = registry_queue_init::<OverlayState>(&connection) else {
        let _ = ready_tx.send(false);
        return;
    };
    let qh = queue.handle();
    let Ok(compositor) = globals.bind::<WlCompositor, _, _>(&qh, 1..=6, ()) else {
        let _ = ready_tx.send(false);
        return;
    };
    let Ok(shm) = globals.bind::<WlShm, _, _>(&qh, 1..=1, ()) else {
        let _ = ready_tx.send(false);
        return;
    };
    let Ok(layer_shell) = globals.bind::<ZwlrLayerShellV1, _, _>(&qh, 1..=4, ()) else {
        let _ = ready_tx.send(false);
        return;
    };
    let Ok(output_manager) = globals.bind::<ZxdgOutputManagerV1, _, _>(&qh, 1..=3, ()) else {
        let _ = ready_tx.send(false);
        return;
    };

    let output_globals: Vec<(u32, u32)> = globals.contents().with_list(|list| {
        list.iter()
            .filter(|global| global.interface == WlOutput::interface().name)
            .map(|global| {
                (
                    global.name,
                    global.version.min(WlOutput::interface().version),
                )
            })
            .collect()
    });
    if output_globals.is_empty() {
        let _ = ready_tx.send(false);
        return;
    }

    let mut state = OverlayState {
        slots: (0..output_globals.len())
            .map(|_| OutputSlot::default())
            .collect(),
        configured: false,
        closed: false,
    };
    let mut bound_outputs = Vec::with_capacity(output_globals.len());
    for (index, (name, version)) in output_globals.into_iter().enumerate() {
        let wl_out = globals
            .registry()
            .bind::<WlOutput, usize, _>(name, version, &qh, index);
        let xdg_out = output_manager.get_xdg_output(&wl_out, &qh, index);
        bound_outputs.push((wl_out, xdg_out));
    }

    if queue.roundtrip(&mut state).is_err() || queue.roundtrip(&mut state).is_err() {
        let _ = ready_tx.send(false);
        return;
    }

    let outputs: Vec<WaylandOutput> = state
        .slots
        .iter()
        .enumerate()
        .filter_map(|(index, slot)| {
            let (width, height) = slot.logical_size?;
            let width = u32::try_from(width).ok().filter(|w| *w > 0)?;
            let height = u32::try_from(height).ok().filter(|h| *h > 0)?;
            let (x, y) = slot.position.unwrap_or_default();
            Some(WaylandOutput {
                name: slot
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("output-{index}")),
                position: poratake_daemon_common::geometry::DisplayOrigin { x, y },
                logical_size: (width, height),
                physical_size: slot.physical_size,
            })
        })
        .collect();
    let Some(mut placement) = output_local_placement(initial_frame, &outputs) else {
        let _ = ready_tx.send(false);
        return;
    };
    let Some((target_output, _)) = bound_outputs.get(placement.output_index) else {
        let _ = ready_tx.send(false);
        return;
    };

    let surface = compositor.create_surface(&qh, ());
    let empty_region = compositor.create_region(&qh, ());
    surface.set_input_region(Some(&empty_region));
    empty_region.destroy();

    let layer_surface = layer_shell.get_layer_surface(
        &surface,
        Some(target_output),
        Layer::Overlay,
        "poratake-recording-overlay".into(),
        &qh,
        (),
    );
    layer_surface.set_anchor(Anchor::Top | Anchor::Left);
    layer_surface.set_size(placement.width, placement.height);
    layer_surface.set_margin(placement.top, 0, 0, placement.left);
    layer_surface.set_exclusive_zone(-1);
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
    surface.commit();

    if queue.roundtrip(&mut state).is_err() || state.closed || !state.configured {
        layer_surface.destroy();
        surface.destroy();
        let _ = connection.flush();
        let _ = ready_tx.send(false);
        return;
    }

    let Some(mut shm_buffer) =
        create_border_buffer(&shm, &qh, placement.width, placement.height, rgb)
    else {
        layer_surface.destroy();
        surface.destroy();
        let _ = connection.flush();
        let _ = ready_tx.send(false);
        return;
    };

    surface.attach(Some(&shm_buffer.buffer), 0, 0);
    surface.damage(0, 0, placement.width as i32, placement.height as i32);
    surface.commit();
    let _ = connection.flush();
    let _ = ready_tx.send(true);

    while !stop.load(Ordering::Acquire) && !state.closed {
        if let Some(guard) = queue.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: connection.as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            unsafe {
                libc::poll(&mut pfd, 1, POLL_INTERVAL_MS);
            }
            if pfd.revents & libc::POLLIN != 0 {
                let _ = guard.read();
            } else {
                drop(guard);
            }
        }
        let _ = queue.dispatch_pending(&mut state);

        if let Some(window_id) = track_window_id {
            let Some(bounds) = crate::wayland_windows::window_bounds(window_id) else {
                break;
            };
            let Some(next) = output_local_placement(highlight_frame(bounds), &outputs) else {
                break;
            };
            if next != placement && next.output_index == placement.output_index {
                let size_changed = next.width != placement.width || next.height != placement.height;
                placement = next;
                layer_surface.set_margin(placement.top, 0, 0, placement.left);
                if size_changed {
                    layer_surface.set_size(placement.width, placement.height);
                    if let Some(buffer) =
                        create_border_buffer(&shm, &qh, placement.width, placement.height, rgb)
                    {
                        shm_buffer = buffer;
                        surface.attach(Some(&shm_buffer.buffer), 0, 0);
                        surface.damage(0, 0, placement.width as i32, placement.height as i32);
                    }
                }
                surface.commit();
                let _ = connection.flush();
            }
        }
    }

    drop(shm_buffer);
    layer_surface.destroy();
    surface.destroy();
    let _ = connection.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use poratake_daemon_common::geometry::DisplayOrigin;

    #[test]
    fn maps_global_frame_to_output_local_placement_and_clamps() {
        let outputs = vec![
            WaylandOutput {
                name: "DP-1".into(),
                position: DisplayOrigin { x: 0, y: 0 },
                logical_size: (1920, 1080),
                physical_size: Some((1920, 1080)),
            },
            WaylandOutput {
                name: "DP-2".into(),
                position: DisplayOrigin { x: 1920, y: 120 },
                logical_size: (1280, 720),
                physical_size: Some((2560, 1440)),
            },
        ];

        let primary = output_local_placement(
            CaptureRect {
                x: -4,
                y: 20,
                width: 400,
                height: 300,
            },
            &outputs,
        )
        .expect("primary placement");
        assert_eq!(
            primary,
            OutputPlacement {
                output_index: 0,
                left: 0,
                top: 20,
                width: 396,
                height: 300,
            }
        );

        let secondary = output_local_placement(
            CaptureRect {
                x: 2020,
                y: 220,
                width: 500,
                height: 400,
            },
            &outputs,
        )
        .expect("secondary placement");
        assert_eq!(
            secondary,
            OutputPlacement {
                output_index: 1,
                left: 100,
                top: 100,
                width: 500,
                height: 400,
            }
        );

        assert_eq!(
            output_local_placement(
                CaptureRect {
                    x: 5000,
                    y: 5000,
                    width: 100,
                    height: 100,
                },
                &outputs
            ),
            None
        );
    }

    #[test]
    fn renders_transparent_interior_with_opaque_argb_border() {
        let bytes = render_border_argb8888(6, 6, 1, (0x88, 0x92, 0xef));
        assert_eq!(bytes.len(), 6 * 6 * 4);
        assert_eq!(&bytes[0..4], &[0xef, 0x92, 0x88, 0xff]);
        let center_idx = (3 * 6 + 3) * 4;
        assert_eq!(&bytes[center_idx..center_idx + 4], &[0, 0, 0, 0]);
        let corner_idx = (5 * 6 + 5) * 4;
        assert_eq!(
            &bytes[corner_idx..corner_idx + 4],
            &[0xef, 0x92, 0x88, 0xff]
        );
    }
}
