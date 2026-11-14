# Snapshot contract (Spike 001D, design only)

Status: **implemented for sandboxed orbs (Spike 002)** with `docker commit`, keyed by
this contract's environment key. See [platform.md](platform.md). In the standalone
`orbd up` mode, `orbd` still only records the key and a planned manifest, and
`ManifestOnlyStore::restore` returns an error on purpose.

Code: `src/snapshot.rs`. Schema: `migrations/0004_snapshots.sql`.

## What a snapshot is

A **prepared environment** is what `.agents/setup` produces on a clean base: toolchains,
dependency trees, generated files. It is shared across orbs, threads, and users, so it must:

1. be a pure function of its inputs (the cache key), and
2. contain no workspace data and no credentials.

Everything else is per-orb **runtime state** and is never part of a snapshot. That covers
the SQLite database, spool, artifacts, hook logs, service logs, and `runtime/` credentials.

```diagram
┌─────────────────────────────── reusable (keyed) ───────────────────────────────┐
│ base image (by digest) + repo tree + setup script + lockfiles + hook config     │
│                           │ .agents/setup (no secrets)                          │
│                           ▼                                                     │
│                 prepared environment  ──publish──▶  snapshot store              │
└─────────────────────────────────────────────────────────────────────────────────┘
┌──────────────────────── per orb, never snapshotted ─────────────────────────────┐
│ orb.db · spool/ · artifacts/ · hooks/*.log · services/*.log · runtime/ (secrets)│
│ resume hook (receives ORB_SECRET_*), services, worker container                 │
└─────────────────────────────────────────────────────────────────────────────────┘
```

## Cache key

`key = "sha256:" + sha256(canonical_json(KeyComponents with repo_commit cleared))`

| Component | Source | Why |
|---|---|---|
| `schema` | `orbd-env-key/v2-isolated` | Invalidates environments provisioned under the old unrestricted network profile |
| `repo_tree` | `git rev-parse HEAD^{tree}` | Content-addressed. Two commits with the same tree share a key |
| `repo_commit` | `git rev-parse HEAD` | Recorded for humans; **excluded** from the hash |
| `repo_dirty` | `git status --porcelain` non-empty | Dirty trees are `cacheable: false` and are never published |
| `setup_digest` | sha256 of `.agents/setup` bytes plus mode bits, or `absent` | A setup change, including losing the exec bit, changes the environment |
| `lockfiles` | path → sha256 for known lockfiles, sorted (skips `.git`, `node_modules`, `target`, `.venv`, `vendor`, `.amp`) | Dependency inputs |
| `base_image_digest` | `docker image inspect --format {{.Id}}` | Immutable base. A tag is not a digest |
| `hook_config_digest` | sha256 of the `[hooks]` section of `.agents/orbd.toml` | Timeouts and required flags shape setup |
| `platform` | `os-arch` | Prepared binaries are architecture-specific |

Canonical encoding is `serde_json` over a fixed-order struct with `BTreeMap`s, so equal
inputs produce byte-identical encodings. The unit test
`env_key_is_deterministic_and_sensitive_to_each_input` checks four things:

- The key is deterministic.
- The key changes with the base image, the hook config, a committed lockfile, and the setup mode bits.
- The key is stable across an empty commit (new commit id, same tree).
- A dirty tree is not cacheable.

**Deliberate difference from Amp.** Amp's docs say changes to `.agents/setup` alone do not
invalidate an existing snapshot. This contract includes the setup digest because the spike
requires it: a stale setup must never be served as current.

## Exclusions (mandatory)

Every manifest must carry all of `snapshot::EXCLUDE`:
`.git/config`, `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa*`, `id_ed25519*`, `.ssh/`, `.aws/`,
`.config/gh/`, `.docker/config.json`, `.netrc`, `.npmrc`, `.pypirc`, `.amp/in/`, `.amp/portals/`.

`check_manifest` rejects a manifest that is missing any of these or that includes orb
control-plane state or credential paths. `check_not_inside` rejects an include root that
overlaps the orb state directory.

## Credential rules

- Setup runs with a scrubbed environment: an allowlist of `PATH`, `HOME`, `USER`, `LOGNAME`,
  `LANG`, `LC_ALL`, `TZ`, `TMPDIR`, plus `ORB_*` metadata. `ORB_SECRET_*` never reaches it. The
  e2e test checks that setup sees no secret names.
- Resume is the only hook that receives `ORB_SECRET_*`. It receives them as process environment,
  which orbd never writes to the DB or to disk. The e2e test greps the DB, WAL, hook logs, and
  `prepared/` for the secret value and requires no match.
- Snapshot publication must happen from a process that holds no runtime secrets, right after
  setup and before resume.

## Store API

```rust
pub trait SnapshotStore {
    fn lookup(&self, key: &EnvKey) -> Result<Option<SnapshotManifest>>;   // matching, unexpired
    fn publish(&self, key: &EnvKey, m: &SnapshotManifest) -> Result<()>;  // after setup succeeded, clean tree
    fn restore(&self, m: &SnapshotManifest, target: &Path) -> Result<()>; // before resume, in a fresh orb
    fn invalidate(&self, key: &str) -> Result<()>;
}
```

`SnapshotManifest { env_key, components, include, exclude, created_at, expires_at }`. The TTL is
72 h, matching Amp's reuse window.

Intended lifecycle, once implemented:

1. `orbd create` computes the key from inputs **before** setup runs.
2. On `lookup` hit: `restore`, mark provisioning `Provisioned` with `setup` recorded as
   `Restored` (a new hook status), and skip setup.
3. On a miss: run setup. If it succeeds on a clean tree, `publish`. A failed or timed-out setup
   never publishes. This is already true: `provision` only calls `publish` after success.
4. Activation then runs resume as normal. Resume is never part of a snapshot.

Today step 3 writes an `env_snapshots` row in state `Planned` (visible in `orbd status --json`).
`Published` is reserved for when capture exists.

## Not done yet (by design)

- Capturing or compressing filesystem layers, CRIU or memory snapshots, remote storage.
- Garbage collection of expired manifests.
- Verifying, at restore time, that the restored tree still hashes to `repo_tree`.
