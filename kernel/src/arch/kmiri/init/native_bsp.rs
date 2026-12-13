//! The data of `head.S` that the rest of the arch layer reads, as
//! `arch/x86_64/init/native_bsp.rs`. KMiri does not assemble `head.S`, so the
//! tables are statics with the same contents: `head.S` links them at their
//! physical address and adds `PHYS_OFFSET`, while these are at their virtual
//! one. `kernel_main` is in `boot.rs`.

use core::ptr::addr_of;

use crate::mm::VirtAddr;

/// `GDT_Table`..`GDT_END` in `head.S`: 9 descriptors and 33 TSS slots.
const GDT_ENTRIES: usize = 9 + 33;
/// `IDT_Table` in `head.S`: 256 gates of 16 bytes.
const IDT_ENTRIES: usize = 512;

static mut GDT_TABLE: [u64; GDT_ENTRIES] = {
    let mut t = [0u64; GDT_ENTRIES];
    t[1] = 0x0020980000000000; // 内核64位代码段描述符 0x08
    t[2] = 0x0000920000000000; // 内核64位数据段描述符 0x10
    t[5] = 0x00cff3000000ffff; // 用户64位数据段描述符 0x28
    t[6] = 0x00affb000000ffff; // 用户64位代码段描述符 0x30
    t[7] = 0x00cf9a000000ffff; // 内核32位代码段描述符 0x38
    t[8] = 0x00cf92000000ffff; // 内核32位数据段描述符 0x40
    t
};

static mut IDT_TABLE: [u64; IDT_ENTRIES] = [0; IDT_ENTRIES];

#[inline]
pub(in crate::arch::x86_64) fn gdt_vaddr() -> VirtAddr {
    VirtAddr::new(addr_of!(GDT_TABLE) as usize)
}

#[inline]
pub(in crate::arch::x86_64) fn gdt_entries() -> usize {
    GDT_ENTRIES
}

#[inline]
pub(in crate::arch::x86_64) fn idt_vaddr() -> VirtAddr {
    VirtAddr::new(addr_of!(IDT_TABLE) as usize)
}

/// `head_stack_start`: `BSP_IDLE_STACK_SPACE + 32768`.
pub(super) fn bsp_stack_top() -> usize {
    crate::arch::x86_64::process::bsp_idle_stack_space().end
}
