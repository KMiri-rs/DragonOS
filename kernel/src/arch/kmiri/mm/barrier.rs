#![allow(dead_code)]
//! `mfence`, `lfence` and `sfence`, as `arch/x86_64/mm/barrier.rs`. KMiri's
//! memory model is the C++ one, where the strongest ordering is a
//! sequentially consistent fence.
use core::sync::atomic::{fence, Ordering};

#[inline(always)]
pub fn mfence() {
    fence(Ordering::SeqCst);
}

#[inline(always)]
pub fn lfence() {
    fence(Ordering::SeqCst);
}

#[inline(always)]
pub fn sfence() {
    fence(Ordering::SeqCst);
}
