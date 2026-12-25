use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use poratake_daemon_common::contract::{CameraPreviewRequest, MicrophoneTestRequest};

use crate::daemon::{DaemonHandle, EventSubscription};

#[derive(Default)]
struct MicLevelState {
    generation: u64,
    level: f32,
    segments: usize,
}

impl MicLevelState {
    fn reset(&mut self, generation: u64) {
        self.generation = generation;
        self.level = 0.0;
        self.segments = 0;
    }

    fn update(&mut self, generation: u64, next_level: f32) -> bool {
        if self.generation != generation {
            return false;
        }
        self.level = next_level;
        let next_bucket = crate::windows::settings::item_row::filled_segments(next_level, true);
        let changed = self.segments != next_bucket;
        self.segments = next_bucket;
        changed
    }
}

static MIC_LEVEL: Mutex<MicLevelState> = Mutex::new(MicLevelState {
    generation: 0,
    level: 0.0,
    segments: 0,
});
static MIC_ACTIVE: AtomicBool = AtomicBool::new(false);
static CAMERA_ACTIVE: AtomicBool = AtomicBool::new(false);
static MIC_GENERATION: AtomicU64 = AtomicU64::new(0);
static CAMERA_GENERATION: AtomicU64 = AtomicU64::new(0);
static MIC_LOCK: Mutex<()> = Mutex::new(());
static CAMERA_LOCK: Mutex<()> = Mutex::new(());
static MIC_WATCHER: Mutex<Option<EventSubscription>> = Mutex::new(None);

/// `(data as { level?: number })?.level ?? 0`, clamped -- the meter multiplies
/// this by its segment count, so a stray value out of range would overflow it.
pub fn decode_level(data: &serde_json::Value) -> f32 {
    data.get("level")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0)
        .clamp(0.0, 1.0) as f32
}

pub fn level() -> f32 {
    MIC_LEVEL.lock().unwrap_or_else(|e| e.into_inner()).level
}

pub fn mic_active() -> bool {
    MIC_ACTIVE.load(Ordering::Relaxed)
}

pub fn camera_active() -> bool {
    CAMERA_ACTIVE.load(Ordering::Relaxed)
}

#[cfg(test)]
pub(crate) fn set_active_for_test(mic: bool, camera: bool) {
    MIC_ACTIVE.store(mic, Ordering::Relaxed);
    CAMERA_ACTIVE.store(camera, Ordering::Relaxed);
}

fn clear_mic_watcher(generation: u64) {
    if let Ok(mut watcher) = MIC_WATCHER.lock() {
        watcher.take();
    }
    MIC_LEVEL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .reset(generation);
}

fn install_mic_watcher(daemon: &DaemonHandle, generation: u64) -> smol::channel::Receiver<()> {
    let (wake_tx, wake_rx) = smol::channel::bounded(1);
    let subscription = daemon.subscribe(std::sync::Arc::new(move |event, data| {
        if event != "media-devices:mic-level" {
            return;
        }
        if !MIC_ACTIVE.load(Ordering::Relaxed) {
            return;
        }
        let changed = MIC_LEVEL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .update(generation, decode_level(data));
        if changed {
            let _ = wake_tx.try_send(());
        }
    }));
    if let Ok(mut watcher) = MIC_WATCHER.lock() {
        *watcher = Some(subscription);
    }
    wake_rx
}

fn notify_settings_window(cx: &mut gpui::App) {
    if let Some(handle) =
        crate::windows::registry::handle(crate::windows::registry::WindowKind::Settings, cx)
    {
        let _ = handle.update(cx, |_, window, _| window.refresh());
    }
}

pub fn start_mic_test(
    daemon: &DaemonHandle,
    device_id: Option<&str>,
    device_name: Option<&str>,
    cx: &mut gpui::App,
) {
    if !crate::system::permissions::ensure_access(
        crate::system::permissions::Device::Microphone,
        cx,
    ) {
        return;
    }
    let generation = MIC_GENERATION
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1);
    MIC_LEVEL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .reset(generation);
    MIC_ACTIVE.store(true, Ordering::Relaxed);
    let wake_rx = install_mic_watcher(daemon, generation);
    cx.spawn(async move |cx| {
        while wake_rx.recv().await.is_ok() {
            if MIC_GENERATION.load(Ordering::Acquire) != generation
                || !MIC_ACTIVE.load(Ordering::Relaxed)
            {
                break;
            }
            cx.update(notify_settings_window);
        }
    })
    .detach();
    let request = MicrophoneTestRequest {
        device_id: device_id.map(str::to_owned),
        device_name: device_name.map(str::to_owned),
    };
    let daemon = daemon.clone();
    cx.spawn(async move |cx| {
        let failed = cx
            .background_executor()
            .spawn(async move {
                let _guard = MIC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                if MIC_GENERATION.load(Ordering::Acquire) != generation {
                    return false;
                }
                if let Err(error) = daemon.media_devices().start_mic_test(&request) {
                    eprintln!("[devices] startMicTest failed: {error}");
                    return true;
                }
                false
            })
            .await;
        if failed && MIC_GENERATION.load(Ordering::Acquire) == generation {
            MIC_ACTIVE.store(false, Ordering::Relaxed);
            clear_mic_watcher(generation);
            cx.update(notify_settings_window);
        }
    })
    .detach();
}

pub fn stop_mic_test(daemon: &DaemonHandle) {
    let generation = MIC_GENERATION
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1);
    let was_active = MIC_ACTIVE.swap(false, Ordering::Relaxed);
    clear_mic_watcher(generation);
    if !was_active {
        return;
    }
    let daemon = daemon.clone();
    std::thread::Builder::new()
        .name("poratake-stop-mic-test".into())
        .spawn(move || {
            let _guard = MIC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            if MIC_GENERATION.load(Ordering::Acquire) != generation {
                return;
            }
            if let Err(error) = daemon.media_devices().stop_mic_test() {
                eprintln!("[devices] stopMicTest failed: {error}");
            }
        })
        .ok();
}

pub fn start_camera_test(
    daemon: &DaemonHandle,
    device_id: Option<&str>,
    device_name: Option<&str>,
    flipped: bool,
    cx: &mut gpui::App,
) {
    if !crate::system::permissions::ensure_access(crate::system::permissions::Device::Camera, cx) {
        return;
    }
    let generation = CAMERA_GENERATION
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1);
    CAMERA_ACTIVE.store(true, Ordering::Relaxed);
    let request = camera_preview_request(device_id, device_name, flipped);
    let daemon = daemon.clone();
    cx.spawn(async move |cx| {
        let failed = cx
            .background_executor()
            .spawn(async move {
                let _guard = CAMERA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                if CAMERA_GENERATION.load(Ordering::Acquire) != generation {
                    return false;
                }
                if let Err(error) = daemon.camera_preview().show(&request) {
                    eprintln!("[devices] camera-preview show failed: {error}");
                    return true;
                }
                false
            })
            .await;
        if failed && CAMERA_GENERATION.load(Ordering::Acquire) == generation {
            CAMERA_ACTIVE.store(false, Ordering::Relaxed);
            cx.update(notify_settings_window);
        }
    })
    .detach();
}

fn camera_preview_request(
    device_id: Option<&str>,
    device_name: Option<&str>,
    flipped: bool,
) -> CameraPreviewRequest {
    CameraPreviewRequest {
        device_id: device_id.map(str::to_owned),
        device_name: device_name.map(str::to_owned),
        flipped: Some(flipped),
        ..CameraPreviewRequest::default()
    }
}

pub fn stop_camera_test(daemon: &DaemonHandle) {
    let generation = CAMERA_GENERATION
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1);
    if !CAMERA_ACTIVE.swap(false, Ordering::Relaxed) {
        return;
    }
    let daemon = daemon.clone();
    std::thread::Builder::new()
        .name("poratake-stop-camera-test".into())
        .spawn(move || {
            let _guard = CAMERA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            if CAMERA_GENERATION.load(Ordering::Acquire) != generation {
                return;
            }
            if let Err(error) = daemon.camera_preview().hide() {
                eprintln!("[devices] camera-preview hide failed: {error}");
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_missing_or_out_of_range_level_reads_as_something_the_meter_can_use() {
        assert_eq!(decode_level(&json!({})), 0.0);
        assert_eq!(decode_level(&json!({ "level": 0.5 })), 0.5);
        assert_eq!(decode_level(&json!({ "level": 4.0 })), 1.0);
        assert_eq!(decode_level(&json!({ "level": -1.0 })), 0.0);
        assert_eq!(decode_level(&json!({ "level": "loud" })), 0.0);
    }

    #[test]
    fn the_level_survives_the_atomic() {
        let mut state = MicLevelState::default();
        for value in [0.0f32, 0.125, 0.5, 1.0] {
            state.update(0, value);
            assert_eq!(state.level, value);
        }
    }

    #[test]
    fn mic_level_notifies_only_when_quantized_segment_changes_for_current_generation() {
        let mut state = MicLevelState::default();
        state.reset(2);
        assert!(!state.update(1, 0.9));
        assert_eq!(state.level, 0.0);
        assert!(!state.update(2, 0.0));
        assert!(state.update(2, 0.5));
        assert!(!state.update(2, 0.51));
        assert!(state.update(2, 0.52));
    }

    #[test]
    fn camera_test_forwards_the_selected_device() {
        assert_eq!(
            serde_json::to_value(camera_preview_request(
                Some("camera-id"),
                Some("External Camera"),
                true,
            ))
            .expect("camera preview request"),
            json!({
                "deviceId": "camera-id",
                "deviceName": "External Camera",
                "flipped": true,
            })
        );
    }
}
