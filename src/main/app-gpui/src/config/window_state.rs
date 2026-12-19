use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::thread;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::config::store;

pub const SCREENSHOT_EDITOR: &str = "screenshot-editor";
pub const VIDEO_EDITOR: &str = "video-editor";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct WindowSize {
    width: f32,
    height: f32,
}

enum WriteRequest {
    Save(PathBuf, HashMap<String, WindowSize>),
    Flush(Sender<()>),
}

fn path() -> PathBuf {
    store::config_dir().join("window-state.json")
}

fn load() -> HashMap<String, WindowSize> {
    let Ok(bytes) = fs::read_to_string(path()) else {
        return HashMap::new();
    };
    serde_json::from_str(&bytes).unwrap_or_default()
}

fn save_to(target: &Path, state: &HashMap<String, WindowSize>) {
    if let Some(parent) = target.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(bytes) = serde_json::to_string_pretty(state) else {
        return;
    };
    let _ = crate::util::atomic_file::write(target, bytes.as_bytes());
}

fn run_writer(rx: mpsc::Receiver<WriteRequest>) {
    let mut pending: Option<(PathBuf, HashMap<String, WindowSize>)> = None;
    let mut waiters: Vec<Sender<()>> = Vec::new();

    let apply = |request: WriteRequest,
                 pending: &mut Option<(PathBuf, HashMap<String, WindowSize>)>,
                 waiters: &mut Vec<Sender<()>>| {
        match request {
            WriteRequest::Save(target, state) => {
                if pending
                    .as_ref()
                    .is_some_and(|(current_path, _)| current_path != &target)
                {
                    if let Some((previous_path, previous_state)) = pending.take() {
                        save_to(&previous_path, &previous_state);
                    }
                }
                *pending = Some((target, state));
            }
            WriteRequest::Flush(reply) => waiters.push(reply),
        }
    };

    while let Ok(first) = rx.recv() {
        apply(first, &mut pending, &mut waiters);
        while let Ok(next) = rx.try_recv() {
            apply(next, &mut pending, &mut waiters);
        }
        if let Some((target, state)) = pending.take() {
            save_to(&target, &state);
        }
        for reply in waiters.drain(..) {
            let _ = reply.send(());
        }
    }
}

fn spawn_writer() -> Option<Sender<WriteRequest>> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("window-state-writer".into())
        .spawn(move || run_writer(rx))
        .ok()?;
    Some(tx)
}

static WRITER: OnceLock<Option<Sender<WriteRequest>>> = OnceLock::new();
static CACHE: Mutex<Option<HashMap<String, WindowSize>>> = Mutex::new(None);

fn writer() -> Option<&'static Sender<WriteRequest>> {
    WRITER.get_or_init(spawn_writer).as_ref()
}

pub fn flush() {
    let Some(tx) = WRITER.get().and_then(Option::as_ref) else {
        return;
    };
    let (reply_tx, reply_rx) = mpsc::channel();
    if tx.send(WriteRequest::Flush(reply_tx)).is_ok() {
        let _ = reply_rx.recv();
    }
}

pub fn get(id: &str) -> Option<(f32, f32)> {
    let mut cache = CACHE.lock();
    if cache.is_none() {
        *cache = Some(load());
    }
    cache
        .as_ref()
        .and_then(|state| state.get(id).map(|size| (size.width, size.height)))
}

pub fn set(id: &str, width: f32, height: f32) {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return;
    }
    let snapshot = {
        let mut cache = CACHE.lock();
        if cache.is_none() {
            *cache = Some(load());
        }
        let Some(state) = cache.as_mut() else {
            return;
        };
        if let Some(existing) = state.get(id) {
            if (existing.width - width).abs() < f32::EPSILON
                && (existing.height - height).abs() < f32::EPSILON
            {
                return;
            }
        }
        state.insert(id.to_string(), WindowSize { width, height });
        state.clone()
    };
    let target = path();
    match writer() {
        Some(tx) => {
            if tx
                .send(WriteRequest::Save(target.clone(), snapshot.clone()))
                .is_err()
            {
                save_to(&target, &snapshot);
            }
        }
        None => save_to(&target, &snapshot),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_editor_id_matches_electron() {
        assert_eq!(SCREENSHOT_EDITOR, "screenshot-editor");
        assert_eq!(VIDEO_EDITOR, "video-editor");
    }

    #[test]
    fn coalescing_writer_persists_latest_snapshot_atomically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("window-state.json");
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || run_writer(rx));

        for step in 1..=20 {
            let mut state = HashMap::new();
            state.insert(
                VIDEO_EDITOR.to_string(),
                WindowSize {
                    width: 800.0 + step as f32,
                    height: 600.0 + step as f32,
                },
            );
            tx.send(WriteRequest::Save(target.clone(), state)).unwrap();
        }
        let (done_tx, done_rx) = mpsc::channel();
        tx.send(WriteRequest::Flush(done_tx)).unwrap();
        done_rx.recv().unwrap();
        drop(tx);
        handle.join().unwrap();

        let saved: HashMap<String, WindowSize> =
            serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(
            saved.get(VIDEO_EDITOR),
            Some(&WindowSize {
                width: 820.0,
                height: 620.0,
            })
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
