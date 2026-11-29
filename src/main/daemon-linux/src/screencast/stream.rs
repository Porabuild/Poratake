use std::io::Cursor;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;

use image::RgbaImage;
use pipewire::buffer::Buffer;
use pipewire::context::Context;
use pipewire::main_loop::MainLoop;
use pipewire::properties::properties;
use pipewire::spa::buffer::{ChunkFlags, DataType};
use pipewire::spa::param::ParamType;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::format_utils::parse_format;
use pipewire::spa::param::video::{VideoFormat, VideoInfoRaw};
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{ChoiceValue, Object, Pod, Property, Value, object, property};
use pipewire::spa::sys::{SPA_DATA_MemFd, SPA_DATA_MemPtr, SPA_PARAM_BUFFERS_dataType};
use pipewire::spa::utils::{
    Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Rectangle, SpaTypes,
};
use pipewire::stream::{Stream, StreamFlags, StreamListener, StreamRef, StreamState};

use super::error::ScreencastError;
use super::frames::FrameSlot;
use super::pixels::{PixelFormat, PlaneLayout, pack_rgba};

const STREAM_NAME: &str = "poratake-screencast";
const DEFAULT_SIZE: Rectangle = Rectangle {
    width: 1920,
    height: 1080,
};
const MAX_DIMENSION: u32 = 32_768;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NegotiatedFormat {
    pixels: PixelFormat,
    width: u32,
    height: u32,
}

struct StreamData {
    frames: Arc<FrameSlot>,
    format: Option<NegotiatedFormat>,
}

struct LoopResources {
    _listener: StreamListener<StreamData>,
    _stream: Stream,
    main_loop: MainLoop,
}

pub struct PipeWireStream {
    frames: Arc<FrameSlot>,
    quit: pipewire::channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl PipeWireStream {
    pub fn connect(
        remote: OwnedFd,
        node_id: u32,
        frame_rate: u32,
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

fn run_loop(
    remote: OwnedFd,
    target: StreamTarget,
    frames: Arc<FrameSlot>,
    quit_requests: pipewire::channel::Receiver<()>,
    ready: SyncSender<Result<(), ScreencastError>>,
) {
    let resources = match connect_stream(remote, target, frames.clone()) {
        Ok(resources) => resources,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let main_loop = resources.main_loop.clone();
    let _quit = quit_requests.attach(resources.main_loop.loop_(), move |()| main_loop.quit());
    if ready.send(Ok(())).is_err() {
        return;
    }
    resources.main_loop.run();
    frames.end("the screen capture stream was stopped");
}

fn connect_stream(
    remote: OwnedFd,
    target: StreamTarget,
    frames: Arc<FrameSlot>,
) -> Result<LoopResources, ScreencastError> {
    let main_loop = MainLoop::new(None).map_err(pipewire_error("create the PipeWire loop"))?;
    let context =
        Context::new(&main_loop).map_err(pipewire_error("create the PipeWire context"))?;
    let core = context
        .connect_fd(remote, None)
        .map_err(pipewire_error("connect to the portal's PipeWire remote"))?;
    let stream = Stream::new(
        &core,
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
        })
        .state_changed(on_state_changed)
        .param_changed(on_param_changed)
        .process(on_process)
        .register()
        .map_err(pipewire_error("listen to the PipeWire stream"))?;
    let formats = serialize(&format_offer(target.frame_rate))?;
    let mut params = [pod(&formats)?];
    stream
        .connect(
            Direction::Input,
            Some(target.node_id),
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(pipewire_error("connect the PipeWire stream"))?;
    Ok(LoopResources {
        _listener: listener,
        _stream: stream,
        main_loop,
    })
}

fn on_state_changed(_: &StreamRef, data: &mut StreamData, _: StreamState, state: StreamState) {
    match state {
        StreamState::Error(reason) => data
            .frames
            .end(format!("the screen capture stream failed: {reason}")),
        StreamState::Unconnected => data.frames.end("the shared screen is no longer available"),
        StreamState::Connecting | StreamState::Paused | StreamState::Streaming => {}
    }
}

fn on_param_changed(stream: &StreamRef, data: &mut StreamData, id: u32, param: Option<&Pod>) {
    let Some(param) = param else {
        return;
    };
    if id != ParamType::Format.as_raw() {
        return;
    }
    let negotiated = negotiated_format(param).and_then(|format| {
        request_shared_memory(stream)?;
        Ok(format)
    });
    match negotiated {
        Ok(format) => data.format = Some(format),
        Err(error) => data.frames.end(error.to_string()),
    }
}

fn on_process(stream: &StreamRef, data: &mut StreamData) {
    let Some(format) = data.format else {
        return;
    };
    let Some(mut buffer) = latest_buffer(stream) else {
        return;
    };
    match copy_frame(&mut buffer, format) {
        Ok(Some(image)) => data.frames.publish(image),
        Ok(None) => {}
        Err(error) => data.frames.end(error.to_string()),
    }
}

fn latest_buffer(stream: &StreamRef) -> Option<Buffer<'_>> {
    let mut latest = stream.dequeue_buffer()?;
    while let Some(newer) = stream.dequeue_buffer() {
        latest = newer;
    }
    Some(latest)
}

fn copy_frame(
    buffer: &mut Buffer<'_>,
    format: NegotiatedFormat,
) -> Result<Option<RgbaImage>, ScreencastError> {
    let Some(data) = buffer.datas_mut().first_mut() else {
        return Ok(None);
    };
    let data_type = data.type_();
    if data_type != DataType::MemPtr && data_type != DataType::MemFd {
        return Err(ScreencastError::Stream(format!(
            "the compositor sent an unsupported {data_type:?} buffer"
        )));
    }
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

fn negotiated_format(param: &Pod) -> Result<NegotiatedFormat, ScreencastError> {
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
    let pixels = pixel_format(info.format()).ok_or_else(|| {
        ScreencastError::Stream(format!(
            "the compositor negotiated the unsupported {:?} format",
            info.format()
        ))
    })?;
    let size = info.size();
    if size.width == 0 || size.height == 0 {
        return Err(ScreencastError::Stream(
            "the compositor negotiated an empty frame size".into(),
        ));
    }
    Ok(NegotiatedFormat {
        pixels,
        width: size.width,
        height: size.height,
    })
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

fn request_shared_memory(stream: &StreamRef) -> Result<(), ScreencastError> {
    let buffers = serialize(&shared_memory_buffers())?;
    stream
        .update_params(&mut [pod(&buffers)?])
        .map_err(pipewire_error("request shared-memory buffers"))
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
        ),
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
        ),
    )
}

fn shared_memory_buffers() -> Object {
    let data_types: i32 = (1 << SPA_DATA_MemPtr) | (1 << SPA_DATA_MemFd);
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
        for object in [format_offer(30), shared_memory_buffers()] {
            let bytes = serialize(&object).expect("serialize");
            assert!(pod(&bytes).is_ok());
        }
    }
}
