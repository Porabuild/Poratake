use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use anyhow::Context as _;
use rodio::mixer::Mixer;
use rodio::{queue, Decoder, DeviceSinkBuilder, Source};

pub const CAPTURE_SOUND: &str = "sounds/capture.wav";

const STREAM_START_GRACE: Duration = Duration::from_secs(1);
const UNKNOWN_DURATION_TIMEOUT: Duration = Duration::from_secs(5);

pub fn play_asset(relative: &str) -> anyhow::Result<()> {
    let path = crate::util::resources::public_asset_path(relative)
        .ok_or_else(|| anyhow::anyhow!("missing sound asset: {relative}"))?;
    play_file(&path)
}

pub fn play_file(path: &Path) -> anyhow::Result<()> {
    let source = decode(path)?;
    let timeout = playback_timeout(source.total_duration());
    let mut sink = DeviceSinkBuilder::open_default_sink()
        .map_err(|error| anyhow::anyhow!("failed to open audio output device: {error}"))?;
    sink.log_on_drop(false);
    play_on_mixer(sink.mixer(), source, timeout)
}

fn playback_timeout(duration: Option<Duration>) -> Duration {
    match duration {
        Some(duration) => duration.saturating_add(STREAM_START_GRACE),
        None => UNKNOWN_DURATION_TIMEOUT,
    }
}

fn play_on_mixer<S>(mixer: &Mixer, source: S, timeout: Duration) -> anyhow::Result<()>
where
    S: Source + Send + 'static,
{
    let (queue_input, queue_output) = queue::queue(false);
    let finished = queue_input.append_with_signal(source);
    drop(queue_input);
    mixer.add(queue_output);
    finished.recv_timeout(timeout).map_err(|error| match error {
        RecvTimeoutError::Timeout => {
            anyhow::anyhow!("audio playback timed out after {}ms", timeout.as_millis())
        }
        RecvTimeoutError::Disconnected => {
            anyhow::anyhow!("audio playback stream disconnected before completion")
        }
    })
}

fn decode(path: &Path) -> anyhow::Result<Decoder<BufReader<File>>> {
    let file = File::open(path)
        .with_context(|| format!("failed to open sound file {}", path.display()))?;
    Decoder::try_from(file)
        .map_err(|error| anyhow::anyhow!("failed to decode sound file {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::num::NonZero;
    use std::time::{Duration, Instant};

    use rodio::buffer::SamplesBuffer;
    use rodio::mixer::{self, MixerSource};

    use super::*;

    fn test_mixer() -> (Mixer, MixerSource) {
        let channels = NonZero::new(1).expect("channels");
        let sample_rate = NonZero::new(44_100).expect("sample rate");
        mixer::mixer(channels, sample_rate)
    }

    fn test_source(samples: Vec<f32>) -> SamplesBuffer {
        let channels = NonZero::new(1).expect("channels");
        let sample_rate = NonZero::new(44_100).expect("sample rate");
        SamplesBuffer::new(channels, sample_rate, samples)
    }

    #[test]
    fn capture_sound_asset_is_bundled_and_decodes() {
        let path =
            crate::util::resources::public_asset_path(CAPTURE_SOUND).expect("capture sound asset");
        let source = decode(&path).expect("decode capture sound");
        assert_eq!(source.channels().get(), 1);
        assert_eq!(source.sample_rate().get(), 44_100);
        let duration = source.total_duration().expect("capture sound duration");
        assert!(
            duration >= Duration::from_millis(100) && duration <= Duration::from_millis(600),
            "unexpected duration: {duration:?}"
        );
    }

    #[test]
    fn keyboard_sample_decodes() {
        let path = crate::video::keyboard_audio::sample_path("cherry-blue", 1)
            .expect("keyboard sample asset");
        decode(&path).expect("decode keyboard sample");
    }

    #[test]
    fn missing_asset_is_an_error() {
        assert!(play_asset("sounds/does-not-exist.wav").is_err());
    }

    #[test]
    fn play_on_mixer_completes_when_mixer_drains_source() {
        let (mixer, mut output) = test_mixer();
        let source = test_source(vec![0.1_f32, -0.1, 0.2, -0.2]);
        let handle =
            std::thread::spawn(move || play_on_mixer(&mixer, source, Duration::from_secs(2)));

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut drained_samples = 0_usize;
        while Instant::now() < deadline {
            if output.next().is_some() {
                drained_samples += 1;
            } else if drained_samples > 0 {
                break;
            } else {
                std::thread::yield_now();
            }
        }

        assert_eq!(drained_samples, 4);
        handle
            .join()
            .expect("playback thread")
            .expect("playback completion");
    }

    #[test]
    fn play_on_mixer_times_out_when_callbacks_never_run() {
        let (mixer, _output) = test_mixer();
        let error = play_on_mixer(
            &mixer,
            test_source(vec![0.1_f32; 441]),
            Duration::from_millis(50),
        )
        .expect_err("missing callbacks must time out");
        assert!(
            error.to_string().contains("timed out"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn play_on_mixer_times_out_when_callbacks_pause_mid_source() {
        let (mixer, mut output) = test_mixer();
        let source = test_source(vec![0.25_f32; 4096]);
        let handle =
            std::thread::spawn(move || play_on_mixer(&mixer, source, Duration::from_millis(80)));

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut pulled = 0_usize;
        while pulled < 16 && Instant::now() < deadline {
            if output.next().is_some() {
                pulled += 1;
            } else {
                std::thread::yield_now();
            }
        }

        assert_eq!(pulled, 16);
        let error = handle
            .join()
            .expect("playback thread")
            .expect_err("paused callbacks must time out");
        assert!(
            error.to_string().contains("timed out"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn play_on_mixer_errors_when_mixer_output_disconnects() {
        let (mixer, output) = test_mixer();
        drop(output);

        let error = play_on_mixer(
            &mixer,
            test_source(vec![0.1_f32; 441]),
            Duration::from_secs(5),
        )
        .expect_err("dropped mixer output must error");
        assert!(
            error.to_string().contains("disconnected"),
            "unexpected error: {error}"
        );
    }

    #[ignore]
    #[test]
    fn plays_capture_sound_on_the_default_output() {
        play_asset(CAPTURE_SOUND).expect("play capture sound");
    }
}
