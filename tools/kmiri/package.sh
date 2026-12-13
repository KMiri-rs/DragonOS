#!/bin/bash
# tools/kmiri/package.sh DIR: the kernel package as KMiri builds it, in DIR (made anew).
#
# The native manifest and lock file stay as they are. KMiri builds the same sources
# (DIR links to everything in kernel/) with a manifest derived from kernel/Cargo.toml:
# - the library is also an rlib, for the `kmiri` binary (kmiri_main.rs) to link it;
#   natively it is only the static library the kernel links, as an rlib would export
#   more symbols and change the native code;
# - printf-compat, x86_64 and unwinding are the versions that build on KMiri's newer
#   toolchain, resolved with Cargo.lock here (they do not build on the native one).
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
KERNEL=$(cd "$HERE/../../kernel" && pwd)
DIR=$1
rm -rf "$DIR"; mkdir -p "$DIR"
for f in "$KERNEL"/*; do
    case ${f##*/} in Cargo.toml|Cargo.lock|rust-toolchain.toml|target|miri_debugger.log) ;; *) ln -s "$f" "$DIR/" ;; esac
done
sub() { grep -q "$1" "$DIR/Cargo.toml" || { echo "package.sh: kernel/Cargo.toml has no $1" >&2; exit 1; }
        sed -i "s|$1|$2|" "$DIR/Cargo.toml"; }
cp "$KERNEL/Cargo.toml" "$DIR/Cargo.toml"
sub '^crate-type = \["staticlib"\]$' 'crate-type = ["staticlib", "rlib"]'
sub '"\.\./build-scripts/' "\"$KERNEL/../build-scripts/"
sub '^printf-compat = { version = "=0\.3\.1"' 'printf-compat = { version = "=0.5.0"'
sub '^x86_64 = "=0\.15\.2"' 'x86_64 = "=0.15.5"'
sub '^unwinding = { version = "=0\.2\.8"' 'unwinding = { version = "=0.2.11"'
printf '\n[[bin]]\nname = "kmiri"\npath = "%s/kmiri_main.rs"\n' "$HERE" >> "$DIR/Cargo.toml"
cp "$HERE/Cargo.lock" "$DIR/Cargo.lock"
