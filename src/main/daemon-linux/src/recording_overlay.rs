use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use gtk::gdk;
use gtk::prelude::*;
use poratake_daemon_common::contract::{
    RECORDING_OVERLAY_MODULE, RecordingOverlayMethod, RecordingOverlayShowWindowRequest,
};
use poratake_daemon_common::geometry::CaptureRect;
use poratake_daemon_common::protocol::{Request, Response, params, send_response};
use poratake_daemon_common::router::{Module, Reply, method_not_found};
use serde_json::json;

use crate::Backend;
use crate::gtk_runtime::GtkRuntime;

const BORDER_THICKNESS: i32 = 2;
const BORDER_GAP: i32 = 1;
const WINDOW_TRACK_INTERVAL: Duration = Duration::from_millis(33);
const DEFAULT_ACCENT: (f64, f64, f64) = (0.533, 0.573, 0.937);

struct ActiveOverlay {
    window: gtk::Window,
    tracker: Rc<RefCell<Option<glib::SourceId>>>,
}

impl ActiveOverlay {
    fn destroy(self) {
        remove_tracker(&self.tracker);
        self.window.hide();
        self.window.close();
    }
}

fn remove_tracker(tracker: &Rc<RefCell<Option<glib::SourceId>>>) {
    if let Some(source) = tracker.borrow_mut().take() {
        source.remove();
    }
}

thread_local! {
    static ACTIVE_OVERLAY: RefCell<Option<ActiveOverlay>> = const { RefCell::new(None) };
}

pub struct RecordingOverlayModule {
    backend: Backend,
    runtime: GtkRuntime,
    #[cfg(feature = "wayland")]
    wayland: crate::wayland_overlay::WaylandOverlay,
}

impl RecordingOverlayModule {
    pub fn new(backend: Backend, runtime: GtkRuntime) -> Self {
        Self {
            backend,
            runtime,
            #[cfg(feature = "wayland")]
            wayland: crate::wayland_overlay::WaylandOverlay::default(),
        }
    }

    fn clear_overlay(&mut self) {
        match self.backend {
            Backend::X11 => {
                let _ = self.runtime.dispatch(clear_active_overlay);
            }
            Backend::Wayland => {
                #[cfg(feature = "wayland")]
                self.wayland.hide();
            }
            Backend::Headless => {}
        }
    }
}

impl Drop for RecordingOverlayModule {
    fn drop(&mut self) {
        self.clear_overlay();
    }
}

impl Module for RecordingOverlayModule {
    fn name(&self) -> &'static str {
        RECORDING_OVERLAY_MODULE
    }

    fn handle(&mut self, request: &Request) -> Reply {
        match RecordingOverlayMethod::parse(&request.method) {
            Some(RecordingOverlayMethod::Show) => {
                let rect: CaptureRect = match params(request) {
                    Ok(rect) => rect,
                    Err(_) => {
                        return Reply::Now(Err((
                            "INVALID_PARAMS".into(),
                            "show requires x, y, width, height".into(),
                        )));
                    }
                };
                if !rect.has_positive_size() {
                    return Reply::Now(Err((
                        "INVALID_PARAMS".into(),
                        "show requires positive width and height".into(),
                    )));
                }
                let color = DEFAULT_ACCENT;
                let frame = highlight_frame(rect, BORDER_THICKNESS + BORDER_GAP);
                match self.backend {
                    Backend::X11 => {
                        let id = request.id.clone();
                        let result = self.runtime.dispatch(move || {
                            let visible = show_frame(frame, color, None).is_ok();
                            send_response(Response::success(
                                &id,
                                Some(json!({ "visible": visible })),
                            ));
                        });
                        match result {
                            Ok(()) => Reply::Deferred,
                            Err(_) => Reply::Now(Ok(Some(json!({ "visible": false })))),
                        }
                    }
                    Backend::Wayland => {
                        #[cfg(feature = "wayland")]
                        let visible = self.wayland.show(frame, color);
                        #[cfg(not(feature = "wayland"))]
                        let visible = false;
                        Reply::Now(Ok(Some(json!({ "visible": visible }))))
                    }
                    Backend::Headless => Reply::Now(Ok(Some(json!({ "visible": false })))),
                }
            }
            Some(RecordingOverlayMethod::ShowWindow) => {
                let parsed = match params::<RecordingOverlayShowWindowRequest>(request) {
                    Ok(parsed) if parsed.window_id > 0 => parsed,
                    _ => {
                        return Reply::Now(Err((
                            "INVALID_PARAMS".into(),
                            "showWindow requires positive windowId".into(),
                        )));
                    }
                };
                let color = parse_hex_color(parsed.color.as_deref()).unwrap_or(DEFAULT_ACCENT);
                match self.backend {
                    Backend::X11 => {
                        let Ok(window_id) = u32::try_from(parsed.window_id) else {
                            return Reply::Now(Err((
                                "INVALID_PARAMS".into(),
                                "showWindow requires valid X11 windowId".into(),
                            )));
                        };
                        let id = request.id.clone();
                        let result = self.runtime.dispatch(move || {
                            let Some(bounds) = crate::capture::x11_window_bounds_opt(window_id)
                            else {
                                clear_active_overlay();
                                send_response(Response::success(
                                    &id,
                                    Some(json!({ "visible": false })),
                                ));
                                return;
                            };
                            let frame = highlight_frame(bounds, BORDER_THICKNESS + BORDER_GAP);
                            let visible = show_frame(frame, color, Some(window_id)).is_ok();
                            send_response(Response::success(
                                &id,
                                Some(json!({ "visible": visible })),
                            ));
                        });
                        match result {
                            Ok(()) => Reply::Deferred,
                            Err(_) => Reply::Now(Ok(Some(json!({ "visible": false })))),
                        }
                    }
                    Backend::Wayland => {
                        #[cfg(feature = "wayland")]
                        let visible = self.wayland.show_window(parsed.window_id, color);
                        #[cfg(not(feature = "wayland"))]
                        let visible = false;
                        Reply::Now(Ok(Some(json!({ "visible": visible }))))
                    }
                    Backend::Headless => Reply::Now(Ok(Some(json!({ "visible": false })))),
                }
            }
            Some(RecordingOverlayMethod::Hide) => {
                match self.backend {
                    Backend::X11 => {
                        let (done_tx, done_rx) = sync_channel(1);
                        if self
                            .runtime
                            .dispatch(move || {
                                clear_active_overlay();
                                let _ = done_tx.send(());
                            })
                            .is_ok()
                        {
                            let _ = done_rx.recv_timeout(Duration::from_secs(1));
                        }
                    }
                    Backend::Wayland => {
                        #[cfg(feature = "wayland")]
                        self.wayland.hide();
                    }
                    Backend::Headless => {}
                }
                Reply::Now(Ok(Some(json!({ "visible": false }))))
            }
            None => method_not_found(&request.method),
        }
    }
}

fn highlight_frame(bounds: CaptureRect, outset: i32) -> CaptureRect {
    CaptureRect {
        x: bounds.x.saturating_sub(outset),
        y: bounds.y.saturating_sub(outset),
        width: bounds.width.saturating_add(outset.saturating_mul(2)),
        height: bounds.height.saturating_add(outset.saturating_mul(2)),
    }
}

fn parse_hex_color(value: Option<&str>) -> Option<(f64, f64, f64)> {
    let trimmed = value?.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some((
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    ))
}

fn clear_active_overlay() {
    ACTIVE_OVERLAY.with(|slot| {
        if let Some(overlay) = slot.borrow_mut().take() {
            overlay.destroy();
        }
    });
}

fn show_frame(
    frame: CaptureRect,
    color: (f64, f64, f64),
    track_window_id: Option<u32>,
) -> Result<(), ()> {
    clear_active_overlay();

    let window = gtk::Window::new(gtk::WindowType::Popup);
    window.set_decorated(false);
    window.set_resizable(false);
    window.set_accept_focus(false);
    window.set_focus_on_map(false);
    window.set_keep_above(true);
    window.set_skip_pager_hint(true);
    window.set_skip_taskbar_hint(true);
    window.set_app_paintable(true);
    window.set_type_hint(gdk::WindowTypeHint::Dock);

    if let Some(screen) = WidgetExt::screen(&window)
        && let Some(visual) = screen.rgba_visual()
    {
        window.set_visual(Some(&visual));
    }

    let area = Rc::new(RefCell::new(frame));
    let draw_area = area.clone();
    window.connect_draw(move |_, cr| {
        let current = *draw_area.borrow();
        let width = f64::from(current.width.max(1));
        let height = f64::from(current.height.max(1));
        cr.set_operator(gtk::cairo::Operator::Source);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
        let _ = cr.paint();

        let stroke = f64::from(BORDER_THICKNESS);
        let inset = stroke / 2.0;
        cr.set_operator(gtk::cairo::Operator::Over);
        cr.set_source_rgba(color.0, color.1, color.2, 1.0);
        cr.set_line_width(stroke);
        cr.rectangle(
            inset,
            inset,
            (width - stroke).max(1.0),
            (height - stroke).max(1.0),
        );
        let _ = cr.stroke();
        glib::Propagation::Stop
    });

    window.connect_realize(|widget| {
        let empty = gtk::cairo::Region::create();
        widget.input_shape_combine_region(Some(&empty));
        if let Some(gdk_window) = widget.window() {
            gdk_window.input_shape_combine_region(&empty, 0, 0);
        }
    });

    window.set_default_size(frame.width.max(1), frame.height.max(1));
    window.resize(frame.width.max(1), frame.height.max(1));
    window.move_(frame.x, frame.y);
    window.show_all();

    let empty = gtk::cairo::Region::create();
    window.input_shape_combine_region(Some(&empty));
    if let Some(gdk_window) = window.window() {
        gdk_window.input_shape_combine_region(&empty, 0, 0);
    }

    let tracker = Rc::new(RefCell::new(None));
    if let Some(window_id) = track_window_id {
        let tracked_window = window.clone();
        let last_area = area;
        let tracker_cell = tracker.clone();
        let source_id = glib::timeout_add_local(WINDOW_TRACK_INTERVAL, move || {
            let Some(bounds) = crate::capture::x11_window_bounds_opt(window_id) else {
                tracked_window.hide();
                let _ = tracker_cell.borrow_mut().take();
                return glib::ControlFlow::Break;
            };
            let next = highlight_frame(bounds, BORDER_THICKNESS + BORDER_GAP);
            let mut current = last_area.borrow_mut();
            if *current != next {
                *current = next;
                tracked_window.move_(next.x, next.y);
                tracked_window.resize(next.width.max(1), next.height.max(1));
                tracked_window.queue_draw();
            }
            glib::ControlFlow::Continue
        });
        *tracker.borrow_mut() = Some(source_id);
    }

    ACTIVE_OVERLAY.with(|slot| {
        *slot.borrow_mut() = Some(ActiveOverlay { window, tracker });
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(method: RecordingOverlayMethod, params: serde_json::Value) -> Request {
        let map = serde_json::from_value(params).unwrap();
        Request {
            id: "overlay".into(),
            module: RECORDING_OVERLAY_MODULE.into(),
            method: method.id().into(),
            params: Some(map),
        }
    }

    #[test]
    fn parses_hex_accent_colors_with_fallback() {
        let parsed = parse_hex_color(Some("#8892ef")).expect("accent");
        assert!((parsed.0 - 136.0 / 255.0).abs() < 1e-6);
        assert!((parsed.1 - 146.0 / 255.0).abs() < 1e-6);
        assert!((parsed.2 - 239.0 / 255.0).abs() < 1e-6);
        assert!(parse_hex_color(Some("5F6CD9")).is_some());
        assert_eq!(parse_hex_color(Some("#fff")), None);
        assert_eq!(parse_hex_color(Some("#zzzzzz")), None);
        assert_eq!(parse_hex_color(None), None);
    }

    #[test]
    fn highlight_frame_expands_around_recorded_bounds() {
        let rect = CaptureRect {
            x: 100,
            y: 200,
            width: 800,
            height: 600,
        };
        assert_eq!(
            highlight_frame(rect, 3),
            CaptureRect {
                x: 97,
                y: 197,
                width: 806,
                height: 606,
            }
        );
    }

    #[test]
    fn validates_show_and_show_window_parameters_and_serves_headless() {
        let mut module =
            RecordingOverlayModule::new(Backend::Headless, GtkRuntime::new(Backend::Headless));
        let invalid_show = module.handle(&request(
            RecordingOverlayMethod::Show,
            json!({ "x": 0, "y": 0, "width": 0, "height": 100 }),
        ));
        assert!(matches!(invalid_show, Reply::Now(Err((code, _))) if code == "INVALID_PARAMS"));

        let invalid_window = module.handle(&request(
            RecordingOverlayMethod::ShowWindow,
            json!({ "windowId": 0 }),
        ));
        assert!(matches!(invalid_window, Reply::Now(Err((code, _))) if code == "INVALID_PARAMS"));

        let show_ok = module.handle(&request(
            RecordingOverlayMethod::Show,
            json!({ "x": 10, "y": 20, "width": 300, "height": 200 }),
        ));
        assert!(matches!(
            show_ok,
            Reply::Now(Ok(Some(value))) if value == json!({ "visible": false })
        ));

        let hide_ok = module.handle(&request(RecordingOverlayMethod::Hide, json!({})));
        assert!(matches!(
            hide_ok,
            Reply::Now(Ok(Some(value))) if value == json!({ "visible": false })
        ));
    }

    #[test]
    fn tracker_cleanup_handles_broken_and_active_sources_safely() {
        let context = glib::MainContext::default();
        let _guard = context.acquire().expect("default main context");
        let tracker: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let tracker_cell = tracker.clone();
        let idle_id = glib::idle_add_local(move || {
            let _ = tracker_cell.borrow_mut().take();
            glib::ControlFlow::Break
        });
        *tracker.borrow_mut() = Some(idle_id);

        while tracker.borrow().is_some() && context.iteration(false) {}
        assert!(tracker.borrow().is_none());
        remove_tracker(&tracker);

        let active_id =
            glib::timeout_add_local(Duration::from_secs(60), || glib::ControlFlow::Continue);
        *tracker.borrow_mut() = Some(active_id);
        remove_tracker(&tracker);
        assert!(tracker.borrow().is_none());
        remove_tracker(&tracker);
    }
}
