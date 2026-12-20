//! The instructions of the x86-64 CPU, as the KMiri primitives that model them.
//!
//! The native arch layer (`arch/x86_64`) issues these instructions with
//! `asm!` or through the `x86` and `x86_64` crates, whose wrappers are `asm!`.
//! KMiri interprets the kernel instead of running it on a CPU, so this layer
//! calls the functions here where the native one issues the instruction. Each
//! function names the instruction it stands for and does what the instruction
//! does to the state KMiri models:
//!
//! - RFLAGS: only IF is modelled (`kern_miri_irq_*`); bit 1 reads as 1.
//! - CR3 is the root of KMiri's page table, which has a TLB
//!   (`kern_miri_*_root_page_table`, `kern_miri_tlb_flush_*`).
//! - The model-specific, control, extended control, descriptor table,
//!   selector and debug registers are a file of values on each CPU
//!   (`kern_miri_cpu_reg_*`): a write stores a value and a read returns it.
//!   KMiri does not model segmentation, descriptor tables or the debug
//!   hardware, so they have no further effect.
//! - I/O ports reach KMiri's devices (`kern_miri_port_*`).
//! - The x87/SSE registers are the 512-byte FXSAVE image of each CPU.

extern "Rust" {
    fn kern_miri_port_read(port: u16, size: usize) -> u32;
    fn kern_miri_port_write(port: u16, size: usize, value: u32);
    fn kern_miri_cpu_reg_read(kind: u32, index: u32) -> u64;
    fn kern_miri_cpu_reg_write(kind: u32, index: u32, value: u64);
    fn kern_miri_get_root_page_table() -> usize;
    fn kern_miri_set_root_page_table(root_paddr: usize);
    fn kern_miri_tlb_flush_addr(vaddr: usize);
    fn kern_miri_tlb_flush_all(global: bool);
    fn kern_miri_irq_is_enabled() -> bool;
    fn kern_miri_irq_disable();
    fn kern_miri_irq_enable();
    fn kern_miri_wait_for_interrupt(enable_irq: bool);
    fn kern_miri_current_cpu() -> usize;
}

/// The register kinds of `kern_miri_cpu_reg_read`/`kern_miri_cpu_reg_write`.
const MSR: u32 = 0;
const CR: u32 = 1;
const XCR: u32 = 2;
const SEL: u32 = 4;
const DR: u32 = 5;

/// The selector registers, as `kern_miri_cpu_reg_read` numbers them.
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Sreg {
    Es = 0,
    Cs = 1,
    Ss = 2,
    Ds = 3,
    Fs = 4,
    Gs = 5,
    Tr = 6,
}

const IA32_FS_BASE: u32 = 0xc000_0100;
const IA32_GS_BASE: u32 = 0xc000_0101;
const IA32_KERNEL_GSBASE: u32 = 0xc000_0102;

/// RFLAGS.IF.
pub const RFLAGS_IF: u64 = 1 << 9;

fn reg(kind: u32, index: u32) -> u64 {
    // SAFETY: the register file is no memory of the kernel.
    unsafe { kern_miri_cpu_reg_read(kind, index) }
}

fn set_reg(kind: u32, index: u32, value: u64) {
    // SAFETY: the register file is no memory of the kernel.
    unsafe { kern_miri_cpu_reg_write(kind, index, value) }
}

/// `rdmsr`.
///
/// # Safety
/// As the instruction.
pub unsafe fn rdmsr(msr: u32) -> u64 {
    reg(MSR, msr)
}

/// `wrmsr`.
///
/// # Safety
/// As the instruction.
pub unsafe fn wrmsr(msr: u32, value: u64) {
    set_reg(MSR, msr, value)
}

/// `mov %cr0`.
pub fn cr0() -> u64 {
    reg(CR, 0)
}

/// `mov to %cr0`.
///
/// # Safety
/// As the instruction.
pub unsafe fn cr0_write(value: u64) {
    set_reg(CR, 0, value)
}

/// `mov %cr2`: the address of the last page fault.
pub fn cr2() -> u64 {
    reg(CR, 2)
}

/// `mov to %cr2`; the CPU writes CR2 when it takes a page fault.
///
/// # Safety
/// As the instruction.
pub unsafe fn cr2_write(value: u64) {
    set_reg(CR, 2, value)
}

/// `mov %cr3`: the root of the page table; the flag bits read as 0.
pub fn cr3() -> u64 {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_get_root_page_table() as u64 }
}

/// `mov to %cr3`: the PCID and flag bits are ignored. As on the CPU (without
/// PCIDs), the TLB entries that are not global go.
///
/// # Safety
/// As the instruction: `value` is the root of a page table that maps the
/// code and data in use.
pub unsafe fn cr3_write(value: u64) {
    kern_miri_set_root_page_table((value & 0x000f_ffff_ffff_f000) as usize);
    kern_miri_tlb_flush_all(false);
}

/// `mov %cr4`.
pub fn cr4() -> u64 {
    reg(CR, 4)
}

/// `mov to %cr4`: a change of PSE, PAE, PGE or SMEP, or PCIDE going off,
/// flushes the whole TLB, global entries too (Intel SDM, volume 3, 4.10.4.1).
///
/// # Safety
/// As the instruction.
pub unsafe fn cr4_write(value: u64) {
    const FLUSHING: u64 = 1 << 4 | 1 << 5 | 1 << 7 | 1 << 20;
    const PCIDE: u64 = 1 << 17;
    let old = cr4();
    set_reg(CR, 4, value);
    if (old ^ value) & FLUSHING != 0 || old & !value & PCIDE != 0 {
        kern_miri_tlb_flush_all(true)
    }
}

/// `xgetbv`.
pub fn xgetbv(index: u32) -> u64 {
    reg(XCR, index)
}

/// `invlpg`: the TLB entry of the page of `vaddr` goes, global or not.
///
/// # Safety
/// As the instruction.
pub unsafe fn invlpg(vaddr: usize) {
    kern_miri_tlb_flush_addr(vaddr)
}

/// `pushfq; pop`.
pub fn rflags() -> u64 {
    // SAFETY: the primitive has no preconditions.
    0x2 | if unsafe { kern_miri_irq_is_enabled() } { RFLAGS_IF } else { 0 }
}

/// `push; popfq`: only IF takes effect.
///
/// # Safety
/// As the instruction.
pub unsafe fn set_rflags(value: u64) {
    if value & RFLAGS_IF != 0 {
        sti()
    } else {
        cli()
    }
}

/// `cli`.
pub fn cli() {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_irq_disable() }
}

/// `sti`.
pub fn sti() {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_irq_enable() }
}

/// `sti; hlt`: interrupts are on, and the CPU halts until one is pending.
pub fn enable_and_hlt() {
    // SAFETY: the primitive touches no memory of the kernel.
    unsafe { kern_miri_wait_for_interrupt(true) }
}

/// `hlt` with interrupts as they are. The CPU wakes when an interrupt becomes
/// pending, even with interrupts off, where an x86 CPU stays halted; in the
/// `loop { hlt }` of a parked CPU that is the same.
pub fn hlt() {
    // SAFETY: the primitive touches no memory of the kernel.
    unsafe { kern_miri_wait_for_interrupt(false) }
}

/// `mov %rsp`: an address in the current frame. KMiri places a thread's
/// locals inside the stack range it was created with, so this lies in the
/// current kernel stack just as RSP does.
#[inline(never)]
pub fn rsp() -> usize {
    let marker = 0u8;
    core::hint::black_box(core::ptr::addr_of!(marker)) as usize
}

/// `mov %sreg` (`str` for the task register).
pub fn selector(sreg: Sreg) -> u16 {
    reg(SEL, sreg as u32) as u16
}

/// `mov to %sreg` (`ltr` for the task register). KMiri models no descriptor
/// tables, so the load does not fault.
///
/// # Safety
/// As the instruction.
pub unsafe fn load_selector(sreg: Sreg, selector: u16) {
    set_reg(SEL, sreg as u32, u64::from(selector))
}

/// `swapgs`: exchanges the GS base with `IA32_KERNEL_GS_BASE`.
///
/// # Safety
/// As the instruction.
pub unsafe fn swapgs() {
    let gs = reg(MSR, IA32_GS_BASE);
    set_reg(MSR, IA32_GS_BASE, reg(MSR, IA32_KERNEL_GSBASE));
    set_reg(MSR, IA32_KERNEL_GSBASE, gs);
}

/// `rdfsbase`.
pub fn rdfsbase() -> u64 {
    reg(MSR, IA32_FS_BASE)
}

/// `rdgsbase`.
pub fn rdgsbase() -> u64 {
    reg(MSR, IA32_GS_BASE)
}

/// `wrfsbase`.
///
/// # Safety
/// As the instruction.
pub unsafe fn wrfsbase(value: u64) {
    set_reg(MSR, IA32_FS_BASE, value)
}

/// `wrgsbase`.
///
/// # Safety
/// As the instruction.
pub unsafe fn wrgsbase(value: u64) {
    set_reg(MSR, IA32_GS_BASE, value)
}

/// `mov %drN`.
pub fn dr(n: u32) -> u64 {
    reg(DR, n)
}

/// `mov to %drN`.
///
/// # Safety
/// As the instruction.
pub unsafe fn dr_write(n: u32, value: u64) {
    set_reg(DR, n, value)
}

/// `in` of `size` bytes (1, 2 or 4).
///
/// # Safety
/// As the instruction.
pub unsafe fn port_in(port: u16, size: usize) -> u32 {
    kern_miri_port_read(port, size)
}

/// `out` of `size` bytes (1, 2 or 4).
///
/// # Safety
/// As the instruction.
pub unsafe fn port_out(port: u16, size: usize, value: u32) {
    kern_miri_port_write(port, size, value)
}

/// The x87/SSE registers of each CPU, as the 512-byte FXSAVE image: the
/// kernel is built without floating point, and the user program is a script
/// (`kern_miri_user_step`), so only `fxsave`/`fxrstor` reach them, and what
/// they model is the memory those instructions read and write. They start in
/// the state `fninit` + `ldmxcsr 0x1f80` leaves (FCW 0x37f, MXCSR 0x1f80).
mod fpu_regs {
    use core::cell::UnsafeCell;

    use crate::mm::percpu::PerCpu;

    pub(super) struct FpuRegs(UnsafeCell<[[u8; 512]; PerCpu::MAX_CPU_NUM as usize]>);
    // SAFETY: each CPU touches only its own image, with interrupts as the
    // instructions themselves are: not interruptible.
    unsafe impl Sync for FpuRegs {}

    const fn reset() -> [u8; 512] {
        let mut r = [0u8; 512];
        r[0] = 0x7f;
        r[1] = 0x03;
        r[24] = 0x80;
        r[25] = 0x1f;
        r
    }
    pub(super) static FPU_REGS: FpuRegs =
        FpuRegs(UnsafeCell::new([reset(); PerCpu::MAX_CPU_NUM as usize]));

    pub(super) fn this_cpu() -> *mut [u8; 512] {
        // SAFETY: the primitive has no preconditions.
        let cpu = unsafe { super::kern_miri_current_cpu() };
        // SAFETY: in bounds: KMiri has at most `MAX_CPU_NUM` CPUs.
        unsafe { (FPU_REGS.0.get() as *mut [u8; 512]).add(cpu) }
    }
}

/// `fxsave64 [area]`: writes the 512-byte image to `area`.
///
/// # Safety
/// `area` is valid for 512 bytes of writes.
pub unsafe fn fxsave(area: *mut u8) {
    core::ptr::copy_nonoverlapping(fpu_regs::this_cpu() as *const u8, area, 512);
}

/// `fxrstor64 [area]`: loads the 512-byte image from `area`.
///
/// # Safety
/// `area` is valid for 512 bytes of reads.
pub unsafe fn fxrstor(area: *const u8) {
    core::ptr::copy_nonoverlapping(area, fpu_regs::this_cpu() as *mut u8, 512);
}

/// `fnstcw`/`fnstsw`: the x87 control and status words.
pub fn x87_control_status() -> (u16, u16) {
    // SAFETY: the image of this CPU is only used by it.
    let r = unsafe { &*fpu_regs::this_cpu() };
    (u16::from_le_bytes([r[0], r[1]]), u16::from_le_bytes([r[2], r[3]]))
}

/// `stmxcsr`.
pub fn mxcsr() -> u32 {
    // SAFETY: the image of this CPU is only used by it.
    let r = unsafe { &*fpu_regs::this_cpu() };
    u32::from_le_bytes([r[24], r[25], r[26], r[27]])
}
