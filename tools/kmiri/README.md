# DragonOS under KMiri

Runs the x86_64 kernel in the [KMiri](https://github.com/KMiri-rs/KMiri)
interpreter, from its entry to its init program and back, so that undefined
behavior in kernel code is reported where it happens.

- `kmiri.toml`: the KMiri machine (128 MiB of RAM, one CPU with a TLB, local
  APIC, I/O APIC, HPET, i8042, a 16550 at COM1, q35's ACPI tables and power
  management registers, and a CMOS real-time clock), the kernel command line,
  the link sections, and the user program (`[user] program`).
- `kmiri-smp.toml`: the same with two CPUs (`run.sh tools/kmiri/kmiri-smp.toml`).
- `kmiri-blk.toml`: the machine closest to the native default
  (`run.sh tools/kmiri/kmiri-blk.toml`): two CPUs, 256 MiB, a PCI bus with a
  virtio block device, a virtio entropy device, a virtio console (`hvc0`, the
  console) and a virtio network device, and the root file system on the disk
  (FAT32 in an MBR partition) instead of the initramfs.
- `kmiri-blk-1c.toml`: `kmiri-blk.toml` with one CPU.
- `init.steps.toml`: the user program of all four, as steps of system calls.
- `kmiri-user-irq.toml` with `user-irq.steps.toml`: two interrupts in a row
  in user mode (below).
- `kmiri-user-smp.toml` with `user-smp.steps.toml`: user mode on two CPUs at
  once (below).
- `init.c`: the same user program for a native run, where it prints what each
  system call returned.
- `run.sh`: builds the initramfs (or the disk image) and runs the kernel
  under KMiri.

Under KMiri (`cfg(miri)`) the kernel is built with the arch layer
`kernel/src/arch/kmiri` in place of `kernel/src/arch/x86_64`
(`kernel/src/arch/mod.rs`), with the same interface. It uses the native files
that issue no instruction on the paths KMiri takes through `#[path]`, copies
the others with each instruction replaced by a call to `insn.rs`, which
models it with KMiri's primitives, and translates the boot code and the
assembly entry, exit and switch paths into Rust (`init/boot.rs`,
`interrupt/entry.rs`, `process/`, `smp/native.rs`, `user.rs`, `uaccess.rs`).
`kernel/src/arch/x86_64` is unchanged. Outside the arch layer, `cfg(miri)`
marks the KMiri entry (`kmiri_entry` in `src/lib.rs`, which `kmiri_main.rs`
here calls), the
allocators telling KMiri which memory they hand out (`arch::kmiri`), the
virtio HAL telling it which memory it hands to devices for DMA, the
kernel stack size, the static keys, the futex accesses to user memory and
three instructions outside the arch layer, which call the arch layer's
translations. Changes without `cfg(miri)` apply to the native build as well
(its `.text` is 0.2% larger than upstream's):
- they work around undefined behavior that KMiri reports early in the boot, so
  that the run reaches the rest of the kernel: writes through shared
  references to the command line parameters (`init/cmdline.rs`, with the
  `loglevel` parameter in `debug/klog/loglevel.rs`), to a `KSet`
  (`driver/base/kset.rs`), to the 8250 serial port (`serial8250`) and to the
  early remap pages (`mm/no_init.rs`); the slab allocator's `&mut` to pages
  whose objects are in use (`rust-slabmalloc`); a reference past the end of
  `__ex_table` (`exception/extable.rs`);
- `libs/align.rs` uses `NonNull` in place of `core::ptr::Unique`, which the
  newer toolchain no longer has.

## Requirements

Linux with `gcc`, `cpio` and `xz` (for the disk image: `sfdisk` and
`mtools`); the `nightly-2026-11-16` toolchain with
`rust-src`, `rustc-dev` and `llvm-tools`; KMiri installed into that toolchain
(`./miri install` in the KMiri repository), with the toolchain's `bin`
directory on `PATH`. KMiri answers `core::arch::x86_64::__cpuid_count`, through
which the kernel and its `raw-cpuid` and `x86` dependencies execute `cpuid`,
from the CPUID table of its machine.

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

## Steps

```sh
tools/kmiri/run.sh
```

The run takes about half an hour. The kernel's log goes to the serial console
(standard output); KMiri reports each step of the user program on standard
error. Expected: the steps below, then the kernel powers the machine off and
the run ends with exit code 0.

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
[kmiri] ACPI shutdown (S5)
```

In step 9 the user program computes for 20 ms: the timer interrupts of that
time arrive from user mode (`irq_from_user` in `kernel/src/arch/kmiri/user.rs`).

A user program may fork: the step of the `fork` names the steps of the child
(`child = "name"` and a `[[child]]` table in the program file; see KMiri's
`shims/kmiri_user.rs`). The kernel forks as it does natively: `copy_thread`
copies the parent's trap frame for the child, so the child first returns to
user mode with the parent's `rip` and the result 0 (`user_start` in
`kernel/src/arch/kmiri/process/mod.rs`), and KMiri, which keeps a program's
place in its steps in `rip`, gives it the steps of the child. A parent that
makes a pipe, forks, reads what the child wrote to it and waits for the child
returns what it returns natively but for the pid of the child (the machines
differ in how many tasks the kernel has started by then), with a
copy-on-write fault at the first write of each to the page they share.

`kmiri-user-irq.toml` (`run.sh tools/kmiri/kmiri-user-irq.toml`) checks
that an interrupt that arrives in user mode right after another one enters
from user mode too, as natively, where `iretq` returns to user mode after the
first. It is `kmiri.toml` with another user program, `user-irq.steps.toml`,
which forks a child that exits at once and checks that it exited with status
0, and with two IPIs at program points (`[[irq.inject]]`), the first time the
child is in user mode (`user_mode` in `kernel/src/arch/kmiri/user.rs`): a
clockevent IPI where `sti` turns interrupts on, then a reschedule IPI in
`user_program_runs`. If the second one entered as from the kernel, the
interrupt's exit, with a reschedule asked for, would leave RCU in the
kernel's context; the child's `exit_group` would then panic ("invalid RCU
context transition") and the parent would find a status other than 0.
Expected: KMiri reports the two IPIs (`KMiri IRQ: ... action=injected`) and
the steps below, then the power-off and exit code 0.

```
[kmiri user] step 0: syscall 9(0x0, 0x1000, 0x3, 0x22, 0xffffffffffffffff, 0x0)
[kmiri user] step 0: returned 65536
[kmiri user] step 1: page fault at 0x10000 (write, not present)
[kmiri user] step 1: wrote 4 bytes at 0x10000
[kmiri user] step 2: syscall 57()
[kmiri user] child[1] starts: the child of step 2
[kmiri user] child[1] step 0: syscall 231(0x0)
[kmiri user] step 2: returned 22
[kmiri user] step 3: syscall 61(0x16, 0x10000, 0x0, 0x0)
[kmiri user] step 3: returned 22
[kmiri user] step 4: checked 4 bytes at 0x10000
[kmiri user] step 5: syscall 169(0xfee1dead, 0x28121969, 0x4321fedc, 0x0)
[kmiri] ACPI shutdown (S5)
```

`kmiri-user-smp.toml` (`run.sh tools/kmiri/kmiri-user-smp.toml`) checks
that a CPU entering or leaving user mode leaves the other CPU's user mode as
it is: natively user mode is the privilege level of one CPU, and the port
keeps one mark of user mode per CPU. It is `kmiri-smp.toml` with another user
program, `user-smp.steps.toml`: `/init` forks one child that moves to CPU 1,
waits until it is there, forks another that stays on CPU 0, and checks that
both exit with status 0; the children make system calls, so that they enter and
leave user mode again and again. KMiri switches CPUs only at program points
(`switch_rate = 0`, `[[smp.switch]]`): where a child is about to turn interrupts
on in `user_mode`, so that the children on the two CPUs enter user mode in turn;
and a reschedule IPI arrives while a child is in user mode
(`[[irq.inject]]` in `user_program_runs`). With one mark for both CPUs the
IPI would find the other CPU's mark, or none, and enter as from the kernel;
the child would then panic at its next entry into the kernel ("invalid RCU
context transition") and `/init` would find a status other than 0.
Expected: KMiri reports the switches (`KMiri SMP: ... action=switch-point ...
moved=true`), most of them right before one of the 24 IPIs (`KMiri IRQ: ...
action=injected`), then the power-off and exit code 0.

Natively (`make all ARCH=x86_64 KERNEL_FEATURES=initram` in `kernel/` with
`INITRAM_PATH` set to the same initramfs, then QEMU `-machine q35,accel=tcg
-kernel bin/kernel/kernel.elf -append console=ttyS0 -nographic`) `/init`
prints the same return values and the machine powers off. For the disk root:
`make all ARCH=x86_64` and QEMU with `-smp 2 -append "rw console=ttyS0" -drive
id=disk,file=tools/kmiri/out/disk.img,if=none,format=raw -device
virtio-blk-pci,drive=disk`. These native runs have no virtio console and no
network device; under KMiri the disk root configurations have both, with
`console=/dev/hvc0`, and the steps return the same.

## How the run differs from a native one

- Kernel stacks are 128 KiB (natively 32 KiB): the interpreter runs
  unoptimized frames, and 32 and 64 KiB overflow. The thread limit, which the
  kernel derives from the RAM and the stack size, is 32 with 128 MiB.
- One CPU by default. With two (`kmiri-smp.toml`, `kmiri-blk.toml`) the second
  CPU starts where the start-up IPI and the real-mode code of `apu_boot.S`
  would take it, and a CPU that is stopped at power-off spins instead of
  halting.
- The root file system is the embedded initramfs by default; `kmiri-blk.toml`
  has the native default, a FAT32 partition on a virtio block device.
- The console is `ttyS0` except with the root on a disk. Natively it is
  `hvc0`, a virtio console, which `kmiri-blk.toml` and `kmiri-blk-1c.toml`
  attach with the native network device (virtio-net on PCI). Natively the
  network device is on a QEMU user-mode network; KMiri has none, so the frames
  the kernel sends are dropped and none arrive. KMiri has no xHCI controller,
  PCI bridge, PCI Express root port or vsock device, which the native machine
  also has (the vsock device where the host has vhost-vsock).
- With two CPUs KMiri runs one at a time, whereas natively both run at once:
  it moves execution to the other CPU where one spins or halts, and at the end
  of a basic block with probability `switch_rate = 0.01` (KMiri's default).
  With `switch_rate = 0` (nowhere else) kernel code that waits for a thread on
  the other CPU in a `sched_yield` loop waits forever (the `vmalloc` and
  `cpu_buffer` selftests). With 0.01 these finish; the `rcu` selftest
  finishes too, slowly (close to 3 hours for its debugfs read) and with the
  same three warnings as natively, and the `kthread` selftest finishes
  too, in close to 4 hours, with `status=ok`.
- The real-time clock starts at 2000-01-01 00:00:00 UTC, KMiri's start under
  isolation, so that a run is reproducible: the kernel logs `Setting system
  clock to 2000-01-01 00:00:00 UTC`. Natively QEMU starts it from the host's
  time. With `-Zmiri-disable-isolation` KMiri starts it from the host's time
  too, and `base` in `[rtc]` sets the start.
- With the root on a disk the machine has 256 MiB: the kernel then starts
  more kernel threads than the 32 that 128 MiB allow.
- The general registers of an interrupt frame read 0; static keys are read,
  not patched, and runtime text patching reports itself unavailable (KMiri
  runs no machine code); the user program takes time only in a `run` step of
  the script.
- The futex operations `xchg` and `lock xadd` on user memory are a load and a
  `lock cmpxchg` loop, as the `or`, `and` and `xor` operations are natively:
  KMiri has fallible primitives only for the atomic load and compare-exchange.
- Alias checking (Tree Borrows) is off. With it the run is clean up to the
  creation of the idle process and stops there: the scheduler changes its
  state through `force_mut(&self) -> &mut Self`. To see that, remove
  `-Zmiri-disable-stacked-borrows` from `run.sh` and add `-Zmiri-tree-borrows`.
