mod error;
mod frames;
mod geometry;
mod pixels;
mod recording;
mod restore_token;
mod session;
mod source;
mod still;
mod stream;

use std::sync::Arc;
use std::time::{Duration, Instant};

const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

pub use recording::RecordingSource;
pub use still::capture_area;

use error::ScreencastError;
use frames::{CapturedFrame, FrameWaitError};
use geometry::SourceExtent;
use restore_token::RestoreTokens;
use session::PortalSession;
use source::{SourceRequest, StreamInfo};
use stream::PipeWireStream;

pub struct ScreencastCapture {
    stream: PipeWireStream,
    _session: PortalSession,
    info: StreamInfo,
}

impl ScreencastCapture {
    pub fn open(request: SourceRequest) -> Result<Self, ScreencastError> {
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
        let stream =
            PipeWireStream::connect(shared.remote, shared.info.node_id, request.frame_rate)?;
        Ok(Self {
            stream,
            _session: shared.session,
            info: shared.info,
        })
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
