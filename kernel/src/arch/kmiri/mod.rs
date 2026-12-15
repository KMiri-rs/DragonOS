//! The x86_64 architecture layer of DragonOS under KMiri.
//!
//! `arch/mod.rs` builds this directory in place of `arch/x86_64` when the
//! kernel is interpreted by KMiri (`cfg(miri)`), as the module `x86_64`, so
//! the rest of the kernel sees the same interface. Its modules are those of
//! `arch/x86_64`:
//!
//! - A native file that issues no instruction on the paths KMiri takes is
//!   used as it is, through `#[path]`.
//! - A native file that issues instructions is copied here, and its
//!   instructions call [`insn`], which models each one with KMiri's
//!   primitives. A `mod.rs` with code is copied as well when one of its
//!   submodules is: `#[path]` brings a module's submodules along.
//! - The boot code (`head.S`, multiboot2, PVH) is replaced by `init/boot.rs`:
//!   KMiri's machine model gives the memory map, the command line and the
//!   ACPI tables. The assembly entry and exit paths (`entry.S`, the interrupt
//!   gates, the context switch, the AP start-up) are translated into Rust.
//!
//! `arch/x86_64` itself has no `cfg(miri)`.

#[macro_use]
pub mod asm;
#[path = "../x86_64/acpi.rs"]
mod acpi;
pub mod cpu;
#[path = "../x86_64/driver/mod.rs"]
pub mod driver;
#[path = "../x86_64/elf.rs"]
pub mod elf;
#[path = "../x86_64/filesystem/mod.rs"]
pub mod filesystem;
pub mod fpu;
pub mod init;
pub mod insn;
pub mod interrupt;
#[path = "../x86_64/ipc/mod.rs"]
pub mod ipc;
#[cfg(not(feature = "pvm"))]
#[path = "../x86_64/kexec.rs"]
pub mod kexec;
pub mod kmiri;
#[path = "../x86_64/kprobe.rs"]
pub mod kprobe;
pub mod kvm_para;
#[path = "../x86_64/libs/mod.rs"]
pub mod libs;
pub mod mm;
#[path = "../x86_64/msi.rs"]
pub mod msi;
#[path = "../x86_64/paging.rs"]
pub(crate) mod paging;
#[path = "../x86_64/pci/mod.rs"]
pub mod pci;
pub mod process;
#[path = "../x86_64/pvclock.rs"]
pub mod pvclock;
#[path = "../x86_64/rand.rs"]
pub mod rand;
#[path = "../x86_64/reboot.rs"]
pub mod reboot;
#[path = "../x86_64/sched.rs"]
pub mod sched;
pub mod smp;
pub mod syscall;
pub mod text_patch;
#[path = "../x86_64/time.rs"]
pub mod time;
pub(crate) mod uaccess;
mod user;
#[path = "../x86_64/vm/mod.rs"]
pub mod vm;

pub use self::pci::pci::X86_64PciArch as PciArch;

/// 导出内存管理的Arch结构体
pub use self::mm::X86_64MMArch as MMArch;

pub use interrupt::X86_64InterruptArch as CurrentIrqArch;

pub use crate::arch::asm::pio::X86_64PortIOArch as CurrentPortIOArch;

#[allow(unused_imports)]
pub use crate::arch::ipc::signal::X86_64SignalArch as CurrentSignalArch;
pub use crate::arch::time::X86_64TimeArch as CurrentTimeArch;

pub use crate::arch::ipc::signal::X86SigStack as SigStackArch;

pub use crate::arch::elf::X86_64ElfArch as CurrentElfArch;

pub use crate::arch::smp::X86_64SMPArch as CurrentSMPArch;

pub use crate::arch::sched::X86_64SchedArch as CurrentSchedArch;

pub use crate::arch::vm::KvmArchManager as CurrentKvmManager;

pub use crate::arch::vm::kvm_host::X86KvmArch as KvmArch;

pub use crate::arch::vm::x86_kvm_ops as kvm_arch_ops;

pub use crate::arch::vm::kvm_host::vcpu::X86VcpuArch as VirtCpuArch;
pub use crate::arch::vm::kvm_host::KvmVcpuStat as VirtCpuStat;

#[cfg(not(feature = "pvm"))]
pub use crate::arch::kexec as KexecArch;

pub fn panic_pre_work() {}
pub fn panic_post_work() {}
