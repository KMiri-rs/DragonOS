//! KMiri boot: the port layer plays the boot loader.
//!
//! Natively `head.S` (multiboot2 or PVH) builds the boot page table, loads the
//! GDT/IDT in `kernel_main`, and hands the firmware tables to `early_boot_init`.
//! Under KMiri there is no boot loader: the machine model (`kmiri.toml`) owns
//! the memory map and the ACPI tables, and this module reads them through the
//! KMiri primitives and registers them with the same `BootCallbacks` interface
//! the native boot protocols use. Everything after `early_boot_init` is the
//! native `start_kernel`.
use alloc::string::{String, ToString};
use core::ffi::CStr;
use system_error::SystemError;

use crate::{
    arch::kmiri::{miri_create_new_thread, miri_switch_to},
    process::KernelStack,
    driver::video::fbdev::base::BootTimeScreenInfo,
    arch::MMArch,
    init::{
        boot::{register_boot_callbacks, BootCallbacks, BootloaderAcpiArg},
        boot_params,
        init::start_kernel,
    },
    mm::{memblock::mem_block_manager, MemoryManagementArch, PhysAddr},
};

extern "Rust" {
    /// The physical address of the machine's ACPI RSDP, or 0 if it has none.
    fn kern_miri_acpi_rsdp() -> usize;
    /// The physical address of the kernel command line, a string that a NUL
    /// byte ends, or 0 if there is none; its length goes to `len`.
    fn kern_miri_cmdline(len: *mut usize) -> usize;
    /// The number of entries in the machine's firmware memory map.
    fn kern_miri_memory_map_len() -> usize;
    /// Reads the `index`-th memory map entry (`kind`: 1 = usable RAM, 2 = reserved).
    fn kern_miri_memory_map_entry(
        index: usize,
        base: *mut usize,
        len: *mut usize,
        kind: *mut u32,
    ) -> bool;
}

/// One entry of the machine's firmware memory map.
fn memory_map() -> impl Iterator<Item = (usize, usize, u32)> {
    // SAFETY: the KMiri memory map primitives have no preconditions.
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
        // SAFETY: the KMiri primitive has no preconditions.
        match unsafe { kern_miri_acpi_rsdp() } {
            0 => Ok(BootloaderAcpiArg::NotProvided),
            rsdp => Ok(BootloaderAcpiArg::Rsdp(PhysAddr::new(rsdp))),
        }
    }

    /// As with PVH: the boot loader put the command line in memory.
    fn init_kernel_cmdline(&self) -> Result<(), SystemError> {
        let mut len = 0;
        // SAFETY: `len` is valid for writes.
        let paddr = unsafe { kern_miri_cmdline(&mut len) };
        if paddr == 0 {
            return Ok(());
        }
        let cmdline_c_str: &CStr = unsafe {
            CStr::from_ptr(
                MMArch::phys_2_virt(PhysAddr::new(paddr)).unwrap().data() as *const core::ffi::c_char,
            )
        };
        let cmdline = cmdline_c_str.to_str().unwrap();
        boot_params()
            .write_irqsave()
            .boot_cmdline_append(cmdline.as_bytes());
        log::info!("kmiri boot cmdline: {:?}", cmdline_c_str);
        Ok(())
    }

    /// As with PVH: the initramfs is the one built into the kernel image
    /// (`initram` feature), which needs no boot loader.
    fn init_initramfs(&self) -> Result<(), SystemError> {
        Ok(())
    }

    fn early_init_framebuffer_info(
        &self,
        _scinfo: &mut BootTimeScreenInfo,
    ) -> Result<(), SystemError> {
        Err(SystemError::ENODEV)
    }

    /// The same as the PVH protocol: usable RAM is added, the rest reserved.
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
            let memmapd =
                crate::mm::sysfs::MemmapDesc::new(index.to_string(), base, base + len, t);
            crate::mm::sysfs::memmap_desc_manager().insert(index, memmapd);
        }
        Ok(())
    }

    fn init_memmap_bp(&self) -> Result<(), SystemError> {
        for (base, len, kind) in memory_map() {
            let t = if kind == 1 { 1 } else { 2 };
            if !crate::init::boot_params()
                .write_irqsave()
                .arch
                .add_e820_entry(base as u64, len as u64, t)
            {
                log::warn!("kmiri: E820 map truncated");
                break;
            }
        }
        Ok(())
    }
}

/// The BSP entry under KMiri, in place of `head.S`: like `head.S` it moves to
/// the BSP idle stack (`movq head_stack_start, %rsp`) and enters the kernel there.
/// The KMiri thread of the BSP's boot task (`kmiri_entry`).
static BOOT_THREAD: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(usize::MAX);

/// The KMiri thread that `kmiri_entry` made for the BSP's boot task.
pub(crate) fn boot_thread() -> usize {
    BOOT_THREAD.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn kmiri_entry() -> ! {
    let top = super::native_bsp::bsp_stack_top();
    let size = KernelStack::ALIGN;
    // SAFETY: the BSP idle stack is used by nothing else; this thread never
    // returns, and nothing switches back to the current one.
    unsafe {
        let bsp = miri_create_new_thread(kmiri_kernel_main, 0, top, size);
        BOOT_THREAD.store(bsp, core::sync::atomic::Ordering::Relaxed);
        miri_switch_to(bsp);
    }
    unreachable!("the boot thread was resumed");
}

/// `kernel_main` under KMiri. The GDT and IDT registers are not modelled, so
/// there is no `lgdt`/`lidt`; the boot protocol is KMiri's. In place of `lidt`,
/// KMiri learns the interrupt gate (`kmiri_irq_gate`): the IDT that
/// `arch_setup_interrupt_gate` fills sends each vector from 32 up to its own
/// `irq_handler<vector>`, which all enter the kernel the same way.
fn kmiri_kernel_main(_: usize) {
    // SAFETY: registered once, before interrupts are first enabled.
    unsafe {
        crate::arch::x86_64::kmiri::kern_miri_register_irq_entry(
            crate::arch::x86_64::interrupt::entry::kmiri_irq_gate,
        )
    };
    register_boot_callbacks(&KmiriBootCallback);
    start_kernel();
}
