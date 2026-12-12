//! The entry for running DragonOS under KMiri: `cargo miri run --features kmiri`.
#![no_std]
#![no_main]

extern crate dragonos_kernel;

#[no_mangle]
fn miri_start(_argc: isize, _argv: *const *const u8) -> isize {
    dragonos_kernel::kmiri_entry()
}
