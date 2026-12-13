//! `rdmsr` and `wrmsr`, as `arch/x86_64/asm/msr.rs` (without PVM).
pub(in crate::arch::x86_64) use crate::arch::x86_64::insn::{rdmsr as read, wrmsr as write};

#[inline]
pub(in crate::arch::x86_64) unsafe fn try_write(index: u32, value: u64) -> bool {
    write(index, value);
    true
}
