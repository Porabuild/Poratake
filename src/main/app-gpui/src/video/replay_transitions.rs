use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

pub(super) struct ReplayTransitions {
    latest: AtomicU64,
    turn: Mutex<()>,
}

impl ReplayTransitions {
    pub(super) const fn new() -> Self {
        Self {
            latest: AtomicU64::new(0),
            turn: Mutex::new(()),
        }
    }

    pub(super) fn begin(&self) -> u64 {
        self.latest.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(super) fn is_latest(&self, transition: u64) -> bool {
        self.latest.load(Ordering::SeqCst) == transition
    }

    pub(super) fn run_if_latest<T>(
        &self,
        transition: u64,
        operation: impl FnOnce() -> T,
    ) -> Option<T> {
        let _turn = self.turn.lock();
        self.is_latest(transition).then(operation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::sync::Arc;

    #[test]
    fn a_superseded_transition_never_runs() {
        let transitions = ReplayTransitions::new();
        let start = transitions.begin();
        let stop = transitions.begin();

        assert_eq!(transitions.run_if_latest(start, || "started"), None);
        assert_eq!(
            transitions.run_if_latest(stop, || "stopped"),
            Some("stopped")
        );
    }

    #[test]
    fn a_stop_waits_for_the_start_it_supersedes() {
        let transitions = Arc::new(ReplayTransitions::new());
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (log_tx, log_rx) = mpsc::channel();

        let start = transitions.begin();
        let starting = {
            let transitions = transitions.clone();
            let log = log_tx.clone();
            std::thread::spawn(move || {
                transitions.run_if_latest(start, || {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    log.send("start").unwrap();
                })
            })
        };
        entered_rx.recv().unwrap();

        let stop = transitions.begin();
        let stopping = {
            let transitions = transitions.clone();
            std::thread::spawn(move || {
                transitions.run_if_latest(stop, || log_tx.send("stop").unwrap())
            })
        };
        release_tx.send(()).unwrap();

        assert!(starting.join().unwrap().is_some());
        assert!(stopping.join().unwrap().is_some());
        assert_eq!(log_rx.iter().collect::<Vec<_>>(), ["start", "stop"]);
        assert!(!transitions.is_latest(start));
    }
}
