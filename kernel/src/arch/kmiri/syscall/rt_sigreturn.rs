//! `rt_sigreturn` syscall handler: restore the signal context from the user stack.
//!
//! Dispatched as a regular syscall table entry, so it automatically gets the
//! ptrace entry/exit-stop, SYSEMU skip and arg-rewrite semantics
//! without any special-casing.
use alloc::vec::Vec;
use system_error::SystemError;

use crate::{
    arch::{interrupt::TrapFrame, syscall::nr::SYS_RT_SIGRETURN, CurrentSignalArch},
    ipc::signal_types::SignalArch,
    syscall::table::{FormattedSyscallParam, Syscall},
};

pub struct SysRtSigreturnHandle;

impl Syscall for SysRtSigreturnHandle {
    fn num_args(&self) -> usize {
        0
    }

    fn handle(&self, _args: &[usize], frame: &mut TrapFrame) -> Result<usize, SystemError> {
        // The common tail's set_return_value writes the restored result again.
        Ok(<CurrentSignalArch as SignalArch>::sys_rt_sigreturn(frame) as usize)
    }

    fn entry_format(&self, _args: &[usize]) -> Vec<FormattedSyscallParam> {
        Vec::new()
    }
}

syscall_table_macros::declare_syscall!(SYS_RT_SIGRETURN, SysRtSigreturnHandle);
