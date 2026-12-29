use super::ffmpeg::*;
use super::pump::*;
use super::session::*;
use super::*;
use crate::recording_tracks::{Track, TrackKind, spawn_track};
use crate::video_pipeline::missed_frame_slots;
use image::Rgba;
use poratake_daemon_common::contract::ScreenRecorderCapabilities;
use poratake_daemon_common::ffmpeg;
use std::process::Child;
use std::process::{Command, Stdio};

#[test]
fn states_render_like_the_windows_contract() {
    assert_eq!(state_str(0), "idle");
    assert_eq!(state_str(STATE_RECORDING), "recording");
    assert_eq!(state_str(STATE_PAUSED), "paused");
}

#[test]
fn duration_is_the_encoded_frame_count_at_the_session_rate() {
    let control = PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(150),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    };
    let active = ActiveRecording {
        control: Arc::new(control),
        child: Arc::new(Mutex::new(ffmpeg_placeholder_child())),
        stdin: Arc::new(Mutex::new(None)),
        output_path: std::path::PathBuf::from("/tmp/recording.mov"),
        ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
        frame_rate: 30,
        generation: 0,
        pump_done: Some(std::sync::mpsc::channel().1),
        tracks: Vec::new(),
        input: None,
        codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
        container: "mov",
        is_direct: false,
        mux_audio: false,
        camera_device: None,
        direct_audio: None,
        has_pulse_muxed_audio: false,
    };
    assert_eq!(elapsed_seconds(&active), 5.0);
}

#[test]
fn paces_a_transient_capture_failure_and_recovers_on_the_next_frame() {
    let control = Arc::new(PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    });
    let (done_sender, done_receiver) = std::sync::mpsc::channel();
    *control.done.lock().unwrap() = Some(done_sender);
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn raw-frame sink");
    let stdin = Arc::new(Mutex::new(child.stdin.take()));
    let attempts = Arc::new(AtomicU32::new(0));
    let frame_control = control.clone();
    let frame_attempts = attempts.clone();
    let (fatal_sender, _fatal_receiver) = std::sync::mpsc::channel();
    let started_at = Instant::now();

    run_pump(
        Box::new(move || {
            if frame_attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(anyhow::anyhow!("transient capture failure"));
            }
            frame_control.stop.store(true, Ordering::SeqCst);
            Ok(Arc::new(RgbaImage::from_pixel(2, 2, Rgba([1, 2, 3, 255]))))
        }),
        stdin.clone(),
        control.clone(),
        30,
        fatal_sender,
        None,
    );

    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(started_at.elapsed() >= Duration::from_millis(20));
    done_receiver.recv().expect("pump completion");
    drop(stdin.lock().unwrap().take());
    assert!(child.wait().expect("wait for raw-frame sink").success());
}

#[test]
fn stop_waits_for_an_in_flight_frame_before_closing_encoder_input() {
    let control = Arc::new(PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    });
    let (done_sender, done_receiver) = std::sync::mpsc::channel();
    *control.done.lock().unwrap() = Some(done_sender);
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn raw-frame sink");
    let stdin = Arc::new(Mutex::new(child.stdin.take()));
    let (frame_started_sender, frame_started_receiver) = std::sync::mpsc::channel();
    let (continue_frame_sender, continue_frame_receiver) = std::sync::mpsc::channel();
    let pump_control = control.clone();
    let pump_stdin = stdin.clone();
    let (fatal_sender, _fatal_receiver) = std::sync::mpsc::channel();
    let pump = std::thread::spawn(move || {
        run_pump(
            Box::new(move || {
                frame_started_sender.send(()).expect("signal frame start");
                continue_frame_receiver
                    .recv()
                    .expect("allow in-flight frame to finish");
                Ok(Arc::new(RgbaImage::from_pixel(2, 2, Rgba([1, 2, 3, 255]))))
            }),
            pump_stdin,
            pump_control,
            30,
            fatal_sender,
            None,
        )
    });
    frame_started_receiver
        .recv_timeout(Duration::from_secs(1))
        .expect("frame pump entered capture");

    let stop_control = control.clone();
    let stop_stdin = stdin.clone();
    let stop = std::thread::spawn(move || {
        signal_pump_stop(&stop_control);
        finish_pump_and_encoder(
            &done_receiver,
            &stop_stdin,
            &Arc::new(Mutex::new(child)),
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
    });
    let stop_deadline = Instant::now() + Duration::from_secs(1);
    while !control.stop.load(Ordering::SeqCst) {
        assert!(Instant::now() < stop_deadline, "stop was not signalled");
        std::thread::yield_now();
    }
    continue_frame_sender
        .send(())
        .expect("release in-flight frame");

    let (pump_finished, encoder_finished) = stop.join().expect("stop completion");
    pump.join().expect("frame pump completion");

    assert!(pump_finished);
    assert!(encoder_finished);
    assert_eq!(control.frames.load(Ordering::SeqCst), 1);
}

#[test]
fn stop_kills_a_blocked_encoder_and_rejects_its_failed_exit() {
    let control = Arc::new(PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    });
    let (done_sender, done_receiver) = std::sync::mpsc::channel();
    *control.done.lock().unwrap() = Some(done_sender);
    let mut child = Command::new("sleep")
        .arg("30")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn blocked encoder");
    let stdin = Arc::new(Mutex::new(child.stdin.take()));
    let (frame_started_sender, frame_started_receiver) = std::sync::mpsc::channel();
    let pump_control = control.clone();
    let pump_stdin = stdin.clone();
    let (fatal_sender, _fatal_receiver) = std::sync::mpsc::channel();
    let pump = std::thread::spawn(move || {
        run_pump(
            Box::new(move || {
                frame_started_sender.send(()).expect("signal frame start");
                Ok(Arc::new(RgbaImage::from_pixel(
                    2048,
                    512,
                    Rgba([1, 2, 3, 255]),
                )))
            }),
            pump_stdin,
            pump_control,
            30,
            fatal_sender,
            None,
        )
    });
    frame_started_receiver
        .recv_timeout(Duration::from_secs(1))
        .expect("frame pump entered capture");
    let write_deadline = Instant::now() + Duration::from_secs(1);
    let writer_blocked = loop {
        match stdin.try_lock() {
            Ok(guard) => drop(guard),
            Err(std::sync::TryLockError::WouldBlock) => break true,
            Err(std::sync::TryLockError::Poisoned(error)) => drop(error.into_inner()),
        }
        if Instant::now() >= write_deadline {
            break false;
        }
        std::thread::yield_now();
    };

    signal_pump_stop(&control);
    let (pump_finished, encoder_finished) = finish_pump_and_encoder(
        &done_receiver,
        &stdin,
        &Arc::new(Mutex::new(child)),
        Duration::from_millis(50),
        Duration::from_millis(50),
    );
    pump.join().expect("frame pump completion");

    assert!(writer_blocked, "frame writer never blocked on the encoder");
    assert!(pump_finished);
    assert!(!encoder_finished);
    assert_eq!(control.frames.load(Ordering::SeqCst), 0);
}

#[test]
fn stop_rejects_an_encoder_that_exits_with_a_nonzero_status() {
    let control = PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(1),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    };
    let (_, done_receiver) = std::sync::mpsc::channel();
    let mut child = Command::new("sh")
        .args(["-c", "exit 23"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn failed encoder");
    let stdin = Arc::new(Mutex::new(child.stdin.take()));

    signal_pump_stop(&control);
    let (pump_finished, encoder_finished) = finish_pump_and_encoder(
        &done_receiver,
        &stdin,
        &Arc::new(Mutex::new(child)),
        Duration::from_millis(50),
        Duration::from_secs(1),
    );

    assert!(pump_finished);
    assert!(!encoder_finished);
}

#[test]
fn failed_start_kills_a_blocked_encoder_before_waiting_for_its_pipe_lock() {
    let control = Arc::new(PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    });
    let (done_sender, done_receiver) = std::sync::mpsc::channel();
    *control.done.lock().unwrap() = Some(done_sender);
    let mut child = Command::new("sleep")
        .arg("30")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn blocked encoder");
    let child_id = child.id();
    let stdin = Arc::new(Mutex::new(child.stdin.take()));
    let (frame_started_sender, frame_started_receiver) = std::sync::mpsc::channel();
    let pump_control = control.clone();
    let pump_stdin = stdin.clone();
    let (fatal_sender, _fatal_receiver) = std::sync::mpsc::channel();
    let pump = std::thread::spawn(move || {
        run_pump(
            Box::new(move || {
                frame_started_sender.send(()).expect("signal frame start");
                Ok(Arc::new(RgbaImage::from_pixel(
                    2048,
                    512,
                    Rgba([1, 2, 3, 255]),
                )))
            }),
            pump_stdin,
            pump_control,
            30,
            fatal_sender,
            None,
        )
    });
    frame_started_receiver
        .recv_timeout(Duration::from_secs(1))
        .expect("frame pump entered capture");
    let write_deadline = Instant::now() + Duration::from_secs(1);
    let writer_blocked = loop {
        match stdin.try_lock() {
            Ok(guard) => drop(guard),
            Err(std::sync::TryLockError::WouldBlock) => break true,
            Err(std::sync::TryLockError::Poisoned(error)) => drop(error.into_inner()),
        }
        if Instant::now() >= write_deadline {
            break false;
        }
        std::thread::yield_now();
    };
    let setup_pending = Arc::new(Mutex::new(Some(0)));
    let active = ActiveRecording {
        control,
        child: Arc::new(Mutex::new(child)),
        stdin,
        output_path: std::path::PathBuf::from("/tmp/failed-start.mp4"),
        ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
        frame_rate: 30,
        generation: 0,
        pump_done: Some(done_receiver),
        tracks: Vec::new(),
        input: None,
        codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
        container: "mp4",
        is_direct: false,
        mux_audio: false,
        camera_device: None,
        direct_audio: None,
        has_pulse_muxed_audio: false,
    };
    let pending_for_cleanup = setup_pending.clone();
    let (cleanup_done_sender, cleanup_done_receiver) = std::sync::mpsc::channel();
    let cleanup = std::thread::spawn(move || {
        cleanup_failed_start(active, pending_for_cleanup, Duration::from_millis(100));
        cleanup_done_sender
            .send(())
            .expect("signal cleanup completion");
    });
    let cleanup_finished = cleanup_done_receiver
        .recv_timeout(Duration::from_secs(1))
        .is_ok();
    if !cleanup_finished {
        unsafe {
            libc::kill(child_id as libc::pid_t, libc::SIGKILL);
        }
    }
    cleanup.join().expect("failed-start cleanup");
    pump.join().expect("frame pump completion");

    assert!(writer_blocked, "frame writer never blocked on the encoder");
    assert!(
        cleanup_finished,
        "failed-start cleanup blocked on pipe lock"
    );
    assert_eq!(*setup_pending.lock().unwrap(), None);
}

#[test]
fn failed_start_cleanup_runs_off_thread_and_keeps_retry_blocked_until_worker_exits() {
    let control = Arc::new(PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    });
    let (done_sender, done_receiver) = std::sync::mpsc::channel();
    *control.done.lock().unwrap() = Some(done_sender);
    let mut child = Command::new("sleep")
        .arg("30")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn encoder");
    let stdin = Arc::new(Mutex::new(child.stdin.take()));
    let (frame_started_sender, frame_started_receiver) = std::sync::mpsc::channel();
    let (continue_frame_sender, continue_frame_receiver) = std::sync::mpsc::channel();
    let pump_control = control.clone();
    let pump_stdin = stdin.clone();
    let (fatal_sender, _fatal_receiver) = std::sync::mpsc::channel();
    let pump = std::thread::spawn(move || {
        run_pump(
            Box::new(move || {
                frame_started_sender.send(()).expect("signal frame start");
                continue_frame_receiver
                    .recv()
                    .expect("release blocked frame capture");
                Ok(Arc::new(RgbaImage::from_pixel(2, 2, Rgba([1, 2, 3, 255]))))
            }),
            pump_stdin,
            pump_control,
            30,
            fatal_sender,
            None,
        )
    });
    frame_started_receiver
        .recv_timeout(Duration::from_secs(1))
        .expect("frame pump entered capture");
    let setup_pending = Arc::new(Mutex::new(Some(0)));
    spawn_failed_start_cleanup(
        ActiveRecording {
            control,
            child: Arc::new(Mutex::new(child)),
            stdin,
            output_path: std::path::PathBuf::from("/tmp/stuck-start.mp4"),
            ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
            frame_rate: 30,
            generation: 0,
            pump_done: Some(done_receiver),
            tracks: Vec::new(),
            input: None,
            codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
            container: "mp4",
            is_direct: false,
            mux_audio: false,
            camera_device: None,
            direct_audio: None,
            has_pulse_muxed_audio: false,
        },
        setup_pending.clone(),
        Duration::from_millis(50),
    );
    assert_eq!(*setup_pending.lock().unwrap(), Some(0));
    continue_frame_sender
        .send(())
        .expect("release blocked frame");
    let deadline = Instant::now() + Duration::from_secs(1);
    while *setup_pending.lock().unwrap() == Some(0) {
        assert!(
            Instant::now() < deadline,
            "worker cleanup did not release retry gate"
        );
        std::thread::yield_now();
    }
    pump.join().expect("frame pump completion");
}

#[test]
fn stop_keeps_retries_blocked_until_a_timed_out_pump_exits() {
    let control = Arc::new(PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    });
    let (done_sender, done_receiver) = std::sync::mpsc::channel();
    *control.done.lock().unwrap() = Some(done_sender);
    let mut child = Command::new("sleep")
        .arg("30")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn encoder");
    let stdin = Arc::new(Mutex::new(child.stdin.take()));
    let (frame_started_sender, frame_started_receiver) = std::sync::mpsc::channel();
    let (continue_frame_sender, continue_frame_receiver) = std::sync::mpsc::channel();
    let pump_control = control.clone();
    let pump_stdin = stdin.clone();
    let (fatal_sender, _fatal_receiver) = std::sync::mpsc::channel();
    let pump = std::thread::spawn(move || {
        run_pump(
            Box::new(move || {
                frame_started_sender.send(()).expect("signal frame start");
                continue_frame_receiver
                    .recv()
                    .expect("release blocked frame capture");
                Ok(Arc::new(RgbaImage::from_pixel(2, 2, Rgba([1, 2, 3, 255]))))
            }),
            pump_stdin,
            pump_control,
            30,
            fatal_sender,
            None,
        )
    });
    frame_started_receiver
        .recv_timeout(Duration::from_secs(1))
        .expect("frame pump entered capture");
    let setup_pending = Arc::new(Mutex::new(Some(1)));
    signal_pump_stop(&control);
    let (pump_finished, encoder_finished) = finish_pump_and_encoder(
        &done_receiver,
        &stdin,
        &Arc::new(Mutex::new(child)),
        Duration::from_millis(50),
        Duration::from_millis(50),
    );
    assert!(!pump_finished);
    assert!(!encoder_finished);
    release_setup_when_pump_stops(done_receiver, setup_pending.clone(), 1, Duration::ZERO);
    assert_eq!(*setup_pending.lock().unwrap(), Some(1));
    continue_frame_sender
        .send(())
        .expect("release blocked frame");
    let deadline = Instant::now() + Duration::from_secs(1);
    while *setup_pending.lock().unwrap() == Some(1) {
        assert!(
            Instant::now() < deadline,
            "timed-out stop did not release retry gate after worker exit"
        );
        std::thread::yield_now();
    }
    pump.join().expect("frame pump completion");
}

#[test]
fn session_transfer_blocks_retries_until_finalization_and_scopes_gate_release() {
    let control = Arc::new(PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(1),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    });
    let recording = Arc::new(Mutex::new(Some(ActiveRecording {
        control,
        child: Arc::new(Mutex::new(ffmpeg_placeholder_child())),
        stdin: Arc::new(Mutex::new(None)),
        output_path: std::path::PathBuf::from("/tmp/same-output.mp4"),
        ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
        frame_rate: 30,
        generation: 1,
        pump_done: Some(std::sync::mpsc::channel().1),
        tracks: Vec::new(),
        input: None,
        codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
        container: "mp4",
        is_direct: false,
        mux_audio: false,
        camera_device: None,
        direct_audio: None,
        has_pulse_muxed_audio: false,
    })));
    let setup_pending = Arc::new(Mutex::new(None));
    let (taken_sender, taken_receiver) = std::sync::mpsc::channel();
    let (finalize_sender, finalize_receiver) = std::sync::mpsc::channel();
    let cleanup_recording = recording.clone();
    let cleanup_gate = setup_pending.clone();
    let cleanup = std::thread::spawn(move || {
        let active = take_session(&cleanup_recording, &cleanup_gate, Some(1))
            .expect("take session for stop finalization");
        taken_sender.send(()).expect("signal session transfer");
        finalize_receiver
            .recv()
            .expect("finish old output before releasing reservation");
        clear_setup_pending(&cleanup_gate, active.generation);
        active
            .child
            .lock()
            .unwrap()
            .wait()
            .expect("wait for completed encoder");
    });
    taken_receiver
        .recv_timeout(Duration::from_secs(1))
        .expect("session transfer");

    assert!(!reserve_setup(&recording, &setup_pending, 2));
    assert_eq!(*setup_pending.lock().unwrap(), Some(1));
    finalize_sender.send(()).expect("release old reservation");
    cleanup.join().expect("old session finalization");

    assert!(reserve_setup(&recording, &setup_pending, 2));
    clear_setup_pending(&setup_pending, 1);
    assert_eq!(*setup_pending.lock().unwrap(), Some(2));
}

#[test]
fn dropping_module_terminates_live_recording_and_tracks_with_arc_clones_held() {
    let module = ScreenRecorderModule::new(Backend::X11, Arc::new(CameraHub::new()));
    let held_arc = module.recording.clone();
    let video_child = Command::new("sleep")
        .arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn video sleep");
    let video_pid = video_child.id() as libc::pid_t;
    let track_child = Command::new("sleep")
        .arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn track sleep");
    let track_pid = track_child.id() as libc::pid_t;
    let control = Arc::new(PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    });
    *module.recording.lock().unwrap() = Some(ActiveRecording {
        control,
        child: Arc::new(Mutex::new(video_child)),
        stdin: Arc::new(Mutex::new(None)),
        output_path: std::path::PathBuf::from("/tmp/drop-module.mp4"),
        ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
        frame_rate: 30,
        generation: 1,
        pump_done: Some(std::sync::mpsc::channel().1),
        tracks: vec![Track::for_test(
            TrackKind::Microphone,
            std::path::PathBuf::from("/tmp/mic.m4a"),
            track_child,
        )],
        input: None,
        codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
        container: "mp4",
        is_direct: false,
        mux_audio: false,
        camera_device: None,
        direct_audio: None,
        has_pulse_muxed_audio: false,
    });
    drop(module);
    assert!(held_arc.lock().unwrap().is_none());
    assert_eq!(unsafe { libc::kill(video_pid, 0) }, -1);
    assert_eq!(unsafe { libc::kill(track_pid, 0) }, -1);
    drop(held_arc);
}

#[test]
fn dropping_active_recording_does_not_deadlock_while_stdin_lock_is_held() {
    let child = Command::new("sleep")
        .arg("60")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn blocked sleep");
    let pid = child.id() as libc::pid_t;
    let stdin = Arc::new(Mutex::new(None));
    let control = Arc::new(PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    });
    let active = ActiveRecording {
        control,
        child: Arc::new(Mutex::new(child)),
        stdin: stdin.clone(),
        output_path: std::path::PathBuf::from("/tmp/drop-deadlock.mp4"),
        ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
        frame_rate: 30,
        generation: 1,
        pump_done: Some(std::sync::mpsc::channel().1),
        tracks: Vec::new(),
        input: None,
        codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
        container: "mp4",
        is_direct: false,
        mux_audio: false,
        camera_device: None,
        direct_audio: None,
        has_pulse_muxed_audio: false,
    };
    let guard = stdin.lock().unwrap();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        drop(active);
        let _ = done_tx.send(());
    });
    assert!(done_rx.recv_timeout(Duration::from_secs(2)).is_ok());
    drop(guard);
    handle.join().unwrap();
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
}

fn ffmpeg_placeholder_child() -> Child {
    // The duration math never touches the child, so a shell no-op is a
    // cheap stand-in for a real encoder process in tests.
    Command::new("true")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn true")
}

fn assert_first_frame_fallback_to_libx264(
    encoder: ffmpeg::LinuxVideoEncoder,
    config: FfmpegRecordingConfig,
    output_name: &str,
) {
    use std::os::unix::fs::PermissionsExt;

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "poratake-pump-fallback-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("ffmpeg");
    let label = encoder.label();
    std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nfor arg in \"$@\"; do out=\"$arg\"; done\ncase \"$*\" in\n  *\"-c:v {label}\"*) printf partial > \"$out\"; exit 1 ;;\n  *\"-c:v libx264\"*) cat > \"$out\"; exit 0 ;;\n  *) exit 2 ;;\nesac\n"
            ),
        )
        .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();

    let output = dir.join(output_name);
    let (child, stdin) =
        spawn_ffmpeg_with_encoder(&fake, &encoder, &config, &output).expect("spawn fake");
    let child = Arc::new(Mutex::new(child));
    let active_codec = Arc::new(Mutex::new(encoder.codec));
    let control = Arc::new(PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    });
    let (first_tx, first_rx) = std::sync::mpsc::channel();
    *control.first_frame.lock().unwrap() = Some(first_tx);
    let (fatal_tx, fatal_rx) = std::sync::mpsc::channel();
    let fallback = Some(SoftwareFallback {
        binary: fake,
        config: config.clone(),
        output_path: output.clone(),
        child: child.clone(),
        active_codec: active_codec.clone(),
        failed_label: label,
    });
    let frame_control = control.clone();
    let image = Arc::new(RgbaImage::from_pixel(
        config.src_width,
        config.src_height,
        Rgba([9, 8, 7, 255]),
    ));
    let expected = image.as_raw().clone();

    run_pump(
        Box::new(move || {
            frame_control.stop.store(true, Ordering::SeqCst);
            Ok(image.clone())
        }),
        stdin.clone(),
        control.clone(),
        config.frame_rate,
        fatal_tx,
        fallback,
    );

    assert!(first_rx.try_recv().is_ok());
    assert!(fatal_rx.try_recv().is_err());
    assert_eq!(control.frames.load(Ordering::SeqCst), 1);
    assert_eq!(*active_codec.lock().unwrap(), ffmpeg::LinuxVideoCodec::H264);
    drop(stdin.lock().unwrap().take());
    assert!(child.lock().unwrap().wait().unwrap().success());
    let actual = std::fs::read(&output).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(actual, expected);
}

#[test]
fn pump_falls_back_to_libx264_on_first_frame_failure() {
    let base_config = FfmpegRecordingConfig {
        src_width: 256,
        src_height: 256,
        out_width: 256,
        out_height: 256,
        frame_rate: 30,
        rate: ffmpeg::VideoRate::Crf(23),
        container: "mp4",
        fragmented: true,
        audio_sources: MuxAudioSources::default(),
        pcm_audio_input: None,
    };
    assert_first_frame_fallback_to_libx264(
        ffmpeg::LinuxVideoEncoder {
            codec: ffmpeg::LinuxVideoCodec::H264,
            backend: ffmpeg::LinuxVideoBackend::Nvenc,
        },
        base_config.clone(),
        "screen-h264.mp4",
    );
    assert_first_frame_fallback_to_libx264(
        ffmpeg::LinuxVideoEncoder {
            codec: ffmpeg::LinuxVideoCodec::Av1,
            backend: ffmpeg::LinuxVideoBackend::Nvenc,
        },
        FfmpegRecordingConfig {
            out_width: 128,
            out_height: 128,
            rate: ffmpeg::VideoRate::Bitrate(12_000_000),
            audio_sources: MuxAudioSources {
                system: Some("sink.monitor".into()),
                microphone: Some("default".into()),
            },
            ..base_config.clone()
        },
        "screen-av1.mp4",
    );
    assert_first_frame_fallback_to_libx264(
        ffmpeg::LinuxVideoEncoder {
            codec: ffmpeg::LinuxVideoCodec::Hevc,
            backend: ffmpeg::LinuxVideoBackend::Vaapi {
                device: std::path::PathBuf::from("/dev/dri/renderD128"),
            },
        },
        FfmpegRecordingConfig {
            container: "mkv",
            audio_sources: MuxAudioSources {
                system: Some("sink.monitor".into()),
                microphone: None,
            },
            ..base_config
        },
        "screen-hevc.mkv",
    );
}

#[test]
fn missed_frame_slots_computes_exact_overrun_count() {
    let interval = Duration::from_millis(33);
    assert_eq!(missed_frame_slots(Duration::ZERO, interval), 0);
    assert_eq!(missed_frame_slots(Duration::from_millis(32), interval), 0);
    assert_eq!(missed_frame_slots(Duration::from_millis(33), interval), 1);
    assert_eq!(missed_frame_slots(Duration::from_millis(100), interval), 3);
    assert_eq!(
        missed_frame_slots(Duration::from_millis(100), Duration::ZERO),
        0
    );
}

#[test]
fn pump_repeats_latest_frame_on_overrun_to_keep_frame_count_aligned_with_elapsed_time() {
    let frame_rate = 30_u32;
    let frame_interval = Duration::from_secs_f64(1.0 / f64::from(frame_rate));
    let control = Arc::new(PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    });
    let (done_sender, done_receiver) = std::sync::mpsc::channel();
    *control.done.lock().unwrap() = Some(done_sender);
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn raw-frame sink");
    let stdin = Arc::new(Mutex::new(child.stdin.take()));

    let frame_a = Arc::new(RgbaImage::from_pixel(2, 2, Rgba([10, 20, 30, 255])));
    let frame_b = Arc::new(RgbaImage::from_pixel(2, 2, Rgba([40, 50, 60, 255])));
    let frame_c = Arc::new(RgbaImage::from_pixel(2, 2, Rgba([70, 80, 90, 255])));
    let grab_a = frame_a.clone();
    let grab_b = frame_b.clone();
    let grab_c = frame_c.clone();
    let grab_control = control.clone();
    let mut grab_index = 0_usize;
    let (fatal_sender, fatal_receiver) = std::sync::mpsc::channel();

    run_pump(
        Box::new(move || {
            let current = grab_index;
            grab_index += 1;
            match current {
                0 => {
                    *grab_control.pace.lock().unwrap() =
                        Instant::now() - (frame_interval * 4 + Duration::from_millis(5));
                    Ok(grab_a.clone())
                }
                1 => {
                    assert_eq!(grab_control.frames.load(Ordering::SeqCst), 4);
                    *grab_control.pace.lock().unwrap() = Instant::now() - (frame_interval * 12);
                    Ok(grab_b.clone())
                }
                2 => {
                    assert_eq!(grab_control.frames.load(Ordering::SeqCst), 10);
                    grab_control.stop.store(true, Ordering::SeqCst);
                    Ok(grab_c.clone())
                }
                _ => unreachable!("pump should have stopped after grab 2"),
            }
        }),
        stdin.clone(),
        control.clone(),
        frame_rate,
        fatal_sender,
        None,
    );

    assert!(fatal_receiver.try_recv().is_err());
    done_receiver.recv().expect("pump completion");
    drop(stdin.lock().unwrap().take());
    let output = child.wait_with_output().expect("collect piped frames");
    assert!(output.status.success());
    assert_eq!(control.frames.load(Ordering::SeqCst), 11);

    let mut expected = Vec::new();
    for _ in 0..4 {
        expected.extend_from_slice(frame_a.as_raw());
    }
    for _ in 0..6 {
        expected.extend_from_slice(frame_b.as_raw());
    }
    expected.extend_from_slice(frame_c.as_raw());
    assert_eq!(output.stdout, expected);
}

#[test]
fn capabilities_response_matches_linux_contract_schema() {
    use std::os::unix::fs::PermissionsExt;

    let empty = capabilities_for_binary(None);
    assert!(empty.encoders.is_empty());
    assert!(empty.supports_muxed_audio);
    assert!(empty.supports_output_scaling);
    assert!(empty.supports_cursor_capture);
    assert!(empty.supports_fragmented_mp4);
    assert!(empty.supports_mkv);

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "poratake-linux-caps-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("ffmpeg");
    std::fs::write(
            &fake,
            "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"-encoders\" ]; then\n    echo \" V..... av1_nvenc AV1\"\n    echo \" V..... hevc_nvenc HEVC\"\n    echo \" V..... h264_nvenc H264\"\n    echo \" V..... libx264 x264\"\n    exit 0\n  fi\n  if [ \"$arg\" = \"-decoders\" ]; then\n    echo \" VFS..D hevc HEVC\"\n    echo \" VFS..D h264 H264\"\n    exit 0\n  fi\ndone\ncat >/dev/null\nexit 0\n",
        )
        .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

    let probed = capabilities_for_binary(Some(&fake));
    assert_eq!(probed.encoders.len(), 4);
    assert_eq!(probed.encoders[0].codec, "av1");
    assert_eq!(probed.encoders[0].backend, "nvenc");
    assert!(probed.encoders[0].hardware);
    assert!(!probed.encoders[0].can_decode_locally);
    assert_eq!(probed.encoders[1].codec, "hevc");
    assert!(probed.encoders[1].can_decode_locally);
    assert_eq!(probed.encoders[2].codec, "h264");
    assert!(probed.encoders[2].hardware);
    assert_eq!(probed.encoders[3].backend, "libx264");
    assert!(!probed.encoders[3].hardware);

    let auto_encoder = resolve_recording_encoder(&fake, "auto").expect("auto hevc");
    assert_eq!(auto_encoder.label(), "hevc_nvenc");
    let explicit_av1 = resolve_recording_encoder(&fake, "av1").expect("explicit av1");
    assert_eq!(explicit_av1.label(), "av1_nvenc");
    let prores_fallback = resolve_recording_encoder(&fake, "prores").expect("fallback auto");
    assert_eq!(prores_fallback.label(), "hevc_nvenc");

    let mut module = ScreenRecorderModule::new(Backend::Headless, Arc::new(CameraHub::new()));
    let request = Request {
        id: "caps-1".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::Capabilities.id().into(),
        params: None,
    };
    let Reply::Now(Ok(Some(payload))) = module.handle(&request) else {
        panic!("capabilities must return immediate success payload");
    };
    let decoded: ScreenRecorderCapabilities =
        serde_json::from_value(payload).expect("deserialize ScreenRecorderCapabilities");
    assert!(decoded.supports_muxed_audio);
    assert!(decoded.supports_output_scaling);
    assert!(decoded.supports_cursor_capture);
    assert!(decoded.supports_fragmented_mp4);
    assert!(decoded.supports_mkv);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resolved_start_options_honors_defaults_and_overrides() {
    let studio_wire = ScreenRecorderStartRequest {
        output_path: std::path::PathBuf::from("/tmp/project/recording.mov"),
        ..ScreenRecorderStartRequest::default()
    };
    let studio = ResolvedStartOptions::from_wire(&studio_wire);
    assert!(!studio.is_direct);
    assert!(!studio.mux_audio);
    assert!(!studio.capture_cursor);
    assert!(studio.track_cursor);
    assert_eq!(studio.container, "mov");
    assert_eq!(studio.codec, "auto");
    assert_eq!(studio.rate, ffmpeg::VideoRate::Crf(23));
    assert!(studio.fragmented);

    let direct_wire = ScreenRecorderStartRequest {
        output_path: std::path::PathBuf::from("/tmp/Recording.MKV"),
        mode: Some("direct".into()),
        codec: Some("av1".into()),
        bitrate_kbps: Some(15_000),
        output_width: Some(1920),
        output_height: Some(1080),
        ..ScreenRecorderStartRequest::default()
    };
    let direct = ResolvedStartOptions::from_wire(&direct_wire);
    assert!(direct.is_direct);
    assert!(direct.mux_audio);
    assert!(direct.capture_cursor);
    assert!(!direct.track_cursor);
    assert_eq!(direct.container, "mkv");
    assert_eq!(direct.codec, "av1");
    assert_eq!(direct.rate, ffmpeg::VideoRate::Bitrate(15_000_000));
    assert_eq!(direct.output_width, Some(1920));
    assert_eq!(direct.output_height, Some(1080));
    assert!(direct.fragmented);

    let overridden_wire = ScreenRecorderStartRequest {
        output_path: std::path::PathBuf::from("/tmp/out.mkv"),
        mode: Some("direct".into()),
        container: Some("mp4".into()),
        rate_control: Some("cq".into()),
        bitrate_kbps: Some(20_000),
        quality_level: Some(19),
        mux_audio: Some(false),
        capture_cursor: Some(false),
        track_cursor: Some(true),
        fragmented: Some(false),
        ..ScreenRecorderStartRequest::default()
    };
    let overridden = ResolvedStartOptions::from_wire(&overridden_wire);
    assert_eq!(overridden.container, "mp4");
    assert_eq!(overridden.rate, ffmpeg::VideoRate::Crf(19));
    assert!(!overridden.mux_audio);
    assert!(!overridden.capture_cursor);
    assert!(overridden.track_cursor);
    assert!(!overridden.fragmented);
}

#[test]
fn build_recording_ffmpeg_args_handles_muxed_audio_containers_scaling_and_codecs() {
    let av1_nvenc = ffmpeg::LinuxVideoEncoder {
        codec: ffmpeg::LinuxVideoCodec::Av1,
        backend: ffmpeg::LinuxVideoBackend::Nvenc,
    };
    let hevc_vaapi = ffmpeg::LinuxVideoEncoder {
        codec: ffmpeg::LinuxVideoCodec::Hevc,
        backend: ffmpeg::LinuxVideoBackend::Vaapi {
            device: std::path::PathBuf::from("/dev/dri/renderD128"),
        },
    };
    let h264_x264 = x264_encoder();

    let no_audio = build_recording_ffmpeg_args(
        &h264_x264,
        &FfmpegRecordingConfig {
            src_width: 1920,
            src_height: 1080,
            out_width: 1920,
            out_height: 1080,
            frame_rate: 60,
            rate: ffmpeg::VideoRate::Crf(23),
            container: "mp4",
            fragmented: true,
            audio_sources: MuxAudioSources::default(),
            pcm_audio_input: None,
        },
    );
    assert!(!no_audio.contains(&"pulse".to_string()));
    assert!(!no_audio.contains(&"-map".to_string()));
    assert!(!no_audio.contains(&"-filter_complex".to_string()));
    assert!(!no_audio.contains(&"-c:a".to_string()));
    assert!(!no_audio.contains(&"-shortest".to_string()));
    assert_eq!(no_audio.last().map(String::as_str), Some("-y"));

    let system_only_mp4 = build_recording_ffmpeg_args(
        &hevc_vaapi,
        &FfmpegRecordingConfig {
            src_width: 2560,
            src_height: 1440,
            out_width: 1920,
            out_height: 1080,
            frame_rate: 60,
            rate: ffmpeg::VideoRate::Bitrate(12_000_000),
            container: "mp4",
            fragmented: true,
            audio_sources: MuxAudioSources {
                system: Some("alsa_output.pci.monitor".into()),
                microphone: None,
            },
            pcm_audio_input: None,
        },
    );
    let pipe_idx = system_only_mp4
        .iter()
        .position(|arg| arg == "pipe:0")
        .expect("pipe:0");
    let pulse_idx = system_only_mp4
        .iter()
        .position(|arg| arg == "pulse")
        .expect("pulse input");
    let cv_idx = system_only_mp4
        .iter()
        .position(|arg| arg == "-c:v")
        .expect("-c:v");
    assert!(pipe_idx < pulse_idx && pulse_idx < cv_idx);
    assert!(
        system_only_mp4
            .windows(4)
            .any(|w| w == ["-f", "pulse", "-i", "alsa_output.pci.monitor"])
    );
    assert!(system_only_mp4.windows(2).any(|w| w == ["-map", "0:v"]));
    assert!(system_only_mp4.windows(2).any(|w| w == ["-map", "1:a"]));
    assert!(!system_only_mp4.contains(&"-filter_complex".to_string()));
    assert!(system_only_mp4.windows(2).any(|w| w == ["-c:a", "aac"]));
    assert!(system_only_mp4.windows(2).any(|w| w == ["-b:a", "192k"]));
    assert!(
        system_only_mp4
            .windows(2)
            .any(|w| w == ["-vf", "format=nv12,hwupload,scale_vaapi=w=1920:h=1080"])
    );
    assert!(
        system_only_mp4
            .windows(2)
            .any(|w| w == ["-c:v", "hevc_vaapi"])
    );
    assert!(system_only_mp4.windows(2).any(|w| w == ["-tag:v", "hvc1"]));
    assert!(system_only_mp4.contains(&"-shortest".to_string()));
    assert_eq!(system_only_mp4.last().map(String::as_str), Some("-y"));

    let mic_only_mkv = build_recording_ffmpeg_args(
        &av1_nvenc,
        &FfmpegRecordingConfig {
            src_width: 3840,
            src_height: 2160,
            out_width: 1920,
            out_height: 1080,
            frame_rate: 60,
            rate: ffmpeg::VideoRate::Bitrate(10_000_000),
            container: "mkv",
            fragmented: true,
            audio_sources: MuxAudioSources {
                system: None,
                microphone: Some("alsa_input.usb-mic".into()),
            },
            pcm_audio_input: None,
        },
    );
    assert!(
        mic_only_mkv
            .windows(4)
            .any(|w| w == ["-f", "pulse", "-i", "alsa_input.usb-mic"])
    );
    assert!(mic_only_mkv.windows(2).any(|w| w == ["-map", "0:v"]));
    assert!(mic_only_mkv.windows(2).any(|w| w == ["-map", "1:a"]));
    assert!(!mic_only_mkv.contains(&"-filter_complex".to_string()));
    assert!(mic_only_mkv.windows(2).any(|w| w == ["-c:a", "libopus"]));
    assert!(mic_only_mkv.windows(2).any(|w| w == ["-b:a", "128k"]));
    assert!(
        mic_only_mkv
            .windows(2)
            .any(|w| w == ["-vf", "scale=1920:1080"])
    );
    assert!(mic_only_mkv.windows(2).any(|w| w == ["-c:v", "av1_nvenc"]));
    assert!(mic_only_mkv.windows(2).any(|w| w == ["-f", "matroska"]));
    assert!(!mic_only_mkv.contains(&"-movflags".to_string()));
    assert!(mic_only_mkv.contains(&"-shortest".to_string()));

    let both_audio_mp4 = build_recording_ffmpeg_args(
        &h264_x264,
        &FfmpegRecordingConfig {
            src_width: 2560,
            src_height: 1440,
            out_width: 1280,
            out_height: 720,
            frame_rate: 30,
            rate: ffmpeg::VideoRate::Crf(22),
            container: "mp4",
            fragmented: false,
            audio_sources: MuxAudioSources {
                system: Some("sink.monitor".into()),
                microphone: Some("default".into()),
            },
            pcm_audio_input: None,
        },
    );
    assert!(
        both_audio_mp4
            .windows(4)
            .any(|w| w == ["-f", "pulse", "-i", "sink.monitor"])
    );
    assert!(
        both_audio_mp4
            .windows(4)
            .any(|w| w == ["-f", "pulse", "-i", "default"])
    );
    assert!(both_audio_mp4.windows(2).any(|w| {
        w == [
            "-filter_complex",
            "[1:a][2:a]amix=inputs=2:duration=longest:normalize=0[aout]",
        ]
    }));
    assert!(both_audio_mp4.windows(2).any(|w| w == ["-map", "0:v"]));
    assert!(both_audio_mp4.windows(2).any(|w| w == ["-map", "[aout]"]));
    assert!(both_audio_mp4.windows(2).any(|w| w == ["-c:a", "aac"]));
    assert!(both_audio_mp4.windows(2).any(|w| w == ["-b:a", "192k"]));
    assert!(
        both_audio_mp4
            .windows(2)
            .any(|w| w == ["-vf", "scale=1280:720"])
    );
    assert!(
        both_audio_mp4
            .windows(2)
            .any(|w| w == ["-movflags", "+faststart"])
    );
    assert!(both_audio_mp4.contains(&"-shortest".to_string()));
}

#[test]
fn build_recording_ffmpeg_args_supports_pipewire_pcm_fifo_muxed_input() {
    let h264_x264 = x264_encoder();
    let mp4_args = build_recording_ffmpeg_args(
        &h264_x264,
        &FfmpegRecordingConfig {
            src_width: 1920,
            src_height: 1080,
            out_width: 1920,
            out_height: 1080,
            frame_rate: 60,
            rate: ffmpeg::VideoRate::Crf(23),
            container: "mp4",
            fragmented: true,
            audio_sources: MuxAudioSources::default(),
            pcm_audio_input: Some(std::path::PathBuf::from("/tmp/poratake-direct.pcm")),
        },
    );
    assert!(!mp4_args.contains(&"pulse".to_string()));
    assert!(!mp4_args.contains(&"-filter_complex".to_string()));
    assert!(mp4_args.windows(8).any(|w| {
        w == [
            "-f",
            "s16le",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-i",
            "/tmp/poratake-direct.pcm",
        ]
    }));
    assert!(mp4_args.windows(2).any(|w| w == ["-map", "0:v"]));
    assert!(mp4_args.windows(2).any(|w| w == ["-map", "1:a"]));
    assert!(mp4_args.windows(2).any(|w| w == ["-c:a", "aac"]));
    assert!(mp4_args.windows(2).any(|w| w == ["-b:a", "192k"]));
    assert!(mp4_args.contains(&"-shortest".to_string()));

    let mkv_args = build_recording_ffmpeg_args(
        &h264_x264,
        &FfmpegRecordingConfig {
            src_width: 1920,
            src_height: 1080,
            out_width: 1920,
            out_height: 1080,
            frame_rate: 60,
            rate: ffmpeg::VideoRate::Crf(23),
            container: "mkv",
            fragmented: true,
            audio_sources: MuxAudioSources::default(),
            pcm_audio_input: Some(std::path::PathBuf::from("/tmp/poratake-direct.pcm")),
        },
    );
    assert!(mkv_args.windows(2).any(|w| w == ["-c:a", "libopus"]));
    assert!(mkv_args.windows(2).any(|w| w == ["-b:a", "128k"]));
}

#[test]
fn stop_payloads_include_codec_container_and_file_size() {
    let summary = StopSummary {
        output_path: "/tmp/Recording.mp4".into(),
        cursor_path: None,
        camera_path: None,
        keys_path: None,
        system_audio_path: None,
        mic_audio_path: None,
        duration: 12.5,
        codec: "hevc",
        container: "mp4",
        file_size_bytes: 4_194_304,
    };
    let reply = stop_reply_payload(&summary);
    assert_eq!(reply["success"], true);
    assert_eq!(reply["state"], "idle");
    assert_eq!(reply["outputPath"], "/tmp/Recording.mp4");
    assert_eq!(reply["duration"], 12.5);
    assert_eq!(reply["codec"], "hevc");
    assert_eq!(reply["container"], "mp4");
    assert_eq!(reply["fileSizeBytes"], 4_194_304);

    let event = stop_event_payload(&summary);
    assert_eq!(event["outputPath"], "/tmp/Recording.mp4");
    assert_eq!(event["codec"], "hevc");
    assert_eq!(event["container"], "mp4");
    assert_eq!(event["fileSizeBytes"], 4_194_304);
}

#[test]
fn input_recorder_skips_startup_when_cursor_and_keyboard_are_disabled() {
    let rect = CaptureRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    assert!(InputRecorder::start(rect, rect, false, false, None).is_none());
}

fn json_params(
    value: serde_json::Value,
) -> Option<std::collections::HashMap<String, serde_json::Value>> {
    serde_json::from_value(value).ok()
}

#[test]
fn wayland_start_accepts_window_id_validation() {
    let wire = ScreenRecorderStartRequest {
        window_id: Some(42),
        output_path: std::path::PathBuf::from("/tmp/wayland-window.mov"),
        ..ScreenRecorderStartRequest::default()
    };
    assert_eq!(validate_start_request(Backend::Wayland, &wire), Ok(()));
    assert_eq!(validate_start_request(Backend::X11, &wire), Ok(()));
    assert!(matches!(
        validate_start_request(Backend::Headless, &wire),
        Err(("CONFIGURATION_ERROR", _))
    ));

    let mut module = ScreenRecorderModule::new(Backend::Wayland, Arc::new(CameraHub::new()));
    *module.setup_pending.lock().unwrap() = Some(1);
    let request = Request {
        id: "wayland-window-1".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::Start.id().into(),
        params: json_params(serde_json::to_value(&wire).unwrap()),
    };
    let reply = module.handle(&request);
    match reply {
        Reply::Now(Err((_, message))) => {
            assert_ne!(
                message,
                "window recording is only available in X11 sessions"
            );
        }
        _ => panic!("expected synchronous error while setup_pending is reserved"),
    }
}

fn stop_code(module: &mut ScreenRecorderModule) -> String {
    let request = Request {
        id: "stop-1".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::Stop.id().into(),
        params: None,
    };
    match module.handle(&request) {
        Reply::Now(Err((code, _))) => code,
        _ => panic!("expected a synchronous stop error"),
    }
}

#[test]
fn stopping_during_setup_cancels_that_start_once() {
    let mut module = ScreenRecorderModule::new(Backend::X11, Arc::new(CameraHub::new()));
    *module.setup_pending.lock().unwrap() = Some(3);
    *module.cancellable_setup.lock().unwrap() = Some(3);

    assert_eq!(stop_code(&mut module), RECORDING_START_CANCELLED);
    assert!(!claim_setup(&module.cancellable_setup, 3));
    assert_eq!(*module.setup_pending.lock().unwrap(), Some(3));
    assert_eq!(stop_code(&mut module), "INVALID_STATE");
}

#[test]
fn stopping_after_setup_ended_does_not_report_a_cancelled_start() {
    let mut module = ScreenRecorderModule::new(Backend::X11, Arc::new(CameraHub::new()));
    *module.cancellable_setup.lock().unwrap() = Some(3);
    assert_eq!(stop_code(&mut module), "INVALID_STATE");

    *module.setup_pending.lock().unwrap() = Some(4);
    assert_eq!(stop_code(&mut module), "INVALID_STATE");
    assert!(claim_setup(&module.cancellable_setup, 3));
}

fn make_test_control() -> Arc<PumpControl> {
    Arc::new(PumpControl {
        state: AtomicU8::new(STATE_RECORDING),
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(30),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(None),
        done: Mutex::new(None),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    })
}

fn spawn_fake_side_track_ffmpeg(dir: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let fake = dir.join("ffmpeg");
    std::fs::write(
            &fake,
            "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"-encoders\" ]; then\n    echo \" V..... libx264 x264\"\n    exit 0\n  fi\ndone\ncase \"$*\" in\n  *\"-f v4l2\"*|*\"-f pulse\"*) exec sleep 30 ;;\n  *) exec cat >/dev/null ;;\nesac\n",
        )
        .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    fake
}

#[test]
fn live_mid_recording_toggles_update_studio_audio_and_camera_tracks_immediately() {
    use crate::pipewire_audio::{AudioCaptureTarget, PipeWireAudioTrack};

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "poratake-live-studio-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fake_ffmpeg = spawn_fake_side_track_ffmpeg(&dir);
    let camera_hub = Arc::new(CameraHub::new());
    let mut module = ScreenRecorderModule::new(Backend::Wayland, camera_hub.clone());

    let sys_child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn system cat");
    let (sys_pw, _) = PipeWireAudioTrack::for_test_writer(
        AudioCaptureTarget::SystemLoopback,
        sys_child,
        false,
        false,
        0,
    );
    let mic_child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mic cat");
    let (mic_pw, _) = PipeWireAudioTrack::for_test_writer(
        AudioCaptureTarget::Microphone {
            device: Some("usb-mic".into()),
        },
        mic_child,
        false,
        false,
        0,
    );
    let cam_track = spawn_track(
        &fake_ffmpeg,
        &camera_hub,
        TrackKind::Camera,
        None,
        Some("/dev/null"),
        30,
        &dir,
        false,
        0,
    )
    .expect("attach test camera track");

    *module.recording.lock().unwrap() = Some(ActiveRecording {
        control: make_test_control(),
        child: Arc::new(Mutex::new(ffmpeg_placeholder_child())),
        stdin: Arc::new(Mutex::new(None)),
        output_path: dir.join("recording.mov"),
        ffmpeg_binary: fake_ffmpeg.clone(),
        frame_rate: 30,
        generation: 1,
        pump_done: Some(std::sync::mpsc::channel().1),
        tracks: vec![
            Track::for_test_pipewire(TrackKind::System, dir.join("system.m4a"), sys_pw, None),
            Track::for_test_pipewire(
                TrackKind::Microphone,
                dir.join("mic.m4a"),
                mic_pw,
                Some("usb-mic".into()),
            ),
            cam_track,
        ],
        input: None,
        codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
        container: "mov",
        is_direct: false,
        mux_audio: false,
        camera_device: Some("/dev/null".into()),
        direct_audio: None,
        has_pulse_muxed_audio: false,
    });

    let toggle_system = |enabled: bool| Request {
        id: "sys".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::SetSystemAudio.id().into(),
        params: json_params(json!({ "enabled": enabled })),
    };
    let toggle_mic = |enabled: bool, device_id: Option<&str>| Request {
        id: "mic".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::SetMicrophone.id().into(),
        params: json_params(json!({ "enabled": enabled, "deviceId": device_id })),
    };
    let toggle_cam = |enabled: bool| Request {
        id: "cam".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::SetCamera.id().into(),
        params: json_params(json!({ "enabled": enabled })),
    };

    let _ = module.handle(&toggle_system(false));
    assert!(!module.track_prefs.system_enabled(true));
    assert!(
        module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::System)
            .unwrap()
            .is_muted()
    );
    let _ = module.handle(&toggle_system(true));
    assert!(
        !module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::System)
            .unwrap()
            .is_muted()
    );

    let _ = module.handle(&toggle_mic(false, None));
    assert!(!module.track_prefs.microphone_enabled(true));
    assert!(
        module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Microphone)
            .unwrap()
            .is_muted()
    );
    let _ = module.handle(&toggle_mic(true, Some("usb-mic")));
    assert!(
        !module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Microphone)
            .unwrap()
            .is_muted()
    );

    let _ = module.handle(&toggle_cam(false));
    assert!(!module.track_prefs.camera_enabled(true));
    assert!(
        module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Camera)
            .unwrap()
            .is_muted()
    );
    let _ = module.handle(&toggle_cam(true));
    assert!(
        !module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Camera)
            .unwrap()
            .is_muted()
    );

    module.recording.lock().unwrap().take();

    *module.recording.lock().unwrap() = Some(ActiveRecording {
        control: make_test_control(),
        child: Arc::new(Mutex::new(ffmpeg_placeholder_child())),
        stdin: Arc::new(Mutex::new(None)),
        output_path: dir.join("lazy.mov"),
        ffmpeg_binary: fake_ffmpeg,
        frame_rate: 30,
        generation: 2,
        pump_done: Some(std::sync::mpsc::channel().1),
        tracks: Vec::new(),
        input: None,
        codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
        container: "mov",
        is_direct: false,
        mux_audio: false,
        camera_device: Some("/dev/null".into()),
        direct_audio: None,
        has_pulse_muxed_audio: false,
    });

    let _ = module.handle(&toggle_cam(true));
    assert!(
        module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tracks
            .iter()
            .any(|t| t.kind == TrackKind::Camera && !t.is_muted())
    );
    let _ = module.handle(&toggle_cam(false));
    assert!(
        module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tracks
            .iter()
            .any(|t| t.kind == TrackKind::Camera && t.is_muted())
    );

    let _ = module.handle(&toggle_mic(true, Some("default")));
    assert!(
        module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tracks
            .iter()
            .any(|t| t.kind == TrackKind::Microphone && !t.is_muted())
    );
    let _ = module.handle(&toggle_mic(false, None));
    assert!(
        module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tracks
            .iter()
            .any(|t| t.kind == TrackKind::Microphone && t.is_muted())
    );

    drop(module);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn live_mid_recording_toggles_update_direct_mode_audio_mixer_immediately() {
    use crate::pipewire_audio::PcmStreamMixer;

    let fifo_path = direct_audio_fifo_path(99);
    let mixer = Arc::new(PcmStreamMixer::new());
    let direct = DirectAudioPipeline::for_test_fifo(fifo_path.clone(), mixer).expect("test fifo");
    let mut module = ScreenRecorderModule::new(Backend::Wayland, Arc::new(CameraHub::new()));
    *module.recording.lock().unwrap() = Some(ActiveRecording {
        control: make_test_control(),
        child: Arc::new(Mutex::new(ffmpeg_placeholder_child())),
        stdin: Arc::new(Mutex::new(None)),
        output_path: std::path::PathBuf::from("/tmp/direct-live.mp4"),
        ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
        frame_rate: 60,
        generation: 99,
        pump_done: Some(std::sync::mpsc::channel().1),
        tracks: Vec::new(),
        input: None,
        codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
        container: "mp4",
        is_direct: true,
        mux_audio: true,
        camera_device: Some("/dev/null".into()),
        direct_audio: Some(direct),
        has_pulse_muxed_audio: false,
    });

    let _ = module.handle(&Request {
        id: "sys-off".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::SetSystemAudio.id().into(),
        params: json_params(json!({ "enabled": false })),
    });
    assert!(
        module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .direct_audio
            .as_ref()
            .unwrap()
            .is_system_muted()
    );

    let _ = module.handle(&Request {
        id: "sys-on".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::SetSystemAudio.id().into(),
        params: json_params(json!({ "enabled": true })),
    });
    assert!(
        !module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .direct_audio
            .as_ref()
            .unwrap()
            .is_system_muted()
    );

    let _ = module.handle(&Request {
        id: "mic-off".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::SetMicrophone.id().into(),
        params: json_params(json!({ "enabled": false })),
    });
    assert!(
        module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .direct_audio
            .as_ref()
            .unwrap()
            .is_microphone_muted()
    );

    let _ = module.handle(&Request {
        id: "mic-on".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::SetMicrophone.id().into(),
        params: json_params(json!({ "enabled": true, "deviceId": "alsa_input.usb-mic" })),
    });
    {
        let guard = module.recording.lock().unwrap();
        let direct = guard.as_ref().unwrap().direct_audio.as_ref().unwrap();
        assert!(!direct.is_microphone_muted());
        assert_eq!(direct.microphone_device(), Some("alsa_input.usb-mic"));
    }

    let _ = module.handle(&Request {
        id: "pause".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::Pause.id().into(),
        params: None,
    });
    assert!(
        module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .direct_audio
            .as_ref()
            .unwrap()
            .is_paused()
    );

    let _ = module.handle(&Request {
        id: "resume".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::Resume.id().into(),
        params: None,
    });
    assert!(
        !module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .direct_audio
            .as_ref()
            .unwrap()
            .is_paused()
    );

    let _ = module.handle(&Request {
        id: "cam-on-direct".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::SetCamera.id().into(),
        params: json_params(json!({ "enabled": true })),
    });
    assert!(
        module
            .recording
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tracks
            .is_empty()
    );

    drop(module);
    assert!(!fifo_path.exists());
}

#[test]
fn direct_mode_without_pipewire_pipeline_rejects_live_audio_toggles() {
    let mut module = ScreenRecorderModule::new(Backend::X11, Arc::new(CameraHub::new()));
    *module.recording.lock().unwrap() = Some(ActiveRecording {
        control: make_test_control(),
        child: Arc::new(Mutex::new(ffmpeg_placeholder_child())),
        stdin: Arc::new(Mutex::new(None)),
        output_path: std::path::PathBuf::from("/tmp/direct-no-pipewire.mp4"),
        ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
        frame_rate: 60,
        generation: 100,
        pump_done: Some(std::sync::mpsc::channel().1),
        tracks: Vec::new(),
        input: None,
        codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
        container: "mp4",
        is_direct: true,
        mux_audio: true,
        camera_device: None,
        direct_audio: None,
        has_pulse_muxed_audio: false,
    });

    let sys_reply = module.handle(&Request {
        id: "sys-on".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::SetSystemAudio.id().into(),
        params: json_params(json!({ "enabled": true })),
    });
    match sys_reply {
        Reply::Now(Err((code, _))) => assert_eq!(code, "INVALID_STATE"),
        _ => panic!("expected INVALID_STATE error for system audio toggle"),
    }
    assert!(!module.track_prefs.system_enabled(false));

    let mic_reply = module.handle(&Request {
        id: "mic-on".into(),
        module: SCREEN_RECORDER_MODULE.into(),
        method: ScreenRecorderMethod::SetMicrophone.id().into(),
        params: json_params(json!({ "enabled": true })),
    });
    match mic_reply {
        Reply::Now(Err((code, _))) => assert_eq!(code, "INVALID_STATE"),
        _ => panic!("expected INVALID_STATE error for microphone toggle"),
    }
    assert!(!module.track_prefs.microphone_enabled(false));
}
