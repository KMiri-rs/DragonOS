use crate::{
    arch::interrupt::TrapFrame,
    mm::VirtAddr,
    process::exec::{BinaryLoaderResult, ExecParam},
    syscall::Syscall,
};
use system_error::SystemError;

impl Syscall {
    /// The registers with which the new program starts: its entry and its
    /// stack. It finds its arguments on the stack.
    pub fn arch_do_execve(
        regs: &mut TrapFrame,
        _param: &ExecParam,
        load_result: &BinaryLoaderResult,
        user_sp: VirtAddr,
        _argv_ptr: VirtAddr,
    ) -> Result<(), SystemError> {
        regs.start_program(load_result.entry_point().data(), user_sp.data());
        Ok(())
    }
}
