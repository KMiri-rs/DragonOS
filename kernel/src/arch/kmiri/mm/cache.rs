//! CPU cache hints and writeback for mapped memory.
//!
//! KMiri: `x86_64/mm/cache.rs` with its instructions translated. KMiri's
//! memory has no caches, so a prefetch hint and a cache-line flush change
//! nothing it can observe; `mfence` is a sequentially consistent fence.
use raw_cpuid::CpuId;
use system_error::SystemError;

/// Hint that a mapped value will be read soon. The soft-float kernel
/// target can elide the generic prefetch intrinsic.
#[inline(always)]
pub(crate) fn prefetch_read<T>(value: &T) {
    // `prefetcht0`: a hint without architectural effect.
    let _ = value;
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CacheWriteback {
    line_size: usize,
}

impl CacheWriteback {
    pub(crate) fn detect() -> Option<Self> {
        let features = CpuId::new().get_feature_info()?;
        // CPUID.01H:EBX[15:8] reports the CLFLUSH line size in eight-byte units.
        let line_size = usize::from(features.cflush_cache_line_size()) * 8;
        (features.has_clflush() && line_size.is_power_of_two() && line_size <= 4096)
            .then_some(Self { line_size })
    }

    /// The entire cache-line-rounded range must remain mapped for this call.
    pub(crate) unsafe fn flush(&self, start: usize, len: usize) -> Result<(), SystemError> {
        if len == 0 {
            return Ok(());
        }
        let end = start.checked_add(len).ok_or(SystemError::EOVERFLOW)?;
        let mut line = start & !(self.line_size - 1);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst); // mfence
        loop {
            // `clflush [line]`: nothing to write back.
            if end - line <= self.line_size {
                break;
            }
            line += self.line_size;
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst); // mfence
        Ok(())
    }
}
