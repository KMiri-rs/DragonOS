//! The start of the other CPUs.
use log::debug;
use system_error::SystemError;

use super::{
    cpu::cpu_count,
    primitives::{
        cpu_stop, kern_miri_context_create, kern_miri_context_switch, kern_miri_start_cpu,
    },
    process::set_boot_context,
    CurrentIrqArch, MMArch,
};
use crate::{
    exception::InterruptArch,
    mm::{percpu::PerCpu, MemoryManagementArch, PageTableKind, IDLE_PROCESS_ADDRESS_SPACE},
    process::KernelStack,
    smp::{
        core::smp_get_processor_id,
        cpu::{smp_cpu_manager, CpuHpCpuState, ProcessorId, SmpCpuManager},
        init::smp_ap_start_stage2,
        SMPArch,
    },
};

/// The stack another CPU starts on, until it is on that of its idle task. The
/// context it started with stays there.
const START_STACK_SIZE: usize = 0x8000;
#[repr(align(4096))]
struct StartStack([u8; START_STACK_SIZE]);
static mut START_STACKS: [StartStack; PerCpu::MAX_CPU_NUM as usize] =
    [const { StartStack([0; START_STACK_SIZE]) }; PerCpu::MAX_CPU_NUM as usize];

pub struct KmiriSMPArch;

impl SMPArch for KmiriSMPArch {
    #[inline(never)]
    fn prepare_cpus() -> Result<(), SystemError> {
        let count = cpu_count();
        for cpu in 0..count {
            // SAFETY: called once, before the other CPUs run.
            unsafe {
                smp_cpu_manager().set_possible_cpu(ProcessorId::new(cpu as u32), true);
                smp_cpu_manager().set_present_cpu(ProcessorId::new(cpu as u32), true);
            }
        }
        debug!("possible and present cpus: 0..{count}");
        Ok(())
    }

    fn start_cpu(cpu_id: ProcessorId, _hp_state: &CpuHpCpuState) -> Result<(), SystemError> {
        let cpu = cpu_id.data() as usize;
        // It starts with the page table of the CPU that starts it.
        // SAFETY: this reads which one that is.
        let root = unsafe { MMArch::table(PageTableKind::Kernel) };
        super::mm::init_root(cpu, root.data());
        // SAFETY: the stack of this CPU is used by nothing else.
        unsafe {
            let start = (&raw const START_STACKS[cpu]) as usize;
            kern_miri_start_cpu(
                cpu,
                cpu_start,
                0,
                start + START_STACK_SIZE,
                START_STACK_SIZE,
            );
        }
        Ok(())
    }
}

/// Another CPU starts here, with interrupts disabled: it loads the kernel's
/// page table and goes on on the stack of its idle task.
fn cpu_start(_: usize) {
    // SAFETY: the page table of the idle address space, which stays.
    unsafe {
        MMArch::set_table(
            PageTableKind::Kernel,
            IDLE_PROCESS_ADDRESS_SPACE().table_paddr(),
        );
    }
    let Some(idle) = smp_cpu_manager()
        .cpuhp_state(smp_get_processor_id())
        .thread()
    else {
        // 没有设置ap核心的栈
        cpu_stop();
    };
    // SAFETY: the idle task's stack is used by nothing else; nothing switches
    // back to the current context.
    unsafe {
        let stack_top = idle.kernel_stack_force_ref().stack_max_address().data();
        let context = kern_miri_context_create(cpu_idle_task, 0, stack_top, KernelStack::SIZE);
        set_boot_context(context);
        kern_miri_context_switch(context);
    }
    unreachable!("the start context of a CPU was resumed");
}

fn cpu_idle_task(_: usize) {
    debug!("cpu {} started\n", smp_get_processor_id().data());
    CurrentIrqArch::arch_ap_early_irq_init().expect("arch_ap_early_irq_init failed");
    smp_ap_start_stage2();
}

impl SmpCpuManager {
    pub fn arch_init(_boot_cpu: ProcessorId) {
        assert!(smp_get_processor_id().data() == 0);
    }
}
