//! The architecture layer of DragonOS for the machine KMiri gives it.
//!
//! `arch/mod.rs` builds this directory when KMiri interprets the kernel
//! (`cfg(miri)`). Like every architecture it implements the traits and
//! functions the rest of the kernel calls, here on KMiri's primitives
//! ([`primitives`]): a machine with memory, page tables, contexts, a timer
//! for each CPU, inter-processor interrupts, numbered interrupt lines and
//! virtio-mmio devices.
//!
//! What the kernel's own code does is not here: its allocators, scheduler and
//! page table code run as they are.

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
pub(crate) mod primitives;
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

/// The bookkeeping calls of the kernel's allocators and of its virtio driver,
/// and the console.
pub(crate) use self::primitives::{
    console_write, dma_map, dma_unmap, object_born, object_died, pages_born, pages_died, vmap_born,
    vmap_died,
};

pub fn panic_pre_work() {}
pub fn panic_post_work() {}
