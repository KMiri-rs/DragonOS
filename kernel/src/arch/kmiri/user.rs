//! User mode under KMiri.
//!
//! Natively DragonOS returns to user mode with `iretq` (the end of
//! `ret_from_intr` in `asm/entry.S`) or `sysretq` (the end of `syscall_64`),
//! and the CPU comes back at a `syscall` instruction or an exception. Under
//! KMiri the user program is the script of the KMiri config: where the CPU
//! would run it, the port asks KMiri what it does next
//! (`kern_miri_user_step`), then enters the kernel as the CPU and those entry
//! paths of `asm/entry.S` do, step by step.
//!
//! The user program takes time only in a `run` step of the script. The CPU is
//! then halted in `kern_miri_user_step`, which returns when that time is over
//! or an interrupt comes, and the interrupt arrives in `user_mode`; the program
//! computes for what is left of the step when the kernel returns to it.
//! It changes no registers but those its system calls pass.
use core::sync::atomic::AtomicPtr;

use super::insn::{self, cli, sti, Sreg};
use super::interrupt::TrapFrame;
use super::process::table::{USER_CS, USER_DS};
use super::syscall::syscall_handler;
use crate::mm::percpu::PerCpu;

extern "C" {
    /// `exception/entry.rs`, which `asm/entry.S` calls.
    fn irqentry_enter(frame: &mut TrapFrame);
    fn irqentry_exit(frame: &mut TrapFrame);
}

extern "Rust" {
    /// Returns 0 for a system call (`out[0]` its number, `out[1..7]` its
    /// arguments), 1 for a page fault (`out[0]` the address, `out[1]`
    /// whether it is a write, `out[2]` whether the page is present), 2 when
    /// the program ran for a while, or 4 when it returned (`ret`) from a
    /// function that the kernel called (a signal handler) to `*pc`.
    /// `prev_ret` is the result of the previous system call, and `out[3..6]`
    /// hold `rdi`, `rsi`, `rdx`, where the kernel passes the arguments of a
    /// signal handler. `ctx` tells
    /// this user context from the others, and `*pc` is its program counter:
    /// KMiri finds the program's place in its steps by it, and sets it to the
    /// place of the step it returns.
    fn kern_miri_user_step(
        ctx: usize,
        pc: *mut usize,
        prev_ret: usize,
        out: *mut [usize; 7],
    ) -> usize;
}

/// `KERNEL_DS`, which `Err_Code` loads into DS and ES.
const KERNEL_DS: u16 = 0x10;

/// Runs the user program of the current process, whose registers are
/// `frame`, from where `ready_to_switch_to_user` enters `ret_from_intr`.
///
/// # Safety
///
/// As `ready_to_switch_to_user`: `frame` is the trap frame at the top of the
/// kernel stack of the current task, and nothing on the stack needs dropping.
pub(super) unsafe fn run(frame: *mut TrapFrame) -> ! {
    ret_from_intr(frame);
    loop {
        user_mode(frame);
        // `out[3..6]`: the registers in which the kernel passes the
        // arguments of a signal handler that it calls in the program.
        let mut out = [
            0,
            0,
            0,
            (*frame).rdi as usize,
            (*frame).rsi as usize,
            (*frame).rdx as usize,
            0,
        ];
        // The trap frame at the top of its kernel stack is where the kernel
        // keeps the registers of a user context: `copy_thread` copies it
        // (RIP included) for the child of a fork.
        let pc = (&raw mut (*frame).rip).cast::<usize>();
        match kern_miri_user_step(frame as usize, pc, (*frame).rax as usize, &mut out) {
            0 => {
                // The `syscall` instruction is 2 bytes long.
                (*frame).rip += 2;
                syscall(frame, out)
            }
            1 => page_fault(frame, out),
            // The program ran for a while: the interrupts that became
            // pending arrive in `user_mode`.
            2 => {}
            // `ret` popped the return address off the user stack: the
            // kernel's signal frame is above it.
            4 => (*frame).rsp += 8,
            kind => panic!("KMiri: unknown user step {kind}"),
        }
    }
}

/// For each CPU, the frame of the user program while the CPU is in user mode,
/// where an interrupt enters the kernel with that frame. Natively user mode is
/// the state of one CPU (its privilege level): another CPU entering or leaving
/// user mode leaves it as it is.
static USER_MODE: [AtomicPtr<TrapFrame>; PerCpu::MAX_CPU_NUM as usize] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; PerCpu::MAX_CPU_NUM as usize];

/// `USER_MODE` of this CPU.
fn this_cpu_user_mode() -> &'static AtomicPtr<TrapFrame> {
    // SAFETY: the primitive has no preconditions.
    let cpu = unsafe { super::kmiri::kern_miri_current_cpu() };
    // KMiri has at most `MAX_CPU_NUM` CPUs.
    &USER_MODE[cpu]
}

/// User mode between two steps of the user program: `iretq`/`sysretq` gave it
/// the user's RFLAGS, with interrupts on, so the interrupts that are pending
/// arrive now, each from user mode (`irq_from_user`, which returns to user
/// mode). No time passes here: a program that computes does so in
/// `kern_miri_user_step`.
unsafe fn user_mode(frame: *mut TrapFrame) {
    use core::sync::atomic::Ordering;
    this_cpu_user_mode().store(frame, Ordering::Release);
    sti();
    // The interrupts that are pending are delivered here.
    user_program_runs();
    cli();
    this_cpu_user_mode().store(core::ptr::null_mut(), Ordering::Release);
}

/// The user program between two of its steps, in `user_mode` with interrupts
/// on: it takes no time, and does nothing that the kernel sees. A point where
/// an interrupt arrives in user mode that a KMiri config can name
/// (`[[irq.inject]]`, `tools/kmiri/kmiri-user-irq.toml`).
#[inline(never)]
fn user_program_runs() {}

/// For the interrupt gate: the frame of the user program if the interrupt
/// arrives in user mode, i.e. on the kernel stack of the task whose program is
/// in `user_mode`. The CPU is in kernel mode from then on.
pub(in crate::arch::x86_64) fn take_user_frame() -> Option<*mut TrapFrame> {
    use core::sync::atomic::Ordering;
    let user_mode = this_cpu_user_mode();
    let frame = user_mode.load(Ordering::Acquire);
    let stack = |addr: usize| addr & !(crate::process::KernelStack::SIZE - 1);
    if frame.is_null() || stack(frame as usize) != stack(insn::rsp()) {
        return None;
    }
    user_mode
        .compare_exchange(frame, core::ptr::null_mut(), Ordering::AcqRel, Ordering::Acquire)
        .ok()
}

/// `irq_handler<vector>` entered from user mode, then `ret_from_intr`: the
/// frame is the user program's (`push -1`, `save_all_regs!` with the user's
/// DS and ES, the kernel's loaded), `x86_64_do_irq` does the `swapgs`, and the
/// way back is the one to user mode.
///
/// # Safety
///
/// `frame` is the frame `take_user_frame` returned for this interrupt.
pub(in crate::arch::x86_64) unsafe fn irq_from_user(frame: *mut TrapFrame, vector: u8) {
    let f = &mut *frame;
    f.errcode = u64::MAX;
    f.cs = USER_CS.bits() as u64;
    f.ss = USER_DS.bits() as u64;
    f.rflags |= 1 << 9;
    f.es = insn::selector(Sreg::Es) as u64;
    f.ds = insn::selector(Sreg::Ds) as u64;
    insn::load_selector(Sreg::Ds, KERNEL_DS);
    insn::load_selector(Sreg::Es, KERNEL_DS);
    super::interrupt::entry::do_irq(f, vector as u32);
    ret_from_intr(frame);
    // `iretq` returns to user mode: an interrupt that arrives next enters
    // from user mode as well. The task may have moved to another CPU while
    // the kernel ran, and returns to user mode on the CPU it is on now.
    this_cpu_user_mode().store(frame, core::sync::atomic::Ordering::Release);
}

/// `ret_from_intr` (and `ret_from_exception`), then `Restore_all`: the
/// segment registers come back from the frame, and `iretq` returns.
unsafe fn ret_from_intr(frame: *mut TrapFrame) {
    cli();
    irqentry_exit(&mut *frame);
    cli();
    if (*frame).cs & 0x3 == 0x3 {
        insn::swapgs();
    }
    restore_data_segments(frame);
}

/// `RESTORE_DATA_SEGMENT ds` and `es`.
unsafe fn restore_data_segments(frame: *mut TrapFrame) {
    insn::load_selector(Sreg::Ds, (*frame).ds as u16);
    insn::load_selector(Sreg::Es, (*frame).es as u16);
}

/// The `syscall` instruction, then `syscall_64` up to its `sysretq` (or the
/// `iretq` it takes when the kernel changed the return context; both return
/// to the context in the frame).
unsafe fn syscall(frame: *mut TrapFrame, [nr, a0, a1, a2, a3, a4, a5]: [usize; 7]) {
    let f = &mut *frame;
    // `syscall`: RCX gets RIP, R11 gets RFLAGS, and IA32_FMASK clears IF.
    f.rcx = f.rip;
    f.r11 = f.rflags;
    cli();
    // `syscall_64`: the user registers go to the frame on the kernel stack.
    insn::swapgs();
    f.ss = USER_DS.bits() as u64;
    f.rflags = f.r11;
    f.cs = USER_CS.bits() as u64;
    f.rip = f.rcx;
    f.errcode = 0;
    f.func = syscall_handler as usize as u64;
    f.rax = nr as u64;
    f.es = insn::selector(Sreg::Es) as u64;
    f.ds = insn::selector(Sreg::Ds) as u64;
    f.rdi = a0 as u64;
    f.rsi = a1 as u64;
    f.rdx = a2 as u64;
    f.r10 = a3 as u64;
    f.r8 = a4 as u64;
    f.r9 = a5 as u64;
    irqentry_enter(f);
    sti();
    syscall_handler(f);
    cli();
    irqentry_exit(f);
    restore_data_segments(frame);
    insn::swapgs();
}

/// A page fault of a user access: the CPU sets CR2 and enters the interrupt
/// gate of `trap_page_fault` (IF cleared, the error code pushed), then
/// `Err_Code` from user mode, `do_page_fault`, and `ret_from_exception`.
unsafe fn page_fault(frame: *mut TrapFrame, [addr, write, present, ..]: [usize; 7]) {
    insn::cr2_write(addr as u64);
    cli();
    let f = &mut *frame;
    // P (bit 0), W/R (bit 1), U/S (bit 2).
    f.errcode = (present | (write << 1) | (1 << 2)) as u64;
    f.func = super::interrupt::trap::do_page_fault as usize as u64;
    f.es = insn::selector(Sreg::Es) as u64;
    f.ds = insn::selector(Sreg::Ds) as u64;
    insn::load_selector(Sreg::Ds, KERNEL_DS);
    insn::load_selector(Sreg::Es, KERNEL_DS);
    insn::swapgs();
    irqentry_enter(f);
    let error_code = f.errcode;
    f.errcode = u64::MAX;
    super::interrupt::trap::do_page_fault(f, error_code);
    ret_from_intr(frame);
}
