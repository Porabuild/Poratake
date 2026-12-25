use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, Result};
use parking_lot::{Condvar, Mutex};
use poratake_daemon_common::contract::CameraPreviewUpdateRequest;
#[cfg(target_os = "linux")]
use poratake_daemon_common::contract::ScreenshotLinuxMethod;
use poratake_daemon_common::contract::{
    CameraPreviewMethod, CameraPreviewRequest, ContentProtectionRequest, DesktopHelperMethod,
    DesktopWallpaperMethod, DesktopWallpaperResult, FreezeScreenMethod,
    InstantReplayConfigureRequest, InstantReplayMethod, InstantReplaySaveRequest,
    InstantReplaySaveResult, InstantReplayStartRequest, InstantReplayStatus, IosDeviceList,
    MediaDevice, MediaDeviceKind, MediaDeviceListRequest, MediaDeviceLists, MediaDevicesMethod,
    MicrophoneTestRequest, OcrMethod, OcrRecognizeRequest, OcrRecognizeResult, PrintImageRequest,
    PrintMethod, QrCodeMethod, RecordingControlMethod, RecordingOverlayMethod,
    RecordingOverlayShowWindowRequest, RecordingOverlayVisibilityResult,
    ScreenRecorderCapabilities, ScreenRecorderMethod, ScreenRecorderMicrophoneRequest,
    ScreenRecorderStartRequest, ScreenRecorderToggleRequest, ScreenshotMethod,
    ScrollCaptureFinishRequest, ScrollCaptureFinishResult, ScrollCaptureMethod,
    ScrollCaptureStartRequest, TimerControlMethod, TimerShowRequest, WindowSelectorMethod,
    CAMERA_PREVIEW_MODULE, DESKTOP_HELPER_MODULE, DESKTOP_WALLPAPER_MODULE, FREEZE_SCREEN_MODULE,
    INSTANT_REPLAY_MODULE, MEDIA_DEVICES_MODULE, OCR_MODULE, PRINT_MODULE, QRCODE_MODULE,
    RECORDING_CONTROL_MODULE, RECORDING_OVERLAY_MODULE, SCREENSHOT_MODULE, SCREEN_RECORDER_MODULE,
    SCROLL_CAPTURE_MODULE, TIMER_CONTROL_MODULE, WINDOW_SELECTOR_MODULE,
};
#[cfg(target_os = "macos")]
use poratake_daemon_common::geometry::CaptureRect;
#[cfg(target_os = "linux")]
use poratake_daemon_common::geometry::DisplayInfo;
use poratake_daemon_common::geometry::WindowInfo;
use poratake_daemon_common::geometry::{CaptureAreaRequest, CaptureWindowRequest};
use poratake_daemon_common::qrcode::{QrDetectRequest, QrDetectResult};
use serde_json::{json, Value};

pub(crate) const REQUEST_TIMEOUT_MS: u64 = 30_000;
const MAX_RESTART_ATTEMPTS: u32 = 5;
const RESTART_BACKOFF_BASE_MS: u64 = 1_000;
const STABLE_UPTIME_FOR_RESET: Duration = Duration::from_secs(10);
const QUIT_GRACE_MS: u64 = 500;
#[cfg(any(windows, test))]
pub(crate) const DAEMON_SUBPROCESS_ARG: &str = "--daemon";

pub type EventHandler = Arc<dyn Fn(&str, &Value) + Send + Sync>;

struct Pending {
    sender: SyncSender<std::result::Result<Value, DaemonRpcError>>,
}

#[derive(Debug)]
pub struct DaemonRpcError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for DaemonRpcError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for DaemonRpcError {}

enum DaemonStartup {
    Ready,
    Exited,
    Cancelled,
}

#[derive(Default)]
struct ExitSignal {
    exited: Mutex<bool>,
    notify: Condvar,
}

impl ExitSignal {
    fn signal(&self) {
        *self.exited.lock() = true;
        self.notify.notify_all();
    }

    fn wait(&self, grace: Duration) -> bool {
        let mut exited = self.exited.lock();
        self.notify
            .wait_while_for(&mut exited, |done| !*done, grace);
        *exited
    }
}

#[derive(Debug)]
struct DaemonExitedBeforeReady;

impl std::fmt::Display for DaemonExitedBeforeReady {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Daemon exited before ready")
    }
}

impl std::error::Error for DaemonExitedBeforeReady {}

#[derive(Clone)]
pub struct DaemonHandle {
    inner: Arc<DaemonInner>,
}

struct DaemonInner {
    lifecycle: Mutex<()>,
    startup: Mutex<Option<SyncSender<DaemonStartup>>>,
    child: Mutex<Option<Child>>,
    stdin: Mutex<Option<std::process::ChildStdin>>,
    exit_signal: Mutex<Option<Arc<ExitSignal>>>,
    pending: Mutex<HashMap<String, Pending>>,
    next_id: AtomicU64,
    shutting_down: AtomicBool,
    shutdown_signal: ExitSignal,
    restart_attempts: AtomicU32,
    ready_since: Mutex<Option<std::time::Instant>>,
    event_handlers: Mutex<HashMap<u64, EventHandler>>,
    next_event_handler: AtomicU64,
    binary_path: PathBuf,
    args: Vec<String>,
}

pub struct EventSubscription {
    inner: Weak<DaemonInner>,
    id: u64,
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            inner.event_handlers.lock().remove(&self.id);
        }
    }
}

fn daemon_path_override() -> Option<PathBuf> {
    development_daemon_path(
        crate::product::DEVELOPMENT_BUILD,
        std::env::var_os("PORATAKE_DAEMON_PATH"),
    )
}

fn development_daemon_path(
    development_build: bool,
    value: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    value
        .filter(|_| development_build)
        .map(PathBuf::from)
        .filter(|path| path.exists())
}

fn find_daemon_binary() -> PathBuf {
    if let Some(path) = daemon_path_override() {
        return path;
    }

    const BINARY: &str = if cfg!(windows) {
        "poratake-daemon.exe"
    } else if cfg!(target_os = "linux") {
        "poratake-daemon-linux"
    } else {
        "poratake-daemon"
    };

    std::env::current_exe()
        .map(|exe| exe.with_file_name(BINARY))
        .ok()
        .filter(|path| path.exists())
        .or_else(|| crate::util::resources::native_binary_path("daemon", BINARY))
        .unwrap_or_else(|| PathBuf::from(format!("src/main/daemon/{BINARY}")))
}

#[cfg(unix)]
fn wait_for_child_exit(pid: u32) -> std::io::Result<bool> {
    let mut status = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
    loop {
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid,
                status.as_mut_ptr(),
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if result == 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::ECHILD) => return Ok(false),
            _ => return Err(error),
        }
    }
}

#[cfg(windows)]
fn wait_for_child_exit(process: std::os::windows::io::OwnedHandle) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::Foundation::{HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};

    let result = unsafe { WaitForSingleObject(HANDLE(process.as_raw_handle()), INFINITE) };
    if result == WAIT_OBJECT_0 {
        return Ok(true);
    }
    if result == WAIT_FAILED {
        return Err(std::io::Error::last_os_error());
    }
    Ok(false)
}

struct ChildExitWatcher {
    #[cfg(unix)]
    pid: u32,
    #[cfg(windows)]
    process: std::os::windows::io::OwnedHandle,
}

impl ChildExitWatcher {
    fn new(child: &Child) -> Result<Self> {
        #[cfg(unix)]
        {
            Ok(Self { pid: child.id() })
        }
        #[cfg(windows)]
        {
            let process = std::os::windows::io::AsHandle::as_handle(child)
                .try_clone_to_owned()
                .map_err(|error| anyhow!("failed to duplicate daemon process handle: {error}"))?;
            Ok(Self { process })
        }
    }

    fn wait(self) -> std::io::Result<bool> {
        #[cfg(unix)]
        {
            wait_for_child_exit(self.pid)
        }
        #[cfg(windows)]
        {
            wait_for_child_exit(self.process)
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct DaemonLaunch {
    binary_path: PathBuf,
    args: Vec<String>,
}

#[cfg(any(windows, test))]
fn resolve_windows_daemon_launch(
    env_override: Option<PathBuf>,
    current_exe: Option<PathBuf>,
    fallback: impl FnOnce() -> PathBuf,
) -> DaemonLaunch {
    if let Some(path) = env_override {
        return DaemonLaunch {
            binary_path: path,
            args: Vec::new(),
        };
    }
    if let Some(exe) = current_exe {
        return DaemonLaunch {
            binary_path: exe,
            args: vec![DAEMON_SUBPROCESS_ARG.to_string()],
        };
    }
    DaemonLaunch {
        binary_path: fallback(),
        args: Vec::new(),
    }
}

fn resolve_daemon_launch() -> DaemonLaunch {
    #[cfg(all(windows, not(test)))]
    {
        resolve_windows_daemon_launch(
            daemon_path_override(),
            std::env::current_exe().ok(),
            find_daemon_binary,
        )
    }
    #[cfg(not(all(windows, not(test))))]
    DaemonLaunch {
        binary_path: find_daemon_binary(),
        args: Vec::new(),
    }
}

impl DaemonHandle {
    pub fn new() -> Self {
        let launch = resolve_daemon_launch();
        Self::with_launch(launch.binary_path, launch.args)
    }

    #[cfg(test)]
    pub fn with_binary(binary_path: PathBuf) -> Self {
        Self::with_launch(binary_path, Vec::new())
    }

    fn with_launch(binary_path: PathBuf, args: Vec<String>) -> Self {
        Self {
            inner: Arc::new(DaemonInner {
                lifecycle: Mutex::new(()),
                startup: Mutex::new(None),
                child: Mutex::new(None),
                stdin: Mutex::new(None),
                exit_signal: Mutex::new(None),
                pending: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
                shutting_down: AtomicBool::new(false),
                shutdown_signal: ExitSignal::default(),
                restart_attempts: AtomicU32::new(0),
                ready_since: Mutex::new(None),
                event_handlers: Mutex::new(HashMap::new()),
                next_event_handler: AtomicU64::new(1),
                binary_path,
                args,
            }),
        }
    }

    pub fn on_event(&self, handler: EventHandler) {
        self.insert_event_handler(handler);
    }

    pub fn subscribe(&self, handler: EventHandler) -> EventSubscription {
        EventSubscription {
            inner: Arc::downgrade(&self.inner),
            id: self.insert_event_handler(handler),
        }
    }

    #[cfg(test)]
    pub(crate) fn emit_for_test(&self, event: &str) {
        self.inner.dispatch_event(event, &Value::Null);
    }

    #[cfg(feature = "parity")]
    pub(crate) fn emit_parity_event(&self, event: &str, data: &Value) {
        self.inner.dispatch_event(event, data);
    }

    fn insert_event_handler(&self, handler: EventHandler) -> u64 {
        let id = self
            .inner
            .next_event_handler
            .fetch_add(1, Ordering::Relaxed);
        self.inner.event_handlers.lock().insert(id, handler);
        id
    }

    pub fn is_running(&self) -> bool {
        self.inner.child.lock().is_some()
    }

    fn ensure_running(&self) -> Result<()> {
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(anyhow!("Daemon is shutting down"));
        }
        if !self.is_running() {
            self.start()?;
        }
        Ok(())
    }

    pub fn start(&self) -> Result<()> {
        let _lifecycle = self.inner.lifecycle.lock();
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(anyhow!("Daemon is shutting down"));
        }
        if self.inner.child.lock().is_some() {
            return Ok(());
        }

        let mut command = crate::util::process::command(&self.inner.binary_path);
        command.args(&self.inner.args);
        #[cfg(target_os = "linux")]
        {
            command
                .arg("--session")
                .arg(crate::system::linux_session::current().id())
                .env(
                    crate::config::store::CONFIG_DIR_ENV,
                    crate::config::store::config_dir(),
                );
            let ffmpeg = crate::video::ffmpeg_path();
            if ffmpeg.is_file() {
                command.env("PORATAKE_FFMPEG_PATH", &ffmpeg);
            }
            crate::capture::ocr::export_to_daemon(&mut command);
        }
        #[cfg(windows)]
        let stderr = Stdio::null();
        #[cfg(not(windows))]
        let stderr = Stdio::inherit();
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .map_err(|error| anyhow!("failed to spawn daemon: {error}"))?;

        let pid = child.id();
        let watcher = match ChildExitWatcher::new(&child) {
            Ok(watcher) => watcher,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let stdin = child.stdin.take().expect("daemon stdin");
        let stdout = child.stdout.take().expect("daemon stdout");

        *self.inner.child.lock() = Some(child);
        *self.inner.stdin.lock() = Some(stdin);
        *self.inner.ready_since.lock() = None;

        let (startup_tx, startup_rx) = std::sync::mpsc::sync_channel(1);
        let cancelled = {
            let mut startup = self.inner.startup.lock();
            let cancelled = self.inner.shutting_down.load(Ordering::SeqCst);
            if !cancelled {
                *startup = Some(startup_tx.clone());
            }
            cancelled
        };
        let outcome: Result<DaemonStartup> = if cancelled {
            Ok(DaemonStartup::Cancelled)
        } else {
            let exit_signal = Arc::new(ExitSignal::default());
            *self.inner.exit_signal.lock() = Some(exit_signal.clone());
            self.spawn_reader(pid, stdout, startup_tx.clone())
                .and_then(|()| self.watch_child(pid, watcher, startup_tx, exit_signal))
                .and_then(|()| {
                    startup_rx
                        .recv_timeout(Duration::from_secs(10))
                        .map_err(|_| anyhow!("Daemon ready timeout"))
                })
        };
        *self.inner.startup.lock() = None;

        let failure = match outcome {
            Ok(DaemonStartup::Ready) if !self.inner.shutting_down.load(Ordering::SeqCst) => {
                return Ok(());
            }
            Ok(DaemonStartup::Ready) | Ok(DaemonStartup::Cancelled) => {
                "Daemon is shutting down".to_string()
            }
            Ok(DaemonStartup::Exited) => {
                *self.inner.exit_signal.lock() = None;
                *self.inner.ready_since.lock() = None;
                return Err(DaemonExitedBeforeReady.into());
            }
            Err(error) => error.to_string(),
        };
        *self.inner.exit_signal.lock() = None;
        *self.inner.ready_since.lock() = None;
        let child = self.inner.child.lock().take();
        if let Some(mut child) = child {
            *self.inner.stdin.lock() = None;
            let _ = child.kill();
            let _ = child.wait();
        } else if !self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(DaemonExitedBeforeReady.into());
        }
        self.inner.reject_all_pending(&failure);
        Err(anyhow!(failure))
    }

    fn spawn_reader(
        &self,
        pid: u32,
        stdout: std::process::ChildStdout,
        startup: SyncSender<DaemonStartup>,
    ) -> Result<()> {
        let inner = self.inner.clone();
        thread::Builder::new()
            .name("daemon-reader".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut buffer = Vec::new();
                loop {
                    buffer.clear();
                    match reader.read_until(b'\n', &mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let line = String::from_utf8_lossy(&buffer);
                            if !line.trim().is_empty() {
                                inner.handle_line(&line, Some(&startup), Some(pid));
                            }
                        }
                    }
                }
            })
            .map(|_| ())
            .map_err(|error| anyhow!("failed to spawn daemon reader: {error}"))
    }

    fn watch_child(
        &self,
        pid: u32,
        watcher: ChildExitWatcher,
        startup: SyncSender<DaemonStartup>,
        exit_signal: Arc<ExitSignal>,
    ) -> Result<()> {
        let inner = self.inner.clone();
        thread::Builder::new()
            .name("daemon-watchdog".into())
            .spawn(move || match watcher.wait() {
                Ok(true) => inner.handle_exit(pid, &startup, &exit_signal),
                Ok(false) => {}
                Err(error) => eprintln!("[daemon] failed to watch child exit: {error}"),
            })
            .map(|_| ())
            .map_err(|error| anyhow!("failed to spawn daemon watcher: {error}"))
    }

    pub fn stop(&self) {
        self.inner.shutting_down.store(true, Ordering::SeqCst);
        self.inner.shutdown_signal.signal();
        if let Some(startup) = self.inner.startup.lock().take() {
            let _ = startup.try_send(DaemonStartup::Cancelled);
        }
        let _lifecycle = self.inner.lifecycle.lock();
        if self.send_raw(&json!({
            "id": "quit",
            "module": "system",
            "method": "quit"
        })) {
            let exit_signal = self.inner.exit_signal.lock().take();
            if let Some(exit_signal) = exit_signal {
                exit_signal.wait(Duration::from_millis(QUIT_GRACE_MS));
            }
        }
        *self.inner.exit_signal.lock() = None;

        let mut guard = self.inner.child.lock();
        if let Some(child) = guard.as_mut() {
            if child.kill().is_ok() {
                let _ = child.wait();
            } else {
                let _ = child.try_wait();
            }
        }
        *guard = None;
        *self.inner.stdin.lock() = None;
        self.inner.reject_all_pending("Daemon stopped");
    }

    fn call(
        &self,
        module: &'static str,
        method: &'static str,
        params: Option<Value>,
    ) -> Result<Value> {
        self.begin_request(module, method, params)?()
    }

    pub fn screenshot(&self) -> ScreenshotClient<'_> {
        ScreenshotClient { daemon: self }
    }

    pub fn freeze_screen(&self) -> FreezeScreenClient<'_> {
        FreezeScreenClient { daemon: self }
    }

    pub fn qrcode(&self) -> QrCodeClient<'_> {
        QrCodeClient { daemon: self }
    }

    pub fn ocr(&self) -> OcrClient<'_> {
        OcrClient { daemon: self }
    }

    pub fn print(&self) -> PrintClient<'_> {
        PrintClient { daemon: self }
    }

    pub fn camera_preview(&self) -> CameraPreviewClient<'_> {
        CameraPreviewClient { daemon: self }
    }

    pub fn desktop_helper(&self) -> DesktopHelperClient<'_> {
        DesktopHelperClient { daemon: self }
    }

    pub fn desktop_wallpaper(&self) -> DesktopWallpaperClient<'_> {
        DesktopWallpaperClient { daemon: self }
    }

    pub fn media_devices(&self) -> MediaDevicesClient<'_> {
        MediaDevicesClient { daemon: self }
    }

    pub fn recording_control(&self) -> RecordingControlClient<'_> {
        RecordingControlClient { daemon: self }
    }

    pub fn recording_overlay(&self) -> RecordingOverlayClient<'_> {
        RecordingOverlayClient { daemon: self }
    }

    pub fn screen_recorder(&self) -> ScreenRecorderClient<'_> {
        ScreenRecorderClient { daemon: self }
    }

    pub fn instant_replay(&self) -> InstantReplayClient<'_> {
        InstantReplayClient { daemon: self }
    }

    pub fn screen_recorder_capabilities(
        &self,
    ) -> std::result::Result<ScreenRecorderCapabilities, String> {
        self.screen_recorder().capabilities()
    }

    pub fn scroll_capture(&self) -> ScrollCaptureClient<'_> {
        ScrollCaptureClient { daemon: self }
    }

    pub fn timer_control(&self) -> TimerControlClient<'_> {
        TimerControlClient { daemon: self }
    }

    pub fn window_selector(&self) -> WindowSelectorClient<'_> {
        WindowSelectorClient { daemon: self }
    }

    fn call_with_timeout(
        &self,
        module: &'static str,
        method: &'static str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value> {
        self.begin_request_with_timeout(module, method, params, timeout)?()
    }

    fn wait_for_call(
        &self,
        module: &str,
        method: &str,
        id: String,
        rx: Receiver<std::result::Result<Value, DaemonRpcError>>,
        timeout: Duration,
    ) -> Result<Value> {
        match rx.recv_timeout(timeout) {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(error)) => Err(anyhow::Error::new(error)),
            Err(RecvTimeoutError::Timeout) => {
                self.inner.pending.lock().remove(&id);
                Err(anyhow!("Request timeout: {module}.{method}"))
            }
            Err(RecvTimeoutError::Disconnected) => {
                Err(anyhow!("Request dropped: {module}.{method}"))
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn call_without_timeout(
        &self,
        module: &str,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value> {
        let (_, rx) = self.begin_call(module, method, params)?;
        match rx.recv() {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(error)) => Err(anyhow::Error::new(error)),
            Err(_) => Err(anyhow!("Request dropped: {module}.{method}")),
        }
    }

    pub fn begin_request(
        &self,
        module: &'static str,
        method: &'static str,
        params: Option<Value>,
    ) -> Result<impl FnOnce() -> Result<Value> + Send + 'static> {
        self.begin_request_with_timeout(
            module,
            method,
            params,
            Duration::from_millis(REQUEST_TIMEOUT_MS),
        )
    }

    pub fn begin_request_with_timeout(
        &self,
        module: &'static str,
        method: &'static str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<impl FnOnce() -> Result<Value> + Send + 'static> {
        let (id, response) = self.begin_call(module, method, params)?;
        let daemon = self.clone();
        Ok(move || daemon.wait_for_call(module, method, id, response, timeout))
    }

    fn begin_call(
        &self,
        module: &str,
        method: &str,
        params: Option<Value>,
    ) -> Result<(String, Receiver<std::result::Result<Value, DaemonRpcError>>)> {
        let id = format!("req-{}", self.inner.next_id.fetch_add(1, Ordering::SeqCst));
        let request = json!({
            "id": id,
            "module": module,
            "method": method,
            "params": params.unwrap_or(Value::Null),
        });

        for attempt in 0..2 {
            if self.inner.stdin.lock().is_none() && !self.inner.shutting_down.load(Ordering::SeqCst)
            {
                self.start()?;
            }

            let (tx, rx) =
                std::sync::mpsc::sync_channel::<std::result::Result<Value, DaemonRpcError>>(1);
            self.inner
                .pending
                .lock()
                .insert(id.clone(), Pending { sender: tx });

            match self.send_raw_value(&request) {
                Ok(()) => return Ok((id, rx)),
                Err(error) => {
                    self.inner.pending.lock().remove(&id);
                    let retryable = attempt == 0
                        && self.inner.stdin.lock().is_none()
                        && !self.inner.shutting_down.load(Ordering::SeqCst);
                    if retryable {
                        continue;
                    }
                    return Err(anyhow!("Daemon stdin write failed: {error}"));
                }
            }
        }
        Err(anyhow!("Daemon stdin not writable"))
    }

    fn send_raw_value(&self, request: &Value) -> Result<()> {
        let mut line = serde_json::to_string(request)?;
        line.push('\n');
        let mut guard = self.inner.stdin.lock();
        match guard.as_mut() {
            Some(stdin) => stdin.write_all(line.as_bytes()).map_err(Into::into),
            None => Err(anyhow!("Daemon stdin not writable")),
        }
    }

    fn send_raw(&self, request: &Value) -> bool {
        self.send_raw_value(request).is_ok()
    }
}

pub struct QrCodeClient<'a> {
    daemon: &'a DaemonHandle,
}

pub struct OcrClient<'a> {
    daemon: &'a DaemonHandle,
}

impl OcrClient<'_> {
    pub fn recognize_full(
        &self,
        request: &OcrRecognizeRequest,
    ) -> std::result::Result<OcrRecognizeResult, String> {
        self.daemon
            .ensure_running()
            .map_err(|error| error.to_string())?;
        let params = serde_json::to_value(request).map_err(|error| error.to_string())?;
        let response = self
            .daemon
            .call(OCR_MODULE, OcrMethod::Recognize.id(), Some(params))
            .map_err(|error| error.to_string())?;
        serde_json::from_value(response).map_err(|error| error.to_string())
    }

    pub fn recognize(&self, image_path: &Path, languages: Vec<String>) -> Result<String> {
        let request = OcrRecognizeRequest {
            image_path: image_path.to_path_buf(),
            languages,
        };
        self.recognize_full(&request)
            .map(|result| result.text)
            .map_err(|error| anyhow!(error))
    }
}

pub struct PrintClient<'a> {
    daemon: &'a DaemonHandle,
}

impl PrintClient<'_> {
    pub fn image(&self, image_base64: String) -> Result<()> {
        self.daemon.ensure_running()?;
        let params = serde_json::to_value(PrintImageRequest { image_base64 })?;
        self.daemon
            .call(PRINT_MODULE, PrintMethod::Image.id(), Some(params))
            .map(|_| ())
    }
}

pub struct CameraPreviewClient<'a> {
    daemon: &'a DaemonHandle,
}

impl CameraPreviewClient<'_> {
    pub fn show(&self, request: &CameraPreviewRequest) -> Result<()> {
        self.daemon.ensure_running()?;
        self.begin_show(request)?()
    }

    pub fn hide(&self) -> Result<()> {
        if !self.daemon.is_running() {
            return Ok(());
        }
        self.begin_hide()?()
    }

    pub fn begin_show(
        &self,
        request: &CameraPreviewRequest,
    ) -> Result<impl FnOnce() -> Result<()> + Send + 'static> {
        let wait = self.daemon.begin_request(
            CAMERA_PREVIEW_MODULE,
            CameraPreviewMethod::Show.id(),
            Some(serde_json::to_value(request)?),
        )?;
        Ok(move || {
            if wait()?["visible"].as_bool() == Some(true) {
                Ok(())
            } else {
                Err(anyhow!("Camera preview did not open"))
            }
        })
    }

    pub fn begin_hide(&self) -> Result<impl FnOnce() -> Result<()> + Send + 'static> {
        let wait = self.daemon.begin_request(
            CAMERA_PREVIEW_MODULE,
            CameraPreviewMethod::Hide.id(),
            None,
        )?;
        Ok(move || wait().map(|_| ()))
    }

    pub fn begin_update(
        &self,
        request: &CameraPreviewUpdateRequest,
    ) -> Result<impl FnOnce() -> Result<Value> + Send + 'static> {
        self.daemon.begin_request(
            CAMERA_PREVIEW_MODULE,
            CameraPreviewMethod::Update.id(),
            Some(serde_json::to_value(request)?),
        )
    }

    #[cfg(not(target_os = "macos"))]
    pub fn update(&self, request: &CameraPreviewUpdateRequest) -> Result<()> {
        self.daemon.ensure_running()?;
        self.begin_update(request)?().map(|_| ())
    }

    #[cfg(any(not(target_os = "macos"), feature = "parity"))]
    pub fn set_content_protection(&self, enabled: bool) -> Result<()> {
        self.daemon.ensure_running()?;
        self.begin_content_protection(enabled)?().map(|_| ())
    }

    pub fn begin_content_protection(
        &self,
        enabled: bool,
    ) -> Result<impl FnOnce() -> Result<Value> + Send + 'static> {
        self.daemon.begin_request(
            CAMERA_PREVIEW_MODULE,
            CameraPreviewMethod::SetContentProtection.id(),
            Some(serde_json::to_value(ContentProtectionRequest { enabled })?),
        )
    }
}

pub struct DesktopHelperClient<'a> {
    daemon: &'a DaemonHandle,
}

impl DesktopHelperClient<'_> {
    pub fn hide(&self) -> Result<()> {
        self.call(DesktopHelperMethod::Hide)
    }

    pub fn show(&self) -> Result<()> {
        self.call(DesktopHelperMethod::Show)
    }

    fn call(&self, method: DesktopHelperMethod) -> Result<()> {
        self.daemon.ensure_running()?;
        self.daemon
            .call(DESKTOP_HELPER_MODULE, method.id(), None)
            .map(|_| ())
    }
}

pub struct DesktopWallpaperClient<'a> {
    daemon: &'a DaemonHandle,
}

impl DesktopWallpaperClient<'_> {
    pub fn get(&self) -> Result<DesktopWallpaperResult> {
        self.daemon.ensure_running()?;
        let response = self.daemon.call(
            DESKTOP_WALLPAPER_MODULE,
            DesktopWallpaperMethod::Get.id(),
            None,
        )?;
        serde_json::from_value(response).map_err(Into::into)
    }
}

pub struct MediaDevicesClient<'a> {
    daemon: &'a DaemonHandle,
}

impl MediaDevicesClient<'_> {
    pub fn list(&self, kinds: &[MediaDeviceKind]) -> Result<MediaDeviceLists> {
        self.daemon.ensure_running()?;
        let params = if kinds.is_empty() {
            None
        } else {
            Some(serde_json::to_value(MediaDeviceListRequest {
                kinds: kinds.to_vec(),
            })?)
        };
        let response =
            self.daemon
                .call(MEDIA_DEVICES_MODULE, MediaDevicesMethod::List.id(), params)?;
        serde_json::from_value(response).map_err(Into::into)
    }

    pub fn start_mic_test(&self, request: &MicrophoneTestRequest) -> Result<()> {
        self.daemon.ensure_running()?;
        self.daemon
            .call(
                MEDIA_DEVICES_MODULE,
                MediaDevicesMethod::StartMicTest.id(),
                Some(serde_json::to_value(request)?),
            )
            .map(|_| ())
    }

    pub fn stop_mic_test(&self) -> Result<()> {
        self.daemon.ensure_running()?;
        self.daemon
            .call(
                MEDIA_DEVICES_MODULE,
                MediaDevicesMethod::StopMicTest.id(),
                None,
            )
            .map(|_| ())
    }
}

pub struct RecordingControlClient<'a> {
    daemon: &'a DaemonHandle,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, serde::Serialize)]
pub struct TooltipFrame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, serde::Serialize)]
pub struct TooltipTrigger {
    #[serde(flatten)]
    pub frame: TooltipFrame,
    pub above: bool,
    pub gap: f64,
}

#[cfg(target_os = "macos")]
#[derive(Default)]
pub struct TooltipGeometry {
    pub owner: Option<TooltipFrame>,
    pub trigger: Option<TooltipTrigger>,
}

pub struct RecordingOverlayClient<'a> {
    daemon: &'a DaemonHandle,
}

impl RecordingOverlayClient<'_> {
    #[cfg(target_os = "macos")]
    pub fn show(&self, rect: CaptureRect) -> Result<bool> {
        self.daemon.ensure_running()?;
        let response = self.daemon.call(
            RECORDING_OVERLAY_MODULE,
            RecordingOverlayMethod::Show.id(),
            Some(serde_json::to_value(rect)?),
        )?;
        let result: RecordingOverlayVisibilityResult = serde_json::from_value(response)?;
        Ok(result.visible)
    }

    pub fn show_window(&self, request: RecordingOverlayShowWindowRequest) -> Result<bool> {
        self.daemon.ensure_running()?;
        let response = self.daemon.call(
            RECORDING_OVERLAY_MODULE,
            RecordingOverlayMethod::ShowWindow.id(),
            Some(serde_json::to_value(request)?),
        )?;
        let result: RecordingOverlayVisibilityResult = serde_json::from_value(response)?;
        Ok(result.visible)
    }

    pub fn hide(&self) -> Result<()> {
        if !self.daemon.is_running() {
            return Ok(());
        }
        self.daemon
            .call(
                RECORDING_OVERLAY_MODULE,
                RecordingOverlayMethod::Hide.id(),
                None,
            )
            .map(|_| ())
    }
}

pub struct ScreenRecorderClient<'a> {
    daemon: &'a DaemonHandle,
}

pub enum ScreenRecordingStart {
    Started,
    Pending(Receiver<std::result::Result<Value, DaemonRpcError>>),
}

pub enum ScreenRecordingStop {
    Stopped(ScreenRecordingStopInfo),
    #[cfg(target_os = "macos")]
    Pending(Receiver<std::result::Result<Value, DaemonRpcError>>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScreenRecordingStopInfo {
    pub duration: Option<f64>,
    pub camera_track_missing: bool,
}

pub(crate) fn recording_stop_info(response: &Value) -> ScreenRecordingStopInfo {
    ScreenRecordingStopInfo {
        duration: recording_stop_duration(response),
        camera_track_missing: response.get("cameraTrackMissing").and_then(Value::as_bool)
            == Some(true),
    }
}

pub(crate) fn recording_stop_duration(response: &Value) -> Option<f64> {
    response
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|duration| duration.is_finite() && *duration > 0.0)
}

impl ScreenRecorderClient<'_> {
    pub fn capabilities(&self) -> std::result::Result<ScreenRecorderCapabilities, String> {
        self.daemon
            .ensure_running()
            .map_err(|error| error.to_string())?;
        let response = self
            .daemon
            .call(
                SCREEN_RECORDER_MODULE,
                ScreenRecorderMethod::Capabilities.id(),
                None,
            )
            .map_err(|error| error.to_string())?;
        serde_json::from_value(response).map_err(|error| error.to_string())
    }

    pub fn start(&self, request: &ScreenRecorderStartRequest) -> Result<ScreenRecordingStart> {
        request.validate().map_err(anyhow::Error::msg)?;
        self.daemon.ensure_running()?;
        let (_, response) = self.daemon.begin_call(
            SCREEN_RECORDER_MODULE,
            ScreenRecorderMethod::Start.id(),
            Some(serde_json::to_value(request)?),
        )?;
        match response.try_recv() {
            Ok(Ok(_)) => Ok(ScreenRecordingStart::Started),
            Ok(Err(error)) => Err(anyhow::Error::new(error)),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                Ok(ScreenRecordingStart::Pending(response))
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err(anyhow!("Request dropped: {SCREEN_RECORDER_MODULE}.start"))
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn pause(&self) -> Result<()> {
        self.begin_pause_change(true)?()
    }

    #[cfg(not(target_os = "macos"))]
    pub fn resume(&self) -> Result<()> {
        self.begin_pause_change(false)?()
    }

    pub fn stop(&self) -> Result<ScreenRecordingStop> {
        #[cfg(target_os = "macos")]
        {
            let (_, response) = self.daemon.begin_call(
                SCREEN_RECORDER_MODULE,
                ScreenRecorderMethod::Stop.id(),
                None,
            )?;
            match response.try_recv() {
                Ok(Ok(value)) => Ok(ScreenRecordingStop::Stopped(recording_stop_info(&value))),
                Ok(Err(error)) => Err(anyhow::Error::new(error)),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    Ok(ScreenRecordingStop::Pending(response))
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Err(anyhow!("Request dropped: {SCREEN_RECORDER_MODULE}.stop"))
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        self.daemon
            .call_with_timeout(
                SCREEN_RECORDER_MODULE,
                ScreenRecorderMethod::Stop.id(),
                None,
                Duration::from_secs(60),
            )
            .map(|response| ScreenRecordingStop::Stopped(recording_stop_info(&response)))
    }

    #[cfg(not(target_os = "macos"))]
    pub fn set_microphone(&self, request: ScreenRecorderMicrophoneRequest) -> Result<()> {
        self.begin_microphone(request)?()
    }

    #[cfg(not(target_os = "macos"))]
    pub fn set_system_audio(&self, enabled: bool) -> Result<()> {
        self.begin_system_audio(enabled)?()
    }

    pub fn begin_pause_change(
        &self,
        paused: bool,
    ) -> Result<impl FnOnce() -> Result<()> + Send + 'static> {
        let method = if paused {
            ScreenRecorderMethod::Pause
        } else {
            ScreenRecorderMethod::Resume
        };
        self.begin_setting(method, None)
    }

    pub fn begin_system_audio(
        &self,
        enabled: bool,
    ) -> Result<impl FnOnce() -> Result<()> + Send + 'static> {
        self.begin_setting(
            ScreenRecorderMethod::SetSystemAudio,
            Some(serde_json::to_value(ScreenRecorderToggleRequest {
                enabled,
            })?),
        )
    }

    pub fn begin_microphone(
        &self,
        request: ScreenRecorderMicrophoneRequest,
    ) -> Result<impl FnOnce() -> Result<()> + Send + 'static> {
        self.begin_setting(
            ScreenRecorderMethod::SetMicrophone,
            Some(serde_json::to_value(request)?),
        )
    }

    fn begin_setting(
        &self,
        method: ScreenRecorderMethod,
        params: Option<Value>,
    ) -> Result<impl FnOnce() -> Result<()> + Send + 'static> {
        let wait = self
            .daemon
            .begin_request(SCREEN_RECORDER_MODULE, method.id(), params)?;
        Ok(move || wait().map(|_| ()))
    }

    pub fn begin_camera(
        &self,
        enabled: bool,
    ) -> Result<impl FnOnce() -> Result<()> + Send + 'static> {
        self.begin_setting(
            ScreenRecorderMethod::SetCamera,
            Some(serde_json::to_value(ScreenRecorderToggleRequest {
                enabled,
            })?),
        )
    }

    #[cfg(not(target_os = "macos"))]
    pub fn set_camera(&self, enabled: bool) -> Result<()> {
        self.begin_camera(enabled)?()
    }
}

pub struct InstantReplayClient<'a> {
    daemon: &'a DaemonHandle,
}

impl InstantReplayClient<'_> {
    pub fn start(&self, request: &InstantReplayStartRequest) -> Result<InstantReplayStatus> {
        request.validate().map_err(anyhow::Error::msg)?;
        self.daemon.ensure_running()?;
        let response = self.daemon.call_with_timeout(
            INSTANT_REPLAY_MODULE,
            InstantReplayMethod::Start.id(),
            Some(serde_json::to_value(request)?),
            Duration::from_secs(60),
        )?;
        let mut status: InstantReplayStatus = serde_json::from_value(response.clone())?;
        if response.get("active").is_none() {
            status.active = true;
        }
        Ok(status)
    }

    pub fn stop(&self) -> Result<()> {
        if !self.daemon.is_running() {
            return Ok(());
        }
        self.daemon
            .call(INSTANT_REPLAY_MODULE, InstantReplayMethod::Stop.id(), None)
            .map(|_| ())
    }

    pub fn save(&self, request: &InstantReplaySaveRequest) -> Result<InstantReplaySaveResult> {
        request.validate().map_err(anyhow::Error::msg)?;
        self.daemon.ensure_running()?;
        let response = self.daemon.call_with_timeout(
            INSTANT_REPLAY_MODULE,
            InstantReplayMethod::Save.id(),
            Some(serde_json::to_value(request)?),
            Duration::from_secs(60),
        )?;
        serde_json::from_value(response).map_err(Into::into)
    }

    pub fn status(&self) -> Result<InstantReplayStatus> {
        if !self.daemon.is_running() {
            return Ok(InstantReplayStatus::default());
        }
        let response = self.daemon.call(
            INSTANT_REPLAY_MODULE,
            InstantReplayMethod::Status.id(),
            None,
        )?;
        serde_json::from_value(response).map_err(Into::into)
    }

    pub fn configure(
        &self,
        request: &InstantReplayConfigureRequest,
    ) -> Result<InstantReplayStatus> {
        request.validate().map_err(anyhow::Error::msg)?;
        if !self.daemon.is_running() {
            return Ok(InstantReplayStatus::default());
        }
        let response = self.daemon.call(
            INSTANT_REPLAY_MODULE,
            InstantReplayMethod::Configure.id(),
            Some(serde_json::to_value(request)?),
        )?;
        serde_json::from_value(response).map_err(Into::into)
    }
}

pub struct ScrollCaptureClient<'a> {
    daemon: &'a DaemonHandle,
}

#[cfg(test)]
thread_local! {
    static TEST_AUTO_SCROLL_CALLS: std::cell::RefCell<std::rc::Weak<std::cell::RefCell<Vec<(ScrollCaptureMethod, Vec<i64>)>>>> = std::cell::RefCell::default();
}

#[cfg(test)]
pub(crate) fn capture_auto_scroll_for_test(
) -> std::rc::Rc<std::cell::RefCell<Vec<(ScrollCaptureMethod, Vec<i64>)>>> {
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    TEST_AUTO_SCROLL_CALLS.with_borrow_mut(|capture| *capture = std::rc::Rc::downgrade(&calls));
    calls
}

#[cfg(test)]
fn record_auto_scroll_for_test(method: ScrollCaptureMethod, ids: &[i64]) -> bool {
    let Some(calls) = TEST_AUTO_SCROLL_CALLS.with_borrow(|capture| capture.upgrade()) else {
        return false;
    };
    calls.borrow_mut().push((method, ids.to_vec()));
    true
}

impl ScrollCaptureClient<'_> {
    pub fn start(&self, request: &ScrollCaptureStartRequest) -> Result<()> {
        self.daemon.ensure_running()?;
        self.daemon
            .call(
                SCROLL_CAPTURE_MODULE,
                ScrollCaptureMethod::Start.id(),
                Some(serde_json::to_value(request)?),
            )
            .map(|_| ())
    }

    pub fn finish_with_started(
        &self,
        request: &ScrollCaptureFinishRequest,
        started: impl FnOnce(),
    ) -> Result<ScrollCaptureFinishResult> {
        self.daemon.ensure_running()?;
        let (_, response) = self.daemon.begin_call(
            SCROLL_CAPTURE_MODULE,
            ScrollCaptureMethod::Finish.id(),
            Some(serde_json::to_value(request)?),
        )?;
        started();
        let response = response
            .recv()
            .map_err(|_| anyhow!("Request dropped: {SCROLL_CAPTURE_MODULE}.finish"))?
            .map_err(anyhow::Error::new)?;
        serde_json::from_value(response).map_err(Into::into)
    }

    pub fn cancel_without_timeout(&self) -> Result<()> {
        if !self.daemon.is_running() {
            return Ok(());
        }
        let (_, response) = self.daemon.begin_call(
            SCROLL_CAPTURE_MODULE,
            ScrollCaptureMethod::Cancel.id(),
            None,
        )?;
        response
            .recv()
            .map_err(|_| anyhow!("Request dropped: {SCROLL_CAPTURE_MODULE}.cancel"))?
            .map_err(|message| anyhow!("{message}"))?;
        Ok(())
    }

    #[cfg(all(target_os = "macos", not(test)))]
    pub fn begin_auto_scroll_change(
        &self,
        excluded_window_ids: Option<&[i64]>,
    ) -> Result<impl FnOnce() -> Result<Value> + Send + 'static> {
        let (method, params) = match excluded_window_ids {
            Some(ids) => (
                ScrollCaptureMethod::StartAutoScroll,
                (!ids.is_empty()).then(|| json!({"excludedWindowIds": ids})),
            ),
            None => (ScrollCaptureMethod::StopAutoScroll, None),
        };
        self.daemon
            .begin_request(SCROLL_CAPTURE_MODULE, method.id(), params)
    }

    #[cfg(any(test, all(windows, feature = "parity")))]
    pub fn start_auto_scroll(&self, excluded_window_ids: &[i64]) -> Result<()> {
        #[cfg(test)]
        if record_auto_scroll_for_test(ScrollCaptureMethod::StartAutoScroll, excluded_window_ids) {
            return Ok(());
        }
        self.daemon.ensure_running()?;
        let params = (!excluded_window_ids.is_empty())
            .then(|| serde_json::json!({ "excludedWindowIds": excluded_window_ids }));
        self.daemon
            .call(
                SCROLL_CAPTURE_MODULE,
                ScrollCaptureMethod::StartAutoScroll.id(),
                params,
            )
            .map(|_| ())
    }

    #[cfg(any(test, all(windows, feature = "parity")))]
    pub fn stop_auto_scroll(&self) -> Result<()> {
        #[cfg(test)]
        if record_auto_scroll_for_test(ScrollCaptureMethod::StopAutoScroll, &[]) {
            return Ok(());
        }
        self.daemon.ensure_running()?;
        self.daemon
            .call(
                SCROLL_CAPTURE_MODULE,
                ScrollCaptureMethod::StopAutoScroll.id(),
                None,
            )
            .map(|_| ())
    }
}

impl RecordingControlClient<'_> {
    #[cfg(target_os = "macos")]
    pub fn set_tooltip(
        &self,
        owner: u32,
        sequence: u64,
        text: Option<&str>,
        dark: bool,
        geometry: TooltipGeometry,
        is_current: impl Fn() -> bool,
    ) -> Result<()> {
        let superseded = || text.is_some() && !is_current();
        if superseded() || (text.is_none() && !self.daemon.is_running()) {
            return Ok(());
        }
        self.daemon.ensure_running()?;
        if superseded() {
            return Ok(());
        }
        self.daemon
            .call(
                RECORDING_CONTROL_MODULE,
                RecordingControlMethod::SetTooltip.id(),
                Some(json!({
                    "ownerId": owner,
                    "sequence": sequence,
                    "text": text,
                    "dark": dark,
                    "ownerFrame": geometry.owner,
                    "trigger": geometry.trigger,
                })),
            )
            .map(|_| ())
    }

    pub fn list_ios_devices(&self) -> Result<Vec<MediaDevice>> {
        self.daemon.ensure_running()?;
        let response = self.daemon.call(
            RECORDING_CONTROL_MODULE,
            RecordingControlMethod::ListIosDevices.id(),
            None,
        )?;
        let response: IosDeviceList = serde_json::from_value(response)?;
        Ok(response.devices)
    }
}

pub struct FreezeScreenClient<'a> {
    daemon: &'a DaemonHandle,
}

impl FreezeScreenClient<'_> {
    pub fn freeze(&self) -> Result<()> {
        self.daemon.ensure_running()?;
        let response = self.daemon.call(
            FREEZE_SCREEN_MODULE,
            FreezeScreenMethod::Freeze.id(),
            Some(json!({})),
        )?;
        match response.get("frozen").and_then(Value::as_bool) {
            Some(true) => Ok(()),
            _ => Err(anyhow!("Screen freezing is unavailable")),
        }
    }

    pub fn release(&self) -> Result<()> {
        if !self.daemon.is_running() {
            return Ok(());
        }
        self.daemon
            .call(
                FREEZE_SCREEN_MODULE,
                FreezeScreenMethod::Release.id(),
                Some(json!({})),
            )
            .map(|_| ())
    }

    pub fn prewarm(&self) -> Result<()> {
        if !self.daemon.is_running() {
            return Ok(());
        }
        self.daemon
            .call(
                FREEZE_SCREEN_MODULE,
                FreezeScreenMethod::Prewarm.id(),
                Some(json!({})),
            )
            .map(|_| ())
    }
}

pub struct TimerControlClient<'a> {
    daemon: &'a DaemonHandle,
}

impl TimerControlClient<'_> {
    pub fn show(&self, request: &TimerShowRequest) -> Result<()> {
        self.daemon.ensure_running()?;
        let params = serde_json::to_value(request)?;
        self.daemon
            .call(
                TIMER_CONTROL_MODULE,
                TimerControlMethod::Show.id(),
                Some(params),
            )
            .map(|_| ())
    }

    pub fn hide(&self) -> Result<()> {
        if !self.daemon.is_running() {
            return Ok(());
        }
        self.daemon
            .call(TIMER_CONTROL_MODULE, TimerControlMethod::Hide.id(), None)
            .map(|_| ())
    }
}

impl QrCodeClient<'_> {
    pub fn detect(&self, image_path: &Path) -> Result<String> {
        self.daemon.ensure_running()?;
        let params = serde_json::to_value(QrDetectRequest {
            image_path: image_path.to_path_buf(),
        })?;
        let response = self
            .daemon
            .call(QRCODE_MODULE, QrCodeMethod::Detect.id(), Some(params))?;
        let result: QrDetectResult = serde_json::from_value(response)?;
        Ok(result.payload)
    }
}

pub struct WindowSelectorClient<'a> {
    daemon: &'a DaemonHandle,
}

impl WindowSelectorClient<'_> {
    pub fn list(&self) -> Result<Vec<WindowInfo>> {
        self.daemon.ensure_running()?;
        let response = self.daemon.call(
            WINDOW_SELECTOR_MODULE,
            WindowSelectorMethod::List.id(),
            None,
        )?;
        serde_json::from_value(response.get("windows").cloned().unwrap_or_default())
            .map_err(Into::into)
    }
}

pub struct ScreenshotClient<'a> {
    daemon: &'a DaemonHandle,
}

impl ScreenshotClient<'_> {
    pub fn capture_area(&self, request: &CaptureAreaRequest) -> Result<()> {
        self.daemon.ensure_running()?;
        let params = serde_json::to_value(request)?;
        #[cfg(target_os = "linux")]
        let result = if crate::system::linux_session::current()
            == crate::system::linux_session::LinuxSession::Wayland
        {
            self.daemon.call_without_timeout(
                SCREENSHOT_MODULE,
                ScreenshotMethod::CaptureArea.id(),
                Some(params),
            )
        } else {
            self.daemon.call(
                SCREENSHOT_MODULE,
                ScreenshotMethod::CaptureArea.id(),
                Some(params),
            )
        };
        #[cfg(not(target_os = "linux"))]
        let result = self.daemon.call(
            SCREENSHOT_MODULE,
            ScreenshotMethod::CaptureArea.id(),
            Some(params),
        );
        result.map_err(|error| {
            let message = format!("capture-area failed: {error}");
            error.context(message)
        })?;
        Ok(())
    }

    pub fn capture_window(&self, request: &CaptureWindowRequest) -> Result<()> {
        self.daemon.ensure_running()?;
        let params = serde_json::to_value(request)?;
        self.daemon
            .call(
                SCREENSHOT_MODULE,
                ScreenshotMethod::CaptureWindow.id(),
                Some(params),
            )
            .map_err(|error| {
                let message = format!("capture-window failed: {error}");
                error.context(message)
            })?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub fn list_displays(&self) -> Result<Vec<DisplayInfo>> {
        self.daemon.ensure_running()?;
        let response = self.daemon.call(
            SCREENSHOT_MODULE,
            ScreenshotLinuxMethod::ListDisplays.id(),
            None,
        )?;
        serde_json::from_value(response.get("displays").cloned().unwrap_or_default())
            .map_err(Into::into)
    }
}

impl DaemonInner {
    fn dispatch_event(&self, event: &str, data: &Value) {
        let handlers: Vec<_> = self.event_handlers.lock().values().cloned().collect();
        for handler in handlers {
            handler(event, data);
        }
    }

    fn handle_line(
        self: &Arc<Self>,
        line: &str,
        startup: Option<&SyncSender<DaemonStartup>>,
        source_pid: Option<u32>,
    ) {
        let message: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => {
                eprintln!("[daemon] Failed to parse: {line}");
                return;
            }
        };

        if let Some(event) = message.get("event").and_then(Value::as_str) {
            if event == poratake_daemon_common::contract::SYSTEM_READY_EVENT {
                if self.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                let is_current = source_pid.is_none_or(|pid| {
                    self.child
                        .lock()
                        .as_ref()
                        .is_some_and(|child| child.id() == pid)
                });
                if is_current {
                    *self.ready_since.lock() = Some(std::time::Instant::now());
                } else {
                    return;
                }
                if let Some(startup) = startup {
                    let _ = startup.try_send(DaemonStartup::Ready);
                }
                if self.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
            }
            let data = message.get("data").cloned().unwrap_or(Value::Null);
            self.dispatch_event(event, &data);
            return;
        }

        let id = match message.get("id").and_then(Value::as_str) {
            Some(id) => id.to_string(),
            None => return,
        };

        let pending = self.pending.lock().remove(&id);
        if let Some(pending) = pending {
            let outcome = if message.get("success").and_then(Value::as_bool) == Some(true) {
                Ok(message.get("result").cloned().unwrap_or(Value::Null))
            } else {
                let error = message.get("error");
                let message_text = error
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown error")
                    .to_string();
                let code = error
                    .and_then(|error| error.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("UNKNOWN")
                    .to_string();
                Err(DaemonRpcError {
                    code,
                    message: message_text,
                })
            };
            // Ignore send failures when the caller already timed out.
            match pending.sender.try_send(outcome) {
                Ok(()) | Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {}
            }
        }
    }

    fn handle_exit(
        self: &Arc<Self>,
        pid: u32,
        startup: &SyncSender<DaemonStartup>,
        exit_signal: &ExitSignal,
    ) {
        {
            let mut child = self.child.lock();
            let Some(exited) = child.as_mut().filter(|child| child.id() == pid) else {
                return;
            };
            if !matches!(exited.try_wait(), Ok(Some(_))) {
                return;
            }
            *self.stdin.lock() = None;
            self.reject_all_pending("Daemon exited");
            *child = None;
        }
        let ready_since = self.ready_since.lock().take();
        if should_reset_restart_attempts(ready_since, std::time::Instant::now()) {
            self.restart_attempts.store(0, Ordering::SeqCst);
        }
        exit_signal.signal();
        let _ = startup.try_send(DaemonStartup::Exited);
        self.dispatch_event(
            poratake_daemon_common::contract::SYSTEM_EXIT_EVENT,
            &Value::Null,
        );

        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }

        self.schedule_restart();
    }

    fn schedule_restart(self: &Arc<Self>) {
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let attempts = self.restart_attempts.fetch_add(1, Ordering::SeqCst);
        if attempts >= MAX_RESTART_ATTEMPTS {
            eprintln!("[daemon] Max restart attempts reached");
            return;
        }

        let delay = RESTART_BACKOFF_BASE_MS * 2u64.saturating_pow(attempts);
        eprintln!(
            "[daemon] Restarting in {delay}ms (attempt {})",
            attempts + 1
        );
        if self.shutdown_signal.wait(Duration::from_millis(delay)) {
            return;
        }

        if self.shutting_down.load(Ordering::SeqCst) || self.child.lock().is_some() {
            return;
        }

        let handle = DaemonHandle {
            inner: self.clone(),
        };
        if let Err(error) = handle.start() {
            eprintln!("[daemon] restart failed: {error}");
            if !error.is::<DaemonExitedBeforeReady>() {
                self.schedule_restart();
            }
        }
    }

    fn reject_all_pending(&self, message: &str) {
        let mut pending = self.pending.lock();
        for (_, entry) in pending.drain() {
            let _ = entry.sender.try_send(Err(DaemonRpcError {
                code: "DAEMON_UNAVAILABLE".into(),
                message: message.to_string(),
            }));
        }
    }
}

fn should_reset_restart_attempts(
    ready_since: Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    ready_since.is_some_and(|since| now.saturating_duration_since(since) >= STABLE_UPTIME_FOR_RESET)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_is_not_running_before_start() {
        let daemon = DaemonHandle::with_binary(PathBuf::new());
        assert!(!daemon.is_running());
    }

    #[test]
    fn recording_stop_duration_accepts_only_positive_media_durations() {
        assert_eq!(
            recording_stop_duration(&serde_json::json!({"duration": 2.0})),
            Some(2.0)
        );
        for response in [
            serde_json::json!({}),
            serde_json::json!({"duration": null}),
            serde_json::json!({"duration": 0}),
            serde_json::json!({"duration": -1}),
            serde_json::json!({"duration": "2"}),
        ] {
            assert_eq!(recording_stop_duration(&response), None);
        }
    }

    #[test]
    fn recording_stop_info_preserves_camera_track_warning() {
        assert_eq!(
            recording_stop_info(&serde_json::json!({"duration": 2.0, "cameraTrackMissing": true})),
            ScreenRecordingStopInfo {
                duration: Some(2.0),
                camera_track_missing: true
            }
        );
        for value in [
            serde_json::json!({}),
            serde_json::json!({"cameraTrackMissing": false}),
            serde_json::json!({"cameraTrackMissing": "true"}),
        ] {
            assert!(!recording_stop_info(&value).camera_track_missing);
        }
    }

    #[test]
    fn scoped_event_subscriptions_are_removed_when_dropped() {
        let daemon = DaemonHandle::with_binary(PathBuf::from("unused"));
        let events = Arc::new(AtomicU32::new(0));
        let received = events.clone();
        let subscription = daemon.subscribe(Arc::new(move |event, _| {
            if event == "timer-control:cancel" {
                received.fetch_add(1, Ordering::Relaxed);
            }
        }));

        daemon
            .inner
            .handle_line(r#"{"event":"timer-control:cancel"}"#, None, None);
        assert_eq!(events.load(Ordering::Relaxed), 1);
        drop(subscription);
        daemon
            .inner
            .handle_line(r#"{"event":"timer-control:cancel"}"#, None, None);
        assert_eq!(events.load(Ordering::Relaxed), 1);
        assert!(daemon.inner.event_handlers.lock().is_empty());
    }

    #[test]
    fn daemon_exit_is_observable_to_scoped_waiters() {
        let daemon = DaemonHandle::with_binary(PathBuf::from("unused"));
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let _subscription = daemon.subscribe(Arc::new(move |event, _| {
            if event == poratake_daemon_common::contract::SYSTEM_EXIT_EVENT {
                tx.send(()).ok();
            }
        }));

        daemon.inner.dispatch_event(
            poratake_daemon_common::contract::SYSTEM_EXIT_EVENT,
            &Value::Null,
        );
        assert!(rx.try_recv().is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn an_exit_before_ready_releases_startup_and_retries() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::time::Instant;

        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().join("daemon");
        std::fs::write(
            &fixture,
            r#"#!/bin/sh
printf x >> "$0.starts"
if [ "$(wc -c < "$0.starts")" -lt 3 ]; then
    exit 42
fi
printf '%s\n' '{"event":"system:ready"}'
while IFS= read -r request; do
    case "$request" in
        *'"method":"quit"'*) exit 0 ;;
    esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();
        let daemon = DaemonHandle::with_binary(fixture);
        let (events, received) = std::sync::mpsc::channel();
        let _subscription = daemon.subscribe(Arc::new(move |event, _| {
            let _ = events.send(event.to_owned());
        }));

        let started = Instant::now();
        assert!(daemon.start().unwrap_err().is::<DaemonExitedBeforeReady>());
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(!daemon.is_running());

        let timeout = Duration::from_secs(6);
        for _ in 0..2 {
            assert_eq!(
                received.recv_timeout(timeout).unwrap(),
                poratake_daemon_common::contract::SYSTEM_EXIT_EVENT
            );
        }
        assert_eq!(received.recv_timeout(timeout).unwrap(), "system:ready");
        assert!(daemon.is_running());
        assert_eq!(
            std::fs::read(directory.path().join("daemon.starts")).unwrap(),
            b"xxx"
        );
        daemon.stop();
    }

    #[cfg(unix)]
    #[test]
    fn daemon_crash_rejects_pending_request_and_restarts() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().join("daemon");
        std::fs::write(
            &fixture,
            r#"#!/bin/sh
printf '%s\n' '{"event":"system:ready"}'
while IFS= read -r request; do
    case "$request" in
        *'"method":"crash"'*) exit 42 ;;
        *'"method":"quit"'*) exit 0 ;;
    esac
    id=${request#*'"id":"'}
    id=${id%%'"'*}
    printf '{"id":"%s","success":true,"result":"pong"}\n' "$id"
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();

        let daemon = DaemonHandle::with_binary(fixture);
        let (events, received) = std::sync::mpsc::channel();
        let _subscription = daemon.subscribe(Arc::new(move |event, _| {
            let _ = events.send(event.to_owned());
        }));
        let timeout = Duration::from_secs(5);

        daemon.start().unwrap();
        assert_eq!(received.recv_timeout(timeout).unwrap(), "system:ready");
        let old_pid = daemon.inner.child.lock().as_ref().unwrap().id();
        let (_, pending) = daemon.begin_call("fixture", "crash", None).unwrap();
        let error = pending.recv_timeout(timeout).unwrap().unwrap_err();
        assert_eq!(error.code, "DAEMON_UNAVAILABLE");
        assert_eq!(
            received.recv_timeout(timeout).unwrap(),
            poratake_daemon_common::contract::SYSTEM_EXIT_EVENT
        );
        assert!(!wait_for_child_exit(old_pid).unwrap());

        assert_eq!(received.recv_timeout(timeout).unwrap(), "system:ready");
        let restarted = daemon.inner.child.lock().as_ref().unwrap().id();
        assert_ne!(old_pid, restarted);
        assert_eq!(
            daemon
                .call_with_timeout("fixture", "ping", None, timeout)
                .unwrap(),
            json!("pong")
        );
        daemon.stop();
        assert!(!daemon.is_running());
        assert!(!wait_for_child_exit(restarted).unwrap());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_bundled_app_starts_the_daemon_shipped_in_its_resources() {
        use std::os::unix::fs::PermissionsExt as _;

        const CHILD: &str = "PORATAKE_TEST_BUNDLED_DAEMON_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let directory = tempfile::tempdir().unwrap();
            let contents = directory.path().join("Poratake.app/Contents");
            let executable = contents.join("MacOS/poratake-gpui");
            let bundled = contents.join("Resources/daemon/poratake-daemon");
            let launched = directory.path().join("launched");
            std::fs::create_dir_all(contents.join("MacOS")).unwrap();
            std::fs::create_dir_all(bundled.parent().unwrap()).unwrap();
            std::fs::copy(std::env::current_exe().unwrap(), &executable).unwrap();
            std::fs::write(
                &bundled,
                format!(
                    "#!/bin/sh\nprintf '%s' \"$0\" > \"{}\"\n{}",
                    launched.display(),
                    r#"printf '%s\n' '{"event":"system:ready"}'
while IFS= read -r request; do
    case "$request" in
        *'"method":"quit"'*) exit 0 ;;
    esac
    id=${request#*'"id":"'}
    id=${id%%'"'*}
    printf '{"id":"%s","success":true,"result":{"hidden":true}}\n' "$id"
done
"#
                ),
            )
            .unwrap();
            std::fs::set_permissions(&bundled, std::fs::Permissions::from_mode(0o700)).unwrap();
            let output = std::process::Command::new(&executable)
                .args([
                    "--exact",
                    "daemon::tests::a_bundled_app_starts_the_daemon_shipped_in_its_resources",
                    "--nocapture",
                ])
                .env_remove("PORATAKE_DAEMON_PATH")
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let started = std::fs::read_to_string(&launched).unwrap();
            assert_eq!(
                std::fs::canonicalize(started.trim()).unwrap(),
                bundled.canonicalize().unwrap()
            );
            return;
        }
        let daemon = DaemonHandle::new();
        daemon.desktop_helper().hide().unwrap();
        daemon.desktop_helper().show().unwrap();
        daemon.stop();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn superseded_tooltip_show_is_dropped_after_daemon_startup() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("daemon");
        std::fs::write(
            &fixture,
            r#"#!/bin/sh
printf '%s\n' '{"event":"system:ready"}'
while IFS= read -r request; do
    case "$request" in
        *'"method":"quit"'*) exit 0 ;;
        *'"method":"setTooltip"'*) printf '%s\n' "$request" >> "$0.tooltips"; exit 42 ;;
    esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();
        let daemon = DaemonHandle::with_binary(fixture);
        let latest = Arc::new(AtomicU64::new(1));
        let (checked, checked_rx) = std::sync::mpsc::sync_channel(1);
        let (start, start_rx) = std::sync::mpsc::sync_channel(1);
        let show_daemon = daemon.clone();
        let show_latest = latest.clone();
        let show = thread::spawn(move || {
            let first = std::cell::Cell::new(true);
            show_daemon.recording_control().set_tooltip(
                19,
                1,
                Some("Close preview"),
                false,
                Default::default(),
                || {
                    let is_current = show_latest.load(Ordering::Relaxed) == 1;
                    if first.replace(false) {
                        checked.send(()).unwrap();
                        start_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                    }
                    is_current
                },
            )
        });
        checked_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(!daemon.is_running());
        latest.store(2, Ordering::Relaxed);
        daemon
            .recording_control()
            .set_tooltip(19, 2, None, false, Default::default(), || true)
            .unwrap();
        start.send(()).unwrap();
        let result = show.join().unwrap();
        let sent_show = dir.path().join("daemon.tooltips").is_file();
        daemon.stop();
        assert!(
            !sent_show,
            "a tooltip cancelled before startup was sent to the new daemon"
        );
        result.unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn stopping_a_daemon_during_startup_does_not_wait_for_ready() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::time::Instant;

        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().join("daemon");
        std::fs::write(
            &fixture,
            "#!/bin/sh\nprintf x > \"$0.started\"\nwhile IFS= read -r line; do :; done\n",
        )
        .unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();

        let daemon = DaemonHandle::with_binary(fixture);
        let starting = daemon.clone();
        let launch = thread::spawn(move || starting.start());
        let deadline = Instant::now() + Duration::from_secs(3);
        while !directory.path().join("daemon.started").is_file() || !daemon.is_running() {
            assert!(Instant::now() < deadline, "fixture daemon did not start");
            #[expect(
                clippy::disallowed_methods,
                reason = "the fixture script signals readiness only through a file"
            )]
            thread::sleep(Duration::from_millis(5));
        }
        let pid = daemon.inner.child.lock().as_ref().unwrap().id();
        let started = Instant::now();
        daemon.stop();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(
            launch.join().unwrap().unwrap_err().to_string(),
            "Daemon is shutting down"
        );
        assert!(!daemon.is_running());
        assert!(!wait_for_child_exit(pid).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn stopping_a_daemon_that_quits_returns_before_the_grace_period_ends() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::time::Instant;

        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().join("daemon");
        std::fs::write(
            &fixture,
            "#!/bin/sh\nprintf '%s\\n' '{\"event\":\"system:ready\"}'\nIFS= read -r request\n",
        )
        .unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();

        let daemon = DaemonHandle::with_binary(fixture);
        daemon.start().unwrap();
        let started = Instant::now();
        daemon.stop();

        assert!(started.elapsed() < Duration::from_millis(QUIT_GRACE_MS));
        assert!(!daemon.is_running());
    }

    #[cfg(unix)]
    #[test]
    fn stopping_a_daemon_that_closes_stdout_waits_for_cleanup_within_grace() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::time::Instant;

        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().join("daemon");
        std::fs::write(
            &fixture,
            r#"#!/bin/sh
printf '%s
' '{"event":"system:ready"}'
while IFS= read -r request; do
    case "$request" in
        *'"method":"quit"'*)
            exec >&-
            : > "$0.closed"
            while [ ! -f "$0.allow" ]; do sleep 0.01; done
            : > "$0.done"
            exit 0
            ;;
    esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();

        let daemon = DaemonHandle::with_binary(fixture);
        let (events, received) = std::sync::mpsc::channel();
        let _subscription = daemon.subscribe(Arc::new(move |event, _| {
            let _ = events.send(event.to_owned());
        }));

        daemon.start().unwrap();
        assert_eq!(
            received.recv_timeout(Duration::from_secs(2)).unwrap(),
            "system:ready"
        );
        let pid = daemon.inner.child.lock().as_ref().unwrap().id();
        let stopping = daemon.clone();
        let stop_thread = thread::spawn(move || stopping.stop());

        let deadline = Instant::now() + Duration::from_secs(2);
        while !directory.path().join("daemon.closed").is_file() {
            assert!(Instant::now() < deadline, "fixture did not close stdout");
            #[expect(
                clippy::disallowed_methods,
                reason = "the fixture script signals progress only through a file"
            )]
            thread::sleep(Duration::from_millis(5));
        }
        assert!(daemon.is_running());
        assert!(!stop_thread.is_finished());
        assert!(!directory.path().join("daemon.done").is_file());

        std::fs::write(directory.path().join("daemon.allow"), b"1").unwrap();
        stop_thread.join().unwrap();

        assert!(directory.path().join("daemon.done").is_file());
        assert!(!daemon.is_running());
        assert_eq!(
            received.recv_timeout(Duration::from_secs(2)).unwrap(),
            poratake_daemon_common::contract::SYSTEM_EXIT_EVENT
        );
        assert!(!wait_for_child_exit(pid).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn stopping_a_daemon_that_ignores_quit_force_kills_after_grace() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().join("daemon");
        std::fs::write(
            &fixture,
            r#"#!/bin/sh
printf '%s
' '{"event":"system:ready"}'
while IFS= read -r request; do
    case "$request" in
        *'"method":"quit"'*)
            exec >&-
            : > "$0.quit"
            while IFS= read -r _; do :; done
            : > "$0.clean"
            exit 0
            ;;
    esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();

        let daemon = DaemonHandle::with_binary(fixture);
        daemon.start().unwrap();
        let pid = daemon.inner.child.lock().as_ref().unwrap().id();
        daemon.stop();

        assert!(directory.path().join("daemon.quit").is_file());
        assert!(!directory.path().join("daemon.clean").is_file());
        assert!(!daemon.is_running());
        assert!(!wait_for_child_exit(pid).unwrap());
    }

    #[test]
    fn stopped_daemon_does_not_restart_for_a_late_request() {
        let daemon = DaemonHandle::with_binary(PathBuf::from("unused"));
        daemon.stop();
        let error = daemon.desktop_helper().hide().unwrap_err().to_string();
        assert_eq!(error, "Daemon is shutting down");
        assert!(!daemon.is_running());
    }

    #[test]
    fn recording_overlay_is_exposed_only_through_the_typed_client() {
        let _ = DaemonHandle::recording_overlay;
        let _ = RecordingOverlayClient::show_window;
        let _ = RecordingOverlayClient::hide;
    }

    #[test]
    fn rpc_error_code_survives_transport_for_typed_recovery() {
        let daemon = DaemonHandle::with_binary(PathBuf::from("unused"));
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        daemon
            .inner
            .pending
            .lock()
            .insert("retryable-finish".into(), Pending { sender: tx });

        daemon.inner.handle_line(
            r#"{"id":"retryable-finish","success":false,"error":{"code":"STITCH_RETRYABLE","message":"could not start worker"}}"#,
            None,
            None,
        );

        let error = rx.recv().unwrap().unwrap_err();
        assert_eq!(error.code, "STITCH_RETRYABLE");
        assert_eq!(error.message, "could not start worker");
    }

    #[test]
    fn windows_daemon_launch_self_spawns_with_daemon_flag_by_default() {
        let exe = PathBuf::from(r"C:\Program Files\Poratake\poratake-gpui.exe");
        let launch =
            resolve_windows_daemon_launch(None, Some(exe.clone()), || PathBuf::from("fallback"));
        assert_eq!(
            launch,
            DaemonLaunch {
                binary_path: exe,
                args: vec![DAEMON_SUBPROCESS_ARG.to_string()],
            }
        );
    }

    #[test]
    fn windows_daemon_launch_respects_existing_env_override() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        let override_path = temp.path().to_path_buf();
        let launch = resolve_windows_daemon_launch(
            Some(override_path.clone()),
            Some(PathBuf::from(r"C:\Poratake\poratake-gpui.exe")),
            || PathBuf::from("fallback"),
        );
        assert_eq!(
            launch,
            DaemonLaunch {
                binary_path: override_path,
                args: Vec::new(),
            }
        );
    }

    #[test]
    fn windows_daemon_launch_falls_back_when_exe_unavailable() {
        let launch = resolve_windows_daemon_launch(None, None, || PathBuf::from("fallback"));
        assert_eq!(
            launch,
            DaemonLaunch {
                binary_path: PathBuf::from("fallback"),
                args: Vec::new(),
            }
        );
    }

    #[test]
    fn the_daemon_path_override_applies_only_to_existing_paths_in_development_builds() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        let existing = Some(temp.path().as_os_str().to_owned());
        let missing = Some(std::ffi::OsString::from(
            "/nonexistent/poratake-daemon-override",
        ));

        assert_eq!(
            development_daemon_path(true, existing.clone()),
            Some(temp.path().to_path_buf())
        );
        assert_eq!(development_daemon_path(false, existing), None);
        assert_eq!(development_daemon_path(true, missing), None);
        assert_eq!(development_daemon_path(true, None), None);
    }

    #[test]
    fn hiding_camera_preview_when_daemon_is_stopped_does_not_restart_it() {
        let daemon = DaemonHandle::with_binary(PathBuf::from("/nonexistent/poratake-daemon"));
        assert!(!daemon.is_running());
        daemon.camera_preview().hide().unwrap();
        assert!(!daemon.is_running());
    }

    #[test]
    fn ocr_recognize_full_returns_error_when_daemon_unavailable_and_deserializes_boxes() {
        let daemon = DaemonHandle::with_binary(PathBuf::from("/nonexistent/poratake-daemon"));
        let request = OcrRecognizeRequest {
            image_path: PathBuf::from("capture.png"),
            languages: vec!["en-US".into()],
        };
        assert!(daemon.ocr().recognize_full(&request).is_err());

        let parsed: OcrRecognizeResult = serde_json::from_value(json!({
            "text": "alice@example.com",
            "boxes": [
                {
                    "x": 0.1,
                    "y": 0.2,
                    "width": 0.3,
                    "height": 0.05,
                    "text": "alice@example.com",
                    "confidence": 0.99
                }
            ]
        }))
        .unwrap();
        assert_eq!(parsed.text, "alice@example.com");
        assert_eq!(parsed.boxes.len(), 1);
        assert_eq!(parsed.boxes[0].text, "alice@example.com");
        assert_eq!(parsed.boxes[0].confidence, Some(0.99));
    }

    #[cfg(unix)]
    #[test]
    fn begin_request_and_camera_preview_helpers_complete_off_thread() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().join("daemon");
        std::fs::write(
            &fixture,
            r#"#!/bin/sh
printf '%s\n' '{"event":"system:ready"}'
while IFS= read -r request; do
    case "$request" in
        *'"method":"quit"'*) exit 0 ;;
        *'"method":"show"'*)
            id=${request#*'"id":"'}
            id=${id%%'"'*}
            printf '{"id":"%s","success":true,"result":{"visible":true}}\n' "$id"
            ;;
        *'"method":"hide"'*)
            id=${request#*'"id":"'}
            id=${id%%'"'*}
            printf '{"id":"%s","success":true,"result":{"visible":false}}\n' "$id"
            ;;
        *)
            id=${request#*'"id":"'}
            id=${id%%'"'*}
            printf '{"id":"%s","success":true,"result":{"ok":true}}\n' "$id"
            ;;
    esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();

        let daemon = DaemonHandle::with_binary(fixture);
        daemon.start().unwrap();

        let wait_ping = daemon.begin_request("fixture", "ping", None).unwrap();
        let ping_result = thread::spawn(wait_ping).join().unwrap().unwrap();
        assert_eq!(ping_result, json!({"ok": true}));

        let request = CameraPreviewRequest {
            device_id: None,
            device_name: None,
            resolution: None,
            flipped: None,
            x: None,
            y: None,
        };
        let wait_show = daemon.camera_preview().begin_show(&request).unwrap();
        thread::spawn(wait_show).join().unwrap().unwrap();

        let wait_hide = daemon.camera_preview().begin_hide().unwrap();
        thread::spawn(wait_hide).join().unwrap().unwrap();

        daemon.stop();
    }

    #[cfg(unix)]
    #[test]
    fn stop_wakes_restart_backoff_without_waiting_for_delay() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::time::Instant;

        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().join("daemon");
        std::fs::write(
            &fixture,
            r#"#!/bin/sh
printf '%s\n' '{"event":"system:ready"}'
while IFS= read -r request; do
    case "$request" in
        *'"method":"crash"'*) exit 42 ;;
        *'"method":"quit"'*) exit 0 ;;
    esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();

        let daemon = DaemonHandle::with_binary(fixture);
        let (exited_tx, exited_rx) = std::sync::mpsc::sync_channel(1);
        let _subscription = daemon.subscribe(Arc::new(move |event, _| {
            if event == poratake_daemon_common::contract::SYSTEM_EXIT_EVENT {
                let _ = exited_tx.try_send(());
            }
        }));
        daemon.start().unwrap();
        let _ = daemon.begin_call("fixture", "crash", None).unwrap();
        exited_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let started = Instant::now();
        daemon.stop();
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(!daemon.is_running());
    }

    #[test]
    fn restart_attempts_reset_only_after_stable_uptime() {
        let now = std::time::Instant::now();
        assert!(!should_reset_restart_attempts(None, now));
        assert!(!should_reset_restart_attempts(
            Some(now - (STABLE_UPTIME_FOR_RESET - Duration::from_millis(1))),
            now
        ));
        assert!(should_reset_restart_attempts(
            Some(now - STABLE_UPTIME_FOR_RESET),
            now
        ));
    }
}
