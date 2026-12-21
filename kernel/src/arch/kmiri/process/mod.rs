//! Tasks: their contexts, the switch between them, and the way to a user
//! program.
//!
//! The context of a task is a KMiri context on the task's kernel stack:
//! KMiri keeps what a processor keeps in registers. A user program has the
//! registers of [`TrapFrame`], which the kernel keeps at the top of the task's
//! kernel stack.
use core::{
    hint::black_box,
    intrinsics::unlikely,
    mem::ManuallyDrop,
    sync::atomic::{compiler_fence, AtomicUsize, Ordering},
};

use alloc::sync::{Arc, Weak};

use log::error;
use system_error::SystemError;

use crate::{
    exception::InterruptArch,
    libs::spinlock::SpinLockGuard,
    mm::{percpu::PerCpu, MemoryManagementArch, VirtAddr},
    process::{
        fork::{CloneFlags, KernelCloneArgs},
        KernelStack, ProcessControlBlock, ProcessFlags, ProcessManager, PROCESS_SWITCH_RESULT,
    },
    smp::cpu::smp_cpu_manager,
};

use super::{
    cpu::current_cpu_id,
    interrupt::TrapFrame,
    primitives::{self, kern_miri_context_create, kern_miri_context_switch},
    user, CurrentIrqArch, MMArch,
};

pub mod idle;
pub mod kthread;
pub mod syscall;

const MAX_CPUS: usize = PerCpu::MAX_CPU_NUM as usize;

/// The idle stack of the boot CPU: the size and the alignment of a kernel
/// stack, whose lowest word points to the task.
#[allow(dead_code)]
#[repr(align(131072))]
union InitProcUnion {
    /// 用于存放idle进程的内核栈
    idle_stack: [u8; KernelStack::SIZE],
}
const _: () = assert!(core::mem::align_of::<InitProcUnion>() == KernelStack::ALIGN);

#[link_section = ".data.init_proc_union"]
#[no_mangle]
static mut BSP_IDLE_STACK_SPACE: InitProcUnion = InitProcUnion {
    idle_stack: [0; KernelStack::SIZE],
};

/// The address range of the idle stack of the boot CPU.
pub(super) fn boot_idle_stack() -> core::ops::Range<usize> {
    let start = core::ptr::addr_of!(BSP_IDLE_STACK_SPACE) as usize;
    start..start + core::mem::size_of::<InitProcUnion>()
}

/// The context of each CPU's boot task, which nothing in the kernel created:
/// that of the boot CPU from `kmiri_entry`, of another from `smp.rs`.
static BOOT_CONTEXTS: [AtomicUsize; MAX_CPUS] = [const { AtomicUsize::new(usize::MAX) }; MAX_CPUS];

/// This CPU's boot task runs in `context`.
pub(super) fn set_boot_context(context: usize) {
    BOOT_CONTEXTS[primitives::current_cpu()].store(context, Ordering::Relaxed);
}

fn boot_context() -> usize {
    let context = BOOT_CONTEXTS[primitives::current_cpu()].load(Ordering::Relaxed);
    assert_ne!(context, usize::MAX, "a task without a context switches");
    context
}

/// An address on the stack this runs on.
#[inline(never)]
pub(crate) fn stack_address() -> usize {
    let local = 0u8;
    black_box(&raw const local) as usize
}

/// Where a task that never ran starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    /// A kernel thread: `kthread_start`.
    KernelThread,
    /// The child of a fork: `user_start`, on the copy of the parent's frame.
    User,
}

/// PCB中与架构相关的信息
#[derive(Debug)]
pub struct ArchPCBInfo {
    /// The context of the task once it has run.
    context: Option<usize>,
    /// Where the task starts otherwise.
    start: Start,
    /// The top of the kernel stack.
    stack_top: usize,
    /// The frame at the top of the kernel stack of a new task, below which it
    /// starts.
    frame: usize,
}

impl ArchPCBInfo {
    /// 创建一个新的ArchPCBInfo
    ///
    /// ## 参数
    ///
    /// - `kstack`：内核栈的引用
    #[inline(never)]
    pub fn new(kstack: &KernelStack) -> Self {
        let stack_top = kstack.stack_max_address().data();
        Self {
            context: None,
            start: Start::User,
            stack_top,
            frame: stack_top,
        }
    }

    /// The registers of a user program are in its frame, which system calls
    /// find on the kernel stack: there is no second stack for them.
    pub fn init_syscall_stack(&mut self, _stack: &KernelStack) {}

    /// The state that a running task has outside its frame: none.
    pub fn sync_current_state_before_fork(&mut self) {}

    /// The child gets its own context and stack from `copy_thread`.
    pub fn clone_from(&mut self, _from: &Self) {}
}

impl ProcessControlBlock {
    /// 获取当前进程的pcb
    pub fn arch_current_pcb() -> Arc<Self> {
        // 获取栈指针
        let ptr = VirtAddr::new(stack_address());

        let stack_base = VirtAddr::new(ptr.data() & (!(KernelStack::ALIGN - 1)));

        // 从内核栈的最低地址处取出pcb的地址
        let p = stack_base.data() as *const *const ProcessControlBlock;
        if unlikely((unsafe { *p }).is_null()) {
            error!("p={:p}", p);
            panic!("current_pcb is null");
        }
        unsafe {
            // 为了防止内核栈的pcb weak 指针被释放，这里需要将其包装一下
            let weak_wrapper: ManuallyDrop<Weak<ProcessControlBlock>> =
                ManuallyDrop::new(Weak::from_raw(*p));

            let new_arc: Arc<ProcessControlBlock> = weak_wrapper.upgrade().unwrap();
            return new_arc;
        }
    }
}

impl ProcessManager {
    pub fn arch_init() {
        // do nothing
    }

    /// fork的过程中复制线程
    ///
    /// 由于这个过程与具体的架构相关，所以放在这里
    pub fn copy_thread(
        _current_pcb: &Arc<ProcessControlBlock>,
        new_pcb: &Arc<ProcessControlBlock>,
        clone_args: &KernelCloneArgs,
        current_trapframe: &TrapFrame,
    ) -> Result<(), SystemError> {
        let mut child_trapframe = *current_trapframe;

        // 子进程的返回值为0
        child_trapframe.set_return_value(0);

        if clone_args.stack != 0 {
            // stack 是栈的低地址，用户栈向下增长，从高地址开始用
            child_trapframe.set_stack_pointer(clone_args.stack + clone_args.stack_size);
        }
        // 设置tls
        if clone_args.flags.contains(CloneFlags::CLONE_SETTLS) {
            // Only reject kernel addresses; any user address is allowed.
            if clone_args.tls >= MMArch::USER_END_VADDR.data() {
                return Err(SystemError::EPERM);
            }
            child_trapframe.set_tls(clone_args.tls);
        }

        let stack_top = new_pcb.kernel_stack().stack_max_address().data();
        let frame = stack_top - core::mem::size_of::<TrapFrame>();
        // 拷贝栈帧
        // SAFETY: the top of the new task's kernel stack, which nothing uses yet.
        unsafe { (frame as *mut TrapFrame).write(child_trapframe) };

        // SAFETY: the new task is not visible to the scheduler yet.
        let mut arch_info = unsafe { new_pcb.arch_info() };
        arch_info.context = None;
        arch_info.stack_top = stack_top;
        arch_info.frame = frame;
        arch_info.start = if new_pcb.flags().contains(ProcessFlags::KTHREAD) {
            Start::KernelThread
        } else {
            Start::User
        };
        Ok(())
    }

    /// 切换进程
    ///
    /// ## 参数
    ///
    /// - `prev`：上一个进程的pcb
    /// - `next`：下一个进程的pcb
    pub unsafe fn switch_process(prev: Arc<ProcessControlBlock>, next: Arc<ProcessControlBlock>) {
        assert!(!CurrentIrqArch::is_irq_enabled());

        // 切换地址空间（无锁快速路径）
        let next_addr_space = next.basic().user_vm();
        let prev_user_vm = prev.basic().user_vm();
        let prev_active_mm = prev_user_vm
            .clone()
            .or_else(crate::mm::tlb::tlb_state_loaded_mm);
        let cpu = crate::smp::core::smp_get_processor_id();
        compiler_fence(Ordering::SeqCst);

        // INV-1: before loading a different user mm, mark this CPU active in the
        // next mm so concurrent remote shootdowns cannot miss the CPU after its
        // page table changes. Keep the previous bit until after the switch; the
        // temporary double membership is safe and may only cause an extra IPI.
        // Order: set(next) → set root → clear(prev) → update per-CPU TlbState.
        //
        // If next has no user mm, keep the current loaded mm in lazy-TLB mode.
        let same_mm = match (prev_active_mm.as_ref(), next_addr_space.as_ref()) {
            (Some(p), Some(n)) => Arc::ptr_eq(p, n),
            _ => false,
        };

        let retire_lazy_mm = prev_user_vm.is_none() && next_addr_space.is_some() && !same_mm;

        if let Some(next_mm) = next_addr_space {
            if !same_mm {
                next_mm.active_cpus_set(cpu);
            }

            // Lazy borrowers remain active shootdown targets: matching loaded
            // roots can be reused, including returns from NULL-mm workers.
            // Do not refresh generation without a real invalidation.
            let reuse_loaded_mm =
                same_mm && crate::mm::tlb::tlb_state_force(cpu).loaded_is(&next_mm);
            if !reuse_loaded_mm {
                next_mm.make_current();
            }
            compiler_fence(Ordering::SeqCst);

            if !same_mm {
                if let Some(prev_mm) = prev_active_mm.as_ref() {
                    prev_mm.active_cpus_clear(cpu);
                }
            }
            // Without a reload, preserve the recorded generation;
            // concurrent shootdowns still perform their flush before ack.
            if !reuse_loaded_mm {
                crate::mm::tlb::tlb_state_set_loaded_mm(next_mm.clone());
            }
        }
        // Per-CPU ownership is established. A terminal switch cannot
        // leave temporary mm owners awaiting destruction on the abandoned stack.
        drop(prev_user_vm);
        if retire_lazy_mm {
            if let Some(mm) = prev_active_mm {
                crate::mm::lazy_mm_drop::enqueue(mm);
            }
        } else {
            drop(prev_active_mm);
        }
        compiler_fence(Ordering::SeqCst);
        // 切换内核栈

        // 获取arch info的锁，并强制泄露其守卫（切换上下文后，在switch_finish_hook中会释放锁）
        let next_arch = SpinLockGuard::leak(next.arch_info_irqsave()) as *mut ArchPCBInfo;
        let prev_arch = SpinLockGuard::leak(prev.arch_info_irqsave()) as *mut ArchPCBInfo;

        // 恢复当前的 preempt count*2
        ProcessManager::current_pcb().preempt_enable();
        ProcessManager::current_pcb().preempt_enable();

        PROCESS_SWITCH_RESULT.as_mut().unwrap().get_mut().prev_pcb = Some(prev);
        PROCESS_SWITCH_RESULT.as_mut().unwrap().get_mut().next_pcb = Some(next);
        compiler_fence(Ordering::SeqCst);
        // 正式切换上下文
        switch_to_inner(prev_arch, next_arch);
    }
}

/// Switches from the task of `prev`, which is the current one, to that of
/// `next`. The context of a task that runs for the first time is made here, on
/// its kernel stack below its frame. The task that goes on first calls
/// `switch_finish_hook`: here if it ran before, else in `kthread_start` or
/// `user_start`.
unsafe fn switch_to_inner(prev: *mut ArchPCBInfo, next: *mut ArchPCBInfo) {
    // The task that runs when the first switch happens is the boot task of
    // this CPU.
    if (*prev).context.is_none() {
        (*prev).context = Some(boot_context());
    }
    let context = match (*next).context {
        Some(context) => context,
        None => {
            let start: fn(usize) = match (*next).start {
                Start::KernelThread => kthread_start,
                Start::User => user_start,
            };
            let (frame, stack_top) = ((*next).frame, (*next).stack_top);
            let context = kern_miri_context_create(
                start,
                frame,
                frame,
                frame - (stack_top - KernelStack::SIZE),
            );
            (*next).context = Some(context);
            context
        }
    };
    // Interrupts are disabled on both sides of the switch.
    kern_miri_context_switch(context);
    crate::process::switch_finish_hook();
}

/// The start of a new kernel thread, whose frame is at `frame`.
fn kthread_start(frame: usize) {
    // SAFETY: the end of the switch to this task.
    unsafe { crate::process::switch_finish_hook() };
    // SAFETY: `copy_thread` put the frame of `KernelThreadMechanism::__inner_create` there.
    unsafe { kthread::bootstrap(frame as *const TrapFrame) }
}

/// The start of the child of a fork: its user program goes on with the frame
/// at `frame`, the copy of the parent's with the result 0.
fn user_start(frame: usize) {
    // SAFETY: the end of the switch to this task.
    unsafe { crate::process::switch_finish_hook() };
    // SAFETY: `copy_thread` put the frame there, at the top of the kernel stack.
    unsafe { user::run(frame as *mut TrapFrame) }
}

/// Leaves the kernel for the user program of the current task, which starts
/// with the registers `trap_frame`.
pub unsafe fn arch_switch_to_user(trap_frame: TrapFrame) -> ! {
    // 以下代码不能发生中断
    CurrentIrqArch::interrupt_disable();

    let frame = {
        let current_pcb = ProcessManager::current_pcb();
        let stack_top = current_pcb.kernel_stack().stack_max_address().data();
        stack_top - core::mem::size_of::<TrapFrame>()
    };
    let here = stack_address();
    assert!(
        here < frame,
        "arch_switch_to_user(): the stack at {here:#x} reaches the frame at {frame:#x}"
    );

    // 重要！在这里之后，一定要保证上面的引用计数变量、动态申请的变量、锁的守卫都被drop了，否则可能导致内存安全问题！
    let frame = frame as *mut TrapFrame;
    frame.write(trap_frame);
    compiler_fence(Ordering::SeqCst);
    user::run(frame)
}

/// # 功能
///
/// 停止当前CPU的运行，系统进入最终的停机状态
pub(crate) fn stop_this_cpu() -> ! {
    let cpu_id = current_cpu_id();

    unsafe {
        CurrentIrqArch::interrupt_disable();
    }

    smp_cpu_manager().begin_shutdown_current_cpu(cpu_id);
    primitives::timer_set(u64::MAX);
    smp_cpu_manager().complete_shutdown_current_cpu(cpu_id);

    primitives::cpu_stop()
}
