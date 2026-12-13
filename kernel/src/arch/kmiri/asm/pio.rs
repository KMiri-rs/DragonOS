//! Port I/O, as `arch/x86_64/asm/pio.rs`: `in`/`out` reach KMiri's devices.
use crate::arch::io::PortIOArch;
use crate::arch::x86_64::insn::{port_in, port_out};

pub struct X86_64PortIOArch;

impl PortIOArch for X86_64PortIOArch {
    #[inline(always)]
    unsafe fn in8(port: u16) -> u8 {
        port_in(port, 1) as u8
    }

    #[inline(always)]
    unsafe fn in16(port: u16) -> u16 {
        port_in(port, 2) as u16
    }

    #[inline(always)]
    unsafe fn in32(port: u16) -> u32 {
        port_in(port, 4)
    }

    #[inline(always)]
    unsafe fn out8(port: u16, data: u8) {
        port_out(port, 1, data.into())
    }

    #[inline(always)]
    unsafe fn out16(port: u16, data: u16) {
        port_out(port, 2, data.into())
    }

    #[inline(always)]
    unsafe fn out32(port: u16, data: u32) {
        port_out(port, 4, data)
    }
}
