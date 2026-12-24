include!("capabilities.generated.rs");

pub fn is_supported(feature: Feature) -> bool {
    #[cfg(target_os = "macos")]
    return MACOS_FEATURES.contains(&feature);
    #[cfg(target_os = "windows")]
    return WINDOWS_FEATURES.contains(&feature);
    #[cfg(target_os = "linux")]
    return match crate::system::linux_session::current() {
        crate::system::linux_session::LinuxSession::X11 => {
            x11_supported(feature, crate::system::linux_session::capabilities)
        }
        crate::system::linux_session::LinuxSession::Wayland => {
            wayland_supported(feature, crate::system::linux_session::capabilities)
        }
        crate::system::linux_session::LinuxSession::Headless => {
            HEADLESS_FEATURES.contains(&feature)
        }
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    false
}

#[cfg(target_os = "linux")]
fn wayland_supported(
    feature: Feature,
    probes: impl FnOnce() -> crate::system::linux_session::LinuxCapabilities,
) -> bool {
    if !LINUX_WAYLAND_FEATURES.contains(&feature) {
        return false;
    }
    if matches!(
        feature,
        Feature::Print | Feature::VideoEditor | Feature::Transcription | Feature::CaptureSound
    ) {
        return true;
    }
    let capabilities = probes();
    if !capabilities.screen_cast {
        return false;
    }
    if matches!(
        feature,
        Feature::ScreenshotWindow | Feature::InstantReplayActiveWindow
    ) && !capabilities.wayland_window_capture
    {
        return false;
    }
    runtime_dependency(feature).is_none_or(|met| met(&capabilities))
}

/// X11 capture reaches the daemon's native X11 paths, but recording also
/// needs an H.264-capable FFmpeg, which minimal distributions may not ship.
/// The encoder verdict is a closure so routine feature checks never pay for
/// the probe subprocess.
#[cfg(target_os = "linux")]
fn x11_supported(
    feature: Feature,
    probes: impl FnOnce() -> crate::system::linux_session::LinuxCapabilities,
) -> bool {
    if !LINUX_X11_FEATURES.contains(&feature) {
        return false;
    }
    runtime_dependency(feature).is_none_or(|met| met(&probes()))
}

#[cfg(target_os = "linux")]
fn runtime_dependency(
    feature: Feature,
) -> Option<fn(&crate::system::linux_session::LinuxCapabilities) -> bool> {
    match feature {
        Feature::Recording | Feature::InstantReplay | Feature::InstantReplayActiveWindow => {
            Some(|capabilities| capabilities.ffmpeg_encoder)
        }
        Feature::Ocr => Some(|capabilities| capabilities.ocr_engine),
        _ => None,
    }
}

pub fn has_native_daemon() -> bool {
    cfg!(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux"
    ))
}

pub fn global_shortcuts_supported() -> bool {
    #[cfg(target_os = "linux")]
    return match crate::system::linux_session::current() {
        crate::system::linux_session::LinuxSession::X11 => true,
        crate::system::linux_session::LinuxSession::Wayland => {
            crate::system::linux_session::capabilities().global_shortcuts
        }
        crate::system::linux_session::LinuxSession::Headless => false,
    };
    #[cfg(not(target_os = "linux"))]
    true
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::system::linux_session::LinuxCapabilities;

    fn probes(
        screen_cast: bool,
        ffmpeg_encoder: bool,
        ocr_engine: bool,
    ) -> impl FnOnce() -> LinuxCapabilities {
        move || LinuxCapabilities {
            screen_cast,
            ffmpeg_encoder,
            ocr_engine,
            global_shortcuts: false,
            wayland_window_capture: false,
        }
    }

    fn window_probes(
        screen_cast: bool,
        wayland_window_capture: bool,
    ) -> impl FnOnce() -> LinuxCapabilities {
        move || LinuxCapabilities {
            screen_cast,
            ffmpeg_encoder: false,
            ocr_engine: false,
            global_shortcuts: false,
            wayland_window_capture,
        }
    }

    fn unprobed() -> LinuxCapabilities {
        panic!("this feature must not wait for a runtime probe")
    }

    #[test]
    fn linux_capabilities_match_the_session_backends() {
        assert!(LINUX_X11_FEATURES.contains(&Feature::ScreenshotWindow));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::ScreenshotWindow));
        assert!(wayland_supported(
            Feature::ScreenshotWindow,
            window_probes(true, true)
        ));
        assert!(!wayland_supported(
            Feature::ScreenshotWindow,
            window_probes(true, false)
        ));
        assert!(!wayland_supported(
            Feature::ScreenshotWindow,
            window_probes(false, true)
        ));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::ScreenshotScreen));
        assert!(LINUX_X11_FEATURES.contains(&Feature::QrCode));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::QrCode));
        assert!(LINUX_X11_FEATURES.contains(&Feature::TimerCapture));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::TimerCapture));
        assert!(LINUX_X11_FEATURES.contains(&Feature::ScrollCapture));
        assert!(!LINUX_WAYLAND_FEATURES.contains(&Feature::ScrollCapture));
        assert!(LINUX_X11_FEATURES.contains(&Feature::FreezeScreen));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::FreezeScreen));
        assert!(LINUX_X11_FEATURES.contains(&Feature::DisplaySelector));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::DisplaySelector));
        assert!(LINUX_X11_FEATURES.contains(&Feature::ColorPicker));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::ColorPicker));
        assert!(LINUX_X11_FEATURES.contains(&Feature::Print));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::Print));
        assert!(LINUX_X11_FEATURES.contains(&Feature::DesktopWallpaper));
        assert!(!LINUX_WAYLAND_FEATURES.contains(&Feature::DesktopWallpaper));
        assert!(wayland_supported(
            Feature::ScreenshotArea,
            probes(true, false, false)
        ));
        assert!(!wayland_supported(
            Feature::ScreenshotArea,
            probes(false, false, false)
        ));
        assert!(wayland_supported(Feature::Print, unprobed));
        assert!(wayland_supported(
            Feature::Recording,
            probes(true, true, true)
        ));
        assert!(!wayland_supported(
            Feature::Recording,
            probes(true, false, true)
        ));
        assert!(!wayland_supported(
            Feature::Recording,
            probes(false, true, true)
        ));
        assert!(!wayland_supported(
            Feature::Recording,
            probes(false, false, false)
        ));
        assert!(wayland_supported(Feature::VideoEditor, unprobed));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::VideoEditor));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::Recording));
        assert!(LINUX_X11_FEATURES.contains(&Feature::VideoEditor));
        assert!(LINUX_X11_FEATURES.contains(&Feature::Transcription));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::Transcription));
        assert!(wayland_supported(Feature::Transcription, unprobed));
        assert!(x11_supported(Feature::Transcription, unprobed));
        assert!(x11_supported(
            Feature::Recording,
            probes(false, true, false)
        ));
        assert!(!x11_supported(
            Feature::Recording,
            probes(true, false, true)
        ));
        assert!(x11_supported(Feature::Print, unprobed));
    }

    #[test]
    fn capture_sound_is_available_without_runtime_probes() {
        assert!(wayland_supported(Feature::CaptureSound, unprobed));
        assert!(x11_supported(Feature::CaptureSound, unprobed));
    }

    #[test]
    fn ocr_requires_a_resolvable_engine_on_every_linux_session() {
        assert!(LINUX_X11_FEATURES.contains(&Feature::Ocr));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::Ocr));
        assert!(x11_supported(Feature::Ocr, probes(false, false, true)));
        assert!(!x11_supported(Feature::Ocr, probes(true, true, false)));
        assert!(wayland_supported(Feature::Ocr, probes(true, false, true)));
        assert!(!wayland_supported(Feature::Ocr, probes(false, false, true)));
        assert!(!wayland_supported(Feature::Ocr, probes(true, true, false)));
        assert!(!HEADLESS_FEATURES.contains(&Feature::Ocr));
    }

    #[test]
    fn instant_replay_matches_recording_dependencies_on_linux_sessions() {
        assert!(LINUX_X11_FEATURES.contains(&Feature::InstantReplay));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::InstantReplay));
        assert!(!HEADLESS_FEATURES.contains(&Feature::InstantReplay));
        assert!(x11_supported(
            Feature::InstantReplay,
            probes(false, true, false)
        ));
        assert!(!x11_supported(
            Feature::InstantReplay,
            probes(true, false, true)
        ));
        assert!(wayland_supported(
            Feature::InstantReplay,
            probes(true, true, false)
        ));
        assert!(!wayland_supported(
            Feature::InstantReplay,
            probes(true, false, true)
        ));
        assert!(!wayland_supported(
            Feature::InstantReplay,
            probes(false, true, true)
        ));
        assert!(!wayland_supported(
            Feature::InstantReplay,
            probes(false, false, false)
        ));
        assert!(LINUX_X11_FEATURES.contains(&Feature::InstantReplayActiveWindow));
        assert!(LINUX_WAYLAND_FEATURES.contains(&Feature::InstantReplayActiveWindow));
        assert!(!HEADLESS_FEATURES.contains(&Feature::InstantReplayActiveWindow));
        assert!(wayland_supported(
            Feature::InstantReplayActiveWindow,
            || {
                LinuxCapabilities {
                    screen_cast: true,
                    ffmpeg_encoder: true,
                    ocr_engine: false,
                    global_shortcuts: false,
                    wayland_window_capture: true,
                }
            }
        ));
        assert!(!wayland_supported(
            Feature::InstantReplayActiveWindow,
            || {
                LinuxCapabilities {
                    screen_cast: true,
                    ffmpeg_encoder: true,
                    ocr_engine: false,
                    global_shortcuts: false,
                    wayland_window_capture: false,
                }
            }
        ));
        assert!(!wayland_supported(
            Feature::InstantReplayActiveWindow,
            || {
                LinuxCapabilities {
                    screen_cast: true,
                    ffmpeg_encoder: false,
                    ocr_engine: false,
                    global_shortcuts: false,
                    wayland_window_capture: true,
                }
            }
        ));
        assert!(!wayland_supported(
            Feature::InstantReplayActiveWindow,
            || {
                LinuxCapabilities {
                    screen_cast: false,
                    ffmpeg_encoder: true,
                    ocr_engine: false,
                    global_shortcuts: false,
                    wayland_window_capture: true,
                }
            }
        ));
        assert!(x11_supported(
            Feature::InstantReplayActiveWindow,
            probes(false, true, false)
        ));
        assert!(!x11_supported(
            Feature::InstantReplayActiveWindow,
            probes(true, false, true)
        ));
    }
}

#[cfg(all(test, any(target_os = "macos", windows)))]
#[test]
fn capture_sound_is_available_on_macos_and_windows() {
    assert!(is_supported(Feature::CaptureSound));
    assert!(is_supported(Feature::InstantReplay));
}
