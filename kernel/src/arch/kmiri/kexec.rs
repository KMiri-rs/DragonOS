//! Starting another kernel: the machine runs only this one.
use alloc::rc::Rc;
use system_error::SystemError;

use crate::{init::kexec::Kimage, libs::spinlock::SpinLock};

pub fn machine_kexec_prepare(_kimage: Rc<SpinLock<Kimage>>) -> Result<(), SystemError> {
    Err(SystemError::ENOSYS)
}

pub fn init_pgtable(_kimage: Rc<SpinLock<Kimage>>) -> Result<(), SystemError> {
    Err(SystemError::ENOSYS)
}

pub fn machine_kexec(_kimage: Rc<SpinLock<Kimage>>) {
    unreachable!("machine_kexec_prepare fails")
}
