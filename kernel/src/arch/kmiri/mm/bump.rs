use crate::mm::{allocator::bump::BumpAllocator, MemoryManagementArch, PhysMemoryArea};

impl<MMA: MemoryManagementArch> BumpAllocator<MMA> {
    /// Memory below the kernel that the boot has used and is done with: none.
    pub unsafe fn arch_remain_areas(
        ret_areas: &mut [PhysMemoryArea],
        res_count: usize,
    ) -> Option<usize> {
        (res_count <= ret_areas.len()).then_some(res_count)
    }
}
