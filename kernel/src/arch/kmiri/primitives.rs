//! KMiri's primitives: the machine as the port layer sees it.
//!
//! The machine KMiri gives a kernel has no processor of its own: memory, page
//! tables, contexts, one timer per CPU, inter-processor interrupts, numbered
//! device interrupt lines and virtio-mmio devices. Everything in this
//! directory is written on these functions; the names say what they do on
//! that machine. The frame, block, object and DMA primitives are called
//! directly by the allocators and the virtio HAL.

/// Where a user program goes on. The kernel sets it, and `user_step` moves it on.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct UserPosition {
    pub pc: usize,
    pub sp: usize,
    pub tls: usize,
    /// What the kernel hands to the program: the result of a system call (the
    /// first), or the arguments of a signal handler.
    pub values: [usize; 4],
}

/// Why a user program entered the kernel. `user_step` sets all of it.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct UserEntry {
    pub kind: usize,
    /// What the kind tells; the words that it does not use are 0.
    pub words: [usize; 7],
}

impl UserEntry {
    /// A system call: its number and its arguments.
    pub const SYSCALL: usize = 0;
    /// A page fault: the address, whether the access was a write, and whether
    /// the page was present.
    pub const PAGE_FAULT: usize = 1;
    /// An interrupt: the arguments that `irq_entry` gets for one of kernel code.
    pub const INTERRUPT: usize = 2;
}

extern "Rust" {
    // CPUs.
    fn kern_miri_current_cpu() -> usize;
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
    pub(super) fn kern_miri_user_step(ctx: usize, pos: *mut UserPosition, why: *mut UserEntry);

    // Interrupts and time.
    fn kern_miri_irq_enable();
    fn kern_miri_irq_disable();
    fn kern_miri_irq_is_enabled() -> bool;
    fn kern_miri_wait_for_interrupt(enable_irq: bool);
    pub(super) fn kern_miri_register_irq_entry(entry: fn(kind: u32, line: u32));
    fn kern_miri_ipi_send(cpu: usize);
    fn kern_miri_irq_line_set_masked(line: u32, masked: bool);
    fn kern_miri_irq_line_ack(line: u32);
    fn kern_miri_time_now() -> u64;
    fn kern_miri_timer_set(deadline: u64);

    // Output and the end.
    fn kern_miri_power_off(code: u32) -> !;

    // Memory handed out by the kernel or shared with a device.
    pub(crate) fn kern_miri_alloc_pages(paddr: usize, page_count: usize);
    pub(crate) fn kern_miri_dealloc_pages(paddr: usize, page_count: usize);
    pub(crate) fn kern_miri_pool_born(ptr: *mut u8, size: usize, align: usize);
    pub(crate) fn kern_miri_pool_died(ptr: *mut u8, size: usize);
    pub(crate) fn kern_miri_object_born(ptr: *mut u8, size: usize, align: usize) -> *mut u8;
    pub(crate) fn kern_miri_object_died(ptr: *mut u8, size: usize, align: usize) -> *mut u8;
    pub(crate) fn kern_miri_dma_map(daddr: usize, ptr: *mut u8, len: usize, dir: usize);
    pub(crate) fn kern_miri_dma_unmap(daddr: usize, len: usize);

    // Page tables and accesses that may fault.
    pub(super) fn kern_miri_set_root_page_table(paddr: usize);
    pub(super) fn kern_miri_tlb_flush_addr(vaddr: usize);
    pub(super) fn kern_miri_tlb_flush_all(global: bool);
    pub(super) fn kern_miri_copy(
        dst: *mut u8,
        src: *const u8,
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
}

/// The number of the CPU that runs this.
#[inline]
pub(crate) fn current_cpu() -> usize {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_current_cpu() }
}

/// The number of CPUs; they are numbered from 0.
pub(crate) fn cpu_count() -> usize {
    super::init::boot::BootInfo::get().cpus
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
    super::init::boot::BootInfo::print(bytes)
}

/// Turns the machine off; `code` is what KMiri exits with (0: no failure).
pub(crate) fn power_off(code: u32) -> ! {
    // SAFETY: the primitive has no preconditions.
    unsafe { kern_miri_power_off(code) }
}
