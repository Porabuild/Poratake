use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use anyhow::Context as _;
use rodio::mixer::Mixer;
use rodio::{queue, Decoder, DeviceSinkBuilder, MixerDeviceSink, Source};

pub const CAPTURE_SOUND: &str = "sounds/capture.wav";

const STREAM_START_GRACE: Duration = Duration::from_secs(1);
const UNKNOWN_DURATION_TIMEOUT: Duration = Duration::from_secs(5);

trait AudioSink {
    fn mixer(&self) -> &Mixer;
}

impl AudioSink for MixerDeviceSink {
    fn mixer(&self) -> &Mixer {
        self.mixer()
    }
}

enum WorkerCommand {
    Acquire(mpsc::Sender<anyhow::Result<(u64, Mixer, bool)>>),
    Release(u64),
    Invalidate(u64),
}

struct SinkLease {
    generation: u64,
    mixer: Mixer,
    reused: bool,
    tx: mpsc::Sender<WorkerCommand>,
}

impl Drop for SinkLease {
    fn drop(&mut self) {
        let _ = self.tx.send(WorkerCommand::Release(self.generation));
    }
}

struct SharedSink<T> {
    generation: u64,
    sink: T,
    leases: usize,
}

struct SoundPlayer {
    tx: mpsc::Sender<WorkerCommand>,
}

impl SoundPlayer {
    fn spawn<T, O>(open_sink: O) -> anyhow::Result<Self>
    where
        T: AudioSink + 'static,
        O: FnMut() -> anyhow::Result<T> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("sound-output".into())
            .spawn(move || run_sink_worker(rx, open_sink))
            .map_err(|error| anyhow::anyhow!("failed to spawn sound worker: {error}"))?;
        Ok(Self { tx })
    }

    fn acquire(&self) -> anyhow::Result<SinkLease> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(WorkerCommand::Acquire(reply_tx))
            .map_err(|_| anyhow::anyhow!("audio output worker unavailable"))?;
        let (generation, mixer, reused) = reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("audio output worker disconnected"))??;
        Ok(SinkLease {
            generation,
            mixer,
            reused,
            tx: self.tx.clone(),
        })
    }

    fn invalidate(&self, generation: u64) {
        let _ = self.tx.send(WorkerCommand::Invalidate(generation));
    }

    fn play_with<S, F>(
        &self,
        first_source: S,
        first_timeout: Duration,
        mut retry_source: F,
    ) -> anyhow::Result<()>
    where
        S: Source + Send + 'static,
        F: FnMut() -> anyhow::Result<(S, Duration)>,
    {
        let lease = self.acquire()?;
        let Err(error) = play_on_mixer(&lease.mixer, first_source, first_timeout) else {
            return Ok(());
        };
        self.invalidate(lease.generation);
        if !lease.reused {
            return Err(error);
        }
        let (source, timeout) = retry_source()?;
        let retry = self.acquire()?;
        play_on_mixer(&retry.mixer, source, timeout)
            .inspect_err(|_| self.invalidate(retry.generation))
    }
}

fn run_sink_worker<T, O>(rx: mpsc::Receiver<WorkerCommand>, mut open_sink: O)
where
    T: AudioSink,
    O: FnMut() -> anyhow::Result<T>,
{
    let mut shared: Option<SharedSink<T>> = None;
    let mut next_generation = 1_u64;
    while let Ok(command) = rx.recv() {
        match command {
            WorkerCommand::Acquire(reply) => {
                if let Some(shared) = &mut shared {
                    shared.leases += 1;
                    let _ = reply.send(Ok((shared.generation, shared.sink.mixer().clone(), true)));
                    continue;
                }
                match open_sink() {
                    Ok(sink) => {
                        let generation = next_generation;
                        next_generation = next_generation.wrapping_add(1);
                        let mixer = sink.mixer().clone();
                        shared = Some(SharedSink {
                            generation,
                            sink,
                            leases: 1,
                        });
                        let _ = reply.send(Ok((generation, mixer, false)));
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            WorkerCommand::Release(generation) => {
                let Some(current) = shared
                    .as_mut()
                    .filter(|current| current.generation == generation)
                else {
                    continue;
                };
                current.leases -= 1;
                if current.leases == 0 {
                    shared = None;
                }
            }
            WorkerCommand::Invalidate(generation) => {
                shared = shared.filter(|current| current.generation != generation);
            }
        }
    }
}

static DEFAULT_PLAYER: OnceLock<Option<SoundPlayer>> = OnceLock::new();

fn open_default_sink() -> anyhow::Result<MixerDeviceSink> {
    let mut sink = DeviceSinkBuilder::open_default_sink()
        .map_err(|error| anyhow::anyhow!("failed to open audio output device: {error}"))?;
    sink.log_on_drop(false);
    Ok(sink)
}

fn default_player() -> Option<&'static SoundPlayer> {
    DEFAULT_PLAYER
        .get_or_init(|| SoundPlayer::spawn(open_default_sink).ok())
        .as_ref()
}

pub fn play_asset(relative: &str) -> anyhow::Result<()> {
    let path = crate::util::resources::public_asset_path(relative)
        .ok_or_else(|| anyhow::anyhow!("missing sound asset: {relative}"))?;
    play_file(&path)
}

pub fn play_file(path: &Path) -> anyhow::Result<()> {
    let source = decode(path)?;
    let timeout = playback_timeout(source.total_duration());
    let Some(player) = default_player() else {
        let sink = open_default_sink()?;
        return play_on_mixer(sink.mixer(), source, timeout);
    };
    player.play_with(source, timeout, || {
        let retry = decode(path)?;
        let retry_timeout = playback_timeout(retry.total_duration());
        Ok((retry, retry_timeout))
    })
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
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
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

    struct DrainingTestSink {
        mixer: Mixer,
        stop: Arc<AtomicBool>,
        drainer: Option<thread::JoinHandle<()>>,
    }

    impl DrainingTestSink {
        fn new(disconnected: bool) -> (Self, Arc<AtomicBool>) {
            let (mixer, mut output) = test_mixer();
            let stop = Arc::new(AtomicBool::new(disconnected));
            if disconnected {
                drop(output);
                return (
                    Self {
                        mixer,
                        stop: stop.clone(),
                        drainer: None,
                    },
                    stop,
                );
            }
            let flag = stop.clone();
            let drainer = thread::spawn(move || {
                while !flag.load(Ordering::Acquire) {
                    if output.next().is_none() {
                        thread::yield_now();
                    }
                }
            });
            (
                Self {
                    mixer,
                    stop: stop.clone(),
                    drainer: Some(drainer),
                },
                stop,
            )
        }
    }

    impl AudioSink for DrainingTestSink {
        fn mixer(&self) -> &Mixer {
            &self.mixer
        }
    }

    impl Drop for DrainingTestSink {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(drainer) = self.drainer.take() {
                let _ = drainer.join();
            }
        }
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

    fn play_short(player: &SoundPlayer) -> anyhow::Result<()> {
        player.play_with(
            test_source(vec![0.1_f32; 8]),
            Duration::from_secs(2),
            || Ok((test_source(vec![0.1_f32; 8]), Duration::from_secs(2))),
        )
    }

    #[test]
    fn overlapping_plays_share_the_device_and_the_last_one_releases_it() {
        let opens = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(parking_lot::Mutex::new(Vec::<Arc<AtomicBool>>::new()));
        let opens_for_worker = opens.clone();
        let stops_for_worker = stops.clone();
        let player = SoundPlayer::spawn(move || {
            opens_for_worker.fetch_add(1, Ordering::SeqCst);
            let (sink, stop) = DrainingTestSink::new(false);
            stops_for_worker.lock().push(stop);
            Ok(sink)
        })
        .expect("sound worker");

        let lease = player.acquire().expect("held lease");
        play_short(&player).expect("overlapping play");
        assert_eq!(opens.load(Ordering::SeqCst), 1);
        assert!(!stops.lock()[0].load(Ordering::Acquire));

        drop(lease);
        play_short(&player).expect("play after release");
        assert!(stops.lock()[0].load(Ordering::Acquire));
        assert_eq!(opens.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_shared_sink_that_disconnects_is_reopened_once() {
        let opens = Arc::new(AtomicUsize::new(0));
        let first_stop = Arc::new(parking_lot::Mutex::new(None::<Arc<AtomicBool>>));
        let opens_for_worker = opens.clone();
        let first_stop_for_worker = first_stop.clone();
        let player = SoundPlayer::spawn(move || {
            let count = opens_for_worker.fetch_add(1, Ordering::SeqCst);
            let (sink, stop) = DrainingTestSink::new(false);
            if count == 0 {
                *first_stop_for_worker.lock() = Some(stop);
            }
            Ok(sink)
        })
        .expect("sound worker");

        let _lease = player.acquire().expect("held lease");
        first_stop
            .lock()
            .as_ref()
            .expect("first sink stop flag")
            .store(true, Ordering::Release);

        play_short(&player).expect("play recovers by reopening the sink");
        assert_eq!(opens.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn fresh_sink_failure_errors_without_retrying_and_invalidates_cache() {
        let opens = Arc::new(AtomicUsize::new(0));
        let opens_for_worker = opens.clone();
        let player = SoundPlayer::spawn(move || {
            let count = opens_for_worker.fetch_add(1, Ordering::SeqCst);
            let (sink, _) = DrainingTestSink::new(count == 0);
            Ok(sink)
        })
        .expect("sound worker");

        let retries = Arc::new(AtomicUsize::new(0));
        let retries_for_call = retries.clone();
        let first = player.play_with(
            test_source(vec![0.1_f32; 8]),
            Duration::from_secs(2),
            move || {
                retries_for_call.fetch_add(1, Ordering::SeqCst);
                Ok((test_source(vec![0.1_f32; 8]), Duration::from_secs(2)))
            },
        );
        assert!(first.is_err());
        assert_eq!(opens.load(Ordering::SeqCst), 1);
        assert_eq!(retries.load(Ordering::SeqCst), 0);

        player
            .play_with(
                test_source(vec![0.1_f32; 8]),
                Duration::from_secs(2),
                || Ok((test_source(vec![0.1_f32; 8]), Duration::from_secs(2))),
            )
            .expect("subsequent play opens fresh working sink");
        assert_eq!(opens.load(Ordering::SeqCst), 2);
    }

    #[ignore]
    #[test]
    fn plays_capture_sound_on_the_default_output() {
        play_asset(CAPTURE_SOUND).expect("play capture sound");
    }
}
