# DragonOS under KMiri

Runs the x86_64 kernel in the [KMiri](https://github.com/KMiri-rs/KMiri)
interpreter, from its entry to its init program and back, so that undefined
behavior in kernel code is reported where it happens.

- `kmiri.toml`: the KMiri machine (128 MiB of RAM, one CPU with a TLB, local
  APIC, I/O APIC, HPET, i8042, a 16550 at COM1, ACPI tables with the generic
  event device), the kernel command line, the link sections, and the user
  program as a script of system calls.
- `kmiri-smp.toml`: the same with two CPUs (`run.sh tools/kmiri/kmiri-smp.toml`).
- `kmiri-blk.toml`: the machine closest to the native default
  (`run.sh tools/kmiri/kmiri-blk.toml`): two CPUs, 256 MiB, a PCI bus with a
  virtio block device and a virtio entropy device, and the root file system
  on the disk (FAT32 in an MBR partition) instead of the initramfs.
- `init.c`: the same user program for a native run, where it prints what each
  system call returned.
- `run.sh`: builds the initramfs (or the disk image) and runs the kernel
  under KMiri.

The port layer is in `kernel/src/arch/x86_64` (`kmiri.rs`, `init/kmiri.rs`,
`kmiri_user.rs`, `kmiri_uaccess.rs`) and `kernel/kmiri-patches`, all under
`cfg(miri)`.

## Requirements

Linux with `gcc`, `cpio` and `xz` (for the disk image: `sfdisk` and
`mtools`); the `nightly-2026-11-16` toolchain with
`rust-src`, `rustc-dev` and `llvm-tools`; KMiri installed into that toolchain
(`./miri install` in the KMiri repository), with the toolchain's `bin`
directory on `PATH`.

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
time arrive from user mode (`irq_from_user` in `kmiri_user.rs`).

Natively (`make all ARCH=x86_64 KERNEL_FEATURES=initram` in `kernel/` with
`INITRAM_PATH` set to the same initramfs, then QEMU `-machine q35,accel=tcg
-kernel bin/kernel/kernel.elf -append console=ttyS0 -nographic`) `/init`
prints the same return values and the machine powers off. For the disk root:
`make all ARCH=x86_64` and QEMU with `-smp 2 -append "rw console=ttyS0" -drive
id=disk,file=tools/kmiri/out/disk.img,if=none,format=raw -device
virtio-blk-pci,drive=disk`.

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
- The console is `ttyS0`. Natively it is `hvc0`, a virtio console, which
  KMiri does not have; nor does it have the virtio network device and the
  xHCI controller of the native machine.
- With the root on a disk the machine has 256 MiB: the kernel then starts
  more kernel threads than the 32 that 128 MiB allow.
- The general registers of an interrupt frame read 0; static keys are read,
  not patched; the user program takes time only in a `run` step of the
  script.
- Alias checking (Tree Borrows) is off. With it the run is clean up to the
  creation of the idle process and stops there: the scheduler changes its
  state through `force_mut(&self) -> &mut Self`. To see that, remove
  `-Zmiri-disable-stacked-borrows` from `run.sh` and add `-Zmiri-tree-borrows`.
