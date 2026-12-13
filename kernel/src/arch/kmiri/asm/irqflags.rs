//! `pushfq; pop; cli` and `push; popfq`, as `arch/x86_64/asm/irqflags.rs`.
use crate::arch::x86_64::insn;

#[inline]
pub fn local_irq_save() -> usize {
    let x = insn::rflags() as usize;
    insn::cli();
    x
}

#[inline]
// 恢复先前保存的rflags的值x
pub fn local_irq_restore(x: usize) {
    // SAFETY: as `popfq` with a value `local_irq_save` returned.
    unsafe { insn::set_rflags(x as u64) }
}
