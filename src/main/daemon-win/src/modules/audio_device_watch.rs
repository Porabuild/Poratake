use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, eMultimedia,
};
use windows::core::{PCWSTR, Result, implement};

#[derive(Default)]
struct DeviceChanges {
    any: AtomicBool,
    default_endpoint: AtomicBool,
}

#[implement(IMMNotificationClient)]
struct DeviceChangeListener {
    flow: EDataFlow,
    changes: Arc<DeviceChanges>,
}

impl DeviceChangeListener {
    fn record_change(&self) {
        self.changes.any.store(true, Ordering::Release);
    }
}

impl IMMNotificationClient_Impl for DeviceChangeListener_Impl {
    fn OnDeviceStateChanged(&self, _device: &PCWSTR, _state: DEVICE_STATE) -> Result<()> {
        self.record_change();
        Ok(())
    }

    fn OnDeviceAdded(&self, _device: &PCWSTR) -> Result<()> {
        self.record_change();
        Ok(())
    }

    fn OnDeviceRemoved(&self, _device: &PCWSTR) -> Result<()> {
        self.record_change();
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _device: &PCWSTR) -> Result<()> {
        if flow != self.flow || role != eMultimedia {
            return Ok(());
        }
        self.changes.default_endpoint.store(true, Ordering::Release);
        self.record_change();
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _device: &PCWSTR, _key: &PROPERTYKEY) -> Result<()> {
        self.record_change();
        Ok(())
    }
}

pub(super) struct AudioDeviceWatcher {
    enumerator: IMMDeviceEnumerator,
    listener: IMMNotificationClient,
    changes: Arc<DeviceChanges>,
}

impl AudioDeviceWatcher {
    pub(super) fn register(enumerator: IMMDeviceEnumerator, flow: EDataFlow) -> Result<Self> {
        let changes = Arc::new(DeviceChanges::default());
        let listener: IMMNotificationClient = DeviceChangeListener {
            flow,
            changes: changes.clone(),
        }
        .into();
        unsafe { enumerator.RegisterEndpointNotificationCallback(&listener) }?;
        Ok(Self {
            enumerator,
            listener,
            changes,
        })
    }

    pub(super) fn take_change(&self) -> bool {
        self.changes.any.swap(false, Ordering::AcqRel)
    }

    pub(super) fn take_default_change(&self) -> bool {
        self.changes.default_endpoint.swap(false, Ordering::AcqRel)
    }
}

impl Drop for AudioDeviceWatcher {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .enumerator
                .UnregisterEndpointNotificationCallback(&self.listener);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::Audio::{DEVICE_STATE_UNPLUGGED, eCapture, eConsole, eRender};

    fn listener(changes: &Arc<DeviceChanges>) -> IMMNotificationClient {
        DeviceChangeListener {
            flow: eRender,
            changes: changes.clone(),
        }
        .into()
    }

    fn take(flag: &AtomicBool) -> bool {
        flag.swap(false, Ordering::AcqRel)
    }

    #[test]
    fn default_changes_only_count_for_the_captured_endpoint() {
        let changes = Arc::new(DeviceChanges::default());
        let listener = listener(&changes);
        unsafe {
            listener
                .OnDefaultDeviceChanged(eCapture, eMultimedia, PCWSTR::null())
                .unwrap();
            listener
                .OnDefaultDeviceChanged(eRender, eConsole, PCWSTR::null())
                .unwrap();
        }
        assert!(!take(&changes.default_endpoint));

        unsafe { listener.OnDefaultDeviceChanged(eRender, eMultimedia, PCWSTR::null()) }.unwrap();
        assert!(take(&changes.default_endpoint));
        assert!(!take(&changes.default_endpoint));
    }

    #[test]
    fn unplugging_a_device_records_a_change() {
        let changes = Arc::new(DeviceChanges::default());
        let listener = listener(&changes);
        unsafe { listener.OnDeviceStateChanged(PCWSTR::null(), DEVICE_STATE_UNPLUGGED) }.unwrap();
        assert!(take(&changes.any));
        assert!(!take(&changes.default_endpoint));
    }
}
