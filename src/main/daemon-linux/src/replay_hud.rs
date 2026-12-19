use std::cell::RefCell;
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use gtk::gdk;
use gtk::prelude::*;
use poratake_daemon_common::contract::{
    InstantReplayHudRequest, normalize_replay_hud_corner, normalize_replay_hud_mode,
};
use poratake_daemon_common::geometry::CaptureRect;

use crate::Backend;
use crate::gtk_runtime::GtkRuntime;

pub(crate) const HUD_MARGIN: i32 = 16;
const SAVED_FLASH_DURATION: Duration = Duration::from_millis(2_500);
const DEFAULT_ACCENT_HEX: &str = "#8892ef";
const SAVED_LABEL: &str = "Saved";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HudConfig {
    pub(crate) armed_visible: bool,
    pub(crate) mode: &'static str,
    pub(crate) corner: &'static str,
    pub(crate) label: String,
    pub(crate) dark: bool,
    pub(crate) accent_color: String,
}

impl Default for HudConfig {
    fn default() -> Self {
        Self {
            armed_visible: false,
            mode: "pill-and-toast",
            corner: "top-right",
            label: format_replay_label(30),
            dark: true,
            accent_color: DEFAULT_ACCENT_HEX.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HudVisualState {
    pub(crate) config: HudConfig,
    pub(crate) saved_flash: bool,
    pub(crate) flash_label: Option<String>,
}

impl HudVisualState {
    fn display_text(&self) -> &str {
        if self.saved_flash {
            return self
                .flash_label
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(SAVED_LABEL);
        }
        if self.config.label.trim().is_empty() {
            return "Replay";
        }
        &self.config.label
    }

    fn is_visible(&self) -> bool {
        should_show_hud(
            self.config.armed_visible,
            self.config.mode,
            self.saved_flash,
        )
    }
}

pub(crate) fn format_replay_label(duration_seconds: u32) -> String {
    if duration_seconds < 60 {
        return format!("Replay {duration_seconds}s");
    }
    let minutes = duration_seconds / 60;
    let remainder = duration_seconds % 60;
    if remainder == 0 {
        return format!("Replay {minutes}m");
    }
    format!("Replay {minutes}m {remainder}s")
}

pub(crate) fn normalize_hex_color(value: Option<&str>) -> String {
    let Some(raw) = value.map(str::trim) else {
        return DEFAULT_ACCENT_HEX.to_string();
    };
    let hex = raw.strip_prefix('#').unwrap_or(raw);
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return DEFAULT_ACCENT_HEX.to_string();
    }
    format!("#{}", hex.to_ascii_lowercase())
}

#[cfg(any(feature = "wayland", test))]
pub(crate) fn parse_hex_rgb(value: &str) -> (u8, u8, u8) {
    let trimmed = value.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() != 6 {
        return (0x88, 0x92, 0xef);
    }
    let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0x88);
    let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0x92);
    let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0xef);
    (r, g, b)
}

pub(crate) fn should_show_hud(armed_visible: bool, mode: &str, saved_flash: bool) -> bool {
    match mode {
        "pill-and-toast" => armed_visible || saved_flash,
        "toast-only" => saved_flash,
        _ => false,
    }
}

pub(crate) fn corner_position(
    workarea: CaptureRect,
    pill_width: i32,
    pill_height: i32,
    corner: &str,
    margin: i32,
) -> (i32, i32) {
    let left = workarea.x.saturating_add(margin);
    let top = workarea.y.saturating_add(margin);
    let right = workarea
        .x
        .saturating_add(workarea.width)
        .saturating_sub(pill_width)
        .saturating_sub(margin)
        .max(left);
    let bottom = workarea
        .y
        .saturating_add(workarea.height)
        .saturating_sub(pill_height)
        .saturating_sub(margin)
        .max(top);
    match corner {
        "top-left" => (left, top),
        "bottom-left" => (left, bottom),
        "bottom-right" => (right, bottom),
        _ => (right, top),
    }
}

pub(crate) struct ReplayHud {
    backend: Backend,
    runtime: GtkRuntime,
    config: HudConfig,
    display_rect: Option<CaptureRect>,
    #[cfg(feature = "wayland")]
    display_index: Option<usize>,
    #[cfg(feature = "wayland")]
    wayland: Option<wayland_hud::WaylandHudWorker>,
}

impl ReplayHud {
    pub(crate) fn new(backend: Backend, runtime: GtkRuntime) -> Self {
        Self {
            backend,
            runtime,
            config: HudConfig::default(),
            display_rect: None,
            #[cfg(feature = "wayland")]
            display_index: None,
            #[cfg(feature = "wayland")]
            wayland: None,
        }
    }

    pub(crate) fn config(&self) -> &HudConfig {
        &self.config
    }

    pub(crate) fn apply_start(
        &mut self,
        config: HudConfig,
        display_rect: Option<CaptureRect>,
        display_index: Option<usize>,
    ) -> bool {
        self.config = config;
        self.display_rect = display_rect;
        #[cfg(feature = "wayland")]
        {
            self.display_index = display_index;
        }
        #[cfg(not(feature = "wayland"))]
        let _ = display_index;
        self.sync_visual(false, None)
    }

    pub(crate) fn update_config(&mut self, config: HudConfig) -> bool {
        self.config = config;
        self.sync_visual(false, None)
    }

    pub(crate) fn flash_saved(&mut self, label: Option<String>) -> bool {
        self.sync_visual(true, label)
    }

    pub(crate) fn apply_request(&mut self, request: &InstantReplayHudRequest) -> bool {
        if let Some(mode) = request.hud_mode.as_deref() {
            self.config.mode = normalize_replay_hud_mode(mode);
        }
        if let Some(corner) = request.hud_corner.as_deref() {
            self.config.corner = normalize_replay_hud_corner(corner);
        }
        if let Some(dark) = request.dark {
            self.config.dark = dark;
        }
        if let Some(accent) = request.accent_color.as_deref() {
            self.config.accent_color = normalize_hex_color(Some(accent));
        }
        let saved_flash = request.saved_flash.unwrap_or(false);
        if !request.visible {
            self.config.armed_visible = false;
            self.hide();
            return false;
        }
        if saved_flash {
            return self.sync_visual(true, request.label.clone());
        }
        if let Some(label) = request.label.as_ref().filter(|v| !v.trim().is_empty()) {
            self.config.label = label.clone();
        }
        self.config.armed_visible = true;
        self.sync_visual(false, None)
    }

    pub(crate) fn hide(&mut self) {
        self.config.armed_visible = false;
        match self.backend {
            Backend::X11 => {
                let (done_tx, done_rx) = sync_channel(1);
                if self
                    .runtime
                    .dispatch(move || {
                        clear_gtk_hud();
                        let _ = done_tx.send(());
                    })
                    .is_ok()
                {
                    let _ = done_rx.recv_timeout(Duration::from_secs(1));
                }
            }
            Backend::Wayland =>
            {
                #[cfg(feature = "wayland")]
                if let Some(mut worker) = self.wayland.take() {
                    worker.stop();
                }
            }
            Backend::Headless => {}
        }
    }

    fn sync_visual(&mut self, saved_flash: bool, flash_label: Option<String>) -> bool {
        let state = HudVisualState {
            config: self.config.clone(),
            saved_flash,
            flash_label,
        };
        if !state.is_visible() {
            self.hide_surface_only();
            return false;
        }
        match self.backend {
            Backend::X11 => {
                let display_rect = self.display_rect;
                let (done_tx, done_rx) = sync_channel(1);
                if self
                    .runtime
                    .dispatch(move || {
                        let visible = show_gtk_hud(state, display_rect);
                        let _ = done_tx.send(visible);
                    })
                    .is_err()
                {
                    return false;
                }
                done_rx
                    .recv_timeout(Duration::from_secs(1))
                    .unwrap_or(false)
            }
            Backend::Wayland => {
                #[cfg(feature = "wayland")]
                {
                    if let Some(worker) = self.wayland.as_mut() {
                        if worker.update(state.clone()) {
                            return true;
                        }
                        worker.stop();
                        self.wayland = None;
                    }
                    let Some(worker) =
                        wayland_hud::WaylandHudWorker::start(state, self.display_index)
                    else {
                        return false;
                    };
                    self.wayland = Some(worker);
                    true
                }
                #[cfg(not(feature = "wayland"))]
                {
                    false
                }
            }
            Backend::Headless => false,
        }
    }

    fn hide_surface_only(&mut self) {
        match self.backend {
            Backend::X11 => {
                let (done_tx, done_rx) = sync_channel(1);
                if self
                    .runtime
                    .dispatch(move || {
                        clear_gtk_hud();
                        let _ = done_tx.send(());
                    })
                    .is_ok()
                {
                    let _ = done_rx.recv_timeout(Duration::from_secs(1));
                }
            }
            Backend::Wayland =>
            {
                #[cfg(feature = "wayland")]
                if let Some(mut worker) = self.wayland.take() {
                    worker.stop();
                }
            }
            Backend::Headless => {}
        }
    }
}

impl Drop for ReplayHud {
    fn drop(&mut self) {
        self.hide();
    }
}

struct ActiveGtkHud {
    window: gtk::Window,
    container: gtk::Box,
    dot: gtk::Label,
    label: gtk::Label,
    css: gtk::CssProvider,
    flash_timer: Option<glib::SourceId>,
    flash_generation: u64,
    config: HudConfig,
    display_rect: Option<CaptureRect>,
}

impl ActiveGtkHud {
    fn cancel_flash_timer(&mut self) {
        if let Some(source) = self.flash_timer.take() {
            source.remove();
        }
    }

    fn destroy(mut self) {
        self.cancel_flash_timer();
        self.window.hide();
        self.window.close();
    }
}

thread_local! {
    static ACTIVE_GTK_HUD: RefCell<Option<ActiveGtkHud>> = const { RefCell::new(None) };
}

fn clear_gtk_hud() {
    ACTIVE_GTK_HUD.with(|slot| {
        if let Some(hud) = slot.borrow_mut().take() {
            hud.destroy();
        }
    });
}

fn gtk_hud_css(dark: bool, accent: &str) -> String {
    let (bg, fg, border) = if dark {
        ("rgba(20, 22, 28, 0.88)", "#f4f5f8", "alpha(#ffffff, 0.14)")
    } else {
        (
            "rgba(248, 249, 252, 0.92)",
            "#16181f",
            "alpha(#000000, 0.12)",
        )
    };
    format!(
        "window#poratake-replay-hud {{ background-color: transparent; background-image: none; }} \
         box#poratake-replay-pill {{ background-color: {bg}; color: {fg}; border: 1px solid {border}; border-radius: 999px; padding: 6px 12px; }} \
         box#poratake-replay-pill.saved {{ background-color: {accent}; color: #ffffff; border: 1px solid alpha(#ffffff, 0.25); }} \
         label#poratake-replay-dot {{ color: {accent}; font-size: 11px; font-weight: 700; }} \
         label#poratake-replay-dot.saved {{ color: #ffffff; font-size: 12px; font-weight: 700; }} \
         label#poratake-replay-label {{ color: {fg}; font-family: sans-serif; font-size: 12px; font-weight: 600; }} \
         label#poratake-replay-label.saved {{ color: #ffffff; font-family: sans-serif; font-size: 12px; font-weight: 700; }}"
    )
}

fn apply_click_through(window: &gtk::Window) {
    let empty = gtk::cairo::Region::create();
    window.input_shape_combine_region(Some(&empty));
    if let Some(gdk_window) = window.window() {
        gdk_window.input_shape_combine_region(&empty, 0, 0);
    }
}

fn active_monitor_workarea(window: &gtk::Window, display_rect: Option<CaptureRect>) -> CaptureRect {
    let fallback = CaptureRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    let Some(display) = gdk::Display::default() else {
        return fallback;
    };
    let monitor = display_rect
        .filter(|rect| rect.has_positive_size())
        .and_then(|rect| {
            display.monitor_at_point(rect.x + rect.width / 2, rect.y + rect.height / 2)
        })
        .or_else(|| {
            display
                .default_seat()
                .and_then(|seat| seat.pointer())
                .and_then(|pointer| {
                    let (_, x, y) = pointer.position();
                    display.monitor_at_point(x, y)
                })
        })
        .or_else(|| display.primary_monitor())
        .or_else(|| window.window().and_then(|w| display.monitor_at_window(&w)))
        .or_else(|| display.monitor(0));
    let Some(monitor) = monitor else {
        return fallback;
    };
    let area = monitor.workarea();
    CaptureRect {
        x: area.x(),
        y: area.y(),
        width: area.width(),
        height: area.height(),
    }
}

fn apply_gtk_visual(
    hud: &mut ActiveGtkHud,
    state: &HudVisualState,
    display_rect: Option<CaptureRect>,
) {
    hud.config = state.config.clone();
    hud.display_rect = display_rect;
    let css_data = gtk_hud_css(state.config.dark, &state.config.accent_color);
    let _ = hud.css.load_from_data(css_data.as_bytes());
    if state.saved_flash {
        hud.container.style_context().add_class("saved");
        hud.dot.style_context().add_class("saved");
        hud.label.style_context().add_class("saved");
        hud.dot.set_text("✓");
    } else {
        hud.container.style_context().remove_class("saved");
        hud.dot.style_context().remove_class("saved");
        hud.label.style_context().remove_class("saved");
        hud.dot.set_text("●");
    }
    hud.label.set_text(state.display_text());
    hud.window.show_all();
    let (_, natural) = hud.window.preferred_size();
    let width = natural.width.max(96);
    let height = natural.height.max(28);
    hud.window.resize(width, height);
    let workarea = active_monitor_workarea(&hud.window, display_rect);
    let (x, y) = corner_position(workarea, width, height, state.config.corner, HUD_MARGIN);
    hud.window.move_(x, y);
    apply_click_through(&hud.window);
    hud.window.queue_draw();
}

fn finish_gtk_flash(expected_generation: u64) {
    let should_destroy = ACTIVE_GTK_HUD.with(|slot| {
        let mut guard = slot.borrow_mut();
        let Some(hud) = guard.as_mut() else {
            return false;
        };
        if hud.flash_generation != expected_generation {
            return false;
        }
        hud.flash_timer = None;
        if !should_show_hud(hud.config.armed_visible, hud.config.mode, false) {
            return true;
        }
        let restored = HudVisualState {
            config: hud.config.clone(),
            saved_flash: false,
            flash_label: None,
        };
        let display_rect = hud.display_rect;
        apply_gtk_visual(hud, &restored, display_rect);
        false
    });
    if should_destroy {
        clear_gtk_hud();
    }
}

fn create_gtk_hud(state: &HudVisualState, display_rect: Option<CaptureRect>) -> ActiveGtkHud {
    let window = gtk::Window::new(gtk::WindowType::Popup);
    window.set_widget_name("poratake-replay-hud");
    window.set_decorated(false);
    window.set_resizable(false);
    window.set_accept_focus(false);
    window.set_focus_on_map(false);
    window.set_keep_above(true);
    window.set_skip_taskbar_hint(true);
    window.set_skip_pager_hint(true);
    window.set_app_paintable(true);
    window.set_type_hint(gdk::WindowTypeHint::Dock);

    if let Some(screen) = WidgetExt::screen(&window)
        && let Some(visual) = screen.rgba_visual()
    {
        window.set_visual(Some(&visual));
    }

    window.connect_draw(|_, cr| {
        cr.set_operator(gtk::cairo::Operator::Source);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
        let _ = cr.paint();
        cr.set_operator(gtk::cairo::Operator::Over);
        glib::Propagation::Proceed
    });

    window.connect_realize(|widget| {
        apply_click_through(widget);
    });

    let container = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    container.set_widget_name("poratake-replay-pill");
    container.set_halign(gtk::Align::Center);
    container.set_valign(gtk::Align::Center);

    let dot = gtk::Label::new(Some("●"));
    dot.set_widget_name("poratake-replay-dot");
    let label = gtk::Label::new(Some(state.display_text()));
    label.set_widget_name("poratake-replay-label");

    container.pack_start(&dot, false, false, 0);
    container.pack_start(&label, false, false, 0);
    window.add(&container);

    let css = gtk::CssProvider::new();
    let priority = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION;
    window.style_context().add_provider(&css, priority);
    container.style_context().add_provider(&css, priority);
    dot.style_context().add_provider(&css, priority);
    label.style_context().add_provider(&css, priority);

    ActiveGtkHud {
        window,
        container,
        dot,
        label,
        css,
        flash_timer: None,
        flash_generation: 0,
        config: state.config.clone(),
        display_rect,
    }
}

fn show_gtk_hud(state: HudVisualState, display_rect: Option<CaptureRect>) -> bool {
    ACTIVE_GTK_HUD.with(|slot| {
        let mut guard = slot.borrow_mut();
        let hud = guard.get_or_insert_with(|| create_gtk_hud(&state, display_rect));
        hud.cancel_flash_timer();
        hud.flash_generation = hud.flash_generation.wrapping_add(1);
        apply_gtk_visual(hud, &state, display_rect);
        if state.saved_flash {
            let expected_generation = hud.flash_generation;
            let source = glib::timeout_add_local_once(SAVED_FLASH_DURATION, move || {
                finish_gtk_flash(expected_generation);
            });
            hud.flash_timer = Some(source);
        }
    });
    true
}

#[cfg(any(feature = "wayland", test))]
pub(crate) fn render_pill_argb8888(state: &HudVisualState) -> Option<(u32, u32, Vec<u8>)> {
    let text = state.display_text();
    let height: i32 = 30;
    let pad_x = 12.0;
    let dot_space = 16.0;
    let measured_text_width = measure_cairo_text_width(text).unwrap_or((text.len() as f64) * 7.2);
    let width = ((pad_x * 2.0 + dot_space + measured_text_width).ceil() as i32).clamp(96, 320);

    let mut surface =
        gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, width, height).ok()?;
    {
        let cr = gtk::cairo::Context::new(&surface).ok()?;
        cr.set_operator(gtk::cairo::Operator::Source);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
        let _ = cr.paint();

        let (ar, ag, ab) = parse_hex_rgb(&state.config.accent_color);
        let accent = (
            f64::from(ar) / 255.0,
            f64::from(ag) / 255.0,
            f64::from(ab) / 255.0,
        );
        let (bg, fg, border) = if state.saved_flash {
            (
                (accent.0, accent.1, accent.2, 0.96),
                (1.0, 1.0, 1.0, 1.0),
                (1.0, 1.0, 1.0, 0.28),
            )
        } else if state.config.dark {
            (
                (20.0 / 255.0, 22.0 / 255.0, 28.0 / 255.0, 0.88),
                (244.0 / 255.0, 245.0 / 255.0, 248.0 / 255.0, 1.0),
                (1.0, 1.0, 1.0, 0.14),
            )
        } else {
            (
                (248.0 / 255.0, 249.0 / 255.0, 252.0 / 255.0, 0.92),
                (22.0 / 255.0, 24.0 / 255.0, 31.0 / 255.0, 1.0),
                (0.0, 0.0, 0.0, 0.12),
            )
        };

        let w = f64::from(width);
        let h = f64::from(height);
        let radius = (h - 2.0) / 2.0;

        cr.set_operator(gtk::cairo::Operator::Over);
        rounded_pill_path(&cr, 1.0, 1.0, w - 2.0, h - 2.0, radius);
        cr.set_source_rgba(bg.0, bg.1, bg.2, bg.3);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(border.0, border.1, border.2, border.3);
        cr.set_line_width(1.0);
        let _ = cr.stroke();

        let cy = h / 2.0;
        let cx = pad_x + 5.0;
        if state.saved_flash {
            cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
            cr.set_line_width(1.8);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.set_line_join(gtk::cairo::LineJoin::Round);
            cr.move_to(cx - 4.0, cy + 0.5);
            cr.line_to(cx - 1.0, cy + 3.5);
            cr.line_to(cx + 4.5, cy - 3.0);
            let _ = cr.stroke();
        } else {
            cr.arc(cx, cy, 4.0, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(accent.0, accent.1, accent.2, 1.0);
            let _ = cr.fill();
        }

        cr.select_font_face(
            "Sans",
            gtk::cairo::FontSlant::Normal,
            gtk::cairo::FontWeight::Bold,
        );
        cr.set_font_size(12.0);
        cr.set_source_rgba(fg.0, fg.1, fg.2, fg.3);
        let text_y = match cr.text_extents(text) {
            Ok(extents) if extents.height() > 0.0 => {
                cy - extents.y_bearing() - extents.height() / 2.0
            }
            _ => cy + 4.0,
        };
        cr.move_to(pad_x + dot_space, text_y);
        let _ = cr.show_text(text);
    }
    surface.flush();
    let data = surface.data().ok()?;
    Some((width as u32, height as u32, data.to_vec()))
}

#[cfg(any(feature = "wayland", test))]
fn measure_cairo_text_width(text: &str) -> Option<f64> {
    let surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 1, 1).ok()?;
    let cr = gtk::cairo::Context::new(&surface).ok()?;
    cr.select_font_face(
        "Sans",
        gtk::cairo::FontSlant::Normal,
        gtk::cairo::FontWeight::Bold,
    );
    cr.set_font_size(12.0);
    let extents = cr.text_extents(text).ok()?;
    let advance = extents.x_advance().max(extents.width());
    (advance > 0.0).then_some(advance)
}

#[cfg(any(feature = "wayland", test))]
fn rounded_pill_path(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    let right = x + w;
    let bottom = y + h;
    cr.new_sub_path();
    cr.arc(right - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(right - r, bottom - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        x + r,
        bottom - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::PI,
        3.0 * std::f64::consts::FRAC_PI_2,
    );
    cr.close_path();
}

#[cfg(feature = "wayland")]
mod wayland_hud {
    use std::collections::VecDeque;
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
    use std::sync::mpsc::sync_channel;
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_buffer::WlBuffer;
    use wayland_client::protocol::wl_compositor::WlCompositor;
    use wayland_client::protocol::wl_output::WlOutput;
    use wayland_client::protocol::wl_region::WlRegion;
    use wayland_client::protocol::wl_registry::{self, WlRegistry};
    use wayland_client::protocol::wl_shm::{Format, WlShm};
    use wayland_client::protocol::wl_shm_pool::WlShmPool;
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
    use wayland_protocols_wlr::layer_shell::v1::client::{
        zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
        zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
    };

    use super::{
        HUD_MARGIN, HudVisualState, SAVED_FLASH_DURATION, render_pill_argb8888, should_show_hud,
    };

    pub(super) enum WaylandHudCommand {
        Update(HudVisualState),
        Stop,
    }

    pub(super) fn layer_anchor_and_margin(
        corner: &str,
        margin: i32,
    ) -> (Anchor, (i32, i32, i32, i32)) {
        match corner {
            "top-left" => (Anchor::Top | Anchor::Left, (margin, 0, 0, margin)),
            "bottom-left" => (Anchor::Bottom | Anchor::Left, (0, 0, margin, margin)),
            "bottom-right" => (Anchor::Bottom | Anchor::Right, (0, margin, margin, 0)),
            _ => (Anchor::Top | Anchor::Right, (margin, margin, 0, 0)),
        }
    }

    #[derive(Default)]
    struct HudWaylandState {
        configured: bool,
        closed: bool,
    }

    impl Dispatch<WlRegistry, GlobalListContents> for HudWaylandState {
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

    impl Dispatch<ZwlrLayerSurfaceV1, ()> for HudWaylandState {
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

    delegate_noop!(HudWaylandState: ignore WlCompositor);
    delegate_noop!(HudWaylandState: ignore WlOutput);
    delegate_noop!(HudWaylandState: ignore WlRegion);
    delegate_noop!(HudWaylandState: ignore WlShm);
    delegate_noop!(HudWaylandState: ignore WlShmPool);
    delegate_noop!(HudWaylandState: ignore WlBuffer);
    delegate_noop!(HudWaylandState: ignore WlSurface);
    delegate_noop!(HudWaylandState: ignore ZwlrLayerShellV1);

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

    fn create_pill_buffer(
        shm: &WlShm,
        qh: &QueueHandle<HudWaylandState>,
        state: &HudVisualState,
    ) -> Option<(u32, u32, ShmBuffer)> {
        let (width, height, pixels) = render_pill_argb8888(state)?;
        let byte_len = pixels.len();
        if byte_len == 0 {
            return None;
        }
        let raw_fd =
            unsafe { libc::memfd_create(c"poratake-replay-hud".as_ptr(), libc::MFD_CLOEXEC) };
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
        Some((
            width,
            height,
            ShmBuffer {
                _file: file,
                pool,
                buffer,
            },
        ))
    }

    fn create_wake_pipe() -> Option<(OwnedFd, OwnedFd)> {
        let mut fds = [0 as libc::c_int; 2];
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if rc != 0 {
            return None;
        }
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        Some((read_fd, write_fd))
    }

    fn signal_wake(fd: &OwnedFd) {
        let byte: u8 = 1;
        unsafe {
            let _ = libc::write(fd.as_raw_fd(), (&raw const byte).cast(), 1);
        }
    }

    fn drain_wake(fd: &OwnedFd) {
        let mut buf = [0u8; 64];
        loop {
            let read = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if read <= 0 {
                break;
            }
        }
    }

    pub(super) struct WaylandHudWorker {
        commands: Arc<Mutex<VecDeque<WaylandHudCommand>>>,
        wake_write: OwnedFd,
        join: Option<JoinHandle<()>>,
    }

    impl WaylandHudWorker {
        pub(super) fn start(initial: HudVisualState, display_index: Option<usize>) -> Option<Self> {
            let (wake_read, wake_write) = create_wake_pipe()?;
            let commands = Arc::new(Mutex::new(VecDeque::new()));
            let worker_commands = commands.clone();
            let (ready_tx, ready_rx) = sync_channel(1);
            let join = std::thread::Builder::new()
                .name("wayland-replay-hud".into())
                .spawn(move || {
                    run_wayland_hud_loop(
                        initial,
                        display_index,
                        worker_commands,
                        wake_read,
                        ready_tx,
                    );
                })
                .ok()?;
            let visible = ready_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or(false);
            if visible {
                return Some(Self {
                    commands,
                    wake_write,
                    join: Some(join),
                });
            }
            commands
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push_back(WaylandHudCommand::Stop);
            signal_wake(&wake_write);
            let _ = join.join();
            None
        }

        pub(super) fn update(&mut self, state: HudVisualState) -> bool {
            if self.join.as_ref().is_some_and(JoinHandle::is_finished) {
                return false;
            }
            self.commands
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push_back(WaylandHudCommand::Update(state));
            signal_wake(&self.wake_write);
            true
        }

        pub(super) fn stop(&mut self) {
            self.commands
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push_back(WaylandHudCommand::Stop);
            signal_wake(&self.wake_write);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    impl Drop for WaylandHudWorker {
        fn drop(&mut self) {
            self.stop();
        }
    }

    fn apply_layer_placement(
        layer_surface: &ZwlrLayerSurfaceV1,
        corner: &str,
        width: u32,
        height: u32,
    ) {
        let (anchor, (top, right, bottom, left)) = layer_anchor_and_margin(corner, HUD_MARGIN);
        layer_surface.set_anchor(anchor);
        layer_surface.set_margin(top, right, bottom, left);
        layer_surface.set_size(width, height);
    }

    fn run_wayland_hud_loop(
        mut current: HudVisualState,
        display_index: Option<usize>,
        commands: Arc<Mutex<VecDeque<WaylandHudCommand>>>,
        wake_read: OwnedFd,
        ready_tx: std::sync::mpsc::SyncSender<bool>,
    ) {
        let Ok(connection) = Connection::connect_to_env() else {
            let _ = ready_tx.send(false);
            return;
        };
        let Ok((globals, mut queue)) = registry_queue_init::<HudWaylandState>(&connection) else {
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

        let target_output = display_index.and_then(|target_idx| {
            let entry = globals.contents().with_list(|list| {
                list.iter()
                    .filter(|global| global.interface == WlOutput::interface().name)
                    .nth(target_idx)
                    .map(|global| {
                        (
                            global.name,
                            global.version.min(WlOutput::interface().version),
                        )
                    })
            })?;
            Some(
                globals
                    .registry()
                    .bind::<WlOutput, (), _>(entry.0, entry.1, &qh, ()),
            )
        });

        let Some((mut width, mut height, mut shm_buffer)) = create_pill_buffer(&shm, &qh, &current)
        else {
            let _ = ready_tx.send(false);
            return;
        };

        let surface = compositor.create_surface(&qh, ());
        let empty_region = compositor.create_region(&qh, ());
        surface.set_input_region(Some(&empty_region));
        empty_region.destroy();

        let layer_surface = layer_shell.get_layer_surface(
            &surface,
            target_output.as_ref(),
            Layer::Overlay,
            "poratake-replay-hud".into(),
            &qh,
            (),
        );
        apply_layer_placement(&layer_surface, current.config.corner, width, height);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        surface.commit();

        let mut wl_state = HudWaylandState::default();
        if queue.roundtrip(&mut wl_state).is_err() || wl_state.closed || !wl_state.configured {
            drop(shm_buffer);
            layer_surface.destroy();
            surface.destroy();
            let _ = connection.flush();
            let _ = ready_tx.send(false);
            return;
        }

        surface.attach(Some(&shm_buffer.buffer), 0, 0);
        surface.damage(0, 0, width as i32, height as i32);
        surface.commit();
        let _ = connection.flush();
        let _ = ready_tx.send(true);

        let mut flash_deadline = current
            .saved_flash
            .then(|| Instant::now() + SAVED_FLASH_DURATION);

        while !wl_state.closed {
            let mut next_update: Option<HudVisualState> = None;
            let mut should_stop = false;
            {
                let mut queue_guard = commands
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                while let Some(command) = queue_guard.pop_front() {
                    match command {
                        WaylandHudCommand::Update(next) => next_update = Some(next),
                        WaylandHudCommand::Stop => should_stop = true,
                    }
                }
            }
            if should_stop {
                break;
            }
            if let Some(next) = next_update {
                if !next.is_visible() {
                    break;
                }
                current = next;
                flash_deadline = current
                    .saved_flash
                    .then(|| Instant::now() + SAVED_FLASH_DURATION);
                if let Some((next_w, next_h, next_buf)) = create_pill_buffer(&shm, &qh, &current) {
                    width = next_w;
                    height = next_h;
                    shm_buffer = next_buf;
                    apply_layer_placement(&layer_surface, current.config.corner, width, height);
                    surface.attach(Some(&shm_buffer.buffer), 0, 0);
                    surface.damage(0, 0, width as i32, height as i32);
                    surface.commit();
                    let _ = connection.flush();
                }
            }

            if let Some(deadline) = flash_deadline
                && Instant::now() >= deadline
            {
                flash_deadline = None;
                current.saved_flash = false;
                current.flash_label = None;
                if !should_show_hud(current.config.armed_visible, current.config.mode, false) {
                    break;
                }
                if let Some((next_w, next_h, next_buf)) = create_pill_buffer(&shm, &qh, &current) {
                    width = next_w;
                    height = next_h;
                    shm_buffer = next_buf;
                    apply_layer_placement(&layer_surface, current.config.corner, width, height);
                    surface.attach(Some(&shm_buffer.buffer), 0, 0);
                    surface.damage(0, 0, width as i32, height as i32);
                    surface.commit();
                    let _ = connection.flush();
                }
            }

            let timeout_ms = match flash_deadline {
                Some(deadline) => deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, i32::MAX as u128) as i32,
                None => -1,
            };

            let read_guard = queue.prepare_read();
            let mut pfds = [
                libc::pollfd {
                    fd: connection.as_fd().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: wake_read.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            let poll_rc =
                unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms) };
            if pfds[1].revents & libc::POLLIN != 0 {
                drain_wake(&wake_read);
            }
            if let Some(guard) = read_guard {
                if poll_rc > 0 && pfds[0].revents & libc::POLLIN != 0 {
                    if guard.read().is_err() {
                        break;
                    }
                } else {
                    drop(guard);
                }
            }
            if pfds[0].revents & (libc::POLLERR | libc::POLLHUP) != 0 {
                break;
            }
            if queue.dispatch_pending(&mut wl_state).is_err() {
                break;
            }
        }

        drop(shm_buffer);
        layer_surface.destroy();
        surface.destroy();
        let _ = connection.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_replay_labels_across_seconds_and_minutes() {
        assert_eq!(format_replay_label(15), "Replay 15s");
        assert_eq!(format_replay_label(30), "Replay 30s");
        assert_eq!(format_replay_label(60), "Replay 1m");
        assert_eq!(format_replay_label(90), "Replay 1m 30s");
        assert_eq!(format_replay_label(1200), "Replay 20m");
    }

    #[test]
    fn normalizes_and_parses_hex_accent_colors() {
        assert_eq!(normalize_hex_color(Some("#5F6CD9")), "#5f6cd9");
        assert_eq!(normalize_hex_color(Some("ABCDEF")), "#abcdef");
        assert_eq!(normalize_hex_color(Some("invalid")), DEFAULT_ACCENT_HEX);
        assert_eq!(normalize_hex_color(None), DEFAULT_ACCENT_HEX);
        assert_eq!(parse_hex_rgb("#5f6cd9"), (0x5f, 0x6c, 0xd9));
        assert_eq!(parse_hex_rgb("bad"), (0x88, 0x92, 0xef));
    }

    #[test]
    fn hud_visibility_respects_all_modes_and_saved_flash() {
        assert!(should_show_hud(true, "pill-and-toast", false));
        assert!(should_show_hud(true, "pill-and-toast", true));
        assert!(should_show_hud(false, "pill-and-toast", true));
        assert!(!should_show_hud(false, "pill-and-toast", false));

        assert!(!should_show_hud(true, "toast-only", false));
        assert!(should_show_hud(true, "toast-only", true));
        assert!(should_show_hud(false, "toast-only", true));

        assert!(!should_show_hud(true, "sound-only", false));
        assert!(!should_show_hud(true, "sound-only", true));
        assert!(!should_show_hud(true, "off", false));
        assert!(!should_show_hud(true, "off", true));
    }

    #[test]
    fn computes_corner_positions_within_monitor_workarea() {
        let area = CaptureRect {
            x: 1920,
            y: 40,
            width: 1440,
            height: 860,
        };
        assert_eq!(corner_position(area, 120, 30, "top-left", 16), (1936, 56));
        assert_eq!(corner_position(area, 120, 30, "top-right", 16), (3224, 56));
        assert_eq!(
            corner_position(area, 120, 30, "bottom-left", 16),
            (1936, 854)
        );
        assert_eq!(
            corner_position(area, 120, 30, "bottom-right", 16),
            (3224, 854)
        );

        let tiny = CaptureRect {
            x: 0,
            y: 0,
            width: 80,
            height: 40,
        };
        assert_eq!(corner_position(tiny, 120, 30, "bottom-right", 16), (16, 16));
    }

    #[test]
    fn renders_argb_pill_with_transparent_corners_and_opaque_body() {
        let armed = HudVisualState {
            config: HudConfig {
                armed_visible: true,
                mode: "pill-and-toast",
                corner: "top-right",
                label: "Replay 30s".into(),
                dark: true,
                accent_color: "#8892ef".into(),
            },
            saved_flash: false,
            flash_label: None,
        };
        let (w, h, bytes) = render_pill_argb8888(&armed).expect("armed pill buffer");
        assert!(w >= 96);
        assert_eq!(h, 30);
        assert_eq!(bytes.len(), (w as usize) * (h as usize) * 4);
        assert_eq!(bytes[3], 0);
        let center_alpha = bytes[(((h / 2) * w + (w / 2)) as usize) * 4 + 3];
        assert!(center_alpha > 200);

        let saved = HudVisualState {
            saved_flash: true,
            flash_label: Some("Saved".into()),
            ..armed
        };
        let (sw, sh, saved_bytes) = render_pill_argb8888(&saved).expect("saved pill buffer");
        assert!(sw >= 96);
        assert_eq!(sh, 30);
        let saved_center_alpha = saved_bytes[(((sh / 2) * sw + (sw / 2)) as usize) * 4 + 3];
        assert!(saved_center_alpha > 230);
    }

    #[test]
    fn headless_hud_tracks_config_and_stays_noop() {
        let mut hud = ReplayHud::new(Backend::Headless, GtkRuntime::new(Backend::Headless));
        assert!(!hud.apply_start(
            HudConfig {
                armed_visible: true,
                mode: "pill-and-toast",
                corner: "bottom-left",
                label: "Replay 45s".into(),
                dark: false,
                accent_color: "#112233".into(),
            },
            None,
            None,
        ));
        assert_eq!(hud.config().corner, "bottom-left");
        assert!(!hud.flash_saved(None));
        assert!(!hud.apply_request(&InstantReplayHudRequest {
            visible: true,
            hud_mode: Some("toast-only".into()),
            hud_corner: Some("top-left".into()),
            label: Some("Saved".into()),
            saved_flash: Some(true),
            dark: Some(true),
            accent_color: Some("#445566".into()),
        }));
        assert_eq!(hud.config().mode, "toast-only");
        assert_eq!(hud.config().corner, "top-left");
        assert_eq!(hud.config().accent_color, "#445566");
        hud.hide();
        assert!(!hud.config().armed_visible);
    }

    #[cfg(feature = "wayland")]
    #[test]
    fn wayland_layer_anchors_match_all_four_corners() {
        use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;

        assert_eq!(
            wayland_hud::layer_anchor_and_margin("top-left", 16),
            (Anchor::Top | Anchor::Left, (16, 0, 0, 16))
        );
        assert_eq!(
            wayland_hud::layer_anchor_and_margin("top-right", 16),
            (Anchor::Top | Anchor::Right, (16, 16, 0, 0))
        );
        assert_eq!(
            wayland_hud::layer_anchor_and_margin("bottom-left", 16),
            (Anchor::Bottom | Anchor::Left, (0, 0, 16, 16))
        );
        assert_eq!(
            wayland_hud::layer_anchor_and_margin("bottom-right", 16),
            (Anchor::Bottom | Anchor::Right, (0, 16, 16, 0))
        );
    }
}
