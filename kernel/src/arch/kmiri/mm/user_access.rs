//! The accesses of the kernel to user memory that may fault.
//!
//! Natively each of them is an instruction with an entry in `__ex_table`
//! (`copy_with_exception_table` and `memset_with_exception_table` in the
//! `mm/mod.rs` of each architecture, the futex accesses of
//! `libs/futex/futex.rs`). The instruction stops at the first byte whose page
//! faults; the page fault handler either maps the page, and the instruction
//! goes on from that byte, or moves the program counter to the recovery
//! address that the exception table has for the instruction, from where the
//! routine returns what it did not do (`EFAULT` for its caller).
//!
//! Here the instruction is a KMiri access that stops at the fault and tells
//! the address and the kind of the access, and [`kernel_page_fault`] is the
//! page fault handler: it gets the address of the instruction and returns
//! where the routine goes on.
use super::{
    super::primitives::{
        irq_disable, irq_enable, irq_is_enabled, kern_miri_atomic_cmpxchg_u32,
        kern_miri_atomic_load_u32, kern_miri_copy,
    },
    fault::{kernel_page_fault, Fault},
};
use crate::{
    arch::MMArch,
    exception::extable::ExceptionTableEntry,
    mm::{MemoryManagementArch, VirtAddr},
};

/// The instruction of each routine, with its exception table entry.
///
/// An entry gives its instruction and the recovery as offsets from the entry
/// itself, which natively the assembler computes. KMiri runs no machine code:
/// here the instruction lies `INSN` bytes past its entry, which for any address
/// of the entry is between the lower and the upper half of the address space,
/// where nothing can be, and its recovery is the byte after it.
mod label {
    use crate::exception::extable::ExceptionTableEntry;

    const INSN: i64 = 1 << 62;
    const ENTRY: ExceptionTableEntry = ExceptionTableEntry {
        insn_offset: INSN,
        fixup_offset: INSN + 1,
    };

    #[used]
    #[link_section = "__ex_table"]
    pub(super) static COPY: ExceptionTableEntry = ENTRY;
    #[used]
    #[link_section = "__ex_table"]
    pub(super) static FILL: ExceptionTableEntry = ENTRY;
    #[used]
    #[link_section = "__ex_table"]
    pub(super) static ATOMIC_LOAD: ExceptionTableEntry = ENTRY;
    #[used]
    #[link_section = "__ex_table"]
    pub(super) static ATOMIC_CMPXCHG: ExceptionTableEntry = ENTRY;
}

/// What an access did.
enum Access {
    Done,
    /// Its page is mapped now: it is made again.
    Again,
    /// The program counter went to the recovery address.
    Failed,
}

/// After the instruction of `entry` ran and KMiri ended it with `fault`. Its
/// flags: bit 0, there was a fault; bit 1, the page is present; bit 2, the
/// access writes.
fn after_access(entry: &'static ExceptionTableEntry, [address, flags]: [usize; 2]) -> Access {
    if flags & 1 == 0 {
        return Access::Done;
    }
    let fault = Fault {
        address: VirtAddr::new(address),
        present: flags & 0b10 != 0,
        write: flags & 0b100 != 0,
    };
    let insn = entry.insn_addr();
    // A fault enters the kernel with interrupts disabled, and leaves them as
    // the access had them.
    let enabled = irq_is_enabled();
    irq_disable();
    let pc = unsafe { kernel_page_fault(fault, enabled, insn) };
    if enabled {
        irq_enable();
    } else {
        irq_disable();
    }
    if pc == insn {
        return Access::Again;
    }
    assert_eq!(pc, entry.fixup_addr(), "a page fault returned elsewhere");
    Access::Failed
}

/// Copies `len` bytes; returns the number of bytes not copied.
pub(super) unsafe fn copy(mut dst: *mut u8, mut src: *const u8, mut len: usize) -> usize {
    loop {
        let mut fault = [0; 2];
        let done = kern_miri_copy(dst, src, len, &mut fault);
        (dst, src, len) = (dst.wrapping_add(done), src.wrapping_add(done), len - done);
        if !matches!(after_access(&label::COPY, fault), Access::Again) {
            return len;
        }
    }
}

/// Sets `len` bytes to `value`; returns the number of bytes not set.
pub(super) unsafe fn fill(mut dst: *mut u8, value: u8, mut len: usize) -> usize {
    static ZEROS: [u8; MMArch::PAGE_SIZE] = [0; MMArch::PAGE_SIZE];
    let other;
    let page = if value == 0 {
        &ZEROS
    } else {
        other = [value; MMArch::PAGE_SIZE];
        &other
    };
    loop {
        let mut fault = [0; 2];
        let done = kern_miri_copy(dst, page.as_ptr(), len.min(page.len()), &mut fault);
        (dst, len) = (dst.wrapping_add(done), len - done);
        match after_access(&label::FILL, fault) {
            Access::Again => {}
            Access::Done if len > 0 => {}
            _ => return len,
        }
    }
}

/// One access to an aligned `u32` by the instruction of `entry`, made again
/// until it is done or fails.
unsafe fn atomic(
    entry: &'static ExceptionTableEntry,
    access: impl Fn(&mut [usize; 2]) -> u32,
) -> Result<u32, ()> {
    loop {
        let mut fault = [0; 2];
        let value = access(&mut fault);
        match after_access(entry, fault) {
            Access::Done => return Ok(value),
            Access::Again => {}
            Access::Failed => return Err(()),
        }
    }
}

// The accesses of `libs/futex/futex.rs`, which runs them with page faults
// disabled: a fault makes them fail.

pub(crate) unsafe fn futex_load(uaddr: *const u32) -> Result<u32, ()> {
    atomic(&label::ATOMIC_LOAD, |fault| {
        kern_miri_atomic_load_u32(uaddr, fault)
    })
}

/// Returns the old value.
pub(crate) unsafe fn futex_cmpxchg(uaddr: *mut u32, expected: u32, new: u32) -> Result<u32, ()> {
    atomic(&label::ATOMIC_CMPXCHG, |fault| {
        kern_miri_atomic_cmpxchg_u32(uaddr, expected, new, fault)
    })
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
