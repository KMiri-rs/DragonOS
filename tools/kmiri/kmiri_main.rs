//! The entry for running DragonOS under KMiri (run.sh, package.sh).
#![no_std]
#![no_main]
#![feature(linkage)]

extern crate dragonos_kernel;

/// Makes a Rust function the program /init. The crate that package.sh links for
/// `KMIRI_USER_PROGRAM` defines it; without one, /init is the program that the
/// configuration names.
#[linkage = "weak"]
#[no_mangle]
fn kmiri_user_program() {}

#[no_mangle]
fn miri_start(argc: isize, argv: *const *const u8) -> isize {
    kmiri_user_program();
    dragonos_kernel::kmiri_entry(argc, argv)
}
