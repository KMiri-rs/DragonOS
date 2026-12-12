#![allow(dead_code)]
use core::arch::asm;

#[inline(always)]
pub fn mfence() {
    unsafe {
        #[cfg(not(miri))]
        asm!("mfence");
        #[cfg(miri)]
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
}

#[inline(always)]
pub fn lfence() {
    unsafe {
        #[cfg(not(miri))]
        asm!("lfence");
        #[cfg(miri)]
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
}

#[inline(always)]
pub fn sfence() {
    unsafe {
        #[cfg(not(miri))]
        asm!("sfence");
        #[cfg(miri)]
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
}
