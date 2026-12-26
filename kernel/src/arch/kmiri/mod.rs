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
//! page table code run as they are. The allocators and the virtio driver call
//! hooks ([`memory_hooks`]), by which KMiri checks the accesses to memory.

pub mod asm;
pub mod cpu;
pub mod elf;
pub mod filesystem;
pub mod init;
pub mod interrupt;
pub mod ipc;
pub mod kexec;
pub mod kprobe;
pub(crate) mod memory_hooks;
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

/// The console and the stop of a CPU, for the kernel code that has a branch for
/// each architecture.
pub(crate) use self::primitives::{console_write, cpu_stop};

pub fn panic_pre_work() {}
pub fn panic_post_work() {}
