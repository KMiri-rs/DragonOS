use alloc::sync::Arc;
use system_error::SystemError;

use crate::libs::cpumask::CpuMask;
use crate::{
    arch::{
        interrupt::TrapFrame,
        process::table::{KERNEL_CS, KERNEL_DS},
    },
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

        let mut frame = TrapFrame::new();
        frame.rbx = create_info as usize as u64;
        frame.ds = KERNEL_DS.bits() as u64;
        frame.es = KERNEL_DS.bits() as u64;
        frame.cs = KERNEL_CS.bits() as u64;
        frame.ss = KERNEL_DS.bits() as u64;

        // 使能中断
        frame.rflags |= 1 << 9;

        frame.rip = kernel_thread_bootstrap_stage1 as usize as u64;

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

/// 内核线程引导函数的第一阶段
///
/// 当内核线程开始执行时，会先执行这个函数，这个函数会将伪造的trapframe中的数据弹出，然后跳转到第二阶段
///
/// 跳转之后，指向Box<KernelThreadClosure>的指针将传入到stage2的函数
///
/// Natively a naked function that pops the frame from the stack; here the
/// frame is passed (`kthread_start` in `process/mod.rs`). `ds`, `es` and
/// RFLAGS take the frame's values; KMiri does not model the general
/// registers, and stage 2 gets the frame's `rbx`.
/// It is never inlined, as the naked function: `copy_thread` stores its
/// address and `switch_to_inner` recognises it, and KMiri gives a function
/// that may be inlined a different address each time it is taken.
#[inline(never)]
pub(super) unsafe fn kernel_thread_bootstrap_stage1(frame: *const TrapFrame) -> ! {
    use crate::arch::x86_64::insn::{self, Sreg};
    let frame = frame.read();
    insn::load_selector(Sreg::Ds, frame.ds as u16);
    insn::load_selector(Sreg::Es, frame.es as u16);
    insn::set_rflags(frame.rflags);
    kernel_thread_bootstrap_stage2(frame.rbx as *const KernelThreadCreateInfo)
}
