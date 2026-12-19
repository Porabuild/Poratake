use std::cell::RefCell;
use std::f64::consts::TAU;
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gtk::gdk;
use gtk::prelude::*;
use poratake_daemon_common::contract::{
    CAMERA_PREVIEW_MODULE, CameraPreviewMethod, CameraPreviewRequest, CameraPreviewUpdateRequest,
    ContentProtectionRequest, UpdateField,
};
use poratake_daemon_common::protocol::{Request, params, send_event};
use poratake_daemon_common::router::{Module, Reply, method_not_found};
use serde_json::json;

use crate::Backend;
use crate::camera_source::{
    CameraFrame, CameraHub, CameraStreamSpec, parse_resolution, resolve_camera_device,
};
use crate::gtk_runtime::GtkRuntime;

const PREVIEW_SIZE: i32 = 230;
const PREVIEW_FRAME_RATE: u32 = 30;
const BORDER_WIDTH: f64 = 2.0;

#[derive(Clone, Debug, PartialEq, Eq)]
struct CameraPreviewConfig {
    device_id: Option<String>,
    device_name: Option<String>,
    resolution: Option<String>,
    flipped: bool,
    x: Option<i32>,
    y: Option<i32>,
    content_protected: bool,
}

impl Default for CameraPreviewConfig {
    fn default() -> Self {
        Self {
            device_id: None,
            device_name: None,
            resolution: Some("720p".into()),
            flipped: false,
            x: None,
            y: None,
            content_protected: false,
        }
    }
}

impl CameraPreviewConfig {
    fn apply_show(&mut self, request: CameraPreviewRequest) {
        self.device_id = request.device_id;
        self.device_name = request.device_name;
        if request.resolution.is_some() {
            self.resolution = request.resolution;
        }
        if let Some(flipped) = request.flipped {
            self.flipped = flipped;
        }
        if request.x.is_some() {
            self.x = request.x;
        }
        if request.y.is_some() {
            self.y = request.y;
        }
    }

    fn apply_update(&mut self, request: CameraPreviewUpdateRequest) -> bool {
        let mut restart_stream = false;
        if let UpdateField::Value(device_id) = request.device_id
            && self.device_id != device_id
        {
            self.device_id = device_id;
            restart_stream = true;
        }
        if let UpdateField::Value(device_name) = request.device_name
            && self.device_name != device_name
        {
            self.device_name = device_name;
            restart_stream = true;
        }
        if let Some(resolution) = request.resolution
            && self.resolution.as_deref() != Some(resolution.as_str())
        {
            self.resolution = Some(resolution);
            restart_stream = true;
        }
        if let Some(flipped) = request.flipped {
            self.flipped = flipped;
        }
        if request.x.is_some() {
            self.x = request.x;
        }
        if request.y.is_some() {
            self.y = request.y;
        }
        restart_stream
    }
}

struct SharedPreviewState {
    frame: Mutex<Option<Arc<CameraFrame>>>,
    flipped: Mutex<bool>,
    position: Mutex<Option<(i32, i32)>>,
}

struct ActivePreviewWindow {
    window: gtk::Window,
}

impl ActivePreviewWindow {
    fn destroy(self) {
        self.window.hide();
        self.window.close();
    }
}

thread_local! {
    static ACTIVE_PREVIEW: RefCell<Option<ActivePreviewWindow>> = const { RefCell::new(None) };
}

pub struct CameraPreviewModule {
    backend: Backend,
    runtime: GtkRuntime,
    camera_hub: Arc<CameraHub>,
    config: CameraPreviewConfig,
    visible: bool,
    shared: Arc<SharedPreviewState>,
}

impl CameraPreviewModule {
    pub fn new(backend: Backend, runtime: GtkRuntime, camera_hub: Arc<CameraHub>) -> Self {
        Self {
            backend,
            runtime,
            camera_hub,
            config: CameraPreviewConfig::default(),
            visible: false,
            shared: Arc::new(SharedPreviewState {
                frame: Mutex::new(None),
                flipped: Mutex::new(false),
                position: Mutex::new(None),
            }),
        }
    }

    fn hide_internal(&mut self) {
        self.visible = false;
        self.camera_hub.detach_preview();
        *self.shared.frame.lock().unwrap() = None;
        if self.backend == Backend::Headless {
            return;
        }
        let (done_tx, done_rx) = sync_channel(1);
        if self
            .runtime
            .dispatch(move || {
                clear_active_window();
                let _ = done_tx.send(());
            })
            .is_ok()
        {
            let _ = done_rx.recv_timeout(Duration::from_secs(1));
        }
    }

    fn attach_stream(&self) -> Result<(), String> {
        let device = resolve_camera_device(
            self.config.device_id.as_deref(),
            self.config.device_name.as_deref(),
        )
        .ok_or_else(|| "no camera device was found".to_string())?;
        let (width, height) = parse_resolution(self.config.resolution.as_deref());
        let spec = CameraStreamSpec {
            device,
            width,
            height,
            frame_rate: PREVIEW_FRAME_RATE,
        };
        let shared = self.shared.clone();
        let runtime = self.runtime.clone();
        self.camera_hub.attach_preview(
            spec,
            Arc::new(move |frame| {
                *shared.frame.lock().unwrap() = Some(frame);
                let _ = runtime.dispatch(queue_active_draw);
            }),
        )
    }

    fn sync_window(&self) -> Result<(), String> {
        *self.shared.flipped.lock().unwrap() = self.config.flipped;
        let requested_pos = self.config.x.zip(self.config.y);
        if let Some(pos) = requested_pos {
            *self.shared.position.lock().unwrap() = Some(pos);
        }
        let shared = self.shared.clone();
        let (done_tx, done_rx) = sync_channel(1);
        self.runtime
            .dispatch(move || {
                let result = ensure_or_update_window(shared, requested_pos);
                let _ = done_tx.send(result);
            })
            .map_err(|error| error.to_string())?;
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| "camera preview window timed out".to_string())?
    }
}

impl Drop for CameraPreviewModule {
    fn drop(&mut self) {
        self.hide_internal();
    }
}

impl Module for CameraPreviewModule {
    fn name(&self) -> &'static str {
        CAMERA_PREVIEW_MODULE
    }

    fn handle(&mut self, request: &Request) -> Reply {
        match CameraPreviewMethod::parse(&request.method) {
            Some(CameraPreviewMethod::Show) => {
                let parsed: CameraPreviewRequest = match params(request) {
                    Ok(parsed) => parsed,
                    Err(error) => return Reply::Now(Err(error)),
                };
                if self.backend == Backend::Headless {
                    return Reply::Now(Err((
                        "UI_ERROR".into(),
                        "Camera preview requires a graphical Linux session".into(),
                    )));
                }
                self.config.apply_show(parsed);
                if let Err(message) = self.attach_stream() {
                    return Reply::Now(Err(("CAMERA_UNAVAILABLE".into(), message)));
                }
                if let Err(message) = self.sync_window() {
                    self.camera_hub.detach_preview();
                    return Reply::Now(Err(("UI_ERROR".into(), message)));
                }
                self.visible = true;
                Reply::Now(Ok(Some(json!({ "visible": true }))))
            }
            Some(CameraPreviewMethod::Update) => {
                let parsed: CameraPreviewUpdateRequest = match params(request) {
                    Ok(parsed) => parsed,
                    Err(error) => return Reply::Now(Err(error)),
                };
                let restart_stream = self.config.apply_update(parsed);
                if !self.visible {
                    return Reply::Now(Ok(Some(json!({ "visible": false }))));
                }
                if restart_stream && let Err(message) = self.attach_stream() {
                    self.hide_internal();
                    return Reply::Now(Err(("CAMERA_UNAVAILABLE".into(), message)));
                }
                if let Err(message) = self.sync_window() {
                    self.hide_internal();
                    return Reply::Now(Err(("UI_ERROR".into(), message)));
                }
                Reply::Now(Ok(Some(json!({ "visible": true }))))
            }
            Some(CameraPreviewMethod::Hide) => {
                self.hide_internal();
                Reply::Now(Ok(Some(json!({ "visible": false }))))
            }
            Some(CameraPreviewMethod::SetContentProtection) => {
                let parsed: ContentProtectionRequest = match params(request) {
                    Ok(parsed) => parsed,
                    Err(error) => return Reply::Now(Err(error)),
                };
                self.config.content_protected = parsed.enabled;
                Reply::Now(Ok(Some(json!({ "enabled": parsed.enabled }))))
            }
            None => method_not_found(&request.method),
        }
    }
}

fn clear_active_window() {
    ACTIVE_PREVIEW.with(|slot| {
        if let Some(preview) = slot.borrow_mut().take() {
            preview.destroy();
        }
    });
}

fn queue_active_draw() {
    ACTIVE_PREVIEW.with(|slot| {
        if let Some(preview) = slot.borrow().as_ref() {
            preview.window.queue_draw();
        }
    });
}

fn ensure_or_update_window(
    shared: Arc<SharedPreviewState>,
    position: Option<(i32, i32)>,
) -> Result<(), String> {
    let reused = ACTIVE_PREVIEW.with(|slot| {
        let guard = slot.borrow();
        let Some(preview) = guard.as_ref() else {
            return false;
        };
        if let Some((x, y)) = position {
            preview.window.move_(x, y);
        }
        preview.window.queue_draw();
        true
    });
    if reused {
        return Ok(());
    }

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title("Poratake Camera Preview");
    window.set_decorated(false);
    window.set_resizable(false);
    window.set_accept_focus(false);
    window.set_focus_on_map(false);
    window.set_keep_above(true);
    window.set_skip_taskbar_hint(true);
    window.set_skip_pager_hint(true);
    window.set_app_paintable(true);
    window.set_type_hint(gdk::WindowTypeHint::Utility);
    window.add_events(gdk::EventMask::BUTTON_PRESS_MASK);

    if let Some(screen) = WidgetExt::screen(&window)
        && let Some(visual) = screen.rgba_visual()
    {
        window.set_visual(Some(&visual));
    }

    let draw_shared = shared.clone();
    window.connect_draw(move |_, cr| {
        draw_preview(cr, &draw_shared);
        glib::Propagation::Stop
    });

    window.connect_button_press_event(|widget, event| {
        if event.button() == 1 {
            let (root_x, root_y) = event.root();
            widget.begin_move_drag(1, root_x as i32, root_y as i32, event.time());
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });

    let move_shared = shared;
    window.connect_configure_event(move |_, event| {
        let (x, y) = event.position();
        let mut last = move_shared.position.lock().unwrap();
        if *last != Some((x, y)) {
            *last = Some((x, y));
            drop(last);
            send_event(
                "camera-preview:position-changed",
                Some(json!({ "x": x, "y": y })),
            );
        }
        false
    });

    window.set_default_size(PREVIEW_SIZE, PREVIEW_SIZE);
    window.set_size_request(PREVIEW_SIZE, PREVIEW_SIZE);
    window.resize(PREVIEW_SIZE, PREVIEW_SIZE);
    if let Some((x, y)) = position {
        window.move_(x, y);
    }
    window.show_all();

    ACTIVE_PREVIEW.with(|slot| {
        *slot.borrow_mut() = Some(ActivePreviewWindow { window });
    });
    Ok(())
}

fn draw_preview(cr: &gtk::cairo::Context, shared: &SharedPreviewState) {
    let size = f64::from(PREVIEW_SIZE);
    let radius = size / 2.0;

    cr.set_operator(gtk::cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    let _ = cr.paint();

    cr.save().ok();
    cr.arc(radius, radius, radius - BORDER_WIDTH, 0.0, TAU);
    cr.clip();

    cr.set_operator(gtk::cairo::Operator::Over);
    let frame = shared.frame.lock().unwrap().clone();
    let flipped = *shared.flipped.lock().unwrap();
    match frame {
        Some(frame) if frame.width > 0 && frame.height > 0 => {
            if let Ok(surface) = gtk::cairo::ImageSurface::create_for_data(
                frame.bgra.clone(),
                gtk::cairo::Format::ARgb32,
                frame.width as i32,
                frame.height as i32,
                (frame.width * 4) as i32,
            ) {
                let src_w = f64::from(frame.width);
                let src_h = f64::from(frame.height);
                let scale = (size / src_w).max(size / src_h);
                let offset_x = (size - src_w * scale) / 2.0;
                let offset_y = (size - src_h * scale) / 2.0;
                if flipped {
                    cr.translate(size, 0.0);
                    cr.scale(-1.0, 1.0);
                }
                cr.translate(offset_x, offset_y);
                cr.scale(scale, scale);
                let _ = cr.set_source_surface(&surface, 0.0, 0.0);
                let _ = cr.paint();
            }
        }
        _ => {
            cr.set_source_rgba(0.09, 0.09, 0.11, 0.96);
            let _ = cr.paint();
        }
    }
    cr.restore().ok();

    cr.set_operator(gtk::cairo::Operator::Over);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.25);
    cr.set_line_width(BORDER_WIDTH);
    cr.arc(radius, radius, radius - BORDER_WIDTH, 0.0, TAU);
    let _ = cr.stroke();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(method: CameraPreviewMethod, params: serde_json::Value) -> Request {
        let map = serde_json::from_value(params).unwrap();
        Request {
            id: "cam".into(),
            module: CAMERA_PREVIEW_MODULE.into(),
            method: method.id().into(),
            params: Some(map),
        }
    }

    #[test]
    fn update_field_semantics_preserve_on_missing_and_clear_on_null() {
        let mut config = CameraPreviewConfig::default();
        config.apply_show(CameraPreviewRequest {
            device_id: Some("/dev/video0".into()),
            device_name: Some("Built-in".into()),
            resolution: Some("720p".into()),
            flipped: Some(true),
            x: Some(100),
            y: Some(200),
        });

        let restart = config.apply_update(CameraPreviewUpdateRequest {
            flipped: Some(false),
            x: Some(300),
            ..Default::default()
        });
        assert!(!restart);
        assert_eq!(config.device_id.as_deref(), Some("/dev/video0"));
        assert_eq!(config.device_name.as_deref(), Some("Built-in"));
        assert!(!config.flipped);
        assert_eq!(config.x, Some(300));
        assert_eq!(config.y, Some(200));

        let restart = config.apply_update(
            serde_json::from_value(json!({
                "deviceId": null,
                "resolution": "1080p"
            }))
            .unwrap(),
        );
        assert!(restart);
        assert_eq!(config.device_id, None);
        assert_eq!(config.device_name.as_deref(), Some("Built-in"));
        assert_eq!(config.resolution.as_deref(), Some("1080p"));
    }

    #[test]
    fn headless_module_validates_params_and_serves_lifecycle() {
        let mut module = CameraPreviewModule::new(
            Backend::Headless,
            GtkRuntime::new(Backend::Headless),
            Arc::new(CameraHub::new()),
        );

        let show = module.handle(&request(CameraPreviewMethod::Show, json!({})));
        assert!(matches!(show, Reply::Now(Err((code, _))) if code == "UI_ERROR"));

        let update = module.handle(&request(CameraPreviewMethod::Update, json!({ "x": 10 })));
        assert!(
            matches!(update, Reply::Now(Ok(Some(value))) if value == json!({ "visible": false }))
        );

        let hide = module.handle(&request(CameraPreviewMethod::Hide, json!({})));
        assert!(
            matches!(hide, Reply::Now(Ok(Some(value))) if value == json!({ "visible": false }))
        );

        let protect = module.handle(&request(
            CameraPreviewMethod::SetContentProtection,
            json!({ "enabled": true }),
        ));
        assert!(
            matches!(protect, Reply::Now(Ok(Some(value))) if value == json!({ "enabled": true }))
        );

        let invalid = module.handle(&request(
            CameraPreviewMethod::SetContentProtection,
            json!({}),
        ));
        assert!(matches!(invalid, Reply::Now(Err((code, _))) if code == "INVALID_PARAMS"));

        let unknown = module.handle(&Request {
            id: "u".into(),
            module: CAMERA_PREVIEW_MODULE.into(),
            method: "unknown".into(),
            params: None,
        });
        assert!(matches!(unknown, Reply::Now(Err((code, _))) if code == "METHOD_NOT_FOUND"));
    }
}
