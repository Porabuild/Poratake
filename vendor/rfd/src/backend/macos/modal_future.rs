use block2::Block;
use dispatch2::run_on_main;
use objc2::rc::Retained;
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{NSApplication, NSModalResponse, NSWindow};

use std::pin::Pin;
use std::sync::{Arc, Mutex};

use std::task::{Context, Poll, Waker};

use super::utils::activate_cocoa_multithreading;

pub(super) trait AsModal {
    fn inner_modal(&self) -> &(impl InnerModal + 'static);
}

pub(super) trait InnerModal: ClassType + MainThreadOnly {
    fn begin_modal(&self, window: &NSWindow, handler: &Block<dyn Fn(NSModalResponse)>);
    fn begin_windowless(&self, _handler: &Block<dyn Fn(NSModalResponse)>) -> bool {
        false
    }
    fn run_modal(&self) -> NSModalResponse;
}

struct FutureState<R, D> {
    waker: Option<Waker>,
    data: Option<R>,
    modal: Option<D>,
}

unsafe impl<R, D> Send for FutureState<R, D> {}

pub(super) struct ModalFuture<R, D> {
    state: Arc<Mutex<FutureState<R, D>>>,
}

unsafe impl<R, D> Send for ModalFuture<R, D> {}

impl<R: 'static + Default, D: AsModal + 'static> ModalFuture<R, D> {
    pub fn new<F, DBULD: FnOnce(MainThreadMarker) -> D + Send>(
        win: Option<Retained<NSWindow>>,
        build_modal: DBULD,
        cb: F,
    ) -> Self
    where
        F: Fn(&mut D, isize) -> R + Send + 'static,
    {
        activate_cocoa_multithreading();

        let state = Arc::new(Mutex::new(FutureState {
            waker: None,
            data: None,
            modal: None,
        }));

        let dialog_callback = move |state: Arc<Mutex<FutureState<R, D>>>,
                                    result: NSModalResponse| {
            let mut state = state.lock().unwrap();
            // take() to drop it when it's safe to do so
            state.data = if let Some(mut modal) = state.modal.take() {
                Some((cb)(&mut modal, result))
            } else {
                Some(Default::default())
            };
            if let Some(waker) = state.waker.take() {
                waker.wake();
            }
        };

        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let app = NSApplication::sharedApplication(mtm);

        if unsafe { app.isRunning() } {
            let state = state.clone();

            struct WindowWrapper(Option<Retained<NSWindow>>);
            unsafe impl Send for WindowWrapper {}
            let window = WindowWrapper(win);

            run_on_main(move |mtm| {
                let window = window;
                let app = NSApplication::sharedApplication(mtm);
                let parent = match window.0 {
                    Some(w) => (w.isVisible() && !w.isMiniaturized()).then_some(w),
                    None => app
                        .mainWindow()
                        .filter(|w| w.isVisible() && !w.isMiniaturized()),
                };
                let dialog_callback = std::rc::Rc::new(dialog_callback);

                let completion = {
                    let state = state.clone();
                    let dialog_callback = dialog_callback.clone();
                    block2::RcBlock::new(move |result| {
                        dialog_callback(state.clone(), result);
                    })
                };

                let modal = build_modal(mtm);
                let inner = modal.inner_modal().retain();

                state.lock().unwrap().modal = Some(modal);

                if let Some(parent) = parent {
                    inner.begin_modal(&parent, &completion);
                } else if !inner.begin_windowless(&completion) {
                    let ret = inner.run_modal();
                    dialog_callback(state.clone(), ret);
                }
            });
        } else {
            eprintln!("\n Hi! It looks like you are running async dialog in unsupported environment, I will fallback to sync dialog for you. \n");

            if let Some(mtm) = MainThreadMarker::new() {
                let modal = build_modal(mtm);
                let inner = modal.inner_modal().retain();

                state.lock().unwrap().modal = Some(modal);

                let ret = inner.run_modal();

                dialog_callback(state.clone(), ret);
            } else {
                panic!("Fallback Sync Dialog Must Be Spawned On Main Thread (Why? If async dialog is unsupported in this env, it also means that spawning dialogs outside of main thread is also inpossible");
            }
        }

        Self { state }
    }
}

impl<R, D> std::future::Future for ModalFuture<R, D> {
    type Output = R;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self.state.lock().unwrap();

        if state.data.is_some() {
            Poll::Ready(state.data.take().unwrap())
        } else {
            state.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}
