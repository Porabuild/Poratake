use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum RecorderState {
    Idle,
    Starting,
    Stopping,
    Recording,
    Paused,
}

impl RecorderState {
    const ALL: [Self; 5] = [
        Self::Idle,
        Self::Starting,
        Self::Stopping,
        Self::Recording,
        Self::Paused,
    ];

    fn decode(value: u8) -> Self {
        Self::ALL[usize::from(value)]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(
    all(not(target_os = "macos"), not(test)),
    expect(
        dead_code,
        reason = "only the macOS daemon confirms pauses and stops asynchronously"
    )
)]
pub(super) enum Transition {
    Started,
    StartPending,
    StartConfirmed,
    PauseConfirmed,
    ResumeConfirmed,
    StopPending,
    StopFailed(RecorderState),
    Stopped,
}

fn next(state: RecorderState, transition: Transition) -> Option<RecorderState> {
    use RecorderState::{Idle, Paused, Recording, Starting, Stopping};
    match (state, transition) {
        (Idle, Transition::Started)
        | (Starting, Transition::StartConfirmed)
        | (Paused, Transition::ResumeConfirmed) => Some(Recording),
        (Idle, Transition::StartPending) => Some(Starting),
        (Recording, Transition::PauseConfirmed) => Some(Paused),
        (Starting | Recording | Paused, Transition::StopPending) => Some(Stopping),
        (Stopping, Transition::StopFailed(previous @ (Starting | Recording | Paused))) => {
            Some(previous)
        }
        (_, Transition::Stopped) => Some(Idle),
        _ => None,
    }
}

static STATE: AtomicU8 = AtomicU8::new(RecorderState::Idle as u8);

fn apply_to(cell: &AtomicU8, transition: Transition) -> bool {
    cell.try_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
        next(RecorderState::decode(current), transition).map(|state| state as u8)
    })
    .is_ok()
}

pub(super) fn apply(transition: Transition) -> bool {
    apply_to(&STATE, transition)
}

pub fn state() -> RecorderState {
    RecorderState::decode(STATE.load(Ordering::SeqCst))
}

pub fn is_recording() -> bool {
    state() != RecorderState::Idle
}

#[cfg(test)]
mod tests {
    use super::RecorderState::{Idle, Paused, Recording, Starting, Stopping};
    use super::*;

    fn transitions() -> impl Iterator<Item = Transition> {
        [
            Transition::Started,
            Transition::StartPending,
            Transition::StartConfirmed,
            Transition::PauseConfirmed,
            Transition::ResumeConfirmed,
            Transition::StopPending,
            Transition::Stopped,
        ]
        .into_iter()
        .chain(RecorderState::ALL.map(Transition::StopFailed))
    }

    #[test]
    fn every_state_survives_the_atomic_encoding() {
        for state in RecorderState::ALL {
            assert_eq!(RecorderState::decode(state as u8), state);
        }
    }

    #[test]
    fn transitions_follow_the_recording_lifecycle() {
        for state in RecorderState::ALL {
            for transition in transitions() {
                let Some(after) = next(state, transition) else {
                    continue;
                };
                if state == Idle && after != Idle {
                    assert!(
                        matches!(transition, Transition::Started | Transition::StartPending),
                        "{transition:?} left Idle without a start"
                    );
                }
                if state != Idle && after == Idle {
                    assert_eq!(transition, Transition::Stopped, "{state:?} ended early");
                }
                if state == Stopping && transition != Transition::Stopped {
                    assert!(
                        matches!(transition, Transition::StopFailed(_)),
                        "{transition:?} landed while stopping"
                    );
                    assert!(matches!(after, Starting | Recording | Paused));
                }
                if after == Paused && state != Stopping {
                    assert_eq!((state, transition), (Recording, Transition::PauseConfirmed));
                }
            }
        }
    }

    #[test]
    fn a_late_start_confirmation_cannot_revive_a_stopped_recording() {
        let cell = AtomicU8::new(Idle as u8);
        for transition in [
            Transition::StartPending,
            Transition::StopPending,
            Transition::Stopped,
        ] {
            assert!(apply_to(&cell, transition));
        }
        assert!(!apply_to(&cell, Transition::StartConfirmed));
        assert_eq!(RecorderState::decode(cell.load(Ordering::SeqCst)), Idle);
    }

    #[test]
    fn every_state_is_reachable_and_one_stop_from_idle() {
        let mut reached = vec![Idle];
        let mut frontier = vec![Idle];
        while let Some(state) = frontier.pop() {
            assert_eq!(next(state, Transition::Stopped), Some(Idle));
            for after in transitions().filter_map(|transition| next(state, transition)) {
                if !reached.contains(&after) {
                    reached.push(after);
                    frontier.push(after);
                }
            }
        }
        assert_eq!(reached.len(), RecorderState::ALL.len());
    }

    #[test]
    fn concurrent_starts_admit_exactly_one_recording() {
        let cell = AtomicU8::new(Idle as u8);
        let admitted = std::thread::scope(|scope| {
            let starts: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| apply_to(&cell, Transition::Started)))
                .collect();
            starts
                .into_iter()
                .map(|start| start.join().unwrap())
                .filter(|&admitted| admitted)
                .count()
        });
        assert_eq!(admitted, 1);
        assert_eq!(
            RecorderState::decode(cell.load(Ordering::SeqCst)),
            Recording
        );
    }
}
