#[cfg(target_arch = "riscv64")]
pub mod timer_riscv;

pub mod acpi_pm;
#[cfg(all(target_arch = "x86_64", not(miri)))]
pub mod kvm_clock;
#[cfg(all(target_arch = "x86_64", not(miri)))]
pub mod tsc;
