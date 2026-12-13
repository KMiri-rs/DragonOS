//! The AP start-up, as `arch/x86_64/smp/native.rs`. Natively the BSP copies
//! the real-mode code of `apu_boot.S` below 1 MiB and sends the AP there
//! with a start-up IPI; that code and `head.S` (`enter_head_from_ap_boot`)
//! load `__APU_START_CR3` and enter `smp_ap_start` in long mode. KMiri starts
//! the AP in long mode at [`ap_head`], which does the part the kernel
//! depends on (`boot.rs`, `start_ap`); the stack switch to the idle task is
//! translated into Rust (`boot.rs`, `ap_switch_stack`).

use core::{
    hint::spin_loop,
    sync::atomic::{compiler_fence, fence, Ordering},
};

use log::debug;
use system_error::SystemError;

use crate::{
    arch::{
        mm::{LowAddressRemapping, X86_64MMArch},
        process::table::TSSManager,
        CurrentIrqArch, MMArch,
    },
    exception::InterruptArch,
    mm::{MemoryManagementArch, PhysAddr, VirtAddr, IDLE_PROCESS_ADDRESS_SPACE},
    process::ProcessManager,
    smp::{
        core::smp_get_processor_id,
        cpu::{smp_cpu_manager, ProcessorId},
        init::smp_ap_start_stage2,
    },
};

use super::X86_64SMPArch;
use crate::arch::x86_64::insn;

/// AP处理器启动时，会将CR3设置为这个值 (`head.S`'s `__APU_START_CR3`, at its
/// virtual address).
pub static mut __APU_START_CR3: u64 = 0;

/// Where KMiri starts an AP: what `apu_boot.S` and `head.S` do that the kernel
/// depends on, the page table root from `__APU_START_CR3`, and then
/// `smp_ap_start`.
fn ap_head(_: usize) {
    // SAFETY: the BSP stored the root of the idle address space there before
    // it started this AP (`prepare_native_ap_root`).
    unsafe {
        insn::cr3_write(__APU_START_CR3);
        smp_ap_start();
    }
}

/// AP处理器启动时执行
#[no_mangle]
unsafe extern "C" fn smp_ap_start() -> ! {
    CurrentIrqArch::interrupt_disable();

    let vaddr = if let Some(t) = smp_cpu_manager()
        .cpuhp_state(smp_get_processor_id())
        .thread()
    {
        t.kernel_stack_force_ref().stack_max_address().data() - 16
    } else {
        // 没有设置ap核心的栈，那么就进入死循环。
        loop {
            spin_loop();
        }
    };
    compiler_fence(core::sync::atomic::Ordering::SeqCst);
    // `smp_init_switch_stack`: `smp_ap_start_stage1` on the idle task's stack.
    super::super::init::boot::ap_switch_stack(
        vaddr,
        crate::process::KernelStack::SIZE - 16,
        |_| unsafe { smp_ap_start_stage1() },
    );
}

unsafe extern "C" fn smp_ap_start_stage1() -> ! {
    let id = smp_get_processor_id();
    debug!("smp_ap_start_stage1: id: {}\n", id.data());
    X86_64MMArch::init_current_cpu_nxe();
    // CR0.WP is per-CPU; establish write protection before this AP runs tasks.
    X86_64MMArch::enable_kernel_wp();

    let current_idle = ProcessManager::idle_pcb()[smp_get_processor_id().data() as usize].clone();

    let tss = TSSManager::current_tss();

    tss.set_rsp(
        x86::Ring::Ring0,
        current_idle.kernel_stack().stack_max_address().data() as u64,
    );
    if let Some(ist_top) = crate::arch::x86_64::interrupt::ist::double_fault_stack_top(id.data()) {
        tss.set_ist(0, ist_top);
    }
    TSSManager::load_tr();

    CurrentIrqArch::arch_ap_early_irq_init().expect("arch_ap_early_irq_init failed");

    smp_ap_start_stage2();
}

impl X86_64SMPArch {
    pub(super) fn finish_native_ap_startup() -> Result<(), SystemError> {
        // AP核心启动完毕，取消低地址映射
        let mm = IDLE_PROCESS_ADDRESS_SPACE();
        let mut gather = crate::mm::mmu_gather::MmuGather::gather_all_online();
        {
            let mut inner = mm.write();
            let _pt_edit = mm.page_table_edit();
            unsafe {
                LowAddressRemapping::unmap_at_low_address(
                    &mut inner.user_mapper.utable,
                    &mut gather,
                );
            }
        }
        // AP startup loads this CR3 directly. Do not rely on active_cpus or
        // loaded-mm tracking, and never wait for remote CPUs under MM locks.
        gather.finish();
        return Ok(());
    }

    pub(super) fn start_native_cpu(cpu_id: ProcessorId) -> Result<(), SystemError> {
        // There is no real-mode code to copy and to send the AP to.
        super::super::init::boot::start_ap(cpu_id, ap_head)
    }
}

#[allow(static_mut_refs)]
pub(super) fn prepare_native_ap_root() {
    // 写入APU_START_CR3，这个值会在AP处理器启动时设置到CR3寄存器
    // 直接使用 table_paddr() 方法，无需获取锁
    let addr = IDLE_PROCESS_ADDRESS_SPACE().table_paddr();
    let vaddr = VirtAddr::new(core::ptr::addr_of_mut!(__APU_START_CR3) as usize);
    let ptr = vaddr.data() as *mut u64;
    unsafe { *ptr = addr.data() as u64 };

    // 添加低地址映射
    unsafe {
        LowAddressRemapping::remap_at_low_address(
            &mut IDLE_PROCESS_ADDRESS_SPACE().write().user_mapper.utable,
        )
    };
}
