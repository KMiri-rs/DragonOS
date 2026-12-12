#!/bin/bash
# tools/kmiri/run.sh [KMIRI_TOML]: DragonOS (x86_64) under KMiri, from the kernel's entry to its
# init program and back: builds the initramfs with /init (init.c), then interprets the kernel
# with the machine and user script of kmiri.toml. See README.md.
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
KERNEL=$HERE/../../kernel
OUT=${OUT:-$HERE/out}
mkdir -p "$OUT"/root/{dev,proc,sys}
gcc -static -nostdlib -fno-stack-protector -fno-pie -no-pie -O1 -o "$OUT/root/init" "$HERE/init.c"
(cd "$OUT/root" && find . | cpio -o -H newc > ../initram.cpio 2>/dev/null)
xz --check=crc32 --lzma2=dict=512KiB -kf "$OUT/initram.cpio"

cd "$KERNEL"
# KMiri's debugger log grows by gigabytes on a run of this length.
ln -sf /dev/null miri_debugger.log
TARGET=$KERNEL/src/arch/x86_64/x86_64-unknown-none.json
export INITRAM_PATH=$OUT/initram.cpio.xz DRAGONOS_ACTUAL_BUILD=1
export MIRI_SYSROOT=${MIRI_SYSROOT:-$OUT/miri-sysroot} CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$OUT/target}
# Alias checking is off: see README.md.
export MIRIFLAGS="-Zkmiri-toml=${1:-$HERE/kmiri.toml} -Zmiri-permissive-provenance -Zmiri-disable-stacked-borrows $MIRIFLAGS"
[ -d "$MIRI_SYSROOT/lib" ] || cargo -Zjson-target-spec miri setup --target "$TARGET"
exec cargo miri run -Zjson-target-spec --release --target "$TARGET" --features kmiri --features initram --bin kmiri
