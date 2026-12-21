//! The end of the machine.
use core::{
    hint::spin_loop,
    sync::atomic::{AtomicBool, Ordering},
};

use log::debug;

use super::{primitives::power_off, process::stop_this_cpu, CurrentIrqArch};
use crate::{
    exception::{
        ipi::{IpiKind, IpiTarget},
        InterruptArch,
    },
    libs::cpumask::CpuMask,
    process::ProcessManager,
    sched::{request_task_migration, schedule, SchedMode},
    smp::{
        core::smp_get_processor_id,
        cpu::{smp_cpu_manager, CpuHpState, ProcessorId},
    },
};

static STOPPING_CPUS: AtomicBool = AtomicBool::new(false);
const STOP_OTHER_CPUS_TIMEOUT_LOOPS: usize = 10_000_000;

/// KMiri runs the kernel once: a restart ends the machine.
pub(crate) fn machine_restart(_cmd: Option<&str>) -> ! {
    debug!("machine restart");
    let _text_patch_guard = machine_shutdown();
    power_off(0)
}

/// 执行系统停止操作
pub(crate) fn machine_halt() -> ! {
    let _text_patch_guard = machine_shutdown();
    stop_this_cpu()
}

pub(crate) fn machine_power_off() -> ! {
    let _text_patch_guard = machine_shutdown();
    power_off(0)
}

/// 执行系统关闭操作
fn machine_shutdown() -> crate::libs::mutex::MutexGuard<'static, ()> {
    debug!("machine shutdown");
    // Close the patch gate and wait for an in-flight transaction before IRQs
    // and peer CPUs are stopped. Keep this guard until reset/halt.
    let text_patch_guard = crate::text_patch::quiesce();

    // 禁用本地中断
    unsafe { CurrentIrqArch::interrupt_disable() };

    stop_other_cpus();
    text_patch_guard
}

/// Migrate the current shutdown task to the reboot CPU.
///
/// Linux pins the shutdown task to reboot_cpu before syscore_shutdown, so the
/// later shutdown sequence does not run on a CPU that is about to be stopped.
pub(crate) fn migrate_to_reboot_cpu() {
    let reboot_cpu = ProcessorId::new(0);
    let dest_cpu = if smp_cpu_manager().is_online_cpu(reboot_cpu) {
        reboot_cpu
    } else {
        smp_cpu_manager()
            .present_cpus()
            .iter_cpu()
            .find(|&cpu| smp_cpu_manager().is_online_cpu(cpu))
            .unwrap_or_else(smp_get_processor_id)
    };

    let current = ProcessManager::current_pcb();
    current
        .sched_info()
        .set_cpus_allowed(CpuMask::from_cpu(dest_cpu));

    if smp_get_processor_id() != dest_cpu {
        if let Err(e) = request_task_migration(&current, dest_cpu) {
            log::warn!(
                "migrate_to_reboot_cpu: failed to migrate to CPU {}: {e:?}",
                dest_cpu.data()
            );
            return;
        }
        schedule(SchedMode::SM_NONE);
    }
}

/// Stops the other CPUs, and waits until they have.
fn stop_other_cpus() {
    let this_cpu = smp_get_processor_id();
    let mut targets = CpuMask::new();
    for cpu in smp_cpu_manager().present_cpus().iter_cpu() {
        if cpu != this_cpu && cpu_needs_stop(cpu) {
            targets.set(cpu, true);
        }
    }

    if STOPPING_CPUS.swap(true, Ordering::SeqCst) || targets.is_empty() {
        return;
    }

    for cpu in targets.iter_cpu() {
        super::interrupt::ipi::send_ipi(IpiKind::StopCpu, IpiTarget::Specified(cpu));
    }

    for _ in 0..STOP_OTHER_CPUS_TIMEOUT_LOOPS {
        if !targets.iter_cpu().any(cpu_needs_stop) {
            return;
        }
        spin_loop();
    }

    for cpu in targets.iter_cpu().filter(|&cpu| cpu_needs_stop(cpu)) {
        log::warn!(
            "stop_other_cpus: CPU {} did not reach Dead before timeout (state: {:?})",
            cpu.data(),
            smp_cpu_manager().cpuhp_state(cpu).state()
        );
    }
}

fn cpu_needs_stop(cpu: ProcessorId) -> bool {
    matches!(
        smp_cpu_manager().cpuhp_state(cpu).state(),
        CpuHpState::Online | CpuHpState::Starting | CpuHpState::Dying
    )
}
