//! System calls: from the registers of the user program to the kernel's table
//! and back.
use system_error::SystemError;

use super::{interrupt::TrapFrame, CurrentIrqArch, CurrentSignalArch};
use crate::{
    exception::InterruptArch,
    ipc::signal_types::SignalArch,
    process::{ProcessFlags, ProcessManager},
    syscall::{Syscall, SYS_SCHED},
};

pub mod nr;
mod rt_sigreturn;

/// The system call of the registers `frame`, and what the kernel does before
/// it returns to user mode.
pub(super) fn syscall_handler(frame: &mut TrapFrame) {
    // `leave_user` keeps the number, `frame` the result: preset to ENOSYS
    // before any ptrace/seccomp check, as Linux does.
    let nr = unsafe { frame.syscall_nr() }.unwrap();
    frame.set_return_value(SystemError::ENOSYS.to_posix_errno() as isize as usize);
    // 防止sys_sched由于超时无法退出导致的死锁
    if nr == SYS_SCHED {
        unsafe { CurrentIrqArch::interrupt_disable() };
    } else {
        unsafe { CurrentIrqArch::interrupt_enable() };
    }

    let args = frame.syscall_args();
    // `catch_handle` leaves the result in `frame`.
    let _ = Syscall::catch_handle(nr, &args, frame);

    if ProcessManager::current_pcb()
        .flags()
        .contains(ProcessFlags::NEED_MEMORY_HIGH)
    {
        unsafe { CurrentIrqArch::interrupt_enable() };
        crate::cgroup::memory::high::handle_user_return();
    }

    // Handle signals/ptrace-stop before returning to user mode
    unsafe { <CurrentSignalArch as SignalArch>::do_signal_or_restart(frame) };
    unsafe { CurrentIrqArch::interrupt_disable() };
}

/// 系统调用初始化
pub fn arch_syscall_init() -> Result<(), SystemError> {
    // `user.rs` calls `syscall_handler`: nothing to set up.
    Ok(())
}
