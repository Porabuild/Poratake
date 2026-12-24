use crate::modules::recording_codecs::has_vendor_encoder;
use std::ops::Deref;
use std::sync::mpsc::{Sender, channel};
use windows::Win32::Foundation::E_NOTIMPL;
use windows::Win32::Media::MediaFoundation::{
    IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult, IMFRealTimeClientEx, IMFSinkWriter,
    IMFTransform, MFASYNC_CALLBACK_QUEUE_MULTITHREADED, MFAllocateSerialWorkQueue, MFPutWorkItem,
    MFT_ENUM_HARDWARE_VENDOR_ID_Attribute, MFUnlockWorkQueue,
};
use windows::core::{GUID, Interface, Result};
use windows_core::{Ref, implement};

const NVIDIA_VENDOR_ID: &str = "VEN_10DE";
const MICROSOFT_VENDOR_ID: &str = "VEN_1414";

pub struct EncoderWriter {
    writer: IMFSinkWriter,
    _nvidia_encoder: Option<ReleasedAfterCallbacks<IMFTransform>>,
}

impl EncoderWriter {
    pub fn new(writer: IMFSinkWriter, video_stream: u32) -> Self {
        let nvidia_encoder = nvidia_encoder(&writer, video_stream);
        Self {
            writer,
            _nvidia_encoder: nvidia_encoder,
        }
    }
}

impl Deref for EncoderWriter {
    type Target = IMFSinkWriter;

    fn deref(&self) -> &IMFSinkWriter {
        &self.writer
    }
}

struct ReleasedAfterCallbacks<T> {
    _target: T,
    queue: SerialQueue,
}

impl<T> Drop for ReleasedAfterCallbacks<T> {
    fn drop(&mut self) {
        self.queue.wait_for_callbacks();
    }
}

struct SerialQueue(u32);

impl SerialQueue {
    fn over(parent: u32) -> Result<Self> {
        unsafe { MFAllocateSerialWorkQueue(parent) }.map(Self)
    }

    fn wait_for_callbacks(&self) {
        let (reached, waiting) = channel();
        let marker: IMFAsyncCallback = QueueMarker { reached }.into();
        let queued = unsafe { MFPutWorkItem(self.0, &marker, None) };
        drop(marker);
        if queued.is_ok() {
            let _ = waiting.recv();
        }
    }
}

impl Drop for SerialQueue {
    fn drop(&mut self) {
        let _ = unsafe { MFUnlockWorkQueue(self.0) };
    }
}

#[implement(IMFAsyncCallback)]
struct QueueMarker {
    reached: Sender<()>,
}

impl IMFAsyncCallback_Impl for QueueMarker_Impl {
    fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Invoke(&self, _result: Ref<'_, IMFAsyncResult>) -> Result<()> {
        let _ = self.reached.send(());
        Ok(())
    }
}

fn nvidia_encoder(
    writer: &IMFSinkWriter,
    video_stream: u32,
) -> Option<ReleasedAfterCallbacks<IMFTransform>> {
    let encoder = stream_encoder(writer, video_stream).ok()?;
    if hardware_vendor(&encoder).ok()? != NVIDIA_VENDOR_ID {
        return None;
    }
    let queue = SerialQueue::over(MFASYNC_CALLBACK_QUEUE_MULTITHREADED).ok()?;
    let client: IMFRealTimeClientEx = encoder.cast().ok()?;
    unsafe { client.SetWorkQueueEx(queue.0, 0) }.ok()?;
    Some(ReleasedAfterCallbacks {
        _target: encoder,
        queue,
    })
}

pub fn vendor_encoder_refused(writer: &IMFSinkWriter, video_stream: u32, codec: &str) -> bool {
    stream_encoder(writer, video_stream)
        .and_then(|encoder| hardware_vendor(&encoder))
        .is_ok_and(|vendor| vendor == MICROSOFT_VENDOR_ID && has_vendor_encoder(codec))
}

fn stream_encoder(writer: &IMFSinkWriter, video_stream: u32) -> Result<IMFTransform> {
    let mut encoder = std::ptr::null_mut();
    unsafe {
        writer.GetServiceForStream(
            video_stream,
            &GUID::zeroed(),
            &IMFTransform::IID,
            &mut encoder,
        )?;
        Ok(IMFTransform::from_raw(encoder))
    }
}

fn hardware_vendor(encoder: &IMFTransform) -> Result<String> {
    unsafe {
        let attributes = encoder.GetAttributes()?;
        let length = attributes.GetStringLength(&MFT_ENUM_HARDWARE_VENDOR_ID_Attribute)? as usize;
        let mut vendor = vec![0; length + 1];
        attributes.GetString(&MFT_ENUM_HARDWARE_VENDOR_ID_Attribute, &mut vendor, None)?;
        Ok(String::from_utf16_lossy(&vendor[..length]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::time::Duration;

    struct Encoder(Sender<()>);

    impl Drop for Encoder {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }

    #[implement(IMFAsyncCallback)]
    struct EncoderCallback {
        started: Sender<()>,
        encoder_released: Mutex<Receiver<()>>,
        observed: Sender<bool>,
    }

    impl IMFAsyncCallback_Impl for EncoderCallback_Impl {
        fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> Result<()> {
            Err(E_NOTIMPL.into())
        }

        fn Invoke(&self, _result: Ref<'_, IMFAsyncResult>) -> Result<()> {
            let _ = self.started.send(());
            let released = self
                .encoder_released
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_millis(100));
            let _ = self
                .observed
                .send(released != Err(RecvTimeoutError::Timeout));
            Ok(())
        }
    }

    #[test]
    fn an_encoder_outlives_its_running_and_queued_callbacks() {
        crate::mf::retain_media_foundation().expect("Media Foundation");
        let queue = SerialQueue::over(MFASYNC_CALLBACK_QUEUE_MULTITHREADED).expect("queue");
        let encoder_queue = SerialQueue::over(queue.0).expect("encoder queue");
        let (released, encoder_released) = channel();
        let (started, callback_started) = channel();
        let (observed, observations) = channel();
        let callback: IMFAsyncCallback = EncoderCallback {
            started,
            encoder_released: Mutex::new(encoder_released),
            observed,
        }
        .into();
        for _ in 0..3 {
            unsafe { MFPutWorkItem(encoder_queue.0, &callback, None) }.expect("callback");
        }
        callback_started.recv().expect("running callback");

        drop(ReleasedAfterCallbacks {
            _target: Encoder(released),
            queue,
        });

        assert_eq!(
            observations.try_iter().collect::<Vec<_>>(),
            [false, false, false]
        );
    }
}
