use std::collections::VecDeque;
use std::ffi::CString;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use poratake_daemon_common::ffmpeg;

pub(crate) const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub(crate) const AUDIO_CHANNELS: u32 = 2;
pub(crate) const AUDIO_BYTES_PER_FRAME: usize = 4;
pub(crate) const AUDIO_BIT_RATE: u32 = 192_000;

const MIX_CHUNK_FRAMES: usize = 960;
const MAX_RING_SAMPLES: usize = (AUDIO_SAMPLE_RATE as usize) * (AUDIO_CHANNELS as usize) / 2;
const IDLE_SILENCE_THRESHOLD: Duration = Duration::from_millis(80);
const SILENCE_TICK: Duration = Duration::from_millis(20);
#[cfg(feature = "wayland")]
const PIPEWIRE_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) type PcmSink = Arc<dyn Fn(&[i16]) + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AudioCaptureTarget {
    SystemLoopback,
    Microphone { device: Option<String> },
}

pub(crate) fn normalized_target_device(device: Option<&str>) -> Option<String> {
    device
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("default"))
        .map(str::to_string)
}

#[cfg(any(feature = "wayland", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceSampleFormat {
    S16Le,
    F32Le,
}

#[cfg(any(feature = "wayland", test))]
fn f32_to_s16(sample: f32) -> i16 {
    if !sample.is_finite() {
        return 0;
    }
    let clamped = sample.clamp(-1.0, 1.0);
    (clamped * f32::from(i16::MAX)).round() as i16
}

#[cfg(any(feature = "wayland", test))]
pub(crate) fn convert_pcm_to_stereo_s16(
    bytes: &[u8],
    format: SourceSampleFormat,
    channels: u32,
    out: &mut Vec<i16>,
) {
    let channel_count = channels as usize;
    if channel_count == 0 {
        return;
    }
    match format {
        SourceSampleFormat::S16Le => {
            let frame_bytes = channel_count.saturating_mul(2);
            if frame_bytes == 0 {
                return;
            }
            for frame in bytes.chunks_exact(frame_bytes) {
                let left = i16::from_le_bytes([frame[0], frame[1]]);
                let right = if channel_count == 1 {
                    left
                } else {
                    i16::from_le_bytes([frame[2], frame[3]])
                };
                out.push(left);
                out.push(right);
            }
        }
        SourceSampleFormat::F32Le => {
            let frame_bytes = channel_count.saturating_mul(4);
            if frame_bytes == 0 {
                return;
            }
            for frame in bytes.chunks_exact(frame_bytes) {
                let left = f32_to_s16(f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]));
                let right = if channel_count == 1 {
                    left
                } else {
                    f32_to_s16(f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]))
                };
                out.push(left);
                out.push(right);
            }
        }
    }
}

pub(crate) fn process_pcm_samples(
    samples: &[i16],
    paused: bool,
    muted: bool,
    out: &mut Vec<i16>,
) -> bool {
    if paused {
        return false;
    }
    if muted {
        out.resize(out.len().saturating_add(samples.len()), 0);
        return true;
    }
    out.extend_from_slice(samples);
    true
}

pub(crate) fn encode_s16_le_bytes(samples: &[i16], out: &mut Vec<u8>) {
    out.reserve(samples.len().saturating_mul(2));
    for &sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
}

pub(crate) fn pcm_aac_args() -> Vec<String> {
    let mut args = ffmpeg::quiet_args();
    args.extend([
        "-f".into(),
        "s16le".into(),
        "-ar".into(),
        AUDIO_SAMPLE_RATE.to_string(),
        "-ac".into(),
        AUDIO_CHANNELS.to_string(),
        "-i".into(),
        "pipe:0".into(),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "192k".into(),
        "-ar".into(),
        AUDIO_SAMPLE_RATE.to_string(),
        "-ac".into(),
        AUDIO_CHANNELS.to_string(),
    ]);
    args
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MixerChannel {
    System,
    Microphone,
}

#[derive(Default)]
struct MixerInner {
    system: VecDeque<i16>,
    microphone: VecDeque<i16>,
    closed: bool,
}

pub(crate) struct PcmStreamMixer {
    inner: Mutex<MixerInner>,
    changed: Condvar,
    paused: AtomicBool,
    system_muted: AtomicBool,
    microphone_muted: AtomicBool,
}

impl Default for PcmStreamMixer {
    fn default() -> Self {
        Self::new()
    }
}

impl PcmStreamMixer {
    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(MixerInner::default()),
            changed: Condvar::new(),
            paused: AtomicBool::new(false),
            system_muted: AtomicBool::new(false),
            microphone_muted: AtomicBool::new(false),
        }
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        let _guard = self.inner.lock().unwrap();
        self.paused.store(paused, Ordering::Release);
        self.changed.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub(crate) fn set_muted(&self, channel: MixerChannel, muted: bool) {
        match channel {
            MixerChannel::System => self.system_muted.store(muted, Ordering::Release),
            MixerChannel::Microphone => self.microphone_muted.store(muted, Ordering::Release),
        }
    }

    pub(crate) fn is_muted(&self, channel: MixerChannel) -> bool {
        match channel {
            MixerChannel::System => self.system_muted.load(Ordering::Acquire),
            MixerChannel::Microphone => self.microphone_muted.load(Ordering::Acquire),
        }
    }

    pub(crate) fn push_s16(&self, channel: MixerChannel, samples: &[i16]) {
        if samples.is_empty() || self.paused.load(Ordering::Acquire) {
            return;
        }
        let mut prepared = Vec::with_capacity(samples.len());
        if !process_pcm_samples(samples, false, self.is_muted(channel), &mut prepared) {
            return;
        }
        let mut guard = self.inner.lock().unwrap();
        if guard.closed {
            return;
        }
        let queue = match channel {
            MixerChannel::System => &mut guard.system,
            MixerChannel::Microphone => &mut guard.microphone,
        };
        queue.extend(prepared);
        trim_ring(queue);
    }

    pub(crate) fn mix_samples(&self, sample_count: usize, out: &mut Vec<i16>) -> usize {
        if sample_count == 0 || self.paused.load(Ordering::Acquire) {
            return 0;
        }
        let sys_muted = self.system_muted.load(Ordering::Acquire);
        let mic_muted = self.microphone_muted.load(Ordering::Acquire);
        let mut guard = self.inner.lock().unwrap();
        out.reserve(sample_count);
        for _ in 0..sample_count {
            let sys = match guard.system.pop_front() {
                Some(sample) if !sys_muted => sample,
                _ => 0,
            };
            let mic = match guard.microphone.pop_front() {
                Some(sample) if !mic_muted => sample,
                _ => 0,
            };
            out.push(sys.saturating_add(mic));
        }
        sample_count
    }

    pub(crate) fn mix_bytes_le(&self, frame_count: usize, out: &mut Vec<u8>) -> usize {
        let sample_count = frame_count.saturating_mul(AUDIO_CHANNELS as usize);
        let mut mixed = Vec::with_capacity(sample_count);
        let produced = self.mix_samples(sample_count, &mut mixed);
        if produced == 0 {
            return 0;
        }
        encode_s16_le_bytes(&mixed, out);
        frame_count
    }

    pub(crate) fn clear_channel(&self, channel: MixerChannel) {
        let mut guard = self.inner.lock().unwrap();
        match channel {
            MixerChannel::System => guard.system.clear(),
            MixerChannel::Microphone => guard.microphone.clear(),
        }
    }

    #[cfg(test)]
    pub(crate) fn queued_samples(&self, channel: MixerChannel) -> usize {
        let guard = self.inner.lock().unwrap();
        match channel {
            MixerChannel::System => guard.system.len(),
            MixerChannel::Microphone => guard.microphone.len(),
        }
    }

    pub(crate) fn close(&self) {
        let mut guard = self.inner.lock().unwrap();
        self.paused.store(false, Ordering::Release);
        guard.closed = true;
        self.changed.notify_all();
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.inner.lock().unwrap().closed
    }

    fn wait_for_tick(
        &self,
        next_tick: &mut Instant,
        tick_interval: Duration,
        stop: &AtomicBool,
    ) -> bool {
        let mut guard = self.inner.lock().unwrap();
        loop {
            while self.paused.load(Ordering::Acquire)
                && !guard.closed
                && !stop.load(Ordering::Acquire)
            {
                guard = self.changed.wait(guard).unwrap();
                *next_tick = Instant::now();
            }
            if guard.closed || stop.load(Ordering::Acquire) {
                return false;
            }
            let now = Instant::now();
            if *next_tick <= now {
                if now.saturating_duration_since(*next_tick) > tick_interval.saturating_mul(4) {
                    *next_tick = now;
                }
                *next_tick += tick_interval;
                return true;
            }
            let wait = next_tick.saturating_duration_since(now);
            let (next_guard, _) = self.changed.wait_timeout(guard, wait).unwrap();
            guard = next_guard;
        }
    }
}

fn trim_ring(queue: &mut VecDeque<i16>) {
    if queue.len() > MAX_RING_SAMPLES {
        let excess = queue.len() - MAX_RING_SAMPLES;
        let aligned = excess - (excess % AUDIO_CHANNELS as usize);
        queue.drain(..aligned);
    }
}

pub(crate) struct PipeWireAudioStream {
    #[cfg(feature = "wayland")]
    quit: pipewire::channel::Sender<()>,
    #[cfg(feature = "wayland")]
    thread: Option<JoinHandle<()>>,
    paused: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
}

impl PipeWireAudioStream {
    #[cfg(feature = "wayland")]
    pub(crate) fn open(
        target: AudioCaptureTarget,
        paused: Arc<AtomicBool>,
        muted: Arc<AtomicBool>,
        sink: PcmSink,
    ) -> Result<Self, String> {
        let (quit, quit_requests) = pipewire::channel::channel::<()>();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let thread_paused = paused.clone();
        let thread_muted = muted.clone();
        let thread = std::thread::Builder::new()
            .name("linux-pw-audio".into())
            .spawn(move || {
                run_pipewire_audio_loop(
                    target,
                    thread_paused,
                    thread_muted,
                    sink,
                    quit_requests,
                    ready_tx,
                )
            })
            .map_err(|error| format!("could not spawn PipeWire audio thread: {error}"))?;
        match ready_rx.recv_timeout(PIPEWIRE_CONNECT_TIMEOUT) {
            Ok(Ok(())) => Ok(Self {
                quit,
                thread: Some(thread),
                paused,
                muted,
            }),
            Ok(Err(error)) => {
                let _ = quit.send(());
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = quit.send(());
                let _ = thread.join();
                Err("PipeWire audio stream timed out connecting".into())
            }
        }
    }

    #[cfg(not(feature = "wayland"))]
    pub(crate) fn open(
        _target: AudioCaptureTarget,
        _paused: Arc<AtomicBool>,
        _muted: Arc<AtomicBool>,
        _sink: PcmSink,
    ) -> Result<Self, String> {
        Err("PipeWire support is not enabled in this build".into())
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Release);
    }

    pub(crate) fn stop(&mut self) {
        #[cfg(feature = "wayland")]
        {
            let _ = self.quit.send(());
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

impl Drop for PipeWireAudioStream {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(feature = "wayland")]
fn run_pipewire_audio_loop(
    target: AudioCaptureTarget,
    paused: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    sink: PcmSink,
    quit_requests: pipewire::channel::Receiver<()>,
    ready: std::sync::mpsc::SyncSender<Result<(), String>>,
) {
    use std::cell::RefCell;
    use std::rc::Rc;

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
        let _ = ready.send(Err("could not create PipeWire main loop".into()));
        return;
    };
    let Ok(context) = pipewire::context::ContextRc::new(&main_loop, None) else {
        let _ = ready.send(Err("could not create PipeWire context".into()));
        return;
    };
    let Ok(core) = context.connect_rc(None) else {
        let _ = ready.send(Err("could not connect to PipeWire daemon".into()));
        return;
    };

    let mut props = properties! {
        *pipewire::keys::MEDIA_TYPE => "Audio",
        *pipewire::keys::MEDIA_CATEGORY => "Capture",
        *pipewire::keys::MEDIA_ROLE => "Production",
        *pipewire::keys::APP_NAME => "Poratake",
    };
    let stream_name = match &target {
        AudioCaptureTarget::SystemLoopback => {
            props.insert(*pipewire::keys::STREAM_CAPTURE_SINK, "true");
            "poratake-system-audio"
        }
        AudioCaptureTarget::Microphone { device } => {
            if let Some(target_object) = normalized_target_device(device.as_deref()) {
                props.insert("target.object", target_object);
            }
            "poratake-mic-audio"
        }
    };

    let stream = match StreamBox::new(&core, stream_name, props) {
        Ok(stream) => stream,
        Err(error) => {
            let _ = ready.send(Err(format!(
                "could not create PipeWire audio stream: {error}"
            )));
            return;
        }
    };

    let ready_slot = Rc::new(RefCell::new(Some(ready)));
    let ready_core = ready_slot.clone();
    let loop_core = main_loop.clone();
    let core_listener = core
        .add_listener_local()
        .error(move |id, _, _, message| {
            if id != pipewire::core::PW_ID_CORE {
                return;
            }
            if let Some(tx) = ready_core.borrow_mut().take() {
                let _ = tx.send(Err(format!("PipeWire core error: {message}")));
            }
            loop_core.quit();
        })
        .register();

    struct AudioStreamData {
        paused: Arc<AtomicBool>,
        muted: Arc<AtomicBool>,
        sink: PcmSink,
        ready: Rc<RefCell<Option<std::sync::mpsc::SyncSender<Result<(), String>>>>>,
        main_loop: pipewire::main_loop::MainLoopRc,
        format: AudioInfoRaw,
        raw_scratch: Vec<i16>,
        emit_scratch: Vec<i16>,
    }

    let user_data = AudioStreamData {
        paused,
        muted,
        sink,
        ready: ready_slot.clone(),
        main_loop: main_loop.clone(),
        format: AudioInfoRaw::new(),
        raw_scratch: Vec::with_capacity(MIX_CHUNK_FRAMES * AUDIO_CHANNELS as usize),
        emit_scratch: Vec::with_capacity(MIX_CHUNK_FRAMES * AUDIO_CHANNELS as usize),
    };

    let stream_listener = match stream
        .add_local_listener_with_user_data(user_data)
        .state_changed(|_, data, old_state, state| match state {
            StreamState::Streaming => {
                if let Some(tx) = data.ready.borrow_mut().take() {
                    let _ = tx.send(Ok(()));
                }
            }
            StreamState::Paused if matches!(old_state, StreamState::Connecting) => {
                if let Some(tx) = data.ready.borrow_mut().take() {
                    let _ = tx.send(Ok(()));
                }
            }
            StreamState::Error(reason) => {
                if let Some(tx) = data.ready.borrow_mut().take() {
                    let _ = tx.send(Err(format!("PipeWire audio stream failed: {reason}")));
                }
                data.main_loop.quit();
            }
            StreamState::Unconnected if !matches!(old_state, StreamState::Unconnected) => {
                if let Some(tx) = data.ready.borrow_mut().take() {
                    let _ = tx.send(Err("PipeWire audio stream disconnected".into()));
                }
                data.main_loop.quit();
            }
            StreamState::Unconnected | StreamState::Connecting | StreamState::Paused => {}
        })
        .param_changed(|_, data, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != ParamType::Format.as_raw() {
                return;
            }
            if let Ok((MediaType::Audio, MediaSubtype::Raw)) = parse_format(param)
                && data.format.parse(param).is_ok()
                && let Some(tx) = data.ready.borrow_mut().take()
            {
                let _ = tx.send(Ok(()));
            }
        })
        .process(|stream, data| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            if data.paused.load(Ordering::Acquire) {
                return;
            }
            let datas = buffer.datas_mut();
            let Some(chunk_data) = datas.first_mut() else {
                return;
            };
            let size = chunk_data.chunk().size() as usize;
            let offset = chunk_data.chunk().offset() as usize;
            let Some(bytes) = chunk_data.data() else {
                return;
            };
            let end = offset.saturating_add(size).min(bytes.len());
            if offset >= end {
                return;
            }
            let format = match data.format.format() {
                AudioFormat::F32LE => SourceSampleFormat::F32Le,
                _ => SourceSampleFormat::S16Le,
            };
            let channels = match data.format.channels() {
                0 => AUDIO_CHANNELS,
                count => count,
            };
            data.raw_scratch.clear();
            convert_pcm_to_stereo_s16(&bytes[offset..end], format, channels, &mut data.raw_scratch);
            if data.raw_scratch.is_empty() {
                return;
            }
            data.emit_scratch.clear();
            if process_pcm_samples(
                &data.raw_scratch,
                false,
                data.muted.load(Ordering::Acquire),
                &mut data.emit_scratch,
            ) {
                (data.sink)(&data.emit_scratch);
            }
        })
        .register()
    {
        Ok(listener) => listener,
        Err(error) => {
            if let Some(tx) = ready_slot.borrow_mut().take() {
                let _ = tx.send(Err(format!(
                    "could not register PipeWire audio listener: {error}"
                )));
            }
            drop(core_listener);
            return;
        }
    };

    let mut audio_info = AudioInfoRaw::new();
    audio_info.set_format(AudioFormat::S16LE);
    audio_info.set_rate(AUDIO_SAMPLE_RATE);
    audio_info.set_channels(AUDIO_CHANNELS);
    let mut positions = [0_u32; 64];
    positions[0] = pipewire::spa::sys::SPA_AUDIO_CHANNEL_FL;
    positions[1] = pipewire::spa::sys::SPA_AUDIO_CHANNEL_FR;
    audio_info.set_position(positions);

    let obj = spa::pod::Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: audio_info.into(),
    };
    let Ok((encoded, _)) =
        PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(obj))
    else {
        if let Some(tx) = ready_slot.borrow_mut().take() {
            let _ = tx.send(Err("could not encode PipeWire audio format".into()));
        }
        drop(stream_listener);
        drop(core_listener);
        return;
    };
    let bytes = encoded.into_inner();
    let Some(format_pod) = Pod::from_bytes(&bytes) else {
        if let Some(tx) = ready_slot.borrow_mut().take() {
            let _ = tx.send(Err("could not build PipeWire audio format pod".into()));
        }
        drop(stream_listener);
        drop(core_listener);
        return;
    };
    let mut params = [format_pod];
    if let Err(error) = stream.connect(
        Direction::Input,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut params,
    ) {
        if let Some(tx) = ready_slot.borrow_mut().take() {
            let _ = tx.send(Err(format!(
                "could not connect PipeWire audio stream: {error}"
            )));
        }
        drop(stream_listener);
        drop(core_listener);
        return;
    }

    let loop_quit = main_loop.clone();
    let quit_listener = quit_requests.attach(main_loop.loop_(), move |()| loop_quit.quit());
    main_loop.run();

    let _ = stream.disconnect();
    drop(quit_listener);
    drop(stream_listener);
    drop(core_listener);
    drop(stream);
}

#[derive(Default)]
struct QueueInner {
    samples: VecDeque<i16>,
    closed: bool,
    aborted: bool,
}

pub(crate) struct PcmAudioQueue {
    inner: Mutex<QueueInner>,
    changed: Condvar,
    paused: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
}

impl PcmAudioQueue {
    pub(crate) fn new(paused: Arc<AtomicBool>, muted: Arc<AtomicBool>) -> Self {
        Self {
            inner: Mutex::new(QueueInner::default()),
            changed: Condvar::new(),
            paused,
            muted,
        }
    }

    pub(crate) fn push_s16(&self, samples: &[i16]) {
        if samples.is_empty() || self.paused.load(Ordering::Acquire) {
            return;
        }
        let mut prepared = Vec::with_capacity(samples.len());
        if !process_pcm_samples(
            samples,
            false,
            self.muted.load(Ordering::Acquire),
            &mut prepared,
        ) {
            return;
        }
        let mut guard = self.inner.lock().unwrap();
        if guard.closed || guard.aborted {
            return;
        }
        guard.samples.extend(prepared);
        trim_ring(&mut guard.samples);
        self.changed.notify_all();
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        let _guard = self.inner.lock().unwrap();
        self.paused.store(paused, Ordering::Release);
        self.changed.notify_all();
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Release);
    }

    pub(crate) fn clear(&self) {
        self.inner.lock().unwrap().samples.clear();
    }

    pub(crate) fn close(&self) {
        let mut guard = self.inner.lock().unwrap();
        self.paused.store(false, Ordering::Release);
        guard.closed = true;
        self.changed.notify_all();
    }

    pub(crate) fn abort(&self) {
        let mut guard = self.inner.lock().unwrap();
        self.paused.store(false, Ordering::Release);
        guard.aborted = true;
        guard.closed = true;
        guard.samples.clear();
        self.changed.notify_all();
    }
}

enum WriterAction {
    Exit,
    Continue,
    WriteSamples,
    WriteSilence,
}

fn write_leading_silence(
    queue: &PcmAudioQueue,
    stdin: &mut ChildStdin,
    leading_silence_frames: u64,
    silence_chunk: &[u8],
) -> bool {
    let mut remaining_bytes = leading_silence_frames.saturating_mul(AUDIO_BYTES_PER_FRAME as u64);
    while remaining_bytes > 0 {
        if queue.inner.lock().unwrap().aborted {
            return false;
        }
        let step = remaining_bytes.min(silence_chunk.len() as u64) as usize;
        if stdin.write_all(&silence_chunk[..step]).is_err() {
            return false;
        }
        remaining_bytes -= step as u64;
    }
    true
}

fn run_audio_file_writer(
    queue: Arc<PcmAudioQueue>,
    mut stdin: ChildStdin,
    leading_silence_frames: u64,
) {
    let silence_chunk = vec![0_u8; MIX_CHUNK_FRAMES * AUDIO_BYTES_PER_FRAME];
    if !write_leading_silence(&queue, &mut stdin, leading_silence_frames, &silence_chunk) {
        return;
    }
    let mut drained = Vec::new();
    let mut encoded = Vec::new();
    let mut last_emit = Instant::now();
    let mut idle_mode = false;
    let mut next_silence_at = Instant::now();

    loop {
        let action = {
            let mut guard = queue.inner.lock().unwrap();
            while queue.paused.load(Ordering::Acquire) && !guard.closed && !guard.aborted {
                guard = queue.changed.wait(guard).unwrap();
                idle_mode = false;
                last_emit = Instant::now();
            }
            if guard.aborted {
                WriterAction::Exit
            } else if !guard.samples.is_empty() {
                drained.clear();
                drained.extend(guard.samples.drain(..));
                WriterAction::WriteSamples
            } else if guard.closed {
                WriterAction::Exit
            } else if idle_mode {
                let now = Instant::now();
                if now >= next_silence_at {
                    WriterAction::WriteSilence
                } else {
                    let wait = next_silence_at.saturating_duration_since(now);
                    let _ = queue.changed.wait_timeout(guard, wait).unwrap();
                    WriterAction::Continue
                }
            } else {
                let elapsed = last_emit.elapsed();
                if elapsed >= IDLE_SILENCE_THRESHOLD {
                    idle_mode = true;
                    next_silence_at = Instant::now();
                    WriterAction::WriteSilence
                } else {
                    let wait = IDLE_SILENCE_THRESHOLD.saturating_sub(elapsed);
                    let _ = queue.changed.wait_timeout(guard, wait).unwrap();
                    WriterAction::Continue
                }
            }
        };
        match action {
            WriterAction::Exit => break,
            WriterAction::Continue => {}
            WriterAction::WriteSamples => {
                if queue.muted.load(Ordering::Acquire) {
                    drained.fill(0);
                }
                encoded.clear();
                encode_s16_le_bytes(&drained, &mut encoded);
                if stdin.write_all(&encoded).is_err() {
                    break;
                }
                idle_mode = false;
                last_emit = Instant::now();
            }
            WriterAction::WriteSilence => {
                if stdin.write_all(&silence_chunk).is_err() {
                    break;
                }
                next_silence_at += SILENCE_TICK;
                let now = Instant::now();
                if now.saturating_duration_since(next_silence_at) > SILENCE_TICK.saturating_mul(4) {
                    next_silence_at = now + SILENCE_TICK;
                }
            }
        }
    }
    let _ = stdin.flush();
}

pub(crate) struct PipeWireAudioTrack {
    stream: Option<PipeWireAudioStream>,
    target: AudioCaptureTarget,
    paused: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    queue: Arc<PcmAudioQueue>,
    writer_join: Option<JoinHandle<()>>,
    encoder_child: Child,
}

impl PipeWireAudioTrack {
    pub(crate) fn spawn(
        ffmpeg_binary: &Path,
        target: AudioCaptureTarget,
        output_path: &Path,
        initially_paused: bool,
        initially_muted: bool,
        leading_silence_frames: u64,
    ) -> Result<Self, String> {
        let paused = Arc::new(AtomicBool::new(initially_paused));
        let muted = Arc::new(AtomicBool::new(initially_muted));
        let queue = Arc::new(PcmAudioQueue::new(paused.clone(), muted.clone()));
        let sink_queue = queue.clone();
        let sink: PcmSink = Arc::new(move |samples| sink_queue.push_s16(samples));
        let stream =
            PipeWireAudioStream::open(target.clone(), paused.clone(), muted.clone(), sink)?;
        let mut command = Command::new(ffmpeg_binary);
        command
            .args(pcm_aac_args())
            .arg("-y")
            .arg(output_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = crate::child_lifetime::spawn_with_daemon_lifetime(command)
            .map_err(|error| format!("could not spawn AAC encoder for PipeWire audio: {error}"))?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("AAC encoder stdin was unavailable".into());
        };
        let writer_queue = queue.clone();
        let writer_join = std::thread::Builder::new()
            .name("linux-audio-writer".into())
            .spawn(move || run_audio_file_writer(writer_queue, stdin, leading_silence_frames))
            .map_err(|error| {
                let _ = child.kill();
                let _ = child.wait();
                format!("could not spawn audio writer thread: {error}")
            })?;
        Ok(Self {
            stream: Some(stream),
            target,
            paused,
            muted,
            queue,
            writer_join: Some(writer_join),
            encoder_child: child,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test_writer(
        target: AudioCaptureTarget,
        mut child: Child,
        initially_paused: bool,
        initially_muted: bool,
        leading_silence_frames: u64,
    ) -> (Self, Arc<PcmAudioQueue>) {
        let paused = Arc::new(AtomicBool::new(initially_paused));
        let muted = Arc::new(AtomicBool::new(initially_muted));
        let queue = Arc::new(PcmAudioQueue::new(paused.clone(), muted.clone()));
        let stdin = child.stdin.take().expect("test child stdin");
        let writer_queue = queue.clone();
        let writer_join = std::thread::Builder::new()
            .name("linux-audio-writer-test".into())
            .spawn(move || run_audio_file_writer(writer_queue, stdin, leading_silence_frames))
            .expect("spawn test audio writer");
        let track = Self {
            stream: None,
            target,
            paused,
            muted,
            queue: queue.clone(),
            writer_join: Some(writer_join),
            encoder_child: child,
        };
        (track, queue)
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        if let Some(stream) = self.stream.as_ref() {
            stream.set_paused(paused);
        }
        self.queue.set_paused(paused);
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        if let Some(stream) = self.stream.as_ref() {
            stream.set_muted(muted);
        }
        self.queue.set_muted(muted);
    }

    pub(crate) fn replace_device(&mut self, device: Option<&str>) -> Result<(), String> {
        let AudioCaptureTarget::Microphone {
            device: current_device,
        } = &self.target
        else {
            return Ok(());
        };
        let desired = normalized_target_device(device);
        if *current_device == desired && self.stream.is_some() {
            return Ok(());
        }
        let next_target = AudioCaptureTarget::Microphone {
            device: desired.clone(),
        };
        let sink_queue = self.queue.clone();
        let sink: PcmSink = Arc::new(move |samples| sink_queue.push_s16(samples));
        let next_stream = PipeWireAudioStream::open(
            next_target.clone(),
            self.paused.clone(),
            self.muted.clone(),
            sink,
        )?;
        let previous = self.stream.replace(next_stream);
        drop(previous);
        self.queue.clear();
        self.target = next_target;
        Ok(())
    }

    pub(crate) fn request_finalize(&mut self) {
        self.stream = None;
        self.queue.close();
    }

    pub(crate) fn wait_finalized(&mut self) {
        self.request_finalize();
        if let Some(join) = self.writer_join.take() {
            let _ = join.join();
        }
        let _ = ffmpeg::wait_for_exit(&mut self.encoder_child, Duration::from_secs(2));
    }

    pub(crate) fn kill(&mut self) {
        self.stream = None;
        self.queue.abort();
        if !matches!(self.encoder_child.try_wait(), Ok(Some(_))) {
            let _ = self.encoder_child.kill();
            let _ = self.encoder_child.wait();
        }
        if let Some(join) = self.writer_join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for PipeWireAudioTrack {
    fn drop(&mut self) {
        self.kill();
    }
}

fn create_fifo(path: &Path) -> Result<(), String> {
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|error| format!("invalid audio FIFO path: {error}"))?;
    let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
    if rc != 0 {
        return Err(format!(
            "could not create audio FIFO {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn open_fd(path: &Path, flags: libc::c_int) -> Result<OwnedFd, String> {
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|error| format!("invalid audio FIFO path: {error}"))?;
    loop {
        let fd = unsafe { libc::open(c_path.as_ptr(), flags) };
        if fd >= 0 {
            return Ok(unsafe { OwnedFd::from_raw_fd(fd) });
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(format!(
            "could not open audio FIFO {}: {err}",
            path.display()
        ));
    }
}

fn create_wake_pipe() -> Result<(OwnedFd, OwnedFd), String> {
    let mut fds = [0_i32; 2];
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
    if rc != 0 {
        return Err(format!(
            "could not create audio wake pipe: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

fn signal_wake_pipe(write_fd: &OwnedFd) {
    let byte = [1_u8; 1];
    let _ = unsafe {
        libc::write(
            write_fd.as_raw_fd(),
            byte.as_ptr().cast::<libc::c_void>(),
            byte.len(),
        )
    };
}

fn write_all_or_cancel(
    write_fd: &OwnedFd,
    wake_read_fd: &OwnedFd,
    bytes: &[u8],
    stop: &AtomicBool,
) -> bool {
    let mut offset = 0;
    while offset < bytes.len() {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let written = unsafe {
            libc::write(
                write_fd.as_raw_fd(),
                bytes[offset..].as_ptr().cast::<libc::c_void>(),
                bytes.len() - offset,
            )
        };
        if written > 0 {
            offset += written as usize;
            continue;
        }
        if written == 0 {
            return false;
        }
        let err = std::io::Error::last_os_error();
        match err.kind() {
            std::io::ErrorKind::Interrupted => continue,
            std::io::ErrorKind::WouldBlock => {
                let mut poll_fds = [
                    libc::pollfd {
                        fd: write_fd.as_raw_fd(),
                        events: libc::POLLOUT,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: wake_read_fd.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                let rc = unsafe { libc::poll(poll_fds.as_mut_ptr(), 2, -1) };
                if rc < 0 {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return false;
                }
                if poll_fds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                    return false;
                }
                if poll_fds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

fn run_mixer_fifo_writer(
    mixer: Arc<PcmStreamMixer>,
    write_fd: OwnedFd,
    keepalive_fd: OwnedFd,
    wake_read_fd: OwnedFd,
    stop: Arc<AtomicBool>,
) {
    let mut encoded = Vec::with_capacity(MIX_CHUNK_FRAMES * AUDIO_BYTES_PER_FRAME);
    let mut next_tick = Instant::now() + SILENCE_TICK;
    loop {
        if stop.load(Ordering::Acquire) || mixer.is_closed() {
            break;
        }
        if !mixer.wait_for_tick(&mut next_tick, SILENCE_TICK, &stop) {
            break;
        }
        encoded.clear();
        let written_frames = mixer.mix_bytes_le(MIX_CHUNK_FRAMES, &mut encoded);
        if written_frames == 0 {
            continue;
        }
        if !write_all_or_cancel(&write_fd, &wake_read_fd, &encoded, &stop) {
            break;
        }
    }
    drop(write_fd);
    drop(keepalive_fd);
}

fn make_mixer_sink(mixer: Arc<PcmStreamMixer>, channel: MixerChannel) -> PcmSink {
    Arc::new(move |samples| mixer.push_s16(channel, samples))
}

#[cfg(feature = "wayland")]
fn probe_pipewire_available() -> Result<(), String> {
    pipewire::init();
    let main_loop = pipewire::main_loop::MainLoopRc::new(None)
        .map_err(|error| format!("could not create PipeWire main loop: {error}"))?;
    let context = pipewire::context::ContextRc::new(&main_loop, None)
        .map_err(|error| format!("could not create PipeWire context: {error}"))?;
    context
        .connect_rc(None)
        .map_err(|error| format!("could not connect to PipeWire daemon: {error}"))?;
    Ok(())
}

#[cfg(not(feature = "wayland"))]
fn probe_pipewire_available() -> Result<(), String> {
    Err("PipeWire support is not enabled in this build".into())
}

pub(crate) struct DirectAudioPipeline {
    mixer: Arc<PcmStreamMixer>,
    fifo_path: PathBuf,
    paused: Arc<AtomicBool>,
    system_muted: Arc<AtomicBool>,
    mic_muted: Arc<AtomicBool>,
    system_stream: Option<PipeWireAudioStream>,
    mic_stream: Option<PipeWireAudioStream>,
    mic_device: Option<String>,
    stop: Arc<AtomicBool>,
    wake_write: Option<OwnedFd>,
    writer_join: Option<JoinHandle<()>>,
    #[cfg(test)]
    allow_test_toggle_without_pipewire: bool,
}

impl DirectAudioPipeline {
    pub(crate) fn start(
        system_enabled: bool,
        mic_enabled: bool,
        mic_device: Option<&str>,
        fifo_path: PathBuf,
    ) -> Result<Self, String> {
        let requested_any = system_enabled || mic_enabled;
        if !requested_any {
            probe_pipewire_available()?;
        }
        let mixer = Arc::new(PcmStreamMixer::new());
        let paused = Arc::new(AtomicBool::new(false));
        let system_muted = Arc::new(AtomicBool::new(!system_enabled));
        let mic_muted = Arc::new(AtomicBool::new(!mic_enabled));
        mixer.set_muted(MixerChannel::System, !system_enabled);
        mixer.set_muted(MixerChannel::Microphone, !mic_enabled);

        let mut last_error: Option<String> = None;
        let system_stream = if system_enabled {
            match PipeWireAudioStream::open(
                AudioCaptureTarget::SystemLoopback,
                paused.clone(),
                system_muted.clone(),
                make_mixer_sink(mixer.clone(), MixerChannel::System),
            ) {
                Ok(stream) => Some(stream),
                Err(error) => {
                    last_error = Some(error);
                    None
                }
            }
        } else {
            None
        };

        let normalized_mic = normalized_target_device(mic_device);
        let mic_stream = if mic_enabled {
            match PipeWireAudioStream::open(
                AudioCaptureTarget::Microphone {
                    device: normalized_mic.clone(),
                },
                paused.clone(),
                mic_muted.clone(),
                make_mixer_sink(mixer.clone(), MixerChannel::Microphone),
            ) {
                Ok(stream) => Some(stream),
                Err(error) => {
                    last_error = Some(error);
                    None
                }
            }
        } else {
            None
        };

        if requested_any && system_stream.is_none() && mic_stream.is_none() {
            return Err(last_error.unwrap_or_else(|| "PipeWire audio unavailable".into()));
        }

        Self::spawn_fifo_writer(
            mixer,
            fifo_path,
            paused,
            system_muted,
            mic_muted,
            system_stream,
            mic_stream,
            normalized_mic,
        )
    }

    fn spawn_fifo_writer(
        mixer: Arc<PcmStreamMixer>,
        fifo_path: PathBuf,
        paused: Arc<AtomicBool>,
        system_muted: Arc<AtomicBool>,
        mic_muted: Arc<AtomicBool>,
        system_stream: Option<PipeWireAudioStream>,
        mic_stream: Option<PipeWireAudioStream>,
        mic_device: Option<String>,
    ) -> Result<Self, String> {
        let _ = std::fs::remove_file(&fifo_path);
        create_fifo(&fifo_path)?;
        let keepalive_fd = match open_fd(
            &fifo_path,
            libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
        ) {
            Ok(fd) => fd,
            Err(error) => {
                let _ = std::fs::remove_file(&fifo_path);
                return Err(error);
            }
        };
        let write_fd = match open_fd(
            &fifo_path,
            libc::O_WRONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
        ) {
            Ok(fd) => fd,
            Err(error) => {
                let _ = std::fs::remove_file(&fifo_path);
                return Err(error);
            }
        };
        let (wake_read, wake_write) = match create_wake_pipe() {
            Ok(pair) => pair,
            Err(error) => {
                let _ = std::fs::remove_file(&fifo_path);
                return Err(error);
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let thread_mixer = mixer.clone();
        let thread_stop = stop.clone();
        let writer_join = std::thread::Builder::new()
            .name("linux-audio-mixer".into())
            .spawn(move || {
                run_mixer_fifo_writer(thread_mixer, write_fd, keepalive_fd, wake_read, thread_stop)
            })
            .map_err(|error| {
                let _ = std::fs::remove_file(&fifo_path);
                format!("could not spawn audio mixer writer thread: {error}")
            })?;

        Ok(Self {
            mixer,
            fifo_path,
            paused,
            system_muted,
            mic_muted,
            system_stream,
            mic_stream,
            mic_device,
            stop,
            wake_write: Some(wake_write),
            writer_join: Some(writer_join),
            #[cfg(test)]
            allow_test_toggle_without_pipewire: false,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test_fifo(
        fifo_path: PathBuf,
        mixer: Arc<PcmStreamMixer>,
    ) -> Result<Self, String> {
        let paused = Arc::new(AtomicBool::new(mixer.is_paused()));
        let system_muted = Arc::new(AtomicBool::new(mixer.is_muted(MixerChannel::System)));
        let mic_muted = Arc::new(AtomicBool::new(mixer.is_muted(MixerChannel::Microphone)));
        let mut pipeline = Self::spawn_fifo_writer(
            mixer,
            fifo_path,
            paused,
            system_muted,
            mic_muted,
            None,
            None,
            None,
        )?;
        pipeline.allow_test_toggle_without_pipewire = true;
        Ok(pipeline)
    }

    #[cfg(test)]
    pub(crate) fn for_test_idle_fifo(
        fifo_path: PathBuf,
        mixer: Arc<PcmStreamMixer>,
    ) -> Result<Self, String> {
        mixer.set_muted(MixerChannel::System, true);
        mixer.set_muted(MixerChannel::Microphone, true);
        Self::for_test_fifo(fifo_path, mixer)
    }

    fn allows_test_toggle(&self) -> bool {
        #[cfg(test)]
        {
            self.allow_test_toggle_without_pipewire
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    pub(crate) fn fifo_path(&self) -> &Path {
        &self.fifo_path
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
        if let Some(stream) = self.system_stream.as_ref() {
            stream.set_paused(paused);
        }
        if let Some(stream) = self.mic_stream.as_ref() {
            stream.set_paused(paused);
        }
        self.mixer.set_paused(paused);
    }

    pub(crate) fn set_system_audio(&mut self, enabled: bool) -> Result<(), String> {
        if !enabled {
            self.system_muted.store(true, Ordering::Release);
            if let Some(stream) = self.system_stream.as_ref() {
                stream.set_muted(true);
            }
            self.mixer.set_muted(MixerChannel::System, true);
            return Ok(());
        }
        if self.system_stream.is_none() && !self.allows_test_toggle() {
            let stream = PipeWireAudioStream::open(
                AudioCaptureTarget::SystemLoopback,
                self.paused.clone(),
                self.system_muted.clone(),
                make_mixer_sink(self.mixer.clone(), MixerChannel::System),
            )?;
            self.system_stream = Some(stream);
        }
        self.system_muted.store(false, Ordering::Release);
        if let Some(stream) = self.system_stream.as_ref() {
            stream.set_muted(false);
        }
        self.mixer.set_muted(MixerChannel::System, false);
        Ok(())
    }

    pub(crate) fn set_microphone(
        &mut self,
        enabled: bool,
        device: Option<&str>,
    ) -> Result<(), String> {
        let desired = match device {
            Some(raw) => normalized_target_device(Some(raw)),
            None => self.mic_device.clone(),
        };
        if !enabled {
            self.mic_muted.store(true, Ordering::Release);
            if let Some(stream) = self.mic_stream.as_ref() {
                stream.set_muted(true);
            }
            self.mixer.set_muted(MixerChannel::Microphone, true);
            if device.is_some() && self.mic_device != desired {
                self.mic_stream = None;
                self.mic_device = desired;
            }
            return Ok(());
        }
        let needs_reopen = self.mic_stream.is_none() || self.mic_device != desired;
        if needs_reopen && self.allows_test_toggle() {
            self.mic_device = desired;
        } else if needs_reopen {
            let stream = PipeWireAudioStream::open(
                AudioCaptureTarget::Microphone {
                    device: desired.clone(),
                },
                self.paused.clone(),
                self.mic_muted.clone(),
                make_mixer_sink(self.mixer.clone(), MixerChannel::Microphone),
            )?;
            let previous = self.mic_stream.replace(stream);
            drop(previous);
            self.mixer.clear_channel(MixerChannel::Microphone);
            self.mic_device = desired;
        }
        self.mic_muted.store(false, Ordering::Release);
        if let Some(stream) = self.mic_stream.as_ref() {
            stream.set_muted(false);
        }
        self.mixer.set_muted(MixerChannel::Microphone, false);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn is_system_muted(&self) -> bool {
        self.mixer.is_muted(MixerChannel::System)
    }

    #[cfg(test)]
    pub(crate) fn is_microphone_muted(&self) -> bool {
        self.mixer.is_muted(MixerChannel::Microphone)
    }

    #[cfg(test)]
    pub(crate) fn is_paused(&self) -> bool {
        self.mixer.is_paused()
    }

    #[cfg(test)]
    pub(crate) fn microphone_device(&self) -> Option<&str> {
        self.mic_device.as_deref()
    }

    pub(crate) fn request_finalize(&mut self) {
        self.system_stream = None;
        self.mic_stream = None;
        self.stop.store(true, Ordering::Release);
        self.mixer.close();
        if let Some(wake) = self.wake_write.take() {
            signal_wake_pipe(&wake);
        }
    }

    pub(crate) fn wait_finalized(&mut self) {
        self.request_finalize();
        if let Some(join) = self.writer_join.take() {
            let _ = join.join();
        }
        let _ = std::fs::remove_file(&self.fifo_path);
    }

    pub(crate) fn abort(&mut self) {
        self.wait_finalized();
    }
}

impl Drop for DirectAudioPipeline {
    fn drop(&mut self) {
        self.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn unique_temp_path(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("poratake-{label}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn process_pcm_samples_skips_when_paused_and_emits_silence_when_muted() {
        let input = [1200_i16, -2400, 3600, -4800];
        let mut out = Vec::new();

        assert!(!process_pcm_samples(&input, true, false, &mut out));
        assert!(out.is_empty());

        assert!(!process_pcm_samples(&input, true, true, &mut out));
        assert!(out.is_empty());

        assert!(process_pcm_samples(&input, false, true, &mut out));
        assert_eq!(out, vec![0, 0, 0, 0]);

        out.clear();
        assert!(process_pcm_samples(&input, false, false, &mut out));
        assert_eq!(out, input);
    }

    #[test]
    fn convert_pcm_handles_stereo_mono_and_f32_inputs() {
        let mut out = Vec::new();
        let stereo_s16: Vec<u8> = [100_i16, -200, 300, -400]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        convert_pcm_to_stereo_s16(&stereo_s16, SourceSampleFormat::S16Le, 2, &mut out);
        assert_eq!(out, vec![100, -200, 300, -400]);

        out.clear();
        let mono_s16: Vec<u8> = [512_i16, -1024]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        convert_pcm_to_stereo_s16(&mono_s16, SourceSampleFormat::S16Le, 1, &mut out);
        assert_eq!(out, vec![512, 512, -1024, -1024]);

        out.clear();
        let stereo_f32: Vec<u8> = [1.0_f32, -1.0_f32, 0.5_f32, f32::NAN]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        convert_pcm_to_stereo_s16(&stereo_f32, SourceSampleFormat::F32Le, 2, &mut out);
        assert_eq!(out, vec![i16::MAX, -i16::MAX, 16384, 0]);
    }

    #[test]
    fn mixer_performs_saturating_mix_and_honors_mute_and_pause() {
        let mixer = PcmStreamMixer::new();
        mixer.push_s16(MixerChannel::System, &[20_000, -25_000, 1_000, -1_000]);
        mixer.push_s16(MixerChannel::Microphone, &[20_000, -20_000, 500, 250]);

        let mut mixed = Vec::new();
        assert_eq!(mixer.mix_samples(4, &mut mixed), 4);
        assert_eq!(mixed, vec![i16::MAX, i16::MIN, 1_500, -750]);

        mixer.push_s16(MixerChannel::System, &[4_000, -4_000]);
        mixer.push_s16(MixerChannel::Microphone, &[600, -600]);
        mixer.set_muted(MixerChannel::System, true);
        mixed.clear();
        assert_eq!(mixer.mix_samples(2, &mut mixed), 2);
        assert_eq!(mixed, vec![600, -600]);

        mixer.set_muted(MixerChannel::Microphone, true);
        mixer.push_s16(MixerChannel::System, &[9_000, 9_000]);
        mixer.push_s16(MixerChannel::Microphone, &[9_000, 9_000]);
        mixed.clear();
        assert_eq!(mixer.mix_samples(2, &mut mixed), 2);
        assert_eq!(mixed, vec![0, 0]);

        mixer.set_muted(MixerChannel::System, false);
        mixer.set_muted(MixerChannel::Microphone, false);
        mixer.set_paused(true);
        mixer.push_s16(MixerChannel::System, &[1_234, 5_678]);
        assert_eq!(mixer.queued_samples(MixerChannel::System), 0);
        mixed.clear();
        assert_eq!(mixer.mix_samples(2, &mut mixed), 0);
        assert!(mixed.is_empty());

        mixer.set_paused(false);
        mixer.push_s16(MixerChannel::System, &[1_234, 5_678]);
        mixed.clear();
        assert_eq!(mixer.mix_samples(2, &mut mixed), 2);
        assert_eq!(mixed, vec![1_234, 5_678]);
    }

    #[test]
    fn pcm_audio_queue_emits_zeroed_silence_on_mute_and_skips_on_pause() {
        let paused = Arc::new(AtomicBool::new(false));
        let muted = Arc::new(AtomicBool::new(false));
        let queue = PcmAudioQueue::new(paused, muted);

        queue.push_s16(&[100, -100]);
        queue.set_muted(true);
        queue.push_s16(&[500, -500, 750, -750]);
        queue.set_paused(true);
        queue.push_s16(&[999, -999]);
        queue.set_paused(false);
        queue.set_muted(false);
        queue.push_s16(&[300, -300]);

        let drained: Vec<i16> = queue.inner.lock().unwrap().samples.drain(..).collect();
        assert_eq!(drained, vec![100, -100, 0, 0, 0, 0, 300, -300]);
    }

    #[test]
    fn audio_track_writer_emits_leading_silence_mutes_pauses_and_finalizes_cleanly() {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cat sink");
        let mut stdout = child.stdout.take().expect("cat stdout");
        let (mut track, queue) = PipeWireAudioTrack::for_test_writer(
            AudioCaptureTarget::SystemLoopback,
            child,
            false,
            false,
            4,
        );
        queue.push_s16(&[100, -100, 200, -200]);
        track.set_muted(true);
        queue.push_s16(&[500, -500]);
        track.set_paused(true);
        queue.push_s16(&[999, -999]);
        track.set_paused(false);
        track.set_muted(false);
        queue.push_s16(&[300, -300]);
        track.request_finalize();
        let mut captured = Vec::new();
        stdout.read_to_end(&mut captured).expect("read cat output");
        track.wait_finalized();

        let samples: Vec<i16> = captured
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| i16::from_le_bytes(pair))
            .collect();
        assert!(samples.len() >= 16);
        assert_eq!(&samples[..8], &[0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(
            samples.windows(2).any(|pair| pair == [300, -300]),
            "expected unmuted post-resume samples in {samples:?}"
        );
        assert!(
            !samples.windows(2).any(|pair| pair == [999, -999]),
            "paused samples must never be emitted: {samples:?}"
        );
    }

    #[test]
    fn replace_device_preserves_existing_stream_and_target_when_reopen_fails() {
        let child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cat sink");
        let (mut track, _queue) = PipeWireAudioTrack::for_test_writer(
            AudioCaptureTarget::Microphone {
                device: Some("old-mic".into()),
            },
            child,
            false,
            false,
            0,
        );
        #[cfg(feature = "wayland")]
        let placeholder_stream = {
            let (quit, _rx) = pipewire::channel::channel::<()>();
            PipeWireAudioStream {
                quit,
                thread: None,
                paused: track.paused.clone(),
                muted: track.muted.clone(),
            }
        };
        #[cfg(not(feature = "wayland"))]
        let placeholder_stream = PipeWireAudioStream {
            paused: track.paused.clone(),
            muted: track.muted.clone(),
        };
        track.stream = Some(placeholder_stream);

        assert!(track.replace_device(Some("old-mic")).is_ok());
        assert!(track.replace_device(Some("nonexistent-mic")).is_err());
        assert!(track.stream.is_some());
        assert_eq!(
            track.target,
            AudioCaptureTarget::Microphone {
                device: Some("old-mic".into()),
            }
        );
        track.kill();
    }

    fn spawn_fifo_chunk_reader(
        path: PathBuf,
    ) -> (std::sync::mpsc::Receiver<Vec<u8>>, JoinHandle<()>) {
        let (chunk_tx, chunk_rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut file = std::fs::File::open(&path).expect("open fifo for read");
            loop {
                let mut chunk = vec![0_u8; MIX_CHUNK_FRAMES * AUDIO_BYTES_PER_FRAME];
                if file.read_exact(&mut chunk).is_err() {
                    break;
                }
                if chunk_tx.send(chunk).is_err() {
                    break;
                }
            }
        });
        (chunk_rx, reader)
    }

    fn decode_s16_chunk(bytes: &[u8]) -> Vec<i16> {
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| i16::from_le_bytes(pair))
            .collect()
    }

    fn recv_chunk_with_sample(
        chunks: &std::sync::mpsc::Receiver<Vec<u8>>,
        expected: i16,
    ) -> Vec<i16> {
        for _ in 0..50 {
            let chunk = chunks
                .recv_timeout(Duration::from_secs(2))
                .expect("fifo emitted chunk");
            let samples = decode_s16_chunk(&chunk);
            if samples.iter().any(|&sample| sample == expected) {
                return samples;
            }
        }
        panic!("fifo did not emit expected sample {expected}");
    }

    #[test]
    fn direct_audio_fifo_mixes_live_streams_and_closes_cleanly_with_or_without_reader() {
        let fifo_path = unique_temp_path("direct-fifo");
        let mixer = Arc::new(PcmStreamMixer::new());
        let sys_chunk = vec![1_000_i16; MIX_CHUNK_FRAMES * AUDIO_CHANNELS as usize];
        let mic_chunk = vec![500_i16; MIX_CHUNK_FRAMES * AUDIO_CHANNELS as usize];
        mixer.push_s16(MixerChannel::System, &sys_chunk);
        mixer.push_s16(MixerChannel::Microphone, &mic_chunk);

        let mut pipeline =
            DirectAudioPipeline::for_test_fifo(fifo_path.clone(), mixer).expect("fifo");
        let (chunks, reader) = spawn_fifo_chunk_reader(fifo_path.clone());
        let first_chunk = chunks
            .recv_timeout(Duration::from_secs(2))
            .expect("reader received mixed chunk");
        pipeline.request_finalize();
        drop(chunks);
        reader.join().expect("reader thread");
        pipeline.wait_finalized();

        let first_samples = decode_s16_chunk(&first_chunk);
        assert_eq!(
            first_samples.len(),
            MIX_CHUNK_FRAMES * AUDIO_CHANNELS as usize
        );
        assert!(first_samples.iter().all(|&sample| sample == 1_500));
        assert!(!fifo_path.exists());

        let orphan_fifo = unique_temp_path("direct-orphan-fifo");
        let orphan_mixer = Arc::new(PcmStreamMixer::new());
        let mut orphan_pipeline =
            DirectAudioPipeline::for_test_fifo(orphan_fifo.clone(), orphan_mixer)
                .expect("orphan fifo");
        orphan_pipeline.abort();
        assert!(!orphan_fifo.exists());
    }

    #[test]
    fn direct_audio_pipeline_starts_idle_when_both_sources_start_off_and_toggles_mute_flags() {
        let probe_fifo = unique_temp_path("direct-idle-probe");
        let probe_result = DirectAudioPipeline::start(false, false, None, probe_fifo.clone());
        #[cfg(not(feature = "wayland"))]
        assert!(probe_result.is_err());
        if let Ok(mut pipeline) = probe_result {
            assert!(pipeline.is_system_muted());
            assert!(pipeline.is_microphone_muted());
            pipeline.abort();
        }
        assert!(!probe_fifo.exists());

        let fifo_path = unique_temp_path("direct-idle-start");
        let mixer = Arc::new(PcmStreamMixer::new());
        let mut pipeline =
            DirectAudioPipeline::for_test_idle_fifo(fifo_path.clone(), mixer.clone())
                .expect("idle fifo");
        assert!(pipeline.is_system_muted());
        assert!(pipeline.is_microphone_muted());

        let (chunks, reader) = spawn_fifo_chunk_reader(fifo_path.clone());
        let first_chunk = chunks
            .recv_timeout(Duration::from_secs(2))
            .expect("reader received silent chunk");
        assert!(first_chunk.iter().all(|&byte| byte == 0));

        pipeline.set_system_audio(true).expect("enable system");
        assert!(!pipeline.is_system_muted());
        mixer.push_s16(
            MixerChannel::System,
            &vec![1_200_i16; MIX_CHUNK_FRAMES * AUDIO_CHANNELS as usize],
        );
        let sys_samples = recv_chunk_with_sample(&chunks, 1_200);
        assert!(sys_samples.iter().any(|&sample| sample == 1_200));

        pipeline.set_system_audio(false).expect("mute system");
        assert!(pipeline.is_system_muted());

        pipeline
            .set_microphone(true, Some("usb-mic"))
            .expect("enable microphone");
        assert!(!pipeline.is_microphone_muted());
        assert_eq!(pipeline.microphone_device(), Some("usb-mic"));
        mixer.push_s16(
            MixerChannel::Microphone,
            &vec![800_i16; MIX_CHUNK_FRAMES * AUDIO_CHANNELS as usize],
        );
        let mic_samples = recv_chunk_with_sample(&chunks, 800);
        assert!(mic_samples.iter().any(|&sample| sample == 800));

        pipeline
            .set_microphone(false, None)
            .expect("mute microphone");
        assert!(pipeline.is_microphone_muted());

        pipeline.request_finalize();
        drop(chunks);
        reader.join().expect("reader thread");
        pipeline.wait_finalized();
        assert!(!fifo_path.exists());
    }

    #[test]
    fn normalized_target_device_filters_empty_and_default() {
        assert_eq!(normalized_target_device(None), None);
        assert_eq!(normalized_target_device(Some("")), None);
        assert_eq!(normalized_target_device(Some("   ")), None);
        assert_eq!(normalized_target_device(Some("default")), None);
        assert_eq!(normalized_target_device(Some(" DEFAULT ")), None);
        assert_eq!(
            normalized_target_device(Some(" alsa_input.usb-mic ")),
            Some("alsa_input.usb-mic".into())
        );
    }

    #[test]
    fn pipewire_stream_pause_and_mute_flags_update_atomically() {
        let paused = Arc::new(AtomicBool::new(false));
        let muted = Arc::new(AtomicBool::new(false));
        #[cfg(feature = "wayland")]
        let stream = {
            let (quit, _rx) = pipewire::channel::channel::<()>();
            PipeWireAudioStream {
                quit,
                thread: None,
                paused: paused.clone(),
                muted: muted.clone(),
            }
        };
        #[cfg(not(feature = "wayland"))]
        let stream = PipeWireAudioStream {
            paused: paused.clone(),
            muted: muted.clone(),
        };
        stream.set_paused(true);
        stream.set_muted(true);
        assert!(paused.load(Ordering::Acquire));
        assert!(muted.load(Ordering::Acquire));
        stream.set_paused(false);
        stream.set_muted(false);
        assert!(!paused.load(Ordering::Acquire));
        assert!(!muted.load(Ordering::Acquire));
    }
}
