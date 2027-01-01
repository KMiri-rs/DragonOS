//! The architecture layer of DragonOS for the machine KMiri gives it.
//!
//! `arch/mod.rs` builds this directory when KMiri interprets the kernel
//! (`cfg(miri)`). Like every architecture it implements the traits and
//! functions the rest of the kernel calls, here on KMiri's primitives
//! ([`primitives`]): a machine with memory, page tables, contexts, a timer
//! for each CPU, inter-processor interrupts, numbered interrupt lines and
//! virtio-mmio devices.
//!
//! The kernel runs its own allocators, scheduler and page table code.
//! The allocators and the virtio HAL call the memory primitives directly
//! when ownership changes.

pub mod asm;
pub mod cpu;
pub mod elf;
pub mod filesystem;
pub mod init;
pub mod interrupt;
pub mod ipc;
pub mod kexec;
pub mod kprobe;
pub mod mm;
pub mod msi;
mod pci;
mod port;
mod primitives;
pub mod process;
pub mod rand;
pub mod reboot;
mod sched;
mod smp;
pub mod syscall;
pub mod time;
mod user;
pub mod x86_64_names;

pub use self::{
    elf::KmiriElfArch as CurrentElfArch, interrupt::KmiriInterruptArch as CurrentIrqArch,
    ipc::signal::KmiriSigStack as SigStackArch, ipc::signal::KmiriSignalArch as CurrentSignalArch,
    kexec as KexecArch, mm::KmiriMMArch as MMArch, pci::KmiriPciArch as PciArch,
    port::KmiriPortIOArch as CurrentPortIOArch, sched::KmiriSchedArch as CurrentSchedArch,
    smp::KmiriSMPArch as CurrentSMPArch, time::KmiriTimeArch as CurrentTimeArch,
    x86_64_names::driver,
};

pub(crate) use self::primitives::{
    console_write, cpu_stop, kern_miri_alloc_pages, kern_miri_dealloc_pages, kern_miri_dma_map,
    kern_miri_dma_unmap, kern_miri_object_born, kern_miri_object_died, kern_miri_pool_born,
    kern_miri_pool_died,
};

pub fn panic_pre_work() {}
pub fn panic_post_work() {}
