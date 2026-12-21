//! The names of `arch/x86_64` that the rest of the kernel calls in the code
//! it compiles for a 64-bit x86 target, which this machine's target is too.
//! Each does what the name asks for on this machine; there is nothing of the
//! processor here.
pub mod driver {
    pub mod apic {
        use crate::{
            arch::interrupt::ipi::send_ipi,
            exception::ipi::{IpiKind, IpiTarget},
        };

        /// `debug/fatal.rs`: asks the other CPUs to stop.
        pub(crate) fn try_fatal_stop_others() {
            send_ipi(IpiKind::StopCpu, IpiTarget::Other);
        }

        /// `time/deadline.rs`: this CPU's timer.
        pub mod apic_timer {
            use crate::arch::time::{timer_oneshot, timer_periodic};

            pub(crate) fn deadline_capable() -> bool {
                true
            }

            pub(crate) fn restore_periodic() {
                timer_periodic();
            }

            pub(crate) fn program_deadline_delta(delta_ns: u64) {
                timer_oneshot(delta_ns);
            }
        }
    }

    pub mod tsc {
        /// `sched/clock.rs`, `time/mod.rs`: the frequency of
        /// `CurrentTimeArch::get_cycles`.
        pub struct TSCManager;

        impl TSCManager {
            pub fn cpu_khz() -> u64 {
                crate::arch::time::CLOCK_KHZ
            }
        }
    }
}

pub mod insn {
    /// `process/idle.rs`, `process/ptrace/operation.rs`: an address on the
    /// current stack.
    pub fn rsp() -> usize {
        crate::arch::process::stack_address()
    }

    /// `debug/fatal.rs`, `smp/init.rs`: the end of a CPU's work, with
    /// interrupts disabled.
    pub fn hlt() -> ! {
        crate::arch::primitives::cpu_stop()
    }
}

pub mod mm {
    pub mod cache {
        use system_error::SystemError;

        /// `driver/block/pmem/device.rs`: the machine has no caches to write
        /// back.
        #[derive(Debug, Clone, Copy)]
        pub(crate) enum CacheWriteback {}

        impl CacheWriteback {
            pub(crate) fn detect() -> Option<Self> {
                None
            }

            pub(crate) unsafe fn flush(
                &self,
                _start: usize,
                _len: usize,
            ) -> Result<(), SystemError> {
                match *self {}
            }
        }
    }
}

/// `mm/page.rs`: the walk of a page table.
pub(crate) mod paging {
    pub(crate) use crate::arch::mm::page_table::{table_address, walk_to_level};
}

pub mod process {
    use alloc::sync::Arc;

    use crate::process::ProcessControlBlock;

    // `process/manager/mod.rs`, `process/ptrace/operation.rs`: a user program
    // has no debug registers.

    pub(crate) fn load_task_debug_regs(_next: &Arc<ProcessControlBlock>) {}

    pub(crate) fn clear_current_debug_regs(_pcb: &ProcessControlBlock) {}
}

/// `libs/futex/futex.rs`: the accesses to user memory.
pub(crate) use super::mm::user_access as uaccess;
