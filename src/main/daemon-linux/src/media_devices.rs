use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
#[cfg(feature = "wayland")]
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;
#[cfg(feature = "wayland")]
use std::time::{Duration, Instant};

use poratake_daemon_common::contract::{
    MEDIA_DEVICES_MODULE, MediaDevice, MediaDeviceKind, MediaDeviceListRequest, MediaDevicesMethod,
    MicrophoneTestRequest,
};
#[cfg(feature = "wayland")]
use poratake_daemon_common::protocol::send_event;
use poratake_daemon_common::protocol::{Request, params};
use poratake_daemon_common::router::{Module, Reply, method_not_found};
use serde_json::{Value, json};

#[cfg(feature = "wayland")]
const MIC_LEVEL_EVENT: &str = "media-devices:mic-level";
#[cfg(feature = "wayland")]
const MIC_LEVEL_INTERVAL: Duration = Duration::from_millis(50);
#[cfg(any(feature = "wayland", test))]
const MIC_LEVEL_FLOOR_DB: f32 = 60.0;
#[cfg(feature = "wayland")]
const MIC_START_TIMEOUT: Duration = Duration::from_secs(3);
const VIDEO4LINUX_SYSFS: &str = "/sys/class/video4linux";
const DEV_DIR: &str = "/dev";

pub struct MediaDevicesModule {
    mic_test: Option<MicLevelSession>,
}

impl MediaDevicesModule {
    pub fn new() -> Self {
        Self { mic_test: None }
    }

    fn stop_mic_test_session(&mut self) {
        if let Some(mut session) = self.mic_test.take() {
            session.stop();
        }
    }
}

impl Drop for MediaDevicesModule {
    fn drop(&mut self) {
        self.stop_mic_test_session();
    }
}

impl Module for MediaDevicesModule {
    fn name(&self) -> &'static str {
        MEDIA_DEVICES_MODULE
    }

    fn handle(&mut self, request: &Request) -> Reply {
        match MediaDevicesMethod::parse(&request.method) {
            Some(MediaDevicesMethod::List) => {
                let filter = match request.params.as_ref() {
                    Some(raw) if !raw.is_empty() => {
                        match params::<MediaDeviceListRequest>(request) {
                            Ok(parsed) => parsed.kinds,
                            Err(error) => return Reply::Now(Err(error)),
                        }
                    }
                    _ => Vec::new(),
                };
                let (want_microphones, want_cameras) = list_kinds(&filter);
                Reply::Now(Ok(Some(list_devices(want_microphones, want_cameras))))
            }
            Some(MediaDevicesMethod::StartMicTest) => {
                let device_id = match request.params.as_ref() {
                    Some(raw) if !raw.is_empty() => {
                        match params::<MicrophoneTestRequest>(request) {
                            Ok(parsed) => parsed.device_id.filter(|id| !id.trim().is_empty()),
                            Err(error) => return Reply::Now(Err(error)),
                        }
                    }
                    _ => None,
                };
                self.stop_mic_test_session();
                match MicLevelSession::start(device_id) {
                    Ok(session) => {
                        self.mic_test = Some(session);
                        Reply::Now(Ok(Some(json!({ "running": true }))))
                    }
                    Err(message) => Reply::Now(Err(("MIC_TEST_ERROR".into(), message))),
                }
            }
            Some(MediaDevicesMethod::StopMicTest) => {
                self.stop_mic_test_session();
                Reply::Now(Ok(Some(json!({ "running": false }))))
            }
            None => method_not_found(&request.method),
        }
    }
}

fn list_kinds(kinds: &[MediaDeviceKind]) -> (bool, bool) {
    if kinds.is_empty() {
        return (true, true);
    }
    (
        kinds.contains(&MediaDeviceKind::Microphone),
        kinds.contains(&MediaDeviceKind::Camera),
    )
}

fn list_devices(want_microphones: bool, want_cameras: bool) -> Value {
    let mut payload = serde_json::Map::new();
    let pw = pipewire_snapshot(want_microphones, want_cameras);

    if want_microphones {
        let (microphones, default_mic) = resolve_microphones(&pw);
        payload.insert("microphones".into(), json!(microphones));
        if let Some(default_id) = default_mic {
            payload.insert("defaultMicrophoneId".into(), json!(default_id));
        }
    }

    if want_cameras {
        let cameras = resolve_cameras(&pw);
        let default_camera = cameras.first().map(|device| device.id.clone());
        payload.insert("cameras".into(), json!(cameras));
        if let Some(default_id) = default_camera {
            payload.insert("defaultCameraId".into(), json!(default_id));
        }
    }

    Value::Object(payload)
}

#[derive(Default)]
struct PipeWireSnapshot {
    microphones: Vec<MediaDevice>,
    default_microphone: Option<String>,
    cameras: Vec<PipeWireCamera>,
}

struct PipeWireCamera {
    device: MediaDevice,
    v4l2_path: Option<String>,
}

fn resolve_microphones(pw: &PipeWireSnapshot) -> (Vec<MediaDevice>, Option<String>) {
    let mut devices = Vec::new();
    let mut seen = BTreeSet::new();
    for mic in &pw.microphones {
        if seen.insert(mic.id.clone()) {
            devices.push(mic.clone());
        }
    }
    let mut default_id = pw.default_microphone.clone();
    if devices.is_empty() {
        let pactl_mics = pactl_microphones();
        for mic in pactl_mics {
            if seen.insert(mic.id.clone()) {
                devices.push(mic);
            }
        }
    }
    if default_id.is_none() {
        default_id = pactl_default_source().filter(|id| devices.iter().any(|mic| mic.id == *id));
    }
    if default_id.is_none() {
        default_id = devices.first().map(|mic| mic.id.clone());
    }
    (devices, default_id)
}

fn resolve_cameras(pw: &PipeWireSnapshot) -> Vec<MediaDevice> {
    let mut cameras = discover_v4l2_cameras_in(Path::new(VIDEO4LINUX_SYSFS), Path::new(DEV_DIR));
    let mut seen: BTreeSet<String> = cameras.iter().map(|cam| cam.id.clone()).collect();
    for pw_cam in &pw.cameras {
        if let Some(path) = pw_cam.v4l2_path.as_ref()
            && seen.contains(path)
        {
            continue;
        }
        if seen.insert(pw_cam.device.id.clone()) {
            cameras.push(pw_cam.device.clone());
        }
    }
    cameras
}

pub(crate) fn available_cameras() -> Vec<MediaDevice> {
    resolve_cameras(&pipewire_snapshot(false, true))
}

fn discover_v4l2_cameras_in(sys_root: &Path, dev_root: &Path) -> Vec<MediaDevice> {
    let Ok(entries) = std::fs::read_dir(sys_root) else {
        return Vec::new();
    };
    let mut candidates: Vec<(u32, MediaDevice)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(index_suffix) = name_str.strip_prefix("video") else {
            continue;
        };
        let Ok(node_number) = index_suffix.parse::<u32>() else {
            continue;
        };
        let sys_node = entry.path();
        let dev_node = dev_root.join(name_str);
        if !dev_node.exists() {
            continue;
        }
        let dev_index = std::fs::read_to_string(sys_node.join("index"))
            .ok()
            .and_then(|value| value.trim().parse::<u32>().ok());
        if matches!(dev_index, Some(index) if index != 0) {
            continue;
        }
        let label = std::fs::read_to_string(sys_node.join("name"))
            .ok()
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| name_str.to_string());
        candidates.push((
            node_number,
            MediaDevice {
                id: dev_node.to_string_lossy().into_owned(),
                label,
            },
        ));
    }
    candidates.sort_by_key(|(number, _)| *number);
    candidates.into_iter().map(|(_, device)| device).collect()
}

fn pactl_microphones() -> Vec<MediaDevice> {
    let Ok(output) = Command::new("pactl").args(["list", "sources"]).output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_pactl_sources(&String::from_utf8_lossy(&output.stdout))
}

fn parse_pactl_sources(output: &str) -> Vec<MediaDevice> {
    let mut devices = Vec::new();
    let mut current_name: Option<String> = None;
    let mut current_desc: Option<String> = None;
    let mut is_monitor = false;

    let flush =
        |name: Option<String>, desc: Option<String>, monitor: bool, out: &mut Vec<MediaDevice>| {
            if monitor {
                return;
            }
            let Some(id) = name.filter(|id| !id.is_empty() && !id.ends_with(".monitor")) else {
                return;
            };
            let label = desc.filter(|d| !d.is_empty()).unwrap_or_else(|| id.clone());
            out.push(MediaDevice { id, label });
        };

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Source #") {
            flush(
                current_name.take(),
                current_desc.take(),
                is_monitor,
                &mut devices,
            );
            is_monitor = false;
            continue;
        }
        if let Some(value) = trimmed.strip_prefix("Name:") {
            current_name = Some(value.trim().to_string());
        } else if let Some(value) = trimmed.strip_prefix("Description:") {
            current_desc = Some(value.trim().to_string());
        } else if trimmed.starts_with("Monitor of Sink:") {
            let value = trimmed
                .strip_prefix("Monitor of Sink:")
                .map(str::trim)
                .unwrap_or("");
            if !value.is_empty() && value != "n/a" {
                is_monitor = true;
            }
        }
    }
    flush(current_name, current_desc, is_monitor, &mut devices);
    devices
}

fn pactl_default_source() -> Option<String> {
    let output = Command::new("pactl").arg("info").output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_pactl_default_source(&String::from_utf8_lossy(&output.stdout))
}

fn parse_pactl_default_source(info: &str) -> Option<String> {
    info.lines()
        .find_map(|line| line.strip_prefix("Default Source:"))
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.ends_with(".monitor"))
        .map(str::to_string)
}

#[cfg(any(feature = "wayland", test))]
fn parse_default_source_json(raw: &str) -> Option<String> {
    let value: Value = serde_json::from_str(raw).ok()?;
    value
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

#[cfg(any(feature = "wayland", test))]
fn normalized_rms_level(sum: f64, count: u64) -> f32 {
    if count == 0 {
        return 0.0;
    }
    let rms = (sum / count as f64).sqrt() as f32;
    let db = 20.0 * rms.max(0.0001).log10();
    ((db + MIC_LEVEL_FLOOR_DB) / MIC_LEVEL_FLOOR_DB).clamp(0.0, 1.0)
}

#[cfg(test)]
fn rms_level_from_f32_samples(samples: &[f32]) -> f32 {
    let mut sum = 0.0_f64;
    let mut count = 0_u64;
    for &sample in samples {
        if sample.is_finite() {
            sum += f64::from(sample) * f64::from(sample);
            count = count.saturating_add(1);
        }
    }
    normalized_rms_level(sum, count)
}

#[cfg(feature = "wayland")]
struct LevelWindow {
    sum: f64,
    count: u64,
    last_emit: Instant,
}

#[cfg(feature = "wayland")]
impl LevelWindow {
    fn new() -> Self {
        Self {
            sum: 0.0,
            count: 0,
            last_emit: Instant::now(),
        }
    }

    fn push_f32_le_bytes(&mut self, bytes: &[u8]) {
        for &chunk in bytes.as_chunks::<4>().0 {
            let sample = f32::from_le_bytes(chunk);
            if sample.is_finite() {
                self.sum += f64::from(sample) * f64::from(sample);
                self.count = self.count.saturating_add(1);
            }
        }
        self.emit_if_due();
    }

    fn emit_if_due(&mut self) {
        if self.count == 0 || self.last_emit.elapsed() < MIC_LEVEL_INTERVAL {
            return;
        }
        let level = normalized_rms_level(self.sum, self.count);
        send_event(MIC_LEVEL_EVENT, Some(json!({ "level": level })));
        self.sum = 0.0;
        self.count = 0;
        self.last_emit = Instant::now();
    }
}

#[cfg(feature = "wayland")]
fn pipewire_snapshot(want_microphones: bool, want_cameras: bool) -> PipeWireSnapshot {
    use std::cell::RefCell;
    use std::rc::Rc;

    if !want_microphones && !want_cameras {
        return PipeWireSnapshot::default();
    }
    pipewire::init();
    let Ok(main_loop) = pipewire::main_loop::MainLoopRc::new(None) else {
        return PipeWireSnapshot::default();
    };
    let Ok(context) = pipewire::context::ContextRc::new(&main_loop, None) else {
        return PipeWireSnapshot::default();
    };
    let Ok(core) = context.connect_rc(None) else {
        return PipeWireSnapshot::default();
    };
    let Ok(registry) = core.get_registry_rc() else {
        return PipeWireSnapshot::default();
    };

    let snapshot = Rc::new(RefCell::new(PipeWireSnapshot::default()));
    let default_metadata = Rc::new(RefCell::new(Vec::new()));
    let pending_sync = Rc::new(RefCell::new(0i32));
    let done = Rc::new(std::cell::Cell::new(false));

    let snapshot_reg = snapshot.clone();
    let metadata_list = default_metadata.clone();
    let registry_ref = registry.clone();
    let _reg_listener = registry
        .add_listener_local()
        .global(move |global| {
            let Some(props) = global.props else {
                return;
            };
            match global.type_ {
                pipewire::types::ObjectType::Node => {
                    let media_class = props.get(*pipewire::keys::MEDIA_CLASS).unwrap_or("");
                    if want_microphones
                        && matches!(media_class, "Audio/Source" | "Audio/Source/Virtual")
                    {
                        let id = props
                            .get(*pipewire::keys::NODE_NAME)
                            .map(str::to_string)
                            .unwrap_or_else(|| global.id.to_string());
                        let label = props
                            .get(*pipewire::keys::NODE_DESCRIPTION)
                            .or_else(|| props.get(*pipewire::keys::NODE_NICK))
                            .or_else(|| props.get(*pipewire::keys::NODE_NAME))
                            .unwrap_or(&id)
                            .to_string();
                        snapshot_reg
                            .borrow_mut()
                            .microphones
                            .push(MediaDevice { id, label });
                    } else if want_cameras && media_class == "Video/Source" {
                        let role = props.get(*pipewire::keys::MEDIA_ROLE).unwrap_or("");
                        if role == "Screen" {
                            return;
                        }
                        let v4l2_path = props.get("api.v4l2.path").map(str::to_string);
                        let id = v4l2_path
                            .clone()
                            .or_else(|| props.get(*pipewire::keys::NODE_NAME).map(str::to_string))
                            .unwrap_or_else(|| global.id.to_string());
                        let label = props
                            .get(*pipewire::keys::NODE_DESCRIPTION)
                            .or_else(|| props.get(*pipewire::keys::NODE_NICK))
                            .or_else(|| props.get(*pipewire::keys::NODE_NAME))
                            .unwrap_or(&id)
                            .to_string();
                        snapshot_reg.borrow_mut().cameras.push(PipeWireCamera {
                            device: MediaDevice { id, label },
                            v4l2_path,
                        });
                    }
                }
                pipewire::types::ObjectType::Metadata
                    if want_microphones && props.get("metadata.name") == Some("default") =>
                {
                    if let Ok(metadata) =
                        registry_ref.bind::<pipewire::metadata::Metadata, _>(global)
                    {
                        let snapshot_meta = snapshot_reg.clone();
                        let listener = metadata
                            .add_listener_local()
                            .property(move |_, key, _, value| {
                                if matches!(
                                    key,
                                    Some("default.audio.source")
                                        | Some("default.configured.audio.source")
                                ) && let Some(raw) = value
                                    && let Some(name) = parse_default_source_json(raw)
                                {
                                    let mut guard = snapshot_meta.borrow_mut();
                                    if key == Some("default.audio.source")
                                        || guard.default_microphone.is_none()
                                    {
                                        guard.default_microphone = Some(name);
                                    }
                                }
                                0
                            })
                            .register();
                        metadata_list.borrow_mut().push((metadata, listener));
                    }
                }
                _ => {}
            }
        })
        .register();

    let done_core = done.clone();
    let loop_core = main_loop.clone();
    let done_err = done.clone();
    let loop_err = main_loop.clone();
    let sync_seq = pending_sync.clone();
    let core_sync = core.clone();
    let phase = Rc::new(std::cell::Cell::new(0u8));
    let _core_listener = core
        .add_listener_local()
        .done(move |id, seq| {
            if id != pipewire::core::PW_ID_CORE || seq.raw() != *sync_seq.borrow() {
                return;
            }
            if phase.get() == 0 {
                phase.set(1);
                if let Ok(next) = core_sync.sync(1) {
                    *sync_seq.borrow_mut() = next.raw();
                    return;
                }
            }
            done_core.set(true);
            loop_core.quit();
        })
        .error(move |_, _, _, _| {
            done_err.set(true);
            loop_err.quit();
        })
        .register();

    if let Ok(seq) = core.sync(0) {
        *pending_sync.borrow_mut() = seq.raw();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !done.get() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            main_loop
                .loop_()
                .iterate(remaining.min(Duration::from_millis(100)));
        }
    }

    drop(_core_listener);
    drop(_reg_listener);
    default_metadata.borrow_mut().clear();
    Rc::try_unwrap(snapshot)
        .map(RefCell::into_inner)
        .unwrap_or_default()
}

#[cfg(not(feature = "wayland"))]
fn pipewire_snapshot(_want_microphones: bool, _want_cameras: bool) -> PipeWireSnapshot {
    PipeWireSnapshot::default()
}

struct MicLevelSession {
    #[cfg(feature = "wayland")]
    quit: pipewire::channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl MicLevelSession {
    #[cfg(feature = "wayland")]
    fn start(device_id: Option<String>) -> Result<Self, String> {
        let (quit, quit_requests) = pipewire::channel::channel::<()>();
        let (ready_tx, ready_rx) = sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("linux-mic-test".into())
            .spawn(move || run_mic_test_loop(device_id, quit_requests, ready_tx))
            .map_err(|error| format!("Failed to start microphone test: {error}"))?;
        match ready_rx.recv_timeout(MIC_START_TIMEOUT) {
            Ok(Ok(())) => Ok(Self {
                quit,
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = quit.send(());
                let _ = thread.join();
                Err("Microphone stream timed out".into())
            }
        }
    }

    #[cfg(not(feature = "wayland"))]
    fn start(_device_id: Option<String>) -> Result<Self, String> {
        Err("PipeWire support is not enabled in this build".into())
    }

    fn stop(&mut self) {
        #[cfg(feature = "wayland")]
        let _ = self.quit.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(feature = "wayland")]
fn run_mic_test_loop(
    device_id: Option<String>,
    quit_requests: pipewire::channel::Receiver<()>,
    ready: SyncSender<Result<(), String>>,
) {
    use pipewire::properties::properties;
    use pipewire::spa;
    use pipewire::spa::param::ParamType;
    use pipewire::spa::param::audio::{AudioFormat, AudioInfoRaw};
    use pipewire::spa::param::format::{MediaSubtype, MediaType};
    use pipewire::spa::param::format_utils::parse_format;
    use pipewire::spa::pod::{Pod, Value, serialize::PodSerializer};
    use pipewire::spa::utils::{Direction, SpaTypes};
    use pipewire::stream::{StreamBox, StreamFlags, StreamState};

    pipewire::init();
    let Ok(main_loop) = pipewire::main_loop::MainLoopRc::new(None) else {
        let _ = ready.send(Err("Could not create PipeWire main loop".into()));
        return;
    };
    let Ok(context) = pipewire::context::ContextRc::new(&main_loop, None) else {
        let _ = ready.send(Err("Could not create PipeWire context".into()));
        return;
    };
    let Ok(core) = context.connect_rc(None) else {
        let _ = ready.send(Err("Could not connect to PipeWire daemon".into()));
        return;
    };

    let mut props = properties! {
        *pipewire::keys::MEDIA_TYPE => "Audio",
        *pipewire::keys::MEDIA_CATEGORY => "Capture",
        *pipewire::keys::MEDIA_ROLE => "Communication",
    };
    if let Some(target) = device_id {
        props.insert("target.object", target);
    }

    let stream = match StreamBox::new(&core, "poratake-mic-test", props) {
        Ok(stream) => stream,
        Err(error) => {
            let _ = ready.send(Err(format!(
                "Could not create PipeWire audio stream: {error}"
            )));
            return;
        }
    };

    struct MicStreamData {
        window: LevelWindow,
        ready: Option<SyncSender<Result<(), String>>>,
        main_loop: pipewire::main_loop::MainLoopRc,
        format: AudioInfoRaw,
    }

    let data = MicStreamData {
        window: LevelWindow::new(),
        ready: Some(ready),
        main_loop: main_loop.clone(),
        format: AudioInfoRaw::new(),
    };

    let _listener = match stream
        .add_local_listener_with_user_data(data)
        .state_changed(|_, user_data, _, state| match state {
            StreamState::Streaming => {
                if let Some(tx) = user_data.ready.take() {
                    let _ = tx.send(Ok(()));
                }
            }
            StreamState::Error(reason) => {
                if let Some(tx) = user_data.ready.take() {
                    let _ = tx.send(Err(format!("Microphone stream failed: {reason}")));
                }
                user_data.main_loop.quit();
            }
            StreamState::Unconnected => {
                if let Some(tx) = user_data.ready.take() {
                    let _ = tx.send(Err("Microphone stream disconnected".into()));
                }
                user_data.main_loop.quit();
            }
            StreamState::Connecting | StreamState::Paused => {}
        })
        .param_changed(|_, user_data, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != ParamType::Format.as_raw() {
                return;
            }
            if let Ok((MediaType::Audio, MediaSubtype::Raw)) = parse_format(param) {
                let _ = user_data.format.parse(param);
            }
        })
        .process(|stream, user_data| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let datas = buffer.datas_mut();
            let Some(data) = datas.first_mut() else {
                return;
            };
            let size = data.chunk().size() as usize;
            let offset = data.chunk().offset() as usize;
            let Some(bytes) = data.data() else {
                return;
            };
            let end = offset.saturating_add(size).min(bytes.len());
            if offset < end {
                user_data.window.push_f32_le_bytes(&bytes[offset..end]);
            }
        })
        .register()
    {
        Ok(listener) => listener,
        Err(error) => {
            let _ = error;
            return;
        }
    };

    let mut audio_info = AudioInfoRaw::new();
    audio_info.set_format(AudioFormat::F32LE);
    let obj = spa::pod::Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: audio_info.into(),
    };
    let Ok((encoded, _)) =
        PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(obj))
    else {
        return;
    };
    let bytes = encoded.into_inner();
    let Some(format_pod) = Pod::from_bytes(&bytes) else {
        return;
    };
    let mut params = [format_pod];
    if stream
        .connect(
            Direction::Input,
            None,
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .is_err()
    {
        return;
    }

    let loop_quit = main_loop.clone();
    let _quit = quit_requests.attach(main_loop.loop_(), move |()| loop_quit.quit());
    main_loop.run();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_device_kinds_request_both_lists() {
        assert_eq!(list_kinds(&[]), (true, true));
        assert_eq!(list_kinds(&[MediaDeviceKind::Microphone]), (true, false));
        assert_eq!(list_kinds(&[MediaDeviceKind::Camera]), (false, true));
    }

    #[test]
    fn discovers_v4l2_capture_cameras_sorted_by_device_index_and_filters_metadata_nodes() {
        let dir = std::env::temp_dir().join(format!("poratake-v4l2-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sys = dir.join("sys");
        let dev = dir.join("dev");
        std::fs::create_dir_all(sys.join("video10")).unwrap();
        std::fs::create_dir_all(sys.join("video1")).unwrap();
        std::fs::create_dir_all(sys.join("video0")).unwrap();
        std::fs::create_dir_all(sys.join("video2")).unwrap();
        std::fs::create_dir_all(&dev).unwrap();

        std::fs::write(sys.join("video0/name"), "HD Webcam\n").unwrap();
        std::fs::write(sys.join("video0/index"), "0\n").unwrap();
        std::fs::write(dev.join("video0"), b"").unwrap();

        std::fs::write(sys.join("video1/name"), "HD Webcam Metadata\n").unwrap();
        std::fs::write(sys.join("video1/index"), "1\n").unwrap();
        std::fs::write(dev.join("video1"), b"").unwrap();

        std::fs::write(sys.join("video2/name"), "OBS Virtual Camera\n").unwrap();
        std::fs::write(dev.join("video2"), b"").unwrap();

        std::fs::write(sys.join("video10/name"), "USB Camera\n").unwrap();
        std::fs::write(sys.join("video10/index"), "0\n").unwrap();
        std::fs::write(dev.join("video10"), b"").unwrap();

        let cameras = discover_v4l2_cameras_in(&sys, &dev);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(
            cameras,
            vec![
                MediaDevice {
                    id: dev.join("video0").to_string_lossy().into_owned(),
                    label: "HD Webcam".into(),
                },
                MediaDevice {
                    id: dev.join("video2").to_string_lossy().into_owned(),
                    label: "OBS Virtual Camera".into(),
                },
                MediaDevice {
                    id: dev.join("video10").to_string_lossy().into_owned(),
                    label: "USB Camera".into(),
                },
            ]
        );
    }

    #[test]
    fn parses_pactl_sources_skipping_monitors_and_reads_pipewire_default_json() {
        let pactl = "\
Source #42
\tState: RUNNING
\tName: alsa_output.pci.monitor
\tDescription: Monitor of Built-in Audio
\tMonitor of Sink: alsa_output.pci

Source #43
\tState: IDLE
\tName: alsa_input.usb-Blue_Yeti
\tDescription: Yeti Stereo Microphone
\tMonitor of Sink: n/a
";
        assert_eq!(
            parse_pactl_sources(pactl),
            vec![MediaDevice {
                id: "alsa_input.usb-Blue_Yeti".into(),
                label: "Yeti Stereo Microphone".into(),
            }]
        );
        assert_eq!(
            parse_default_source_json(r#"{"name":"alsa_input.usb-Blue_Yeti"}"#),
            Some("alsa_input.usb-Blue_Yeti".into())
        );
        assert_eq!(
            parse_pactl_default_source("Default Sink: a\nDefault Source: alsa_input.mic\n"),
            Some("alsa_input.mic".into())
        );
        assert_eq!(
            parse_pactl_default_source("Default Source: alsa_output.pci.monitor\n"),
            None
        );
    }

    #[test]
    fn computes_bounded_db_levels_from_f32_samples() {
        assert_eq!(rms_level_from_f32_samples(&[]), 0.0);
        assert_eq!(rms_level_from_f32_samples(&[0.0, 0.0, 0.0]), 0.0);
        assert_eq!(rms_level_from_f32_samples(&[1.0, -1.0]), 1.0);
        let mid = rms_level_from_f32_samples(&[0.1, -0.1]);
        assert!(mid > 0.5 && mid < 0.8, "mid={mid}");
    }

    #[test]
    fn module_lists_and_stops_cleanly_in_headless_mode() {
        let mut module = MediaDevicesModule::new();
        let list_reply = module.handle(&Request {
            id: "list".into(),
            module: MEDIA_DEVICES_MODULE.into(),
            method: MediaDevicesMethod::List.id().into(),
            params: None,
        });
        let Reply::Now(Ok(Some(value))) = list_reply else {
            panic!("list should complete synchronously");
        };
        assert!(value.get("microphones").is_some());
        assert!(value.get("cameras").is_some());

        let stop_reply = module.handle(&Request {
            id: "stop".into(),
            module: MEDIA_DEVICES_MODULE.into(),
            method: MediaDevicesMethod::StopMicTest.id().into(),
            params: None,
        });
        assert_eq!(
            match stop_reply {
                Reply::Now(Ok(value)) => value,
                _ => None,
            },
            Some(json!({ "running": false }))
        );
    }
}
