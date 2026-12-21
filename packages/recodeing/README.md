# recodeing (Bun / npm launcher)

Zero-dependency JavaScript launcher for **Recodeing**. On first run it downloads the prebuilt single-binary Rust release for macOS or Linux (`x64`/`arm64`), verifies its SHA256 checksum against the official GitHub Release, caches it locally, and forwards all CLI arguments straight to `recode`.

## Quick Start

> Not published to npm yet. The commands below work once it is.

```bash
# Run without installing permanently (Bun or Node)
bunx recodeing --version
bunx recodeing dashboard --demo
bunx recodeing desktop --demo

# Or install globally
bun add -g recodeing
recode --help
```

Set `RECODE_VERSION=v1.26.0` (defaults to the package release tag) to pin a specific release.
