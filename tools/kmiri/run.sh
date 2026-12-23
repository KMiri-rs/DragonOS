#!/bin/bash
# tools/kmiri/run.sh [KMIRI_TOML]: DragonOS (x86_64) under KMiri, from the kernel's entry to its
# init program and back: builds the root file system with the init program (init.c), then
# interprets the kernel with the machine and user script of the configuration (default
# kmiri.toml). The root file system is the initramfs with /init, or, when the configuration has
# a virtio block device (kmiri-blk.toml), the disk image out/disk.img with /bin/init.
# See README.md.
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${OUT:-$HERE/out}
TOML=$(realpath "${1:-$HERE/kmiri.toml}")
mkdir -p "$OUT"/root/{dev,proc,sys} "$HERE/out"
[ -z "$KMIRI_USER_PROGRAM" ] || mkdir -p "$OUT"/root/{bin,tmp}
gcc -static -nostdlib -fno-stack-protector -fno-pie -no-pie -O1 -o "$OUT/root/init" "$HERE/init.c"
if grep -q '^\[\[virtio_blk\]\]' "$TOML"; then
    # FAT32 in an MBR partition, as the native default disk image; the configuration names
    # the image relative to its own directory.
    PATH=$PATH:/usr/sbin:/sbin
    DISK=$HERE/out/disk.img
    rm -f "$DISK"
    truncate -s 40M "$DISK"
    printf 'label-id: 0x1\nstart=2048, type=c, bootable\n' | sfdisk -q "$DISK"
    export SOURCE_DATE_EPOCH=315532800 # the first time FAT has, for mtools
    mformat -i "$DISK@@1M" -F -v DRAGONOS -N 1 ::
    mmd -i "$DISK@@1M" ::/bin ::/dev ::/proc ::/sys
    mcopy -i "$DISK@@1M" "$OUT/root/init" ::/bin/init
    FEATURES=
else
    # The same archive in every build: fixed times, order and inode numbers.
    (cd "$OUT/root" && find . -exec touch -d @0 {} + &&
        find . | LC_ALL=C sort | cpio -o -H newc --reproducible > ../initram.cpio 2>/dev/null)
    xz --check=crc32 --lzma2=dict=512KiB -kf "$OUT/initram.cpio"
    export INITRAM_PATH=$OUT/initram.cpio.xz
    FEATURES="--features initram"
fi

# The kernel package as KMiri builds it (package.sh): kernel/ with KMiri's manifest.
PKG=$OUT/package
bash "$HERE/package.sh" "$PKG"
cd "$PKG"
# KMiri's debugger log grows by gigabytes on a run of this length.
ln -sf /dev/null miri_debugger.log
# The native target, with the ABI name of the newer toolchain KMiri is built on.
TARGET=$HERE/x86_64-unknown-none.json
export MIRI_SYSROOT=${MIRI_SYSROOT:-$OUT/miri-sysroot} CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$OUT/target}
# Alias checking is off: see README.md.
export MIRIFLAGS="-Zkmiri-toml=$TOML -Zmiri-permissive-provenance -Zmiri-disable-stacked-borrows $MIRIFLAGS"
[ -d "$MIRI_SYSROOT/lib" ] || cargo -Zjson-target-spec miri setup --target "$TARGET"
exec cargo miri run -Zjson-target-spec --release --target "$TARGET" $FEATURES --bin kmiri
