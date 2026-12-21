/// The position of the lowest zero bit of `x`, which has one.
#[inline]
pub fn ffz(x: u64) -> i32 {
    (!x).trailing_zeros() as i32
}
