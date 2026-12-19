use std::io::Cursor;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use image::RgbaImage;
use pipewire::context::ContextRc;
use pipewire::core::CoreRc;
use pipewire::main_loop::MainLoopRc;
use pipewire::properties::properties;
use pipewire::spa::buffer::{ChunkFlags, Data, DataType};
use pipewire::spa::param::ParamType;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::format_utils::parse_format;
use pipewire::spa::param::video::{VideoFormat, VideoInfoRaw};
use pipewire::spa::pod::deserialize::PodDeserializer;
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{
    ChoiceValue, Object, Pod, Property, PropertyFlags, Value, object, property,
};
use pipewire::spa::sys::{
    SPA_DATA_DmaBuf, SPA_DATA_MemFd, SPA_DATA_MemPtr, SPA_FORMAT_VIDEO_modifier, SPA_META_Cursor,
    SPA_PARAM_BUFFERS_dataType, SPA_PARAM_META_size, SPA_PARAM_META_type,
    SPA_POD_PROP_FLAG_DONT_FIXATE, SPA_POD_PROP_FLAG_MANDATORY, SPA_VIDEO_FLAG_MODIFIER,
    SPA_VIDEO_FLAG_MODIFIER_FIXATION_REQUIRED, spa_meta_bitmap, spa_meta_cursor,
};
use pipewire::spa::utils::{
    Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Id, Rectangle, SpaTypes,
};
use pipewire::stream::{Stream, StreamFlags, StreamListener, StreamRc, StreamState};

use super::dmabuf::{
    DRM_FORMAT_MOD_INVALID, DmaBufImporter, DmaBufPlane, drm_fourcc_from_video_format,
};
use super::error::ScreencastError;
use super::frames::{CapturedFrame, FrameSlot, FrameWaitError};
use super::pixels::{PixelFormat, PlaneLayout, pack_rgba};
use super::source::StreamInfo;

const STREAM_NAME: &str = "poratake-screencast";
const DEFAULT_SIZE: Rectangle = Rectangle {
    width: 1920,
    height: 1080,
};
const MAX_DIMENSION: u32 = 32_768;
const MAX_DMABUF_PLANES: usize = 4;
const OFFERED_VIDEO_FORMATS: [VideoFormat; 4] = [
    VideoFormat::BGRx,
    VideoFormat::BGRA,
    VideoFormat::RGBx,
    VideoFormat::RGBA,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NegotiatedFormat {
    pixels: PixelFormat,
    drm_fourcc: u32,
    width: u32,
    height: u32,
    modifier: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParsedFormat {
    FixationRequired {
        video_format: VideoFormat,
        modifier: u64,
    },
    Ready(NegotiatedFormat),
}

pub type CursorSink = Arc<dyn Fn(i32, i32) + Send + Sync>;

struct StreamData {
    frames: Arc<FrameSlot>,
    format: Option<NegotiatedFormat>,
    cursor_sink: Option<CursorSink>,
    frame_rate: u32,
    dmabuf: DmaBufImporter,
}

pub struct PipeWireStream {
    frames: Arc<FrameSlot>,
    quit: pipewire::channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl PipeWireStream {
    pub fn connect_with_cursor(
        remote: OwnedFd,
        node_id: u32,
        frame_rate: u32,
        cursor_sink: Option<CursorSink>,
    ) -> Result<Self, ScreencastError> {
        let frames = Arc::new(FrameSlot::default());
        let (quit, quit_requests) = pipewire::channel::channel::<()>();
        let (ready, connected) = sync_channel(1);
        let loop_frames = frames.clone();
        let thread = std::thread::Builder::new()
            .name("linux-screencast".into())
            .spawn(move || {
                run_loop(
                    remote,
                    StreamTarget {
                        node_id,
                        frame_rate,
                    },
                    loop_frames,
                    cursor_sink,
                    quit_requests,
                    ready,
                )
            })
            .map_err(|error| {
                ScreencastError::Stream(format!("could not start the PipeWire thread: {error}"))
            })?;
        let outcome = connected.recv().unwrap_or_else(|_| {
            Err(ScreencastError::Stream(
                "the PipeWire thread stopped before connecting".into(),
            ))
        });
        match outcome {
            Ok(()) => Ok(Self {
                frames,
                quit,
                thread: Some(thread),
            }),
            Err(error) => {
                let _ = thread.join();
                Err(error)
            }
        }
    }

    pub fn frames(&self) -> &FrameSlot {
        &self.frames
    }
}

impl Drop for PipeWireStream {
    fn drop(&mut self) {
        if self.quit.send(()).is_err() {
            eprintln!("[screencast] could not signal the PipeWire thread to stop");
        }
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("[screencast] the PipeWire thread panicked");
        }
        self.frames.end("the screen capture stream was stopped");
    }
}

#[derive(Clone, Copy)]
struct StreamTarget {
    node_id: u32,
    frame_rate: u32,
}

pub fn capture_streams_once(
    remote: OwnedFd,
    streams: &[StreamInfo],
    frame_rate: u32,
    deadline: Instant,
) -> Result<Vec<(StreamInfo, CapturedFrame)>, ScreencastError> {
    if streams.is_empty() {
        return Ok(Vec::new());
    }
    pipewire::init();
    let main_loop = MainLoopRc::new(None).map_err(pipewire_error("create the PipeWire loop"))?;
    let context =
        ContextRc::new(&main_loop, None).map_err(pipewire_error("create the PipeWire context"))?;
    let core = context
        .connect_fd_rc(remote, None)
        .map_err(pipewire_error("connect to the portal's PipeWire remote"))?;

    let mut entries = Vec::with_capacity(streams.len());
    for &info in streams {
        let frames = Arc::new(FrameSlot::default());
        let attached = match attach_stream(&core, info.node_id, frame_rate, frames.clone(), None) {
            Ok(attached) => attached,
            Err(error) => {
                disconnect_streams(&entries);
                return Err(error);
            }
        };
        entries.push((info, frames, attached));
    }

    let mut collected: Vec<Option<Arc<CapturedFrame>>> = vec![None; entries.len()];
    loop {
        let mut all_ready = true;
        for (index, (_, frames, _)) in entries.iter().enumerate() {
            if collected[index].is_some() {
                continue;
            }
            match frames.wait_newer(0, Instant::now()) {
                Ok(frame) => collected[index] = Some(frame),
                Err(FrameWaitError::Ended(reason)) => {
                    disconnect_streams(&entries);
                    return Err(ScreencastError::Stream(reason));
                }
                Err(FrameWaitError::TimedOut) => {
                    all_ready = false;
                }
            }
        }
        if all_ready {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            disconnect_streams(&entries);
            return Err(ScreencastError::Stream(
                "the compositor sent no frame in time".into(),
            ));
        }
        main_loop
            .loop_()
            .iterate(remaining.min(Duration::from_millis(100)));
    }

    disconnect_streams(&entries);
    let infos: Vec<StreamInfo> = entries.iter().map(|(info, _, _)| *info).collect();
    drop(entries);
    Ok(infos
        .into_iter()
        .zip(collected)
        .map(|(info, frame)| {
            let arc = frame.expect("all slots populated before loop exit");
            let owned = Arc::try_unwrap(arc).unwrap_or_else(|shared| CapturedFrame {
                image: shared.image.clone(),
                sequence: shared.sequence,
            });
            (info, owned)
        })
        .collect())
}

struct AttachedStream {
    _listener: StreamListener<StreamData>,
    stream: StreamRc,
}

fn disconnect_streams(entries: &[(StreamInfo, Arc<FrameSlot>, AttachedStream)]) {
    for (_, _, attached) in entries {
        let _ = attached.stream.disconnect();
    }
}

fn attach_stream(
    core: &CoreRc,
    node_id: u32,
    frame_rate: u32,
    frames: Arc<FrameSlot>,
    cursor_sink: Option<CursorSink>,
) -> Result<AttachedStream, ScreencastError> {
    let dmabuf = DmaBufImporter::new();
    let offers = format_offers(frame_rate, &dmabuf);
    let encoded_offers = serialize_all(&offers)?;
    let mut params = pods(&encoded_offers)?;
    let stream = StreamRc::new(
        core.clone(),
        STREAM_NAME,
        properties! {
            *pipewire::keys::MEDIA_TYPE => "Video",
            *pipewire::keys::MEDIA_CATEGORY => "Capture",
            *pipewire::keys::MEDIA_ROLE => "Screen",
        },
    )
    .map_err(pipewire_error("create the PipeWire stream"))?;
    let listener = stream
        .add_local_listener_with_user_data(StreamData {
            frames,
            format: None,
            cursor_sink,
            frame_rate,
            dmabuf,
        })
        .state_changed(on_state_changed)
        .param_changed(on_param_changed)
        .process(on_process)
        .register()
        .map_err(pipewire_error("listen to the PipeWire stream"))?;
    stream
        .connect(
            Direction::Input,
            Some(node_id),
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(pipewire_error("connect the PipeWire stream"))?;
    Ok(AttachedStream {
        _listener: listener,
        stream,
    })
}

fn run_loop(
    remote: OwnedFd,
    target: StreamTarget,
    frames: Arc<FrameSlot>,
    cursor_sink: Option<CursorSink>,
    quit_requests: pipewire::channel::Receiver<()>,
    ready: SyncSender<Result<(), ScreencastError>>,
) {
    pipewire::init();
    let main_loop = match MainLoopRc::new(None).map_err(pipewire_error("create the PipeWire loop"))
    {
        Ok(main_loop) => main_loop,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let context = match ContextRc::new(&main_loop, None)
        .map_err(pipewire_error("create the PipeWire context"))
    {
        Ok(context) => context,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let core = match context
        .connect_fd_rc(remote, None)
        .map_err(pipewire_error("connect to the portal's PipeWire remote"))
    {
        Ok(core) => core,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let _attached = match attach_stream(
        &core,
        target.node_id,
        target.frame_rate,
        frames.clone(),
        cursor_sink,
    ) {
        Ok(attached) => attached,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };

    let loop_quit = main_loop.clone();
    let _quit = quit_requests.attach(main_loop.loop_(), move |()| loop_quit.quit());
    if ready.send(Ok(())).is_err() {
        return;
    }
    main_loop.run();
    frames.end("the screen capture stream was stopped");
}

fn on_state_changed(_: &Stream, data: &mut StreamData, _: StreamState, state: StreamState) {
    match state {
        StreamState::Error(reason) => data
            .frames
            .end(format!("the screen capture stream failed: {reason}")),
        StreamState::Unconnected => data.frames.end("the shared screen is no longer available"),
        StreamState::Connecting | StreamState::Paused | StreamState::Streaming => {}
    }
}

fn on_param_changed(stream: &Stream, data: &mut StreamData, id: u32, param: Option<&Pod>) {
    let Some(param) = param else {
        return;
    };
    if id != ParamType::Format.as_raw() {
        return;
    }
    match parse_negotiated_format(param) {
        Ok(ParsedFormat::FixationRequired {
            video_format,
            modifier,
        }) => {
            if let Err(error) =
                fixate_modifier_format(stream, data.frame_rate, video_format, modifier)
            {
                data.frames.end(error.to_string());
            }
        }
        Ok(ParsedFormat::Ready(format)) => {
            let allow_dmabuf = format.modifier.is_some() || data.dmabuf.has_egl();
            let negotiate_cursor = data.cursor_sink.is_some();
            match request_stream_params(stream, allow_dmabuf, negotiate_cursor) {
                Ok(()) => data.format = Some(format),
                Err(error) => data.frames.end(error.to_string()),
            }
        }
        Err(error) => data.frames.end(error.to_string()),
    }
}

struct RawBufferGuard<'a> {
    stream: &'a Stream,
    raw: *mut pipewire::sys::pw_buffer,
}

impl Drop for RawBufferGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            self.stream.queue_raw_buffer(self.raw);
        }
    }
}

fn on_process(stream: &Stream, data: &mut StreamData) {
    let Some(format) = data.format else {
        return;
    };
    let Some(guard) = latest_raw_buffer(stream) else {
        return;
    };
    if let Some(sink) = data.cursor_sink.as_ref()
        && let Some((x, y)) = unsafe { extract_cursor_position(guard.raw) }
    {
        sink(x, y);
    }
    match copy_frame(guard.raw, format, &mut data.dmabuf) {
        Ok(Some(image)) => data.frames.publish(image),
        Ok(None) => {}
        Err(error) => data.frames.end(error.to_string()),
    }
}

fn latest_raw_buffer(stream: &Stream) -> Option<RawBufferGuard<'_>> {
    let mut latest = unsafe { stream.dequeue_raw_buffer() };
    if latest.is_null() {
        return None;
    }
    loop {
        let newer = unsafe { stream.dequeue_raw_buffer() };
        if newer.is_null() {
            break;
        }
        unsafe {
            stream.queue_raw_buffer(latest);
        }
        latest = newer;
    }
    Some(RawBufferGuard {
        stream,
        raw: latest,
    })
}

unsafe fn extract_cursor_position(raw: *mut pipewire::sys::pw_buffer) -> Option<(i32, i32)> {
    if raw.is_null() {
        return None;
    }
    let spa_buf = unsafe { (*raw).buffer };
    if spa_buf.is_null() {
        return None;
    }
    let n_metas = unsafe { (*spa_buf).n_metas as usize };
    let metas_ptr = unsafe { (*spa_buf).metas };
    if n_metas == 0 || metas_ptr.is_null() {
        return None;
    }
    let metas = unsafe { std::slice::from_raw_parts(metas_ptr, n_metas) };
    for meta in metas {
        if meta.type_ != SPA_META_Cursor
            || (meta.size as usize) < std::mem::size_of::<spa_meta_cursor>()
            || meta.data.is_null()
        {
            continue;
        }
        let cursor = unsafe { &*(meta.data as *const spa_meta_cursor) };
        if cursor.id != 0 {
            return Some((cursor.position.x, cursor.position.y));
        }
    }
    None
}

fn copy_frame(
    raw: *mut pipewire::sys::pw_buffer,
    format: NegotiatedFormat,
    dmabuf: &mut DmaBufImporter,
) -> Result<Option<RgbaImage>, ScreencastError> {
    if raw.is_null() {
        return Ok(None);
    }
    let spa_buf = unsafe { (*raw).buffer };
    if spa_buf.is_null() {
        return Ok(None);
    }
    let n_datas = unsafe { (*spa_buf).n_datas as usize };
    let datas_ptr = unsafe { (*spa_buf).datas };
    if n_datas == 0 || datas_ptr.is_null() {
        return Ok(None);
    }
    let datas = unsafe { std::slice::from_raw_parts_mut(datas_ptr as *mut Data, n_datas) };
    let Some(first) = datas.first() else {
        return Ok(None);
    };
    match first.type_() {
        DataType::DmaBuf => copy_dmabuf_frame(datas, format, dmabuf),
        DataType::MemPtr | DataType::MemFd => copy_shm_frame(&mut datas[0], format),
        other => Err(ScreencastError::Stream(format!(
            "the compositor sent an unsupported {other:?} buffer"
        ))),
    }
}

fn copy_dmabuf_frame(
    datas: &[Data],
    format: NegotiatedFormat,
    dmabuf: &mut DmaBufImporter,
) -> Result<Option<RgbaImage>, ScreencastError> {
    let first_chunk = datas[0].chunk();
    if first_chunk.size() == 0 || first_chunk.flags().contains(ChunkFlags::CORRUPTED) {
        return Ok(None);
    }
    let mut planes = Vec::with_capacity(datas.len().min(MAX_DMABUF_PLANES));
    for data in datas.iter().take(MAX_DMABUF_PLANES) {
        if data.type_() != DataType::DmaBuf {
            continue;
        }
        let fd = data.fd();
        if fd < 0 {
            return Ok(None);
        }
        let chunk = data.chunk();
        if chunk.flags().contains(ChunkFlags::CORRUPTED) {
            return Ok(None);
        }
        let stride = match chunk.stride() {
            0 => format.width.saturating_mul(4),
            stride if stride > 0 => stride as u32,
            stride => {
                return Err(ScreencastError::Stream(format!(
                    "the compositor sent a DMA-BUF frame with negative stride {stride}"
                )));
            }
        };
        planes.push(DmaBufPlane {
            fd,
            stride,
            offset: chunk.offset(),
        });
    }
    if planes.is_empty() {
        return Ok(None);
    }
    let modifier = format.modifier.unwrap_or(DRM_FORMAT_MOD_INVALID);
    let mut pixels = Vec::new();
    let imported = match planes.as_slice() {
        [plane] => dmabuf.import_to_rgba(
            plane.fd,
            format.width,
            format.height,
            plane.stride,
            plane.offset,
            format.drm_fourcc,
            modifier,
            &mut pixels,
        ),
        multi => dmabuf.import_planes_to_rgba(
            multi,
            format.width,
            format.height,
            format.drm_fourcc,
            modifier,
            &mut pixels,
        ),
    };
    if !imported {
        return Ok(None);
    }
    RgbaImage::from_raw(format.width, format.height, pixels)
        .map(Some)
        .ok_or_else(|| ScreencastError::Stream("the converted frame was incomplete".into()))
}

fn copy_shm_frame(
    data: &mut Data,
    format: NegotiatedFormat,
) -> Result<Option<RgbaImage>, ScreencastError> {
    let chunk = data.chunk();
    if chunk.size() == 0 || chunk.flags().contains(ChunkFlags::CORRUPTED) {
        return Ok(None);
    }
    let layout = PlaneLayout {
        width: format.width,
        height: format.height,
        offset: chunk.offset(),
        size: chunk.size(),
        stride: chunk.stride(),
    };
    let Some(bytes) = data.data() else {
        return Err(ScreencastError::Stream(
            "the compositor sent a buffer that could not be mapped".into(),
        ));
    };
    let pixels = pack_rgba(format.pixels, layout, bytes)
        .map_err(|error| ScreencastError::Stream(error.to_string()))?;
    RgbaImage::from_raw(format.width, format.height, pixels)
        .map(Some)
        .ok_or_else(|| ScreencastError::Stream("the converted frame was incomplete".into()))
}

fn parse_negotiated_format(param: &Pod) -> Result<ParsedFormat, ScreencastError> {
    let (media_type, media_subtype) =
        parse_format(param).map_err(pipewire_error("read the negotiated format"))?;
    if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
        return Err(ScreencastError::Stream(
            "the compositor offered a non-raw video format".into(),
        ));
    }
    let mut info = VideoInfoRaw::new();
    info.parse(param)
        .map_err(pipewire_error("read the negotiated video format"))?;
    let video_format = info.format();
    let pixels = pixel_format(video_format).ok_or_else(|| {
        ScreencastError::Stream(format!(
            "the compositor negotiated the unsupported {video_format:?} format"
        ))
    })?;
    let drm_fourcc = drm_fourcc_from_video_format(video_format).ok_or_else(|| {
        ScreencastError::Stream(format!(
            "the compositor negotiated the unsupported {video_format:?} format"
        ))
    })?;
    let size = info.size();
    if size.width == 0 || size.height == 0 {
        return Err(ScreencastError::Stream(
            "the compositor negotiated an empty frame size".into(),
        ));
    }
    let raw_flags = info.flags().bits();
    let has_modifier = raw_flags & SPA_VIDEO_FLAG_MODIFIER != 0;
    let needs_fixation = raw_flags & SPA_VIDEO_FLAG_MODIFIER_FIXATION_REQUIRED != 0;
    if needs_fixation {
        let modifier = select_fixated_modifier(param, info.modifier());
        return Ok(ParsedFormat::FixationRequired {
            video_format,
            modifier,
        });
    }
    Ok(ParsedFormat::Ready(NegotiatedFormat {
        pixels,
        drm_fourcc,
        width: size.width,
        height: size.height,
        modifier: has_modifier.then_some(info.modifier()),
    }))
}

fn select_fixated_modifier(param: &Pod, fallback: u64) -> u64 {
    let Ok((_, Value::Object(object))) = PodDeserializer::deserialize_any_from(param.as_bytes())
    else {
        return fallback;
    };
    let Some(prop) = object
        .properties
        .into_iter()
        .find(|prop| prop.key == SPA_FORMAT_VIDEO_modifier)
    else {
        return fallback;
    };
    match prop.value {
        Value::Long(value) => value as u64,
        Value::Choice(ChoiceValue::Long(Choice(_, ChoiceEnum::None(value)))) => value as u64,
        Value::Choice(ChoiceValue::Long(Choice(
            _,
            ChoiceEnum::Enum {
                default,
                alternatives,
            },
        ))) => std::iter::once(default)
            .chain(alternatives)
            .map(|value| value as u64)
            .find(|&modifier| modifier != DRM_FORMAT_MOD_INVALID)
            .unwrap_or(default as u64),
        _ => fallback,
    }
}

fn pixel_format(format: VideoFormat) -> Option<PixelFormat> {
    match format {
        VideoFormat::BGRx => Some(PixelFormat::Bgrx),
        VideoFormat::BGRA => Some(PixelFormat::Bgra),
        VideoFormat::RGBx => Some(PixelFormat::Rgbx),
        VideoFormat::RGBA => Some(PixelFormat::Rgba),
        _ => None,
    }
}

fn fixate_modifier_format(
    stream: &Stream,
    frame_rate: u32,
    video_format: VideoFormat,
    modifier: u64,
) -> Result<(), ScreencastError> {
    let offers = [
        fixated_modifier_format_offer(frame_rate, video_format, modifier),
        format_offer(frame_rate),
    ];
    let encoded = serialize_all(&offers)?;
    let mut params = pods(&encoded)?;
    stream
        .update_params(&mut params)
        .map_err(pipewire_error("fixate the DMA-BUF modifier format"))
}

fn request_stream_params(
    stream: &Stream,
    allow_dmabuf: bool,
    negotiate_cursor: bool,
) -> Result<(), ScreencastError> {
    let buffers = serialize(&stream_buffers(allow_dmabuf))?;
    if negotiate_cursor {
        let cursor_meta = serialize(&cursor_meta_params())?;
        let mut params = [pod(&buffers)?, pod(&cursor_meta)?];
        return stream
            .update_params(&mut params)
            .map_err(pipewire_error("request stream and cursor buffers"));
    }
    stream
        .update_params(&mut [pod(&buffers)?])
        .map_err(pipewire_error("request stream buffers"))
}

fn cursor_meta_params() -> Object {
    let cursor_bytes = |side: i32| {
        (std::mem::size_of::<spa_meta_cursor>() + std::mem::size_of::<spa_meta_bitmap>()) as i32
            + side * side * 4
    };
    Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(SPA_PARAM_META_type, Value::Id(Id(SPA_META_Cursor))),
            Property::new(
                SPA_PARAM_META_size,
                Value::Choice(ChoiceValue::Int(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Range {
                        default: cursor_bytes(64),
                        min: cursor_bytes(1),
                        max: cursor_bytes(256),
                    },
                ))),
            ),
        ],
    }
}

fn video_size_property() -> Property {
    property!(
        FormatProperties::VideoSize,
        Choice,
        Range,
        Rectangle,
        DEFAULT_SIZE,
        Rectangle {
            width: 1,
            height: 1,
        },
        Rectangle {
            width: MAX_DIMENSION,
            height: MAX_DIMENSION,
        }
    )
}

fn video_framerate_property(frame_rate: u32) -> Property {
    property!(
        FormatProperties::VideoFramerate,
        Choice,
        Range,
        Fraction,
        Fraction {
            num: frame_rate.max(1),
            denom: 1,
        },
        Fraction { num: 0, denom: 1 },
        Fraction {
            num: frame_rate.max(1),
            denom: 1,
        }
    )
}

fn format_offers(frame_rate: u32, dmabuf: &DmaBufImporter) -> Vec<Object> {
    let mut offers = Vec::with_capacity(OFFERED_VIDEO_FORMATS.len() + 1);
    for video_format in OFFERED_VIDEO_FORMATS {
        let Some(fourcc) = drm_fourcc_from_video_format(video_format) else {
            continue;
        };
        let modifiers = dmabuf.modifiers_for(fourcc);
        if modifiers.is_empty() {
            continue;
        }
        offers.push(modifier_format_offer(frame_rate, video_format, modifiers));
    }
    offers.push(format_offer(frame_rate));
    offers
}

fn modifier_format_offer(frame_rate: u32, video_format: VideoFormat, modifiers: &[u64]) -> Object {
    let default = modifiers[0] as i64;
    let alternatives: Vec<i64> = modifiers.iter().map(|&modifier| modifier as i64).collect();
    let modifier_prop = Property {
        key: SPA_FORMAT_VIDEO_modifier,
        flags: PropertyFlags::from_bits_retain(
            SPA_POD_PROP_FLAG_MANDATORY | SPA_POD_PROP_FLAG_DONT_FIXATE,
        ),
        value: Value::Choice(ChoiceValue::Long(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::Enum {
                default,
                alternatives,
            },
        ))),
    };
    Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: vec![
            property!(FormatProperties::MediaType, Id, MediaType::Video),
            property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
            property!(FormatProperties::VideoFormat, Id, video_format),
            modifier_prop,
            video_size_property(),
            video_framerate_property(frame_rate),
        ],
    }
}

fn fixated_modifier_format_offer(
    frame_rate: u32,
    video_format: VideoFormat,
    modifier: u64,
) -> Object {
    let modifier_prop = Property {
        key: SPA_FORMAT_VIDEO_modifier,
        flags: PropertyFlags::from_bits_retain(SPA_POD_PROP_FLAG_MANDATORY),
        value: Value::Long(modifier as i64),
    };
    Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: vec![
            property!(FormatProperties::MediaType, Id, MediaType::Video),
            property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
            property!(FormatProperties::VideoFormat, Id, video_format),
            modifier_prop,
            video_size_property(),
            video_framerate_property(frame_rate),
        ],
    }
}

fn format_offer(frame_rate: u32) -> Object {
    object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        property!(FormatProperties::MediaType, Id, MediaType::Video),
        property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA,
        ),
        video_size_property(),
        video_framerate_property(frame_rate),
    )
}

fn stream_buffers(allow_dmabuf: bool) -> Object {
    let mut data_types: i32 = (1 << SPA_DATA_MemPtr) | (1 << SPA_DATA_MemFd);
    if allow_dmabuf {
        data_types |= 1 << SPA_DATA_DmaBuf;
    }
    Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![Property::new(
            SPA_PARAM_BUFFERS_dataType,
            Value::Choice(ChoiceValue::Int(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Flags {
                    default: data_types,
                    flags: Vec::new(),
                },
            ))),
        )],
    }
}

fn serialize_all(objects: &[Object]) -> Result<Vec<Vec<u8>>, ScreencastError> {
    objects.iter().map(serialize).collect()
}

fn pods(encoded: &[Vec<u8>]) -> Result<Vec<&Pod>, ScreencastError> {
    encoded.iter().map(|bytes| pod(bytes)).collect()
}

fn serialize(object: &Object) -> Result<Vec<u8>, ScreencastError> {
    PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(object.clone()))
        .map(|(cursor, _)| cursor.into_inner())
        .map_err(|error| {
            ScreencastError::Stream(format!("could not encode stream parameters: {error}"))
        })
}

fn pod(bytes: &[u8]) -> Result<&Pod, ScreencastError> {
    Pod::from_bytes(bytes)
        .ok_or_else(|| ScreencastError::Stream("the encoded stream parameters were invalid".into()))
}

fn pipewire_error<E: std::fmt::Display>(action: &'static str) -> impl Fn(E) -> ScreencastError {
    move |error| ScreencastError::Stream(format!("could not {action}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screencast::dmabuf::{
        DRM_FORMAT_ARGB8888, DRM_FORMAT_MOD_LINEAR, DRM_FORMAT_XRGB8888,
    };

    #[test]
    fn maps_every_offered_video_format() {
        assert_eq!(pixel_format(VideoFormat::BGRx), Some(PixelFormat::Bgrx));
        assert_eq!(pixel_format(VideoFormat::BGRA), Some(PixelFormat::Bgra));
        assert_eq!(pixel_format(VideoFormat::RGBx), Some(PixelFormat::Rgbx));
        assert_eq!(pixel_format(VideoFormat::RGBA), Some(PixelFormat::Rgba));
        assert_eq!(pixel_format(VideoFormat::NV12), None);
    }

    #[test]
    fn encodes_the_format_offer_and_buffer_request_as_pods() {
        for object in [
            format_offer(30),
            modifier_format_offer(60, VideoFormat::BGRx, &[0x0300_0000_0000_0001, 0]),
            fixated_modifier_format_offer(60, VideoFormat::BGRx, DRM_FORMAT_MOD_LINEAR),
            stream_buffers(true),
            stream_buffers(false),
            cursor_meta_params(),
        ] {
            let bytes = serialize(&object).expect("serialize");
            assert!(pod(&bytes).is_ok());
        }
    }

    #[test]
    fn offers_dmabuf_modifier_formats_with_dont_fixate_before_shm_fallback() {
        let importer = DmaBufImporter::with_libraries(
            c"libEGL_missing_poratake.so.1",
            c"libGLESv2_missing_poratake.so.2",
        );
        let offers = format_offers(60, &importer);
        assert_eq!(offers.len(), OFFERED_VIDEO_FORMATS.len() + 1);

        let expected_flags = PropertyFlags::from_bits_retain(
            SPA_POD_PROP_FLAG_MANDATORY | SPA_POD_PROP_FLAG_DONT_FIXATE,
        );
        for offer in &offers[..OFFERED_VIDEO_FORMATS.len()] {
            let modifier_prop = offer
                .properties
                .iter()
                .find(|prop| prop.key == SPA_FORMAT_VIDEO_modifier)
                .expect("modifier property");
            assert_eq!(modifier_prop.flags, expected_flags);
            let bytes = serialize(offer).expect("serialize modifier offer");
            assert!(pod(&bytes).is_ok());
        }

        let fallback = offers.last().expect("shm fallback offer");
        assert!(
            fallback
                .properties
                .iter()
                .all(|prop| prop.key != SPA_FORMAT_VIDEO_modifier)
        );
    }

    #[test]
    fn negotiates_buffer_data_types_for_dmabuf_and_shm_fallback() {
        let with_dmabuf = stream_buffers(true);
        let expected_dmabuf =
            (1 << SPA_DATA_DmaBuf) | (1 << SPA_DATA_MemPtr) | (1 << SPA_DATA_MemFd);
        assert!(matches!(
            with_dmabuf.properties[0].value,
            Value::Choice(ChoiceValue::Int(Choice(
                _,
                ChoiceEnum::Flags { default, .. }
            ))) if default == expected_dmabuf
        ));

        let shm_only = stream_buffers(false);
        let expected_shm = (1 << SPA_DATA_MemPtr) | (1 << SPA_DATA_MemFd);
        assert!(matches!(
            shm_only.properties[0].value,
            Value::Choice(ChoiceValue::Int(Choice(
                _,
                ChoiceEnum::Flags { default, .. }
            ))) if default == expected_shm
        ));
    }

    fn negotiated_format_pod(video_format: VideoFormat, modifier: Option<Property>) -> Vec<u8> {
        let mut properties = vec![
            property!(FormatProperties::MediaType, Id, MediaType::Video),
            property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
            property!(FormatProperties::VideoFormat, Id, video_format),
            Property::new(
                FormatProperties::VideoSize.as_raw(),
                Value::Rectangle(DEFAULT_SIZE),
            ),
            Property::new(
                FormatProperties::VideoFramerate.as_raw(),
                Value::Fraction(Fraction { num: 60, denom: 1 }),
            ),
        ];
        if let Some(prop) = modifier {
            properties.push(prop);
        }
        serialize(&Object {
            type_: SpaTypes::ObjectParamFormat.as_raw(),
            id: ParamType::Format.as_raw(),
            properties,
        })
        .expect("serialize negotiated format")
    }

    #[test]
    fn parses_unfixated_fixated_and_shm_format_pods() {
        let unfixated_modifier = Property {
            key: SPA_FORMAT_VIDEO_modifier,
            flags: PropertyFlags::from_bits_retain(
                SPA_POD_PROP_FLAG_MANDATORY | SPA_POD_PROP_FLAG_DONT_FIXATE,
            ),
            value: Value::Choice(ChoiceValue::Long(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Enum {
                    default: DRM_FORMAT_MOD_INVALID as i64,
                    alternatives: vec![
                        DRM_FORMAT_MOD_INVALID as i64,
                        0x0100_0000_0000_0002_u64 as i64,
                        DRM_FORMAT_MOD_LINEAR as i64,
                    ],
                },
            ))),
        };
        let unfixated_bytes = negotiated_format_pod(VideoFormat::BGRx, Some(unfixated_modifier));
        assert_eq!(
            parse_negotiated_format(pod(&unfixated_bytes).expect("pod")),
            Ok(ParsedFormat::FixationRequired {
                video_format: VideoFormat::BGRx,
                modifier: 0x0100_0000_0000_0002,
            })
        );

        let fixated_modifier = Property {
            key: SPA_FORMAT_VIDEO_modifier,
            flags: PropertyFlags::from_bits_retain(SPA_POD_PROP_FLAG_MANDATORY),
            value: Value::Long(DRM_FORMAT_MOD_LINEAR as i64),
        };
        let fixated_bytes = negotiated_format_pod(VideoFormat::BGRA, Some(fixated_modifier));
        assert_eq!(
            parse_negotiated_format(pod(&fixated_bytes).expect("pod")),
            Ok(ParsedFormat::Ready(NegotiatedFormat {
                pixels: PixelFormat::Bgra,
                drm_fourcc: DRM_FORMAT_ARGB8888,
                width: DEFAULT_SIZE.width,
                height: DEFAULT_SIZE.height,
                modifier: Some(DRM_FORMAT_MOD_LINEAR),
            }))
        );

        let shm_bytes = negotiated_format_pod(VideoFormat::BGRx, None);
        assert_eq!(
            parse_negotiated_format(pod(&shm_bytes).expect("pod")),
            Ok(ParsedFormat::Ready(NegotiatedFormat {
                pixels: PixelFormat::Bgrx,
                drm_fourcc: DRM_FORMAT_XRGB8888,
                width: DEFAULT_SIZE.width,
                height: DEFAULT_SIZE.height,
                modifier: None,
            }))
        );
    }
}
