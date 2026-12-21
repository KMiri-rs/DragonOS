use super::super::primitives::{irq_disable, irq_enable, irq_is_enabled};

/// Disables interrupts, and returns whether they were enabled.
#[inline]
pub fn local_irq_save() -> usize {
    let enabled = irq_is_enabled();
    irq_disable();
    enabled as usize
}

/// 恢复先前保存的中断开关状态
#[inline]
pub fn local_irq_restore(flags: usize) {
    if flags != 0 {
        irq_enable();
    } else {
        irq_disable();
    }
}
