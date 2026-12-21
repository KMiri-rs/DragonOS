//! The machine has no PCI bus: its devices are on virtio-mmio.
use system_error::SystemError;
use unified_init::macros::unified_init;

use crate::{
    arch::TraitPciArch,
    driver::pci::pci::{pci_init, BusDeviceFunction, PciAddr},
    init::initcall::INITCALL_SUBSYS,
    mm::PhysAddr,
};

pub struct KmiriPciArch;

impl TraitPciArch for KmiriPciArch {
    /// What a bus without devices reads.
    fn read_config(_bus_device_function: &BusDeviceFunction, _offset: u8) -> u32 {
        u32::MAX
    }

    fn write_config(_bus_device_function: &BusDeviceFunction, _offset: u8, _data: u32) {}

    fn address_pci_to_physical(pci_address: PciAddr) -> PhysAddr {
        PhysAddr::new(pci_address.data())
    }
}

/// Registers the bus subsystem, which the drivers for PCI devices expect. It
/// reports that there is no root bus and finds no devices.
#[unified_init(INITCALL_SUBSYS)]
fn kmiri_pci_init() -> Result<(), SystemError> {
    pci_init();
    Ok(())
}
