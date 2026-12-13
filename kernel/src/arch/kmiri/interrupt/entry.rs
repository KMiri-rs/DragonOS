#![allow(function_casts_as_integer)]
//! The interrupt gates, as `arch/x86_64/interrupt/entry.rs`.
//!
//! Natively each vector from 32 up has a naked `irq_handler<vector>` that
//! pushes the interrupt frame (`push -1`, `save_all_regs!`) and enters
//! `x86_64_do_irq`, which returns through `ret_from_intr` (`asm/entry.S`).
//! Here that code is translated into Rust as one gate, [`irq_gate`], which
//! KMiri calls with the vector (it learns the gate where `kernel_main`
//! natively loads the IDT, `init/mod.rs`). The IDT entries are filled as
//! natively, pointing to the gate; KMiri does not read them.

use crate::arch::x86_64::{
    insn::{self, Sreg},
    process::table::{KERNEL_CS, KERNEL_DS},
};
use crate::mm::VirtAddr;

use super::super::init::native_bsp;
use super::TrapFrame;

extern "C" {
    /// `exception/entry.rs`, which `ret_from_intr` calls.
    fn irqentry_exit(frame: &mut TrapFrame);
}

/// The gate of interrupt vector `vector` (`irq_handler<vector>`), with the
/// `ret_from_intr` it returns through, translated into Rust. KMiri calls it
/// on the interrupted kernel stack with interrupts off, and restores the
/// interrupt flag when it returns, as `iretq` does.
pub(in crate::arch::x86_64) extern "Rust" fn irq_gate(vector: u8) {
    // An interrupt that arrives while the user program runs enters from user
    // mode, with the program's frame.
    if let Some(frame) = crate::arch::x86_64::user::take_user_frame() {
        // SAFETY: the frame of the user program this CPU was running.
        return unsafe { crate::arch::x86_64::user::irq_from_user(frame, vector) };
    }

    // The interrupt frame (`push -1`, `save_all_regs!`) of interrupted kernel
    // code: KMiri does not model the general registers, which read 0 here;
    // the interrupted code ran with interrupts on.
    let mut frame = TrapFrame::new();
    frame.errcode = u64::MAX;
    frame.ds = insn::selector(Sreg::Ds) as u64;
    frame.es = insn::selector(Sreg::Es) as u64;
    frame.cs = KERNEL_CS.bits() as u64;
    frame.ss = KERNEL_DS.bits() as u64;
    frame.rflags = insn::rflags() | insn::RFLAGS_IF;
    frame.rsp = insn::rsp() as u64;
    // SAFETY: `ds`/`es` with the kernel data selector, as `save_all_regs!`.
    unsafe {
        insn::load_selector(Sreg::Ds, KERNEL_DS.bits());
        insn::load_selector(Sreg::Es, KERNEL_DS.bits());
    }
    // SAFETY: as the gate, with interrupts off and a frame of the interrupted code.
    unsafe { super::handle::x86_64_do_irq(&mut frame, vector as u32) };
    // `ret_from_intr`: `irqentry_exit` with interrupts off; the interrupted
    // code is kernel code, so there is no `swapgs`; `Restore_all` reloads
    // `ds`/`es` from the frame.
    insn::cli();
    // SAFETY: interrupts are off, and the frame is that of this interrupt.
    unsafe { irqentry_exit(&mut frame) };
    insn::cli();
    // SAFETY: the selectors saved on entry.
    unsafe {
        insn::load_selector(Sreg::Ds, frame.ds as u16);
        insn::load_selector(Sreg::Es, frame.es as u16);
    }
}

/// `x86_64_do_irq`, for the entry from user mode (`user.rs`).
///
/// # Safety
///
/// As `x86_64_do_irq`.
pub(in crate::arch::x86_64) unsafe fn do_irq(frame: &mut TrapFrame, vector: u32) {
    super::handle::x86_64_do_irq(frame, vector)
}

/// As natively: the gates of vectors 32 to 255, except 128.
#[inline(never)]
pub unsafe fn arch_setup_interrupt_gate() {
    for vector in (32..=255).filter(|&v| v != 128) {
        set_intr_gate(vector, 0, VirtAddr::new(irq_gate as usize));
    }
}

/// 设置中断门(DPL=0)
#[allow(dead_code)]
pub unsafe fn set_intr_gate(irq: u32, ist: u8, vaddr: VirtAddr) {
    let idt_entry = get_idt_entry(irq);
    set_gate(idt_entry, 0x8E, ist, vaddr);
}

/// 设置陷阱门(DPL=0)
#[allow(dead_code)]
pub unsafe fn set_trap_gate(irq: u32, ist: u8, vaddr: VirtAddr) {
    let idt_entry = get_idt_entry(irq);
    set_gate(idt_entry, 0x8F, ist, vaddr);
}

/// 设置系统调用门(DPL=3)
#[allow(dead_code)]
pub unsafe fn set_system_trap_gate(irq: u32, ist: u8, vaddr: VirtAddr) {
    let idt_entry = get_idt_entry(irq);
    set_gate(idt_entry, 0xEF, ist, vaddr);
}

/// Set an interrupt gate (DPL=3)
#[allow(dead_code)]
pub unsafe fn set_system_intr_gate(irq: u32, ist: u8, vaddr: VirtAddr) {
    let idt_entry = get_idt_entry(irq);
    set_gate(idt_entry, 0xEE, ist, vaddr);
}

unsafe fn get_idt_entry(irq: u32) -> &'static mut [u64] {
    assert!(irq < 256);
    let mut idt_vaddr = native_bsp::idt_vaddr();

    idt_vaddr += irq as usize * 16;

    let idt_entry = core::slice::from_raw_parts_mut(idt_vaddr.data() as *mut u64, 2);

    idt_entry
}
unsafe fn set_gate(gate: &mut [u64], attr: u8, ist: u8, handler: VirtAddr) {
    assert_eq!(gate.len(), 2);
    let mut d0: u64 = 0;
    let mut d1: u64 = 0;

    // 设置P、DPL、GateType
    d0 |= (attr as u64) << 40;
    // 设置IST
    d0 |= ((ist & 0x7) as u64) << 32;
    // 设置段选择子为0x10 ????
    d0 |= 0x8 << 16;

    let mut handler = handler.data() as u64;
    // 设置偏移地址[0:15]

    d0 |= handler & 0xFFFF;
    // 设置偏移地址[16:31]
    handler >>= 16;
    d0 |= (0xffff & handler) << 48;

    // 设置偏移地址[32:63]
    handler >>= 16;
    d1 |= handler & 0xFFFFFFFF;

    gate[0] = d0;
    gate[1] = d1;
}
