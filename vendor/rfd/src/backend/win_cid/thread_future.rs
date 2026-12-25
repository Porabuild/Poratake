use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

struct FutureState<R> {
    waker: Option<Waker>,
    data: Option<R>,
    panicked: bool,
}

struct PanicGuard<'a, R> {
    state: &'a Mutex<FutureState<R>>,
    armed: bool,
}

impl<R> Drop for PanicGuard<'_, R> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.panicked = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

pub struct ThreadFuture<R> {
    state: Arc<Mutex<FutureState<R>>>,
}

impl<R: Send + 'static> ThreadFuture<R> {
    pub fn new<F: FnOnce(&mut Option<R>) + Send + 'static>(f: F) -> Self {
        let state = Arc::new(Mutex::new(FutureState {
            waker: None,
            data: None,
            panicked: false,
        }));

        {
            let state = state.clone();
            std::thread::spawn(move || {
                let mut guard = PanicGuard {
                    state: &state,
                    armed: true,
                };
                let mut result = None;
                f(&mut result);
                guard.armed = false;

                let waker = {
                    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                    state.data = result;
                    state.waker.take()
                };
                if let Some(waker) = waker {
                    waker.wake();
                }
            });
        }

        Self { state }
    }
}

impl<R> std::future::Future for ThreadFuture<R> {
    type Output = R;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.panicked {
            panic!("ThreadFuture worker panicked");
        }
        if let Some(data) = state.data.take() {
            return Poll::Ready(data);
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::sync::mpsc::SyncSender;
    use std::task::{RawWaker, RawWakerVTable};
    use std::time::Duration;

    fn channel_waker(sender: SyncSender<()>) -> Waker {
        unsafe fn clone(data: *const ()) -> RawWaker {
            let sender = &*(data as *const SyncSender<()>);
            RawWaker::new(
                Box::into_raw(Box::new(sender.clone())) as *const (),
                &VTABLE,
            )
        }
        unsafe fn wake(data: *const ()) {
            let sender = Box::from_raw(data as *mut SyncSender<()>);
            let _ = sender.try_send(());
        }
        unsafe fn wake_by_ref(data: *const ()) {
            let sender = &*(data as *const SyncSender<()>);
            let _ = sender.try_send(());
        }
        unsafe fn drop_waker(data: *const ()) {
            drop(Box::from_raw(data as *mut SyncSender<()>));
        }
        const VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake_by_ref, drop_waker);
        unsafe {
            Waker::from_raw(RawWaker::new(
                Box::into_raw(Box::new(sender)) as *const (),
                &VTABLE,
            ))
        }
    }

    #[test]
    fn thread_future_delivers_result_without_lost_wakeup() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
        let mut future = ThreadFuture::new(move |out| {
            let _ = rx.recv();
            *out = Some(42_u32);
        });
        let waker = channel_waker(wake_tx);
        let mut cx = Context::from_waker(&waker);
        assert!(matches!(Pin::new(&mut future).poll(&mut cx), Poll::Pending));
        tx.send(()).unwrap();
        wake_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(
            Pin::new(&mut future).poll(&mut cx),
            Poll::Ready(42)
        ));
    }

    #[test]
    fn thread_future_wakes_and_propagates_worker_panic() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
        let mut future = ThreadFuture::<u32>::new(move |_out| {
            let _ = rx.recv();
            panic!("boom");
        });
        let waker = channel_waker(wake_tx);
        let mut cx = Context::from_waker(&waker);
        assert!(matches!(Pin::new(&mut future).poll(&mut cx), Poll::Pending));
        tx.send(()).unwrap();
        wake_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = Pin::new(&mut future).poll(&mut cx);
        }));
        assert!(result.is_err());
    }
}
