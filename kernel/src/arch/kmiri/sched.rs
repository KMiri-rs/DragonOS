use super::CurrentIrqArch;
use crate::{exception::InterruptArch, sched::SchedArch};

pub struct KmiriSchedArch;

impl SchedArch for KmiriSchedArch {
    fn enable_sched_local() {
        unsafe { CurrentIrqArch::interrupt_enable() };
    }

    fn disable_sched_local() {
        unsafe { CurrentIrqArch::interrupt_disable() };
    }

    /// Starts this CPU's timer.
    fn initial_setup_sched_local() {
        let irq_guard = unsafe { CurrentIrqArch::save_and_disable_irq() };
        crate::time::deadline::init_local();
        drop(irq_guard);
    }
}
