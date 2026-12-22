//! The usable area of a display, i.e. what is left once the taskbar is taken
//! out.

use gpui::{px, Bounds, Pixels};
use herogpui::gpui;

pub fn placement_displays(cx: &gpui::App) -> Vec<std::rc::Rc<dyn gpui::PlatformDisplay>> {
    let displays = cx.displays();
    #[cfg(target_os = "macos")]
    if displays.is_empty() {
        return cx.primary_display().into_iter().collect();
    }
    displays
}

pub fn display_bounds(display: &dyn gpui::PlatformDisplay) -> Bounds<Pixels> {
    #[cfg(target_os = "macos")]
    unsafe {
        let bounds = CGDisplayBounds(u64::from(display.id()) as u32);
        Bounds {
            origin: gpui::point(px(bounds.origin.x as f32), px(bounds.origin.y as f32)),
            size: gpui::size(px(bounds.size.width as f32), px(bounds.size.height as f32)),
        }
    }
    #[cfg(not(target_os = "macos"))]
    display.bounds()
}

#[cfg(any(windows, test))]
fn persistent_display_hash(data: &[u8]) -> u32 {
    if data.is_empty() {
        return 0;
    }
    let mut hash = data.len() as u32;
    let (chunks, remainder) = data.as_chunks::<4>();
    for chunk in chunks {
        hash = hash.wrapping_add(u16::from_le_bytes([chunk[0], chunk[1]]) as u32);
        let mixed = ((u16::from_le_bytes([chunk[2], chunk[3]]) as u32) << 11) ^ hash;
        hash = (hash << 16) ^ mixed;
        hash = hash.wrapping_add(hash >> 11);
    }
    match remainder {
        [a, b, c] => {
            hash = hash.wrapping_add(u16::from_le_bytes([*a, *b]) as u32);
            hash ^= hash << 16;
            hash ^= (*c as i8 as i32 as u32) << 18;
            hash = hash.wrapping_add(hash >> 11);
        }
        [a, b] => {
            hash = hash.wrapping_add(u16::from_le_bytes([*a, *b]) as u32);
            hash ^= hash << 11;
            hash = hash.wrapping_add(hash >> 17);
        }
        [a] => {
            hash = hash.wrapping_add(*a as i8 as i32 as u32);
            hash ^= hash << 10;
            hash = hash.wrapping_add(hash >> 1);
        }
        _ => {}
    }
    hash ^= hash << 3;
    hash = hash.wrapping_add(hash >> 5);
    hash ^= hash << 4;
    hash = hash.wrapping_add(hash >> 17);
    hash ^= hash << 25;
    hash.wrapping_add(hash >> 6)
}

#[cfg(any(windows, test))]
fn windows_target_preference_id(low: u32, high: i32, target: u32) -> i64 {
    let value = format!("{low}/{high}/{target}");
    i64::from(persistent_display_hash(value.as_bytes()))
}

#[cfg(windows)]
fn windows_display_preference_id(id: gpui::DisplayId) -> Option<i64> {
    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
        QDC_ONLY_ACTIVE_PATHS,
    };
    use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO, MONITORINFOEXW};

    let monitor = HMONITOR(u64::from(id) as _);
    let mut info = MONITORINFOEXW {
        monitorInfo: MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool() } {
        return None;
    }
    let device = String::from_utf16_lossy(&info.szDevice)
        .trim_end_matches('\0')
        .to_string();
    let fallback = || i64::from(persistent_display_hash(device.as_bytes()));
    loop {
        let (mut path_count, mut mode_count) = (0, 0);
        if unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        } != ERROR_SUCCESS
        {
            return Some(fallback());
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        let result = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        if result == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if result != ERROR_SUCCESS {
            return Some(fallback());
        }
        for path in paths.into_iter().take(path_count as usize) {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            if unsafe { DisplayConfigGetDeviceInfo(&mut source.header) } != 0 {
                continue;
            }
            let source_name = String::from_utf16_lossy(&source.viewGdiDeviceName);
            if source_name.trim_end_matches('\0') != device {
                continue;
            }
            let target = path.targetInfo;
            return Some(windows_target_preference_id(
                target.adapterId.LowPart,
                target.adapterId.HighPart,
                target.id,
            ));
        }
        return Some(fallback());
    }
}

pub fn display_preference_id(id: gpui::DisplayId) -> Option<i64> {
    #[cfg(windows)]
    {
        let mapped = windows_display_preference_id(id);
        #[cfg(test)]
        return mapped.or_else(|| i64::try_from(u64::from(id)).ok());
        #[cfg(not(test))]
        mapped
    }
    #[cfg(not(windows))]
    i64::try_from(u64::from(id)).ok()
}

pub const FALLBACK_PIXEL_SIZE: (u32, u32) = (1920, 1080);

#[cfg(all(target_os = "macos", not(test)))]
pub fn primary_pixel_size() -> (u32, u32) {
    use cocoa::appkit::NSScreen;
    use cocoa::base::nil;
    use cocoa::foundation::NSArray;

    unsafe {
        let screens = NSScreen::screens(nil);
        if NSArray::count(screens) == 0 {
            return FALLBACK_PIXEL_SIZE;
        }
        let primary = screens.objectAtIndex(0);
        let size = primary.frame().size;
        scaled_pixel_size(
            size.width as f32,
            size.height as f32,
            primary.backingScaleFactor() as f32,
        )
    }
}

#[cfg(all(windows, not(test)))]
pub fn primary_pixel_size() -> (u32, u32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    scaled_pixel_size(width as f32, height as f32, 1.0)
}

#[cfg(any(test, not(any(target_os = "macos", windows))))]
pub fn primary_pixel_size() -> (u32, u32) {
    FALLBACK_PIXEL_SIZE
}

pub fn scaled_pixel_size(width: f32, height: f32, scale: f32) -> (u32, u32) {
    let size = (
        (width * scale).round() as u32,
        (height * scale).round() as u32,
    );
    if size.0 == 0 || size.1 == 0 {
        return FALLBACK_PIXEL_SIZE;
    }
    size
}

pub fn capture_scale_factor(display: &dyn gpui::PlatformDisplay, cx: &mut gpui::App) -> f32 {
    #[cfg(target_os = "macos")]
    if let Some(scale) = macos_display_scale_factor(u64::from(display.id()) as u32) {
        return scale;
    }
    #[cfg(windows)]
    {
        let bounds = display.bounds();
        let Some((monitor, _)) = monitor_rects(display) else {
            return 1.0;
        };
        if let Some(scale) =
            scale_from_widths(f32::from(bounds.size.width), (monitor.2 - monitor.0) as f32)
        {
            return scale;
        }
    }
    #[cfg(target_os = "linux")]
    if crate::system::linux_session::current() == crate::system::linux_session::LinuxSession::X11 {
        let physical = crate::state::state(cx)
            .daemon
            .screenshot()
            .list_displays()
            .unwrap_or_default();
        if let Some(scale) = x11_capture_scale_factor(display, &physical) {
            return scale;
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cx;
    1.0
}

#[cfg(target_os = "linux")]
pub fn x11_capture_scale_factor(
    display: &dyn gpui::PlatformDisplay,
    physical: &[poratake_daemon_common::geometry::DisplayInfo],
) -> Option<f32> {
    x11_scale_for_width(f32::from(display.bounds().size.width), physical)
}

#[cfg(any(target_os = "linux", test))]
fn x11_scale_for_width(
    logical_width: f32,
    physical: &[poratake_daemon_common::geometry::DisplayInfo],
) -> Option<f32> {
    let left = physical.iter().map(|display| display.rect.x).min()?;
    let right = physical
        .iter()
        .map(|display| display.rect.x + display.rect.width)
        .max()?;
    scale_from_widths(logical_width, (right - left) as f32)
}

#[cfg(any(windows, target_os = "linux", test))]
fn scale_from_widths(logical: f32, physical: f32) -> Option<f32> {
    (logical > 0.0 && physical > 0.0).then_some(physical / logical)
}

#[cfg(any(target_os = "macos", test))]
fn scale_for_display_id(display_id: u32, scales: &[(u32, f32)]) -> Option<f32> {
    scales
        .iter()
        .find_map(|(candidate, scale)| (*candidate == display_id).then_some(*scale))
        .filter(|scale| scale.is_finite() && *scale > 0.0)
}

#[cfg(target_os = "macos")]
fn macos_display_scale_factor(display_id: u32) -> Option<f32> {
    use cocoa::appkit::NSScreen;
    use cocoa::base::nil;
    use cocoa::foundation::{NSArray, NSDictionary, NSString};
    use objc::{msg_send, sel, sel_impl};

    unsafe {
        let screens = NSScreen::screens(nil);
        let key = NSString::alloc(nil).init_str("NSScreenNumber");
        let count = NSArray::count(screens);
        let mut scales = Vec::with_capacity(count as usize);
        for index in 0..count {
            let screen = screens.objectAtIndex(index);
            let number = screen.deviceDescription().objectForKey_(key);
            if number == nil {
                continue;
            }
            let candidate: u32 = msg_send![number, unsignedIntValue];
            scales.push((candidate, screen.backingScaleFactor() as f32));
        }
        let _: () = msg_send![key, release];
        scale_for_display_id(display_id, &scales)
    }
}

pub fn local_window_bounds(
    bounds: Bounds<Pixels>,
    display: &dyn gpui::PlatformDisplay,
) -> Bounds<Pixels> {
    #[cfg(target_os = "macos")]
    {
        let display = display_bounds(display);
        Bounds {
            origin: gpui::point(
                px(f32::from(bounds.origin.x - display.origin.x)),
                px(f32::from(bounds.origin.y - display.origin.y)),
            ),
            size: bounds.size,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = display;
        bounds
    }
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct CgPoint {
    x: f64,
    y: f64,
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct CgSize {
    width: f64,
    height: f64,
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct CgRect {
    origin: CgPoint,
    size: CgSize,
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayBounds(display: u32) -> CgRect;
}

/// The work area of the monitor showing `display`, or `display` unchanged if
/// the platform will not say.
pub fn work_area(display: &dyn gpui::PlatformDisplay) -> Bounds<Pixels> {
    let bounds = display_bounds(display);
    match monitor_rects(display) {
        Some((monitor, work)) => inset_bounds(bounds, monitor, work),
        None => bounds,
    }
}

/// A `RECT` as `(left, top, right, bottom)`.
type Rect = (i32, i32, i32, i32);

/// Shrinks `display` by the difference between `monitor` and `work`.
///
/// The two rectangles come from Windows in physical pixels while `display` is
/// in gpui's logical pixels, so the insets are scaled by the ratio between
/// them rather than subtracted directly. At 100% scaling the ratio is 1 and
/// this is a plain subtraction.
fn inset_bounds(display: Bounds<Pixels>, monitor: Rect, work: Rect) -> Bounds<Pixels> {
    let (m_left, m_top, m_right, m_bottom) = monitor;
    let (w_left, w_top, w_right, w_bottom) = work;

    let monitor_width = (m_right - m_left) as f32;
    let monitor_height = (m_bottom - m_top) as f32;
    if monitor_width <= 0.0 || monitor_height <= 0.0 {
        return display;
    }

    let scale_x = f32::from(display.size.width) / monitor_width;
    let scale_y = f32::from(display.size.height) / monitor_height;

    let left = (w_left - m_left) as f32 * scale_x;
    let top = (w_top - m_top) as f32 * scale_y;
    let right = (m_right - w_right) as f32 * scale_x;
    let bottom = (m_bottom - w_bottom) as f32 * scale_y;

    let width = f32::from(display.size.width) - left - right;
    let height = f32::from(display.size.height) - top - bottom;
    // A degenerate result would push windows off-screen; the full bounds are a
    // worse position but never an impossible one.
    if width <= 0.0 || height <= 0.0 {
        return display;
    }

    Bounds {
        origin: gpui::point(
            px(f32::from(display.origin.x) + left),
            px(f32::from(display.origin.y) + top),
        ),
        size: gpui::size(px(width), px(height)),
    }
}

#[cfg(windows)]
fn monitor_rects(display: &dyn gpui::PlatformDisplay) -> Option<(Rect, Rect)> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};

    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };

    let monitor = HMONITOR(u64::from(display.id()) as _);
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() };
    if !ok {
        return None;
    }

    Some((
        (
            info.rcMonitor.left,
            info.rcMonitor.top,
            info.rcMonitor.right,
            info.rcMonitor.bottom,
        ),
        (
            info.rcWork.left,
            info.rcWork.top,
            info.rcWork.right,
            info.rcWork.bottom,
        ),
    ))
}

#[cfg(target_os = "macos")]
fn monitor_rects(display: &dyn gpui::PlatformDisplay) -> Option<(Rect, Rect)> {
    use cocoa::appkit::NSScreen;
    use cocoa::base::nil;
    use cocoa::foundation::{NSArray, NSDictionary, NSString};
    use objc::{msg_send, sel, sel_impl};

    let display = display_bounds(display);
    unsafe {
        let screens = NSScreen::screens(nil);
        let key = NSString::alloc(nil).init_str("NSScreenNumber");
        for index in 0..NSArray::count(screens) {
            let screen = screens.objectAtIndex(index);
            let number = screen.deviceDescription().objectForKey_(key);
            if number == nil {
                continue;
            }
            let display_id: u32 = msg_send![number, unsignedIntValue];
            let cg = CGDisplayBounds(display_id);
            if cg.origin.x as f32 != f32::from(display.origin.x)
                || cg.origin.y as f32 != f32::from(display.origin.y)
                || cg.size.width as f32 != f32::from(display.size.width)
                || cg.size.height as f32 != f32::from(display.size.height)
            {
                continue;
            }
            let frame = screen.frame();
            let visible = screen.visibleFrame();
            let monitor = (
                cg.origin.x.round() as i32,
                cg.origin.y.round() as i32,
                (cg.origin.x + cg.size.width).round() as i32,
                (cg.origin.y + cg.size.height).round() as i32,
            );
            let work = appkit_visible_work_rect(
                monitor,
                (
                    frame.origin.x,
                    frame.origin.y,
                    frame.size.width,
                    frame.size.height,
                ),
                (
                    visible.origin.x,
                    visible.origin.y,
                    visible.size.width,
                    visible.size.height,
                ),
            );
            let _: () = msg_send![key, release];
            return Some((monitor, work));
        }
        let _: () = msg_send![key, release];
    }
    None
}

#[cfg(any(target_os = "macos", test))]
fn appkit_visible_work_rect(
    monitor: Rect,
    frame: (f64, f64, f64, f64),
    visible: (f64, f64, f64, f64),
) -> Rect {
    let (frame_x, frame_y, frame_width, frame_height) = frame;
    let (visible_x, visible_y, visible_width, visible_height) = visible;
    let left = visible_x - frame_x;
    let right = frame_width - left - visible_width;
    let top = frame_y + frame_height - visible_y - visible_height;
    let bottom = visible_y - frame_y;
    (
        (monitor.0 as f64 + left).round() as i32,
        (monitor.1 as f64 + top).round() as i32,
        (monitor.2 as f64 - right).round() as i32,
        (monitor.3 as f64 - bottom).round() as i32,
    )
}

#[cfg(any(target_os = "linux", test))]
fn parse_x11_net_workarea(output: &str) -> Option<Rect> {
    let (_, rhs) = output.split_once('=')?;
    let mut values = rhs
        .split(',')
        .filter_map(|token| token.trim().parse::<i32>().ok());
    let x = values.next()?;
    let y = values.next()?;
    let width = values.next()?;
    let height = values.next()?;
    (width > 0 && height > 0).then_some((x, y, x + width, y + height))
}

#[cfg(target_os = "linux")]
fn monitor_rects(display: &dyn gpui::PlatformDisplay) -> Option<(Rect, Rect)> {
    if crate::system::linux_session::current() != crate::system::linux_session::LinuxSession::X11 {
        return None;
    }
    let output = std::process::Command::new("xprop")
        .args(["-root", "_NET_WORKAREA"])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let work = parse_x11_net_workarea(&String::from_utf8_lossy(&output.stdout))?;
    let bounds = display.bounds();
    let monitor = (
        f32::from(bounds.origin.x).round() as i32,
        f32::from(bounds.origin.y).round() as i32,
        (f32::from(bounds.origin.x) + f32::from(bounds.size.width)).round() as i32,
        (f32::from(bounds.origin.y) + f32::from(bounds.size.height)).round() as i32,
    );
    let clamped = (
        work.0.max(monitor.0),
        work.1.max(monitor.1),
        work.2.min(monitor.2),
        work.3.min(monitor.3),
    );
    (clamped.2 > clamped.0 && clamped.3 > clamped.1).then_some((monitor, clamped))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn monitor_rects(_display: &dyn gpui::PlatformDisplay) -> Option<(Rect, Rect)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};
    use herogpui::gpui;

    #[test]
    fn pixel_sizes_apply_the_display_scale_and_reject_empty_displays() {
        assert_eq!(scaled_pixel_size(1728.0, 1117.0, 2.0), (3456, 2234));
        assert_eq!(scaled_pixel_size(0.0, 1117.0, 2.0), FALLBACK_PIXEL_SIZE);
    }

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        }
    }

    #[test]
    fn display_hash_matches_chromium_persistent_hash_vectors() {
        let expected = [
            0, 1213478405, 2371107848, 2412215855, 2296013106, 2963130491, 342812795, 1345887711,
            2394271580, 2806845956, 2484860346, 2794219650,
        ];
        let bytes = b"hello world";
        for (length, expected) in expected.into_iter().enumerate() {
            assert_eq!(persistent_display_hash(&bytes[..length]), expected);
        }
        let expected_high = [
            0, 2524495555, 901867827, 52332316, 1053305007, 4170027104, 1891345481, 2246421829,
            1241531838, 4191939542, 4100345281, 896950651,
        ];
        let bytes = [
            0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
        ];
        for (length, expected) in expected_high.into_iter().enumerate() {
            assert_eq!(persistent_display_hash(&bytes[..length]), expected);
        }
        assert_eq!(windows_target_preference_id(94645, 0, 4353), 2047569839);
    }

    #[cfg(windows)]
    #[test]
    fn invalid_windows_display_identity_has_no_preference_id() {
        assert_eq!(windows_display_preference_id(gpui::DisplayId::new(0)), None);
    }

    #[test]
    fn a_bottom_taskbar_is_taken_off_the_height() {
        let display = bounds(0.0, 0.0, 3440.0, 1440.0);
        let inset = inset_bounds(display, (0, 0, 3440, 1440), (0, 0, 3440, 1392));
        assert_eq!(f32::from(inset.origin.y), 0.0);
        assert_eq!(f32::from(inset.size.height), 1392.0);
        assert_eq!(f32::from(inset.size.width), 3440.0, "width is untouched");
    }

    /// A taskbar docked to the left moves the origin as well as the size, which
    /// a naive height-only subtraction would miss.
    #[test]
    fn a_left_taskbar_moves_the_origin() {
        let display = bounds(0.0, 0.0, 1920.0, 1080.0);
        let inset = inset_bounds(display, (0, 0, 1920, 1080), (72, 0, 1920, 1080));
        assert_eq!(f32::from(inset.origin.x), 72.0);
        assert_eq!(f32::from(inset.size.width), 1848.0);
    }

    /// A secondary display sits at a non-zero origin in the virtual desktop and
    /// the inset has to be relative to that monitor, not to (0, 0).
    #[test]
    fn insets_are_relative_to_the_monitor_not_the_desktop() {
        let display = bounds(3440.0, 0.0, 1920.0, 1080.0);
        let inset = inset_bounds(display, (3440, 0, 5360, 1080), (3440, 0, 5360, 1040));
        assert_eq!(f32::from(inset.origin.x), 3440.0);
        assert_eq!(f32::from(inset.size.height), 1040.0);
    }

    /// At 150% scaling gpui reports 1280x720 logical for a 1920x1080 monitor,
    /// so a 60px physical taskbar has to become 40 logical pixels.
    #[test]
    fn insets_are_scaled_into_logical_pixels() {
        let display = bounds(0.0, 0.0, 1280.0, 720.0);
        let inset = inset_bounds(display, (0, 0, 1920, 1080), (0, 0, 1920, 1020));
        assert_eq!(
            f32::from(inset.size.height),
            680.0,
            "60 physical -> 40 logical"
        );
    }

    #[test]
    fn capture_scale_uses_the_selected_displays_physical_width() {
        assert_eq!(scale_from_widths(1280.0, 1920.0), Some(1.5));
        assert_eq!(scale_from_widths(1920.0, 1920.0), Some(1.0));
    }

    #[test]
    fn parses_x11_net_workarea_property_output() {
        assert_eq!(
            parse_x11_net_workarea(
                "_NET_WORKAREA(CARDINAL) = 72, 27, 1848, 1053, 72, 27, 1848, 1053\n"
            ),
            Some((72, 27, 1920, 1080))
        );
        assert_eq!(parse_x11_net_workarea("_NET_WORKAREA:  not found."), None);
    }

    #[cfg(windows)]
    #[herogpui::test]
    fn invalid_monitor_identity_does_not_select_a_nearby_monitor(cx: &mut gpui::TestAppContext) {
        let id = gpui::DisplayId::new(0);
        cx.simulate_display_added(id, None);
        let display = cx.read(|cx| cx.displays().into_iter().find(|display| display.id() == id));
        assert!(monitor_rects(display.unwrap().as_ref()).is_none());
    }

    #[cfg(windows)]
    #[herogpui::test]
    fn monitor_rectangles_come_from_the_selected_identity(cx: &mut gpui::TestAppContext) {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
        };

        let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        let id = gpui::DisplayId::new(monitor.0 as u64);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        assert!(unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() });
        cx.simulate_display_added(id, None);
        let display = cx.read(|cx| cx.displays().into_iter().find(|display| display.id() == id));
        assert_eq!(
            monitor_rects(display.unwrap().as_ref()),
            Some((
                (
                    info.rcMonitor.left,
                    info.rcMonitor.top,
                    info.rcMonitor.right,
                    info.rcMonitor.bottom,
                ),
                (
                    info.rcWork.left,
                    info.rcWork.top,
                    info.rcWork.right,
                    info.rcWork.bottom,
                ),
            ))
        );
    }

    #[test]
    fn x11_capture_scale_uses_the_full_randr_desktop() {
        use poratake_daemon_common::geometry::{CaptureRect, DisplayInfo};

        let displays = [
            DisplayInfo {
                rect: CaptureRect {
                    x: -1920,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                primary: false,
            },
            DisplayInfo {
                rect: CaptureRect {
                    x: 0,
                    y: 0,
                    width: 2560,
                    height: 1440,
                },
                primary: true,
            },
        ];

        assert_eq!(x11_scale_for_width(2240.0, &displays), Some(2.0));
    }

    #[test]
    fn capture_scale_uses_the_selected_macos_display_id() {
        let scales = [(17, 1.0), (73, 2.0)];
        assert_eq!(scale_for_display_id(73, &scales), Some(2.0));
        assert_eq!(scale_for_display_id(99, &scales), None);
    }

    /// Nonsense from the platform must not produce a window placed off-screen.
    #[test]
    fn a_degenerate_rectangle_falls_back_to_the_full_bounds() {
        let display = bounds(0.0, 0.0, 1920.0, 1080.0);
        assert_eq!(inset_bounds(display, (0, 0, 0, 0), (0, 0, 0, 0)), display);
        assert_eq!(
            inset_bounds(display, (0, 0, 1920, 1080), (0, 0, 0, 0)),
            display,
            "a work area with no area at all is not usable"
        );
    }

    /// No taskbar at all leaves the bounds exactly as they were.
    #[test]
    fn an_unobstructed_display_is_unchanged() {
        let display = bounds(0.0, 0.0, 1920.0, 1080.0);
        assert_eq!(
            inset_bounds(display, (0, 0, 1920, 1080), (0, 0, 1920, 1080)),
            display
        );
    }

    #[test]
    fn appkit_menu_bar_and_bottom_dock_map_to_top_left_coordinates() {
        assert_eq!(
            appkit_visible_work_rect(
                (0, 0, 1440, 900),
                (0.0, 0.0, 1440.0, 900.0),
                (0.0, 50.0, 1440.0, 826.0),
            ),
            (0, 24, 1440, 850)
        );
    }
}
