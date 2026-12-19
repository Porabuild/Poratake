#[path = "export/ebml.rs"]
mod ebml;
#[path = "export/gif.rs"]
mod gif;
#[path = "export/pipeline.rs"]
mod pipeline;
#[path = "export/spec.rs"]
mod spec;
#[path = "export/webm.rs"]
mod webm;
#[path = "export/webp.rs"]
mod webp;

#[cfg(test)]
use std::path::{Path, PathBuf};

#[cfg(test)]
use tiny_skia::Pixmap;

#[cfg(test)]
use crate::video::composition::opaque::bgra as to_bgra;
#[cfg(all(test, target_os = "macos"))]
use crate::video::composition::segments;
#[cfg(test)]
use crate::video::composition::{Config, Engine, Frames};
#[cfg(all(test, any(windows, target_os = "macos")))]
use crate::video::decoder::VideoDecoder;
#[cfg(all(test, any(windows, target_os = "macos")))]
use crate::video::encoder::{Encoder, Settings, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
#[cfg(all(test, any(windows, target_os = "macos")))]
use crate::video::{audio, project, sidecars};
#[cfg(test)]
use crate::windows::video_editor::model::VideoEditorState;
#[cfg(test)]
use gif::phase_fraction;
#[cfg(all(test, target_os = "macos"))]
use gif::to_opaque_rgba_buffer;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
use gif::{convert_to_gif, ffmpeg_progress_seconds};
#[cfg(test)]
use gif::{GIF_DIRECT_ENCODE_SHARE, GIF_FRAME_PASS_SHARE};
#[cfg(all(test, any(windows, target_os = "macos")))]
use pipeline::build_audio;
#[cfg(all(test, target_os = "macos"))]
use pipeline::{compose_pixmap, Session};
#[cfg(test)]
use spec::{
    audio_offset, bitrate, export_dimensions, export_frame_count, gif_dimensions,
    MAX_H264_DIMENSION, MAX_H264_PIXELS,
};

pub use pipeline::{run, run_with_camera_segments_presence};
pub use spec::{default_output_path, frame_rate, Request};

#[cfg(test)]
#[path = "export/tests.rs"]
mod tests;
