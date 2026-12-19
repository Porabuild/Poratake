mod dmabuf;
mod error;
mod frames;
mod geometry;
mod outputs;
mod pixels;
mod recording;
mod restore_token;
mod session;
mod source;
mod still;
mod stream;

use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;
use poratake_daemon_common::geometry::{DisplayInfo, DisplayOrigin};

const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

pub use outputs::{WaylandOutput, list_outputs};
pub use recording::RecordingSource;
pub use still::{capture_area, capture_crop_on, capture_display_frames, capture_window};

use error::ScreencastError;
use frames::{CapturedFrame, FrameWaitError};
pub use geometry::SourceExtent;
use restore_token::RestoreTokens;
use session::{PortalSession, SharedAllSources};
use source::{SourceRequest, StreamInfo};
use stream::{CursorSink, PipeWireStream};

pub fn list_displays() -> anyhow::Result<Vec<DisplayInfo>> {
    let displays = outputs::displays_from_outputs(&outputs::list_outputs());
    if displays.is_empty() {
        anyhow::bail!("Wayland did not expose a connected output");
    }
    Ok(displays)
}

pub struct ScreencastCapture {
    stream: PipeWireStream,
    _session: PortalSession,
    info: StreamInfo,
}

impl ScreencastCapture {
    pub fn open(request: SourceRequest) -> Result<Self, ScreencastError> {
        Self::open_with_cursor(request, None)
    }

    pub fn open_with_cursor(
        request: SourceRequest,
        cursor_sink: Option<CursorSink>,
    ) -> Result<Self, ScreencastError> {
        let shared = PortalSession::share(request, &RestoreTokens::from_env())?;
        if let Some(source) = shared.info.source
            && source != request.kind
        {
            return Err(ScreencastError::Portal(format!(
                "the portal shared a {} source instead of a {} source",
                source.id(),
                request.kind.id()
            )));
        }
        let stream = PipeWireStream::connect_with_cursor(
            shared.remote,
            shared.info.node_id,
            request.frame_rate,
            cursor_sink,
        )?;
        Ok(Self {
            stream,
            _session: shared.session,
            info: shared.info,
        })
    }

    pub fn capture_all_monitors(
        frame_rate: u32,
    ) -> Result<Vec<(RgbaImage, DisplayOrigin, (u32, u32))>, ScreencastError> {
        let shared = PortalSession::share_all(
            SourceRequest {
                kind: source::SourceKind::Monitor,
                cursor: source::CaptureCursor::Hidden,
                frame_rate,
                target: None,
            },
            &RestoreTokens::from_env(),
        )?;
        let SharedAllSources {
            session: _session,
            streams: shared_streams,
            remote,
        } = shared;
        let deadline = Instant::now() + FRAME_TIMEOUT;
        let captured = stream::capture_streams_once(remote, &shared_streams, frame_rate, deadline)?;
        let frames = captured
            .into_iter()
            .map(|(info, frame)| {
                let logical = info
                    .logical_size
                    .unwrap_or_else(|| frame.image.dimensions());
                let origin = info.position.unwrap_or_default();
                (Arc::unwrap_or_clone(frame.image), origin, logical)
            })
            .collect();
        drop(_session);
        Ok(frames)
    }

    pub fn info(&self) -> StreamInfo {
        self.info
    }

    pub fn extent(&self, frame: &CapturedFrame) -> SourceExtent {
        SourceExtent {
            pixel_size: frame.image.dimensions(),
            logical_size: self.info.logical_size,
        }
    }

    pub fn frame_after(
        &self,
        sequence: u64,
        deadline: Instant,
    ) -> Result<Arc<CapturedFrame>, ScreencastError> {
        self.stream
            .frames()
            .wait_newer(sequence, deadline)
            .map_err(|error| match error {
                FrameWaitError::Ended(reason) => ScreencastError::Stream(reason),
                FrameWaitError::TimedOut => {
                    ScreencastError::Stream("the compositor sent no frame in time".into())
                }
            })
    }

    pub fn latest_frame(&self, deadline: Instant) -> Result<Arc<CapturedFrame>, ScreencastError> {
        self.frame_after(0, deadline)
    }
}
