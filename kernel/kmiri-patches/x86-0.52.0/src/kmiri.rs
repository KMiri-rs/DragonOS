//! KMiri: the instructions this crate wraps, as the primitives with which KMiri
//! models them (KMiri-rs). Under `cfg(miri)` every wrapper of an instruction
//! KMiri models calls the primitive instead of running `asm!`; the others
//! still reach `asm!`, which KMiri reports as unsupported.

extern "Rust" {
    fn kern_miri_port_read(port: u16, size: usize) -> u32;
    fn kern_miri_port_write(port: u16, size: usize, value: u32);
    fn kern_miri_cpu_reg_read(kind: u32, index: u32) -> u64;
    fn kern_miri_cpu_reg_write(kind: u32, index: u32, value: u64);
    fn kern_miri_get_root_page_table() -> usize;
    fn kern_miri_set_root_page_table(root_paddr: usize);
    fn kern_miri_irq_is_enabled() -> bool;
    fn kern_miri_irq_disable();
    fn kern_miri_irq_enable();
    fn kern_miri_halt();
}

/// The register kinds of `kern_miri_cpu_reg_read`.
pub const MSR: u32 = 0;
pub const CR: u32 = 1;
pub const XCR: u32 = 2;
pub const DTR: u32 = 3;
pub const SEL: u32 = 4;
pub const DR: u32 = 5;

pub const IA32_FS_BASE: u32 = 0xc000_0100;
pub const IA32_GS_BASE: u32 = 0xc000_0101;
pub const IA32_KERNEL_GSBASE: u32 = 0xc000_0102;

/// RFLAGS.IF.
pub const RFLAGS_IF: u64 = 1 << 9;

pub unsafe fn port_in(port: u16, size: usize) -> u32 {
    kern_miri_port_read(port, size)
}
pub unsafe fn port_out(port: u16, size: usize, value: u32) {
    kern_miri_port_write(port, size, value)
}
pub fn reg(kind: u32, index: u32) -> u64 {
    unsafe { kern_miri_cpu_reg_read(kind, index) }
}
pub fn set_reg(kind: u32, index: u32, value: u64) {
    unsafe { kern_miri_cpu_reg_write(kind, index, value) }
}
/// `mov %cr3`: the root of the page table; the flag bits read as 0.
pub fn cr3() -> u64 {
    unsafe { kern_miri_get_root_page_table() as u64 }
}
/// `mov to %cr3`: the PCID and flag bits are ignored.
pub fn set_cr3(value: u64) {
    unsafe { kern_miri_set_root_page_table((value & 0x000f_ffff_ffff_f000) as usize) }
}
/// `pushfq`: of RFLAGS only IF is modelled; bit 1 always reads as 1.
pub fn rflags() -> u64 {
    0x2 | if unsafe { kern_miri_irq_is_enabled() } { RFLAGS_IF } else { 0 }
}
/// `popfq`: only IF takes effect.
pub fn set_rflags(value: u64) {
    if value & RFLAGS_IF != 0 { sti() } else { cli() }
}
pub fn cli() {
    unsafe { kern_miri_irq_disable() }
}
pub fn sti() {
    unsafe { kern_miri_irq_enable() }
}
pub fn hlt() {
    unsafe { kern_miri_halt() }
}
/// `mov %rsp`: an address in the current frame, which KMiri places on the
/// current thread's stack.
#[inline(never)]
pub fn rsp() -> u64 {
    let marker = 0u8;
    core::hint::black_box(core::ptr::addr_of!(marker)) as u64
}
