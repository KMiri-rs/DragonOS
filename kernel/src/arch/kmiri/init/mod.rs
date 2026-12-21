//! The boot, in place of a boot loader and the native entry code.
use system_error::SystemError;

use crate::{arch::time, init::boot_params, mm::VirtAddr};

pub(crate) mod boot;
mod device_tree;

/// The boot parameters of this machine: the device tree the port made of the
/// machine's devices ([`device_tree`]).
#[derive(Debug)]
pub struct ArchBootParams {
    fdt_vaddr: VirtAddr,
}

impl ArchBootParams {
    pub const DEFAULT: Self = ArchBootParams {
        fdt_vaddr: VirtAddr::new(0),
    };

    /// The device tree, for the drivers of devices that it lists.
    pub fn arch_fdt(&self) -> VirtAddr {
        self.fdt_vaddr
    }

    pub fn set_alt_mem_k(&mut self, _alt_mem_k: u32) {}

    pub fn set_scratch(&mut self, _scratch: u32) {}

    pub fn init_setupheader(&mut self) {}

    pub fn convert_to_buf(&self) -> &[u8] {
        // SAFETY: the structure is one address, without padding.
        unsafe {
            core::slice::from_raw_parts(
                (self as *const Self) as *const u8,
                core::mem::size_of::<Self>(),
            )
        }
    }
}

/// 在内存管理初始化之前的架构相关的早期初始化
#[inline(never)]
pub fn early_setup_arch() -> Result<(), SystemError> {
    let fdt = device_tree::build();
    boot_params().write().arch.fdt_vaddr = VirtAddr::new(fdt as usize);
    Ok(())
}

/// 架构相关的初始化
#[inline(never)]
pub fn setup_arch() -> Result<(), SystemError> {
    Ok(())
}

/// 架构相关的初始化（在IDLE的最后一个阶段）
#[inline(never)]
pub fn setup_arch_post() -> Result<(), SystemError> {
    time::clocksource_init()
}
