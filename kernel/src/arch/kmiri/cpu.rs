use super::primitives;
use crate::{mm::percpu::PerCpu, smp::cpu::ProcessorId};

/// 获取当前CPU的逻辑编号
#[inline]
pub fn current_cpu_id() -> ProcessorId {
    ProcessorId::new(primitives::current_cpu() as u32)
}

/// The number of CPUs the kernel uses.
pub fn cpu_count() -> usize {
    primitives::cpu_count().min(PerCpu::MAX_CPU_NUM as usize)
}
