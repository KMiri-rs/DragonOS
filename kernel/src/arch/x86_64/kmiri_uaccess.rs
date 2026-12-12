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
use super::interrupt::TrapFrame;
use super::kmiri;
use super::process::table::{KERNEL_CS, KERNEL_DS};
use crate::exception::extable::ExceptionTableEntry;
use x86::segmentation::SegmentSelector;

extern "Rust" {
    /// Copies up to `len` bytes; stops at the first byte whose page faults.
    /// Returns the bytes copied; `fault` gets the faulting address and flags
    /// (bit 0: a fault; bit 1: the page is present; bit 2: a write).
    fn kern_miri_copy_fallible(dst: *mut u8, src: *const u8, len: usize, fault: *mut [usize; 2])
        -> usize;
    /// As `kern_miri_copy_fallible`, storing `value`.
    fn kern_miri_fill_fallible(dst: *mut u8, value: u8, len: usize, fault: *mut [usize; 2]) -> usize;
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
unsafe fn string_insn_fault(entry: &'static ExceptionTableEntry, [addr, flags]: [usize; 2]) -> bool {
    if flags & 1 == 0 {
        return false;
    }
    let rip = entry.insn_addr() as u64;
    let rip = kernel_page_fault(rip, addr, flags & 0b10 != 0, flags & 0b100 != 0);
    if rip == entry.fixup_addr() as u64 {
        return false;
    }
    assert_eq!(rip, entry.insn_addr() as u64, "KMiri: a page fault returned elsewhere");
    true
}

/// A page fault of kernel code at `rip`: the CPU sets CR2 and enters the
/// interrupt gate of `trap_page_fault` (IF cleared, the error code pushed);
/// `Err_Code` from kernel mode (no `swapgs`), `do_page_fault`, and
/// `ret_from_exception`, whose `iretq` restores RFLAGS. Returns the RIP that
/// `iretq` returns to.
unsafe fn kernel_page_fault(rip: u64, addr: usize, present: bool, write: bool) -> u64 {
    // The frame that the CPU and `Err_Code` push. KMiri does not model the
    // general registers, which read 0 here (as `kmiri_irq_gate`).
    let mut frame = TrapFrame::new();
    frame.rip = rip;
    frame.cs = KERNEL_CS.bits() as u64;
    frame.rflags = kmiri::read_rflags() as u64;
    frame.rsp = kmiri::rsp() as u64;
    frame.ss = KERNEL_DS.bits() as u64;
    x86::controlregs::cr2_write(addr as u64);
    kmiri::cli();
    // P (bit 0), W/R (bit 1); U/S (bit 2) is clear for a kernel access.
    frame.errcode = (present as u64) | ((write as u64) << 1);
    frame.func = super::interrupt::trap::do_page_fault as usize as u64;
    frame.es = x86::segmentation::es().bits() as u64;
    frame.ds = x86::segmentation::ds().bits() as u64;
    x86::segmentation::load_ds(KERNEL_DS);
    x86::segmentation::load_es(KERNEL_DS);
    crate::exception::entry::irqentry_enter(&mut frame);
    let error_code = frame.errcode;
    frame.errcode = u64::MAX;
    super::interrupt::trap::do_page_fault(&mut *(&mut frame as *mut TrapFrame), error_code);
    // `ret_from_intr`, `Restore_all`, `iretq`.
    kmiri::cli();
    crate::exception::entry::irqentry_exit(&mut frame);
    kmiri::cli();
    x86::segmentation::load_ds(SegmentSelector::from_raw(frame.ds as u16));
    x86::segmentation::load_es(SegmentSelector::from_raw(frame.es as u16));
    kmiri::write_rflags(frame.rflags as usize);
    frame.rip
}
