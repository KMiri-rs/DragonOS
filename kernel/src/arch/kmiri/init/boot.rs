//! The entry and the boot protocol.
//!
//! There is no boot loader: KMiri's machine owns the memory map and the
//! command line, and this module reads them from the boot information and
//! registers them with the same `BootCallbacks` interface the native boot
//! protocols use. Everything after `kmiri_entry` is the native `start_kernel`.
use alloc::string::{String, ToString};
use core::sync::atomic::{AtomicPtr, Ordering};
use system_error::SystemError;

use super::super::{
    interrupt, mm,
    primitives::{
        kern_miri_context_create, kern_miri_context_switch, kern_miri_register_irq_entry,
    },
    process,
};
use crate::{
    driver::video::fbdev::base::BootTimeScreenInfo,
    init::{
        boot::{register_boot_callbacks, BootCallbacks, BootloaderAcpiArg},
        boot_params,
        init::start_kernel,
    },
    mm::{memblock::mem_block_manager, PhysAddr},
    process::KernelStack,
};

/// What KMiri tells the kernel when it starts it (KMiri's `src/mirch/boot_info.rs`).
/// It is valid and unchanged for good.
#[repr(C)]
pub(crate) struct BootInfo {
    version: usize,
    size: usize,
    pub(crate) cpus: usize,
    /// Bit 0: the devices see memory through address translation.
    pub(crate) flags: usize,
    memory: *const [usize; 3],
    memory_len: usize,
    devices: *const [usize; 3],
    devices_len: usize,
    cmdline: *const u8,
    cmdline_len: usize,
    pub(crate) initrd: usize,
    pub(crate) initrd_len: usize,
    console: *mut u8,
    root_page_table: usize,
}

static BOOT_INFO: AtomicPtr<BootInfo> = AtomicPtr::new(core::ptr::null_mut());

impl BootInfo {
    /// Keeps what follows the null pointer at the end of the arguments of `miri_start`.
    ///
    /// # Safety
    ///
    /// They are the arguments of `miri_start`.
    unsafe fn init(argc: isize, argv: *const *const u8) {
        // SAFETY: KMiri puts the pointer there.
        let info = unsafe { (*argv.offset(argc + 1)).cast::<BootInfo>() };
        // SAFETY: As above.
        assert_eq!(
            unsafe { (*info).version },
            1,
            "boot information of another KMiri"
        );
        BOOT_INFO.store(info.cast_mut(), Ordering::Release);
    }

    pub(crate) fn get() -> &'static Self {
        // SAFETY: It is null or what `init` stored.
        unsafe { BOOT_INFO.load(Ordering::Acquire).as_ref() }.unwrap()
    }

    /// The memory map: physical address, length and kind (1 usable, 2 reserved).
    pub(crate) fn memory(&self) -> &'static [[usize; 3]] {
        // SAFETY: The table says so.
        unsafe { core::slice::from_raw_parts(self.memory, self.memory_len) }
    }

    /// The devices: physical address and length of the registers, interrupt line.
    pub(crate) fn devices(&self) -> &'static [[usize; 3]] {
        // SAFETY: The table says so.
        unsafe { core::slice::from_raw_parts(self.devices, self.devices_len) }
    }

    /// Shows `bytes` on the console, a UART that is always ready. Nothing before the entry
    /// has kept the boot information.
    pub(crate) fn print(bytes: &[u8]) {
        // SAFETY: It is null or what `init` stored.
        let Some(info) = (unsafe { BOOT_INFO.load(Ordering::Acquire).as_ref() }) else {
            return;
        };
        for &byte in bytes {
            // SAFETY: It is the transmit register.
            unsafe { info.console.write_volatile(byte) };
        }
    }

    /// The command line, empty without one.
    pub(crate) fn cmdline(&self) -> &'static [u8] {
        if self.cmdline.is_null() {
            return &[];
        }
        // SAFETY: The table says so.
        unsafe { core::slice::from_raw_parts(self.cmdline, self.cmdline_len) }
    }
}

/// The machine's memory map. `kind`: 1 usable memory, 2 reserved.
fn memory_map() -> impl Iterator<Item = (usize, usize, u32)> {
    BootInfo::get()
        .memory()
        .iter()
        .map(|&[base, len, kind]| (base, len, kind as u32))
        .filter(|&(_, len, _)| len > 0)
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
        let cmdline = BootInfo::get().cmdline();
        if cmdline.is_empty() {
            return Ok(());
        }
        boot_params().write_irqsave().boot_cmdline_append(cmdline);
        log::info!(
            "kmiri boot cmdline: {:?}",
            core::str::from_utf8(cmdline).unwrap()
        );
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
pub fn kmiri_entry(argc: isize, argv: *const *const u8) -> ! {
    // SAFETY: `miri_start` passes its arguments on.
    unsafe { BootInfo::init(argc, argv) };
    mm::init_root(0, BootInfo::get().root_page_table);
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
