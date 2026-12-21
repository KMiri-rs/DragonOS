//! The machine has no I/O ports: they read 0, and writes do nothing.
use crate::arch::io::PortIOArch;

pub struct KmiriPortIOArch;

impl PortIOArch for KmiriPortIOArch {
    unsafe fn in8(_port: u16) -> u8 {
        0
    }

    unsafe fn in16(_port: u16) -> u16 {
        0
    }

    unsafe fn in32(_port: u16) -> u32 {
        0
    }

    unsafe fn out8(_port: u16, _data: u8) {}

    unsafe fn out16(_port: u16, _data: u16) {}

    unsafe fn out32(_port: u16, _data: u32) {}
}
