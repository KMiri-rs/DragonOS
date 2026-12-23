//! User programs.
//!
//! A user program is a sequence of steps in the KMiri config. Where the
//! machine would run it, the port asks KMiri what it does next
//! (`user_step`), then enters the kernel for it: a system call, a page fault,
//! or an interrupt, which KMiri lets in while the program runs.
//!
//! The registers are in a [`TrapFrame`] at the top of the task's kernel stack,
//! where the kernel keeps those of a user context: `copy_thread` copies them
//! for the child of a fork, a signal handler gets its arguments through them.
use super::interrupt::{
    entry::{dispatch, Source},
    TrapFrame,
};
use super::primitives::{irq_disable, irq_enable, kern_miri_user_step, UserEntry};
use super::syscall::syscall_handler;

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
        kern_miri_user_step(
            frame as usize,
            &raw mut (*frame).position,
            &raw mut (*frame).entry,
        );
        match (*frame).entry.kind {
            UserEntry::SYSCALL => syscall(frame),
            UserEntry::PAGE_FAULT => page_fault(frame),
            UserEntry::INTERRUPT => interrupt(frame),
            kind => panic!("KMiri: unknown user step {kind}"),
        }
    }
}

/// An interrupt arrived in user mode; `user_step` left which one in the frame.
unsafe fn interrupt(frame: *mut TrapFrame) {
    let f = &mut *frame;
    let [kind, line, ..] = f.entry.words;
    let source = Source::take(kind as u32, line as u32);
    f.leave_user(None);
    crate::rcu::user_exit();
    dispatch(f, source);
    return_to_user(frame);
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
