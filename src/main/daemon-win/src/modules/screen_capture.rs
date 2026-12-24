use super::recorder_types::{
    CaptureRect, RecorderError, RecorderState, RecorderStatus, RecordingConfig, RecordingResult,
    StagedAsset, recording_project_dir,
};
use super::recording_audio::{
    AudioCaptureSet, AudioDevice, configure_aac_audio_stream, write_pcm16_audio_sample,
};
use super::recording_camera::{CameraRecordingConfig, CameraSyncClock, RecordingCamera};
use super::recording_codecs::{
    WindowsVideoCodec, probe_encoders_in_mf, quality_level_to_mf_quality, resolve_codec_candidates,
};
use super::recording_input::{InputTracker, TrackerBounds, TrackerSource};
use crate::com::retain_process_mta;
use crate::display_calibration::transfer_for_blocking;
use crate::display_color::{DisplayTransfer, capture_pixel_format};
use crate::encoder_writer::EncoderWriter;
use crate::mf::{create_attributes, create_video_type, retain_media_foundation};
use crate::tone_map::{FitStage, ToneMapStage, source_view, target_view};
use poratake_daemon_common::contract::resolve_scaled_dimensions;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
    D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Multithread, ID3D11RenderTargetView, ID3D11Resource,
    ID3D11ShaderResourceView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIDevice, IDXGIFactory1,
};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW,
    HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW, MonitorFromWindow,
};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonQuality, CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVGOPSize,
    IMF2DBuffer, IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult, IMFAttributes,
    IMFByteStream, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample,
    MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_FIXED_SIZE_SAMPLES, MF_MT_MAX_KEYFRAME_SPACING,
    MF_MT_MPEG2_LEVEL, MF_MT_MPEG2_PROFILE, MF_MT_SAMPLE_SIZE, MF_MT_TRANSFER_FUNCTION,
    MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_SINK_WRITER_D3D_MANAGER, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer,
    MFCreateSinkWriterFromURL, MFCreateTrackedSample, MFGetSystemTime, MFVideoFormat_ARGB32,
    MFVideoPrimaries_BT709, MFVideoTransFunc_709, MFVideoTransferMatrix_BT709,
    eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_Quality,
    eAVEncCommonRateControlMode_UnconstrainedVBR,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, MONITORINFOF_PRIMARY};
use windows::core::{BOOL, IInspectable, Interface, PCWSTR, factory, implement};

pub(super) const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(30);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const DEVICE_COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const FRAME_WAIT: Duration = Duration::from_millis(20);
pub(super) const ENCODER_BACKPRESSURE_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const ENCODER_TEXTURE_COUNT: usize = 6;
pub(super) const MAX_SOURCE_VIEWS: usize = 8;
const HNS_PER_SECOND: f64 = 10_000_000.0;
const HNS_PER_SECOND_I64: i64 = 10_000_000;
const UNPACED_UPDATES_PER_FRAME: i64 = 4;

#[derive(Clone, Copy, Eq, PartialEq)]
enum ControllerPhase {
    Idle,
    Starting,
    Running,
    Stopping,
}

struct ControllerState {
    phase: ControllerPhase,
    status: RecorderStatus,
    command_sender: Option<Sender<WorkerCommand>>,
    generation: u64,
}

enum WorkerCommand {
    Pause(Sender<Result<RecorderStatus, RecorderError>>),
    Resume(Sender<Result<RecorderStatus, RecorderError>>),
    SetMicrophone(Option<AudioDevice>, Sender<Result<(), RecorderError>>),
    SetSystemAudio(bool, Sender<Result<(), RecorderError>>),
    SetCamera(bool, Sender<Result<(), RecorderError>>),
    Stop(Sender<Result<RecordingResult, RecorderError>>),
}

pub struct CaptureController {
    state: Arc<Mutex<ControllerState>>,
}

pub struct CaptureStart {
    pub started: Receiver<Result<RecorderStatus, RecorderError>>,
    pub failure: CaptureFailure,
}

pub struct CaptureFailure {
    receiver: Receiver<RecorderError>,
    state: Arc<Mutex<ControllerState>>,
    generation: u64,
}

impl CaptureFailure {
    pub fn recv(self) -> Option<RecorderError> {
        let error = self.receiver.recv().ok()?;
        let state = self.state.lock().ok()?;
        if state.generation != self.generation {
            return None;
        }
        Some(error)
    }
}

impl CaptureController {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(ControllerState {
                phase: ControllerPhase::Idle,
                status: RecorderStatus::idle(),
                command_sender: None,
                generation: 0,
            })),
        }
    }

    pub fn start(&self, config: RecordingConfig) -> Result<CaptureStart, RecorderError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| RecorderError::start("Recorder state is unavailable"))?;

        if state.phase != ControllerPhase::Idle {
            return Err(RecorderError::invalid_state(format!(
                "Cannot start: recorder is {}",
                state.status.state.as_str()
            )));
        }

        let (command_sender, command_receiver) = std::sync::mpsc::channel();
        let (start_sender, start_receiver) = std::sync::mpsc::channel();
        let (failure_sender, failure_receiver) = std::sync::mpsc::channel();
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        state.phase = ControllerPhase::Starting;
        state.status = RecorderStatus::idle();
        state.command_sender = Some(command_sender);
        drop(state);

        let shared = self.state.clone();
        let panic_shared = shared.clone();
        let panic_start_sender = start_sender.clone();
        let panic_failure_sender = failure_sender.clone();
        let started = Arc::new(AtomicBool::new(false));
        let panic_started = started.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_worker(
                    config,
                    shared,
                    command_receiver,
                    start_sender,
                    failure_sender,
                    generation,
                    started,
                );
            }));
            if result.is_err() {
                recover_worker_panic(
                    &panic_shared,
                    generation,
                    panic_started.load(Ordering::Acquire),
                    &panic_start_sender,
                    &panic_failure_sender,
                );
            }
        });
        Ok(CaptureStart {
            started: start_receiver,
            failure: CaptureFailure {
                receiver: failure_receiver,
                state: self.state.clone(),
                generation,
            },
        })
    }

    pub fn pause(&self) -> Result<RecorderStatus, RecorderError> {
        let sender = self.command_sender_for(RecorderState::Recording, "pause")?;
        let (result_sender, result_receiver) = std::sync::mpsc::channel();
        sender
            .send(WorkerCommand::Pause(result_sender))
            .map_err(|_| RecorderError::capture("Recorder worker is unavailable"))?;
        result_receiver
            .recv_timeout(COMMAND_TIMEOUT)
            .map_err(|_| RecorderError::capture("Recorder did not pause in time"))?
    }

    pub fn resume(&self) -> Result<RecorderStatus, RecorderError> {
        let sender = self.command_sender_for(RecorderState::Paused, "resume")?;
        let (result_sender, result_receiver) = std::sync::mpsc::channel();
        sender
            .send(WorkerCommand::Resume(result_sender))
            .map_err(|_| RecorderError::capture("Recorder worker is unavailable"))?;
        result_receiver
            .recv_timeout(COMMAND_TIMEOUT)
            .map_err(|_| RecorderError::capture("Recorder did not resume in time"))?
    }

    pub fn stop(&self) -> Result<Receiver<Result<RecordingResult, RecorderError>>, RecorderError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| RecorderError::stop("Recorder state is unavailable"))?;

        if state.phase != ControllerPhase::Running
            || !matches!(
                state.status.state,
                RecorderState::Recording | RecorderState::Paused
            )
        {
            return Err(RecorderError::invalid_state(format!(
                "Cannot stop: recorder is {}",
                state.status.state.as_str()
            )));
        }

        let sender = state
            .command_sender
            .clone()
            .ok_or_else(|| RecorderError::capture("Recorder worker is unavailable"))?;
        let (result_sender, result_receiver) = std::sync::mpsc::channel();
        state.phase = ControllerPhase::Stopping;
        state.status.state = RecorderState::Idle;
        if sender.send(WorkerCommand::Stop(result_sender)).is_err() {
            state.phase = ControllerPhase::Idle;
            state.status = RecorderStatus::idle();
            state.command_sender = None;
            return Err(RecorderError::capture("Recorder worker is unavailable"));
        }
        Ok(result_receiver)
    }

    pub fn status(&self) -> RecorderStatus {
        self.state
            .lock()
            .map(|state| state.status.clone())
            .unwrap_or_else(|_| RecorderStatus::idle())
    }

    pub fn set_microphone(&self, device: Option<AudioDevice>) -> Result<(), RecorderError> {
        self.run_device_command("change the microphone", |response| {
            WorkerCommand::SetMicrophone(device, response)
        })
    }

    pub fn set_system_audio(&self, enabled: bool) -> Result<(), RecorderError> {
        self.run_device_command("change system audio", |response| {
            WorkerCommand::SetSystemAudio(enabled, response)
        })
    }

    pub fn set_camera(&self, enabled: bool) -> Result<(), RecorderError> {
        self.run_device_command("change the camera", |response| {
            WorkerCommand::SetCamera(enabled, response)
        })
    }

    fn run_device_command<F>(&self, operation: &str, build: F) -> Result<(), RecorderError>
    where
        F: FnOnce(Sender<Result<(), RecorderError>>) -> WorkerCommand,
    {
        let sender = self.active_command_sender(operation)?;
        let (result_sender, result_receiver) = std::sync::mpsc::channel();
        sender
            .send(build(result_sender))
            .map_err(|_| RecorderError::capture("Recorder worker is unavailable"))?;
        result_receiver
            .recv_timeout(DEVICE_COMMAND_TIMEOUT)
            .map_err(|_| RecorderError::capture(format!("Recorder did not {operation} in time")))?
    }

    fn active_command_sender(
        &self,
        operation: &str,
    ) -> Result<Sender<WorkerCommand>, RecorderError> {
        let state = self
            .state
            .lock()
            .map_err(|_| RecorderError::capture("Recorder state is unavailable"))?;

        if state.phase != ControllerPhase::Running
            || !matches!(
                state.status.state,
                RecorderState::Recording | RecorderState::Paused
            )
        {
            return Err(RecorderError::invalid_state(format!(
                "Cannot {operation}: recorder is {}",
                state.status.state.as_str()
            )));
        }

        state
            .command_sender
            .clone()
            .ok_or_else(|| RecorderError::capture("Recorder worker is unavailable"))
    }

    fn command_sender_for(
        &self,
        required_state: RecorderState,
        operation: &str,
    ) -> Result<Sender<WorkerCommand>, RecorderError> {
        let state = self
            .state
            .lock()
            .map_err(|_| RecorderError::capture("Recorder state is unavailable"))?;

        if state.phase != ControllerPhase::Running || state.status.state != required_state {
            return Err(RecorderError::invalid_state(format!(
                "Cannot {operation}: recorder is {}",
                state.status.state.as_str()
            )));
        }

        state
            .command_sender
            .clone()
            .ok_or_else(|| RecorderError::capture("Recorder worker is unavailable"))
    }
}

fn run_worker(
    config: RecordingConfig,
    shared: Arc<Mutex<ControllerState>>,
    commands: Receiver<WorkerCommand>,
    start_sender: Sender<Result<RecorderStatus, RecorderError>>,
    failure_sender: Sender<RecorderError>,
    generation: u64,
    started: Arc<AtomicBool>,
) {
    let apartment = match RecordingApartment::initialize() {
        Ok(apartment) => apartment,
        Err(error) => {
            let failure = RecorderError::start(format!(
                "Failed to initialize the Windows recording apartment: {error}"
            ));
            set_idle(&shared, generation);
            let _ = start_sender.send(Err(failure));
            return;
        }
    };

    let mut runtime = match RecordingRuntime::prepare(&config) {
        Ok(runtime) => runtime,
        Err(error) => {
            set_idle(&shared, generation);
            let _ = start_sender.send(Err(error));
            return;
        }
    };

    if let Err(error) = runtime.start() {
        runtime.abort();
        set_idle(&shared, generation);
        let _ = start_sender.send(Err(error));
        drop(runtime);
        drop(apartment);
        return;
    }

    let start_deadline = Instant::now() + FIRST_FRAME_TIMEOUT;
    let mut start_sender = Some(start_sender);
    let mut failure_sender = Some(failure_sender);
    let mut paused = false;

    loop {
        let command = commands.try_recv();
        match command {
            Ok(command) => {
                if handle_command(command, &mut runtime, &shared, &mut paused, generation) {
                    break;
                }
                continue;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                fail_worker(
                    RecorderError::capture("Recorder controller disconnected"),
                    &mut runtime,
                    &shared,
                    &mut start_sender,
                    &mut failure_sender,
                    generation,
                );
                break;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }

        if let Some(error) = runtime.try_error() {
            fail_worker(
                error,
                &mut runtime,
                &shared,
                &mut start_sender,
                &mut failure_sender,
                generation,
            );
            break;
        }

        if start_sender.is_some() && Instant::now() >= start_deadline {
            let error = RecorderError::capture("Timed out waiting for the first captured frame");
            fail_worker(
                error,
                &mut runtime,
                &shared,
                &mut start_sender,
                &mut failure_sender,
                generation,
            );
            break;
        }

        let frame_message = match runtime.capture_controls.try_recv() {
            Ok(message) => Ok(message),
            Err(std::sync::mpsc::TryRecvError::Empty)
            | Err(std::sync::mpsc::TryRecvError::Disconnected) => runtime
                .frames
                .recv_timeout(FRAME_WAIT)
                .map(FrameMessage::Frame),
        };
        match frame_message {
            Ok(FrameMessage::Frame(frame)) => {
                let source_time = match frame_time(&frame) {
                    Ok(source_time) => source_time,
                    Err(error) => {
                        fail_worker(
                            error,
                            &mut runtime,
                            &shared,
                            &mut start_sender,
                            &mut failure_sender,
                            generation,
                        );
                        break;
                    }
                };
                if paused {
                    runtime.timeline.observe(source_time);
                    continue;
                }

                match runtime.write_frame(&frame, source_time) {
                    Ok(Some(duration)) => {
                        if start_sender.is_some()
                            && let Err(error) = runtime.sync_with_first_frame(source_time)
                        {
                            fail_worker(
                                error,
                                &mut runtime,
                                &shared,
                                &mut start_sender,
                                &mut failure_sender,
                                generation,
                            );
                            break;
                        }
                        update_duration(&shared, duration, generation);
                        let pending_sender = start_sender.take();
                        if let Some(sender) = pending_sender {
                            let status = RecorderStatus {
                                state: RecorderState::Recording,
                                duration,
                            };
                            set_running(&shared, status.clone(), generation);
                            if sender.send(Ok(status)).is_ok() {
                                started.store(true, Ordering::Release);
                            }
                        }
                        if let Err(error) = runtime.drain_live_muxed_audio() {
                            fail_worker(
                                error,
                                &mut runtime,
                                &shared,
                                &mut start_sender,
                                &mut failure_sender,
                                generation,
                            );
                            break;
                        }
                    }
                    Ok(None) => {
                        if start_sender.is_none() {
                            update_live_duration(
                                &mut runtime.timeline,
                                source_time,
                                &shared,
                                generation,
                                paused,
                            );
                            if !paused && let Err(error) = runtime.drain_live_muxed_audio() {
                                fail_worker(
                                    error,
                                    &mut runtime,
                                    &shared,
                                    &mut start_sender,
                                    &mut failure_sender,
                                    generation,
                                );
                                break;
                            }
                        }
                    }
                    Err(error) => {
                        fail_worker(
                            error,
                            &mut runtime,
                            &shared,
                            &mut start_sender,
                            &mut failure_sender,
                            generation,
                        );
                        break;
                    }
                }
            }
            Ok(FrameMessage::Closed(records_window)) => {
                // A closed window must not lose the recording: stop feeding the
                // encoder, tell the app, and stay alive so its stop finalizes
                // everything captured so far.
                if records_window && start_sender.is_none() {
                    if let Some(sender) = failure_sender.take() {
                        let _ = sender.send(RecorderError::target_closed(
                            "The recorded window was closed",
                        ));
                    }
                    continue;
                }

                let message = match records_window {
                    true => "The window to record was closed",
                    false => "The captured display was disconnected",
                };
                fail_worker(
                    RecorderError::capture(message),
                    &mut runtime,
                    &shared,
                    &mut start_sender,
                    &mut failure_sender,
                    generation,
                );
                break;
            }
            Ok(FrameMessage::Error(error)) => {
                fail_worker(
                    error,
                    &mut runtime,
                    &shared,
                    &mut start_sender,
                    &mut failure_sender,
                    generation,
                );
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                if start_sender.is_none() {
                    update_live_duration(
                        &mut runtime.timeline,
                        unsafe { MFGetSystemTime() },
                        &shared,
                        generation,
                        paused,
                    );
                    if !paused && let Err(error) = runtime.drain_live_muxed_audio() {
                        fail_worker(
                            error,
                            &mut runtime,
                            &shared,
                            &mut start_sender,
                            &mut failure_sender,
                            generation,
                        );
                        break;
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                fail_worker(
                    RecorderError::capture("Windows capture frame source stopped"),
                    &mut runtime,
                    &shared,
                    &mut start_sender,
                    &mut failure_sender,
                    generation,
                );
                break;
            }
        }
    }

    drop(runtime);
    drop(apartment);
}

fn recover_worker_panic(
    shared: &Arc<Mutex<ControllerState>>,
    generation: u64,
    started: bool,
    start_sender: &Sender<Result<RecorderStatus, RecorderError>>,
    failure_sender: &Sender<RecorderError>,
) {
    let (mut state, was_poisoned) = match shared.lock() {
        Ok(state) => (state, false),
        Err(poisoned) => (poisoned.into_inner(), true),
    };
    if state.generation != generation || state.phase == ControllerPhase::Idle {
        drop(state);
        if was_poisoned {
            shared.clear_poison();
        }
        return;
    }
    state.phase = ControllerPhase::Idle;
    state.status = RecorderStatus::idle();
    state.command_sender = None;
    drop(state);
    if was_poisoned {
        shared.clear_poison();
    }
    if started {
        let _ = failure_sender.send(RecorderError::capture(
            "Recorder worker terminated unexpectedly",
        ));
    } else {
        let _ = start_sender.send(Err(RecorderError::start(
            "Recorder worker terminated unexpectedly",
        )));
    }
}

fn report_worker_failure(
    error: RecorderError,
    start_sender: &mut Option<Sender<Result<RecorderStatus, RecorderError>>>,
    failure_sender: &mut Option<Sender<RecorderError>>,
) {
    if let Some(sender) = start_sender.take() {
        let _ = sender.send(Err(error));
        return;
    }
    if let Some(sender) = failure_sender.take() {
        let _ = sender.send(error);
    }
}

fn fail_worker(
    error: RecorderError,
    runtime: &mut RecordingRuntime,
    shared: &Arc<Mutex<ControllerState>>,
    start_sender: &mut Option<Sender<Result<RecorderStatus, RecorderError>>>,
    failure_sender: &mut Option<Sender<RecorderError>>,
    generation: u64,
) {
    runtime.abort();
    set_idle(shared, generation);
    report_worker_failure(error, start_sender, failure_sender);
}

pub(super) struct RecordingApartment;

impl RecordingApartment {
    pub(super) fn initialize() -> Result<Self, windows::core::Error> {
        retain_process_mta()?;
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
        Ok(Self)
    }
}

impl Drop for RecordingApartment {
    fn drop(&mut self) {
        unsafe {
            RoUninitialize();
        }
    }
}

fn handle_command(
    command: WorkerCommand,
    runtime: &mut RecordingRuntime,
    shared: &Arc<Mutex<ControllerState>>,
    paused: &mut bool,
    generation: u64,
) -> bool {
    match command {
        WorkerCommand::Pause(response) => {
            if *paused {
                let _ = response.send(Err(RecorderError::invalid_state(
                    "Cannot pause: recorder is paused",
                )));
                return false;
            }

            if let Some(camera) = runtime.camera.as_ref()
                && let Err(error) = camera.pause()
            {
                let _ = response.send(Err(error));
                return false;
            }
            *paused = true;
            runtime.timeline.observe(unsafe { MFGetSystemTime() });
            runtime.timeline.pause();
            if let Some(audio) = runtime.audio.as_ref() {
                audio.pause(runtime.timeline.source_time());
            }
            if let Some(input) = runtime.input.as_ref() {
                input.pause();
            }
            let status = RecorderStatus {
                state: RecorderState::Paused,
                duration: runtime.timeline.duration(),
            };
            set_running(shared, status.clone(), generation);
            let _ = response.send(Ok(status));
            false
        }
        WorkerCommand::Resume(response) => {
            if !*paused {
                let _ = response.send(Err(RecorderError::invalid_state(
                    "Cannot resume: recorder is recording",
                )));
                return false;
            }

            if let Some(camera) = runtime.camera.as_ref()
                && let Err(error) = camera.resume()
            {
                let _ = response.send(Err(error));
                return false;
            }
            *paused = false;
            let source_time = unsafe { MFGetSystemTime() };
            runtime.timeline.resume(source_time);
            if let Some(audio) = runtime.audio.as_ref() {
                audio.resume(source_time);
            }
            if let Some(input) = runtime.input.as_ref() {
                input.resume();
            }
            let status = RecorderStatus {
                state: RecorderState::Recording,
                duration: runtime.timeline.duration(),
            };
            set_running(shared, status.clone(), generation);
            let _ = response.send(Ok(status));
            false
        }
        WorkerCommand::SetMicrophone(device, response) => {
            let _ = response.send(runtime.set_microphone(device));
            false
        }
        WorkerCommand::SetSystemAudio(enabled, response) => {
            let _ = response.send(runtime.set_system_audio(enabled));
            false
        }
        WorkerCommand::SetCamera(enabled, response) => {
            let _ = response.send(runtime.set_camera(enabled, *paused));
            false
        }
        WorkerCommand::Stop(response) => {
            let result = runtime.finish();
            set_idle(shared, generation);
            let _ = response.send(result);
            true
        }
    }
}

fn set_running(shared: &Arc<Mutex<ControllerState>>, status: RecorderStatus, generation: u64) {
    if let Ok(mut state) = shared.lock() {
        if state.generation != generation
            || matches!(
                state.phase,
                ControllerPhase::Stopping | ControllerPhase::Idle
            )
        {
            return;
        }
        state.phase = ControllerPhase::Running;
        state.status = status;
    }
}

fn update_duration(shared: &Arc<Mutex<ControllerState>>, duration: f64, generation: u64) {
    if let Ok(mut state) = shared.lock() {
        if state.generation != generation || state.phase != ControllerPhase::Running {
            return;
        }
        state.status.duration = duration;
    }
}

fn update_live_duration(
    timeline: &mut VideoTimeline,
    source_time: i64,
    shared: &Arc<Mutex<ControllerState>>,
    generation: u64,
    paused: bool,
) {
    timeline.observe(source_time);
    if !paused {
        update_duration(shared, timeline.duration(), generation);
    }
}

fn set_idle(shared: &Arc<Mutex<ControllerState>>, generation: u64) {
    if let Ok(mut state) = shared.lock() {
        if state.generation != generation {
            return;
        }
        state.phase = ControllerPhase::Idle;
        state.status = RecorderStatus::idle();
        state.command_sender = None;
    }
}

pub(super) enum FrameMessage {
    Frame(Direct3D11CaptureFrame),
    Closed(bool),
    Error(RecorderError),
}

struct LatestFrameState<T> {
    latest: Option<T>,
    sender_closed: bool,
    receiver_closed: bool,
}

struct LatestFrameSlot<T> {
    state: Mutex<LatestFrameState<T>>,
    ready: Condvar,
}

struct LatestFrameSender<T> {
    slot: Arc<LatestFrameSlot<T>>,
}

pub(super) struct LatestFrameReceiver<T> {
    slot: Arc<LatestFrameSlot<T>>,
}

fn latest_frame_channel<T>() -> (LatestFrameSender<T>, LatestFrameReceiver<T>) {
    let slot = Arc::new(LatestFrameSlot {
        state: Mutex::new(LatestFrameState {
            latest: None,
            sender_closed: false,
            receiver_closed: false,
        }),
        ready: Condvar::new(),
    });
    (
        LatestFrameSender { slot: slot.clone() },
        LatestFrameReceiver { slot },
    )
}

impl<T> LatestFrameSender<T> {
    fn send(&self, value: T) -> bool {
        let (accepted, stale) = {
            let mut state = match self.slot.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            if state.receiver_closed {
                (false, Some(value))
            } else {
                let stale = state.latest.replace(value);
                (true, stale)
            }
        };
        if accepted {
            self.slot.ready.notify_one();
        }
        drop(stale);
        accepted
    }
}

impl<T> Drop for LatestFrameSender<T> {
    fn drop(&mut self) {
        {
            let mut state = match self.slot.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            state.sender_closed = true;
        }
        self.slot.ready.notify_all();
    }
}

impl<T> LatestFrameReceiver<T> {
    pub(super) fn recv_timeout(&self, timeout: Duration) -> Result<T, RecvTimeoutError> {
        let mut state = self
            .slot
            .state
            .lock()
            .map_err(|_| RecvTimeoutError::Disconnected)?;
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(value) = state.latest.take() {
                return Ok(value);
            }
            if state.sender_closed {
                return Err(RecvTimeoutError::Disconnected);
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(RecvTimeoutError::Timeout);
            };
            if remaining.is_zero() {
                return Err(RecvTimeoutError::Timeout);
            }
            let (next_state, wait_result) = self
                .slot
                .ready
                .wait_timeout(state, remaining)
                .map_err(|_| RecvTimeoutError::Disconnected)?;
            state = next_state;
            if let Some(value) = state.latest.take() {
                return Ok(value);
            }
            if state.sender_closed {
                return Err(RecvTimeoutError::Disconnected);
            }
            if wait_result.timed_out() {
                return Err(RecvTimeoutError::Timeout);
            }
        }
    }
}

impl<T> Drop for LatestFrameReceiver<T> {
    fn drop(&mut self) {
        let stale = {
            let mut state = match self.slot.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            state.receiver_closed = true;
            state.latest.take()
        };
        drop(stale);
    }
}

struct RecordingRuntime {
    capture: Option<WindowsCapture>,
    encoder: Option<MediaFoundationEncoder>,
    input: Option<InputTracker>,
    audio: Option<AudioCaptureSet>,
    camera: Option<RecordingCamera>,
    camera_config: CameraRecordingConfig,
    camera_clock: Option<CameraSyncClock>,
    frames: LatestFrameReceiver<Direct3D11CaptureFrame>,
    capture_controls: Receiver<FrameMessage>,
    timeline: VideoTimeline,
    follows_target: bool,
    output_path: PathBuf,
    container: String,
}

impl RecordingRuntime {
    fn prepare(config: &RecordingConfig) -> Result<Self, RecorderError> {
        let project_dir = recording_project_dir(&config.output_path)?.to_path_buf();
        let target = CaptureTarget::resolve(config)?;
        let frame_rate = effective_frame_rate(config.frame_rate, target.monitor.refresh_rate);
        let tracker_source = target.tracker_source();
        let target_monitor = HMONITOR(target.monitor.handle as *mut c_void);
        let (device, context, winrt_device) = create_d3d_device(Some(target_monitor))?;
        let (capture, frames, capture_controls, layout) = WindowsCapture::prepare(
            winrt_device,
            target,
            config.output_width,
            config.output_height,
            config.capture_cursor,
            frame_rate,
        )?;
        let follows_target = layout.follows_target;
        let mux_audio_stream = config.mux_audio && (config.include_audio || config.mic_enabled);
        let encoder_config = VideoEncoderConfig {
            width: layout.width,
            height: layout.height,
            frame_rate,
            codec: config.codec.clone(),
            rate_control: config.rate_control.clone(),
            bitrate_kbps: config.bitrate_kbps,
            quality_level: config.quality_level,
            quality_preset: config.quality_preset.clone(),
            mux_audio: mux_audio_stream,
        };
        let encoder = match MediaFoundationEncoder::new(
            &config.output_path,
            &encoder_config,
            device,
            context,
            layout.crop,
            layout.transfer,
            layout.follows_target,
            layout.scaled_crop,
        ) {
            Ok(encoder) => encoder,
            Err(error) => {
                capture.close();
                return Err(error);
            }
        };

        let input = if config.track_cursor || config.keyboard_enabled {
            match InputTracker::start(
                TrackerBounds::new(tracker_source, layout.tracker_bounds),
                config.track_cursor,
                config.keyboard_enabled,
            ) {
                Ok(input) => Some(input),
                Err(error) => {
                    capture.close();
                    encoder.abort();
                    return Err(error);
                }
            }
        } else {
            None
        };
        let audio = match AudioCaptureSet::start(config) {
            Ok(audio) => audio,
            Err(error) => {
                capture.close();
                encoder.abort();
                if let Some(input) = input {
                    input.abort();
                }
                return Err(error);
            }
        };
        let camera_config = CameraRecordingConfig {
            project_dir,
            device_id: config.camera_device_id.clone(),
            device_name: config.camera_device_name.clone(),
            frame_rate,
            enabled: config.camera_enabled,
        };
        let camera = if config.camera_enabled {
            let mut camera = RecordingCamera::new();
            if let Err(error) = camera.start(camera_config.clone()) {
                capture.close();
                encoder.abort();
                if let Some(input) = input {
                    input.abort();
                }
                audio.abort();
                return Err(error);
            }
            Some(camera)
        } else {
            None
        };

        Ok(Self {
            capture: Some(capture),
            encoder: Some(encoder),
            input,
            audio: Some(audio),
            camera,
            camera_config,
            camera_clock: None,
            frames,
            capture_controls,
            timeline: VideoTimeline::new(frame_rate),
            follows_target,
            output_path: config.output_path.clone(),
            container: config.container.clone(),
        })
    }

    fn start(&self) -> Result<(), RecorderError> {
        self.capture
            .as_ref()
            .ok_or_else(|| RecorderError::capture("Capture session is unavailable"))?
            .start()
    }

    fn write_frame(
        &mut self,
        frame: &Direct3D11CaptureFrame,
        source_time: i64,
    ) -> Result<Option<f64>, RecorderError> {
        let content = frame.ContentSize().map_err(|error| {
            RecorderError::capture(format!("Failed to read captured frame size: {error}"))
        })?;
        if self.refresh_window_capture(content)? {
            self.timeline.observe(source_time);
            return Ok(None);
        }
        let Some(timestamp) = self.timeline.timestamp_for(source_time) else {
            return Ok(None);
        };

        let encoder = self
            .encoder
            .as_mut()
            .ok_or_else(|| RecorderError::capture("Video encoder is unavailable"))?;
        encoder.write(frame, content, timestamp, self.timeline.frame_duration())?;
        self.timeline.commit(timestamp);
        Ok(Some(self.timeline.duration()))
    }

    fn refresh_window_capture(&mut self, content: SizeInt32) -> Result<bool, RecorderError> {
        if !self.follows_target {
            return Ok(false);
        }
        let Some(capture) = self.capture.as_mut() else {
            return Ok(false);
        };
        let refresh = capture.refresh_window_pool(content)?;
        if !refresh.recreated {
            return Ok(false);
        }

        if let Some(encoder) = self.encoder.as_mut() {
            if refresh.transfer_changed {
                encoder.set_fit_transfer(refresh.transfer)?;
            }
            encoder.forget_source_views();
        }
        Ok(true)
    }

    fn set_microphone(&mut self, device: Option<AudioDevice>) -> Result<(), RecorderError> {
        self.audio_mut()?.set_microphone(device)
    }

    fn set_system_audio(&mut self, enabled: bool) -> Result<(), RecorderError> {
        self.audio_mut()?.set_system_audio(enabled)
    }

    fn set_camera(&mut self, enabled: bool, paused: bool) -> Result<(), RecorderError> {
        if let Some(camera) = self.camera.as_ref() {
            return camera.set_enabled(enabled);
        }
        if !enabled {
            return Ok(());
        }

        let mut clock = self.camera_clock.ok_or_else(|| {
            RecorderError::invalid_state("Camera cannot start before the first screen frame")
        })?;
        let mut camera = RecordingCamera::new();
        camera.start(self.camera_config.clone())?;
        self.timeline.observe(unsafe { MFGetSystemTime() });
        clock.prior_pause = self.timeline.pause_duration();
        camera.sync_with_screen_start(clock)?;
        if paused {
            camera.pause()?;
        }
        camera.set_enabled(true)?;
        self.camera = Some(camera);
        Ok(())
    }

    fn audio_mut(&mut self) -> Result<&mut AudioCaptureSet, RecorderError> {
        self.audio
            .as_mut()
            .ok_or_else(|| RecorderError::capture("Audio capture is unavailable"))
    }

    fn try_error(&self) -> Option<RecorderError> {
        if let Some(error) = self.input.as_ref().and_then(InputTracker::try_error) {
            return Some(error);
        }
        if let Some(error) = self.audio.as_ref().and_then(AudioCaptureSet::try_error) {
            return Some(error);
        }
        self.camera.as_ref().and_then(RecordingCamera::try_error)
    }

    fn sync_with_first_frame(&mut self, source_time: i64) -> Result<(), RecorderError> {
        let before = Instant::now();
        let wall_time = SystemTime::now();
        let after = Instant::now();
        let clock = CameraSyncClock {
            monotonic_time: before + after.duration_since(before) / 2,
            wall_time,
            prior_pause: 0,
        };
        self.camera_clock = Some(clock);
        if let Some(camera) = self.camera.as_ref() {
            camera.sync_with_screen_start(clock)?;
        }
        if let Some(input) = self.input.as_ref() {
            input.sync_with_first_frame();
        }
        if let Some(audio) = self.audio.as_ref() {
            audio.sync_with_first_frame(source_time);
        }
        Ok(())
    }

    fn drain_live_muxed_audio(&self) -> Result<(), RecorderError> {
        let Some(audio) = self.audio.as_ref() else {
            return Ok(());
        };
        let Some(encoder) = self.encoder.as_ref() else {
            return Ok(());
        };
        if !encoder.has_audio_stream() {
            return Ok(());
        }
        let chunks = audio.drain_muxed_chunks(self.timeline.end_timestamp(), false);
        for chunk in chunks {
            encoder.write_audio(
                &chunk.pcm16,
                chunk.frames,
                chunk.timestamp_hns,
                chunk.duration_hns,
            )?;
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<RecordingResult, RecorderError> {
        self.timeline.observe(unsafe { MFGetSystemTime() });
        if let Some(capture) = self.capture.take() {
            capture.close();
        }
        let end_timestamp = self.timeline.end_timestamp();
        let duration = self.timeline.duration();
        let camera = self
            .camera
            .take()
            .map(|mut camera| std::thread::spawn(move || camera.stop()));
        let audio_result = self
            .audio
            .take()
            .ok_or_else(|| RecorderError::stop("Audio capture lifecycle is unavailable"))
            .and_then(|audio| audio.finish(duration, end_timestamp));
        let camera_result = camera
            .map(|thread| {
                thread
                    .join()
                    .map_err(|_| RecorderError::stop("Camera finalizer terminated unexpectedly"))?
            })
            .unwrap_or(Ok(None));
        let input_result = match self.input.take() {
            Some(input) => input.finish(&self.output_path, duration).map(Some),
            None => Ok(None),
        };
        let mut staged_assets = Vec::new();
        let mut failure = None;

        let (cursor_path, keys_path) = match input_result {
            Ok(Some(input)) => {
                let cursor_path = input.cursor.as_ref().map(|asset| asset.output_path.clone());
                let keys_path = input.keys.as_ref().map(|asset| asset.output_path.clone());
                staged_assets.extend(input.cursor);
                staged_assets.extend(input.keys);
                (cursor_path, keys_path)
            }
            Ok(None) => (None, None),
            Err(error) => {
                failure = Some(error);
                (None, None)
            }
        };
        let (system_audio_path, mic_audio_path, final_muxed_chunks) = match audio_result {
            Ok(audio) => {
                let system_audio_path = audio
                    .system_audio
                    .as_ref()
                    .map(|asset| asset.output_path.clone());
                let mic_audio_path = audio
                    .microphone_audio
                    .as_ref()
                    .map(|asset| asset.output_path.clone());
                staged_assets.extend(audio.system_audio);
                staged_assets.extend(audio.microphone_audio);
                (system_audio_path, mic_audio_path, audio.final_muxed_chunks)
            }
            Err(error) => {
                failure.get_or_insert(error);
                (None, None, Vec::new())
            }
        };
        let camera_path = match camera_result {
            Ok(Some(camera)) => {
                let camera_path = Some(camera.video_path);
                staged_assets.extend(camera.staged_assets);
                camera_path
            }
            Ok(None) => None,
            Err(error) => {
                failure.get_or_insert(error);
                None
            }
        };

        let active_codec = match self
            .encoder
            .take()
            .ok_or_else(|| RecorderError::stop("Video encoder is unavailable"))
        {
            Ok(encoder) => {
                let codec = encoder.active_codec().as_str().to_string();
                if failure.is_none() && encoder.has_audio_stream() {
                    for chunk in final_muxed_chunks {
                        if let Err(error) = encoder.write_audio(
                            &chunk.pcm16,
                            chunk.frames,
                            chunk.timestamp_hns,
                            chunk.duration_hns,
                        ) {
                            failure = Some(error);
                            break;
                        }
                    }
                }
                if failure.is_some() {
                    encoder.abort();
                } else {
                    match encoder.finish(end_timestamp) {
                        Ok(video) => staged_assets.push(video),
                        Err(error) => {
                            failure = Some(error);
                        }
                    }
                }
                codec
            }
            Err(error) => {
                failure.get_or_insert(error);
                String::new()
            }
        };
        if let Some(error) = failure {
            cleanup_staged_assets(&staged_assets);
            return Err(error);
        }
        publish_staged_assets(&staged_assets)?;
        let file_size_bytes = std::fs::metadata(&self.output_path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        Ok(RecordingResult {
            output_path: self.output_path.clone(),
            cursor_path,
            keys_path,
            camera_path,
            system_audio_path,
            mic_audio_path,
            duration,
            codec: active_codec,
            container: self.container.clone(),
            file_size_bytes,
        })
    }

    fn abort(&mut self) {
        if let Some(capture) = self.capture.take() {
            capture.close();
        }
        if let Some(input) = self.input.take() {
            input.abort();
        }
        if let Some(audio) = self.audio.take() {
            audio.abort();
        }
        if let Some(mut camera) = self.camera.take() {
            camera.abort();
        }
        if let Some(encoder) = self.encoder.take() {
            encoder.abort();
        }
    }
}

struct PublishedAsset {
    output_path: PathBuf,
    backup_path: Option<PathBuf>,
}

fn publish_staged_assets(assets: &[StagedAsset]) -> Result<(), RecorderError> {
    let mut backup_paths = Vec::with_capacity(assets.len());
    for asset in assets {
        if !asset.temporary_path.is_file() {
            cleanup_staged_assets(assets);
            return Err(RecorderError::stop(format!(
                "Staged recording asset is missing: {}",
                asset.temporary_path.display()
            )));
        }
        if asset.output_path.exists() {
            let backup = match transaction_backup_path(&asset.output_path) {
                Ok(backup) => backup,
                Err(error) => {
                    cleanup_staged_assets(assets);
                    return Err(error);
                }
            };
            if backup.exists() {
                cleanup_staged_assets(assets);
                return Err(RecorderError::stop(format!(
                    "Recording asset backup already exists: {}",
                    backup.display()
                )));
            }
            backup_paths.push(Some(backup));
        } else {
            backup_paths.push(None);
        }
    }

    let mut published = Vec::new();
    for (asset, backup_path) in assets.iter().zip(backup_paths) {
        if let Some(backup) = &backup_path
            && let Err(error) = std::fs::rename(&asset.output_path, backup)
        {
            rollback_published_assets(&published);
            cleanup_staged_assets(assets);
            return Err(RecorderError::stop(format!(
                "Failed to stage existing recording asset: {error}"
            )));
        }

        if let Err(error) = std::fs::rename(&asset.temporary_path, &asset.output_path) {
            if let Some(backup) = &backup_path {
                let _ = std::fs::rename(backup, &asset.output_path);
            }
            rollback_published_assets(&published);
            cleanup_staged_assets(assets);
            return Err(RecorderError::stop(format!(
                "Failed to publish recording project: {error}"
            )));
        }
        published.push(PublishedAsset {
            output_path: asset.output_path.clone(),
            backup_path,
        });
    }

    for asset in published {
        if let Some(backup) = asset.backup_path {
            let _ = std::fs::remove_file(backup);
        }
    }
    Ok(())
}

fn rollback_published_assets(published: &[PublishedAsset]) {
    for index in rollback_order(published.len()) {
        let asset = &published[index];
        let _ = std::fs::remove_file(&asset.output_path);
        if let Some(backup) = &asset.backup_path {
            let _ = std::fs::rename(backup, &asset.output_path);
        }
    }
}

fn rollback_order(count: usize) -> impl Iterator<Item = usize> {
    (0..count).rev()
}

fn cleanup_staged_assets(assets: &[StagedAsset]) {
    for asset in assets {
        let _ = std::fs::remove_file(&asset.temporary_path);
    }
}

fn transaction_backup_path(output_path: &Path) -> Result<PathBuf, RecorderError> {
    let name = output_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| RecorderError::stop("Recording asset has an invalid file name"))?;
    Ok(output_path.with_file_name(format!(".{name}.poratake-backup")))
}

pub(super) struct VideoTimeline {
    frame_rate: i64,
    frame_duration: i64,
    step_rem: i64,
    jitter_tolerance: i64,
    first_source: Option<i64>,
    last_source: i64,
    pause_start: Option<i64>,
    total_pause: i64,
    last_written: Option<i64>,
    next_due_hns: i64,
    next_due_rem: i64,
}

impl VideoTimeline {
    pub(super) fn new(frame_rate: u32) -> Self {
        let frame_rate = i64::from(frame_rate.max(1));
        let frame_duration = (HNS_PER_SECOND_I64 / frame_rate).max(1);
        let step_rem = if HNS_PER_SECOND_I64 >= frame_rate {
            HNS_PER_SECOND_I64 % frame_rate
        } else {
            0
        };
        Self {
            frame_rate,
            frame_duration,
            step_rem,
            jitter_tolerance: frame_duration / 8,
            first_source: None,
            last_source: 0,
            pause_start: None,
            total_pause: 0,
            last_written: None,
            next_due_hns: 0,
            next_due_rem: 0,
        }
    }

    pub(super) fn observe(&mut self, source_time: i64) {
        self.last_source = self.last_source.max(source_time);
    }

    fn pause(&mut self) {
        self.pause_start = Some(self.last_source);
    }

    pub(super) fn timestamp_for(&mut self, source_time: i64) -> Option<i64> {
        self.resume(source_time);
        let first = *self.first_source.get_or_insert(source_time);

        let timestamp = source_time
            .saturating_sub(first)
            .saturating_sub(self.total_pause)
            .max(0);
        let Some(last) = self.last_written else {
            return Some(timestamp);
        };
        let earliest = self.next_due_hns.saturating_sub(self.jitter_tolerance);
        if timestamp <= last || timestamp < earliest {
            return None;
        }
        Some(timestamp)
    }

    pub(super) fn commit(&mut self, timestamp: i64) {
        let is_first = self.last_written.is_none();
        self.last_written = Some(timestamp);
        if is_first {
            self.next_due_hns = timestamp.saturating_add(self.frame_duration);
            self.next_due_rem = self.step_rem;
            return;
        }

        let total_rem = self.next_due_rem + self.step_rem;
        self.next_due_hns = self
            .next_due_hns
            .saturating_add(self.frame_duration)
            .saturating_add(total_rem / self.frame_rate);
        self.next_due_rem = total_rem % self.frame_rate;
        if self.next_due_hns <= timestamp {
            self.next_due_hns = timestamp.saturating_add(self.frame_duration);
            self.next_due_rem = self.step_rem;
        }
    }

    pub(super) fn frame_duration(&self) -> i64 {
        self.frame_duration
    }

    fn source_time(&self) -> i64 {
        self.last_source
    }

    fn resume(&mut self, source_time: i64) {
        self.observe(source_time);
        if let Some(pause_start) = self.pause_start.take() {
            self.total_pause = self
                .total_pause
                .saturating_add(source_time.saturating_sub(pause_start));
        }
    }

    fn pause_duration(&self) -> i64 {
        self.total_pause.saturating_add(
            self.pause_start
                .map_or(0, |start| self.last_source.saturating_sub(start)),
        )
    }

    fn duration(&self) -> f64 {
        self.end_timestamp() as f64 / HNS_PER_SECOND
    }

    pub(super) fn end_timestamp(&self) -> i64 {
        let elapsed = self
            .first_source
            .map(|first| {
                self.pause_start
                    .unwrap_or(self.last_source)
                    .saturating_sub(first)
                    .saturating_sub(self.total_pause)
            })
            .unwrap_or(0);
        self.last_written
            .map(|timestamp| timestamp.saturating_add(self.frame_duration))
            .unwrap_or(0)
            .max(elapsed)
    }
}

pub(super) fn frame_time(frame: &Direct3D11CaptureFrame) -> Result<i64, RecorderError> {
    system_relative_time(frame.SystemRelativeTime())
}

fn system_relative_time(
    result: windows::core::Result<windows::Foundation::TimeSpan>,
) -> Result<i64, RecorderError> {
    result.map(|time| time.Duration).map_err(|error| {
        RecorderError::capture(format!("Failed to read captured frame timestamp: {error}"))
    })
}

#[derive(Clone)]
pub(super) struct MonitorTarget {
    pub(super) handle: isize,
    pub(super) rect: RECT,
    device: String,
    pub(super) device_number: i32,
    pub(super) primary: bool,
    pub(super) refresh_rate: u32,
}

#[derive(Clone)]
pub(super) struct CaptureTarget {
    pub(super) monitor: MonitorTarget,
    pub(super) requested_area: Option<CaptureRect>,
    pub(super) window: Option<isize>,
}

impl CaptureTarget {
    fn resolve(config: &RecordingConfig) -> Result<Self, RecorderError> {
        let monitors = enumerate_monitors()?;
        if monitors.is_empty() {
            return Err(RecorderError::configuration("No display was found"));
        }

        if let Some(handle) = config.window_id {
            return Self::for_window(handle, &monitors);
        }

        if let Some(area) = config.capture_rect {
            let Some(monitor) = monitors
                .iter()
                .find(|monitor| monitor_contains(monitor.rect, area))
                .cloned()
            else {
                return Err(RecorderError::configuration(
                    "The recording area must be contained by one display",
                ));
            };
            return Ok(Self {
                monitor,
                requested_area: Some(area),
                window: None,
            });
        }

        if let Some(display_id) = config.display_id {
            let Some(monitor) = monitors
                .iter()
                .find(|monitor| monitor.device_number == display_id)
                .cloned()
            else {
                return Err(RecorderError::configuration(format!(
                    "Display {display_id} was not found"
                )));
            };
            return Ok(Self {
                monitor,
                requested_area: None,
                window: None,
            });
        }

        let monitor = monitors
            .iter()
            .find(|monitor| monitor.primary)
            .cloned()
            .unwrap_or_else(|| monitors[0].clone());
        Ok(Self {
            monitor,
            requested_area: None,
            window: None,
        })
    }

    pub(super) fn for_window(
        handle: isize,
        monitors: &[MonitorTarget],
    ) -> Result<Self, RecorderError> {
        let window = HWND(handle as *mut c_void);
        if !unsafe { IsWindow(Some(window)) }.as_bool() {
            return Err(RecorderError::configuration(
                "The window to record is no longer open",
            ));
        }

        let display = unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) };
        let monitor = monitors
            .iter()
            .find(|monitor| monitor.handle == display.0 as isize)
            .or_else(|| monitors.iter().find(|monitor| monitor.primary))
            .cloned()
            .unwrap_or_else(|| monitors[0].clone());

        Ok(Self {
            monitor,
            requested_area: None,
            window: Some(handle),
        })
    }

    fn tracker_source(&self) -> TrackerSource {
        match self.window {
            Some(handle) => TrackerSource::Window(handle),
            None => TrackerSource::Screen,
        }
    }

    fn layout(
        &self,
        content: SizeInt32,
        output_width: Option<u32>,
        output_height: Option<u32>,
    ) -> Result<CaptureLayout, RecorderError> {
        if content.Width < 2 || content.Height < 2 {
            return Err(RecorderError::capture(
                "Captured display has invalid dimensions",
            ));
        }

        let transfer = transfer_for_blocking(&self.monitor.device);

        if self.window.is_some() {
            let source_width = (content.Width & !1) as u32;
            let source_height = (content.Height & !1) as u32;
            let (width, height) =
                resolve_scaled_dimensions(source_width, source_height, output_width, output_height);
            return Ok(CaptureLayout {
                width,
                height,
                crop: D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: source_width,
                    bottom: source_height,
                    back: 1,
                },
                tracker_bounds: CaptureRect {
                    x: 0,
                    y: 0,
                    width: width as i32,
                    height: height as i32,
                },
                transfer,
                follows_target: true,
                scaled_crop: false,
            });
        }

        let monitor_width = self.monitor.rect.right - self.monitor.rect.left;
        let monitor_height = self.monitor.rect.bottom - self.monitor.rect.top;
        if monitor_width <= 0 || monitor_height <= 0 {
            return Err(RecorderError::configuration(
                "Selected display has invalid bounds",
            ));
        }

        let (left, top, requested_width, requested_height, tracker_bounds) = if let Some(area) =
            self.requested_area
        {
            let scale_x = content.Width as f64 / monitor_width as f64;
            let scale_y = content.Height as f64 / monitor_height as f64;
            let left = ((area.x - self.monitor.rect.left) as f64 * scale_x).round() as i32;
            let top = ((area.y - self.monitor.rect.top) as f64 * scale_y).round() as i32;
            let right = ((area.right().unwrap_or(area.x) - self.monitor.rect.left) as f64 * scale_x)
                .round() as i32;
            let bottom = ((area.bottom().unwrap_or(area.y) - self.monitor.rect.top) as f64
                * scale_y)
                .round() as i32;
            (left, top, right - left, bottom - top, area)
        } else {
            (
                0,
                0,
                content.Width,
                content.Height,
                CaptureRect {
                    x: self.monitor.rect.left,
                    y: self.monitor.rect.top,
                    width: monitor_width,
                    height: monitor_height,
                },
            )
        };

        let width = requested_width & !1;
        let height = requested_height & !1;
        if left < 0
            || top < 0
            || width < 2
            || height < 2
            || left + width > content.Width
            || top + height > content.Height
        {
            return Err(RecorderError::configuration(
                "The recording area is outside the captured display surface",
            ));
        }

        let source_width = width as u32;
        let source_height = height as u32;
        let (out_width, out_height) =
            resolve_scaled_dimensions(source_width, source_height, output_width, output_height);
        let scaled_crop = out_width != source_width || out_height != source_height;

        Ok(CaptureLayout {
            width: out_width,
            height: out_height,
            crop: D3D11_BOX {
                left: left as u32,
                top: top as u32,
                front: 0,
                right: (left + width) as u32,
                bottom: (top + height) as u32,
                back: 1,
            },
            tracker_bounds,
            transfer,
            follows_target: false,
            scaled_crop,
        })
    }
}

pub(super) struct CaptureLayout {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) crop: D3D11_BOX,
    tracker_bounds: CaptureRect,
    pub(super) transfer: Option<Arc<DisplayTransfer>>,
    pub(super) follows_target: bool,
    pub(super) scaled_crop: bool,
}

fn monitor_contains(rect: RECT, area: CaptureRect) -> bool {
    area.x >= rect.left
        && area.y >= rect.top
        && area.right().is_some_and(|right| right <= rect.right)
        && area.bottom().is_some_and(|bottom| bottom <= rect.bottom)
}

pub(super) fn enumerate_monitors() -> Result<Vec<MonitorTarget>, RecorderError> {
    let mut monitors = Vec::new();
    unsafe extern "system" fn callback(
        monitor: HMONITOR,
        _dc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let monitors = unsafe { &mut *(data.0 as *mut Vec<MonitorTarget>) };
        let mut info = MONITORINFOEXW {
            monitorInfo: MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };

        if unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
            let name = String::from_utf16_lossy(&info.szDevice)
                .trim_end_matches('\0')
                .to_string();
            let device_number = name
                .chars()
                .filter(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .unwrap_or_default();
            monitors.push(MonitorTarget {
                handle: monitor.0 as isize,
                rect: info.monitorInfo.rcMonitor,
                device: name,
                device_number,
                primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
                refresh_rate: display_refresh_rate(&info.szDevice),
            });
        }
        BOOL(1)
    }

    let enumerated = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(callback),
            LPARAM(&mut monitors as *mut _ as isize),
        )
    };
    if !enumerated.as_bool() {
        return Err(RecorderError::configuration("Failed to list displays"));
    }
    Ok(monitors)
}

fn display_refresh_rate(device: &[u16]) -> u32 {
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let available =
        unsafe { EnumDisplaySettingsW(PCWSTR(device.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) };
    if available.as_bool() && mode.dmDisplayFrequency > 1 {
        mode.dmDisplayFrequency
    } else {
        60
    }
}

pub(super) fn effective_frame_rate(requested: u32, refresh_rate: u32) -> u32 {
    requested.min(refresh_rate.max(1))
}

fn capture_update_interval(frame_rate: u32, refresh_rate: u32) -> TimeSpan {
    let frame_rate = frame_rate.max(1);
    let frame_duration = HNS_PER_SECOND_I64 / i64::from(frame_rate);
    let skips_whole_refreshes =
        refresh_rate > frame_rate && refresh_rate.is_multiple_of(frame_rate);
    let duration = if skips_whole_refreshes {
        frame_duration - frame_duration / 16
    } else {
        frame_duration / UNPACED_UPDATES_PER_FRAME
    };
    TimeSpan { Duration: duration }
}

pub(super) struct WindowsCapture {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    item: GraphicsCaptureItem,
    device: IDirect3DDevice,
    format: DirectXPixelFormat,
    pool_size: SizeInt32,
    target_window: Option<isize>,
    monitor_handle: isize,
    frame_rate: u32,
    transfer: Option<Arc<DisplayTransfer>>,
    frame_token: i64,
    closed_token: i64,
}

impl WindowsCapture {
    pub(super) fn prepare(
        device: IDirect3DDevice,
        target: CaptureTarget,
        output_width: Option<u32>,
        output_height: Option<u32>,
        capture_cursor: bool,
        frame_rate: u32,
    ) -> Result<
        (
            Self,
            LatestFrameReceiver<Direct3D11CaptureFrame>,
            Receiver<FrameMessage>,
            CaptureLayout,
        ),
        RecorderError,
    > {
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err(RecorderError::configuration(
                "Windows Graphics Capture is not supported on this system",
            ));
        }

        let interop =
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|error| {
                RecorderError::capture(format!("Failed to open capture factory: {error}"))
            })?;
        let item: GraphicsCaptureItem = match target.window {
            Some(handle) => unsafe { interop.CreateForWindow(HWND(handle as *mut c_void)) }
                .map_err(|error| {
                    RecorderError::capture(format!("Failed to open window capture: {error}"))
                })?,
            None => {
                let monitor = HMONITOR(target.monitor.handle as *mut c_void);
                unsafe { interop.CreateForMonitor(monitor) }.map_err(|error| {
                    RecorderError::capture(format!("Failed to open display capture: {error}"))
                })?
            }
        };
        let content_size = item.Size().map_err(|error| {
            RecorderError::capture(format!("Failed to read capture size: {error}"))
        })?;
        let layout = target.layout(content_size, output_width, output_height)?;
        let target_window = target.window;
        let monitor_handle = target.monitor.handle;
        let transfer = layout.transfer.clone();
        let format = capture_pixel_format(transfer.as_deref());
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, format, 4, content_size)
            .map_err(|error| {
                RecorderError::capture(format!("Failed to create capture frame pool: {error}"))
            })?;
        let session = pool.CreateCaptureSession(&item).map_err(|error| {
            RecorderError::capture(format!("Failed to create capture session: {error}"))
        })?;
        session
            .SetIsCursorCaptureEnabled(capture_cursor)
            .map_err(|error| {
                let action = if capture_cursor { "enable" } else { "disable" };
                RecorderError::configuration(format!(
                    "This Windows version cannot {action} the captured cursor: {error}"
                ))
            })?;
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetMinUpdateInterval(capture_update_interval(
            frame_rate,
            target.monitor.refresh_rate,
        ));

        let (frame_sender, frame_receiver) = latest_frame_channel();
        let (control_sender, control_receiver) = std::sync::mpsc::channel();
        let error_sender = control_sender.clone();
        let frame_handler =
            TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |source, _| {
                let Some(source) = source.as_ref() else {
                    return Ok(());
                };
                match source.TryGetNextFrame() {
                    Ok(frame) => {
                        let _ = frame_sender.send(frame);
                    }
                    Err(error) => {
                        let _ = error_sender.send(FrameMessage::Error(RecorderError::capture(
                            format!("Failed to receive captured frame: {error}"),
                        )));
                    }
                }
                Ok(())
            });
        let frame_token = pool.FrameArrived(&frame_handler).map_err(|error| {
            RecorderError::capture(format!("Failed to subscribe to frames: {error}"))
        })?;

        let records_window = target.window.is_some();
        let closed_handler =
            TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
                let _ = control_sender.send(FrameMessage::Closed(records_window));
                Ok(())
            });
        let closed_token = item.Closed(&closed_handler).map_err(|error| {
            RecorderError::capture(format!("Failed to monitor the capture target: {error}"))
        })?;

        Ok((
            Self {
                pool,
                session,
                item,
                device,
                format,
                pool_size: content_size,
                target_window,
                monitor_handle,
                frame_rate,
                transfer,
                frame_token,
                closed_token,
            },
            frame_receiver,
            control_receiver,
            layout,
        ))
    }

    pub(super) fn start(&self) -> Result<(), RecorderError> {
        self.session.StartCapture().map_err(|error| {
            RecorderError::capture(format!("Failed to start display capture: {error}"))
        })
    }

    pub(super) fn refresh_window_pool(
        &mut self,
        content: SizeInt32,
    ) -> Result<WindowPoolRefresh, RecorderError> {
        let Some(handle) = self.target_window else {
            return Ok(WindowPoolRefresh::unchanged(self.transfer.clone()));
        };
        if content.Width < 1 || content.Height < 1 {
            return Ok(WindowPoolRefresh::unchanged(self.transfer.clone()));
        }

        let monitor =
            unsafe { MonitorFromWindow(HWND(handle as *mut c_void), MONITOR_DEFAULTTONEAREST) };
        let next_monitor = monitor.0 as isize;
        let monitor_changed = next_monitor != self.monitor_handle;
        let next_transfer = if monitor_changed {
            let monitors = enumerate_monitors()?;
            let target = monitors
                .iter()
                .find(|candidate| candidate.handle == next_monitor)
                .ok_or_else(|| {
                    RecorderError::capture("Failed to resolve the window's current display")
                })?;
            let _ = self.session.SetMinUpdateInterval(capture_update_interval(
                self.frame_rate,
                target.refresh_rate,
            ));
            transfer_for_blocking(&target.device)
        } else {
            self.transfer.clone()
        };
        let next_format = capture_pixel_format(next_transfer.as_deref());
        if !pool_needs_recreation(
            self.monitor_handle,
            self.pool_size,
            self.format,
            next_monitor,
            content,
            next_format,
        ) {
            return Ok(WindowPoolRefresh::unchanged(self.transfer.clone()));
        }

        self.pool
            .Recreate(&self.device, next_format, 4, content)
            .map_err(|error| {
                RecorderError::capture(format!("Failed to refresh the capture frame pool: {error}"))
            })?;
        let transfer_changed = next_transfer != self.transfer;
        self.monitor_handle = next_monitor;
        self.format = next_format;
        self.pool_size = content;
        self.transfer = next_transfer.clone();
        Ok(WindowPoolRefresh {
            recreated: true,
            transfer: next_transfer,
            transfer_changed,
        })
    }

    pub(super) fn close(self) {
        let _ = self.pool.RemoveFrameArrived(self.frame_token);
        let _ = self.item.RemoveClosed(self.closed_token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

pub(super) struct WindowPoolRefresh {
    pub(super) recreated: bool,
    pub(super) transfer: Option<Arc<DisplayTransfer>>,
    pub(super) transfer_changed: bool,
}

impl WindowPoolRefresh {
    fn unchanged(transfer: Option<Arc<DisplayTransfer>>) -> Self {
        Self {
            recreated: false,
            transfer,
            transfer_changed: false,
        }
    }
}

fn pool_needs_recreation(
    current_monitor: isize,
    current_size: SizeInt32,
    current_format: DirectXPixelFormat,
    next_monitor: isize,
    next_size: SizeInt32,
    next_format: DirectXPixelFormat,
) -> bool {
    current_monitor != next_monitor
        || current_size.Width != next_size.Width
        || current_size.Height != next_size.Height
        || current_format != next_format
}

pub(super) fn create_d3d_device(
    target_monitor: Option<HMONITOR>,
) -> Result<(ID3D11Device, ID3D11DeviceContext, IDirect3DDevice), RecorderError> {
    let matched_adapter = target_monitor.and_then(adapter_for_monitor);
    let (device, context) = create_d3d_device_with_fallback(matched_adapter.as_ref())?;
    let multithread: ID3D11Multithread = device.cast().map_err(|error| {
        RecorderError::capture(format!(
            "Failed to access D3D11 multithread protection: {error}"
        ))
    })?;
    unsafe {
        let _ = multithread.SetMultithreadProtected(true);
    }
    let dxgi_device: IDXGIDevice = device.cast().map_err(|error| {
        RecorderError::capture(format!(
            "Failed to access the DXGI recording device: {error}"
        ))
    })?;
    let inspectable =
        unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }.map_err(|error| {
            RecorderError::capture(format!("Failed to create WinRT graphics device: {error}"))
        })?;
    let winrt_device: IDirect3DDevice = inspectable.cast().map_err(|error| {
        RecorderError::capture(format!("Failed to access WinRT graphics device: {error}"))
    })?;
    Ok((device, context, winrt_device))
}

fn adapter_for_monitor(target_monitor: HMONITOR) -> Option<IDXGIAdapter> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    let mut adapter_index = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(adapter_index) } {
        let mut output_index = 0;
        while let Ok(output) = unsafe { adapter.EnumOutputs(output_index) } {
            if let Ok(desc) = unsafe { output.GetDesc() }
                && desc.Monitor == target_monitor
            {
                return Some(adapter.into());
            }
            output_index += 1;
        }
        adapter_index += 1;
    }
    None
}

fn create_d3d_device_with_fallback(
    adapter: Option<&IDXGIAdapter>,
) -> Result<(ID3D11Device, ID3D11DeviceContext), RecorderError> {
    if let Some(adapter) = adapter
        && let Ok(result) = create_d3d_device_for_adapter(Some(adapter), D3D_DRIVER_TYPE_UNKNOWN)
    {
        return Ok(result);
    }
    if let Ok(result) = create_d3d_device_for_adapter(None, D3D_DRIVER_TYPE_HARDWARE) {
        return Ok(result);
    }
    create_d3d_device_for_adapter(None, D3D_DRIVER_TYPE_WARP)
}

fn create_d3d_device_for_adapter(
    adapter: Option<&IDXGIAdapter>,
    driver: D3D_DRIVER_TYPE,
) -> Result<(ID3D11Device, ID3D11DeviceContext), RecorderError> {
    match create_d3d_device_with_levels(
        adapter,
        driver,
        &[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0],
    ) {
        Ok(device) => Ok(device),
        Err(_) => create_d3d_device_with_levels(adapter, driver, &[D3D_FEATURE_LEVEL_11_0]),
    }
}

fn create_d3d_device_with_levels(
    adapter: Option<&IDXGIAdapter>,
    driver: D3D_DRIVER_TYPE,
    levels: &[D3D_FEATURE_LEVEL],
) -> Result<(ID3D11Device, ID3D11DeviceContext), RecorderError> {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            adapter,
            driver,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|error| {
            RecorderError::capture(format!("Failed to create D3D11 device: {error}"))
        })?;
    }
    let device = device.ok_or_else(|| RecorderError::capture("D3D11 device was not created"))?;
    let context = context.ok_or_else(|| RecorderError::capture("D3D11 context was not created"))?;
    Ok((device, context))
}

pub(super) struct BoundedViewCache<K, V> {
    capacity: usize,
    entries: Vec<(K, V)>,
}

impl<K: Clone + Eq, V: Clone> BoundedViewCache<K, V> {
    pub(super) fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            capacity,
            entries: Vec::with_capacity(capacity),
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(super) fn get_or_insert_with<E>(
        &mut self,
        key: &K,
        build: impl FnOnce() -> Result<V, E>,
    ) -> Result<V, E> {
        if let Some(index) = self.entries.iter().position(|(cached, _)| cached == key) {
            let last = self.entries.len() - 1;
            if index != last {
                let entry = self.entries.remove(index);
                self.entries.push(entry);
            }
            return Ok(self.entries[last].1.clone());
        }

        let value = build()?;
        if self.entries.len() >= self.capacity {
            self.entries.remove(0);
        }
        self.entries.push((key.clone(), value.clone()));
        Ok(value)
    }
}

struct VideoEncoderConfig {
    width: u32,
    height: u32,
    frame_rate: u32,
    codec: String,
    rate_control: Option<String>,
    bitrate_kbps: Option<u32>,
    quality_level: Option<u32>,
    quality_preset: Option<String>,
    mux_audio: bool,
}

struct MediaFoundationEncoder {
    writer: Option<EncoderWriter>,
    pending_sample: Option<IMFSample>,
    stream_index: u32,
    audio_stream_index: Option<u32>,
    active_codec: WindowsVideoCodec,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    tone_map: Option<ToneMapStage>,
    fit: Option<FitStage>,
    follows_target: bool,
    scaled_crop: bool,
    frame_size: (u32, u32),
    target_views: Vec<ID3D11RenderTargetView>,
    source_views: BoundedViewCache<ID3D11Texture2D, ID3D11ShaderResourceView>,
    textures: Vec<ID3D11Texture2D>,
    texture_lengths: Vec<Option<u32>>,
    texture_slots: TextureSlotPool,
    texture_releases: Receiver<usize>,
    release_callbacks: Vec<IMFAsyncCallback>,
    crop: D3D11_BOX,
    temporary_path: PathBuf,
    output_path: PathBuf,
    committed: bool,
}

pub(super) struct TextureSlotPool {
    available: std::collections::VecDeque<usize>,
    in_flight: Vec<bool>,
}

impl TextureSlotPool {
    pub(super) fn new(count: usize) -> Self {
        Self {
            available: (0..count).collect(),
            in_flight: vec![false; count],
        }
    }

    pub(super) fn acquire(&mut self) -> Option<usize> {
        let slot = self.available.pop_front()?;
        self.in_flight[slot] = true;
        Some(slot)
    }

    pub(super) fn release(&mut self, slot: usize) -> bool {
        let Some(in_flight) = self.in_flight.get_mut(slot) else {
            return false;
        };
        if !*in_flight {
            return false;
        }
        *in_flight = false;
        self.available.push_back(slot);
        true
    }
}

#[implement(IMFAsyncCallback)]
pub(super) struct TextureReleaseCallback {
    pub(super) slot: usize,
    pub(super) releases: Sender<usize>,
}

impl IMFAsyncCallback_Impl for TextureReleaseCallback_Impl {
    fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> windows::core::Result<()> {
        Err(windows::core::Error::from_hresult(
            windows::Win32::Foundation::E_NOTIMPL,
        ))
    }

    fn Invoke(&self, _result: windows::core::Ref<'_, IMFAsyncResult>) -> windows::core::Result<()> {
        let _ = self.releases.send(self.slot);
        Ok(())
    }
}

impl MediaFoundationEncoder {
    fn new(
        output_path: &Path,
        config: &VideoEncoderConfig,
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        crop: D3D11_BOX,
        transfer: Option<Arc<DisplayTransfer>>,
        follows_target: bool,
        scaled_crop: bool,
    ) -> Result<Self, RecorderError> {
        retain_media_foundation().map_err(|error| {
            RecorderError::capture(format!("Failed to start Media Foundation: {error}"))
        })?;

        let temporary_path = temporary_video_path(output_path)?;
        if temporary_path.exists()
            && let Err(error) = std::fs::remove_file(&temporary_path)
        {
            return Err(RecorderError::capture(format!(
                "Failed to replace temporary video: {error}"
            )));
        }

        let result = Self::create(
            output_path,
            temporary_path.clone(),
            config,
            device,
            context,
            crop,
            transfer,
            follows_target,
            scaled_crop,
        );
        if result.is_err() {
            let _ = std::fs::remove_file(temporary_path);
        }
        result
    }

    fn create(
        output_path: &Path,
        temporary_path: PathBuf,
        config: &VideoEncoderConfig,
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        crop: D3D11_BOX,
        transfer: Option<Arc<DisplayTransfer>>,
        follows_target: bool,
        scaled_crop: bool,
    ) -> Result<Self, RecorderError> {
        let capabilities = probe_encoders_in_mf();
        let candidates =
            resolve_codec_candidates(&config.codec, &capabilities, (config.width, config.height));

        let mut manager = None;
        let mut reset_token = 0;
        unsafe {
            MFCreateDXGIDeviceManager(&mut reset_token, &mut manager).map_err(|error| {
                RecorderError::capture(format!(
                    "Failed to create Media Foundation device manager: {error}"
                ))
            })?;
        }
        let manager: IMFDXGIDeviceManager = manager.ok_or_else(|| {
            RecorderError::capture("Media Foundation device manager was not created")
        })?;
        unsafe {
            manager.ResetDevice(&device, reset_token).map_err(|error| {
                RecorderError::capture(format!("Failed to attach D3D11 recording device: {error}"))
            })?;
        }

        let mut opened = None;
        let mut last_error = None;
        for candidate in candidates {
            if temporary_path.exists() {
                let _ = std::fs::remove_file(&temporary_path);
            }
            let bitrate = effective_video_bitrate_for_codec(
                config.width,
                config.height,
                config.frame_rate,
                &config.codec,
                candidate.as_str(),
                config.quality_preset.as_deref(),
                config.bitrate_kbps,
            );
            match open_sink_writer_for_codec(&temporary_path, &manager, candidate, config, bitrate)
            {
                Ok((writer, stream_index, audio_stream_index)) => {
                    opened = Some((writer, stream_index, audio_stream_index, candidate));
                    break;
                }
                Err(error) => {
                    let _ = std::fs::remove_file(&temporary_path);
                    last_error = Some(error);
                }
            }
        }
        let (writer, stream_index, audio_stream_index, active_codec) = opened.ok_or_else(|| {
            last_error
                .unwrap_or_else(|| RecorderError::capture("No video encoder could be initialized"))
        })?;

        let descriptor = D3D11_TEXTURE2D_DESC {
            Width: config.width,
            Height: config.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut textures = Vec::with_capacity(ENCODER_TEXTURE_COUNT);
        for _ in 0..ENCODER_TEXTURE_COUNT {
            let mut texture = None;
            unsafe {
                device
                    .CreateTexture2D(&descriptor, None, Some(&mut texture))
                    .map_err(|error| {
                        RecorderError::capture(format!("Failed to create encoder texture: {error}"))
                    })?;
            }
            textures.push(
                texture.ok_or_else(|| RecorderError::capture("Encoder texture was not created"))?,
            );
        }
        let (release_sender, texture_releases) = std::sync::mpsc::channel();
        let release_callbacks = (0..ENCODER_TEXTURE_COUNT)
            .map(|slot| {
                let callback: IMFAsyncCallback = TextureReleaseCallback {
                    slot,
                    releases: release_sender.clone(),
                }
                .into();
                callback
            })
            .collect();

        let uses_fit = follows_target || scaled_crop;
        let fit = match uses_fit {
            true => {
                Some(FitStage::new(&device, transfer.as_deref()).map_err(RecorderError::capture)?)
            }
            false => None,
        };
        let tone_map = match (uses_fit, transfer.as_deref()) {
            (false, Some(transfer)) => {
                Some(ToneMapStage::new(&device, transfer).map_err(RecorderError::capture)?)
            }
            _ => None,
        };
        let mut target_views = Vec::new();
        if tone_map.is_some() || fit.is_some() {
            for texture in &textures {
                target_views.push(target_view(&device, texture).map_err(RecorderError::capture)?);
            }
        }

        Ok(Self {
            writer: Some(writer),
            pending_sample: None,
            stream_index,
            audio_stream_index,
            active_codec,
            device,
            context,
            tone_map,
            fit,
            follows_target,
            scaled_crop,
            frame_size: (config.width, config.height),
            target_views,
            source_views: BoundedViewCache::new(MAX_SOURCE_VIEWS),
            texture_lengths: vec![None; textures.len()],
            textures,
            texture_slots: TextureSlotPool::new(ENCODER_TEXTURE_COUNT),
            texture_releases,
            release_callbacks,
            crop,
            temporary_path,
            output_path: output_path.to_path_buf(),
            committed: false,
        })
    }

    fn has_audio_stream(&self) -> bool {
        self.audio_stream_index.is_some()
    }

    fn active_codec(&self) -> WindowsVideoCodec {
        self.active_codec
    }

    fn write_audio(
        &self,
        data: &[u8],
        frames: u32,
        timestamp: i64,
        duration_hns: i64,
    ) -> Result<(), RecorderError> {
        let Some(stream_index) = self.audio_stream_index else {
            return Ok(());
        };
        let writer = self
            .writer
            .as_ref()
            .ok_or_else(|| RecorderError::capture("Video sink writer is unavailable"))?;
        write_pcm16_audio_sample(
            writer,
            stream_index,
            data,
            frames,
            timestamp,
            Some(duration_hns),
        )
    }

    fn forget_source_views(&mut self) {
        self.source_views.clear();
    }

    fn set_fit_transfer(
        &mut self,
        transfer: Option<Arc<DisplayTransfer>>,
    ) -> Result<(), RecorderError> {
        self.fit =
            Some(FitStage::new(&self.device, transfer.as_deref()).map_err(RecorderError::capture)?);
        Ok(())
    }

    fn cached_source_view(
        &mut self,
        source: &ID3D11Texture2D,
    ) -> Result<ID3D11ShaderResourceView, RecorderError> {
        self.source_views.get_or_insert_with(source, || {
            source_view(&self.device, source).map_err(RecorderError::capture)
        })
    }

    fn shaded_target_view(&self, slot: usize) -> Result<ID3D11RenderTargetView, RecorderError> {
        self.target_views
            .get(slot)
            .cloned()
            .ok_or_else(|| RecorderError::capture("Encoder texture view is missing"))
    }

    fn tone_map_frame(
        &mut self,
        source: &ID3D11Texture2D,
        slot: usize,
    ) -> Result<(), RecorderError> {
        let view = self.cached_source_view(source)?;
        let target = self.shaded_target_view(slot)?;
        let stage = self
            .tone_map
            .as_ref()
            .ok_or_else(|| RecorderError::capture("Tone mapping is not enabled"))?;

        stage
            .run(
                &self.context,
                &view,
                &target,
                (self.crop.left, self.crop.top),
                (
                    self.crop.right - self.crop.left,
                    self.crop.bottom - self.crop.top,
                ),
            )
            .map_err(RecorderError::capture)
    }

    fn fit_frame(
        &mut self,
        source: &ID3D11Texture2D,
        content: SizeInt32,
        slot: usize,
    ) -> Result<(), RecorderError> {
        let mut descriptor = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut descriptor) };
        let visible = (
            (content.Width.max(0) as u32).min(descriptor.Width),
            (content.Height.max(0) as u32).min(descriptor.Height),
        );

        let view = self.cached_source_view(source)?;
        let target = self.shaded_target_view(slot)?;
        let stage = self
            .fit
            .as_ref()
            .ok_or_else(|| RecorderError::capture("Window scaling is not enabled"))?;

        stage
            .run(
                &self.context,
                &view,
                &target,
                visible,
                (descriptor.Width, descriptor.Height),
                self.frame_size,
            )
            .map_err(RecorderError::capture)
    }

    fn fit_crop_frame(
        &mut self,
        source: &ID3D11Texture2D,
        slot: usize,
    ) -> Result<(), RecorderError> {
        let mut descriptor = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut descriptor) };

        let view = self.cached_source_view(source)?;
        let target = self.shaded_target_view(slot)?;
        let stage = self
            .fit
            .as_ref()
            .ok_or_else(|| RecorderError::capture("Output scaling is not enabled"))?;

        stage
            .run_region(
                &self.context,
                &view,
                &target,
                (self.crop.left, self.crop.top),
                (
                    self.crop.right - self.crop.left,
                    self.crop.bottom - self.crop.top,
                ),
                (descriptor.Width, descriptor.Height),
                self.frame_size,
            )
            .map_err(RecorderError::capture)
    }

    fn write(
        &mut self,
        frame: &Direct3D11CaptureFrame,
        content: SizeInt32,
        timestamp: i64,
        duration: i64,
    ) -> Result<(), RecorderError> {
        if !self.follows_target
            && (content.Width < self.crop.right as i32 || content.Height < self.crop.bottom as i32)
        {
            return Err(RecorderError::capture(
                "Captured display size changed during recording",
            ));
        }

        let slot = self.acquire_texture()?;
        let texture = self.textures[slot].clone();
        let surface = frame.Surface().map_err(|error| {
            RecorderError::capture(format!("Failed to access captured surface: {error}"))
        })?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(|error| {
            RecorderError::capture(format!("Failed to access captured DXGI surface: {error}"))
        })?;
        let source: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(|error| {
            RecorderError::capture(format!("Failed to access captured D3D11 texture: {error}"))
        })?;
        match (
            self.follows_target,
            self.scaled_crop,
            self.tone_map.is_some(),
        ) {
            (true, _, _) => self.fit_frame(&source, content, slot)?,
            (false, true, _) => self.fit_crop_frame(&source, slot)?,
            (false, false, true) => self.tone_map_frame(&source, slot)?,
            (false, false, false) => {
                let source_resource: ID3D11Resource = source.cast().map_err(|error| {
                    RecorderError::capture(format!(
                        "Failed to access captured texture resource: {error}"
                    ))
                })?;
                let target_resource: ID3D11Resource = texture.cast().map_err(|error| {
                    RecorderError::capture(format!(
                        "Failed to access encoder texture resource: {error}"
                    ))
                })?;
                unsafe {
                    self.context.CopySubresourceRegion(
                        &target_resource,
                        0,
                        0,
                        0,
                        0,
                        &source_resource,
                        0,
                        Some(&self.crop),
                    );
                }
            }
        }

        let buffer =
            unsafe { MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &texture, 0, false) }
                .map_err(|error| {
                    RecorderError::capture(format!("Failed to wrap encoder texture: {error}"))
                })?;
        let length = cached_texture_length(&mut self.texture_lengths, slot, &buffer)?;
        unsafe {
            buffer.SetCurrentLength(length).map_err(|error| {
                RecorderError::capture(format!("Failed to size the encoder buffer: {error}"))
            })?;
        }
        let tracked = unsafe { MFCreateTrackedSample() }.map_err(|error| {
            RecorderError::capture(format!("Failed to create tracked video sample: {error}"))
        })?;
        unsafe {
            tracked
                .SetAllocator(
                    &self.release_callbacks[slot],
                    None::<&windows::core::IUnknown>,
                )
                .map_err(|error| {
                    RecorderError::capture(format!(
                        "Failed to track encoder texture ownership: {error}"
                    ))
                })?;
        }
        let sample: IMFSample = tracked.cast().map_err(|error| {
            RecorderError::capture(format!("Failed to access tracked video sample: {error}"))
        })?;
        unsafe {
            sample.AddBuffer(&buffer).map_err(|error| {
                RecorderError::capture(format!("Failed to attach video buffer: {error}"))
            })?;
            sample.SetSampleTime(timestamp).map_err(|error| {
                RecorderError::capture(format!("Failed to set video timestamp: {error}"))
            })?;
            sample.SetSampleDuration(duration).map_err(|error| {
                RecorderError::capture(format!("Failed to set frame duration: {error}"))
            })?;
        }
        self.write_pending_sample(timestamp)?;
        self.pending_sample = Some(sample);
        Ok(())
    }

    fn write_pending_sample(&mut self, end_timestamp: i64) -> Result<(), RecorderError> {
        let Some(sample) = self.pending_sample.take() else {
            return Ok(());
        };
        unsafe {
            let timestamp = sample.GetSampleTime().map_err(mf_attribute_error)?;
            sample
                .SetSampleDuration(end_timestamp.saturating_sub(timestamp).max(1))
                .map_err(mf_attribute_error)?;
            self.writer
                .as_ref()
                .ok_or_else(|| RecorderError::capture("Video sink writer is unavailable"))?
                .WriteSample(self.stream_index, &sample)
                .map_err(|error| {
                    RecorderError::capture(format!("Failed to encode video frame: {error}"))
                })?;
        }
        Ok(())
    }

    fn acquire_texture(&mut self) -> Result<usize, RecorderError> {
        loop {
            while let Ok(slot) = self.texture_releases.try_recv() {
                self.texture_slots.release(slot);
            }
            if let Some(slot) = self.texture_slots.acquire() {
                return Ok(slot);
            }
            let slot = self
                .texture_releases
                .recv_timeout(ENCODER_BACKPRESSURE_TIMEOUT)
                .map_err(|_| {
                    RecorderError::capture(
                        "Timed out waiting for Media Foundation to release an encoder texture",
                    )
                })?;
            self.texture_slots.release(slot);
        }
    }

    fn finish(mut self, end_timestamp: i64) -> Result<StagedAsset, RecorderError> {
        self.write_pending_sample(end_timestamp)?;
        let writer = self
            .writer
            .take()
            .ok_or_else(|| RecorderError::stop("Video sink writer is unavailable"))?;
        unsafe {
            writer.Finalize().map_err(|error| {
                RecorderError::stop(format!(
                    "Failed to finalize {} recording: {error}",
                    self.active_codec.display_name()
                ))
            })?;
        }
        drop(writer);

        self.committed = true;
        self.release_media_resources();
        Ok(StagedAsset {
            temporary_path: self.temporary_path.clone(),
            output_path: self.output_path.clone(),
        })
    }

    fn abort(mut self) {
        self.writer.take();
        self.release_media_resources();
        let _ = std::fs::remove_file(&self.temporary_path);
    }

    fn release_media_resources(&mut self) {
        self.pending_sample.take();
        self.release_callbacks.clear();
        self.source_views.clear();
        self.target_views.clear();
        self.textures.clear();
    }
}

impl Drop for MediaFoundationEncoder {
    fn drop(&mut self) {
        self.writer.take();
        self.release_media_resources();
        if !self.committed {
            let _ = std::fs::remove_file(&self.temporary_path);
        }
    }
}

fn open_sink_writer_for_codec(
    temporary_path: &Path,
    manager: &IMFDXGIDeviceManager,
    codec: WindowsVideoCodec,
    config: &VideoEncoderConfig,
    bitrate: u32,
) -> Result<(EncoderWriter, u32, Option<u32>), RecorderError> {
    let attributes = create_attributes(2)?;
    unsafe {
        attributes
            .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
            .map_err(mf_attribute_error)?;
        attributes
            .SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, manager)
            .map_err(mf_attribute_error)?;
    }

    let wide_path: Vec<u16> = temporary_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let writer = unsafe {
        MFCreateSinkWriterFromURL(
            PCWSTR(wide_path.as_ptr()),
            None::<&IMFByteStream>,
            Some(&attributes),
        )
    }
    .map_err(|error| {
        RecorderError::capture(format!(
            "Failed to create {} sink writer: {error}",
            codec.display_name()
        ))
    })?;

    let gop_frames = config.frame_rate.saturating_mul(2).max(1);
    let output_type = create_video_type(
        codec.subtype(),
        config.width,
        config.height,
        config.frame_rate,
        1,
        Some(bitrate),
    )?;
    unsafe {
        let _ = output_type.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, gop_frames);
        apply_bt709_colorimetry(&output_type);
    }
    if codec == WindowsVideoCodec::H264 {
        let level = h264_level_override(config.width, config.height, config.frame_rate, bitrate)?;
        unsafe {
            output_type
                .SetUINT32(&MF_MT_MPEG2_PROFILE, 100)
                .map_err(mf_attribute_error)?;
            if let Some(level) = level {
                output_type
                    .SetUINT32(&MF_MT_MPEG2_LEVEL, level)
                    .map_err(mf_attribute_error)?;
            }
        }
    }
    let stream_index = unsafe { writer.AddStream(&output_type) }.map_err(|error| {
        RecorderError::capture(format!(
            "Failed to add {} stream: {error}",
            codec.display_name()
        ))
    })?;

    let input_type = create_video_type(
        MFVideoFormat_ARGB32,
        config.width,
        config.height,
        config.frame_rate,
        1,
        None,
    )?;
    unsafe {
        input_type
            .SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1)
            .map_err(mf_attribute_error)?;
        input_type
            .SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)
            .map_err(mf_attribute_error)?;
        input_type
            .SetUINT32(
                &MF_MT_SAMPLE_SIZE,
                config.width.saturating_mul(config.height).saturating_mul(4),
            )
            .map_err(mf_attribute_error)?;
    }
    let encoding_params = build_encoding_parameters(
        config.rate_control.as_deref(),
        config.quality_level,
        gop_frames,
    )?;
    let input_result =
        unsafe { writer.SetInputMediaType(stream_index, &input_type, &encoding_params) }.or_else(
            |_| unsafe {
                writer.SetInputMediaType(stream_index, &input_type, None::<&IMFAttributes>)
            },
        );
    input_result.map_err(|error| {
        RecorderError::capture(format!("Failed to configure BGRA video input: {error}"))
    })?;

    let audio_stream_index = if config.mux_audio {
        Some(configure_aac_audio_stream(&writer)?)
    } else {
        None
    };

    unsafe {
        writer.BeginWriting().map_err(|error| {
            RecorderError::capture(format!(
                "Failed to begin {} encoding: {error}",
                codec.display_name()
            ))
        })?;
    }

    Ok((
        EncoderWriter::new(writer, stream_index),
        stream_index,
        audio_stream_index,
    ))
}

fn build_encoding_parameters(
    rate_control: Option<&str>,
    quality_level: Option<u32>,
    gop_frames: u32,
) -> Result<IMFAttributes, RecorderError> {
    let attributes = create_attributes(3)?;
    unsafe {
        let _ = attributes.SetUINT32(&CODECAPI_AVEncMPVGOPSize, gop_frames);
        let mode = match rate_control {
            Some("cbr") => Some(eAVEncCommonRateControlMode_CBR.0 as u32),
            Some("vbr") => Some(eAVEncCommonRateControlMode_UnconstrainedVBR.0 as u32),
            Some("cq") => Some(eAVEncCommonRateControlMode_Quality.0 as u32),
            _ => None,
        };
        if let Some(mode) = mode {
            attributes
                .SetUINT32(&CODECAPI_AVEncCommonRateControlMode, mode)
                .map_err(mf_attribute_error)?;
            if rate_control == Some("cq")
                && let Some(level) = quality_level
            {
                attributes
                    .SetUINT32(
                        &CODECAPI_AVEncCommonQuality,
                        quality_level_to_mf_quality(level),
                    )
                    .map_err(mf_attribute_error)?;
            }
        }
    }
    Ok(attributes)
}

pub(super) fn apply_bt709_colorimetry(media_type: &IMFMediaType) {
    unsafe {
        let _ = media_type.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
        let _ = media_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
        let _ = media_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
    }
}

pub(super) fn cached_texture_length(
    lengths: &mut [Option<u32>],
    slot: usize,
    buffer: &IMFMediaBuffer,
) -> Result<u32, RecorderError> {
    if let Some(cached) = lengths.get(slot).copied().flatten() {
        return Ok(cached);
    }
    let plane: IMF2DBuffer = buffer.cast().map_err(|error| {
        RecorderError::capture(format!("Failed to access encoder texture planes: {error}"))
    })?;
    let measured = unsafe { plane.GetContiguousLength() }.map_err(|error| {
        RecorderError::capture(format!("Failed to measure the encoder texture: {error}"))
    })?;
    if let Some(entry) = lengths.get_mut(slot) {
        *entry = Some(measured);
    }
    Ok(measured)
}

pub(super) fn mf_attribute_error(error: windows::core::Error) -> RecorderError {
    RecorderError::capture(format!(
        "Failed to configure Media Foundation media type: {error}"
    ))
}

pub(super) fn effective_video_bitrate_for_codec(
    width: u32,
    height: u32,
    frame_rate: u32,
    requested_codec: &str,
    active_codec: &str,
    quality_preset: Option<&str>,
    bitrate_kbps: Option<u32>,
) -> u32 {
    poratake_daemon_common::contract::effective_video_bitrate_kbps(
        width,
        height,
        frame_rate,
        requested_codec,
        active_codec,
        quality_preset,
        bitrate_kbps,
    )
    .saturating_mul(1_000)
}

#[cfg(test)]
pub(super) fn effective_video_bitrate(
    width: u32,
    height: u32,
    frame_rate: u32,
    bitrate_kbps: Option<u32>,
) -> u32 {
    effective_video_bitrate_for_codec(
        width,
        height,
        frame_rate,
        "h264",
        "h264",
        None,
        bitrate_kbps,
    )
}

struct H264LevelLimits {
    level: u32,
    max_macroblock_rate: u64,
    max_frame_macroblocks: u64,
    max_bitrate: u64,
}

const H264_AUTO_LEVEL_LIMIT: H264LevelLimits = H264LevelLimits {
    level: 52,
    max_macroblock_rate: 2_073_600,
    max_frame_macroblocks: 36_864,
    max_bitrate: 300_000_000,
};

const H264_EXTENDED_LEVELS: [H264LevelLimits; 3] = [
    H264LevelLimits {
        level: 60,
        max_macroblock_rate: 4_177_920,
        max_frame_macroblocks: 139_264,
        max_bitrate: 300_000_000,
    },
    H264LevelLimits {
        level: 61,
        max_macroblock_rate: 8_355_840,
        max_frame_macroblocks: 139_264,
        max_bitrate: 600_000_000,
    },
    H264LevelLimits {
        level: 62,
        max_macroblock_rate: 16_711_680,
        max_frame_macroblocks: 139_264,
        max_bitrate: 1_000_000_000,
    },
];

fn fits_h264_level(
    limits: &H264LevelLimits,
    macroblock_width: u64,
    macroblock_height: u64,
    macroblock_rate: u64,
    bitrate: u64,
) -> bool {
    let frame_macroblocks = macroblock_width.saturating_mul(macroblock_height);
    let dimension_cap = limits.max_frame_macroblocks.saturating_mul(8);
    macroblock_rate <= limits.max_macroblock_rate
        && frame_macroblocks <= limits.max_frame_macroblocks
        && macroblock_width.saturating_mul(macroblock_width) <= dimension_cap
        && macroblock_height.saturating_mul(macroblock_height) <= dimension_cap
        && bitrate <= limits.max_bitrate
}

pub(super) fn h264_level_override(
    width: u32,
    height: u32,
    frame_rate: u32,
    bitrate: u32,
) -> Result<Option<u32>, RecorderError> {
    let macroblock_width = u64::from(width.div_ceil(16));
    let macroblock_height = u64::from(height.div_ceil(16));
    let macroblock_rate = macroblock_width
        .saturating_mul(macroblock_height)
        .saturating_mul(u64::from(frame_rate));
    let bitrate = u64::from(bitrate);
    if fits_h264_level(
        &H264_AUTO_LEVEL_LIMIT,
        macroblock_width,
        macroblock_height,
        macroblock_rate,
        bitrate,
    ) {
        return Ok(None);
    }
    for limits in H264_EXTENDED_LEVELS {
        if fits_h264_level(
            &limits,
            macroblock_width,
            macroblock_height,
            macroblock_rate,
            bitrate,
        ) {
            return Ok(Some(limits.level));
        }
    }
    Err(RecorderError::configuration(format!(
        "{width}x{height} at {frame_rate} FPS exceeds H.264 encoding limits; record a smaller area or lower the frame rate in recording settings"
    )))
}

fn temporary_video_path(output_path: &Path) -> Result<PathBuf, RecorderError> {
    let name = output_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| RecorderError::configuration("outputPath has an invalid file name"))?;
    Ok(output_path.with_file_name(format!(".{name}.poratake-partial.mp4")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_handoff_overwrites_stale_frames_when_encoding_is_busy() {
        let (sender, receiver) = latest_frame_channel();

        assert!(sender.send(1));
        assert!(sender.send(2));
        assert!(sender.send(3));

        assert_eq!(receiver.recv_timeout(Duration::from_millis(10)), Ok(3));
        assert_eq!(
            receiver.recv_timeout(Duration::from_millis(1)),
            Err(RecvTimeoutError::Timeout)
        );

        assert!(sender.send(4));
        drop(sender);
        assert_eq!(receiver.recv_timeout(Duration::from_millis(10)), Ok(4));
        assert_eq!(
            receiver.recv_timeout(Duration::from_millis(10)),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn capture_control_messages_do_not_wait_for_the_frame_queue() {
        let (frame_sender, _frame_receiver) = latest_frame_channel();
        let (control_sender, control_receiver) = std::sync::mpsc::channel();

        assert!(frame_sender.send(1));
        control_sender.send(2).expect("queue control");

        assert_eq!(control_receiver.try_recv(), Ok(2));
    }

    #[test]
    fn video_bitrate_scales_realistically_and_clamps() {
        let bitrate = |w, h, fps| effective_video_bitrate(w, h, fps, None);
        assert_eq!(bitrate(640, 480, 30), 2_000_000);
        assert!((3_500_000..=7_000_000).contains(&bitrate(1280, 720, 30)));

        let fhd_30 = bitrate(1920, 1080, 30);
        assert!((6_000_000..=14_000_000).contains(&fhd_30));

        let fhd_60 = bitrate(1920, 1080, 60);
        assert!((9_000_000..=16_000_000).contains(&fhd_60));
        assert!(fhd_60 > fhd_30);

        let uhd_60 = bitrate(3840, 2160, 60);
        assert!((28_000_000..=50_000_000).contains(&uhd_60));

        assert!(bitrate(7680, 4320, 60) >= uhd_60);
    }

    #[test]
    fn effective_video_bitrate_honors_explicit_kbps_override() {
        assert_eq!(
            effective_video_bitrate(1920, 1080, 60, Some(15_000)),
            15_000_000
        );
        assert_eq!(
            effective_video_bitrate(1920, 1080, 60, None),
            effective_video_bitrate_for_codec(1920, 1080, 60, "h264", "h264", None, None)
        );
    }

    #[test]
    fn temporary_video_path_preserves_direct_mp4_directory_and_mp4_extension() {
        let output = Path::new("Recording.mp4");
        let temporary = temporary_video_path(output).expect("temporary video path");
        assert_eq!(
            temporary.file_name().and_then(|name| name.to_str()),
            Some(".Recording.mp4.poratake-partial.mp4")
        );
    }

    #[test]
    fn capture_updates_are_paced_only_when_whole_refreshes_are_skipped() {
        assert_eq!(capture_update_interval(120, 360).Duration, 78_125);
        assert_eq!(capture_update_interval(60, 120).Duration, 156_250);
        assert_eq!(capture_update_interval(60, 60).Duration, 41_666);
        assert_eq!(capture_update_interval(60, 144).Duration, 41_666);
        assert_eq!(capture_update_interval(0, 60).Duration, 9_375_000);
    }

    #[test]
    fn requested_frame_rate_is_capped_by_the_recorded_display() {
        assert_eq!(effective_frame_rate(60, 165), 60);
        assert_eq!(effective_frame_rate(240, 165), 165);
    }

    fn h264_level_for(width: u32, height: u32, frame_rate: u32) -> Option<u32> {
        h264_level_override(
            width,
            height,
            frame_rate,
            effective_video_bitrate(width, height, frame_rate, None),
        )
        .unwrap()
    }

    #[test]
    fn h264_level_stays_automatic_within_level_52() {
        assert_eq!(h264_level_for(1920, 1080, 60), None);
        assert_eq!(h264_level_for(3440, 1440, 90), None);
        assert_eq!(h264_level_for(1920, 1080, 240), None);
    }

    #[test]
    fn h264_level_rises_with_macroblock_rate() {
        assert_eq!(h264_level_for(3440, 1440, 120), Some(60));
        assert_eq!(h264_level_for(3440, 1440, 165), Some(60));
        assert_eq!(h264_level_for(3440, 1440, 216), Some(61));
        assert_eq!(h264_level_for(3440, 1440, 240), Some(61));
        assert_eq!(h264_level_for(3840, 2160, 240), Some(61));
    }

    #[test]
    fn h264_level_rises_with_frame_size_alone() {
        assert_eq!(h264_level_for(4200, 2304, 30), Some(60));
    }

    #[test]
    fn h264_level_rises_when_one_dimension_exceeds_the_level_52_cap() {
        assert_eq!(h264_level_for(8688, 512, 60), None);
        assert_eq!(h264_level_for(8704, 512, 60), Some(60));
        assert_eq!(h264_level_for(9000, 800, 60), Some(60));
    }

    #[test]
    fn h264_level_rejects_streams_beyond_level_62() {
        let rate_driven = h264_level_override(
            7680,
            4320,
            240,
            effective_video_bitrate(7680, 4320, 240, None),
        )
        .unwrap_err();
        assert!(
            rate_driven
                .message
                .contains("exceeds H.264 encoding limits")
        );

        let size_driven = h264_level_override(
            11520,
            4320,
            1,
            effective_video_bitrate(11520, 4320, 1, None),
        )
        .unwrap_err();
        assert!(
            size_driven
                .message
                .contains("exceeds H.264 encoding limits")
        );
    }

    #[test]
    fn captures_float_pixels_only_on_hdr_displays() {
        let transfer = DisplayTransfer::from_reported_white(2.5);
        assert_eq!(
            capture_pixel_format(Some(&transfer)),
            DirectXPixelFormat::R16G16B16A16Float
        );
        assert_eq!(
            capture_pixel_format(None),
            DirectXPixelFormat::B8G8R8A8UIntNormalized
        );
    }

    #[test]
    fn moving_a_window_to_another_display_recreates_its_pool() {
        let size = SizeInt32 {
            Width: 1280,
            Height: 720,
        };

        assert!(pool_needs_recreation(
            1,
            size,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
            DirectXPixelFormat::R16G16B16A16Float,
        ));
        assert!(pool_needs_recreation(
            1,
            size,
            DirectXPixelFormat::R16G16B16A16Float,
            2,
            size,
            DirectXPixelFormat::R16G16B16A16Float,
        ));
        assert!(!pool_needs_recreation(
            1,
            size,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            1,
            size,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
        ));
    }

    #[test]
    fn video_timeline_starts_at_zero_on_first_frame() {
        let mut timeline = VideoTimeline::new(10);

        assert_eq!(timeline.timestamp_for(50_000_000), Some(0));
        timeline.commit(0);
        assert_eq!(timeline.duration(), 0.1);
    }

    #[test]
    fn static_video_keeps_elapsed_time_and_excludes_pauses_without_new_frames() {
        let mut timeline = VideoTimeline::new(30);
        assert_eq!(timeline.timestamp_for(50_000_000), Some(0));
        timeline.commit(0);
        timeline.observe(62_000_000);
        assert_eq!(timeline.duration(), 1.2);
        timeline.pause();
        timeline.observe(82_000_000);
        assert_eq!(timeline.duration(), 1.2);
        timeline.resume(82_000_000);
        timeline.observe(90_000_000);
        assert_eq!(timeline.duration(), 2.);
        assert_eq!(timeline.end_timestamp(), 20_000_000);
        assert_eq!(timeline.timestamp_for(90_000_000), Some(20_000_000));
    }

    #[test]
    fn static_source_updates_live_status_and_freezes_it_during_pause() {
        let generation = 3;
        let shared = Arc::new(Mutex::new(ControllerState {
            phase: ControllerPhase::Running,
            status: RecorderStatus {
                state: RecorderState::Recording,
                duration: 0.0,
            },
            command_sender: None,
            generation,
        }));
        let mut timeline = VideoTimeline::new(30);
        assert_eq!(timeline.timestamp_for(50_000_000), Some(0));
        timeline.commit(0);

        update_live_duration(&mut timeline, 62_000_000, &shared, generation, false);
        let recording = shared.lock().unwrap().status.clone();
        assert_eq!(recording.state, RecorderState::Recording);
        assert_eq!(recording.duration, 1.2);

        timeline.pause();
        shared.lock().unwrap().status.state = RecorderState::Paused;
        update_live_duration(&mut timeline, 82_000_000, &shared, generation, true);
        let paused = shared.lock().unwrap().status.clone();
        assert_eq!(paused.state, RecorderState::Paused);
        assert_eq!(paused.duration, recording.duration);

        timeline.resume(82_000_000);
        shared.lock().unwrap().status.state = RecorderState::Recording;
        update_live_duration(&mut timeline, 90_000_000, &shared, generation, false);
        let resumed = shared.lock().unwrap().status.clone();
        assert_eq!(resumed.state, RecorderState::Recording);
        assert_eq!(resumed.duration, 2.0);

        shared.lock().unwrap().phase = ControllerPhase::Stopping;
        update_live_duration(&mut timeline, 100_000_000, &shared, generation, false);
        assert_eq!(shared.lock().unwrap().status.duration, resumed.duration);

        let mut state = shared.lock().unwrap();
        state.phase = ControllerPhase::Running;
        state.generation = generation + 1;
        drop(state);
        update_live_duration(&mut timeline, 110_000_000, &shared, generation, false);
        assert_eq!(shared.lock().unwrap().status.duration, resumed.duration);
    }

    #[test]
    fn queued_pause_cannot_reopen_controller_after_stop_is_queued() {
        let generation = 5;
        let (command_sender, commands) = std::sync::mpsc::channel();
        let controller = CaptureController {
            state: Arc::new(Mutex::new(ControllerState {
                phase: ControllerPhase::Running,
                status: RecorderStatus {
                    state: RecorderState::Recording,
                    duration: 1.25,
                },
                command_sender: Some(command_sender),
                generation,
            })),
        };
        let pause_controller = CaptureController {
            state: controller.state.clone(),
        };
        let pause = std::thread::spawn(move || pause_controller.pause());
        let command = commands
            .recv_timeout(Duration::from_secs(1))
            .expect("queued pause command");
        let WorkerCommand::Pause(pause_response) = command else {
            panic!("expected queued pause");
        };
        let _stop_response = controller.stop().expect("queue stop command");
        assert!(matches!(
            commands
                .recv_timeout(Duration::from_secs(1))
                .expect("queued stop command"),
            WorkerCommand::Stop(_)
        ));
        set_running(
            &controller.state,
            RecorderStatus {
                state: RecorderState::Paused,
                duration: 2.0,
            },
            generation,
        );
        let state = controller.state.lock().unwrap();
        assert!(state.phase == ControllerPhase::Stopping);
        assert_eq!(state.status.state, RecorderState::Idle);
        assert_eq!(state.status.duration, 1.25);
        drop(state);
        pause_response
            .send(Ok(RecorderStatus {
                state: RecorderState::Paused,
                duration: 2.0,
            }))
            .expect("complete queued pause");
        assert!(pause.join().expect("pause request thread").is_ok());
        assert!(controller.stop().is_err());
    }

    #[test]
    fn video_timeline_excludes_paused_source_time() {
        let mut timeline = VideoTimeline::new(10);
        let first = timeline.timestamp_for(10_000_000);
        assert_eq!(first, Some(0));
        timeline.commit(0);
        let second = timeline.timestamp_for(12_000_000);
        assert_eq!(second, Some(2_000_000));
        timeline.commit(2_000_000);

        timeline.pause();
        timeline.observe(42_000_000);
        assert!(timeline.pause_start.is_some());
        assert_eq!(timeline.timestamp_for(52_000_000), None);
        assert!(timeline.pause_start.is_none());
        assert_eq!(timeline.timestamp_for(53_000_000), Some(3_000_000));
    }

    #[test]
    fn late_tracks_inherit_completed_and_active_pause_time() {
        let mut timeline = VideoTimeline::new(10);
        timeline.timestamp_for(10_000_000);
        timeline.pause();
        timeline.observe(30_000_000);
        assert_eq!(timeline.pause_duration(), 20_000_000);
        timeline.timestamp_for(40_000_000);
        timeline.pause();
        timeline.observe(45_000_000);
        assert_eq!(timeline.pause_duration(), 35_000_000);
    }

    #[test]
    fn rejected_system_timestamp_becomes_capture_error() {
        let result = system_relative_time(Err(windows::core::Error::from_hresult(
            windows::Win32::Foundation::E_FAIL,
        )));
        let Err(error) = result else {
            panic!("failed frame timestamp should be rejected");
        };

        assert_eq!(error.code, "CAPTURE_ERROR");
        assert!(error.message.contains("frame timestamp"));
    }

    #[test]
    fn texture_pool_never_reuses_an_in_flight_slot() {
        let mut pool = TextureSlotPool::new(2);
        assert_eq!(pool.acquire(), Some(0));
        assert_eq!(pool.acquire(), Some(1));
        assert_eq!(pool.acquire(), None);
        assert!(pool.release(0));
        assert!(!pool.release(0));
        assert_eq!(pool.acquire(), Some(0));
    }

    #[test]
    fn transaction_rolls_back_published_assets_in_reverse_order() {
        assert_eq!(rollback_order(4).collect::<Vec<_>>(), vec![3, 2, 1, 0]);
    }

    #[test]
    fn post_start_failure_is_latched_once() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut start_sender = None;
        let mut failure_sender = Some(sender);

        report_worker_failure(
            RecorderError::capture("first"),
            &mut start_sender,
            &mut failure_sender,
        );
        report_worker_failure(
            RecorderError::capture("second"),
            &mut start_sender,
            &mut failure_sender,
        );

        let failures = receiver.try_iter().collect::<Vec<_>>();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].message, "first");
    }

    #[test]
    fn pre_start_worker_panic_reports_once_and_restores_idle() {
        let shared = Arc::new(Mutex::new(ControllerState {
            phase: ControllerPhase::Starting,
            status: RecorderStatus::idle(),
            command_sender: None,
            generation: 7,
        }));
        let poisoned = shared.clone();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _state = poisoned.lock().unwrap_or_else(|error| error.into_inner());
            panic!("worker panic while holding controller state");
        }));
        assert!(shared.is_poisoned());
        let (start_sender, start_receiver) = std::sync::mpsc::channel();
        let (failure_sender, failure_receiver) = std::sync::mpsc::channel();

        recover_worker_panic(&shared, 7, false, &start_sender, &failure_sender);
        recover_worker_panic(&shared, 7, false, &start_sender, &failure_sender);

        let reports = start_receiver.try_iter().collect::<Vec<_>>();
        assert_eq!(reports.len(), 1);
        let Err(error) = &reports[0] else {
            panic!("pre-start panic should report a start failure");
        };
        assert_eq!(error.code, "START_FAILED");
        assert!(failure_receiver.try_recv().is_err());
        assert!(!shared.is_poisoned());
        let state = shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(state.phase == ControllerPhase::Idle);
        assert_eq!(state.status.state, RecorderState::Idle);
    }

    #[test]
    fn post_start_worker_panic_reports_once_and_restores_idle() {
        let shared = Arc::new(Mutex::new(ControllerState {
            phase: ControllerPhase::Running,
            status: RecorderStatus {
                state: RecorderState::Recording,
                duration: 1.0,
            },
            command_sender: None,
            generation: 8,
        }));
        let (start_sender, start_receiver) = std::sync::mpsc::channel();
        let (failure_sender, failure_receiver) = std::sync::mpsc::channel();

        recover_worker_panic(&shared, 8, true, &start_sender, &failure_sender);
        recover_worker_panic(&shared, 8, true, &start_sender, &failure_sender);

        let reports = failure_receiver.try_iter().collect::<Vec<_>>();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].code, "CAPTURE_ERROR");
        assert!(start_receiver.try_recv().is_err());
        let state = shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(state.phase == ControllerPhase::Idle);
        assert_eq!(state.status.state, RecorderState::Idle);
    }

    #[test]
    fn video_timeline_keeps_full_60fps_under_60hz_jitter() {
        let mut timeline = VideoTimeline::new(60);
        let origin = 100_000_000_i64;
        let mut committed = 0_usize;
        let mut previous = None;

        for index in 0..120_i64 {
            let nominal = (index * HNS_PER_SECOND_I64) / 60;
            let jitter = match index % 4 {
                1 => -2_000,
                2 => 2_000,
                3 => -1_500,
                _ => 0,
            };
            let source_time = origin + nominal + jitter;
            if let Some(timestamp) = timeline.timestamp_for(source_time) {
                if let Some(last) = previous {
                    assert!(timestamp > last);
                }
                timeline.commit(timestamp);
                previous = Some(timestamp);
                committed += 1;
            }
        }

        assert_eq!(committed, 120);
    }

    #[test]
    fn video_timeline_paces_144hz_capture_to_steady_60fps() {
        let mut timeline = VideoTimeline::new(60);
        let origin = 50_000_000_i64;
        let mut committed = 0_usize;
        let mut previous = None;

        for index in 0..288_i64 {
            let source_time = origin + (index * HNS_PER_SECOND_I64) / 144;
            if let Some(timestamp) = timeline.timestamp_for(source_time) {
                if let Some(last) = previous {
                    assert!(timestamp > last);
                }
                timeline.commit(timestamp);
                previous = Some(timestamp);
                committed += 1;
            }
        }

        assert_eq!(committed, 120);
    }

    #[test]
    fn bounded_view_cache_evicts_least_recently_used_entry() {
        fn fetch(cache: &mut BoundedViewCache<u32, u32>, builds: &mut u32, key: u32) -> u32 {
            cache
                .get_or_insert_with(&key, || -> Result<u32, ()> {
                    *builds += 1;
                    Ok(key * 10 + *builds)
                })
                .unwrap()
        }

        let mut cache: BoundedViewCache<u32, u32> = BoundedViewCache::new(3);
        let mut builds = 0_u32;

        let first = fetch(&mut cache, &mut builds, 1);
        let _second = fetch(&mut cache, &mut builds, 2);
        let _third = fetch(&mut cache, &mut builds, 3);
        assert_eq!(fetch(&mut cache, &mut builds, 1), first);
        assert_eq!(builds, 3);

        let _fourth = fetch(&mut cache, &mut builds, 4);
        assert_eq!(builds, 4);
        assert_eq!(fetch(&mut cache, &mut builds, 1), first);
        assert_eq!(builds, 4);

        let rebuilt_second = fetch(&mut cache, &mut builds, 2);
        assert_eq!(builds, 5);
        assert_eq!(rebuilt_second, 25);

        cache.clear();
        let rebuilt_first = fetch(&mut cache, &mut builds, 1);
        assert_eq!(builds, 6);
        assert_ne!(rebuilt_first, first);
    }
}

#[cfg(test)]
mod capture_surface_probe {
    use super::*;
    use std::time::Instant;

    #[test]
    fn captured_frames_can_be_bound_as_shader_resources() {
        if retain_process_mta().is_err() {
            eprintln!("skipping: could not join the process MTA");
            return;
        }
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            eprintln!("skipping: Windows Graphics Capture is unavailable");
            return;
        }
        let Ok(monitors) = enumerate_monitors() else {
            eprintln!("skipping: no displays enumerated");
            return;
        };
        let Some(monitor) = monitors.into_iter().find(|monitor| monitor.primary) else {
            eprintln!("skipping: no primary display");
            return;
        };
        let handle = HMONITOR(monitor.handle as *mut c_void);
        let Ok((device, _context, winrt_device)) = create_d3d_device(Some(handle)) else {
            eprintln!("skipping: no D3D11 device available");
            return;
        };

        let Ok(interop) = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>() else {
            eprintln!("skipping: no capture interop");
            return;
        };
        let Ok(item) = (unsafe { interop.CreateForMonitor::<GraphicsCaptureItem>(handle) }) else {
            eprintln!("skipping: could not open the primary display for capture");
            return;
        };
        let Ok(size) = item.Size() else {
            eprintln!("skipping: could not read the capture size");
            return;
        };

        for format in [
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXPixelFormat::R16G16B16A16Float,
        ] {
            let Ok(pool) =
                Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt_device, format, 2, size)
            else {
                eprintln!("skipping {format:?}: frame pool was refused");
                continue;
            };
            let Ok(session) = pool.CreateCaptureSession(&item) else {
                eprintln!("skipping {format:?}: capture session was refused");
                continue;
            };
            let _ = session.SetIsCursorCaptureEnabled(false);
            let _ = session.SetIsBorderRequired(false);
            if session.StartCapture().is_err() {
                eprintln!("skipping {format:?}: capture did not start");
                continue;
            }

            let started = Instant::now();
            let mut checked = false;
            while started.elapsed() < Duration::from_secs(10) {
                let Ok(frame) = pool.TryGetNextFrame() else {
                    continue;
                };
                let surface = frame.Surface().expect("captured surface");
                let access: IDirect3DDxgiInterfaceAccess =
                    surface.cast().expect("captured dxgi surface");
                let texture: ID3D11Texture2D =
                    unsafe { access.GetInterface() }.expect("captured texture");

                let mut descriptor = D3D11_TEXTURE2D_DESC::default();
                unsafe { texture.GetDesc(&mut descriptor) };
                let bind = descriptor.BindFlags;

                assert!(
                    bind & D3D11_BIND_SHADER_RESOURCE.0 as u32 != 0,
                    "{format:?} capture texture lacks BIND_SHADER_RESOURCE (BindFlags {bind:#x})"
                );

                let mut view = None;
                unsafe {
                    device
                        .CreateShaderResourceView(&texture, None, Some(&mut view))
                        .unwrap_or_else(|error| {
                            panic!("{format:?} capture texture rejected an SRV: {error}")
                        });
                }
                assert!(
                    view.is_some(),
                    "{format:?} produced no shader resource view"
                );
                checked = true;
                break;
            }

            let _ = session.Close();
            let _ = pool.Close();
            if !checked {
                eprintln!("skipping {format:?}: no frame arrived within 10s");
            }
        }
    }
}
