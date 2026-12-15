#![allow(dead_code)]
//! `arch/x86_64/asm/bitops.rs`, except for one known problem.
//!
//! Natively `ffz` calls `_popcnt64`, which needs the `popcnt` target feature,
//! and the kernel's target does not enable it: calling it is undefined
//! behaviour, which KMiri reports (DragonOS issue #2929). Here `ffz` computes
//! the same number without it, so that the kernel can go on; the deviation is
//! listed in `tools/kmiri/README.md`.

/// @brief ffz - 寻找u64中的第一个0所在的位（从第0位开始寻找）
/// 请注意，如果x中没有0,那么结果将是未定义的。请确保传入的x至少存在1个0
///
/// @param x 目标u64
/// @return i32 bit-number(0..63) of the first (least significant) zero bit.
#[inline]
pub fn ffz(x: u64) -> i32 {
    // The popcount of `x & (!x - 1)`: the ones below the first zero.
    (!x).trailing_zeros() as i32
}
