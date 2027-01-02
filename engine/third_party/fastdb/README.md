# Pinned fastDB C/C++ Engine

Vendored from `https://github.com/New1Direction/fastDB` at commit `68d2a68`, with one change: on x86_64, `fastdb.cc`
asks the processor itself whether it has the CRC32 instruction (`cpu.h`, which is not from there). The static Linux
program is linked without libgcc, where the answers of the compiler's builtin are.

Files included:
- `fastdb.h`, `fastdb.cc` — core copy-on-write B+tree + WAL storage engine
- `typed.h` — typed tables and secondary indexes
- `local.h` — scoped agent memory, cosine recall, and replayable traces
- `execution.h` — durable external tool-call journal
- `fastdb_c.h`, `fastdb_c.cc` — minimal C11 ABI wrapper

Compiled by `crates/recode-ffi/build.rs` as static library `recode_fastdb`
(`-std=c++20 -fno-exceptions -fno-rtti`) and exposed exclusively through the
safe Rust module `crates/recode-ffi/src/fastdb.rs`.
