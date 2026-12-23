//! User programs.
//!
//! A user program is a sequence of steps in the KMiri config. Where the
//! machine would run it, the port asks KMiri what it does next
//! (`user_step`), then enters the kernel for it: a system call, a page fault,
//! or nothing but time passing, in which interrupts arrive.
//!
//! The registers are in a [`TrapFrame`] at the top of the task's kernel stack,
//! where the kernel keeps those of a user context: `copy_thread` copies them
//! for the child of a fork, a signal handler gets its arguments through them.
use core::sync::atomic::{AtomicPtr, Ordering};

use super::interrupt::TrapFrame;
use super::primitives::{self, irq_disable, irq_enable, kern_miri_user_step, UserEntry};
use super::syscall::syscall_handler;
use crate::mm::percpu::PerCpu;

extern "C" {
    /// `exception/entry.rs`: what every way into the kernel from user mode
    /// calls first, and every way back last.
    fn irqentry_enter(frame: &mut TrapFrame);
    fn irqentry_exit(frame: &mut TrapFrame);
}

/// Runs the user program of the current task, whose frame is `frame`,
/// from the point where the kernel returns to it.
///
/// # Safety
///
/// `frame` is the frame at the top of the kernel stack of the current task,
/// and nothing on the stack needs dropping.
pub(super) unsafe fn run(frame: *mut TrapFrame) -> ! {
    return_to_user(frame);
    loop {
        user_mode(frame);
        kern_miri_user_step(
            frame as usize,
            &raw mut (*frame).position,
            &raw mut (*frame).entry,
        );
        match (*frame).entry.kind {
            UserEntry::SYSCALL => syscall(frame),
            UserEntry::PAGE_FAULT => page_fault(frame),
            // The program computes: the interrupts that became pending arrive
            // in `user_mode`.
            UserEntry::INTERRUPT => {}
            kind => panic!("KMiri: unknown user step {kind}"),
        }
    }
}

/// For each CPU, the frame of the user program while the CPU is in user mode,
/// where an interrupt enters the kernel with that frame.
static USER_MODE: [AtomicPtr<TrapFrame>; PerCpu::MAX_CPU_NUM as usize] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; PerCpu::MAX_CPU_NUM as usize];

/// `USER_MODE` of this CPU.
fn this_cpu_user_mode() -> &'static AtomicPtr<TrapFrame> {
    &USER_MODE[primitives::current_cpu()]
}

/// User mode between two steps of the user program: interrupts are enabled, so
/// those that are pending arrive now, each from user mode (`irq_from_user`,
/// which returns to user mode). No time passes here: a program that computes
/// does so in `user_step`.
unsafe fn user_mode(frame: *mut TrapFrame) {
    this_cpu_user_mode().store(frame, Ordering::Release);
    irq_enable();
    // The interrupts that are pending are delivered here.
    user_program_runs();
    irq_disable();
    this_cpu_user_mode().store(core::ptr::null_mut(), Ordering::Release);
}

/// The user program between two of its steps, in `user_mode` with interrupts
/// enabled: it takes no time, and does nothing that the kernel sees. A point
/// where an interrupt arrives in user mode that a KMiri config can name
/// (`[[irq.inject]]`, `tools/kmiri/kmiri-user-irq.toml`).
#[inline(never)]
fn user_program_runs() {}

/// For the interrupt entry: the frame of the user program if the interrupt
/// arrives in user mode, i.e. on the kernel stack of the task whose program is
/// in `user_mode`. The CPU is in kernel mode from then on.
pub(super) fn take_user_frame() -> Option<*mut TrapFrame> {
    let user_mode = this_cpu_user_mode();
    let frame = user_mode.load(Ordering::Acquire);
    let stack = |addr: usize| addr & !(crate::process::KernelStack::SIZE - 1);
    if frame.is_null() || stack(frame as usize) != stack(super::process::stack_address()) {
        return None;
    }
    user_mode
        .compare_exchange(
            frame,
            core::ptr::null_mut(),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .ok()
}

/// An interrupt that arrived in user mode, handled by `dispatch`, and the way
/// back to user mode.
///
/// # Safety
///
/// `frame` is the frame `take_user_frame` returned for this interrupt.
pub(super) unsafe fn irq_from_user(frame: *mut TrapFrame, dispatch: impl FnOnce(&mut TrapFrame)) {
    let f = &mut *frame;
    f.leave_user(None);
    crate::rcu::user_exit();
    dispatch(f);
    return_to_user(frame);
    // An interrupt that arrives next enters from user mode as well. The task
    // may have moved to another CPU while the kernel ran, and returns to user
    // mode on the CPU it is on now.
    this_cpu_user_mode().store(frame, Ordering::Release);
}

/// The way back to user mode after an interrupt or a fault, and into it for
/// the first time.
unsafe fn return_to_user(frame: *mut TrapFrame) {
    irq_disable();
    irqentry_exit(&mut *frame);
    irq_disable();
}

/// A system call: `user_step` left its number and its arguments in the frame.
unsafe fn syscall(frame: *mut TrapFrame) {
    irq_disable();
    let f = &mut *frame;
    // The program has taken the values, maybe as the arguments of a signal
    // handler. The result is only the first of them.
    f.position.values = [0; 4];
    f.leave_user(Some(f.entry.words[0]));
    irqentry_enter(f);
    irq_enable();
    syscall_handler(f);
    irq_disable();
    irqentry_exit(f);
}

/// A user access that found no page, or one that does not allow it. The step
/// is made again when the program goes on.
unsafe fn page_fault(frame: *mut TrapFrame) {
    irq_disable();
    let f = &mut *frame;
    let [address, write, present, ..] = f.entry.words;
    f.leave_user(None);
    irqentry_enter(f);
    super::mm::fault::user_page_fault(f, address, write != 0, present != 0);
    return_to_user(frame);
}
