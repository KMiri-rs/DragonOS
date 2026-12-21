//! The entry and the boot protocol.
//!
//! There is no boot loader: KMiri's machine owns the memory map and the
//! command line, and this module reads them through the primitives and
//! registers them with the same `BootCallbacks` interface the native boot
//! protocols use. Everything after `kmiri_entry` is the native `start_kernel`.
use alloc::string::{String, ToString};
use core::ffi::CStr;
use system_error::SystemError;

use super::super::{
    interrupt,
    primitives::{
        kern_miri_cmdline, kern_miri_context_create, kern_miri_context_switch,
        kern_miri_memory_map_entry, kern_miri_memory_map_len, kern_miri_register_irq_entry,
    },
    process,
};
use crate::{
    arch::MMArch,
    driver::video::fbdev::base::BootTimeScreenInfo,
    init::{
        boot::{register_boot_callbacks, BootCallbacks, BootloaderAcpiArg},
        boot_params,
        init::start_kernel,
    },
    mm::{memblock::mem_block_manager, MemoryManagementArch, PhysAddr},
    process::KernelStack,
};

/// The machine's memory map. `kind`: 1 usable memory, 2 reserved.
fn memory_map() -> impl Iterator<Item = (usize, usize, u32)> {
    // SAFETY: the memory map primitives have no preconditions.
    let count = unsafe { kern_miri_memory_map_len() };
    (0..count).filter_map(|i| {
        let (mut base, mut len, mut kind) = (0usize, 0usize, 0u32);
        // SAFETY: the out pointers are valid for writes.
        let ok = unsafe { kern_miri_memory_map_entry(i, &mut base, &mut len, &mut kind) };
        (ok && len > 0).then_some((base, len, kind))
    })
}

struct KmiriBootCallback;

impl BootCallbacks for KmiriBootCallback {
    fn init_bootloader_name(&self) -> Result<Option<String>, SystemError> {
        Ok(Some("KMiri".to_string()))
    }

    fn init_acpi_args(&self) -> Result<BootloaderAcpiArg, SystemError> {
        Ok(BootloaderAcpiArg::NotProvided)
    }

    fn init_kernel_cmdline(&self) -> Result<(), SystemError> {
        let mut len = 0;
        // SAFETY: `len` is valid for writes.
        let paddr = unsafe { kern_miri_cmdline(&mut len) };
        if paddr == 0 {
            return Ok(());
        }
        // SAFETY: the machine put the command line there, a string that a NUL
        // byte ends, in memory the kernel does not allocate from.
        let cmdline_c_str: &CStr = unsafe {
            CStr::from_ptr(MMArch::phys_2_virt(PhysAddr::new(paddr)).unwrap().data()
                as *const core::ffi::c_char)
        };
        let cmdline = cmdline_c_str.to_str().unwrap();
        boot_params()
            .write_irqsave()
            .boot_cmdline_append(cmdline.as_bytes());
        log::info!("kmiri boot cmdline: {:?}", cmdline_c_str);
        Ok(())
    }

    /// The initramfs is the one built into the kernel image (`initram`
    /// feature), which needs no boot loader.
    fn init_initramfs(&self) -> Result<(), SystemError> {
        Ok(())
    }

    fn early_init_framebuffer_info(
        &self,
        _scinfo: &mut BootTimeScreenInfo,
    ) -> Result<(), SystemError> {
        Err(SystemError::ENODEV)
    }

    /// Usable memory is added, the rest reserved.
    fn early_init_memory_blocks(&self) -> Result<(), SystemError> {
        for (base, len, kind) in memory_map() {
            let start = PhysAddr::new(base);
            let r = if kind == 1 {
                mem_block_manager().add_block(start, len)
            } else {
                mem_block_manager().reserve_block(start, len)
            };
            if let Err(e) = r {
                log::warn!("kmiri: memory block {base:#x}+{len:#x} kind {kind}: {e:?}");
            }
        }
        Ok(())
    }

    fn init_memmap_sysfs(&self) -> Result<(), SystemError> {
        crate::mm::sysfs::early_memmap_init();
        for (index, (base, len, kind)) in memory_map().enumerate() {
            let t = if kind == 1 { 1 } else { 2 };
            let memmapd = crate::mm::sysfs::MemmapDesc::new(index.to_string(), base, base + len, t);
            crate::mm::sysfs::memmap_desc_manager().insert(index, memmapd);
        }
        Ok(())
    }

    fn init_memmap_bp(&self) -> Result<(), SystemError> {
        Ok(())
    }
}

/// The entry of the kernel: goes on in a context on the idle stack of the
/// boot CPU, where the kernel expects to run.
pub fn kmiri_entry() -> ! {
    let stack = process::boot_idle_stack();
    // SAFETY: the stack is used by nothing else; this context never returns,
    // and nothing switches back to the current one.
    unsafe {
        let boot = kern_miri_context_create(kernel_main, 0, stack.end, KernelStack::ALIGN);
        process::set_boot_context(boot);
        kern_miri_context_switch(boot);
    }
    unreachable!("the entry context was resumed");
}

fn kernel_main(_: usize) {
    // SAFETY: registered once, before interrupts are first enabled.
    unsafe { kern_miri_register_irq_entry(interrupt::entry::irq_entry) };
    register_boot_callbacks(&KmiriBootCallback);
    start_kernel();
}
