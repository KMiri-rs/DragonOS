//! Probes in the kernel need breakpoints in its machine code, which it does
//! not have under KMiri; those in a user program see its registers.
use super::interrupt::TrapFrame;

pub fn setup_single_step(frame: &mut TrapFrame, step_addr: usize) {
    frame.set_pc(step_addr);
}

pub fn clear_single_step(frame: &mut TrapFrame, return_addr: usize) {
    frame.set_pc(return_addr);
}

/// The registers an eBPF program of a probe sees.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct KProbeContext {
    pub pc: usize,
    pub sp: usize,
    pub args: [usize; 6],
    pub ret: usize,
}

impl From<&TrapFrame> for KProbeContext {
    fn from(frame: &TrapFrame) -> Self {
        Self {
            pc: frame.pc(),
            sp: frame.stack_pointer(),
            args: frame.syscall_args(),
            ret: frame.get_syscall_return(),
        }
    }
}
