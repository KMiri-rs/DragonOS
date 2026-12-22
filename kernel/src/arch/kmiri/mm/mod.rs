//! Memory: the address space, the kernel's page table and the page allocator.
mod bump;
pub(super) mod fault;
pub(super) mod page_table;
pub(crate) mod user_access;

use alloc::sync::Arc;
use core::{
    ops::Range,
    sync::atomic::{compiler_fence, AtomicBool, AtomicUsize, Ordering},
};

use log::{debug, info};
use system_error::SystemError;

use super::primitives::{
    current_cpu, irq_disable, irq_enable, irq_is_enabled, kern_miri_set_root_page_table,
    kern_miri_tlb_flush_addr, kern_miri_tlb_flush_all,
};
use crate::{
    arch::MMArch,
    init::boot::boot_callbacks,
    libs::{
        align::page_align_up, lib_ui::screen_manager::scm_disable_put_to_window, spinlock::SpinLock,
    },
    mm::{
        allocator::{
            buddy::BuddyAllocator,
            bump::BumpAllocator,
            page_frame::{
                FrameAllocationRequest, FrameAllocator, FramePlacement, PageFrameCount,
                PageFrameUsage,
            },
        },
        kernel_mapper::KernelMapper,
        memblock::mem_block_manager,
        page::{EntryFlags, PageEntry, PageTable, PAGE_1G_SHIFT},
        percpu::PerCpu,
        ucontext::LockedVMA,
        MemoryManagementArch, PageTableKind, PhysAddr, VirtAddr, VmFlags,
    },
};

pub type PageMapper = crate::mm::page::PageMapper<KmiriMMArch, LockedFrameAllocator>;

static INNER_ALLOCATOR: SpinLock<Option<BuddyAllocator<MMArch>>> = SpinLock::new(None);

/// The root of the first kernel page table, which `allocator_init` makes.
static INITIAL_PAGE_TABLE: AtomicUsize = AtomicUsize::new(0);

/// The root of the page table of each CPU, which natively a register holds.
static ROOTS: [AtomicUsize; PerCpu::MAX_CPU_NUM as usize] =
    [const { AtomicUsize::new(0) }; PerCpu::MAX_CPU_NUM as usize];

/// The CPU `cpu` starts with the page table at `root`.
pub(super) fn init_root(cpu: usize, root: usize) {
    ROOTS[cpu].store(root, Ordering::Relaxed);
}

/// 内存管理架构结构体
#[derive(Debug, Clone, Copy, Hash)]
pub struct KmiriMMArch;

impl MemoryManagementArch for KmiriMMArch {
    const PAGE_FAULT_ENABLED: bool = true;
    const PAGE_SHIFT: usize = page_table::PAGE_SHIFT;
    const PAGE_ENTRY_SHIFT: usize = page_table::INDEX_BITS;
    const PAGE_LEVELS: usize = 4;
    const ENTRY_ADDRESS_SHIFT: usize = page_table::PHYSICAL_BITS;

    const ENTRY_FLAG_DEFAULT_PAGE: usize = Self::ENTRY_FLAG_PRESENT;
    const ENTRY_FLAG_DEFAULT_TABLE: usize = Self::ENTRY_FLAG_PRESENT;
    const ENTRY_FLAG_PRESENT: usize = page_table::PRESENT as usize;
    const ENTRY_FLAG_READONLY: usize = 0;
    const ENTRY_FLAG_WRITEABLE: usize = page_table::WRITABLE as usize;
    const ENTRY_FLAG_READWRITE: usize = Self::ENTRY_FLAG_WRITEABLE;
    const ENTRY_FLAG_USER: usize = page_table::USER as usize;
    const ENTRY_FLAG_WRITE_THROUGH: usize = page_table::WRITE_THROUGH as usize;
    const ENTRY_FLAG_CACHE_DISABLE: usize = page_table::CACHE_DISABLE as usize;
    const ENTRY_FLAG_NO_EXEC: usize = page_table::NO_EXECUTE as usize;
    /// 不存在EXEC标志位，只有NO_EXEC标志位
    const ENTRY_FLAG_EXEC: usize = 0;
    const ENTRY_FLAG_ACCESSED: usize = page_table::ACCESSED as usize;
    const ENTRY_FLAG_DIRTY: usize = page_table::DIRTY as usize;
    const ENTRY_FLAG_HUGE_PAGE: usize = page_table::LARGE as usize;
    const ENTRY_FLAG_GLOBAL: usize = page_table::GLOBAL as usize;

    #[inline(always)]
    fn entry_is_leaf(level: usize, flags: usize) -> bool {
        page_table::is_leaf(level, flags as u64)
    }

    /// 物理地址与虚拟地址的偏移量
    /// 0xffff_8000_0000_0000
    const PHYS_OFFSET: usize = Self::PAGE_NEGATIVE_MASK + (Self::PAGE_ADDRESS_SIZE >> 1);
    const KERNEL_LINK_OFFSET: usize = 0x100000;

    const USER_END_VADDR: VirtAddr =
        VirtAddr::new((Self::PAGE_ADDRESS_SIZE >> 1) - Self::PAGE_SIZE);
    const USER_BRK_START: VirtAddr = VirtAddr::new(0x700000000000);
    const USER_STACK_START: VirtAddr = VirtAddr::new(0x6ffff0a00000);

    const FIXMAP_START_VADDR: VirtAddr = VirtAddr::new(0xffffb00000000000);
    /// 设置FIXMAP区域大小为16M
    const FIXMAP_SIZE: usize = 256 * 4096 * 16;
    const FIXMAP_RESERVED_TOP_PAGES: usize = 2;

    const MMIO_BASE: VirtAddr = VirtAddr::new(0xffffa10000000000);
    const MMIO_SIZE: usize = 1 << PAGE_1G_SHIFT;

    /// 获取物理内存区域
    unsafe fn init() {
        boot_callbacks()
            .early_init_memory_blocks()
            .expect("init memory area failed");

        // 初始化内存管理器
        unsafe { allocator_init() };
    }

    /// 刷新TLB中，关于指定虚拟地址的条目
    unsafe fn invalidate_page(address: VirtAddr) {
        compiler_fence(Ordering::SeqCst);
        kern_miri_tlb_flush_addr(address.data());
        compiler_fence(Ordering::SeqCst);
    }

    /// 刷新TLB中，所有的条目
    unsafe fn invalidate_all() {
        compiler_fence(Ordering::SeqCst);
        kern_miri_tlb_flush_all(false);
        compiler_fence(Ordering::SeqCst);
    }

    /// 获取顶级页表的物理地址
    unsafe fn table(table_kind: PageTableKind) -> PhysAddr {
        match table_kind {
            PageTableKind::Kernel | PageTableKind::User => {
                PhysAddr::new(ROOTS[current_cpu()].load(Ordering::Relaxed))
            }
            _ => todo!("Unsupported table kind: {:?}", table_kind),
        }
    }

    /// 设置顶级页表的物理地址到处理器中
    unsafe fn set_table(_table_kind: PageTableKind, table: PhysAddr) {
        compiler_fence(Ordering::SeqCst);
        // An interrupt handler must not see `ROOTS` and the CPU disagree.
        let irq_enabled = irq_is_enabled();
        irq_disable();
        kern_miri_set_root_page_table(table.data());
        ROOTS[current_cpu()].store(table.data(), Ordering::Relaxed);
        if irq_enabled {
            irq_enable();
        }
        kern_miri_tlb_flush_all(false);
        compiler_fence(Ordering::SeqCst);
    }

    /// 判断虚拟地址是否合法
    fn virt_is_valid(virt: VirtAddr) -> bool {
        canonicalize(virt.data()) == virt.data()
    }

    /// 获取内存管理初始化时，创建的第一个内核页表的地址
    fn initial_page_table() -> PhysAddr {
        PhysAddr::new(INITIAL_PAGE_TABLE.load(Ordering::Acquire))
    }

    /// 创建新的顶层页表
    ///
    /// 该函数会创建页表并复制内核的映射到新的页表中
    fn setup_new_usermapper(
        account: Option<&Arc<crate::cgroup::memory::object::ObjectAccount>>,
    ) -> Result<crate::mm::ucontext::UserMapper, crate::mm::allocation::MemoryAllocationError> {
        let mapper = unsafe { PageMapper::create_user(account)? }.ok_or(SystemError::ENOMEM)?;
        unsafe {
            let current = KernelMapper::lock();
            copy_kernel_root_slots(&current.table(), &mapper.table());
        }
        Ok(crate::mm::ucontext::UserMapper::new(mapper))
    }

    const PAGE_KERNEL_INDEX: usize = Self::PAGE_ENTRY_NUM / 2;

    const ENTRY_ADDRESS_MASK: usize = page_table::ADDRESS_MASK as usize;

    unsafe fn phys_2_virt(phys: PhysAddr) -> Option<VirtAddr> {
        let virt = VirtAddr::new(phys.data().checked_add(Self::PHYS_OFFSET)?);
        (!crate::mm::vmalloc::contains(virt)).then_some(virt)
    }

    unsafe fn virt_2_phys(virt: VirtAddr) -> Option<PhysAddr> {
        if crate::mm::vmalloc::contains(virt) {
            return None;
        }
        virt.data()
            .checked_sub(Self::PHYS_OFFSET)
            .map(PhysAddr::new)
    }

    #[inline(always)]
    fn make_entry(paddr: PhysAddr, page_flags: usize) -> usize {
        return paddr.data() | page_flags;
    }

    /// There are no protection keys.
    fn vma_access_permitted(
        _vma: Arc<LockedVMA>,
        _write: bool,
        _execute: bool,
        _foreign: bool,
    ) -> bool {
        true
    }

    const PROTECTION_MAP: [EntryFlags<MMArch>; 16] = protection_map();

    // PROT_NONE must fault even for supervisor reads. GLOBAL aliases the
    // software PROTNONE bit while PRESENT is clear.
    const PAGE_NONE: usize = Self::ENTRY_FLAG_ACCESSED | Self::ENTRY_FLAG_GLOBAL;

    const PAGE_READONLY_EXEC: usize =
        Self::ENTRY_FLAG_PRESENT | Self::ENTRY_FLAG_USER | Self::ENTRY_FLAG_ACCESSED;
    const PAGE_READONLY: usize = Self::PAGE_READONLY_EXEC | Self::ENTRY_FLAG_NO_EXEC;
    const PAGE_COPY_EXEC: usize = Self::PAGE_READONLY_EXEC;
    const PAGE_COPY_NOEXEC: usize = Self::PAGE_READONLY;
    const PAGE_COPY: usize = Self::PAGE_READONLY;
    const PAGE_SHARED_EXEC: usize = Self::PAGE_READONLY_EXEC | Self::ENTRY_FLAG_READWRITE;
    const PAGE_SHARED: usize = Self::PAGE_READONLY | Self::ENTRY_FLAG_READWRITE;

    const PAGE_READ: usize = 0;
    const PAGE_READ_EXEC: usize = 0;
    const PAGE_WRITE: usize = 0;
    const PAGE_WRITE_EXEC: usize = 0;
    const PAGE_EXEC: usize = 0;

    // The kernel's writes always respect the pages' write protection.
    fn enable_kernel_wp() {}

    fn disable_kernel_wp() {}

    unsafe fn copy_with_exception_table(dst: *mut u8, src: *const u8, len: usize) -> usize {
        user_access::copy(dst, src, len)
    }

    unsafe fn memset_with_exception_table(dst: *mut u8, value: u8, len: usize) -> usize {
        user_access::fill(dst, value, len)
    }
}

/// 获取保护标志的映射表
///
/// ## 返回值
/// - `[usize; 16]`: 长度为16的映射表
const fn protection_map() -> [EntryFlags<MMArch>; 16] {
    const READ: usize = VmFlags::VM_READ.bits();
    const WRITE: usize = VmFlags::VM_WRITE.bits();
    const EXEC: usize = VmFlags::VM_EXEC.bits();
    const SHARED: usize = VmFlags::VM_SHARED.bits();

    let mut map = [unsafe { EntryFlags::from_data(0) }; 16];
    let mut access = 0;
    while access < map.len() {
        let writable = access & WRITE != 0 && access & SHARED != 0;
        let exec = access & EXEC != 0;
        let flags = if access & (READ | WRITE | EXEC) == 0 {
            MMArch::PAGE_NONE
        } else {
            match (writable, exec) {
                (true, true) => MMArch::PAGE_SHARED_EXEC,
                (true, false) => MMArch::PAGE_SHARED,
                (false, true) => MMArch::PAGE_READONLY_EXEC,
                (false, false) => MMArch::PAGE_READONLY,
            }
        };
        map[access] = unsafe { EntryFlags::from_data(flags) };
        access += 1;
    }
    map
}

impl KmiriMMArch {
    /// Whether the page tables have no flag that forbids execution. They have.
    pub const fn is_xd_reserved() -> bool {
        false
    }
}

const fn kernel_root_slots() -> Range<usize> {
    MMArch::PAGE_KERNEL_INDEX..MMArch::PAGE_ENTRY_NUM
}

/// Every address space has the kernel's half of the address space.
unsafe fn copy_kernel_root_slots(source: &PageTable<MMArch>, target: &PageTable<MMArch>) {
    for slot in kernel_root_slots() {
        let entry = source.entry(slot).expect("valid source kernel root slot");
        target
            .set_entry(slot, entry)
            .expect("valid target kernel root slot");
    }
}

/// `va` with the bits above those that the page tables translate equal to the
/// highest of those.
const fn canonicalize(va: usize) -> usize {
    let shift = usize::BITS as usize - MMArch::PAGE_ADDRESS_SHIFT;
    (((va << shift) as isize) >> shift) as usize
}

const fn root_slot_base(index: usize) -> VirtAddr {
    assert!(index < MMArch::PAGE_ENTRY_NUM);
    let shift = MMArch::PAGE_ADDRESS_SHIFT - MMArch::PAGE_ENTRY_SHIFT;
    VirtAddr::new(canonicalize(index << shift))
}

/// Makes the kernel's page table, with all memory in the linear mapping, and
/// the page allocator.
unsafe fn allocator_init() {
    extern "C" {
        /// The end of the memory in which KMiri placed the kernel's image.
        fn __kernel_end();
    }

    // The image is in the linear mapping, at the start of the memory.
    let image_end = VirtAddr::new(page_align_up(__kernel_end as usize));
    let phy_offset = unsafe { MMArch::virt_2_phys(image_end) }.unwrap();

    mem_block_manager()
        .reserve_block(PhysAddr::new(0), phy_offset.data())
        .expect("Failed to reserve block");
    let mut bump_allocator = BumpAllocator::<MMArch>::new(phy_offset.data());
    debug!(
        "BumpAllocator created, offset={:?}",
        bump_allocator.offset()
    );

    let new_page_table: PhysAddr;
    // 使用bump分配器，把所有的内存页都映射到页表
    {
        // 用bump allocator创建新的页表
        let mut mapper: crate::mm::page::PageMapper<MMArch, &mut BumpAllocator<MMArch>> =
            crate::mm::page::PageMapper::<MMArch, _>::create(
                PageTableKind::Kernel,
                &mut bump_allocator,
            )
            .expect("Failed to create page mapper");
        new_page_table = mapper.table().phys();
        debug!("PageMapper created");

        let total_num = mem_block_manager().total_initial_memory_regions();
        for i in 0..total_num {
            let area = mem_block_manager().get_initial_memory_region(i).unwrap();
            for i in 0..area.size.div_ceil(MMArch::PAGE_SIZE) {
                let paddr = area.base.add(i * MMArch::PAGE_SIZE);
                let vaddr = unsafe { MMArch::phys_2_virt(paddr) }.unwrap();
                let flags = kernel_page_flags::<MMArch>(vaddr);

                let flusher = mapper
                    .map_phys(vaddr, paddr, flags)
                    .expect("Failed to map frame");
                // 暂时不刷新TLB
                flusher.ignore();
            }
        }

        // User roots copy the kernel's root entries once. Fix the tables they
        // refer to before publishing this root, so later device mappings in
        // high physical-address slots are visible in every address space.
        // These at most 256 bootstrap pages are permanent, not device-owned;
        // no leaf mappings are installed for RAM holes or device memory here.
        for index in kernel_root_slots() {
            mapper
                .prepare_kernel_subtree(root_slot_base(index), MMArch::PAGE_LEVELS - 2)
                .expect("Failed to prepare shared kernel page-table subtree");
        }
    }

    INITIAL_PAGE_TABLE.store(new_page_table.data(), Ordering::Release);
    debug!(
        "After mapping all physical memory, DragonOS used: {} KB",
        bump_allocator.offset() / 1024
    );

    // 初始化buddy_allocator
    let buddy_allocator = unsafe { BuddyAllocator::<MMArch>::new(bump_allocator).unwrap() };
    // 设置全局的页帧分配器
    unsafe { set_inner_allocator(buddy_allocator) };
    info!("Successfully initialized buddy allocator");
    // 关闭显示输出
    scm_disable_put_to_window();

    // make the new page table current
    {
        let mut binding = INNER_ALLOCATOR.lock();
        let mut allocator_guard = binding.as_mut().unwrap();
        debug!("To enable new page table.");
        compiler_fence(Ordering::SeqCst);
        let mapper = crate::mm::page::PageMapper::<MMArch, _>::new(
            PageTableKind::Kernel,
            new_page_table,
            &mut allocator_guard,
        );
        compiler_fence(Ordering::SeqCst);
        mapper.make_current();
        compiler_fence(Ordering::SeqCst);
    }
    debug!("Successfully enabled new page table");
}

/// 全局的页帧分配器
#[derive(Debug, Clone, Copy, Hash)]
pub struct LockedFrameAllocator;

impl LockedFrameAllocator {
    /// Run a short allocator operation; never retain this guard across migration.
    pub(crate) fn with_buddy<T>(
        operation: impl FnOnce(&mut BuddyAllocator<MMArch>) -> T,
    ) -> Option<T> {
        INNER_ALLOCATOR.lock_irqsave().as_mut().map(operation)
    }

    /// Relocation must not start reclaim or retry through the OOM victim path.
    pub(crate) unsafe fn allocate_migration_target_no_reclaim() -> Option<PhysAddr> {
        let request =
            FrameAllocationRequest::kernel(PageFrameCount::ONE, PhysAddr::new(usize::MAX))
                .with_placement(FramePlacement::Movable);
        Self::with_buddy(|buddy| {
            buddy.allocate_admitted(request, crate::mm::allocator::reserve::ReserveLevel::Kernel)
        })
        .flatten()
        .map(|(physical, _)| physical)
    }

    pub(crate) fn diagnostic_snapshot() -> Option<crate::mm::allocator::buddy::BuddySnapshot> {
        INNER_ALLOCATOR
            .lock_irqsave()
            .as_ref()
            .map(BuddyAllocator::diagnostic_snapshot)
    }

    pub(crate) fn pressure_snapshot() -> crate::mm::allocator::watermark::ZonePressureSnapshot {
        Self::with_buddy(|buddy| buddy.pressure_snapshot()).unwrap_or_default()
    }
}

impl FrameAllocator for LockedFrameAllocator {
    unsafe fn allocate_request(
        &mut self,
        request: FrameAllocationRequest,
    ) -> Option<(PhysAddr, PageFrameCount)> {
        let request = request.normalized()?;
        let level = request.reserve_level();
        let allocation =
            Self::with_buddy(|buddy| buddy.allocate_admitted(request, level)).flatten();
        if request.count.data() > 1 && level == crate::mm::allocator::reserve::ReserveLevel::Kernel
        {
            if let Some((physical, count)) = allocation {
                crate::mm::compaction::background::observe_allocation(
                    count,
                    request.max_phys_addr,
                    physical,
                );
            }
        }
        allocation
    }

    unsafe fn allocate(&mut self, count: PageFrameCount) -> Option<(PhysAddr, PageFrameCount)> {
        self.allocate_request(FrameAllocationRequest::kernel(
            count,
            PhysAddr::new(usize::MAX),
        ))
    }

    unsafe fn allocate_below(
        &mut self,
        count: PageFrameCount,
        max_phys_addr: PhysAddr,
    ) -> Option<(PhysAddr, PageFrameCount)> {
        self.allocate_request(FrameAllocationRequest::kernel(count, max_phys_addr))
    }

    unsafe fn free(&mut self, address: PhysAddr, count: PageFrameCount) {
        assert!(count.data().is_power_of_two());
        if let Some(ref mut allocator) = *INNER_ALLOCATOR.lock_irqsave() {
            return allocator.free(address, count);
        }
    }

    unsafe fn usage(&self) -> PageFrameUsage {
        if let Some(ref mut allocator) = *INNER_ALLOCATOR.lock_irqsave() {
            return allocator.usage();
        } else {
            panic!("usage error");
        }
    }
}

/// 获取内核地址默认的页面标志
///
/// The image has no machine code, and KMiri itself checks that nothing writes
/// immutable statics: all of the linear mapping is alike.
pub unsafe fn kernel_page_flags<A: MemoryManagementArch>(_virt: VirtAddr) -> EntryFlags<A> {
    EntryFlags::new().set_write(true).set_execute(true)
}

unsafe fn set_inner_allocator(allocator: BuddyAllocator<MMArch>) {
    static FLAG: AtomicBool = AtomicBool::new(false);
    if FLAG
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        panic!("Cannot set inner allocator twice!");
    }
    *INNER_ALLOCATOR.lock() = Some(allocator);
}
