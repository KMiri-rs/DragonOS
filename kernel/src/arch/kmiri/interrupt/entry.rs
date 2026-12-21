//! Where every interrupt comes in.
use crate::{
    exception::softirq::do_softirq,
    process::{utils::current_pcb_flags, ProcessFlags},
    sched::{SchedMode, __schedule},
    time::deadline::{self, IdleWake},
};

use super::super::{primitives::irq_disable, user};
use super::{
    ipi::{self, Messages},
    lines, TrapFrame,
};

/// What interrupts the CPU.
enum Source {
    Timer,
    Ipi(Messages),
    Line(u32),
}

/// KMiri calls this in the interrupted context, on its kernel stack, with
/// interrupts disabled: `kind` 0 is the CPU's timer, 1 an inter-processor
/// interrupt, 2 device line `line`.
pub(in crate::arch::kmiri) fn irq_entry(kind: u32, line: u32) {
    let source = match kind {
        0 => Source::Timer,
        1 => Source::Ipi(ipi::take()),
        2 => Source::Line(line),
        _ => panic!("KMiri: unknown interrupt kind {kind}"),
    };
    if let Source::Ipi(messages) = &source {
        // A terminal stop must work even if the failed allocation retained task,
        // scheduler or IRQ locks. Do not enter RCU bookkeeping or a handler.
        if messages.stop() && crate::debug::fatal::is_active() {
            crate::debug::fatal::halt_current_cpu();
        }
    }
    // SAFETY: interrupts are disabled, and the frame is that of the user
    // program this CPU was running, or an empty one for kernel code.
    unsafe {
        match user::take_user_frame() {
            Some(frame) => user::irq_from_user(frame, |frame| dispatch(frame, source)),
            None => {
                dispatch(&mut TrapFrame::of_kernel(), source);
                irq_disable();
            }
        }
    }
}

unsafe fn dispatch(frame: &mut TrapFrame, source: Source) {
    let hardirq_guard = crate::exception::enter_hardirq();
    let rcu_irq = crate::rcu::irq_enter();
    let irq_outermost = rcu_irq.is_outermost();
    if irq_outermost {
        // The IRQ may arm timers or schedule another task before the halt returns.
        deadline::exit_idle(match &source {
            Source::Timer => IdleWake::Timer,
            Source::Ipi(messages) if messages.clockevent() => IdleWake::ClockeventIpi,
            _ => IdleWake::Other,
        });
    }

    match source {
        // Sets the timer again, which ends its interrupt.
        Source::Timer => deadline::handle_irq(frame),
        Source::Ipi(messages) => ipi::handle(messages),
        Source::Line(line) => lines::handle(line, frame),
    }

    if irq_outermost {
        do_softirq();
    }

    // 检测当前进程是否可被调度
    let should_schedule = current_pcb_flags().contains(ProcessFlags::NEED_SCHEDULE);
    let disposition = if should_schedule && irq_outermost {
        crate::rcu::RcuIrqDisposition::ToKernel
    } else {
        crate::rcu::RcuIrqDisposition::ResumeInterrupted
    };
    crate::rcu::irq_exit(rcu_irq, disposition);
    drop(hardirq_guard);

    if should_schedule && irq_outermost {
        __schedule(SchedMode::SM_PREEMPT);
    }
}
