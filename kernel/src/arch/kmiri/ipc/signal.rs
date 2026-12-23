//! Signals: the way into a signal handler of a user program and back.
//!
//! What is delivered, and what happens to the interrupted system call, is as
//! on the other architectures. The frame on the user stack holds the registers
//! KMiri knows ([`UserPosition`], [`UserEntry`]).
pub use crate::ipc::generic_signal::AtomicGenericSignal as AtomicSignal;
pub use crate::ipc::generic_signal::GenericSigChildCode as SigChildCode;
pub use crate::ipc::generic_signal::GenericSigSet as SigSet;
pub use crate::ipc::generic_signal::GenericSigStackFlags as SigStackFlags;
pub use crate::ipc::generic_signal::GenericSignal as Signal;
pub use crate::ipc::generic_signal::GENERIC_MAX_SIG_NUM as MAX_SIG_NUM;

use core::{
    ffi::c_void,
    intrinsics::unlikely,
    mem::{offset_of, size_of},
    sync::atomic::{compiler_fence, Ordering},
};

use defer::defer;
use log::error;
use system_error::SystemError;

use crate::{
    arch::{
        interrupt::TrapFrame,
        primitives::{UserEntry, UserPosition},
        syscall::nr::SYS_RESTART_SYSCALL,
        CurrentIrqArch, MMArch,
    },
    exception::InterruptArch,
    ipc::{
        kill::send_signal_to_pid,
        signal::{restore_saved_sigmask, set_current_blocked},
        signal_types::{
            PosixSigInfo, SaHandlerType, SigInfo, Sigaction, SigactionType, SignalArch, SignalFlags,
        },
    },
    mm::{MemoryManagementArch, VirtAddr},
    process::{ptrace, rseq::Rseq, ProcessControlBlock, ProcessFlags, ProcessManager},
    syscall::user_access::{copy_to_user_protected, UserBufferReader, UserBufferWriter},
};

/// 信号处理的栈的栈指针的最小对齐数量
pub const STACK_ALIGN: usize = 16;
pub const MINSIGSTKSZ: usize = 2048;

/// The bytes below its stack pointer that a program may use without moving it.
const RED_ZONE: usize = 128;

/// A program is made to repeat its system call by moving it back so far: the
/// length of the instruction.
const SYSCALL_LEN: usize = 2;

bitflags! {
    #[repr(C,align(8))]
    #[derive(Default)]
    pub struct SigFlags:u32{
        const SA_NOCLDSTOP =  1;
        const SA_NOCLDWAIT = 2;
        const SA_SIGINFO   = 4;
        const SA_ONSTACK   = 0x08000000;
        const SA_RESTART   = 0x10000000;
        const SA_NODEFER  = 0x40000000;
        const SA_RESETHAND = 0x80000000;
        const SA_RESTORER   =0x04000000;
        const SA_ALL = Self::SA_NOCLDSTOP.bits()|Self::SA_NOCLDWAIT.bits()|Self::SA_NODEFER.bits()|Self::SA_ONSTACK.bits()|Self::SA_RESETHAND.bits()|Self::SA_RESTART.bits()|Self::SA_SIGINFO.bits()|Self::SA_RESTORER.bits();
    }
}

/// `stack_t` of the user program.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct StackT {
    ss_sp: *mut c_void,
    ss_flags: i32,
    ss_size: usize,
}

/// `ucontext_t` of the user program. A handler finds the stack and the mask
/// where the C library of a 64-bit Linux program has them; between them is
/// room for the registers of a processor, which holds what KMiri has instead.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct UserContext {
    flags: usize,
    link: usize,
    stack: StackT,
    position: UserPosition,
    entry: UserEntry,
    reserved: [usize; 17],
    /// The first 64 signals of 1024; the kernel has no more.
    sigmask: [u64; 16],
}

const _: () = {
    assert!(offset_of!(UserContext, stack) == 16);
    assert!(offset_of!(UserContext, sigmask) == 296);
    assert!(size_of::<UserContext>() == 424);
};

impl UserContext {
    fn new(frame: &TrapFrame, oldset: &SigSet, stack: &KmiriSigStack) -> Self {
        let mut sigmask = [0; 16];
        sigmask[0] = oldset.bits();
        Self {
            flags: 0,
            link: 0,
            stack: stack.to_user_stack(),
            position: frame.position,
            entry: frame.entry,
            reserved: [0; 17],
            sigmask,
        }
    }

    /// The program goes on where the signal interrupted it. The handler shares
    /// the thread's local storage, and may have moved it.
    fn restore(&self, frame: &mut TrapFrame) {
        frame.position = UserPosition {
            tls: frame.position.tls,
            ..self.position
        };
        // Also why the program had entered the kernel: the handler entered it
        // since, and the call to make again (`try_restart_syscall`) is there.
        frame.entry = self.entry;
    }
}

/// What a signal handler finds on its stack.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct SigFrame {
    /// Where the handler returns to: the code that calls `rt_sigreturn`.
    ret_code: usize,
    context: UserContext,
    siginfo: PosixSigInfo,
}

/// 信号处理备用栈的信息（用于 sigaltstack）
#[derive(Debug, Clone, Copy)]
pub struct KmiriSigStack {
    pub sp: usize,
    pub flags: SigStackFlags,
    pub size: usize,
}

impl KmiriSigStack {
    pub fn new() -> Self {
        Self {
            sp: 0,
            flags: SigStackFlags::SS_DISABLE,
            size: 0,
        }
    }

    /// 检查给定的栈指针 `sp` 是否在当前备用信号栈的范围内。
    #[inline]
    pub fn on_sig_stack(&self, sp: usize) -> bool {
        !self.flags.contains(SigStackFlags::SS_AUTODISARM) && self.contains_sp(sp)
    }

    /// Pure range check, without considering `SS_AUTODISARM`.
    #[inline]
    fn contains_sp(&self, sp: usize) -> bool {
        self.sp != 0 && self.size != 0 && sp > self.sp && sp.wrapping_sub(self.sp) <= self.size
    }

    #[inline]
    fn to_user_stack(self) -> StackT {
        StackT {
            ss_sp: self.sp as *mut c_void,
            ss_flags: self.flags.bits() as i32,
            ss_size: self.size,
        }
    }

    fn from_user_stack(user_stack: StackT, current_sp: usize) -> Result<Self, SystemError> {
        let flags =
            SigStackFlags::from_bits(user_stack.ss_flags as u32).ok_or(SystemError::EINVAL)?;
        let ss_mode = flags.difference(SigStackFlags::SS_AUTODISARM);
        if !(ss_mode.is_empty()
            || ss_mode == SigStackFlags::SS_DISABLE
            || ss_mode == SigStackFlags::SS_ONSTACK)
        {
            return Err(SystemError::EINVAL);
        }

        let pcb = ProcessManager::current_pcb();
        if pcb.sig_altstack().on_sig_stack(current_sp) {
            return Err(SystemError::EPERM);
        }

        if flags.contains(SigStackFlags::SS_DISABLE) {
            Ok(Self {
                sp: 0,
                flags,
                size: 0,
            })
        } else {
            if user_stack.ss_size < MINSIGSTKSZ {
                return Err(SystemError::ENOMEM);
            }
            Ok(Self {
                sp: user_stack.ss_sp as usize,
                flags,
                size: user_stack.ss_size,
            })
        }
    }
}

impl Default for KmiriSigStack {
    fn default() -> Self {
        Self::new()
    }
}

unsafe fn do_signal(frame: &mut TrapFrame, got_signal: &mut bool) {
    let pcb = ProcessManager::current_pcb();

    // Linux uprobe_deny_signal(): a normal asynchronous signal cannot build a
    // signal frame in the middle of a single XOL instruction; a synchronous trap
    // or fatal signal must first go back to the original probe address.
    if !crate::exception::uprobe::signal_gate(frame) {
        return;
    }

    // Pending publication and current's clearing are serialized by the pending
    // locks. The outer return path still handles stops, restart and saved masks
    // even when there is no signal queue work to inspect here.
    if !pcb.has_pending_signal_fast() {
        return;
    }

    // Read the process-level shared_pending bitmap first (the sighand read lock
    // is released right after).
    // This must complete before taking the sig_info read lock: otherwise do_signal
    // takes the sighand read lock while holding sig_info's, conflicting with the
    // recalc_sigpending_tsk (sender context) sighand(read)→sig_info(read) lock order.
    // DragonOS RwLock is writer-preferring; with concurrent sighand writers
    // (sigaction) and sig_info writers (sigprocmask) this can form an AB-BA deadlock.
    let shared_pending = pcb.process_signal().shared_pending_signal().bits();

    let siginfo = pcb.try_siginfo_irqsave(5);

    if unlikely(siginfo.is_none()) {
        pcb.recalc_sigpending();
        return;
    }

    let siginfo_read_guard = siginfo.unwrap();

    // 检查 sigpending 是否为 0（需要同时检查线程级 pending 和进程级 shared_pending）
    let thread_pending = siginfo_read_guard.sig_pending().signal().bits();
    if (thread_pending == 0 && shared_pending == 0) || !frame.is_from_user() {
        // 若没有正在等待处理的信号，或者将要返回到的是内核态，则返回
        drop(siginfo_read_guard);
        pcb.recalc_sigpending();
        return;
    }

    let mut sig_number: Signal;
    let mut info: Option<SigInfo>;
    let mut sigaction: Sigaction;
    let mut first_iter = true;
    let mut sig_block: SigSet = *siginfo_read_guard.sig_blocked();
    let mut frame_oldset: SigSet = if pcb.flags().contains(ProcessFlags::RESTORE_SIG_MASK) {
        *siginfo_read_guard.saved_sigmask()
    } else {
        sig_block
    };
    drop(siginfo_read_guard);

    loop {
        if !first_iter {
            let g = pcb.sig_info_irqsave();
            sig_block = *g.sig_blocked();
            if !pcb.flags().contains(ProcessFlags::RESTORE_SIG_MASK) {
                frame_oldset = sig_block;
            }
        }
        first_iter = false;
        (sig_number, info) = pcb.dequeue_pending_signal(&sig_block);

        // 如果信号非法，则直接返回
        if sig_number == Signal::INVALID {
            return;
        }

        // ptrace signal-delivery-stop
        if pcb.is_traced() && sig_number != Signal::SIGKILL {
            match ptrace::ptrace_signal(&pcb, sig_number, &mut info) {
                None => continue,
                Some(new_sig) => {
                    sig_number = new_sig;
                }
            }
        }

        // 对 kernel-only 信号（如 SIGKILL/SIGSTOP）直接使用默认处理，避免任何用户帧构造
        if sig_number.kernel_only() {
            // 释放锁，按常规路径在本线程上下文执行默认处理
            drop(pcb);
            CurrentIrqArch::interrupt_enable();
            sig_number.handle_default();
            return;
        }

        {
            let g = pcb.sig_info_irqsave();
            sig_block = *g.sig_blocked();
            if !pcb.flags().contains(ProcessFlags::RESTORE_SIG_MASK) {
                frame_oldset = sig_block;
            }
        }
        sigaction = pcb.sighand().handler_for_delivery(sig_number).unwrap();

        let customized = match sigaction.action() {
            SigactionType::SaHandler(SaHandlerType::Error) => {
                error!("Trying to handle a Sigerror on Process:{:?}", pcb.raw_pid());
                return;
            }
            SigactionType::SaHandler(SaHandlerType::Ignore) => continue,
            SigactionType::SaHandler(SaHandlerType::Default) => false,
            SigactionType::SaHandler(SaHandlerType::Customized(_)) => true,
            SigactionType::SaSigaction(_) => todo!(),
        };

        // Global init gets no signals it doesn't want. Container-init gets no
        // signals it doesn't want from same container.
        if !customized && pcb.process_signal().flags_contains(SignalFlags::UNKILLABLE) {
            continue;
        }
        break;
    }

    // no sig_struct guard to drop
    pcb.flags().remove(ProcessFlags::RESTORE_SIG_MASK);
    drop(pcb);
    // 做完上面的检查后，开中断
    CurrentIrqArch::interrupt_enable();

    *got_signal = true;
    if let SigactionType::SaHandler(SaHandlerType::Default) = sigaction.action() {
        sig_number.handle_default();
        return;
    }

    let oldset = frame_oldset;
    let mut blocked = sig_block | sigaction.mask();
    if !sigaction.flags().contains(SigFlags::SA_NODEFER) {
        blocked.insert(sig_number.into());
    }
    set_current_blocked(&mut blocked);

    // 注意！由于handle_signal里面可能会退出进程，
    // 因此这里需要检查清楚：上面所有的锁、arc指针都被释放了。否则会产生资源泄露的问题！
    let res: Result<(), SystemError> =
        handle_signal(sig_number, &mut sigaction, &info.unwrap(), &oldset, frame);
    compiler_fence(Ordering::SeqCst);
    if let Err(e) = res {
        let _ = if sig_number == Signal::SIGSEGV {
            crate::ipc::signal::force_kernel_default_signal_to_current(Signal::SIGSEGV)
        } else {
            crate::ipc::signal::force_kernel_signal_to_current(Signal::SIGSEGV)
        };
        if e != SystemError::EFAULT {
            error!(
                "Error occurred when handling signal: {}, pid={:?}, errcode={:?}",
                sig_number as i32,
                ProcessManager::current_pcb().raw_pid(),
                &e
            );
        }
    }
}

/// The program makes the interrupted system call again when it goes on.
fn repeat_syscall(frame: &mut TrapFrame) {
    frame.set_pc(frame.pc() - SYSCALL_LEN);
}

fn try_restart_syscall(frame: &mut TrapFrame) {
    defer!({
        // 如果没有信号需要传递，我们只需恢复保存的信号掩码
        restore_saved_sigmask();
    });

    if unsafe { frame.syscall_nr() }.is_none() {
        return;
    }

    match unsafe { frame.syscall_error() } {
        Some(
            SystemError::ERESTARTSYS | SystemError::ERESTARTNOHAND | SystemError::ERESTARTNOINTR,
        ) => repeat_syscall(frame),
        Some(SystemError::ERESTART_RESTARTBLOCK) => {
            frame.entry.words[0] = SYS_RESTART_SYSCALL;
            repeat_syscall(frame);
        }
        _ => {}
    }
}

pub struct KmiriSignalArch;

/// The stops a task makes before it returns to user mode.
fn stop_before_user_mode() {
    loop {
        {
            let current = ProcessManager::current_pcb();
            while current.ptrace_handle_pending_stop() {}
            current.handle_pending_group_stop();
        }
        crate::cgroup::freezer::handle_user_return();
        let flags = ProcessManager::current_pcb().flags().load();
        if !flags.intersects(ProcessFlags::PENDING_GROUP_STOP | ProcessFlags::PENDING_PTRACE_STOP) {
            break;
        }
    }
}

impl SignalArch for KmiriSignalArch {
    /// 处理信号，并尝试重启系统调用
    unsafe fn do_signal_or_restart(frame: &mut TrapFrame) {
        crate::security::keys::apply_pending_session_keyring();
        // Before returning to user space, check JOBCTL_TRAP_STOP and initiate a
        // PTRACE_EVENT_STOP ptrace_stop.
        // Sources: a fork'd seized child's initial stop, PTRACE_INTERRUPT, ptraced group-stop.
        stop_before_user_mode();

        let mut got_signal = false;
        do_signal(frame, &mut got_signal);

        // A stop or ptrace signal-delivery-stop may resume inside do_signal.
        // Recheck the freezer before executing even a newly built user handler.
        stop_before_user_mode();

        if got_signal {
            return;
        }
        try_restart_syscall(frame);
    }

    fn sys_rt_sigreturn(trap_frame: &mut TrapFrame) -> u64 {
        // The handler returned through the first word of its frame.
        let context_ptr = (trap_frame.stack_pointer() - size_of::<usize>()
            + offset_of!(SigFrame, context)) as *const UserContext;

        let context = match UserBufferReader::new(context_ptr, size_of::<UserContext>(), true)
            .and_then(|reader| reader.read_one_from_user::<UserContext>(0))
        {
            Ok(context) => context,
            Err(err) => {
                error!("sys_rt_sigreturn: failed to read ucontext: {:?}", err);
                let _ = crate::ipc::signal::force_kernel_default_signal_to_current(Signal::SIGSEGV);
                return 0;
            }
        };

        // Align with Linux restore_sigcontext(): after a signal handler returns, any pending
        // restart block should degrade to no-restart state. Subsequent manual calls to
        // restart_syscall should only get EINTR and must not continue consuming the old restart context.
        let _ = ProcessManager::current_pcb().restart_block().take();

        let mut sigmask = SigSet::from_bits_truncate(context.sigmask[0]);
        set_current_blocked(&mut sigmask);

        if let Ok(restored_stack) =
            KmiriSigStack::from_user_stack(context.stack, trap_frame.stack_pointer())
        {
            *ProcessManager::current_pcb().sig_altstack_mut() = restored_stack;
        }

        context.restore(trap_frame);

        // The result the interrupted system call had.
        trap_frame.get_syscall_return() as u64
    }
}

/// 真正发送signal，执行自定义的处理函数
#[inline(never)]
fn handle_signal(
    sig: Signal,
    sigaction: &mut Sigaction,
    info: &SigInfo,
    oldset: &SigSet,
    frame: &mut TrapFrame,
) -> Result<(), SystemError> {
    if unsafe { frame.syscall_nr() }.is_some() {
        let repeat = match unsafe { frame.syscall_error() } {
            Some(SystemError::ERESTARTNOHAND | SystemError::ERESTART_RESTARTBLOCK) => Some(false),
            Some(SystemError::ERESTARTSYS) => {
                Some(sigaction.flags().contains(SigFlags::SA_RESTART))
            }
            Some(SystemError::ERESTARTNOINTR) => Some(true),
            _ => None,
        };
        match repeat {
            Some(true) => repeat_syscall(frame),
            Some(false) => {
                frame.set_return_value(SystemError::EINTR.to_posix_errno() as isize as usize)
            }
            None => {}
        }
    }
    // 设置栈帧
    setup_frame(sig, sigaction, info, oldset, frame)
}

/// 在用户栈上设置信号栈帧
fn setup_frame(
    sig: Signal,
    sigaction: &mut Sigaction,
    info: &SigInfo,
    oldset: &SigSet,
    trap_frame: &mut TrapFrame,
) -> Result<(), SystemError> {
    let segv = || {
        let _ = send_signal_to_pid(ProcessManager::current_pcb().raw_pid(), Signal::SIGSEGV);
    };

    // 在设置信号栈帧之前，先处理 rseq
    if Rseq::on_signal(trap_frame).is_err() {
        return Err(SystemError::EFAULT);
    }

    let SigactionType::SaHandler(SaHandlerType::Customized(handler)) = sigaction.action() else {
        return Err(SystemError::EINVAL);
    };
    // 如果handler地址大于等于用户空间末尾，说明它在内核空间，这是非法的。
    if handler >= MMArch::USER_END_VADDR {
        error!("attempting to execute a signal handler from kernel");
        segv();
        return Err(SystemError::EFAULT);
    }
    // 64位程序必须由用户自行指定restorer
    if !sigaction.flags().contains(SigFlags::SA_RESTORER) {
        error!(
            "pid-{:?} forgot to set SA_FLAG_RESTORER for signal {:?}",
            ProcessManager::current_pcb().raw_pid(),
            sig as i32
        );
        segv();
        return Err(SystemError::EINVAL);
    }
    let ret_code = sigaction.restorer().unwrap().data();

    // 分配新的信号栈帧
    let frame_ptr = get_stack(sigaction, trap_frame);
    UserBufferWriter::new(frame_ptr as *mut SigFrame, size_of::<SigFrame>(), true).map_err(
        |_| {
            error!("In setup_frame: access check failed");
            segv();
            SystemError::EFAULT
        },
    )?;

    // Build the complete SigFrame on the kernel stack, then write it to the user
    // stack in one protected copy, so a bad user stack pointer returns
    // EFAULT/SIGSEGV rather than panicking.
    let pcb = ProcessManager::current_pcb();
    let sig_altstack = *pcb.sig_altstack();
    // SAFETY: integers and pointers, for which zero is a value; the padding
    // goes to the user as well.
    let mut frame: SigFrame = unsafe { core::mem::zeroed() };
    frame.ret_code = ret_code;
    frame.context = UserContext::new(trap_frame, oldset, &sig_altstack);
    frame.siginfo = info.convert_to_posix_siginfo();

    if sig_altstack.flags.contains(SigStackFlags::SS_AUTODISARM) {
        *pcb.sig_altstack_mut() = KmiriSigStack::new();
    }

    // SAFETY: the bytes of `frame`.
    let frame_bytes = unsafe {
        core::slice::from_raw_parts((&raw const frame).cast::<u8>(), size_of::<SigFrame>())
    };
    unsafe { copy_to_user_protected(VirtAddr::new(frame_ptr), frame_bytes) }.map_err(|_| {
        error!("In setup_frame: failed to write sigframe to user stack");
        segv();
        SystemError::EFAULT
    })?;

    // The handler gets the signal, the siginfo and the context. The result of
    // the system call was in the same place; `frame` has it.
    trap_frame.position.values = [
        sig as usize,
        frame_ptr + offset_of!(SigFrame, siginfo),
        frame_ptr + offset_of!(SigFrame, context),
        0,
    ];
    trap_frame.set_stack_pointer(frame_ptr);
    trap_frame.set_pc(handler.data());
    Ok(())
}

/// The address of the frame of a handler: on the alternate stack if the
/// handler asks for it, else below what the program uses of its stack.
fn get_stack(sigaction: &Sigaction, frame: &TrapFrame) -> usize {
    let pcb = ProcessManager::current_pcb();
    let stack = pcb.sig_altstack();

    let nested_altstack = stack.on_sig_stack(frame.stack_pointer());
    let entering_altstack = sigaction.flags().contains(SigFlags::SA_ONSTACK)
        && !stack.flags.contains(SigStackFlags::SS_DISABLE)
        && !nested_altstack;
    let top = if entering_altstack {
        stack.sp + stack.size
    } else {
        frame.stack_pointer() - RED_ZONE
    };

    // A function starts with its return address below an aligned stack.
    let sp = ((top - size_of::<SigFrame>()) & !(STACK_ALIGN - 1)) - size_of::<usize>();

    if (nested_altstack || entering_altstack) && !stack.contains_sp(sp) {
        return usize::MAX;
    }
    sp
}
