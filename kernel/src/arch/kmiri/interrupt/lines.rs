//! The interrupt lines of devices, as the interrupt chip of the kernel's
//! default interrupt domain. Interrupt number `n` is line `n`.
use alloc::{string::ToString, sync::Arc};

use system_error::SystemError;

use crate::{
    exception::{
        handle::fast_eoi_irq_handler,
        irqchip::{IrqChip, IrqChipFlags, IrqChipSetMaskResult},
        irqdata::IrqData,
        irqdesc::irq_desc_manager,
        irqdomain::{irq_domain_manager, IrqDomain, IrqDomainOps},
        HardwareIrqNumber, InterruptArch, IrqNumber,
    },
    libs::cpumask::CpuMask,
    smp::cpu::smp_cpu_manager,
};

use super::{
    super::primitives::{irq_line_ack, irq_line_set_masked},
    KmiriInterruptArch, TrapFrame,
};

/// The number of lines the kernel has descriptors for.
pub(super) const LINES: u32 = 256;

#[derive(Debug)]
struct LineChip;

impl IrqChip for LineChip {
    fn name(&self) -> &'static str {
        "KMiri line"
    }

    fn irq_enable(&self, irq: &Arc<IrqData>) -> Result<(), SystemError> {
        irq_line_set_masked(irq.hardware_irq().data(), false);
        Ok(())
    }

    fn irq_disable(&self, irq: &Arc<IrqData>) {
        irq_line_set_masked(irq.hardware_irq().data(), true);
    }

    fn irq_mask(&self, irq: &Arc<IrqData>) -> Result<(), SystemError> {
        irq_line_set_masked(irq.hardware_irq().data(), true);
        Ok(())
    }

    fn irq_unmask(&self, irq: &Arc<IrqData>) -> Result<(), SystemError> {
        irq_line_set_masked(irq.hardware_irq().data(), false);
        Ok(())
    }

    fn irq_ack(&self, irq: &Arc<IrqData>) {
        irq_line_ack(irq.hardware_irq().data());
    }

    fn irq_eoi(&self, irq: &Arc<IrqData>) {
        irq_line_ack(irq.hardware_irq().data());
    }

    fn can_mask_ack(&self) -> bool {
        false
    }

    fn can_set_affinity(&self) -> bool {
        true
    }

    fn irq_set_affinity(
        &self,
        irq: &Arc<IrqData>,
        mask: &CpuMask,
        force: bool,
    ) -> Result<IrqChipSetMaskResult, SystemError> {
        let cpu = if force {
            mask.first()
        } else {
            let mut possible = mask.clone();
            possible.bitand_assign(smp_cpu_manager().possible_cpus());
            possible.first()
        }
        .ok_or(SystemError::EINVAL)?;
        // The machine delivers the interrupts of its devices to CPU 0. Another CPU is
        // refused as one that the line cannot interrupt, with the error that the callers
        // get from a chip that cannot set an affinity.
        if cpu.data() != 0 {
            return Err(SystemError::EINVAL);
        }
        irq.common_data()
            .set_effective_affinity(CpuMask::from_cpu(cpu));
        Ok(IrqChipSetMaskResult::Done)
    }

    fn can_set_flow_type(&self) -> bool {
        false
    }

    fn flags(&self) -> IrqChipFlags {
        IrqChipFlags::empty()
    }
}

#[derive(Debug)]
struct LineDomainOps;

impl IrqDomainOps for LineDomainOps {
    fn map(
        &self,
        irq_domain: &Arc<IrqDomain>,
        hwirq: HardwareIrqNumber,
        virq: IrqNumber,
    ) -> Result<(), SystemError> {
        irq_domain_manager().domain_set_info(
            irq_domain,
            virq,
            hwirq,
            Arc::new(LineChip),
            irq_domain.host_data(),
            fast_eoi_irq_handler(),
            None,
            None,
        );
        Ok(())
    }

    fn unmap(&self, _irq_domain: &Arc<IrqDomain>, _virq: IrqNumber) {
        todo!("unmapping an interrupt line")
    }
}

/// Makes the domain of the lines, all masked, the default one.
pub(super) fn init() -> Result<(), SystemError> {
    let domain = irq_domain_manager()
        .create_and_add_linear("kmiri-lines".to_string(), &LineDomainOps, LINES)
        .ok_or(SystemError::ENOMEM)?;
    irq_domain_manager().set_default_domain(domain.clone());
    irq_domain_manager().domain_associate_many(
        &domain,
        IrqNumber::new(0),
        HardwareIrqNumber::new(0),
        LINES,
    );
    Ok(())
}

/// An interrupt on line `line`.
pub(super) fn handle(line: u32, frame: &mut TrapFrame) {
    let irq = IrqNumber::new(line);
    if let Some(desc) = irq_desc_manager().lookup_ref(irq) {
        if let Some(handler) = desc.handler() {
            handler.handle(desc, frame);
            return;
        }
    }
    KmiriInterruptArch::ack_bad_irq(irq);
}
