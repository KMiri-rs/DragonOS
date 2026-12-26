//! The memory hooks of the kernel (`mm/memory_hooks.rs`, which says when each
//! is called) for KMiri. The allocators themselves run unchanged.
//!
//! KMiri backs exactly the frames in use. The frames handed out at once are one
//! block at their address in the linear mapping, which the kernel reaches
//! through integer addresses (`PhysAddr`), as natively. An access to a free
//! page, or past the end of the block, is reported. A vmalloc range is one
//! block too, reached through it and through the frames' linear mapping alike.
//!
//! Each object of the slab allocator is an object of its own, of exactly the
//! size asked for: an access past its end or after it was freed is reported,
//! and the allocator's references to its pages do not alias the objects in
//! them.
//!
//! An access of a device to memory that is not handed to devices, or against
//! the direction, is reported.

use crate::{
    arch::MMArch,
    mm::{dma::DmaDirection, MemoryManagementArch},
};

extern "Rust" {
    fn kern_miri_alloc_pages(paddr: usize, page_count: usize);
    fn kern_miri_dealloc_pages(paddr: usize, page_count: usize);
    fn kern_miri_pool_born(ptr: *mut u8, size: usize, align: usize);
    fn kern_miri_pool_died(ptr: *mut u8, size: usize);
    fn kern_miri_object_born(ptr: *mut u8, size: usize, align: usize) -> *mut u8;
    fn kern_miri_object_died(ptr: *mut u8, size: usize, align: usize) -> *mut u8;
    fn kern_miri_dma_map(daddr: usize, ptr: *mut u8, len: usize, dir: usize);
    fn kern_miri_dma_unmap(daddr: usize, len: usize);
}

/// Whether the hooks are called for the memory of an owner that does not
/// always call them. KMiri reports the end of a block that it does not know.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tracked(bool);

impl Tracked {
    pub(crate) const YES: Self = Self(true);
    pub(crate) const NO: Self = Self(false);

    pub(crate) const fn get(self) -> bool {
        self.0
    }
}

/// Where the frame at `paddr` is in the linear mapping.
fn linear_mapping(paddr: usize) -> *mut u8 {
    (paddr + MMArch::PHYS_OFFSET) as *mut u8
}

pub(crate) fn frames_allocated(paddr: usize, count: usize) {
    unsafe { kern_miri_alloc_pages(paddr, count) };
    block_created(
        linear_mapping(paddr),
        count * MMArch::PAGE_SIZE,
        MMArch::PAGE_SIZE,
    );
}

/// The frames are a whole block or a part of one: the allocator takes a block
/// back in parts (eight pages page by page), and several blocks at once.
pub(crate) fn frames_freed(paddr: usize, count: usize) {
    block_destroyed(linear_mapping(paddr), count * MMArch::PAGE_SIZE);
    unsafe { kern_miri_dealloc_pages(paddr, count) };
}

pub(crate) fn block_created(ptr: *mut u8, size: usize, align: usize) {
    unsafe { kern_miri_pool_born(ptr, size, align) };
}

pub(crate) fn block_destroyed(ptr: *mut u8, size: usize) {
    unsafe { kern_miri_pool_died(ptr, size) };
}

/// Returns the pointer to the object.
pub(crate) fn object_allocated(ptr: *mut u8, size: usize, align: usize) -> *mut u8 {
    if ptr.is_null() {
        return ptr;
    }
    unsafe { kern_miri_object_born(ptr, size, align) }
}

/// What KMiri takes for both size and alignment if they are unknown.
const LAYOUT_UNKNOWN: (usize, usize) = (usize::MAX, usize::MAX);

/// Returns a pointer that only carries the address. KMiri reports a `layout`
/// other than the one the object was allocated with.
pub(crate) fn object_freed(ptr: *mut u8, layout: Option<(usize, usize)>) -> *mut u8 {
    if ptr.is_null() {
        return ptr;
    }
    let (size, align) = layout.unwrap_or(LAYOUT_UNKNOWN);
    unsafe { kern_miri_object_died(ptr, size, align) }
}

pub(crate) fn dma_mapped(daddr: usize, ptr: *mut u8, len: usize, direction: DmaDirection) {
    let direction = match direction {
        DmaDirection::ToDevice => 0,
        DmaDirection::FromDevice => 1,
        DmaDirection::Bidirectional => 2,
    };
    unsafe { kern_miri_dma_map(daddr, ptr, len, direction) };
}

pub(crate) fn dma_unmapped(daddr: usize, len: usize) {
    unsafe { kern_miri_dma_unmap(daddr, len) };
}
