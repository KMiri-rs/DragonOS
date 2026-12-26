use alloc::sync::Arc;
use system_error::SystemError;

use super::super::primitives;
use crate::libs::cpumask::CpuMask;
use crate::{
    arch::interrupt::TrapFrame,
    process::{
        fork::{CloneFlags, KernelCloneArgs},
        kthread::{kernel_thread_bootstrap_stage2, KernelThreadCreateInfo, KernelThreadMechanism},
        ProcessManager, RawPid,
    },
};

impl KernelThreadMechanism {
    /// 伪造trapframe，创建内核线程
    ///
    /// ## 返回值
    ///
    /// 返回创建的内核线程的pid
    pub fn __inner_create(
        info: &Arc<KernelThreadCreateInfo>,
        clone_flags: CloneFlags,
    ) -> Result<RawPid, SystemError> {
        // WARNING: If create failed, we must drop the info manually or it will cause memory leak. (refcount will not decrease when create failed)
        let create_info: *const KernelThreadCreateInfo =
            KernelThreadCreateInfo::generate_unsafe_arc_ptr(info.clone());

        // The frame carries the pointer to the new thread, and no user program.
        // `copy_thread` sets the first of the values.
        let mut frame = TrapFrame::new();
        frame.position.values[1] = create_info as usize;

        // fork失败的话，子线程不会执行。否则将导致内存安全问题。
        // Kernel threads must not be traced by ptrace, nor report
        // fork/clone ptrace events.
        let mut clone_args = KernelCloneArgs::new();
        clone_args.flags = clone_flags | CloneFlags::CLONE_UNTRACED;
        clone_args.kthread = true;
        clone_args.kthread_flags = info.flags();
        if info
            .flags()
            .contains(crate::process::kthread::KernelThreadFlags::IS_PER_CPU)
        {
            let cpu = info
                .bound_cpu()
                .expect("kthread create: per-cpu thread missing target cpu");
            clone_args.target_cpu = Some(cpu);
            clone_args.cpus_allowed = Some(CpuMask::from_cpu(cpu));
        }

        let pid = ProcessManager::fork_with_args(&frame, clone_args).inspect_err(|_e| {
            unsafe { KernelThreadCreateInfo::parse_unsafe_arc_ptr(create_info) };
        })?;

        return Ok(pid);
    }
}

/// The first code of a kernel thread, with the frame that `__inner_create`
/// made: enables interrupts and calls stage 2 with the pointer in the frame.
pub(super) unsafe fn bootstrap(frame: *const TrapFrame) -> ! {
    let create_info = (*frame).position.values[1] as *const KernelThreadCreateInfo;
    primitives::irq_enable();
    kernel_thread_bootstrap_stage2(create_info)
}
