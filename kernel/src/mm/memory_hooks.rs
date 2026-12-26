//! Hooks at the points where the kernel hands out memory and takes it back,
//! and where it hands memory to devices.
//!
//! An architecture can use them to keep track of what the memory is used for.
//! Hardware does not, so by default a hook does nothing and returns the pointer
//! that it is given. The allocators decide where memory goes either way.
//!
//! What the hooks are called for:
//! - frames: the pages that the bump and the buddy allocator hand out;
//! - blocks: the ranges of vmalloc, mapped to frames that need not follow each
//!   other in physical memory;
//! - objects: what the slab allocator hands out;
//! - DMA: what the virtio HAL shares with a device.

/// Does nothing: for hardware.
#[cfg(not(miri))]
mod no_op {
    use crate::mm::dma::DmaDirection;

    /// Whether the hooks are called for the memory of an owner that does not
    /// always call them, such as an allocator that a selftest builds inside a
    /// block of its own. Takes no space here, and the answer is always no.
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct Tracked;

    impl Tracked {
        pub(crate) const YES: Self = Self;
        pub(crate) const NO: Self = Self;

        #[inline(always)]
        pub(crate) const fn get(self) -> bool {
            false
        }
    }

    /// A frame allocator handed out the `count` frames at `paddr`, or took them
    /// for its own metadata.
    #[inline(always)]
    pub(crate) fn frames_allocated(_paddr: usize, _count: usize) {}

    /// The `count` frames at `paddr` are about to go back to their allocator.
    /// They may be a part of what it handed out at once, or several such parts.
    #[inline(always)]
    pub(crate) fn frames_freed(_paddr: usize, _count: usize) {}

    /// The `size` bytes at `ptr`, aligned to `align`, are mapped to frames of
    /// the frame allocator and are one block of memory from now on.
    #[allow(dead_code)] // Not every architecture has vmalloc.
    #[inline(always)]
    pub(crate) fn block_created(_ptr: *mut u8, _size: usize, _align: usize) {}

    /// The block of `size` bytes at `ptr` is about to be unmapped.
    #[allow(dead_code)] // Not every architecture has vmalloc.
    #[inline(always)]
    pub(crate) fn block_destroyed(_ptr: *mut u8, _size: usize) {}

    /// The allocator returned `ptr` for an object of `size` bytes aligned to
    /// `align`; null if it failed. Returns the pointer to give to the caller.
    #[inline(always)]
    pub(crate) fn object_allocated(ptr: *mut u8, _size: usize, _align: usize) -> *mut u8 {
        ptr
    }

    /// The object at `ptr` is about to go back to the allocator. `layout` is
    /// the size and the alignment that the caller frees it with, `None` if the
    /// caller does not tell. Returns the pointer to give to the allocator.
    #[inline(always)]
    pub(crate) fn object_freed(ptr: *mut u8, _layout: Option<(usize, usize)>) -> *mut u8 {
        ptr
    }

    /// Devices may access the `len` bytes at `ptr` from now on. They see them
    /// at the address `daddr`.
    #[inline(always)]
    pub(crate) fn dma_mapped(_daddr: usize, _ptr: *mut u8, _len: usize, _direction: DmaDirection) {}

    /// Devices may no longer access the `len` bytes that they see at `daddr`,
    /// for which `dma_mapped` was called with the same `daddr` and `len`.
    #[inline(always)]
    pub(crate) fn dma_unmapped(_daddr: usize, _len: usize) {}
}

// The only place that chooses between the two.
#[cfg(miri)]
pub(crate) use crate::arch::memory_hooks::*;
#[cfg(not(miri))]
pub(crate) use no_op::*;
