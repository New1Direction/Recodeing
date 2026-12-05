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
if [ ! -s "$lib" ]; then
  echo "The link check's static library was not built: $lib" >&2
  exit 1
fi
host=$(rustc -vV | sed -n 's/^host: //p')
nm="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-nm"
if [ ! -x "$nm" ]; then
  echo "llvm-nm is missing at $nm. Install it: rustup component add llvm-tools" >&2
  exit 1
fi

# Each list goes to a file, so a failing llvm-nm stops the script. Archive member names (lines
# ending in a colon) and blank lines are not symbols.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
symbols() {
  "$nm" "$1" --format=just-symbols "$lib" > "$work/raw"
  grep -vE '(^$|:$)' "$work/raw" | sort -u || true
}
symbols --defined-only > "$work/defined"
symbols --undefined-only > "$work/undefined"

# The library must hold the code that runs every kernel step; otherwise there was nothing to check.
if ! grep -q 'every_step' "$work/defined"; then
  echo "The static library has no every_step symbol, so the link check read nothing." >&2
  exit 1
fi
needed=$(comm -23 "$work/undefined" "$work/defined")
if [ -n "$needed" ]; then
  echo "The kernel's static library needs symbols it does not define:" >&2
  echo "$needed" >&2
  exit 1
fi
echo "link check passed: $(wc -l < "$work/defined" | tr -d ' ') symbols defined, none needed from outside the library"
