# Pressings Slice 1 (Publish and View) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Any agent (Recodeing's, Claude Code, Codex) can publish a page that is kept with every
version and opens in a Pressings gallery on this Mac.

**Architecture:**
- **`recode-press` crate.** It holds the store (its own SQLite file, plus content-addressed
  blobs), the publishing rules, and one JSON contract that four front ends share: the agent tools,
  the MCP server, the CLI and the gallery API.
- **`recode press serve`.** A single process per Mac, listening on 127.0.0.1 at a saved port. It
  serves only:
  - sandboxed page content, which needs no token on loopback;
  - the gallery;
  - the gallery's token-protected API.
- **Dashboard integration.** The dashboard starts that process and frames its gallery, but never
  shares routes with it.

**Tech Stack:**
- Rust 2024 with MSRV 1.92.
- The pressings server: axum 0.8 and tokio. Storage: rusqlite 0.41 (bundled), sha2 and getrandom.
- The MCP server: rmcp 3.9, with the `server` and `transport-io` features added.
- `hegeltest` 0.54 for the properties.
- The gallery: plain JavaScript, tested with `node --test`.

**Spec:** `docs/design/2026-12-04-pressings.md` (approved 2026-12-04). This plan covers its slice 1.

## Global Constraints

- **Rust:** MSRV `rust-version = "1.92"` and edition 2024. Run `cargo fmt`. `scripts/lint.sh` must
  pass, and clippy treats warnings as errors.
- **Building:** build with `CARGO_INCREMENTAL=0`, and watch free disk space (`df -h /`).
- **Tests:**
  - No test touches the network; loopback is fine.
  - No test touches the real home or a real model. Tests set `RECODE_HOME` to a temporary
    folder.
  - No test spawns the test binary itself.
- **Wire contract:** `recode-pressing@v1`, written up in `spec/recode-pressing-v1.md`.
- **Tool names** are snake_case verbs: `publish_pressing`, `edit_pressing`, `read_pressing`,
  `list_pressings`, `get_pressing`, `delete_pressing`, `pressing_guide`.
- **Limits, copied from the spec:**

  | What | Limit |
  | --- | --- |
  | One page | 16 MiB |
  | Files per publish | 256 |
  | One file | 32 MiB |
  | One publish | 64 MiB |
  | All `old_text` in one edit call | 64 KiB |

  `index.html` must begin with `<!DOCTYPE html>` (case-insensitive, after an optional BOM and
  whitespace).
- **The pressings server:**
  - It has no dashboard routes (no `/api/shell`, no `/api/session`) and sets no cookie on any
    response.
  - Its content responses carry the CSP in Task 6.
- **The gallery token:**
  - Kept in `<data>/pressings/gallery.token`, mode `0600`.
  - Never printed in tool results, MCP results, or `recode press` output, except by
    `recode press open`, which hands it straight to the browser.
- **Who can share or confirm a delete:** only the gallery. The agent tools, MCP and CLI cannot.
- **Front end:** each gallery or dashboard file loaded at start stays under 20 kB
  (`.agents/uphill/rules.md`). The Pressings view loads lazily, as Climb does.
- **Docs:** every doc section ends with a `Limits` paragraph (`AGENTS.md` rule 12).
- **Names:** the feature is called Pressings. Never Easel or any other product's name.
- **Commits:**
  - Messages use `<type>: <description>` and end with
    `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
  - Nothing is pushed without the owner's word.

## Review Focus

1. **A folder with no `index.html` at its top.** Publishing it must fail with "index.html is
   missing at the top of the files", not publish a page that 404s. Test: Task 2.
2. **`edit_pressing` or `read_pressing` on an image or other non-UTF-8 file.** Must fail with
   "<path> is not a text file", leaving nothing changed. Test: Task 3.
3. **The saved port is taken when `recode press serve` starts.** The server must bind another
   port, rewrite `server.json`, and links printed afterwards must use the new port. Test: Task 6.
4. **`recode press publish` pointed at a project folder with `node_modules`.** It must refuse
   with "<n> files; the limit is 256" before reading any file's contents. Test: Task 8.
5. **Encoded traversal in content URLs** (`%2e%2e/`, `..%2f`, a backslash, an absolute path).
   Each must be a 404, never a file from outside that version. Test: Task 6.

---

### Task 1: The store: crate, database, ids and blobs

**Files:**
- Create: `crates/recode-press/Cargo.toml`, `crates/recode-press/src/{lib.rs,error.rs,db.rs,ids.rs,blobs.rs}`
- Create: `crates/recode-press/tests/it/{main.rs,store.rs}`
- Modify: `Cargo.toml` (workspace deps: add `base64 = "0.22"` if not already present; check
  `Cargo.lock` for the version in use)

**Interfaces:**
- Produces:
  - `pub struct Press`: holds `dir: PathBuf` and `conn: std::sync::Mutex<rusqlite::Connection>`.
  - `Press::open(data_dir: &Path) -> Result<Press, PressError>`. It uses
    `<data_dir>/pressings/`, creating it with mode `0700`.
  - `Press::data_version(&self) -> Result<i64, PressError>`: `PRAGMA data_version`.
  - `Press::dir(&self) -> &Path`: the pressings folder, `<data_dir>/pressings`. Everywhere in this
    plan, `data_dir` means Recodeing's data folder (`Dirs.data`), and `dir` means this pressings
    folder.
  - `pub struct PressingId(String)`, with `PressingId::new() -> PressingId` (128 random bits as
    26 characters of lowercase RFC 4648 base32, no padding),
    `PressingId::parse(&str) -> Result<PressingId, PressError>`, `as_str()`, and `Display`.
  - `blobs::put(dir: &Path, bytes: &[u8]) -> Result<String /* sha256 hex */, PressError>`: writes
    `<dir>/blobs/<hex[0..2]>/<hex>` through a temporary file and a rename, and does nothing if the
    blob already exists.
  - `blobs::path(dir: &Path, sha256: &str) -> PathBuf`.
  - `pub enum PressError`, with these variants:
    - `NotFound`
    - `Conflict { live: u32 }`
    - `MissingBase { live: u32 }`
    - `Invalid(String)`
    - `TooLarge(String)`
    - `NotHtml`
    - `NotText { path: String }`
    - `Newer { found: i64 }`
    - `NotPressings`
    - `Io(std::io::Error)`
    - `Sql(rusqlite::Error)`

    `Display` gives a message the model can act on. Task 3 adds `Edit(EditError)`.
- Database conventions, copied from `crates/recode-bots/src/db.rs:1-15`:
  - WAL, `synchronous=FULL`, foreign keys, and a busy timeout of 5 s;
  - `APPLICATION_ID: i32 = 0x5250_5253` (`RPRS`) and `SCHEMA_VERSION: i64 = 1`;
  - migrations kept in `user_version`;
  - a file written by a newer build is refused.
- Migration 1:
  ```sql
  CREATE TABLE pressings (
      id TEXT PRIMARY KEY NOT NULL, title TEXT NOT NULL, icon TEXT NOT NULL DEFAULT '',
      kind TEXT NOT NULL, live_version INTEGER NOT NULL,
      created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL,
      delete_requested_by TEXT, deleted_at_ms INTEGER);
  CREATE TABLE versions (
      pressing_id TEXT NOT NULL REFERENCES pressings(id), number INTEGER NOT NULL,
      label TEXT NOT NULL DEFAULT '', author TEXT NOT NULL, created_at_ms INTEGER NOT NULL,
      PRIMARY KEY (pressing_id, number));
  CREATE TABLE version_files (
      pressing_id TEXT NOT NULL, number INTEGER NOT NULL, path TEXT NOT NULL,
      sha256 TEXT NOT NULL, size INTEGER NOT NULL, media_type TEXT NOT NULL,
      PRIMARY KEY (pressing_id, number, path),
      FOREIGN KEY (pressing_id, number) REFERENCES versions(pressing_id, number));
  CREATE INDEX version_files_by_blob ON version_files(sha256);
  ```

- [ ] **Step 1: Write the failing tests** in `tests/it/store.rs`:
  - `opening_twice_keeps_one_schema`: two `Press::open` calls on one temporary folder both
    succeed, and `PRAGMA application_id` equals `0x5250_5253`.
  - `a_file_from_a_newer_build_is_refused`: set `user_version = 99`, then open, and match
    `Err(PressError::Newer { found: 99 })`.
  - `a_foreign_database_is_refused`: a SQLite file with another `application_id` gives
    `Err(PressError::NotPressings)`.
  - `ids_are_26_lowercase_base32_and_round_trip`: 1000 ids are distinct, each matches
    `^[a-z2-7]{26}$`, and `parse(id.as_str())` gives the id back.
  - `parse_rejects_anything_else`: `""`, `"../x"`, 25 and 27 characters, and uppercase are all
    `Invalid`.
  - `a_blob_is_stored_once_under_its_hash`: putting the same bytes twice returns the same hex,
    and exactly one file exists under `blobs/`.
- [ ] **Step 2: Run them and see them fail.** Run
  `CARGO_INCREMENTAL=0 cargo test -p recode-press --test it store`. Expected: compile errors,
  because the crate is empty.
- [ ] **Step 3: Implement `db.rs`, `ids.rs`, `blobs.rs`, `error.rs` and `Press::open`.** Use the
  interfaces above. For the database code, follow `recode-bots/src/db.rs`.
- [ ] **Step 4: Run them and see them pass.** Same command. Expected: 6 passed.
- [ ] **Step 5: Commit.**
  `git add crates/recode-press Cargo.toml Cargo.lock && git commit -m "feat: recode-press store for Pressings"`

### Task 2: Publishing: file rules, publish, and republish with a base version

**Files:**
- Create: `crates/recode-press/src/{files.rs,publish.rs}`
- Test: `crates/recode-press/tests/it/publish.rs`

**Interfaces:**
- Consumes: Task 1.
- Produces:
  - `pub enum Kind { Page }`, with serde value `"page"`.
  - `pub struct NewFile { pub path: String, pub bytes: Vec<u8> }`.
  - `pub struct PublishRequest`, with fields:
    - `pub id: Option<PressingId>`
    - `pub base_version: Option<u32>`
    - `pub title: Option<String>`
    - `pub icon: Option<String>`
    - `pub kind: Kind`
    - `pub label: String`
    - `pub author: String`
    - `pub files: Vec<NewFile>`
    - `pub remove: Vec<String>`
  - `pub struct Published { pub id: PressingId, pub version: u32, pub title: String, pub files: usize }`.
  - `Press::publish(&self, req: PublishRequest) -> Result<Published, PressError>`, in a single
    `BEGIN IMMEDIATE` transaction.
    - **Without `id`:** creates the pressing at version 1. `title` is required (1 to 120
      characters).
    - **With `id`:**
      - `base_version` is required; when it's missing, return `MissingBase { live }`.
      - When the base doesn't equal `live_version`, return `Conflict { live }`.
      - The new version is the live version's files, minus `remove`, overlaid with `files`.
        This keeps the other files, as Claude's artifacts do.
      - `title` and `icon` stay unchanged when `None`.
  - `files::validate_path(&str) -> Result<(), PressError>`. A path must be:
    - relative, with `/` separators and no empty segment;
    - free of `.` and `..` segments, backslashes, NUL, and segments that start with `.`;
    - at most 255 bytes long.
  - `files::media_type(path: &str) -> &'static str`. It covers: html, css, js, mjs, json, csv,
    txt, md, svg, png, jpg, jpeg, gif, webp, ico, mp4, webm, mp3, wav, woff, woff2, ttf, otf and
    wasm. Anything else is `application/octet-stream`.
  - Limit constants: `MAX_PAGE_BYTES` 16 MiB, `MAX_FILES` 256, `MAX_FILE_BYTES` 32 MiB,
    `MAX_PUBLISH_BYTES` 64 MiB.

- [ ] **Step 1: Write the failing tests:**
  - `a_first_publish_is_version_1_and_private`.
  - `republishing_needs_the_live_version`. With live at 2:
    - `base_version` 1 gives `Conflict { live: 2 }`;
    - no base gives `MissingBase { live: 2 }`;
    - base 2 gives version 3.
  - `a_republish_keeps_files_it_does_not_name` (`data.json` survives an `index.html`-only
    republish).
  - `remove_drops_a_file`.
  - `index_html_is_missing_at_the_top_of_the_files`: Review Focus 1. Only `site/index.html`
    gives `Invalid`, with exactly the text "index.html is missing at the top of the files".
  - `index_html_must_read_as_html`: `"hello"` gives `NotHtml`, and
    `"\u{feff}  <!doctype HTML>"` is accepted.
  - `limits_are_enforced`:
    - 257 files gives `TooLarge`, with a message containing "257 files; the limit is 256";
    - one file of 32 MiB + 1 gives `TooLarge`;
    - an `index.html` of 16 MiB + 1 gives `TooLarge`.
  - `bad_paths_are_refused`: `"/a"`, `"a/../b"`, `"a\\b"`, `".env"`, `"a//b"` and `""` are each
    `Invalid`.
  - `media_types_follow_the_extension`: `"x.JS"` gives `text/javascript`, and `"x.bin"` gives
    `application/octet-stream`.
- [ ] **Step 2: Run them and see them fail.** Run
  `CARGO_INCREMENTAL=0 cargo test -p recode-press --test it publish`. Expected: FAIL (not
  defined).
- [ ] **Step 3: Implement `files.rs` and `publish.rs`.** Check every limit and path before writing
  any blob. Then write the blobs, then the rows. Set `updated_at_ms` on every publish.
- [ ] **Step 4: Run them and see them pass.** Same command.
- [ ] **Step 5: Commit.** `git commit -am "feat: publishing and versions for Pressings"`, adding
  the new files first.

### Task 3: Edits, restore, reading, and the properties

**Files:**
- Create: `crates/recode-press/src/{edit.rs,read.rs}`
- Test: `crates/recode-press/tests/it/{edit.rs,read.rs,properties.rs}`
- Modify: `crates/recode-press/Cargo.toml` (dev-dependency `hegeltest.workspace = true`)

**Interfaces:**
- Consumes: Tasks 1 and 2.
- Produces:
  - `pub struct Edit { pub old_text: String, pub new_text: String }`.
  - `pub enum EditError { Empty { index: usize }, NotFound { index: usize }, Ambiguous { index: usize, count: usize }, TooLarge }`.
  - `pub fn apply_edits(text: &str, edits: &[Edit]) -> Result<String, EditError>`. Edits apply in
    order, each to the text as it stands after the ones before it. The sum of all `old_text`
    must be at most 64 KiB.
  - `pub struct EditRequest`, with fields:
    - `pub id: PressingId`
    - `pub base_version: u32`
    - `pub path: String`, defaulting to `"index.html"` at the contract layer
    - `pub edits: Vec<Edit>`
    - `pub label: String`
    - `pub author: String`
  - `Press::edit(&self, req: EditRequest) -> Result<Published, PressError>`. Same base rule as
    publish. A failed edit writes nothing, and its error is the new variant
    `PressError::Edit(EditError)`.
  - `Press::restore(&self, id: &PressingId, version: u32, author: &str) -> Result<Published, PressError>`:
    makes a new version whose files are exactly that version's, with the label
    `"restored from v{version}"`.
  - `pub struct Summary { pub id, pub title, pub icon, pub kind: Kind, pub version: u32, pub updated_at_ms: i64, pub delete_requested_by: Option<String> }`.
  - `pub struct VersionInfo { pub number: u32, pub label: String, pub author: String, pub created_at_ms: i64, pub files: Vec<FileInfo> }`.
  - `pub struct FileInfo { pub path, pub size: u64, pub media_type }`.
  - `pub struct Detail { pub summary: Summary, pub versions: Vec<VersionInfo> }`, newest first.
  - `pub struct ListFilter { pub query: Option<String>, pub kind: Option<Kind>, pub deleted: bool, pub limit: usize }`.
  - `Press::list(&self, &ListFilter) -> Result<Vec<Summary>, PressError>`, newest update first,
    with `limit` capped at 200.
  - `Press::get(&self, &PressingId) -> Result<Detail, PressError>`.
  - `pub struct TextPart { pub version: u32, pub path: String, pub total_lines: usize, pub text: String, pub next_offset: Option<usize> }`.
  - `Press::read_text(&self, id: &PressingId, version: Option<u32>, path: &str, offset: usize /* 1-based line */, limit: usize /* lines */) -> Result<TextPart, PressError>`.
    The returned text is at most 256 KiB, cut at a line boundary, with `next_offset` set when
    more remains.
  - `pub struct FileRef { pub blob: PathBuf, pub media_type: String, pub size: u64 }`.
  - `Press::open_file(&self, id: &PressingId, version: u32, path: &str) -> Result<FileRef, PressError>`.
    It returns `NotFound` when the pressing is deleted.

- [ ] **Step 1: Write the failing unit tests** in `tests/it/edit.rs` and `tests/it/read.rs`:
  - `apply_edits_replaces_each_old_text_found_once`.
  - `an_old_text_found_twice_is_ambiguous_and_changes_nothing`: `Ambiguous { index: 0, count: 2 }`.
  - `a_missing_old_text_changes_nothing`: `NotFound { index: 1 }` when only the second edit misses.
  - `edits_apply_to_the_text_as_it_stands`: edit 2 matches text that edit 1 created.
  - `an_empty_old_text_is_refused`.
  - `editing_a_stale_version_is_a_conflict`.
  - `a_non_text_file_is_refused`: Review Focus 2. Publish `logo.png` with bytes `[0x89, 0x50, 0xff, 0xfe]`.
    Then both `edit` and `read_text` with that path give `NotText { path: "logo.png" }`, and
    `live_version` is unchanged.
  - `read_text_pages_by_line`: a 10-line file read with offset 4 and limit 3 gives lines 4 to 6,
    `total_lines` 10, and `next_offset` `Some(7)`.
  - `a_restore_is_a_new_version_equal_to_the_old_one`.
  - `list_filters_by_words_in_the_title`.
  - `a_deleted_pressing_is_not_listed_and_its_files_are_not_found`: write it as `#[ignore]` with
    the reason "Task 4", and remove the ignore in Task 4.
- [ ] **Step 2: Write the Hegel properties** in `tests/it/properties.rs`, each a
  `#[hegel::test]`:
  - `edits_apply_exactly_or_not_at_all`:
    - Draw a text of 0 to 400 characters, and 1 to 4 edits whose `old_text` is either a drawn
      substring of the text or a drawn string.
    - Compute the expected result by hand: walk the edits in order and count occurrences in the
      current text. Count 0 gives `NotFound`, more than 1 gives `Ambiguous`, and exactly 1 gives
      `replacen(.., 1)`.
    - `apply_edits` must equal it.
  - `two_writers_never_lose_a_version`:
    - Two `Press` handles on one folder. Draw 2 to 12 steps; each picks a writer, and the
      writer publishes with the base it last saw.
    - Afterwards:
      - the version numbers are exactly 1..=n;
      - each `Conflict` named the live version at that moment;
      - every successful publish's base equalled the live version it replaced.
  - `a_restore_is_byte_for_byte`: draw 1 to 5 file sets (paths from a fixed list of 4, bytes 0
    to 64), publish them in turn, restore a drawn earlier version, and compare every file's bytes.
- [ ] **Step 3: Run them and see them fail.** Run
  `CARGO_INCREMENTAL=0 cargo test -p recode-press --test it`. Expected: FAIL (not defined).
- [ ] **Step 4: Implement `edit.rs` and `read.rs`.** A file is text when its bytes are valid
  UTF-8 and contain no NUL.
- [ ] **Step 5: Run them and see them pass.** Same command. Expected: all pass, with only the
  Task 4 test ignored.
- [ ] **Step 6: Commit.** `git commit -m "feat: edits, restore and reading for Pressings"`.

### Task 4: Delete requests, confirmed deletes, and cleanup

**Files:**
- Create: `crates/recode-press/src/delete.rs`
- Test: `crates/recode-press/tests/it/delete.rs`, plus a property in `properties.rs`

**Interfaces:**
- Consumes: Tasks 1 to 3.
- Produces:
  - `Press::request_delete(&self, id, author: &str) -> Result<(), PressError>`: sets
    `delete_requested_by`. Nothing is hidden yet.
  - `Press::keep(&self, id) -> Result<(), PressError>`: clears the request.
  - `Press::confirm_delete(&self, id, now_ms: i64) -> Result<(), PressError>`: sets
    `deleted_at_ms` and clears the request.
  - `Press::undelete(&self, id) -> Result<(), PressError>`.
  - `pub struct PurgeReport { pub pressings: usize, pub blobs: usize }`.
  - `Press::purge(&self, now_ms: i64) -> Result<PurgeReport, PressError>`:
    - removes the rows of pressings deleted more than 30 days ago (`PURGE_AFTER_MS = 30 * 86_400_000`);
    - then removes every blob file no remaining `version_files` row names.
  - Only `request_delete` will be reachable from agents (Task 5). `keep`, `confirm_delete` and
    `undelete` are reached only from the gallery API (Task 6).

- [ ] **Step 1: Write the failing tests:**
  - `a_request_hides_nothing`.
  - `keep_clears_a_request`.
  - `a_confirmed_delete_hides_the_pressing_and_undelete_brings_it_back`. Also remove the
    `#[ignore]` from Task 3's test.
  - `purge_waits_30_days`:
    - at 29 days nothing is removed;
    - at 31 days the rows and unshared blobs are gone.
  - `purge_keeps_a_blob_another_pressing_uses`.
  - The Hegel property `purge_never_removes_a_blob_in_use`: draw publishes across 1 to 3
    pressings, and confirm deletes with drawn ages. After `purge`, every blob a remaining
    version names exists, and its bytes still hash to its name.
- [ ] **Step 2: Run them and see them fail.** Run
  `CARGO_INCREMENTAL=0 cargo test -p recode-press --test it delete`.
- [ ] **Step 3: Implement `delete.rs`.** It runs in one transaction. Blob files are removed only
  after the transaction commits.
- [ ] **Step 4: Run all the crate's tests and see them pass.** Run
  `CARGO_INCREMENTAL=0 cargo test -p recode-press`.
- [ ] **Step 5: Commit.** `git commit -m "feat: confirmed deletes and cleanup for Pressings"`.

### Task 5: The contract `recode-pressing@v1`: tool definitions, JSON operations, page guide

**Files:**
- Create: `crates/recode-press/src/{contract.rs,ops.rs,csp.rs}` and `spec/recode-pressing-v1.md`
- Test: `crates/recode-press/tests/it/ops.rs`

**Interfaces:**
- Consumes: Tasks 1 to 4, plus `instance::saved_port` (Task 6). Until Task 6 lands, define
  `saved_port(dir: &Path) -> Option<u16>` in `ops.rs` reading `<dir>/server.json`, and move it in
  Task 6.
- Produces:
  - `pub enum ToolEffect { ReadOnly, Idempotent, NonIdempotent }`.
  - `pub struct ToolDef { pub name: &'static str, pub description: &'static str, pub input_schema: serde_json::Value, pub effect: ToolEffect }`.
  - `contract::tool_defs() -> Vec<ToolDef>`, holding these seven tools:

    | Tool | Effect | Input |
    | --- | --- | --- |
    | `publish_pressing` | NonIdempotent | `id?`, `base_version?`, `title?`, `icon?`, `kind?` (`"page"`), `label?`, `content?` (one HTML document, published as `index.html`), `files?` (`[{as, path}]`, where `path` is an absolute path to read), `remove?` (`[string]`) |
    | `edit_pressing` | NonIdempotent | `id`, `base_version`, `edits: [{old_text, new_text}]`, `path?`, `label?` |
    | `read_pressing` | ReadOnly | `id`, `version?`, `path?`, `offset?`, `limit?` (default 2000 lines) |
    | `list_pressings` | ReadOnly | `query?`, `kind?`, `limit?` (default 50, at most 200) |
    | `get_pressing` | ReadOnly | `id` |
    | `delete_pressing` | Idempotent | `id` |
    | `pressing_guide` | ReadOnly | nothing |

    - `content` and `files` together are invalid.
    - Each schema sets `"additionalProperties": false`.
  - `contract::is_tool(name: &str) -> bool`.
  - `contract::file_paths(input: &Value) -> Vec<PathBuf>`: the absolute `files[].path` values, for
    the gate's `CallFacts.reads`.
  - `ops::call(press: &Press, name: &str, input: Value, author: &str) -> Result<Value, OpError>`,
    with `pub struct OpError(pub String)`. The text of an `OpError` is what the model reads, and
    it never contains the gallery token.
    - **Result fields:**
      - every publish or edit result:
        `{id, version, title, files, url: {local, tailnet: null}, note}`;
      - `url.local` is `http://127.0.0.1:{port}/p/{id}/v/{version}/` when a port is saved, and
        `null` otherwise.
    - **`delete_pressing`** returns `{requested: true, note: "The person confirms or keeps it in the Pressings gallery."}`.
    - **Results that are text:** `read_pressing` returns `TextPart` as JSON, and `pressing_guide`
      returns `{text}`.
  - `csp::content_policy() -> String`: the content CSP shown in Task 6, built from these
    constants:
    - `SCRIPT_HOSTS = ["https://cdnjs.cloudflare.com", "https://cdn.jsdelivr.net/npm/", "https://cdn.jsdelivr.net/pyodide/", "https://cdn.jsdelivr.net/gh/python-visualization/", "https://unpkg.com", "https://cdn.tailwindcss.com", "https://code.jquery.com", "https://cdn.plot.ly"]`;
    - `STYLE_HOSTS = ["https://fonts.googleapis.com", "https://cdnjs.cloudflare.com", "https://cdn.jsdelivr.net/npm/", "https://unpkg.com"]`;
    - `FONT_HOSTS = ["https://fonts.gstatic.com", "https://cdnjs.cloudflare.com", "https://cdn.jsdelivr.net/npm/", "https://unpkg.com"]`.
  - `csp::guide_text() -> String`: the rules a page follows. It lists the host constants above,
    and it says:
    - start the page with `<!DOCTYPE html>`;
    - load your own files by relative path, never `/x.js`;
    - no requests to other hosts;
    - no `alert`, `confirm` or `prompt`; handle form submit in script;
    - links open outside;
    - the page gets `data-theme="light|dark"` on `<html>`;
    - the limits.

    Written in Recodeing's own words. Nothing is copied from Claude's documentation.

- [ ] **Step 1: Write the failing tests:**
  - `the_seven_tools_have_valid_names_and_object_schemas`: each name matches
    `^[a-z][a-z_]{1,63}$` and is a verb phrase from the list above, and each schema has
    `"type": "object"`.
  - `publish_with_content_then_edit_round_trips`: publish
    `{title: "Report", content: "<!DOCTYPE html><p>a</p>"}`, then edit with `base_version` 1,
    replacing `a` with `b`. `read_pressing` then shows `b`, at version 2.
  - `publish_reads_files_from_absolute_paths`.
  - `a_relative_file_path_is_refused`: the message contains "must be an absolute path".
  - `content_and_files_together_are_refused`.
  - `unknown_fields_are_refused`.
  - `a_url_is_given_only_when_a_port_is_saved`.
  - `no_result_or_error_contains_the_gallery_token`: write `gallery.token`, run every tool once
    with good input and once with bad input, and assert the token is not in any serialized
    output.
  - `the_guide_lists_every_allowed_host`.
- [ ] **Step 2: Run them and see them fail.** Run
  `CARGO_INCREMENTAL=0 cargo test -p recode-press --test it ops`.
- [ ] **Step 3: Implement `contract.rs`, `ops.rs` and `csp.rs`.** Then write
  `spec/recode-pressing-v1.md`, in the shape of `spec/recode-pedal-v1.md`. It has:
  - the seven tools, with input and output shapes;
  - errors;
  - the content URL form;
  - the CSP;
  - the limits;
  - a Limits paragraph: the tailnet link is always `null` in slice 1, and the only kind is
    `page`.
- [ ] **Step 4: Run them and see them pass.** Same command.
- [ ] **Step 5: Commit.** `git commit -m "feat: recode-pressing@v1 contract and operations"`.

### Task 6: `recode press serve`: one instance, sandboxed content, gallery shell, API

**Files:**
- Create: `crates/recode-press/src/instance.rs`, `crates/recode-press/src/serve/{mod.rs,content.rs,api.rs}`
- Create: `crates/recode-press/gallery/{index.html,gallery.css,gallery.js,gallery-model.js}`. These
  are placeholders that embed and load; Task 7 fills them in.
- Test: `crates/recode-press/tests/it/{instance.rs,serve.rs}`
- Modify: `crates/recode-press/Cargo.toml` (axum, tokio, base64)

**Interfaces:**
- Consumes: Tasks 1 to 5.
- Produces, in `instance.rs`. Functions taking `dir` take the pressings folder (`Press::dir()`, or
  `paths(data_dir).dir`); functions taking `data_dir` take `Dirs.data`.
  - `pub struct Paths { pub dir, pub lock, pub server_json, pub token }` and
    `instance::paths(data_dir: &Path) -> Paths`.
  - `pub struct ServerInfo { pub port: u16, pub pid: u32 }`, stored as `server.json`.
  - `instance::saved_port(dir: &Path) -> Option<u16>`, moved here from `ops.rs`.
  - `instance::gallery_token(dir: &Path) -> Result<String, PressError>`: 32 random bytes,
    hex-encoded, created once with mode `0600`.
  - `instance::running(data_dir: &Path) -> Result<Option<ServerInfo>, PressError>`: true when
    `serve.lock` is held by another process (`std::fs::File::try_lock`, stable since 1.89) and
    `server.json` can be read.
  - `instance::ensure_running(data_dir: &Path, exe: &Path) -> Result<ServerInfo, PressError>`:
    - when no server is running, spawn `exe press serve` detached, with null stdio and
      `process_group(0)`;
    - then poll for up to 5 s until `running` returns `Some` and `GET /healthz` answers;
    - callers pass `std::env::current_exe()`, and only from `crates/recode/src/main.rs`.
  - `instance::local_origin(port) -> String`, giving `http://127.0.0.1:{port}`.
- Produces, in `serve`:
  - `serve::run(data_dir: PathBuf) -> Result<(), PressError>`, which does this in order:
    1. Take the lock. If another process holds it, print
       `Pressings is already running on port {port}` and return `Ok`.
    2. Bind `127.0.0.1:{saved port}`. If that fails, bind port 0 and save the new port.
    3. Write `server.json`.
    4. Run `purge(now)` at start and every 24 h.
    5. Serve until `POST /api/stop`, SIGTERM or SIGINT, then remove `server.json`.
- Routes, all requiring `Host` to be exactly `127.0.0.1:{port}` (anything else gets 421):

  | Route | What it does |
  | --- | --- |
  | `GET /healthz` | Returns `{"ok":true,"pid":..}`. No token. |
  | `GET /p/{id}/v/{n}/` and `GET /p/{id}/v/{n}/{*path}` | Page content. No token. 404 for an unknown or deleted pressing, version or path, or a path that fails `files::validate_path` after percent-decoding. `?theme=light` or `?theme=dark` on an HTML file adds `data-theme` to the first `<html` tag. |
  | `GET /`, `/gallery.css`, `/gallery.js`, `/gallery-model.js` | The embedded gallery files (`include_bytes!`). |
  | `GET /api/pressings?kind=&q=&deleted=` | `{pressings: [Summary], counts: {all, page}, recent: [{id, title}]}`. `recent` holds the 8 most recently updated. |
  | `GET /api/pressings/{id}` | `Detail`. |
  | `POST /api/pressings` | Upload: `{title, files: [{path, base64}]}`, with a body limit of 90 MiB. Author is `"you (gallery)"`. |
  | `POST /api/pressings/{id}/restore` `{version}` | Restore that version. |
  | `POST /api/pressings/{id}/delete` | Confirm a delete. |
  | `POST /api/pressings/{id}/keep` | Keep it, clearing the request. |
  | `POST /api/pressings/{id}/undelete` | Bring it back. |
  | `GET /api/wait?since={data_version}` | Answers when `data_version` changes (checked every 500 ms), or after 25 s. |
  | `POST /api/stop` | Stops the server. |

  - Every `/api/*` route requires `Authorization: Bearer {token}`. Every POST also requires
    `Origin: http://127.0.0.1:{port}`.
  - Every other path gives 404.
- Content response headers:
  - `Content-Type` is the stored media type.
  - `X-Content-Type-Options: nosniff`.
  - `Referrer-Policy: no-referrer`.
  - `Cache-Control: private, max-age=31536000, immutable`.
  - `Access-Control-Allow-Origin: *`, so a sandboxed page can `fetch()` its own JSON.
  - CSP, exactly:
    ```
    sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox; default-src 'none';
    script-src 'self' 'unsafe-inline' 'unsafe-eval' 'wasm-unsafe-eval' blob: {SCRIPT_HOSTS};
    style-src 'self' 'unsafe-inline' {STYLE_HOSTS}; font-src 'self' data: {FONT_HOSTS};
    img-src 'self' data: blob:; media-src 'self' data: blob:; connect-src 'self';
    worker-src 'self' blob:; frame-src 'none'; object-src 'none'; base-uri 'none';
    form-action 'none'; frame-ancestors 'self' http://127.0.0.1:*
    ```
- Gallery shell CSP:
  ```
  default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:;
  connect-src 'self'; frame-src 'self'; base-uri 'none'; form-action 'none';
  frame-ancestors 'self' http://127.0.0.1:*
  ```
  Also `Cache-Control: no-store` and `nosniff`.
- No response sets a cookie.

- [ ] **Step 1: Write the failing tests** in `tests/it/serve.rs`. They start `serve::run` on a
  tokio task with a temporary data folder, and talk to it with `reqwest` over loopback.
  - `content_needs_no_token_and_carries_the_sandbox_csp`: compare the header to
    `csp::content_policy()`. The CSP starts with `sandbox allow-scripts` and contains no
    `allow-same-origin`.
  - `every_route_refuses_a_foreign_host`: `Host: example.ts.net` gives 421 on `/`, `/p/..`, `/api/pressings` and `/healthz`.
  - `the_api_needs_the_token_and_writes_need_the_origin`: no token gives 401, a wrong token gives
    401, and a POST with the token but `Origin: null` gives 403.
  - `traversal_is_never_served`: Review Focus 5. `/p/{id}/v/1/%2e%2e/%2e%2e/server.json`,
    `/p/{id}/v/1/..%2fgallery.token`, `/p/{id}/v/1/a%5cb` and `/p/{id}/v/1//etc/passwd` all give
    404.
  - `no_response_sets_a_cookie`: no `Set-Cookie` header on any route above.
  - `there_are_no_dashboard_routes`: `/api/shell/exec`, `/api/session` and `/ws` give 404.
  - `theme_is_added_to_the_html_tag`: `<!DOCTYPE html><html lang=en>` with `?theme=dark` becomes
    `<html data-theme="dark" lang=en>`. Any other theme value is ignored.
  - `a_deleted_pressing_is_404`.
  - `wait_answers_after_a_publish`: start `GET /api/wait?since={v}`, publish through `Press`, and
    the wait answers in under 3 s.
  - `stop_ends_the_server_and_removes_server_json`.
- [ ] **Step 2: Write the failing tests** in `tests/it/instance.rs`:
  - `a_second_server_steps_aside`: a second `serve::run` on the same folder returns `Ok` while the
    first keeps serving.
  - `a_taken_port_moves_the_server_and_links_follow`: Review Focus 3.
    1. Save port P in `server.json`.
    2. Occupy P with a `TcpListener`.
    3. Start `serve::run`.
    4. `server.json` now has a different port Q, `/healthz` answers on Q, and a
       `publish_pressing` result's `url.local` contains `:{Q}/`.
  - `the_token_file_is_private`: mode `0o600`, and the same value on a second call.

  `ensure_running` is not tested here, because it spawns a binary. It is covered by the CLI test
  in Task 8.
- [ ] **Step 3: Run them and see them fail.** Run
  `CARGO_INCREMENTAL=0 cargo test -p recode-press --test it serve instance`.
- [ ] **Step 4: Implement `instance.rs` and `serve/`.**
  - Percent-decode the path, then run `files::validate_path` on it, and only then look the file
    up.
  - Compare tokens in constant time, as `crates/recode-server/src/lib.rs:831-837` does.
- [ ] **Step 5: Run them and see them pass.** Same command, then `cargo test -p recode-press`.
- [ ] **Step 6: Get a security review.** Dispatch a fresh `security-reviewer` subagent on
  `crates/recode-press/src/serve/` and `instance.rs`, with the spec's sections "Page content and
  safety" and "Who can open what". Fix CRITICAL and HIGH findings before committing.
- [ ] **Step 7: Commit.** `git commit -m "feat: recode press serve with sandboxed page content"`.

### Task 7: The gallery

**Files:**
- Modify: `crates/recode-press/gallery/{index.html,gallery.css,gallery.js,gallery-model.js}`
- Test: `crates/recode-press/tests/gallery.test.cjs`
- Modify: `scripts/check.sh` (add `node --test crates/recode-press/tests/gallery.test.cjs` beside
  the other `node --test` lines)

**Interfaces:**
- Consumes: Task 6's API and routes.
- Produces:
  - `gallery-model.js`, plain functions exported through `module.exports` when that exists, and
    as `globalThis.PressingsModel` otherwise:
    - `relativeTime(nowMs, thenMs) -> string`: `"just now"` under 60 s, then `"N min ago"`,
      `"N h ago"`, `"N days ago"` under 14 days, then `"Mon D"`;
    - `cardMeta(summary, nowMs) -> string`, giving `"page · 7 min ago · private"`;
    - `tokenFromHash(hash) -> string | null`, which reads `#token=<hex64>`;
    - `sidebarCounts(response) -> [{key, label, count}]`, giving All and then Pages. A kind with
      0 pressings is hidden, except All.
  - Messages the gallery exchanges with the dashboard frame:
    - it posts `{type: "recode:pressings:ask"}` to `window.parent` when "Ask an agent" is used;
    - it accepts `{type: "recode:pressings:theme", vars: {bg, panel, card, text, muted, border, accent}}`
      only when `event.source === window.parent` and the origin matches
      `^http://127\.0\.0\.1:\d+$`.
- What the person sees:
  - **Sidebar,** in this order:
    - New, which opens a menu with "Ask an agent" (shown only when `window.parent !== window`)
      and "Upload files" (a file input that accepts several files or a folder);
    - All, with its count, then Pages, with its count;
    - Recent: the last 8 titles;
    - Deleted;
    - "Stop serving" at the bottom.
  - **Grid of cards.** Each card has:
    - a title card: the title on a tinted panel, with a picture in slice 3;
    - the title, then `cardMeta`;
    - a banner reading "{author} asked to delete this · Delete · Keep" when a delete was
      requested.
  - **Page view:**
    - the page in `<iframe src="/p/{id}/v/{n}/?theme={light|dark}">`, with no `sandbox`
      attribute, because the CSP header sandboxes it;
    - a version list: number, label, author and relative time for each version;
    - "Restore this version" when the version shown isn't the live one;
    - "Open in a new window", as an `<a target="_blank" rel="noopener">`;
    - Delete, behind an in-page confirm, never `confirm()`.
  - **Live updates:** the gallery loops on `GET /api/wait`, and reloads the list on every answer.
  - **The token:** taken from the hash on load, kept in sessionStorage, and removed from the URL
    with `history.replaceState`.
  - **Without a token,** the page shows: "Open Pressings from Recodeing, or run `recode press open`."
- Each file stays under 20 kB.

- [ ] **Step 1: Write the failing node tests:**
  - `relative times read like a person wrote them`: 30 s gives "just now", 7 min gives
    "7 min ago", 3 h gives "3 h ago", and 2 days gives "2 days ago".
  - `card meta is kind, when, and who can see it`.
  - `the token comes only from #token= with 64 hex characters`.
  - `empty kinds are hidden but All stays`.
  - `every gallery file is under 20 kB`, reading the four files' sizes.
- [ ] **Step 2: Run them and see them fail.** Run
  `node --test crates/recode-press/tests/gallery.test.cjs`.
- [ ] **Step 3: Implement the four files.**
  - Use the dashboard's tokens for colour (`--bg --panel --card --text --muted --border`, with
    `--mint` as the accent), with `prefers-color-scheme` defaults when the gallery has no parent.
  - Each card is a `<button>`; keyboard focus is visible; targets are 44 px.
- [ ] **Step 4: Run them and see them pass.** Same command, then
  `CARGO_INCREMENTAL=0 cargo test -p recode-press`, because the files are embedded.
- [ ] **Step 5: Commit.** `git commit -m "feat: Pressings gallery"`.

### Task 8: `recode press` commands and the MCP server

**Files:**
- Create: `crates/recode-press/src/mcp.rs`, `crates/recode/src/press.rs`
- Modify:
  - `Cargo.toml`: the workspace `rmcp` features gain `"server"` and `"transport-io"`;
  - `crates/recode-press/Cargo.toml`;
  - `crates/recode/Cargo.toml`;
  - `crates/recode/src/main.rs`: a `mod press;`, a `Command::Press { #[command(subcommand)] action: press::Action }`
    variant, and its dispatch beside `Command::Mcp` (main.rs:1130);
  - `docs/MCP_GUIDE.md`: a section "Publish pages from other agents".
- Test: `crates/recode/tests/press_cli.rs`, `crates/recode-press/tests/it/mcp.rs`

**Interfaces:**
- Consumes: Tasks 5 and 6 (`contract::tool_defs`, `ops::call`, `instance::*`, `serve::run`).
- Produces, in `mcp.rs`:
  - `recode_press::mcp::serve_stdio(press: Arc<Press>) -> Result<(), PressError>`.
  - A `struct PressMcp { press: Arc<Press> }` that implements rmcp 3.9's `ServerHandler` by hand,
    without macros, so the schemas come only from `contract::tool_defs()`:
    - `get_info`: name `"recode-pressings"`, the tools capability, and instructions that point to
      `pressing_guide`.
    - `list_tools`: `tool_defs()` mapped to `rmcp::model::Tool`.
    - `call_tool`: the author is the MCP client's `clientInfo.name`, or `"an MCP client"` when
      it's missing. It runs `ops::call` on `spawn_blocking`, then returns success with one text
      part (pretty JSON), or an error result with the `OpError` text.
  - The exact method signatures are in `rmcp-3.9.0/src/handler/server.rs`. Serve with
    `PressMcp{..}.serve(rmcp::transport::stdio()).await?.waiting().await`.
- Produces, in `press.rs`: `#[derive(Subcommand)] pub(super) enum Action`, with these
  subcommands:

  | Subcommand | What it does |
  | --- | --- |
  | `Serve` | Runs `serve::run(dirs.data)`. |
  | `Mcp` | `ensure_running`, then `serve_stdio`. |
  | `Publish { paths: Vec<PathBuf>, --title, --id, --base-version, --label, --remove <path>... }` | A single `.html` file is published as `index.html`. A single directory publishes its files, recursively, relative to that directory. Prints the result JSON. |
  | `List { query: Option<String> }` | Lists pressings. |
  | `Get { id }` | Shows one pressing. |
  | `Read { id, --version, --path }` | Reads a file of a version. |
  | `Open` | `ensure_running`, then opens `http://127.0.0.1:{port}/#token={token}` with the system opener (`open` on macOS, `xdg-open` elsewhere). Prints nothing. |
  | `Stop` | `POST /api/stop` with the token, sent through `reqwest`; prints "Stopped." or "Pressings was not running." |

  - `pub(super) async fn run(action: Action) -> anyhow::Result<()>`.
  - `Publish` counts files before reading any of them (Review Focus 4).
  - `Mcp`, `Publish` and `Open` call `instance::ensure_running(&dirs.data, &std::env::current_exe()?)`,
    unless `RECODE_PRESS_AUTOSTART=0`.
  - There is no share subcommand and no delete-confirm subcommand.

- [ ] **Step 1: Write the failing tests:**
  - In `crates/recode/tests/press_cli.rs`, running the built `recode` with a temporary
    `RECODE_HOME` and `RECODE_PRESS_AUTOSTART=0`:
    - `publish_a_file_then_list_and_read_it`.
    - `publish_refuses_a_folder_over_256_files_before_reading`: Review Focus 4. Use 300 files,
      one of them unreadable (mode `000`). The message contains "300 files; the limit is 256",
      and it's not a permission error.
    - `there_is_no_share_or_confirm_command`: `recode press share` and `recode press delete` exit
      non-zero, with clap's unrecognized-subcommand message.
    - `serve_then_stop`: spawn `recode press serve`, wait for `server.json`, run
      `recode press stop`, and the serve process exits 0.
  - In `crates/recode-press/tests/it/mcp.rs`, using an rmcp client over `tokio::io::duplex`
    against `PressMcp` (client features are already enabled in the workspace):
    - `lists_the_seven_tools`.
    - `publish_through_mcp_records_the_client_name_as_author`: client name `"test-agent"`, and
      `get_pressing` shows author `"test-agent"`.
    - `a_bad_call_is_an_error_result_not_a_protocol_error`.
- [ ] **Step 2: Run them and see them fail.** Run
  `CARGO_INCREMENTAL=0 cargo test -p recode --test press_cli`, then
  `CARGO_INCREMENTAL=0 cargo test -p recode-press --test it mcp`.
- [ ] **Step 3: Implement `mcp.rs`, `press.rs` and the `main.rs` wiring.** Write the
  `MCP_GUIDE.md` section, with:
  - Claude Code: `claude mcp add pressings -- recode press mcp`;
  - Codex, in `~/.codex/config.toml`: `[mcp_servers.pressings]` with `command = "recode"` and
    `args = ["press", "mcp"]`;
  - a Limits paragraph.
- [ ] **Step 4: Run them and see them pass.** Same commands.
- [ ] **Step 5: Commit.** `git commit -m "feat: recode press commands and MCP server"`.

### Task 9: Built-in agent tools

**Files:**
- Create: `crates/recode-agent/src/pressings.rs`
- Modify:
  - `crates/recode-agent/src/lib.rs`:
    - a field `pressings: Option<Arc<recode_press::Press>>`, set to `None` in the constructors
      (beside `memory_dir: None` at :555);
    - `pub fn set_pressings(&mut self, press: Arc<recode_press::Press>)`;
    - `builtin_tools` (around :1617), which gets `tools.extend(pressings::specs())` inside the
      `AgentProfile::Normal` branch when the field is `Some`;
    - dispatch beside `ask_choice` (around :2618), which gets
      `if recode_press::contract::is_tool(&call.name) { return self.call_pressing(call, spec, gate_channels, ask, cancel).await; }`.
  - `crates/recode-agent/Cargo.toml`.
  - `crates/recode/src/main.rs`: next to `set_memory_dir` (around :2526), open
    `recode_press::Press::open(&dirs.data)` on `spawn_blocking`, then call `agent.set_pressings`.
    A failure prints one warning line on stderr, and the session goes on without the tools.
  - `docs/TOOLS.md`:
    - remove `pressing` from "Not built yet" (TOOLS.md:477);
    - add a section for the seven tools, with a Limits paragraph.
  - `docs/NAMES.md`:
    - :51 Artifacts → Pressings goes from `planned` to `partial`;
    - :127 `artifact` → `pressing` becomes the seven verb names, `partial`.
- Test: `crates/recode-agent/tests/pressings.rs`

**Interfaces:**
- Consumes: Task 5 (`tool_defs`, `is_tool`, `file_paths`, `ops::call`, `ToolEffect`).
- Produces:
  - `pressings::specs() -> Vec<ToolSpec>`, mapping each `ToolDef` to `ToolSpec::builtin`:
    - `ReadOnly` → `Effect::ReadOnly`;
    - `Idempotent` → `Effect::IdempotentEffect`;
    - `NonIdempotent` → `Effect::NonIdempotentEffect`.
  - `call_pressing` follows `call_notes` (lib.rs:3470-3545):
    1. Run the gate with `CallFacts { reads: contract::file_paths(&call.input), ..Default::default() }`.
    2. On `Allow`, run `ops::call(&press, &call.name, call.input.clone(), &author)` in
       `spawn_blocking`. The author is `format!("Recodeing ({})", model_id)`.
    3. Return `ToolOutput::ok(pretty_json).with_data(value)`, or `ToolOutput::error(op_error.0)`.

- [ ] **Step 1: Write the failing tests:**
  - `the_tools_appear_only_when_pressings_is_set`.
  - `publish_pressing_through_the_agent_writes_a_version`: the mock provider script calls
    `publish_pressing` with content. `Press::list` then shows one pressing, whose author starts
    with `"Recodeing ("`.
  - `file_paths_reach_the_gate_as_reads`: with a gate rule that blocks reads outside the
    project, a `files[].path` of `/etc/hosts` is blocked and nothing is published.
  - `a_failed_publish_is_a_tool_error_the_model_can_read`.

  Follow the mock-provider setup of `crates/recode-agent/tests/ask_choice.rs`.
- [ ] **Step 2: Run them and see them fail.** Run
  `CARGO_INCREMENTAL=0 cargo test -p recode-agent --test pressings`.
- [ ] **Step 3: Implement** `pressings.rs` and the `lib.rs` and `main.rs` wiring. Update
  `TOOLS.md` and `NAMES.md`.
- [ ] **Step 4: Run them and see them pass.** Run the same command, then
  `CARGO_INCREMENTAL=0 cargo test -p recode-agent` to check nothing else changed.
- [ ] **Step 5: Commit.** `git commit -m "feat: Pressings tools for Recodeing's agent"`.

### Task 10: The dashboard's Pressings view, autostart, and the Mac app menu

**Files:**
- Create: `crates/recode-server/src/pressings_api.rs`, `crates/recode-server/ui/pressings-view.js`
- Modify:
  - `crates/recode-server/src/lib.rs`:
    - `mod pressings_api;`;
    - a `DashboardConfig` field `pressings_origin: Option<String>`;
    - `apply_security_headers` (:897), whose `frame-src` becomes `'self' {pressings_origin}`
      when it's set;
    - a route `GET /api/pressings/session`.
  - `crates/recode-server/ui/index.html`: a rail button `nav-pressings` beside `nav-bots` (:104),
    and `<section id="pressings-view" role="tabpanel" hidden>`.
  - `crates/recode-server/ui/dashboard.js`:
    - the id list (~:438);
    - `getViewMap` (:1475), with `pressings: {nav, panel, label: "Pressings", shortLabel: "Pressings"}`;
    - `ensureViewLoaded` (:1491), which lazy-loads `/pressings-view.js` the way `loadClimb`
      does (:4194);
    - `validViews` (:990);
    - a command-palette entry (~:9140).
  - The `ui_asset!` routes for `pressings-view.js` (lib.rs:460-556).
  - `crates/recode/src/main.rs`: in the `Command::Dashboard` and `Command::Desktop` paths, before
    `Dashboard::bind`, call `instance::ensure_running(&dirs.data, &current_exe)`.
    - It is skipped when `--demo` is given or `RECODE_PRESS_AUTOSTART=0` is set.
    - On success it sets `pressings_origin`. On error, print one warning line, leave
      `pressings_origin` as `None`, and the dashboard goes on.
  - `packaging/macos/RecodeingApp.swift`: an app-menu item "Stop Serving Pressings" that runs
    the bundled `recode press stop`.
  - `docs/DASHBOARD.md`: the Pressings view, the widened `frame-src`, and a Limits paragraph.
  - `crates/recode-server/ui/src/browser_os.ts`: a stub for `/api/pressings/session` that answers
    `{origin: null}`, so the demo shows "Pressings isn't available in the demo".
- Test: unit tests in `crates/recode-server/src/pressings_api.rs` and `lib.rs`, and
  `crates/recode-server/tests/pressings-view.test.cjs`, added to `scripts/check.sh`.

**Interfaces:**
- Consumes:
  - Task 6: `instance::saved_port`, `instance::gallery_token`, `instance::local_origin`.
  - Task 7: the gallery message types.
- Produces:
  - `GET /api/pressings/session`, behind the dashboard's `api_authenticated(.., require_origin: true)`.
    It returns `{origin, token}`, or `{origin: null}` when `pressings_origin` is `None`.
  - `pressings-view.js`, exporting `globalThis.RecodePressings = { open(panel) }`:
    - **Framing:** it fetches the session, then creates
      `<iframe src="{origin}/#token={token}" title="Pressings">` inside the panel. It never
      sandboxes this frame, because the gallery is Recodeing's own code on its own origin.
    - **Theme:** it posts `recode:pressings:theme` with computed values of `--bg --panel --card --text --muted --border --mint`,
      once on load and again on every appearance change.
    - **"Ask an agent":** on `recode:pressings:ask`, and only if
      `event.source === frame.contentWindow && event.origin === origin`, it switches to the
      chat view and puts `Make a page and publish it with publish_pressing: ` in the composer.
      It never sends.
- Payloads, test names and failure modes are fixed below. The `RecodeingApp.swift` change carries
  no automated test; it is checked by hand in Task 11.

- [ ] **Step 1: Write the failing tests:**
  - In `lib.rs` tests:
    - `frame_src_names_the_pressings_origin_when_set`;
    - `frame_src_is_self_only_without_pressings`.
  - In `pressings_api.rs` tests:
    - `session_needs_dashboard_auth_and_origin`;
    - `session_returns_origin_and_token`;
    - `session_says_null_without_pressings`.
  - In `pressings-view.test.cjs`, loading `pressings-view.js` in a small DOM shim, as
    `climb.test.cjs` does:
    - `an ask from another frame or origin is ignored`;
    - `an ask from the gallery fills the composer and never sends`;
    - `the file stays under 20 kB`.
- [ ] **Step 2: Run them and see them fail.** Run
  `CARGO_INCREMENTAL=0 cargo test -p recode-server pressings frame_src`, then
  `node --test crates/recode-server/tests/pressings-view.test.cjs`.
- [ ] **Step 3: Implement** everything listed under Files. Then run `scripts/build-ui.sh`, but
  only if `browser_os.ts` changed.
- [ ] **Step 4: Run them and see them pass.** Run the same commands, then
  `CARGO_INCREMENTAL=0 scripts/check.sh`.
- [ ] **Step 5: Commit.** `git commit -m "feat: Pressings view in the dashboard"`.

### Task 11: Acceptance, and the user doc

**Files:**
- Create: `docs/PRESSINGS.md`, in the shape of `docs/BOTS.md`. Its sections:
  - what it is;
  - turning it on (nothing to do; the dashboard starts it);
  - publishing from Recodeing, Claude Code and Codex;
  - the gallery;
  - how it works (the process, storage paths, the CSP);
  - the HTTP API table;
  - stopping it, and removing it (`recode press stop`; delete `<data>/pressings/`);
  - Limits:
    - local only until slice 2;
    - the kind is always `page`;
    - no sharing, comments or pictures until slice 3;
    - no page abilities until slices 4 and 5;
    - software running as you with a shell can act as you.
- Modify: `docs/README.md`, if it has an index of feature docs.

- [ ] **Step 1: Run the whole check.** Run `CARGO_INCREMENTAL=0 scripts/check.sh` and
  `scripts/lint.sh`. Expected: both exit 0.
- [ ] **Step 2: Check the sandbox in WebKit,** using the built binary and a temporary
  `RECODE_HOME`:
  1. Publish a page whose script does three things:
     - `fetch("data.json")` and print the result in the page;
     - try `parent.sessionStorage`, and print "blocked" on the exception;
     - try `fetch("/api/pressings")`, and print the status or "blocked".
  2. Load it in the Recodeing app's WebKit, through the offscreen WKWebView checker, and read the
     printed text.
  3. Expected: the data appears, `sessionStorage` is blocked, and the API call is refused. If
     `fetch("data.json")` fails under the sandbox, fix the content route's CORS or CSP, add a test
     to `serve.rs`, and repeat.
- [ ] **Step 3: Ask the owner before spending model credit.** Steps 4 to 6 run real models. Ask
  the owner once, and continue only on a yes.
- [ ] **Step 4: Recodeing's agent.** Run `recode` with a temporary `RECODE_HOME` and the owner's
  usual provider, with the prompt: "Make a one-page HTML report titled 'Acceptance: Recodeing'
  and publish it with publish_pressing."
- [ ] **Step 5: Claude Code.** Use a scratch MCP config file holding only `pressings` (command:
  the built `recode`, args `["press","mcp"]`, env `RECODE_HOME` set to the same temporary
  folder):
  `claude -p "Make a one-page HTML report titled 'Acceptance: Claude Code' and publish it with the pressings publish_pressing tool." --mcp-config <scratch.json> --allowedTools mcp__pressings__publish_pressing`.
  Never `claude mcp add` against the owner's real config.
- [ ] **Step 6: Codex.** Run
  `codex exec -c 'mcp_servers.pressings.command="<built recode>"' -c 'mcp_servers.pressings.args=["press","mcp"]' -c 'mcp_servers.pressings.env={RECODE_HOME="<tmp>"}' "Make a one-page HTML report titled 'Acceptance: Codex' and publish it with publish_pressing."`
- [ ] **Step 7: Check.** Run `RECODE_HOME=<tmp> recode press list`. Expected: three pressings,
  with authors `Recodeing (…)`, `claude-code` (or the client name Claude Code sends) and Codex's
  client name. Then open the gallery with `RECODE_HOME=<tmp> recode press open` in ego-browser,
  not Playwright. Take a screenshot of the grid; it contains no token. Then open each page.
- [ ] **Step 8: Write `docs/PRESSINGS.md`** with what Steps 2 to 7 showed: the real author
  names, and the real MCP config lines that worked.
- [ ] **Step 9: Commit,** then report to the owner with the screenshot.
  `git commit -m "docs: Pressings user guide"`. Do not push without the owner's word.
