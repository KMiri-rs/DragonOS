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
# - two builds of the same sources are the same kernel, so that a run can be repeated with its
#   seed after a new build: the version string has a fixed time instead of the time of the build
#   (a copy of kernel_build), and the macros of intertrait and unified-init, which name what they
#   register after a random UUID, get numbered names (a stand-in for uuid). The linker, and KMiri
#   in its place, orders what is registered by these names.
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
sub '"\.\./build-scripts/kernel_build"' '"kernel_build"'
cp -r "$KERNEL/../build-scripts/kernel_build" "$DIR/kernel_build"
grep -q 'Utc::now()' "$DIR/kernel_build/src/version_gen.rs" || { echo "package.sh: version_gen.rs has no Utc::now()" >&2; exit 1; }
sed -i 's/Utc::now()/chrono::DateTime::<Utc>::from_timestamp(0, 0).unwrap()/' "$DIR/kernel_build/src/version_gen.rs"
sub '^printf-compat = { version = "=0\.3\.1"' 'printf-compat = { version = "=0.5.0"'
sub '^x86_64 = "=0\.15\.2"' 'x86_64 = "=0.15.5"'
sub '^unwinding = { version = "=0\.2\.8"' 'unwinding = { version = "=0.2.11"'
cp "$HERE/kmiri_main.rs" "$DIR/"
if [ -n "$KMIRI_USER_PROGRAM" ]; then
    # The user program is the crate in this directory.
    sed -i "/^\[dependencies\]$/a kmiri-user-program = { path = \"$KMIRI_USER_PROGRAM\" }" "$DIR/Cargo.toml"
    printf '\nextern crate kmiri_user_program;\n' >> "$DIR/kmiri_main.rs"
fi
printf '\n[[bin]]\nname = "kmiri"\npath = "kmiri_main.rs"\n' >> "$DIR/Cargo.toml"
printf '\n[patch.crates-io]\nuuid = { path = "uuid" }\n' >> "$DIR/Cargo.toml"
mkdir -p "$DIR/uuid/src"
printf '[package]\nname = "uuid"\nversion = "0.8.2"\nedition = "2021"\n\n[features]\nv4 = []\n' > "$DIR/uuid/Cargo.toml"
cat > "$DIR/uuid/src/lib.rs" <<'RS'
//! What the macros of the kernel use of the crate `uuid`, with numbers in place of random UUIDs:
//! the names of one crate differ, and are the same in every build.
use std::sync::atomic::{AtomicU32, Ordering};

pub struct Uuid(u32);

impl Uuid {
    pub fn new_v4() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        Uuid(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    pub fn to_simple(self) -> adapter::Simple {
        adapter::Simple(self.0)
    }
}

pub mod adapter {
    pub struct Simple(pub(crate) u32);

    impl Simple {
        pub const LENGTH: usize = 32;

        pub fn encode_lower<'a>(&self, buf: &'a mut [u8]) -> &'a mut str {
            buf[..Self::LENGTH].copy_from_slice(self.to_string().as_bytes());
            std::str::from_utf8_mut(&mut buf[..Self::LENGTH]).unwrap()
        }
    }

    // The number comes first: unified-init keeps the first eight digits.
    impl std::fmt::Display for Simple {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{:08x}{:024x}", self.0, 0)
        }
    }
}
RS
cp "$HERE/Cargo.lock" "$DIR/Cargo.lock"
