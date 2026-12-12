# Patched crates for KMiri

Copies of `x86` 0.52.0 and `raw-cpuid` 10.7.0 and 11.5.0 (sources only, without
their tests, examples and the `x86data` performance counter tables), which the
kernel's `[patch.crates-io]` uses. The functions that execute a privileged or
CPU-specific instruction through `asm!` have a `cfg(miri)` branch that calls
the KMiri primitive that models the instruction (`x86/src/kmiri.rs`); nothing
changes outside `cfg(miri)`.
