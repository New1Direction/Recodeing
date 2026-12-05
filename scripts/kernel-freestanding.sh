#!/usr/bin/env bash
# recode-kernel with no operating system: build it for three targets that have none, then check
# that a static library of every kernel step needs nothing from outside, so no allocator and no
# C library. CI runs this; it needs the three targets and the llvm-tools component from rustup.
set -euo pipefail
cd "$(dirname "$0")/.."

for target in thumbv7em-none-eabi riscv32imac-unknown-none-elf wasm32-unknown-unknown; do
  cargo build --locked --quiet -p recode-kernel --release --target "$target"
  echo "built recode-kernel for $target"
done

target=thumbv7em-none-eabi
out=target/kernel-link-check
cargo build --locked --quiet --release --target "$target" --target-dir "$out" \
  --manifest-path crates/recode-kernel/link-check/Cargo.toml
lib="$out/$target/release/librecode_kernel_link_check.a"
host=$(rustc -vV | sed -n 's/^host: //p')
nm="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-nm"
symbols() { "$nm" "$1" --format=just-symbols "$lib" 2>/dev/null | sort -u; }
needed=$(comm -23 <(symbols --undefined-only) <(symbols --defined-only))
if [ -n "$needed" ]; then
  echo "The kernel's static library needs symbols it does not define:" >&2
  echo "$needed" >&2
  exit 1
fi
kernel=$(symbols --defined-only | grep -c recode_kernel || true)
echo "link check passed: $kernel kernel symbols, and nothing needed from outside the library"
