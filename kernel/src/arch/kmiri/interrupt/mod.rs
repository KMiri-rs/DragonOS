//! Interrupts, and the registers of a user program ([`TrapFrame`]).
//!
//! A CPU of the machine is interrupted by its timer, by another CPU, or by a
//! numbered line of a device. All three come in at [`entry::irq_entry`].
pub(super) mod entry;
pub mod ipi;
mod lines;

use core::any::Any;
use core::sync::atomic::{compiler_fence, Ordering};

use kprobe::ProbeArgs;
use log::error;
use system_error::SystemError;

use crate::{
    arch::CurrentIrqArch,
    exception::{InterruptArch, IrqFlags, IrqFlagsGuard, IrqNumber},
    process::ProcessManager,
};

use super::asm::irqflags::{local_irq_restore, local_irq_save};
use super::primitives::{self, UserEntry, UserPosition};

pub struct KmiriInterruptArch;

impl InterruptArch for KmiriInterruptArch {
    #[inline(never)]
    unsafe fn arch_irq_init() -> Result<(), SystemError> {
        CurrentIrqArch::interrupt_disable();

        return Ok(());
    }

    unsafe fn interrupt_enable() {
        primitives::irq_enable();
    }

    unsafe fn interrupt_disable() {
        primitives::irq_disable();
    }

    fn is_irq_enabled() -> bool {
        primitives::irq_is_enabled()
    }

    unsafe fn save_and_disable_irq() -> IrqFlagsGuard {
        compiler_fence(Ordering::SeqCst);
        let flags = IrqFlags::new(local_irq_save());
        let guard = IrqFlagsGuard::new(flags);
        compiler_fence(Ordering::SeqCst);
        return guard;
    }

    unsafe fn restore_irq(flags: IrqFlags) {
        compiler_fence(Ordering::SeqCst);
        local_irq_restore(flags.flags());
        compiler_fence(Ordering::SeqCst);
    }

    fn probe_total_irq_num() -> u32 {
        lines::LINES
    }

    fn ack_bad_irq(irq: IrqNumber) {
        error!("Unexpected interrupt on line {}", irq.data());
        primitives::irq_line_ack(irq.data());
    }

    fn arch_early_irq_init() -> Result<(), SystemError> {
        lines::init()
    }

    fn arch_ap_early_irq_init() -> Result<(), SystemError> {
        Ok(())
    }
}

/// `orig_nr` of a frame that is not of a system call.
const NO_SYSCALL: usize = usize::MAX;

/// What the kernel keeps of a user context while the kernel runs: at the top
/// of the task's kernel stack. For an interrupt of kernel code there is an
/// empty one, as the kernel's own context is KMiri's.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct TrapFrame {
    /// Where the program goes on.
    pub(super) position: UserPosition,
    /// Why it entered the kernel.
    pub(super) entry: UserEntry,
    /// The number of the system call the kernel was entered with, which stays
    /// when the system call sets its result.
    orig_nr: usize,
    /// Whether these are the registers of a user program that the kernel
    /// interrupted or serves.
    from_user: bool,
}

impl Default for TrapFrame {
    fn default() -> Self {
        Self::new()
    }
}

impl TrapFrame {
    pub fn new() -> Self {
        Self {
            position: UserPosition::default(),
            entry: UserEntry::default(),
            orig_nr: 0,
            from_user: false,
        }
    }

    /// The frame for an interrupt of kernel code.
    fn of_kernel() -> Self {
        Self {
            orig_nr: NO_SYSCALL,
            ..Self::new()
        }
    }

    /// The kernel is entered from this user context: for the system call
    /// `nr`, or for something else.
    pub(super) fn leave_user(&mut self, nr: Option<usize>) {
        self.from_user = true;
        self.orig_nr = nr.unwrap_or(NO_SYSCALL);
    }

    /// A new program starts.
    pub(super) fn start_program(&mut self, entry: usize, sp: usize) {
        self.position = UserPosition {
            pc: entry,
            sp,
            ..UserPosition::default()
        };
        self.entry = UserEntry::default();
        self.from_user = true;
    }

    /// 设置中断栈帧返回值
    pub fn set_return_value(&mut self, value: usize) {
        self.position.values[0] = value;
    }

    /// Reads the return value of the system call.
    #[inline]
    pub fn get_syscall_return(&self) -> usize {
        self.position.values[0]
    }

    /// 判断当前中断是否来自用户模式
    pub fn is_from_user(&self) -> bool {
        self.from_user
    }

    /// 设置当前的程序计数器
    pub fn set_pc(&mut self, pc: usize) {
        self.position.pc = pc;
    }

    /// 获取当前的程序计数器
    #[inline]
    pub fn pc(&self) -> usize {
        self.position.pc
    }

    /// 返回当前 TrapFrame 对应的用户态栈指针。
    #[inline(always)]
    pub fn stack_pointer(&self) -> usize {
        self.position.sp
    }

    pub fn set_stack_pointer(&mut self, sp: usize) {
        self.position.sp = sp;
    }

    /// The address of the thread's local storage.
    pub fn tls(&self) -> usize {
        self.position.tls
    }

    pub fn set_tls(&mut self, tls: usize) {
        self.position.tls = tls;
    }

    /// The arguments of the system call; 0 if the kernel was entered for
    /// something else.
    pub fn syscall_args(&self) -> [usize; 6] {
        if self.entry.kind != UserEntry::SYSCALL {
            return [0; 6];
        }
        let [_nr, args @ ..] = self.entry.words;
        args
    }

    pub fn set_syscall_args(&mut self, args: [usize; 6]) {
        if self.entry.kind == UserEntry::SYSCALL {
            self.entry.words[1..].copy_from_slice(&args);
        }
    }

    /// 获取系统调用号
    ///
    /// # Safety
    /// 该函数只能在系统调用上下文中调用，
    /// 在其他上下文中，该函数返回值未定义
    pub unsafe fn syscall_nr(&self) -> Option<usize> {
        if self.orig_nr == NO_SYSCALL {
            return None;
        }
        Some(self.orig_nr)
    }

    pub fn set_syscall_nr(&mut self, nr: usize) {
        self.orig_nr = nr;
    }

    /// 获取系统调用错误码
    ///
    /// # Safety
    /// 该函数只能在系统调用上下文中调用，
    /// 在其他上下文中，该函数返回值未定义
    ///
    /// # Returns
    /// 返回一个 `Option<SystemError>`，表示系统调用的错误码。
    pub unsafe fn syscall_error(&self) -> Option<SystemError> {
        let val = self.position.values[0] as i32;
        SystemError::from_posix_errno(val)
    }

    /// The number of the system call as an `int`, which a tracer may have
    /// changed.
    #[inline]
    pub fn get_orig_syscall_nr(&self) -> i64 {
        (self.orig_nr as u32 as i32) as i64
    }
}

// A probe reports the address after its breakpoint.
impl ProbeArgs for TrapFrame {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn break_address(&self) -> usize {
        self.position.pc - 1
    }

    fn debug_address(&self) -> usize {
        self.position.pc
    }
}

impl uprobe::ProbeArgs for TrapFrame {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn break_address(&self) -> usize {
        self.position.pc - 1
    }

    fn debug_address(&self) -> usize {
        self.position.pc
    }
}

impl crate::process::rseq::RseqTrapFrame for TrapFrame {
    #[inline]
    fn rseq_effective_ip(&self) -> usize {
        ProcessManager::current_pcb()
            .uprobe
            .active_probe_vaddr()
            .unwrap_or(self.position.pc)
    }

    #[inline]
    fn redirect_rseq_ip(&mut self, ip: usize) {
        // rseq owns the final redirect. Consume an active probe step first so
        // its later completion cannot restore its return address over `ip`.
        crate::exception::uprobe::abort_current_xol(self);
        self.position.pc = ip;
    }
}
