//! Inter-processor interrupts. The machine has one kind; what one is for is a
//! message in the bits of the CPU it goes to.
use core::sync::atomic::{AtomicU32, Ordering};

use super::super::primitives;
use crate::{
    arch::process::stop_this_cpu,
    exception::{
        ipi::{FlushTLBIpiHandler, IpiKind, IpiTarget, KickCpuIpiHandler},
        irqdesc::IrqHandler,
        IrqNumber,
    },
    mm::percpu::PerCpu,
};

pub const IPI_NUM_KICK_CPU: IrqNumber = IrqNumber::new(0);
pub const IPI_NUM_FLUSH_TLB: IrqNumber = IrqNumber::new(1);
pub const IPI_NUM_STOP_CPU: IrqNumber = IrqNumber::new(2);
pub const IPI_NUM_CLOCKEVENT: IrqNumber = IrqNumber::new(3);

/// For each CPU, the messages it has not taken yet: bit `n` for `IPI_NUM_*` `n`.
static MESSAGES: [AtomicU32; PerCpu::MAX_CPU_NUM as usize] =
    [const { AtomicU32::new(0) }; PerCpu::MAX_CPU_NUM as usize];

/// The messages of one interrupt.
pub(super) struct Messages(u32);

impl Messages {
    fn contains(&self, number: IrqNumber) -> bool {
        self.0 & (1 << number.data()) != 0
    }

    pub(super) fn stop(&self) -> bool {
        self.contains(IPI_NUM_STOP_CPU)
    }

    pub(super) fn clockevent(&self) -> bool {
        self.contains(IPI_NUM_CLOCKEVENT)
    }
}

/// Takes this CPU's messages. None are left when an earlier interrupt took
/// them after their sender wrote them and before it sent the interrupt.
pub(super) fn take() -> Messages {
    Messages(MESSAGES[primitives::current_cpu()].swap(0, Ordering::AcqRel))
}

pub fn send_ipi(kind: IpiKind, target: IpiTarget) {
    let number = match kind {
        IpiKind::KickCpu => IPI_NUM_KICK_CPU.data(),
        IpiKind::FlushTLB => IPI_NUM_FLUSH_TLB.data(),
        IpiKind::StopCpu => IPI_NUM_STOP_CPU.data(),
        IpiKind::SpecVector(number) => number.data(),
    };
    let send = |cpu: usize| {
        MESSAGES[cpu].fetch_or(1 << number, Ordering::AcqRel);
        primitives::ipi_send(cpu);
    };
    let current = primitives::current_cpu();
    match target {
        IpiTarget::Current => send(current),
        IpiTarget::All => (0..primitives::cpu_count()).for_each(send),
        IpiTarget::Other => (0..primitives::cpu_count())
            .filter(|&cpu| cpu != current)
            .for_each(send),
        IpiTarget::Specified(cpu) => send(cpu.data() as usize),
    }
}

pub(super) fn handle(messages: Messages) {
    if messages.clockevent() {
        crate::time::deadline::reprogram_local();
    }
    if messages.stop() {
        stop_this_cpu();
    }
    if messages.contains(IPI_NUM_FLUSH_TLB) {
        FlushTLBIpiHandler
            .handle(IPI_NUM_FLUSH_TLB, None, None)
            .ok();
    }
    if messages.contains(IPI_NUM_KICK_CPU) {
        KickCpuIpiHandler.handle(IPI_NUM_KICK_CPU, None, None).ok();
    }
}
