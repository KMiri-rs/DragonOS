//! The KMiri port of the x86_64 CPU.
//!
//! Under KMiri the CPU is the interpreter: the instructions DragonOS issues
//! through `asm!` are replaced here by the KMiri primitives that model them.
//! Each function names the instruction it stands for; nothing else of the
//! kernel changes behaviour under `cfg(miri)`.
use crate::mm::MemoryManagementArch;

extern "Rust" {
    fn kern_miri_alloc_pages(paddr: usize, page_count: usize);
    fn kern_miri_dealloc_pages(paddr: usize, page_count: usize);
    fn kern_miri_pool_born(ptr: *mut u8, size: usize, align: usize);
    fn kern_miri_pool_died(ptr: *mut u8);
    fn kern_miri_pool_part_died(ptr: *mut u8, size: usize);
    fn kern_miri_object_born(ptr: *mut u8, size: usize, align: usize) -> *mut u8;
    fn kern_miri_object_died_layout(ptr: *mut u8, size: usize, align: usize) -> *mut u8;
    fn kern_miri_irq_is_enabled() -> bool;
    fn kern_miri_irq_disable();
    fn kern_miri_irq_enable();
    /// Makes `entry(vector)` what an interrupt of the CPU calls.
    pub(crate) fn kern_miri_register_irq_entry(entry: extern "Rust" fn(u8));
    /// Creates a KMiri thread that starts at `func(arg)` on the stack
    /// `stack_end - stack_size..stack_end`, and returns its id.
    pub(crate) fn miri_create_new_thread(
        func: fn(usize),
        arg: usize,
        stack_end: usize,
        stack_size: usize,
    ) -> usize;
    /// Suspends the current KMiri thread and resumes `thread` on this CPU.
    pub(crate) fn miri_switch_to(thread: usize);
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
    /// Turns interrupts on and halts the CPU until one is pending.
    fn kern_miri_halt();
}

/// RFLAGS.IF.
const RFLAGS_IF: usize = 1 << 9;

/// `sti; hlt`: interrupts are on, and the CPU halts until one is pending.
pub fn enable_and_hlt() {
    // SAFETY: the primitive touches no memory of the kernel.
    unsafe { kern_miri_halt() }
}

/// `pushfq; pop`: of RFLAGS only IF is modelled (bit 1 always reads as 1).
#[inline]
pub fn read_rflags() -> usize {
    // SAFETY: the KMiri primitive has no preconditions.
    let enabled = unsafe { kern_miri_irq_is_enabled() };
    0x2 | if enabled { RFLAGS_IF } else { 0 }
}

/// `push; popfq`: restores IF from `rflags`.
#[inline]
pub fn write_rflags(rflags: usize) {
    if rflags & RFLAGS_IF != 0 {
        sti()
    } else {
        cli()
    }
}

/// `cli`.
#[inline]
pub fn cli() {
    // SAFETY: the KMiri primitive has no preconditions.
    unsafe { kern_miri_irq_disable() }
}

/// `sti`.
#[inline]
pub fn sti() {
    // SAFETY: the KMiri primitive has no preconditions.
    unsafe { kern_miri_irq_enable() }
}

/// `mov rsp`: an address in the current frame. KMiri places a thread's locals
/// inside the stack range it was created with, so this lies in the current
/// kernel stack just as RSP does.
#[inline(never)]
pub fn rsp() -> usize {
    let marker = 0u8;
    core::hint::black_box(core::ptr::addr_of!(marker)) as usize
}

/// The x87/SSE registers of each CPU, as the 512-byte FXSAVE image: the
/// kernel is built without floating point, and the user program is a script
/// (`kern_miri_user_step`), so only `fxsave`/`fxrstor` reach them, and what
/// they model is the memory those instructions read and write. They start in
/// the state `fninit` + `ldmxcsr 0x1f80` leaves (FCW 0x37f, MXCSR 0x1f80).
mod fpu_regs {
    use core::cell::UnsafeCell;

    use crate::mm::percpu::PerCpu;

    pub(super) struct FpuRegs(UnsafeCell<[[u8; 512]; PerCpu::MAX_CPU_NUM as usize]>);
    // SAFETY: each CPU touches only its own image, with interrupts as the
    // instructions themselves are: not interruptible.
    unsafe impl Sync for FpuRegs {}

    const fn reset() -> [u8; 512] {
        let mut r = [0u8; 512];
        r[0] = 0x7f;
        r[1] = 0x03;
        r[24] = 0x80;
        r[25] = 0x1f;
        r
    }
    pub(super) static FPU_REGS: FpuRegs =
        FpuRegs(UnsafeCell::new([reset(); PerCpu::MAX_CPU_NUM as usize]));

    pub(super) fn this_cpu() -> *mut [u8; 512] {
        extern "Rust" {
            fn kern_miri_current_cpu() -> usize;
        }
        // SAFETY: the KMiri primitive has no preconditions.
        let cpu = unsafe { kern_miri_current_cpu() };
        // SAFETY: in bounds: KMiri has at most `MAX_CPU_NUM` CPUs.
        unsafe { (FPU_REGS.0.get() as *mut [u8; 512]).add(cpu) }
    }
}

/// `fxsave64 [area]`: writes the 512-byte image to `area`.
///
/// # Safety
/// `area` is valid for 512 bytes of writes.
pub unsafe fn fxsave(area: *mut u8) {
    core::ptr::copy_nonoverlapping(fpu_regs::this_cpu() as *const u8, area, 512);
}

/// `fxrstor64 [area]`: loads the 512-byte image from `area`.
///
/// # Safety
/// `area` is valid for 512 bytes of reads.
pub unsafe fn fxrstor(area: *const u8) {
    core::ptr::copy_nonoverlapping(area, fpu_regs::this_cpu() as *mut u8, 512);
}

/// `fnstcw`/`fnstsw`: the x87 control and status words.
pub fn x87_control_status() -> (u16, u16) {
    // SAFETY: the image of this CPU is only used by it.
    let r = unsafe { &*fpu_regs::this_cpu() };
    (u16::from_le_bytes([r[0], r[1]]), u16::from_le_bytes([r[2], r[3]]))
}

/// `stmxcsr`.
pub fn mxcsr() -> u32 {
    // SAFETY: the image of this CPU is only used by it.
    let r = unsafe { &*fpu_regs::this_cpu() };
    u32::from_le_bytes([r[24], r[25], r[26], r[27]])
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
        // Not `kern_miri_pool_died`: the allocator takes a block back in parts
        // (eight pages page by page), and several blocks at once.
        kern_miri_pool_part_died(vaddr as *mut u8, page_count * crate::arch::MMArch::PAGE_SIZE);
        kern_miri_dealloc_pages(paddr, page_count);
    }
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
