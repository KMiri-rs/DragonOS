//! Page faults: an access of a user program, or one of the kernel to user
//! memory (`user_access.rs`), that found no page or one that does not allow
//! it. Any other access of the kernel to an address without a page is a bug,
//! which KMiri reports itself.
use alloc::sync::Arc;
use core::{fmt::Write, intrinsics::unlikely};

use log::error;
use system_error::SystemError;

use crate::{
    arch::{interrupt::TrapFrame, ipc::signal::Signal, CurrentIrqArch, MMArch},
    exception::{extable::ExceptionTableManager, InterruptArch},
    ipc::{
        signal::force_sig_fault_to_current,
        signal_types::{BUS_ADRERR, SEGV_ACCERR, SEGV_MAPERR},
    },
    libs::printk::BoundedLogRecord,
    mm::{
        allocation::{AllocationRecoveryState, MemoryAllocationError},
        fault::{
            account_fault_result, FaultFlags, FaultRetryContext, PageFaultHandler, PageFaultMessage,
        },
        fault_recovery::GlobalFaultRecoveryState,
        oom::{OomContext, OomOutcome},
        ucontext::{AddressSpace, LockedVMA},
        MemoryManagementArch, VirtAddr, VirtRegion, VmFaultReason, VmFlags,
    },
    process::ProcessManager,
};

use super::PageMapper;

/// A page fault, as KMiri tells it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Fault {
    pub(super) address: VirtAddr,
    /// There is a page, but it does not allow the access.
    pub(super) present: bool,
    /// The access writes.
    pub(super) write: bool,
}

/// An access of the user program with the registers `frame`. Interrupts are
/// disabled. The program makes the access again when it goes on, unless the
/// kernel sent it a signal.
pub(in crate::arch::kmiri) unsafe fn user_page_fault(
    frame: &mut TrapFrame,
    address: usize,
    write: bool,
    present: bool,
) {
    CurrentIrqArch::interrupt_enable();
    // User PCB birth and kernel-to-user exec preprepare this storage.
    // The trap must not introduce lazy allocation before VMA checks.
    debug_assert!(crate::cgroup::memory::high::current_prepared());
    let fault = Fault {
        address: VirtAddr::new(address),
        present,
        write,
    };
    user_addr_fault(fault, Some(frame));
}

/// An access of the kernel to user memory by the instruction at `pc`, which had
/// interrupts enabled if `irq_enabled`; they are disabled now. Returns where the
/// program counter is afterwards: still `pc` if the page is mapped now, and the
/// instruction runs again, else the recovery address of the instruction.
pub(super) unsafe fn kernel_page_fault(fault: Fault, irq_enabled: bool, pc: usize) -> usize {
    if !fault.address.check_user() {
        panic!(
            "page fault of the kernel at a kernel address: {fault:x?}, pid: {}",
            ProcessManager::current_pid().data()
        );
    }
    if irq_enabled {
        CurrentIrqArch::interrupt_enable();
    }
    if ProcessManager::current_pcb().pagefault_disabled() > 0 || !user_addr_fault(fault, None) {
        return kernel_access_failed(fault, pc);
    }
    pc
}

/// An access of the kernel to user memory, by the instruction at `pc`, that the
/// kernel does not resolve: it goes on at the recovery address that the
/// exception table has for the instruction. Without one, the access is a bug.
fn kernel_access_failed(fault: Fault, pc: usize) -> usize {
    if let Some(fixup) = ExceptionTableManager::search_exception_table(pc) {
        return fixup;
    }
    error!(
        "Kernel code at {:#x} illegally accessed user address {:#x} \
         without exception table entry",
        pc,
        fault.address.data()
    );
    panic!("Illegal user space access from kernel");
}

/// A fault at an address of a user program: by the program itself, with the
/// registers `user`, or by the kernel. Returns whether the access is to be made
/// again. For the program that is always so: it may get a signal first.
unsafe fn user_addr_fault(fault: Fault, user: Option<&TrapFrame>) -> bool {
    let address = fault.address;
    let mut flags = FaultFlags::FAULT_FLAG_ALLOW_RETRY
        | FaultFlags::FAULT_FLAG_KILLABLE
        | FaultFlags::FAULT_FLAG_INTERRUPTIBLE;
    if user.is_some() {
        flags |= FaultFlags::FAULT_FLAG_USER;
    }
    if fault.write {
        flags |= FaultFlags::FAULT_FLAG_WRITE;
    }

    // The end of a fault that the kernel does not resolve: a signal for the
    // program; for the kernel, the exception table (`kernel_page_fault`).
    let fail = |signal: Signal, code: i32| -> bool {
        if user.is_none() {
            return false;
        }
        // Only mark Trapped when reaching the final fault->signal branch;
        // recoverable page faults and retries stay Running to continue
        // completing the same XOL.
        crate::exception::uprobe::mark_current_xol_trapped();
        if let Err(e) = force_sig_fault_to_current(signal, code, address) {
            error!(
                "failed to force {:?} fault to current process: pid={:?}, code={}, addr={:#x}, err={:?}",
                signal,
                ProcessManager::current_pid(),
                code,
                address.data(),
                e
            );
        }
        true
    };
    // The end of a fault that a signal interrupted, or that shall simply
    // happen again: the program goes on, an access of the kernel fails.
    let leave = user.is_some();

    let fault_region = VirtRegion::new(
        VirtAddr::new(address.data() & !MMArch::PAGE_OFFSET_MASK),
        MMArch::PAGE_SIZE,
    );
    let current_address_space: Arc<AddressSpace> = match AddressSpace::current() {
        Ok(mm) => mm,
        // NULL-mm kernel tasks cannot fault in borrowed user mappings.
        Err(_) if user.is_none() => return false,
        Err(_) => panic!("User fault without a current user address space"),
    };

    let mut global_recovery = GlobalFaultRecoveryState::new();
    let mut charge_recovery = AllocationRecoveryState::new();
    let mut retry_context = FaultRetryContext::default();

    'fault_retry: loop {
        let creator = crate::cgroup::memory::object_for_task(&ProcessManager::current_pcb());
        let data_account = current_address_space.memory_account();
        #[cfg(feature = "mm_selftest")]
        crate::mm::page::migration::selftest::fault_enter(&current_address_space, address);
        let mut space_guard = current_address_space.write();
        let mut reason;
        loop {
            // The VMA of the address, or the next one above it.
            let vma = space_guard.mappings.find_nearest(address);
            let (region, vm_flags) = match &vma {
                Some(vma) => {
                    let guard = vma.lock();
                    (Some(*guard.region()), *guard.vm_flags())
                }
                None => (None, VmFlags::VM_NONE),
            };

            if !region.is_some_and(|region| region.contains(address)) {
                if space_guard
                    .mappings
                    .first_reservation_conflict(fault_region)
                    .is_some()
                {
                    drop(space_guard);
                    current_address_space.wait_for_no_reservation_conflict(fault_region);
                    space_guard = current_address_space.write();
                    continue;
                }

                let Some(region) = region.filter(|_| vm_flags.contains(VmFlags::VM_GROWSDOWN))
                else {
                    drop(space_guard);
                    if let Some(frame) = user {
                        report_unmapped_fault(frame, fault, flags);
                    }
                    return fail(Signal::SIGSEGV, SEGV_MAPERR);
                };

                let extension_size = region.start() - address;
                let extension_region = VirtRegion::new(address, extension_size);
                if space_guard
                    .mappings
                    .first_reservation_conflict(extension_region)
                    .is_some()
                {
                    drop(space_guard);
                    current_address_space.wait_for_no_reservation_conflict(extension_region);
                    space_guard = current_address_space.write();
                    continue;
                }

                // 首先检查地址是否在栈的合理扩展范围内
                // 如果地址距离栈底太远（超过最大栈限制），则这不是一个栈扩展请求，
                // 而是一个无关的无效内存访问（例如空指针解引用）
                let max_stack_limit = space_guard
                    .user_stack
                    .as_ref()
                    .map(|s| s.max_limit())
                    .unwrap_or(0);
                if extension_size > max_stack_limit {
                    return fail(Signal::SIGSEGV, SEGV_MAPERR);
                }
                if !space_guard.can_extend_stack(extension_size) {
                    log::warn!(
                        "pid {} user stack limit exceeded: {:x?}",
                        ProcessManager::current_pid().data(),
                        fault,
                    );
                    return fail(Signal::SIGSEGV, SEGV_MAPERR);
                }
                let population =
                    match space_guard.extend_stack(extension_size, Some(&creator), &data_account) {
                        Ok(request) => request,
                        Err(MemoryAllocationError::Charge(failure)) => {
                            drop(space_guard);
                            match MemoryAllocationError::Charge(failure)
                                .recover(&mut charge_recovery)
                            {
                                Ok(()) => continue 'fault_retry,
                                Err(SystemError::EINTR | SystemError::ERESTARTSYS) => return leave,
                                Err(_) => {
                                    crate::sched::sched_yield();
                                    return true;
                                }
                            }
                        }
                        Err(err) => {
                            log::warn!(
                                "pid {} user stack extend failed: {:?}, {:x?}",
                                ProcessManager::current_pid().data(),
                                err,
                                fault,
                            );
                            return fail(Signal::SIGSEGV, SEGV_MAPERR);
                        }
                    };
                // extend_stack() inserts a distinct VMA. The nearest VMA
                // sampled above does not contain `address`: look again.
                drop(space_guard);
                if let Some(request) = population {
                    // MCL_FUTURE can make this new anonymous stack VMA locked.
                    // Population owns a retry boundary, so it must happen only
                    // after the MM write guard is released.
                    let _ = current_address_space.populate_locked_vma_post_commit(request);
                }
                continue 'fault_retry;
            }
            let vma = vma.unwrap();

            if user.is_some()
                && stale_protection_fault_resolved(&space_guard.user_mapper.utable, fault)
            {
                return true;
            }

            if unlikely(vma_access_error(&vma, vm_flags, fault)) {
                return fail(Signal::SIGSEGV, SEGV_ACCERR);
            }
            let mapper = &mut space_guard.user_mapper.utable;
            let message = PageFaultMessage::new(
                vma.clone(),
                address,
                flags,
                mapper,
                current_address_space.clone(),
                creator.clone(),
                data_account.clone(),
            )
            .with_retry_context(&mut retry_context);

            let outcome = PageFaultHandler::handle_mm_fault(message);
            reason = outcome.reason;

            if let Some(failure) = outcome.charge_failure {
                drop(space_guard);
                match MemoryAllocationError::Charge(failure).recover(&mut charge_recovery) {
                    Ok(()) => continue 'fault_retry,
                    Err(SystemError::EINTR | SystemError::ERESTARTSYS) => return leave,
                    Err(_) => {
                        // Linux pagefault_out_of_memory does not invent
                        // SIGBUS for a protected/no-victim memcg domain.
                        // Leave recovery, deliver any pending signals and
                        // permit a real later fault; never fall through to
                        // the global killer or busy-loop inside the kernel.
                        account_fault_result(&data_account, flags, VmFaultReason::VM_FAULT_OOM);
                        if user.is_some() {
                            crate::sched::sched_yield();
                        }
                        return leave;
                    }
                }
            }

            if reason.contains(VmFaultReason::VM_FAULT_COMPLETED) {
                return true;
            }
            if !reason.contains(VmFaultReason::VM_FAULT_RETRY) {
                break;
            }

            flags |= FaultFlags::FAULT_FLAG_TRIED;
            let wait = outcome.retry_wait;
            drop(space_guard);
            let Some(wait) = wait else {
                continue 'fault_retry;
            };
            match retry_context.wait(address, wait) {
                Ok(()) => continue 'fault_retry,
                Err(MemoryAllocationError::Charge(failure)) => {
                    match MemoryAllocationError::Charge(failure).recover(&mut charge_recovery) {
                        Ok(()) => continue 'fault_retry,
                        Err(SystemError::EINTR | SystemError::ERESTARTSYS) => {}
                        Err(_) => {
                            account_fault_result(&data_account, flags, VmFaultReason::VM_FAULT_OOM);
                            crate::sched::sched_yield();
                        }
                    }
                    return leave;
                }
                // Let irqentry_exit deliver user signals after the
                // fault handler's address-space/VMA owners drop.
                Err(MemoryAllocationError::System(
                    SystemError::EINTR | SystemError::ERESTARTSYS,
                )) => return leave,
                Err(
                    MemoryAllocationError::System(SystemError::ENOMEM)
                    | MemoryAllocationError::Physical,
                ) => reason = VmFaultReason::VM_FAULT_OOM,
                Err(MemoryAllocationError::System(_)) => reason = VmFaultReason::VM_FAULT_SIGBUS,
            }
            account_fault_result(&data_account, flags, reason);
            space_guard = current_address_space.write();
            break;
        }

        let Some(frame) = user else {
            // 内核态访问用户地址（如 copy_from_user）应走异常表修复，返回 -EFAULT，而不是发送信号/崩溃
            return false;
        };
        if reason.contains(VmFaultReason::VM_FAULT_OOM) {
            // Skip direct reclaim for fault-injection OOM: the injection
            // consumes a fail count on the first fault, so reclaiming
            // then retrying would bypass the killer entirely.
            drop(space_guard);
            if !reason.contains(VmFaultReason::VM_FAULT_OOM_INJECTED) {
                match global_recovery.retry() {
                    Ok(true) => continue 'fault_retry,
                    Ok(false) => {}
                    Err(SystemError::EINTR | SystemError::ERESTARTSYS) => return true,
                    Err(_) => {}
                }
            }
            crate::mm::oom::report::report(format_args!(
                "page fault OOM: pid={:?}, pc={:#x}, {fault:x?}, reason={reason:?}\n",
                ProcessManager::current_pid(),
                frame.pc(),
            ));
            let ctx = OomContext {
                trigger_pid: ProcessManager::current_pid(),
                trigger_tgid: ProcessManager::current_pcb().raw_tgid(),
                fault_address: address,
                fault_ip: frame.pc(),
                order: 0,
            };
            match crate::mm::oom::pagefault_out_of_memory(ctx) {
                OomOutcome::Retry => continue,
                // Release fault-handler owners before irqentry_exit
                // delivers the fatal signal.
                OomOutcome::CurrentTaskKilled => return true,
                OomOutcome::NoVictim => panic!(
                    "fatal user page-fault OOM: pid={:?}, tgid={:?}, pc={:#x}, {fault:x?}",
                    ProcessManager::current_pid(),
                    ProcessManager::current_pcb().raw_tgid(),
                    frame.pc(),
                ),
            }
        }
        if reason.intersects(
            VmFaultReason::VM_FAULT_SIGBUS
                | VmFaultReason::VM_FAULT_HWPOISON
                | VmFaultReason::VM_FAULT_HWPOISON_LARGE,
        ) {
            return fail(Signal::SIGBUS, BUS_ADRERR);
        }
        if reason.contains(VmFaultReason::VM_FAULT_SIGSEGV) {
            return fail(Signal::SIGSEGV, SEGV_MAPERR);
        }
        panic!("unexpected fault error: {:?}", reason);
    }
}

/// Whether the VMA does not allow the access.
fn vma_access_error(vma: &Arc<LockedVMA>, vm_flags: VmFlags, fault: Fault) -> bool {
    if fault.write {
        return !vm_flags.contains(VmFlags::VM_WRITE);
    }
    // A page that is there and forbids even reading.
    fault.present || !vma.is_accessible()
}

/// A protection fault can block behind the address-space write lock while
/// mprotect/mremap publishes a new leaf PTE. The fault then describes the old
/// PTE, so revalidate write permission from the stable page table before
/// converting that stale fault into SIGSEGV.
fn stale_protection_fault_resolved(mapper: &PageMapper, fault: Fault) -> bool {
    if !fault.present || !fault.write {
        return false;
    }
    mapper
        .get_entry(fault.address, 0)
        .is_some_and(|entry| entry.flags().present() && entry.flags().has_user() && entry.write())
}

/// Called only after releasing the address-space guard on terminal unmapped
/// user faults. Logging may allocate or enter the console path.
fn report_unmapped_fault(frame: &TrapFrame, fault: Fault, flags: FaultFlags) {
    let current = ProcessManager::current_pcb();
    let mut name = BoundedLogRecord::new();
    if let Some(basic) = current.try_basic() {
        let source = basic.name();
        let mut end = source.len().min(64);
        while !source.is_char_boundary(end) {
            end -= 1;
        }
        let _ = name.write_str(&source[..end]);
    } else {
        let _ = name.write_str("<unavailable>");
    }
    error!(
        "pid: {} ({}) No mapped vma, {:x?}, pc:{:#x}, sp:{:#x}, flags: {:?}",
        ProcessManager::current_pid().data(),
        name.as_str(),
        fault,
        frame.pc(),
        frame.stack_pointer(),
        flags
    );
}
