//! KMiri's primitives: the machine as the port layer sees it.
//!
//! The machine KMiri gives a kernel has no processor of its own: memory, page
//! tables, contexts, one timer per CPU, inter-processor interrupts, numbered
//! device interrupt lines and virtio-mmio devices. Everything in this
//! directory is written on these functions; the names say what they do on
//! that machine.
//!
//! The second half is bookkeeping: the kernel's own allocators run unchanged
//! and tell KMiri what they hand out and take back. The calls outside the
//! arch layer (`mm/allocator`, `mm/vmalloc.rs`, and the virtio HAL,
//! `driver/virtio/virtio_impl.rs`) are the only `cfg(miri)` code there besides
//! the kernel stack size and the entry.
use crate::mm::MemoryManagementArch;

/// The registers of a user program: what `user_step` works on.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct UserRegs {
    pub pc: usize,
    pub sp: usize,
    pub tls: usize,
    /// The number of the system call the program made.
    pub nr: usize,
    /// Its arguments.
    pub args: [usize; 6],
    /// Its results; Linux system calls use the first.
    pub ret: [usize; 4],
}

extern "Rust" {
    // Boot.
    pub(super) fn kern_miri_cmdline(len: *mut usize) -> usize;
    pub(super) fn kern_miri_memory_map_len() -> usize;
    pub(super) fn kern_miri_memory_map_entry(
        index: usize,
        base: *mut usize,
        len: *mut usize,
        kind: *mut u32,
    ) -> bool;
    pub(super) fn kern_miri_device_entry(
        index: usize,
        base: *mut usize,
        len: *mut usize,
        line: *mut u32,
        flags: *mut u32,
    ) -> bool;

    // CPUs.
    fn kern_miri_current_cpu() -> usize;
    fn kern_miri_cpu_count() -> usize;
    fn kern_miri_cpu_stop() -> !;
    pub(super) fn kern_miri_start_cpu(
        cpu: usize,
        func: fn(usize),
        arg: usize,
        stack_end: usize,
        stack_size: usize,
    );

    // Contexts.
    pub(super) fn kern_miri_context_create(
        func: fn(usize),
        arg: usize,
        stack_end: usize,
        stack_size: usize,
    ) -> usize;
    pub(super) fn kern_miri_context_switch(context: usize);
    pub(super) fn kern_miri_user_step(ctx: usize, regs: *mut UserRegs, out: *mut usize) -> usize;

    // Interrupts and time.
    fn kern_miri_irq_enable();
    fn kern_miri_irq_disable();
    fn kern_miri_irq_is_enabled() -> bool;
    fn kern_miri_wait_for_interrupt(enable_irq: bool);
    pub(super) fn kern_miri_register_irq_entry(entry: fn(kind: u32, line: u32));
    fn kern_miri_ipi_send(cpu: usize);
    fn kern_miri_irq_line_set_target(line: u32, cpu: usize);
    fn kern_miri_irq_line_set_masked(line: u32, masked: bool);
    fn kern_miri_irq_line_ack(line: u32);
    fn kern_miri_time_now() -> u64;
    fn kern_miri_timer_set(deadline: u64);

    // Output and the end.
    fn kern_miri_console_write(ptr: *const u8, len: usize);
    fn kern_miri_power_off(code: u32) -> !;

    // Page tables and accesses that may fault.
    pub(super) fn kern_miri_get_root_page_table() -> usize;
    pub(super) fn kern_miri_set_root_page_table(paddr: usize);
    pub(super) fn kern_miri_tlb_flush_addr(vaddr: usize);
    pub(super) fn kern_miri_tlb_flush_all(global: bool);
    pub(super) fn kern_miri_copy(
        dst: *mut u8,
        src: *const u8,
        len: usize,
        fault: *mut [usize; 2],
    ) -> usize;
    pub(super) fn kern_miri_fill(
        dst: *mut u8,
        byte: u8,
        len: usize,
        fault: *mut [usize; 2],
    ) -> usize;
    pub(super) fn kern_miri_atomic_load_u32(ptr: *const u32, fault: *mut [usize; 2]) -> u32;
    pub(super) fn kern_miri_atomic_cmpxchg_u32(
        ptr: *mut u32,
        expected: u32,
        new: u32,
        fault: *mut [usize; 2],
    ) -> u32;

    // Bookkeeping.
    fn kern_miri_alloc_pages(paddr: usize, page_count: usize);
    fn kern_miri_dealloc_pages(paddr: usize, page_count: usize);
    fn kern_miri_pool_born(ptr: *mut u8, size: usize, align: usize);
    fn kern_miri_pool_died(ptr: *mut u8, size: usize);
    fn kern_miri_vmap_born(ptr: *mut u8, size: usize) -> *mut u8;
    fn kern_miri_vmap_died(ptr: *mut u8);
    fn kern_miri_object_born(ptr: *mut u8, size: usize, align: usize) -> *mut u8;
    fn kern_miri_object_died_layout(ptr: *mut u8, size: usize, align: usize) -> *mut u8;
    fn kern_miri_dma_map(daddr: usize, ptr: *mut u8, len: usize, dir: usize);
    fn kern_miri_dma_unmap(daddr: usize, len: usize);
}

/// The number of the CPU that runs this.
#[inline]
pub(crate) fn current_cpu() -> usize {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_current_cpu() }
}

/// The number of CPUs; they are numbered from 0.
pub(crate) fn cpu_count() -> usize {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_cpu_count() }
}

/// Stops this CPU for good: no interrupt wakes it.
pub(crate) fn cpu_stop() -> ! {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_cpu_stop() }
}

#[inline]
pub(crate) fn irq_enable() {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_irq_enable() }
}

#[inline]
pub(crate) fn irq_disable() {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_irq_disable() }
}

#[inline]
pub(crate) fn irq_is_enabled() -> bool {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_irq_is_enabled() }
}

/// Enables interrupts and halts this CPU in one step, until an interrupt for
/// it comes; the interrupt is delivered before this returns.
pub(crate) fn enable_irq_and_wait() {
    // SAFETY: not called in an interrupt handler (the idle loop).
    unsafe { kern_miri_wait_for_interrupt(true) }
}

/// Interrupts CPU `cpu`. What for is in the port's own message bits
/// (`interrupt/ipi.rs`): the machine has one kind of inter-processor
/// interrupt.
pub(crate) fn ipi_send(cpu: usize) {
    // SAFETY: `cpu` is a CPU of the machine.
    unsafe { kern_miri_ipi_send(cpu) }
}

pub(crate) fn irq_line_set_target(line: u32, cpu: usize) {
    // SAFETY: `cpu` is a CPU of the machine.
    unsafe { kern_miri_irq_line_set_target(line, cpu) }
}

pub(crate) fn irq_line_set_masked(line: u32, masked: bool) {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_irq_line_set_masked(line, masked) }
}

/// The handling of device line `line` is over: it may interrupt again.
pub(crate) fn irq_line_ack(line: u32) {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_irq_line_ack(line) }
}

/// Nanoseconds since the machine started, the same on every CPU.
#[inline]
pub(crate) fn time_now() -> u64 {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_time_now() }
}

/// Sets this CPU's timer to the time `deadline`; `u64::MAX` turns it off. Its
/// interrupt stays pending from then until the timer is set again.
pub(crate) fn timer_set(deadline: u64) {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_timer_set(deadline) }
}

/// Writes `bytes` to the machine's console.
pub(crate) fn console_write(bytes: &[u8]) {
    // SAFETY: the pointer and the length are those of a slice.
    unsafe { kern_miri_console_write(bytes.as_ptr(), bytes.len()) }
}

/// Turns the machine off; `code` is what KMiri exits with (0: no failure).
pub(crate) fn power_off(code: u32) -> ! {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_power_off(code) }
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
        kern_miri_pool_died(
            vaddr as *mut u8,
            page_count * crate::arch::MMArch::PAGE_SIZE,
        );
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

/// DMA bookkeeping: the kernel hands the `len` bytes at `ptr`, which devices
/// see at `daddr` (the physical address: there is no address translation for
/// devices), to devices (`dma_map`), and takes them back (`dma_unmap`, with the
/// same `daddr` and `len`). The calls are where the virtio HAL hands memory to
/// a device and takes it back (`driver/virtio/virtio_impl.rs`). A device access
/// to memory that is not handed to devices, or against the direction, is
/// reported.
pub(crate) fn dma_map(
    daddr: usize,
    ptr: *mut u8,
    len: usize,
    direction: crate::mm::dma::DmaDirection,
) {
    use crate::mm::dma::DmaDirection;
    // KMiri's directions: 0 the device reads, 1 it writes, 2 both.
    let direction = match direction {
        DmaDirection::ToDevice => 0,
        DmaDirection::FromDevice => 1,
        DmaDirection::Bidirectional => 2,
    };
    unsafe { kern_miri_dma_map(daddr, ptr, len, direction) };
}

/// See [`dma_map`].
pub(crate) fn dma_unmap(daddr: usize, len: usize) {
    unsafe { kern_miri_dma_unmap(daddr, len) };
}
