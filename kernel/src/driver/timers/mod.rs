#[cfg(all(target_arch = "x86_64", not(miri)))]
pub mod hpet;
