//! The accesses to user memory that may fault, under KMiri.
//!
//! Natively `copy_with_exception_table` and `memset_with_exception_table`
//! (`mm/mod.rs`) are a `rep movsb` / `rep stosb` with an entry in
//! `__ex_table`. When the string instruction faults, the CPU enters
//! `trap_page_fault` with the registers as they are at that byte;
//! `do_page_fault` either maps the page, and `iretq` resumes the instruction,
//! or finds the entry of the instruction's address and moves RIP to the fixup
//! label, which returns the count of bytes left (RCX).
//!
//! Here the string instruction is a KMiri access that stops at the first
//! byte whose page faults (`kern_miri_copy_fallible`, `kern_miri_fill_fallible`),
//! and the fault enters the kernel as the CPU and `Err_Code` do from kernel
//! mode. The translations have no code addresses: the address of each
//! "instruction" is that of its exception table entry, and its fixup lies 4
//! bytes after it (natively `rep movsb` and `jmp 3f` take 4 bytes before the
//! fixup label). The entries keep the native layout and the native lookup
//! (`ExceptionTableManager`) finds them.
use super::insn::{self, Sreg};
use super::interrupt::TrapFrame;
use super::process::table::{KERNEL_CS, KERNEL_DS};
use crate::exception::extable::ExceptionTableEntry;

extern "C" {
    /// `exception/entry.rs`, which `asm/entry.S` calls.
    fn irqentry_enter(frame: &mut TrapFrame);
    fn irqentry_exit(frame: &mut TrapFrame);
}

extern "Rust" {
    /// Copies up to `len` bytes; stops at the first byte whose page faults.
    /// Returns the bytes copied; `fault` gets the faulting address and flags
    /// (bit 0: a fault; bit 1: the page is present; bit 2: a write).
    fn kern_miri_copy_fallible(dst: *mut u8, src: *const u8, len: usize, fault: *mut [usize; 2])
        -> usize;
    /// As `kern_miri_copy_fallible`, storing `value`.
    fn kern_miri_fill_fallible(dst: *mut u8, value: u8, len: usize, fault: *mut [usize; 2]) -> usize;
    /// An atomic load of a `u32` that may fault, as `kern_miri_copy_fallible`.
    fn kern_miri_atomic_load_u32_fallible(ptr: *const u32, fault: *mut [usize; 2]) -> u32;
    /// `lock cmpxchg` of a `u32` that may fault: returns the old value.
    fn kern_miri_atomic_cmpxchg_u32_fallible(
        ptr: *mut u32,
        expected: u32,
        new: u32,
        fault: *mut [usize; 2],
    ) -> u32;
}

/// The offset of the fixup label from the "instruction" (see the module doc).
const FIXUP: i64 = 4;

#[used]
#[link_section = "__ex_table"]
static MOVSB: ExceptionTableEntry = ExceptionTableEntry { insn_offset: 0, fixup_offset: FIXUP };

#[used]
#[link_section = "__ex_table"]
static STOSB: ExceptionTableEntry = ExceptionTableEntry { insn_offset: 0, fixup_offset: FIXUP };

/// `rep movsb` with its exception table entry: returns the bytes not copied.
pub(super) unsafe fn copy(mut dst: *mut u8, mut src: *const u8, mut len: usize) -> usize {
    loop {
        let mut fault = [0; 2];
        let done = kern_miri_copy_fallible(dst, src, len, &mut fault);
        (dst, src, len) = (dst.wrapping_add(done), src.wrapping_add(done), len - done);
        if !string_insn_fault(&MOVSB, fault) {
            return len;
        }
    }
}

/// `rep stosb` with its exception table entry: returns the bytes not set.
pub(super) unsafe fn memset(mut dst: *mut u8, value: u8, mut len: usize) -> usize {
    loop {
        let mut fault = [0; 2];
        let done = kern_miri_fill_fallible(dst, value, len, &mut fault);
        (dst, len) = (dst.wrapping_add(done), len - done);
        if !string_insn_fault(&STOSB, fault) {
            return len;
        }
    }
}

/// After the string instruction of `entry` stopped with `fault`: whether it
/// goes on, which it does after a page fault that the kernel resolved.
/// Without a fault, or once the kernel moved RIP to the fixup label, it is
/// done.
unsafe fn string_insn_fault(entry: &'static ExceptionTableEntry, fault: [usize; 2]) -> bool {
    matches!(after_access(entry, fault), Resume::Again)
}

/// Where the instruction of an exception table entry goes on after it ran.
enum Resume {
    /// It did not fault.
    Done,
    /// It faulted, and the kernel resolved the fault: `iretq` runs it again.
    Again,
    /// It faulted, and the kernel moved RIP to its fixup label.
    Fixup,
}

/// After the instruction of `entry` ran with `fault` (see the primitives).
unsafe fn after_access(entry: &'static ExceptionTableEntry, [addr, flags]: [usize; 2]) -> Resume {
    if flags & 1 == 0 {
        return Resume::Done;
    }
    let rip = entry.insn_addr() as u64;
    let rip = kernel_page_fault(rip, addr, flags & 0b10 != 0, flags & 0b100 != 0);
    if rip == entry.fixup_addr() as u64 {
        return Resume::Fixup;
    }
    assert_eq!(rip, entry.insn_addr() as u64, "KMiri: a page fault returned elsewhere");
    Resume::Again
}

// The futex accesses to user memory (`libs/futex/futex.rs`): an aligned
// `u32` load, `lock cmpxchg`, `xchg` and `lock xadd`, and `or`/`and`/`xor`
// as a load and a `lock cmpxchg` loop, each instruction with an exception
// table entry whose fixup returns `EFAULT`. Natively the kernel runs them with
// page faults disabled, so a fault always goes to the fixup.

#[used]
#[link_section = "__ex_table"]
static LOAD: ExceptionTableEntry = ExceptionTableEntry { insn_offset: 0, fixup_offset: FIXUP };

#[used]
#[link_section = "__ex_table"]
static CMPXCHG: ExceptionTableEntry = ExceptionTableEntry { insn_offset: 0, fixup_offset: FIXUP };

/// `mov eax, dword ptr [uaddr]` with its exception table entry; `Err` at the
/// fixup.
pub(crate) unsafe fn futex_load(uaddr: *const u32) -> Result<u32, ()> {
    loop {
        let mut fault = [0; 2];
        let value = kern_miri_atomic_load_u32_fallible(uaddr, &mut fault);
        match after_access(&LOAD, fault) {
            Resume::Done => return Ok(value),
            Resume::Again => {}
            Resume::Fixup => return Err(()),
        }
    }
}

/// `lock cmpxchg dword ptr [uaddr]` with its exception table entry: the old
/// value; `Err` at the fixup.
pub(crate) unsafe fn futex_cmpxchg(uaddr: *mut u32, expected: u32, new: u32) -> Result<u32, ()> {
    loop {
        let mut fault = [0; 2];
        let old = kern_miri_atomic_cmpxchg_u32_fallible(uaddr, expected, new, &mut fault);
        match after_access(&CMPXCHG, fault) {
            Resume::Done => return Ok(old),
            Resume::Again => {}
            Resume::Fixup => return Err(()),
        }
    }
}

/// The `or`/`and`/`xor` operations: `mov eax, [uaddr]`, then `lock cmpxchg`
/// of `op(eax)` until no other write came in between: the old value.
///
/// `xchg` and `lock xadd` are one locked read-modify-write natively; here
/// they are this loop with `op` setting or adding, which writes the same
/// value atomically: KMiri has no fallible primitive for them.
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

/// A page fault of kernel code at `rip`: the CPU sets CR2 and enters the
/// interrupt gate of `trap_page_fault` (IF cleared, the error code pushed);
/// `Err_Code` from kernel mode (no `swapgs`), `do_page_fault`, and
/// `ret_from_exception`, whose `iretq` restores RFLAGS. Returns the RIP that
/// `iretq` returns to.
unsafe fn kernel_page_fault(rip: u64, addr: usize, present: bool, write: bool) -> u64 {
    // The frame that the CPU and `Err_Code` push. KMiri does not model the
    // general registers, which read 0 here (as `interrupt::entry::irq_gate`).
    let mut frame = TrapFrame::new();
    frame.rip = rip;
    frame.cs = KERNEL_CS.bits() as u64;
    frame.rflags = insn::rflags();
    frame.rsp = insn::rsp() as u64;
    frame.ss = KERNEL_DS.bits() as u64;
    insn::cr2_write(addr as u64);
    insn::cli();
    // P (bit 0), W/R (bit 1); U/S (bit 2) is clear for a kernel access.
    frame.errcode = (present as u64) | ((write as u64) << 1);
    frame.func = super::interrupt::trap::do_page_fault as usize as u64;
    frame.es = insn::selector(Sreg::Es) as u64;
    frame.ds = insn::selector(Sreg::Ds) as u64;
    insn::load_selector(Sreg::Ds, KERNEL_DS.bits());
    insn::load_selector(Sreg::Es, KERNEL_DS.bits());
    irqentry_enter(&mut frame);
    let error_code = frame.errcode;
    frame.errcode = u64::MAX;
    super::interrupt::trap::do_page_fault(&mut *(&mut frame as *mut TrapFrame), error_code);
    // `ret_from_intr`, `Restore_all`, `iretq`.
    insn::cli();
    irqentry_exit(&mut frame);
    insn::cli();
    insn::load_selector(Sreg::Ds, frame.ds as u16);
    insn::load_selector(Sreg::Es, frame.es as u16);
    insn::set_rflags(frame.rflags);
    frame.rip
}
