//! The accesses of the kernel to user memory that may fault.
//!
//! KMiri's copy stops at the first byte whose page faults, and tells the
//! address and the kind of the access. The kernel then handles the page fault
//! ([`kernel_page_fault`]): either it maps the page, and the access goes on
//! from that byte, or the access ends there, and its caller returns `EFAULT`.
use super::{
    super::primitives::{
        irq_disable, irq_enable, irq_is_enabled, kern_miri_atomic_cmpxchg_u32,
        kern_miri_atomic_load_u32, kern_miri_copy, kern_miri_fill,
    },
    fault::{kernel_page_fault, Fault},
};
use crate::mm::VirtAddr;

/// What an access did.
enum Access {
    Done,
    /// Its page is mapped now: it is made again.
    Again,
    Failed,
}

/// After an access that KMiri ended with `fault`. Its flags: bit 0, there was
/// a fault; bit 1, the page is present; bit 2, the access writes.
fn after_access([address, flags]: [usize; 2]) -> Access {
    if flags & 1 == 0 {
        return Access::Done;
    }
    let fault = Fault {
        address: VirtAddr::new(address),
        present: flags & 0b10 != 0,
        write: flags & 0b100 != 0,
    };
    // A fault enters the kernel with interrupts disabled, and leaves them as
    // the access had them.
    let enabled = irq_is_enabled();
    irq_disable();
    let mapped = unsafe { kernel_page_fault(fault, enabled) };
    if enabled {
        irq_enable();
    } else {
        irq_disable();
    }
    if mapped {
        Access::Again
    } else {
        Access::Failed
    }
}

/// Copies `len` bytes; returns the number of bytes not copied.
pub(super) unsafe fn copy(mut dst: *mut u8, mut src: *const u8, mut len: usize) -> usize {
    loop {
        let mut fault = [0; 2];
        let done = kern_miri_copy(dst, src, len, &mut fault);
        (dst, src, len) = (dst.wrapping_add(done), src.wrapping_add(done), len - done);
        if !matches!(after_access(fault), Access::Again) {
            return len;
        }
    }
}

/// Sets `len` bytes to `value`; returns the number of bytes not set.
pub(super) unsafe fn fill(mut dst: *mut u8, value: u8, mut len: usize) -> usize {
    loop {
        let mut fault = [0; 2];
        let done = kern_miri_fill(dst, value, len, &mut fault);
        (dst, len) = (dst.wrapping_add(done), len - done);
        if !matches!(after_access(fault), Access::Again) {
            return len;
        }
    }
}

/// One access to an aligned `u32`, made again until it is done or fails.
unsafe fn atomic(access: impl Fn(&mut [usize; 2]) -> u32) -> Result<u32, ()> {
    loop {
        let mut fault = [0; 2];
        let value = access(&mut fault);
        match after_access(fault) {
            Access::Done => return Ok(value),
            Access::Again => {}
            Access::Failed => return Err(()),
        }
    }
}

// The accesses of `libs/futex/futex.rs`, which runs them with page faults
// disabled: a fault makes them fail.

pub(crate) unsafe fn futex_load(uaddr: *const u32) -> Result<u32, ()> {
    atomic(|fault| kern_miri_atomic_load_u32(uaddr, fault))
}

/// Returns the old value.
pub(crate) unsafe fn futex_cmpxchg(uaddr: *mut u32, expected: u32, new: u32) -> Result<u32, ()> {
    atomic(|fault| kern_miri_atomic_cmpxchg_u32(uaddr, expected, new, fault))
}

/// Replaces the value by `op` of it in one step; returns the old value.
pub(crate) unsafe fn futex_rmw(uaddr: *mut u32, op: impl Fn(u32) -> u32) -> Result<u32, ()> {
    let mut old = futex_load(uaddr)?;
    loop {
        let seen = futex_cmpxchg(uaddr, old, op(old))?;
        if seen == old {
            return Ok(old);
        }
        old = seen;
    }
}
