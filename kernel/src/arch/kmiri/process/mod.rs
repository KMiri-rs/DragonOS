#![allow(function_casts_as_integer)]

#[cfg(not(feature = "pvm"))]
use self::table::{switch_fs_and_gs, TSSManager, USER_DS};
use core::sync::atomic::AtomicBool;
use core::{
    intrinsics::unlikely,
    mem::ManuallyDrop,
    sync::atomic::{compiler_fence, AtomicU64, Ordering},
};

use alloc::sync::{Arc, Weak};

use kdepends::memoffset::offset_of;
use log::{error, warn};
use system_error::SystemError;
use x86::segmentation::SegmentSelector;

use crate::{
    exception::InterruptArch,
    libs::spinlock::{SpinLock, SpinLockGuard},
    mm::{percpu::PerCpu, VirtAddr},
    process::{
        fork::{CloneFlags, KernelCloneArgs},
        KernelStack, ProcessControlBlock, ProcessFlags, ProcessManager, PROCESS_SWITCH_RESULT,
    },
    smp::cpu::smp_cpu_manager,
    syscall::Syscall,
};

use self::{
    io_bitmap::TaskIoBitmap, kthread::kernel_thread_bootstrap_stage1, syscall::ARCH_SET_FS,
    table::KERNEL_DS,
};

use super::{
    cpu::current_cpu_id,
    driver::apic::CurrentApic,
    fpu::FpState,
    insn::{self, Sreg},
    interrupt::TrapFrame,
    syscall::X86_64GSData,
    CurrentIrqArch,
};

pub mod idle;
#[path = "../../x86_64/process/io_bitmap.rs"]
pub mod io_bitmap;
pub mod kthread;
#[path = "../../x86_64/process/syscall.rs"]
pub mod syscall;
pub mod table;

#[cfg(not(feature = "pvm"))]
extern "C" {
    /// 从中断返回
    fn ret_from_intr();
}

fn user_return_entry() -> usize {
    #[cfg(not(feature = "pvm"))]
    return ret_from_intr as usize;
    #[cfg(feature = "pvm")]
    return super::pvm::first_user_return as usize;
}

/// The BSP idle stack. Natively it is 32 KiB, the size of a kernel stack;
/// under KMiri a kernel stack is larger (`KernelStack::SIZE`, see
/// `process/kstack.rs`), and so is this one.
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

/// The address range of the BSP idle stack, on which `init/boot.rs` starts
/// the BSP (natively `head.S` loads `head_stack_start` into RSP).
pub(in crate::arch::x86_64) fn bsp_idle_stack_space() -> core::ops::Range<usize> {
    let start = core::ptr::addr_of!(BSP_IDLE_STACK_SPACE) as usize;
    start..start + core::mem::size_of::<InitProcUnion>()
}

/// x86 debug register primitives (ptrace hardware breakpoints).
///
/// DR0-3/DR7 are loaded per task by the context switch.
pub mod debugreg {
    /// Write the given debug register (DR0-3/DR7 only).
    #[inline]
    pub unsafe fn write_dr(n: usize, val: u64) {
        match n {
            0..=3 | 7 => unsafe { crate::arch::x86_64::insn::dr_write(n as u32, val) },
            _ => {}
        }
    }
    /// Write DR7. The write is serializing; call only when necessary.
    #[inline]
    pub unsafe fn write_dr7(val: u64) {
        unsafe { crate::arch::x86_64::insn::dr_write(7, val) }
    }
}

/// Per-CPU shadow of the current hardware DR7
static CPU_DR7: [AtomicU64; PerCpu::MAX_CPU_NUM as usize] =
    [const { AtomicU64::new(0) }; PerCpu::MAX_CPU_NUM as usize];
// The boot CPU and APs must install a known hardware state once before relying
// on the zero shadow; firmware/bootloader debug state is not part of our ABI.
static CPU_DR7_INITIALIZED: [AtomicBool; PerCpu::MAX_CPU_NUM as usize] =
    [const { AtomicBool::new(false) }; PerCpu::MAX_CPU_NUM as usize];
static CPU_DEBUG_OWNER_GENERATION: [AtomicU64; PerCpu::MAX_CPU_NUM as usize] =
    [const { AtomicU64::new(0) }; PerCpu::MAX_CPU_NUM as usize];

/// Per-CPU DR7 shadow slot; accessed only with IRQs off on the local CPU.
#[inline]
pub(crate) fn cpu_dr7() -> &'static AtomicU64 {
    &CPU_DR7[crate::smp::core::smp_get_processor_id().data() as usize]
}

#[inline]
pub(crate) fn cpu_debug_owner_generation() -> &'static AtomicU64 {
    &CPU_DEBUG_OWNER_GENERATION[crate::smp::core::smp_get_processor_id().data() as usize]
}

/// Restore the current task's latest debug-register state immediately before
/// returning to userspace. The pending flag keeps context switch from arming
/// DR7 while signal/ptrace work may schedule.
pub(crate) fn restore_current_debug_regs() {
    let _irq = unsafe { CurrentIrqArch::save_and_disable_irq() };
    let current = ProcessManager::current_pcb();
    current.flags().remove(ProcessFlags::PENDING_DEBUG);
    unsafe { load_task_debug_regs(&current) };
}

/// Clear local hardware state while exec replaces the current task image.
/// The saved task state and pending record have already been cleared.
pub(crate) fn clear_current_debug_regs(task: &ProcessControlBlock) {
    let _irq = unsafe { CurrentIrqArch::save_and_disable_irq() };
    unsafe { debugreg::write_dr7(0) };
    cpu_dr7().store(0, Ordering::Relaxed);
    cpu_debug_owner_generation().store(task.ptrace_session_generation(), Ordering::Relaxed);
}

pub(crate) unsafe fn load_task_debug_regs(task: &ProcessControlBlock) {
    debug_assert!(!CurrentIrqArch::is_irq_enabled());
    let initialized =
        &CPU_DR7_INITIALIZED[crate::smp::core::smp_get_processor_id().data() as usize];
    let generation = task.ptrace_session_generation();
    cpu_debug_owner_generation().store(generation, Ordering::Relaxed);
    let should_load = task.flags().contains(ProcessFlags::HW_DEBUG_REGS)
        && !task.flags().contains(ProcessFlags::PENDING_DEBUG);
    if should_load {
        let mut dr = task.ptrace_debug_regs_snapshot();
        dr[6] = 0;
        dr[7] &= !crate::process::ptrace::DR_CONTROL_RESERVED;
        if cpu_dr7().load(Ordering::Relaxed) != 0 {
            unsafe { debugreg::write_dr7(0) };
        }
        cpu_dr7().store(dr[7], Ordering::Relaxed);
        compiler_fence(Ordering::SeqCst);
        unsafe {
            debugreg::write_dr(0, dr[0]);
            debugreg::write_dr(1, dr[1]);
            debugreg::write_dr(2, dr[2]);
            debugreg::write_dr(3, dr[3]);
            debugreg::write_dr(7, dr[7]);
        }
        initialized.store(true, Ordering::Relaxed);
    } else if !initialized.load(Ordering::Relaxed) || cpu_dr7().load(Ordering::Relaxed) != 0 {
        // Avoid a debug-register VM exit when an ordinary task follows another
        // ordinary task. A previous breakpoint owner must still be disarmed.
        unsafe { debugreg::write_dr7(0) };
        cpu_dr7().store(0, Ordering::Relaxed);
        initialized.store(true, Ordering::Relaxed);
    }
}

#[inline]
fn task_fsgsbase_enabled() -> bool {
    #[cfg(feature = "pvm")]
    {
        true
    }
    #[cfg(not(feature = "pvm"))]
    {
        x86::controlregs::Cr4::from_bits_truncate(insn::cr4() as usize)
            .contains(x86::controlregs::Cr4::CR4_ENABLE_FSGSBASE)
    }
}

/// PCB中与架构相关的信息
#[derive(Debug)]
#[allow(dead_code)]
pub struct ArchPCBInfo {
    rflags: usize,
    rbx: usize,
    r12: usize,
    r13: usize,
    r14: usize,
    r15: usize,
    rbp: usize,
    rsp: usize,
    rip: usize,
    cr2: usize,
    fsbase: usize,
    gsbase: usize,
    fs: SegmentSelector,
    gs: SegmentSelector,
    /// 存储PCB系统调用栈以及在syscall过程中暂存用户态rsp的结构体
    gsdata: X86_64GSData,
    /// 浮点寄存器的状态
    fp_state: Option<FpState>,
    /// x86 I/O permission bitmap shared with forked user tasks.
    io_bitmap: Option<Arc<SpinLock<TaskIoBitmap>>>,
    /// The KMiri thread that holds the task's CPU context once the task has
    /// run: KMiri keeps the registers that `switch_to_inner` saves above
    /// natively (`rbx`, `r12`..`r15`, `rbp`, `rsp`, and the resume point).
    kmiri_thread: Option<usize>,
}

#[allow(dead_code)]
impl ArchPCBInfo {
    pub fn kernel_rsp(&self) -> usize {
        self.rsp
    }
    /// 创建一个新的ArchPCBInfo
    ///
    /// ## 参数
    ///
    /// - `kstack`：内核栈的引用，如果为None，则不会设置rsp和rbp。如果为Some，则会设置rsp和rbp为内核栈的最高地址。
    ///
    /// ## 返回值
    ///
    /// 返回一个新的ArchPCBInfo
    #[inline(never)]
    pub fn new(kstack: &KernelStack) -> Self {
        let mut r = Self {
            rflags: 0,
            rbx: 0,
            r12: 0,
            r13: 0,
            r14: 0,
            r15: 0,
            rbp: 0,
            rsp: 0,
            rip: 0,
            cr2: 0,
            fsbase: 0,
            gsbase: 0,
            gsdata: X86_64GSData {
                kaddr: VirtAddr::new(0),
                uaddr: VirtAddr::new(0),
            },
            fs: KERNEL_DS,
            gs: KERNEL_DS,
            fp_state: None,
            io_bitmap: None,
            kmiri_thread: None,
        };

        r.rsp = kstack.stack_max_address().data() - 8;
        r.rbp = kstack.stack_max_address().data();

        return r;
    }

    pub fn set_stack(&mut self, stack: VirtAddr) {
        self.rsp = stack.data();
    }

    pub fn set_stack_base(&mut self, stack_base: VirtAddr) {
        self.rbp = stack_base.data();
    }

    pub fn rbp(&self) -> usize {
        self.rbp
    }

    pub unsafe fn push_to_stack(&mut self, value: usize) {
        self.rsp -= core::mem::size_of::<usize>();
        *(self.rsp as *mut usize) = value;
    }

    pub unsafe fn pop_from_stack(&mut self) -> usize {
        let value = *(self.rsp as *const usize);
        self.rsp += core::mem::size_of::<usize>();
        value
    }

    pub fn save_fp_state(&mut self) {
        if self.fp_state.is_none() {
            self.fp_state = Some(FpState::new());
        }

        self.fp_state.as_mut().unwrap().save();
    }

    pub fn restore_fp_state(&mut self) {
        // Linux 语义：新建线程/进程在首次运行用户态前必须拥有确定的初始 FPU 状态
        // （x87 控制字 / MXCSR 等），不能继承上一个任务的寄存器状态。
        if self.fp_state.is_none() {
            self.fp_state = Some(FpState::new());
        }

        self.fp_state.as_ref().unwrap().restore();
    }

    /// 返回浮点寄存器结构体的副本
    pub fn fp_state(&self) -> &Option<FpState> {
        &self.fp_state
    }

    // 清空浮点寄存器
    pub fn clear_fp_state(&mut self) {
        if unlikely(self.fp_state.is_none()) {
            warn!("fp_state is none");
            return;
        }

        self.fp_state.as_mut().unwrap().clear();
    }
    pub unsafe fn save_fsbase(&mut self) {
        if task_fsgsbase_enabled() {
            self.fsbase = insn::rdfsbase() as usize;
        } else if self.fs.bits() != 0 {
            // Without FSGSBASE a non-null selector supplies the hidden base
            // from its descriptor. Linux does not preserve a stale MSR base
            // for this legacy state.
            self.fsbase = 0;
        } else {
            self.fsbase = insn::rdmsr(x86::msr::IA32_FS_BASE) as usize;
        }
    }

    pub(crate) unsafe fn save_fs_selector(&mut self) {
        let selector = insn::selector(Sreg::Fs);
        self.fs = SegmentSelector::from_raw(selector);
    }

    pub(crate) unsafe fn save_gs_selector(&mut self) {
        let selector = insn::selector(Sreg::Gs);
        self.gs = SegmentSelector::from_raw(selector);
    }

    /// Load a user-controlled selector with an exception-table fallback.
    /// Linux accepts any selector whose low 16 bits are zero or have RPL 3;
    /// a missing GDT/LDT descriptor is therefore handled at load time by
    /// clearing the hardware selector instead of faulting in kernel mode.
    pub(crate) unsafe fn restore_fs_selector(&mut self) {
        let selector = Self::load_fs_selector_with_fixup(self.fs.bits());
        self.fs = SegmentSelector::from_raw(selector);
    }

    pub(crate) unsafe fn restore_gs_selector(&mut self) {
        let selector = Self::load_gs_selector_with_fixup(self.gs.bits());
        self.gs = SegmentSelector::from_raw(selector);
    }

    pub(crate) unsafe fn load_fs_selector_with_fixup(selector: u16) -> u16 {
        // KMiri models no descriptor tables, so the load does not fault and
        // the exception-table fallback is never taken.
        insn::load_selector(Sreg::Fs, selector);
        selector
    }

    pub(crate) unsafe fn load_gs_selector_with_fixup(selector: u16) -> u16 {
        // KMiri models no descriptor tables, so the load does not fault and
        // the exception-table fallback is never taken.
        insn::load_selector(Sreg::Gs, selector);
        selector
    }

    /// Restore the user GS selector while kernel GS is active.
    ///
    /// `mov gs, selector` changes the active hidden GS base. Kernel entry code
    /// runs with the per-CPU GS base active, so mirror Linux's load_gs_index()
    /// and modify the inactive user side between a balanced swapgs pair.
    pub(crate) unsafe fn load_user_gs_selector_with_fixup(selector: u16) -> u16 {
        let irq_guard = CurrentIrqArch::save_and_disable_irq();
        insn::swapgs();
        let selector = Self::load_gs_selector_with_fixup(selector);
        insn::swapgs();
        drop(irq_guard);
        selector
    }

    pub(crate) unsafe fn load_ds_selector_with_fixup(selector: u16) -> u16 {
        // KMiri models no descriptor tables, so the load does not fault and
        // the exception-table fallback is never taken.
        insn::load_selector(Sreg::Ds, selector);
        selector
    }

    pub(crate) unsafe fn load_es_selector_with_fixup(selector: u16) -> u16 {
        // KMiri models no descriptor tables, so the load does not fault and
        // the exception-table fallback is never taken.
        insn::load_selector(Sreg::Es, selector);
        selector
    }

    pub unsafe fn save_gsbase(&mut self) {
        if task_fsgsbase_enabled() {
            self.gsbase = insn::rdgsbase() as usize;
        } else if self.gs.bits() != 0 {
            self.gsbase = 0;
        } else {
            self.gsbase = insn::rdmsr(x86::msr::IA32_GS_BASE) as usize;
        }
    }

    /// Save user GS base while in kernel context (after swapgs)
    pub unsafe fn save_user_gsbase(&mut self) {
        #[cfg(not(feature = "pvm"))]
        if !task_fsgsbase_enabled() && self.gs.bits() != 0 {
            self.gsbase = 0;
        } else {
            self.gsbase = insn::rdmsr(x86::msr::IA32_KERNEL_GSBASE) as usize;
        }
    }

    /// Write user GS base from kernel context: goes to IA32_KERNEL_GSBASE
    pub unsafe fn restore_user_gsbase(&mut self) {
        #[cfg(not(feature = "pvm"))]
        insn::wrmsr(x86::msr::IA32_KERNEL_GSBASE, self.gsbase as u64);
    }

    pub unsafe fn restore_fsbase(&mut self) {
        if task_fsgsbase_enabled() {
            insn::wrfsbase(self.fsbase as u64);
        } else {
            insn::wrmsr(x86::msr::IA32_FS_BASE, self.fsbase as u64);
        }
    }

    /// Clear the FS segment selector (hardware register and field)
    pub unsafe fn load_fs_selector_zero(&mut self) {
        self.fs = SegmentSelector::new(0, x86::Ring::Ring0);
        unsafe { insn::load_selector(Sreg::Fs, 0) };
    }

    /// Clear the GS segment selector
    pub unsafe fn load_gs_selector_zero(&mut self) {
        self.gs = SegmentSelector::new(0, x86::Ring::Ring0);
        #[cfg(not(feature = "pvm"))]
        unsafe {
            insn::load_selector(Sreg::Gs, 0)
        };
        #[cfg(feature = "pvm")]
        super::pvm::load_gs_selector(0);
    }

    pub unsafe fn restore_gsbase(&mut self) {
        if task_fsgsbase_enabled() {
            insn::wrgsbase(self.gsbase as u64);
        } else {
            insn::wrmsr(x86::msr::IA32_GS_BASE, self.gsbase as u64);
        }
    }

    /// 将gsdata写入KernelGsbase寄存器
    pub unsafe fn store_kernel_gsbase(&self) {
        insn::wrmsr(
            x86::msr::IA32_KERNEL_GSBASE,
            &self.gsdata as *const X86_64GSData as u64,
        );
    }

    /// ### 初始化系统调用栈，不得与PCB内核栈冲突(即传入的应该是一个新的栈，避免栈损坏)
    pub fn init_syscall_stack(&mut self, stack: &KernelStack) {
        self.gsdata.set_kstack(stack.stack_max_address() - 8);
    }

    pub fn fsbase(&self) -> usize {
        self.fsbase
    }

    pub fn gsbase(&self) -> usize {
        self.gsbase
    }

    /// Base exposed for a stopped task through ptrace. On legacy CPUs a
    /// non-null selector owns the hidden base; DragonOS has no per-task TLS
    /// GDT or LDT descriptors, so every such descriptor base is zero.
    pub(crate) fn ptrace_fsbase(&self) -> usize {
        if task_fsgsbase_enabled() || self.fs.bits() == 0 {
            self.fsbase
        } else {
            0
        }
    }

    pub(crate) fn ptrace_gsbase(&self) -> usize {
        if task_fsgsbase_enabled() || self.gs.bits() == 0 {
            self.gsbase
        } else {
            0
        }
    }

    pub(crate) fn fs_selector(&self) -> u16 {
        self.fs.bits()
    }

    pub(crate) fn gs_selector(&self) -> u16 {
        self.gs.bits()
    }

    /// Set user FS base (ptrace SETREGS write path).
    pub fn set_fsbase(&mut self, base: usize) {
        self.fsbase = base;
    }

    /// Set user GS base (same semantics as set_fsbase).
    pub fn set_gsbase(&mut self, base: usize) {
        self.gsbase = base;
    }

    pub(crate) fn set_fs_selector(&mut self, selector: u16) {
        self.fs = SegmentSelector::from_raw(selector);
    }

    pub(crate) fn set_gs_selector(&mut self, selector: u16) {
        self.gs = SegmentSelector::from_raw(selector);
    }

    pub fn cr2_mut(&mut self) -> &mut usize {
        &mut self.cr2
    }

    pub fn fp_state_mut(&mut self) -> &mut Option<FpState> {
        &mut self.fp_state
    }

    pub fn io_bitmap(&self) -> Option<Arc<SpinLock<TaskIoBitmap>>> {
        self.io_bitmap.clone()
    }

    pub fn io_bitmap_ref(&self) -> Option<&Arc<SpinLock<TaskIoBitmap>>> {
        self.io_bitmap.as_ref()
    }

    pub fn set_io_bitmap(&mut self, bitmap: Option<Arc<SpinLock<TaskIoBitmap>>>) {
        self.io_bitmap = bitmap;
    }

    /// ### 克隆ArchPCBInfo,需要注意gsdata也是对应clone的
    pub fn clone_all(&self) -> Self {
        Self {
            rflags: self.rflags,
            rbx: self.rbx,
            r12: self.r12,
            r13: self.r13,
            r14: self.r14,
            r15: self.r15,
            rbp: self.rbp,
            rsp: self.rsp,
            rip: self.rip,
            cr2: self.cr2,
            fsbase: self.fsbase,
            gsbase: self.gsbase,
            fs: self.fs,
            gs: self.gs,
            fp_state: self.fp_state,
            gsdata: self.gsdata.clone(),
            io_bitmap: self.io_bitmap.clone(),
            // The saved CPU context, as `rsp` and `rip` above.
            kmiri_thread: self.kmiri_thread,
        }
    }

    pub fn sync_current_state_before_fork(&mut self) {
        unsafe {
            self.save_fs_selector();
            self.save_fsbase();
            self.save_gs_selector();
            // fork runs in syscall context (after swapgs), so the true user gsbase
            // lives in IA32_KERNEL_GSBASE; save_user_gsbase is required.
            self.save_user_gsbase();
        }
    }

    // ### 从另一个ArchPCBInfo处clone,gsdata会被保留
    pub fn clone_from(&mut self, from: &Self) {
        let gsdata = self.gsdata.clone();
        *self = from.clone_all();
        self.gsdata = gsdata;
    }
}

impl ProcessControlBlock {
    /// 获取当前进程的pcb
    pub fn arch_current_pcb() -> Arc<Self> {
        // 获取栈指针
        let ptr = VirtAddr::new(insn::rsp());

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
        current_pcb: &Arc<ProcessControlBlock>,
        new_pcb: &Arc<ProcessControlBlock>,
        clone_args: &KernelCloneArgs,
        current_trapframe: &TrapFrame,
    ) -> Result<(), SystemError> {
        let clone_flags = clone_args.flags;
        let mut child_trapframe = *current_trapframe;

        // 子进程的返回值为0
        child_trapframe.set_return_value(0);

        // 设置子进程的栈基址（开始执行中断返回流程时的栈基址）
        let mut new_arch_guard = unsafe { new_pcb.arch_info() };
        let kernel_stack_guard = new_pcb.kernel_stack();

        // 设置子进程在内核态开始执行时的rsp、rbp
        new_arch_guard.set_stack_base(kernel_stack_guard.stack_max_address());

        let trap_frame_vaddr: VirtAddr =
            kernel_stack_guard.stack_max_address() - core::mem::size_of::<TrapFrame>();
        new_arch_guard.set_stack(trap_frame_vaddr);

        // 拷贝栈帧
        unsafe {
            if clone_args.stack != 0 {
                // stack 是栈的顶部（低地址），栈底需要加上 stack_size
                // 注意：x86_64 栈向下增长，所以 rsp 应该指向高地址
                let stack_top = clone_args.stack + clone_args.stack_size;
                child_trapframe.rsp = stack_top as u64;
            }
            let trap_frame_ptr = trap_frame_vaddr.data() as *mut TrapFrame;
            *trap_frame_ptr = child_trapframe;
        }

        let mut current_arch_guard = current_pcb.arch_info_irqsave();

        // Copy the parent's arch info
        // Note: the guard must be mut to save FP state
        current_arch_guard.sync_current_state_before_fork();

        // 在拷贝FP状态之前，先从硬件寄存器保存当前的FP状态
        // 这样确保即使在信号处理函数中fork，子进程也能继承fork时刻的真实FP寄存器状态
        current_arch_guard.save_fp_state();

        new_arch_guard.fsbase = current_arch_guard.fsbase;
        new_arch_guard.gsbase = current_arch_guard.gsbase;
        new_arch_guard.fs = current_arch_guard.fs;
        new_arch_guard.gs = current_arch_guard.gs;
        new_arch_guard.fp_state = current_arch_guard.fp_state;
        new_arch_guard.io_bitmap = current_arch_guard.io_bitmap.clone();

        // 拷贝浮点寄存器的状态
        if let Some(fp_state) = current_arch_guard.fp_state.as_ref() {
            new_arch_guard.fp_state = Some(*fp_state);
        }
        drop(current_arch_guard);

        // 设置返回地址（子进程开始执行的指令地址）
        if new_pcb.flags().contains(ProcessFlags::KTHREAD) {
            new_arch_guard.io_bitmap = None;
            let kthread_bootstrap_stage1_func_addr = kernel_thread_bootstrap_stage1 as usize;
            new_arch_guard.rip = kthread_bootstrap_stage1_func_addr;
        } else {
            new_arch_guard.rip = user_return_entry();
        }
        // The child starts at the resume point set above, not in the parent's
        // context that `clone_from` copied.
        new_arch_guard.kmiri_thread = None;

        // 设置tls
        if clone_flags.contains(CloneFlags::CLONE_SETTLS) {
            drop(new_arch_guard);
            Syscall::do_arch_prctl_64(new_pcb, ARCH_SET_FS, clone_args.tls, true)?;
        }

        return Ok(());
    }

    /// 切换进程
    ///
    /// ## 参数
    ///
    /// - `prev`：上一个进程的pcb
    /// - `next`：下一个进程的pcb
    pub unsafe fn switch_process(prev: Arc<ProcessControlBlock>, next: Arc<ProcessControlBlock>) {
        assert!(!CurrentIrqArch::is_irq_enabled());

        // 保存浮点寄存器
        prev.arch_info_irqsave().save_fp_state();
        // 切换浮点寄存器
        next.arch_info_irqsave().restore_fp_state();

        // Loading a selector can replace its hidden base. Preserve Linux's
        // selector-before-base ordering when installing the next FS state.
        let prev_fs_selector = {
            let mut prev_arch = prev.arch_info_irqsave();
            prev_arch.save_fs_selector();
            prev_arch.save_fsbase();
            prev_arch.fs_selector()
        };
        {
            let mut next_arch = next.arch_info_irqsave();
            let requested_fs_selector = next_arch.fs_selector();
            if prev_fs_selector != 0 || requested_fs_selector != 0 {
                next_arch.restore_fs_selector();
            }
            if task_fsgsbase_enabled() || requested_fs_selector <= 3 {
                next_arch.restore_fsbase();
            }
        }

        // 切换gsbase
        Self::switch_gsbase(&prev, &next);

        // Disarm the old owner before switching address spaces. The switch
        // tail installs the next owner's state on its own kernel stack.
        if cpu_dr7().load(Ordering::Relaxed) != 0 {
            unsafe { debugreg::write_dr7(0) };
            cpu_dr7().store(0, Ordering::Relaxed);
        }

        // 切换地址空间（无锁快速路径）
        let next_addr_space = next.basic().user_vm();
        let prev_user_vm = prev.basic().user_vm();
        let prev_active_mm = prev_user_vm
            .clone()
            .or_else(crate::mm::tlb::tlb_state_loaded_mm);
        let cpu = crate::smp::core::smp_get_processor_id();
        compiler_fence(Ordering::SeqCst);

        // INV-1: before loading a different user mm, mark this CPU active in the
        // next mm so concurrent remote shootdowns cannot miss the CPU after CR3
        // changes. Keep the previous bit until after the hardware switch; the
        // temporary double membership is safe and may only cause an extra IPI.
        // Order: set(next) → set CR3 → clear(prev) → update per-CPU TlbState.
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
            // Do not refresh generation without a real hardware invalidation.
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
            // Without a hardware reload, preserve the recorded generation;
            // concurrent shootdowns still perform their flush before ack.
            if !reuse_loaded_mm {
                crate::mm::tlb::tlb_state_set_loaded_mm(next_mm.clone());
            }
        }
        // Hardware/per-CPU ownership is established. A terminal switch cannot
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

        (*prev_arch).rip = switch_back as usize;

        // 恢复当前的 preempt count*2
        ProcessManager::current_pcb().preempt_enable();
        ProcessManager::current_pcb().preempt_enable();

        // 切换tss
        #[cfg(not(feature = "pvm"))]
        {
            TSSManager::current_tss().set_rsp(
                x86::Ring::Ring0,
                next.kernel_stack().stack_max_address().data() as u64,
            );
            TSSManager::invalidate_io_bitmap();
        }
        PROCESS_SWITCH_RESULT.as_mut().unwrap().get_mut().prev_pcb = Some(prev);
        PROCESS_SWITCH_RESULT.as_mut().unwrap().get_mut().next_pcb = Some(next);
        // debug!("switch tss ok");
        compiler_fence(Ordering::SeqCst);
        // 正式切换上下文
        switch_to_inner(prev_arch, next_arch);
    }

    #[cfg(not(feature = "pvm"))]
    unsafe fn switch_gsbase(prev: &Arc<ProcessControlBlock>, next: &Arc<ProcessControlBlock>) {
        insn::swapgs();
        let prev_gs_selector = {
            let mut prev_arch = prev.arch_info_irqsave();
            prev_arch.save_gs_selector();
            prev_arch.save_gsbase();
            prev_arch.gs_selector()
        };
        {
            let mut next_arch = next.arch_info_irqsave();
            let requested_gs_selector = next_arch.gs_selector();
            if prev_gs_selector != 0 || requested_gs_selector != 0 {
                next_arch.restore_gs_selector();
            }
            if task_fsgsbase_enabled() || requested_gs_selector <= 3 {
                next_arch.restore_gsbase();
            }
            // 将下一个进程的kstack写入kernel_gsbase
            next_arch.store_kernel_gsbase();
        }
        insn::swapgs();
    }

    #[cfg(feature = "pvm")]
    unsafe fn switch_gsbase(prev: &Arc<ProcessControlBlock>, next: &Arc<ProcessControlBlock>) {
        let prev_selector = {
            let mut prev_arch = prev.arch_info_irqsave();
            prev_arch.save_gs_selector();
            prev_arch.gs_selector()
        };
        let next_selector = next.arch_info_irqsave().gs_selector();
        if prev_selector != next_selector {
            super::pvm::load_gs_selector(next_selector);
        }
    }
}

/// `switch_to_inner`, which natively saves the callee-saved registers, RSP,
/// RFLAGS and the resume point of `prev`, loads those of `next`, and jumps to
/// `switch_finish_hook`. Under KMiri the CPU context of a task is a KMiri
/// thread: switching saves `prev`'s by suspending its thread, and loads
/// `next`'s by resuming `next`'s thread, made on the task's kernel stack the
/// first time it runs. As natively, RFLAGS goes with the task, and the task
/// that runs next first calls `switch_finish_hook` and then continues at its
/// resume point: after this call (`switch_back`) if it ran before, else at the
/// `rip` that `copy_thread` gave it.
unsafe fn switch_to_inner(prev: *mut ArchPCBInfo, next: *mut ArchPCBInfo) {
    use super::kmiri::{kern_miri_context_create, kern_miri_context_switch};

    // The task that runs when the first switch happens is the boot task of
    // this CPU, which runs on the thread `init/boot.rs` made.
    let current = (*prev).kmiri_thread.unwrap_or_else(super::init::boot::boot_thread);
    (*prev).kmiri_thread = Some(current);
    let thread = match (*next).kmiri_thread {
        Some(thread) => thread,
        None => {
            // `copy_thread`: the stack is the task's kernel stack (its top in
            // `rbp`) below the frame that `rsp` points to.
            let (rsp, stack_max) = ((*next).rsp, (*next).rbp);
            let start: fn(usize) = if (*next).rip == kernel_thread_bootstrap_stage1 as usize {
                kthread_start
            } else if (*next).rip == user_return_entry() {
                user_start
            } else {
                panic!(
                    "KMiri: a new task resumes at {:#x}, which the KMiri arch layer does not start",
                    (*next).rip
                )
            };
            let thread =
                kern_miri_context_create(start, rsp, rsp, rsp - (stack_max - KernelStack::SIZE));
            (*next).kmiri_thread = Some(thread);
            thread
        }
    };
    // `pushfq; pop [prev.rflags]; push [next.rflags]; popfq`.
    (*prev).rflags = insn::rflags() as usize;
    insn::set_rflags((*next).rflags as u64);
    kern_miri_context_switch(thread);
    // Resumed at `switch_back`, through `switch_finish_hook`.
    crate::process::switch_finish_hook();
}

/// A new kernel thread's start: the end of `switch_to_inner` (`jmp
/// switch_finish_hook`, which returns to `kernel_thread_bootstrap_stage1`),
/// then stage 1 on the frame at `frame`.
fn kthread_start(frame: usize) {
    // SAFETY: as the native switch tail, on the new task's stack.
    unsafe { crate::process::switch_finish_hook() };
    // SAFETY: `copy_thread` put the frame of `KernelThreadMechanism::__inner_create` there.
    unsafe { kthread::kernel_thread_bootstrap_stage1(frame as *const TrapFrame) }
}

/// The start of a task that `copy_thread` made for user mode (the child of a
/// fork): the end of `switch_to_inner` (`jmp switch_finish_hook`, which
/// returns to `ret_from_intr`), on the trap frame at `frame`, the copy of the
/// parent's with the result 0. From there the task returns to user mode.
fn user_start(frame: usize) {
    // SAFETY: as the native switch tail, on the new task's stack.
    unsafe { crate::process::switch_finish_hook() };
    // SAFETY: `copy_thread` put the task's trap frame there, at the top of its kernel stack.
    unsafe { super::user::run(frame as *mut TrapFrame) }
}

#[unsafe(naked)]
unsafe extern "sysv64" fn switch_back() -> ! {
    core::arch::naked_asm!("ret");
}

pub unsafe fn arch_switch_to_user(trap_frame: TrapFrame) -> ! {
    // 以下代码不能发生中断
    CurrentIrqArch::interrupt_disable();

    // 确保在返回用户态之前，当前任务的 FPU/SSE 状态已被恢复。
    // 这对于“第一次进入用户态但还没发生过一次调度切换”的任务尤为关键。
    ProcessManager::current_pcb()
        .arch_info_irqsave()
        .restore_fp_state();

    let current_pcb = ProcessManager::current_pcb();
    let trap_frame_vaddr = VirtAddr::new(
        current_pcb.kernel_stack().stack_max_address().data() - core::mem::size_of::<TrapFrame>(),
    );
    // debug!("trap_frame_vaddr: {:?}", trap_frame_vaddr);

    assert!(
        (insn::rsp()) < trap_frame_vaddr.data(),
        "arch_switch_to_user(): current_rsp >= fake trap 
        frame vaddr, this may cause some illegal access to memory! 
        rsp: {:#x}, trap_frame_vaddr: {:#x}",
        insn::rsp(),
        trap_frame_vaddr.data()
    );

    let new_rip = user_return_entry();
    let mut arch_guard = current_pcb.arch_info_irqsave();
    arch_guard.rsp = trap_frame_vaddr.data();

    #[cfg(not(feature = "pvm"))]
    {
        arch_guard.fs = USER_DS;
        arch_guard.gs = USER_DS;
        arch_guard.store_kernel_gsbase();
        switch_fs_and_gs(arch_guard.fs, arch_guard.gs);
    }
    #[cfg(feature = "pvm")]
    {
        arch_guard.load_fs_selector_zero();
        arch_guard.set_fsbase(0);
        arch_guard.restore_fsbase();
        arch_guard.load_gs_selector_zero();
        arch_guard.set_gsbase(0);
    }
    arch_guard.rip = new_rip;

    drop(arch_guard);

    drop(current_pcb);
    compiler_fence(Ordering::SeqCst);

    // 重要！在这里之后，一定要保证上面的引用计数变量、动态申请的变量、锁的守卫都被drop了，否则可能导致内存安全问题！

    compiler_fence(Ordering::SeqCst);
    #[cfg(not(feature = "pvm"))]
    TSSManager::update_io_bitmap_from_current();
    ready_to_switch_to_user(trap_frame, trap_frame_vaddr.data(), new_rip);
}

/// 由于需要依赖ret来切换到用户态，所以不能inline
#[inline(never)]
unsafe extern "sysv64" fn ready_to_switch_to_user(
    trap_frame: TrapFrame,
    trapframe_vaddr: usize,
    new_rip: usize,
) -> ! {
    *(trapframe_vaddr as *mut TrapFrame) = trap_frame;
    compiler_fence(Ordering::SeqCst);
    // `swapgs`, then `ret` to `new_rip`, which is `ret_from_intr` on the trap
    // frame (`user.rs`).
    debug_assert_eq!(new_rip, user_return_entry());
    insn::swapgs();
    super::user::run(trapframe_vaddr as *mut TrapFrame)
}

// bitflags! {
//     pub struct ProcessThreadFlags: u32 {
//     /*
//     * thread information flags
//     * - these are process state flags that various assembly files
//     *   may need to access
//     */
//     const TIF_NOTIFY_RESUME	= 1 << 1;	/* callback before returning to user */
//     const TIF_SIGPENDING	=	1 << 2;	/* signal pending */
//     const TIF_NEED_RESCHED	= 1 << 3;	/* rescheduling necessary */
//     const TIF_SINGLESTEP	=	1 << 4;	/* reenable singlestep on user return*/
//     const TIF_SSBD		= 1 << 5;	/* Speculative store bypass disable */
//     const TIF_SPEC_IB		= 1 << 9;	/* Indirect branch speculation mitigation */
//     const TIF_SPEC_L1D_FLUSH	= 1 << 10;	/* Flush L1D on mm switches (processes) */
//     const TIF_USER_RETURN_NOTIFY	= 1 << 11;	/* notify kernel of userspace return */
//     const TIF_UPROBE		= 1 << 12;	/* breakpointed or singlestepping */
//     const TIF_PATCH_PENDING	= 1 << 13;	/* pending live patching update */
//     const TIF_NEED_FPU_LOAD	= 1 << 14;	/* load FPU on return to userspace */
//     const TIF_NOCPUID		= 1 << 15;	/* CPUID is not accessible in userland */
//     const TIF_NOTSC		= 1 << 16;	/* TSC is not accessible in userland */
//     const TIF_NOTIFY_SIGNAL	= 1 << 17;	/* signal notifications exist */
//     const TIF_MEMDIE		= 1 << 20;	/* is terminating due to OOM killer */
//     const TIF_POLLING_NRFLAG	= 1 << 21;	/* idle is polling for TIF_NEED_RESCHED */
//     const TIF_IO_BITMAP		= 1 << 22;	/* uses I/O bitmap */
//     const TIF_SPEC_FORCE_UPDATE	= 1 << 23;	/* Force speculation MSR update in context switch */
//     const TIF_FORCED_TF		= 1 << 24;	/* true if TF in eflags artificially */
//     const TIF_BLOCKSTEP		= 1 << 25;	/* set when we want DEBUGCTLMSR_BTF */
//     const TIF_LAZY_MMU_UPDATES	= 1 << 27;	/* task is updating the mmu lazily */
//     const TIF_ADDR32		= 1 << 29;	/* 32-bit address space on 64 bits */
//     }
// }

/// # 功能
///
/// 停止当前CPU的运行，系统进入最终的停机状态
pub(crate) fn stop_this_cpu() -> ! {
    let cpu_id = current_cpu_id();

    unsafe {
        CurrentIrqArch::interrupt_disable();
    }

    smp_cpu_manager().begin_shutdown_current_cpu(cpu_id);
    crate::arch::kvm_para::shutdown_time();
    CurrentApic.disable_local_apic();
    smp_cpu_manager().complete_shutdown_current_cpu(cpu_id);

    // The halt loop must be instruction-only: this function may be entered
    // from the panic path, including memory exhaustion with interrupts
    // disabled. Every wakeup must not print or allocate memory again.
    // KMiri has no halt with interrupts off that never ends (its halt waits
    // for an interrupt, and not inside a handler): the stopped CPU spins, as
    // under PVM, which lets the other CPUs run.
    loop {
        core::hint::spin_loop();
    }
}
