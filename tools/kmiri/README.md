# DragonOS under KMiri

Runs the x86_64 kernel in the [KMiri](https://github.com/KMiri-rs/KMiri)
interpreter, from its entry to its init program and back, so that undefined
behavior in kernel code is reported where it happens.

- `kmiri.toml`: the KMiri machine (128 MiB of RAM, one CPU with a TLB, and a
  virtio console, `hvc0`, the console), the kernel command line, the link
  sections, and the user program (`[user] program`).
- `kmiri-smp.toml`: the same with two CPUs (`run.sh tools/kmiri/kmiri-smp.toml`).
- `kmiri-blk.toml`: the machine closest to the native default
  (`run.sh tools/kmiri/kmiri-blk.toml`): two CPUs, 256 MiB, a virtio block
  device, entropy device, console and network device, and the root file system
  on the disk (FAT32 in an MBR partition) instead of the initramfs.
- `kmiri-blk-1c.toml`: `kmiri-blk.toml` with one CPU.
- `init.steps.toml`: the user program of all four, as steps of system calls.
- `kmiri-user-irq.toml` with `user-irq.steps.toml`: two timer interrupts in a row
  in user mode (below).
- `kmiri-user-smp.toml` with `user-smp.steps.toml`: user mode on two CPUs at
  once (below).
- `kmiri-program.toml`: `kmiri-smp.toml` with 256 MiB, for a user program that is
  a Rust function (below).
- `init.c`: the same user program for a native run, where it prints what each
  system call returned.
- `run.sh`: builds the initramfs (or the disk image) and runs the kernel
  under KMiri.

Under KMiri (`cfg(miri)`) the kernel is built with the arch layer
`kernel/src/arch/kmiri` in place of `kernel/src/arch/x86_64`
(`kernel/src/arch/mod.rs`). The layer is an architecture of its own, for the
machine KMiri gives a kernel: memory and page tables, CPUs that switch between
contexts, a clock, a timer for each CPU, inter-processor interrupts, numbered
interrupt lines and virtio-mmio devices. It names no register, instruction or
interrupt controller of a real processor and uses no file of another
architecture; `primitives.rs` declares the KMiri primitives it is written on.
The devices reach the kernel as a flattened device tree, which
`init/device_tree.rs` makes from the machine in the configuration.

The kernel is still compiled for x86-64, and a user program makes the system
calls of x86-64 Linux. Where code outside the arch layer is for x86-64 and
touches its hardware, `cfg(miri)` turns it off, and the kernel takes the branch
it has for its other architectures. `x86_64_names.rs` has the few names of
`arch::x86_64` that the rest of the kernel calls. Besides, `cfg(miri)` marks,
outside the arch layer, the KMiri entry (`kmiri_entry` in `src/lib.rs`, which
`kmiri_main.rs` here calls), the choice of the memory hooks
(`mm/memory_hooks.rs`), by which the allocators tell KMiri which memory they
hand out and the virtio HAL which memory it hands to devices for DMA, the early and emergency log, which goes to KMiri's console, ptrace and seccomp
reading the registers of a user program, the kernel stack size, the static keys
and the futex accesses to user memory.
Changes without `cfg(miri)` apply to the native build as well
(its `.text` is 0.2% larger than upstream's):
- they work around undefined behavior that KMiri reports early in the boot, so
  that the run reaches the rest of the kernel: writes through shared
  references to the command line parameters (`init/cmdline.rs`, with the
  `loglevel` parameter in `debug/klog/loglevel.rs`), to a `KSet`
  (`driver/base/kset.rs`), to the 8250 serial port (`serial8250`) and to the
  early remap pages (`mm/no_init.rs`); the slab allocator's `&mut` to pages
  whose objects are in use (`rust-slabmalloc`); a reference past the end of
  `__ex_table` (`exception/extable.rs`);
- the interrupt handler of the virtio console acknowledges the interrupt
  (`driver/char/virtio_console.rs`), which a virtio-mmio device needs to lower
  its interrupt line;
- `libs/align.rs` uses `NonNull` in place of `core::ptr::Unique`, which the
  newer toolchain no longer has.

## Requirements

Linux with `gcc`, `cpio` and `xz` (for the disk image: `sfdisk` and
`mtools`); the `nightly-2026-11-16` toolchain with
`rust-src`, `rustc-dev` and `llvm-tools`; KMiri installed into that toolchain
(`./miri install` in the KMiri repository), with the toolchain's `bin`
directory on `PATH`.

The native build files (`kernel/Cargo.toml`, `Cargo.lock`, `.cargo/config.toml`,
`rust-toolchain.toml`) are unchanged. `package.sh` makes the kernel package as
KMiri builds it in `out/package`: links to everything in `kernel/` and a
manifest derived from `kernel/Cargo.toml`, in which the library is also an
rlib, for the `kmiri` binary (`kmiri_main.rs`) to link it (natively an rlib
would export more symbols and change the native code), and `printf-compat`,
`x86_64` and `unwinding` are the versions that build on the newer toolchain
(they do not build on the native one), resolved with `Cargo.lock` here.
`x86_64-unknown-none.json` here is the native target with the ABI name of the
newer toolchain.

Two builds of the same sources are the same kernel, so a run can be repeated
with its seed after a new build. Natively they are not: the version string has
the number and the time of the build, and the macros of `intertrait` and
`unified-init` name what they register after a random UUID, by which the linker
(under KMiri, KMiri) orders it. `package.sh` fixes the time (1970-01-01) and
numbers the names, the build number is always 1, and `run.sh` packs the
initramfs and the disk image with fixed times. The order in which these items
are registered is one of those the native builds have.

## Steps

```sh
tools/kmiri/run.sh
```

The run takes about ten minutes. The kernel's log goes to KMiri's console
(standard output), and to `hvc0` once the kernel has found it; KMiri reports
each step of the user program on standard error. Expected: the steps below,
then the kernel powers the machine off and the run ends with exit code 0.

```
[kmiri user] step 0: syscall 9(0x0, 0x1000, 0x3, 0x22, 0xffffffffffffffff, 0x0)
[kmiri user] step 0: returned 65536
[kmiri user] step 1: page fault at 0x10000 (write, not present)
[kmiri user] step 1: wrote 11 bytes at 0x10000
[kmiri user] step 2: wrote 6 bytes at 0x10040
[kmiri user] step 3: syscall 2(0x10000, 0x42, 0x1a4)
[kmiri user] step 3: returned 3
[kmiri user] step 4: syscall 1(0x3, 0x10040, 0x6)
[kmiri user] step 4: returned 6
[kmiri user] step 5: syscall 1(0x4, 0x10040, 0x6)
[kmiri user] step 5: returned -9
[kmiri user] step 6: syscall 8(0x3, 0x0, 0x0)
[kmiri user] step 6: returned 0
[kmiri user] step 7: syscall 0(0x3, 0x10080, 0x6)
[kmiri user] step 7: returned 6
[kmiri user] step 8: checked 6 bytes at 0x10080
[kmiri user] step 9: ran for 20000000 ns
[kmiri user] step 10: syscall 169(0xfee1dead, 0x28121969, 0x4321fedc, 0x0)
```

In step 9 the user program computes for 20 ms: the timer interrupts of that
time arrive from user mode (`irq_from_user` in `kernel/src/arch/kmiri/user.rs`).

A user program may fork: the step of the `fork` names the steps of the child
(`child = "name"` and a `[[child]]` table in the program file; see KMiri's
`shims/kmiri_user.rs`). The kernel forks as it does natively: `copy_thread`
copies the parent's trap frame for the child, so the child first returns to
user mode with the parent's program counter and the result 0 (`user_start` in
`kernel/src/arch/kmiri/process/mod.rs`), and KMiri, which keeps a program's
place in its steps in the program counter, gives it the steps of the child. A parent that
makes a pipe, forks, reads what the child wrote to it and waits for the child
returns what it returns natively but for the pid of the child (the machines
differ in how many tasks the kernel has started by then), with a
copy-on-write fault at the first write of each to the page they share.

A user program can also be a Rust function, which KMiri interprets as user code
(`shims/kmiri_user_flow.rs` in KMiri). `KMIRI_USER_PROGRAM` names the directory
of its crate, which defines `kmiri_user_program`; the library to write one with
and programs are in KMiri-rs (`user-programs/`):

```
KMIRI_USER_PROGRAM=<crate> tools/kmiri/run.sh tools/kmiri/kmiri-program.toml
```

`kmiri-user-irq.toml` (`run.sh tools/kmiri/kmiri-user-irq.toml`) checks
that an interrupt that arrives in user mode right after another one enters
from user mode too, as natively, where the first returns to user mode. It is
`kmiri.toml` with another user program, `user-irq.steps.toml`, which forks a
child that exits at once and checks that it exited with status 0, and with two
timer interrupts in user mode (`[[irq.inject]]` with `user = true`), the first
and the second time that the child is there. KMiri moves
the clock to where the CPU's timer expires, so these are the interrupts the
kernel asked for. The parent computes after the fork, so that it is runnable
and the second interrupt asks for a reschedule. If that one entered as from the
kernel, its exit would leave RCU in the kernel's context; the child's
`exit_group` would then panic ("invalid RCU context transition") and the parent
would find a status other than 0. Expected: KMiri reports the two interrupts
(`KMiri IRQ: ... action=injected`) and the steps below, then the power-off and
exit code 0.

```
[kmiri user] step 0: syscall 9(0x0, 0x1000, 0x3, 0x22, 0xffffffffffffffff, 0x0)
[kmiri user] step 0: returned 65536
[kmiri user] step 1: page fault at 0x10000 (write, not present)
[kmiri user] step 1: wrote 4 bytes at 0x10000
[kmiri user] step 2: syscall 57()
[kmiri user] step 2: returned 22
[kmiri user] child[1] starts: the child of step 2
[kmiri user] child[1] step 0: syscall 231(0x0)
[kmiri user] step 3: ran for 20000000 ns
[kmiri user] step 4: syscall 61(0x16, 0x10000, 0x0, 0x0)
[kmiri user] step 4: returned 22
[kmiri user] step 5: checked 4 bytes at 0x10000
[kmiri user] step 6: syscall 169(0xfee1dead, 0x28121969, 0x4321fedc, 0x0)
```

`kmiri-user-smp.toml` (`run.sh tools/kmiri/kmiri-user-smp.toml`) checks
interrupts of user mode on two CPUs at once. It is `kmiri-smp.toml` with another
user program, `user-smp.steps.toml`: `/init` forks two children that move to CPU 1,
waits until they are there, forks two that stay on CPU 0, lets all four go at
once, and checks that all exit with status 0; the children make system calls,
so that they enter and leave user mode again and again. KMiri switches CPUs only
at program points (`switch_rate = 0`, `[[smp.switch]]`): where the kernel is
about to return a child to user mode, so that the children on the two CPUs enter
user mode in turn; and the timer interrupt of the CPU arrives while a child is
in user mode (`[[irq.inject]]` with `user = true`), which asks for a
reschedule, as the other child of that CPU is runnable. If an interrupt entered as
from the kernel, the child would panic at its next entry into the kernel ("invalid RCU
context transition") and `/init` would find a status other than 0. Expected: KMiri
reports the switches (`KMiri SMP: ... action=switch-point ... moved=true`),
most of them right before one of the 24 interrupts (`KMiri IRQ: ...
action=injected`), then the power-off and exit code 0.

Natively (`make all ARCH=x86_64 KERNEL_FEATURES=initram` in `kernel/` with
`INITRAM_PATH` set to the same initramfs, then QEMU `-machine q35,accel=tcg
-kernel bin/kernel/kernel.elf -append console=ttyS0 -nographic`) `/init`
prints the same return values and the machine powers off. For the disk root:
`make all ARCH=x86_64` and QEMU with `-smp 2 -append "rw console=ttyS0" -drive
id=disk,file=tools/kmiri/out/disk.img,if=none,format=raw -device
virtio-blk-pci,drive=disk`. These native runs have no virtio console and no
network device; under KMiri the steps return the same.

## How the run differs from a native one

- Kernel stacks are 128 KiB (natively 32 KiB): the interpreter runs
  unoptimized frames, and 32 and 64 KiB overflow. The thread limit, which the
  kernel derives from the RAM and the stack size, is 32 with 128 MiB.
- One CPU by default. With two (`kmiri-smp.toml`, `kmiri-blk.toml`) KMiri
  starts the second CPU at the kernel's Rust entry for it
  (`smp_ap_start_stage2`), and a CPU that is stopped stays stopped.
- The devices are virtio devices on virtio-mmio, which the kernel finds in the
  device tree of the port. Natively on x86-64 they are on PCI, with message
  signalled interrupts, and there are ACPI tables and the devices of a PC
  (keyboard, serial port, real-time clock, timers): KMiri has none of these,
  so the drivers for them do not run.
- The console is `hvc0`, as natively (`tools/run-qemu.sh`).
- The root file system is the embedded initramfs by default; `kmiri-blk.toml`
  has the native default, a FAT32 partition on a virtio block device.
- Natively the network device is on a QEMU user-mode network; KMiri has none,
  so the frames the kernel sends are dropped and none arrive.
- With two CPUs KMiri runs one at a time, whereas natively both run at once:
  it moves execution to the other CPU where one spins or halts, and at the end
  of a basic block with probability `switch_rate = 0.01` (KMiri's default).
  With `switch_rate = 0` (nowhere else) kernel code that waits for a thread on
  the other CPU in a `sched_yield` loop waits forever (the `vmalloc` and
  `cpu_buffer` selftests). With 0.01 these finish; the `rcu` selftest
  finishes too, slowly (close to 3 hours for its debugfs read) and with the
  same three warnings as natively, and the `kthread` selftest finishes
  too, in close to 4 hours, with `status=ok`.
- There is no real-time clock: the wall clock starts at 1970-01-01 00:00:00
  UTC, until a user program sets it.
- With the root on a disk the machine has 256 MiB: the kernel then starts
  more kernel threads than the 32 that 128 MiB allow.
- An interrupt frame has the registers that the machine has: the number,
  arguments and result of a system call, the program counter, the stack pointer
  and the base of the thread's local storage. ptrace reads the others as 0, and
  a program cannot be single-stepped. There is no floating-point state: a
  signal frame has none (natively it is above the frame, so that the handler
  runs on a lower stack address). User programs have no `ioperm`, KVM or debug
  registers.
- Static keys are read, not patched, and runtime text patching reports itself
  unavailable (KMiri runs no machine code), and an uprobe is never hit; the user
  program takes time only in a `run` step.
- The futex operations that exchange or add on user memory are a load and a
  compare-exchange loop: KMiri has fallible primitives only for the atomic load
  and compare-exchange.
- Alias checking (Tree Borrows) is off. With it the run is clean up to the
  creation of the idle process and stops there: the scheduler changes its
  state through `force_mut(&self) -> &mut Self`. To see that, remove
  `-Zmiri-disable-stacked-borrows` from `run.sh` and add `-Zmiri-tree-borrows`.
