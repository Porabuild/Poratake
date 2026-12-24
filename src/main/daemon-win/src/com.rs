use std::marker::PhantomData;
use std::sync::OnceLock;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoIncrementMTAUsage, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::{Interface, Result};

static PROCESS_MTA: OnceLock<Result<()>> = OnceLock::new();

pub fn retain_process_mta() -> Result<()> {
    PROCESS_MTA
        .get_or_init(|| unsafe { CoIncrementMTAUsage() }.map(|_| ()))
        .clone()
}

pub struct MtaGuard {
    should_uninit: bool,
    _not_send_sync: PhantomData<*const ()>,
}

impl MtaGuard {
    pub fn enter() -> Result<Self> {
        retain_process_mta()?;
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
        Ok(Self {
            should_uninit: true,
            _not_send_sync: PhantomData,
        })
    }

    pub fn try_enter() -> Self {
        let _ = retain_process_mta();
        let should_uninit = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        Self {
            should_uninit,
            _not_send_sync: PhantomData,
        }
    }

    pub fn is_entered(&self) -> bool {
        self.should_uninit
    }
}

impl Drop for MtaGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

pub struct StaGuard {
    _not_send_sync: PhantomData<*const ()>,
}

impl StaGuard {
    pub fn enter() -> Result<Self> {
        retain_process_mta()?;
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
        Ok(Self {
            _not_send_sync: PhantomData,
        })
    }
}

impl Drop for StaGuard {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

pub struct WinRtMtaGuard {
    _not_send_sync: PhantomData<*const ()>,
}

impl WinRtMtaGuard {
    pub fn enter() -> Result<Self> {
        retain_process_mta()?;
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
        Ok(Self {
            _not_send_sync: PhantomData,
        })
    }
}

impl Drop for WinRtMtaGuard {
    fn drop(&mut self) {
        unsafe {
            RoUninitialize();
        }
    }
}

pub struct MtaInterface<T: Interface> {
    interface: T,
}

unsafe impl<T: Interface> Send for MtaInterface<T> {}
unsafe impl<T: Interface> Sync for MtaInterface<T> {}

impl<T: Interface> MtaInterface<T> {
    pub fn new(interface: T) -> Self {
        Self { interface }
    }

    pub unsafe fn with<R>(&self, action: impl FnOnce(&T) -> R) -> R {
        action(&self.interface)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::MediaFoundation::{
        IMFSourceReader, MF_VERSION, MFCreateAttributes, MFSTARTUP_FULL, MFStartup,
    };
    use windows::core::GUID;

    const TEST_KEY: GUID = GUID::from_u128(0x2f3d6a4c_0f1b_4d64_9a0e_6f5c1b2d3e40);

    #[test]
    fn retaining_the_process_apartment_is_idempotent() {
        assert!(retain_process_mta().is_ok());
        assert!(retain_process_mta().is_ok());
    }

    #[test]
    fn mta_interfaces_move_between_threads_without_a_marshaling_proxy() {
        fn assert_shareable<T: Send + Sync>() {}
        assert_shareable::<MtaInterface<IMFSourceReader>>();

        let _apartment = MtaGuard::enter().expect("MTA apartment");
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.expect("Media Foundation");
        let mut attributes = None;
        unsafe { MFCreateAttributes(&mut attributes, 1) }.expect("attributes");
        let shared = MtaInterface::new(attributes.expect("attributes"));

        let read = std::thread::spawn(move || {
            let _apartment = MtaGuard::enter().expect("MTA apartment");
            unsafe {
                shared.with(|attributes| {
                    attributes.SetUINT32(&TEST_KEY, 7)?;
                    attributes.GetUINT32(&TEST_KEY)
                })
            }
        })
        .join()
        .expect("worker thread");

        assert_eq!(read.expect("attribute round-trip"), 7);
    }

    #[test]
    fn sta_and_winrt_mta_guards_enter_on_fresh_threads() {
        std::thread::spawn(|| {
            let _sta = StaGuard::enter().expect("STA apartment");
        })
        .join()
        .expect("STA thread");

        std::thread::spawn(|| {
            let _winrt = WinRtMtaGuard::enter().expect("WinRT MTA apartment");
        })
        .join()
        .expect("WinRT MTA thread");
    }
}
