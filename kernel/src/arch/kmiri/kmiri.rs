//! KMiri's primitives for what is not an instruction: the bookkeeping of the
//! kernel's own allocators, KMiri threads (the CPU context of a task), and
//! the CPUs.
//!
//! The kernel's allocators run unchanged and tell KMiri what they hand out
//! and take back (`pages_born`, `object_born`, `vmap_born`, ...), as in the
//! Asterinas port; the calls outside the arch layer (`mm/allocator`,
//! `mm/vmalloc.rs`, and the virtio HAL for DMA, `driver/virtio/virtio_impl.rs`)
//! are the only `cfg(miri)` code there besides the kernel stack size and the
//! entry.
use crate::mm::MemoryManagementArch;

extern "Rust" {
    fn kern_miri_alloc_pages(paddr: usize, page_count: usize);
    fn kern_miri_dealloc_pages(paddr: usize, page_count: usize);
    fn kern_miri_pool_born(ptr: *mut u8, size: usize, align: usize);
    fn kern_miri_pool_died(ptr: *mut u8, size: usize);
    fn kern_miri_vmap_born(ptr: *mut u8, size: usize) -> *mut u8;
    fn kern_miri_vmap_died(ptr: *mut u8);
    fn kern_miri_object_born(ptr: *mut u8, size: usize, align: usize) -> *mut u8;
    fn kern_miri_object_died_layout(ptr: *mut u8, size: usize, align: usize) -> *mut u8;
    fn kern_miri_dma_map(ptr: *const u8, len: usize, direction: usize);
    fn kern_miri_dma_unmap(ptr: *const u8, len: usize);
    /// Makes `entry(vector)` what an interrupt of the CPU calls.
    pub(crate) fn kern_miri_register_irq_entry(entry: extern "Rust" fn(u8));
    /// Creates a KMiri thread that starts at `func(arg)` on the stack
    /// `stack_end - stack_size..stack_end`, and returns its id.
    pub(crate) fn kern_miri_context_create(
        func: fn(usize),
        arg: usize,
        stack_end: usize,
        stack_size: usize,
    ) -> usize;
    /// Suspends the current KMiri thread and resumes `thread` on this CPU.
    pub(crate) fn kern_miri_context_switch(thread: usize);
    /// Starts CPU `cpu`, which is stopped, at `func(arg)` on the stack
    /// `stack_end - stack_size..stack_end`.
    pub(crate) fn kern_miri_start_cpu(
        cpu: usize,
        func: fn(usize),
        arg: usize,
        stack_end: usize,
        stack_size: usize,
    );
    /// The number of the CPU that runs this.
    pub(crate) fn kern_miri_current_cpu() -> usize;
}

/// Page-frame bookkeeping: the kernel's own frame allocators tell KMiri which
/// physical pages they hand out (`pages_born`) and take back (`pages_died`).
/// The allocators themselves run unchanged. KMiri backs exactly the pages in
/// use, and the block handed out is one pool at its address in the linear
/// mapping, which the kernel reaches through integer addresses (`PhysAddr`), as
/// natively. An access to a free page, or past the end of the block, is
/// reported. The slab allocator hands out objects from such blocks
/// (`object_born`).
pub(crate) fn pages_born(paddr: usize, page_count: usize) {
    let size = page_count * crate::arch::MMArch::PAGE_SIZE;
    let vaddr = paddr + crate::arch::MMArch::PHYS_OFFSET;
    unsafe {
        kern_miri_alloc_pages(paddr, page_count);
        kern_miri_pool_born(vaddr as *mut u8, size, crate::arch::MMArch::PAGE_SIZE);
    }
}

/// See [`pages_born`].
pub(crate) fn pages_died(paddr: usize, page_count: usize) {
    let vaddr = paddr + crate::arch::MMArch::PHYS_OFFSET;
    unsafe {
        // A whole block or a part of one: the allocator takes a block back in
        // parts (eight pages page by page), and several blocks at once.
        kern_miri_pool_died(vaddr as *mut u8, page_count * crate::arch::MMArch::PAGE_SIZE);
        kern_miri_dealloc_pages(paddr, page_count);
    }
}

/// vmalloc bookkeeping: `size` bytes at `vaddr` are mapped, page by page, to
/// frames of the page allocator that need not follow each other in physical
/// memory (`mm/vmalloc.rs`). KMiri makes the range one block, reached through
/// it and through the frames' linear mapping alike; `vmap_died` before the
/// range is unmapped ends it.
pub(crate) fn vmap_born(vaddr: usize, size: usize) {
    unsafe { kern_miri_vmap_born(vaddr as *mut u8, size) };
}

/// See [`vmap_born`].
pub(crate) fn vmap_died(vaddr: usize) {
    unsafe { kern_miri_vmap_died(vaddr as *mut u8) };
}

/// Heap bookkeeping: the slab allocator, which runs unchanged, tells KMiri
/// which blocks of its pages it hands out (`object_born`) and takes back
/// (`object_died`). Each block is an object of its own, of exactly the size
/// asked for: an access past its end or after it was freed is reported, and
/// the allocator's references to its pages do not alias the objects in them.
/// Returns the pointer for the caller, to the object.
pub(crate) fn object_born(ptr: *mut u8, layout: core::alloc::Layout) -> *mut u8 {
    if ptr.is_null() {
        return ptr;
    }
    unsafe { kern_miri_object_born(ptr, layout.size(), layout.align()) }
}

/// See [`object_born`]. Returns the pointer for the allocator, which only
/// carries the address.
pub(crate) fn object_died(ptr: *mut u8, layout: core::alloc::Layout) -> *mut u8 {
    if ptr.is_null() {
        return ptr;
    }
    unsafe { kern_miri_object_died_layout(ptr, layout.size(), layout.align()) }
}

/// DMA bookkeeping: the kernel hands the `len` bytes at `ptr` to devices
/// (`dma_map`), and takes them back (`dma_unmap`, with the same `ptr` and
/// `len`). The calls are where the virtio HAL hands memory to a device and
/// takes it back (`driver/virtio/virtio_impl.rs`). Once the kernel handed
/// memory over, a device access to memory that is not handed to devices, or
/// against the direction, is reported.
pub(crate) fn dma_map(ptr: *const u8, len: usize, direction: crate::mm::dma::DmaDirection) {
    use crate::mm::dma::DmaDirection;
    // KMiri's directions: 0 the device reads, 1 it writes, 2 both.
    let direction = match direction {
        DmaDirection::ToDevice => 0,
        DmaDirection::FromDevice => 1,
        DmaDirection::Bidirectional => 2,
    };
    unsafe { kern_miri_dma_map(ptr, len, direction) };
}

/// See [`dma_map`].
pub(crate) fn dma_unmap(ptr: *const u8, len: usize) {
    unsafe { kern_miri_dma_unmap(ptr, len) };
}
