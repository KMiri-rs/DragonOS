//! Interrupts of PCI devices: the machine has no PCI bus.
use system_error::SystemError;

use crate::{driver::pci::pci_irq::TriggerMode, exception::IrqNumber};

pub fn arch_pci_msi_vector_alloc() -> Option<IrqNumber> {
    None
}

pub fn arch_pci_msi_vector_release(_vector: IrqNumber) {}

pub fn arch_pci_msi_vector_setup(_vector: IrqNumber) -> Result<(), SystemError> {
    Err(SystemError::ENOSYS)
}

pub fn arch_msi_message_address(_processor: u16) -> u32 {
    unreachable!("no vector was allocated")
}

pub fn arch_msi_message_data(_vector: u16, _processor: u16, _trigger: TriggerMode) -> u32 {
    unreachable!("no vector was allocated")
}
