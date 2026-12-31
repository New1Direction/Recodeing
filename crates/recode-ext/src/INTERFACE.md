# recode-ext: interface

The file-based half of the crate: settings, charts, riffs, presets. `rack` and `pedals` are not
here yet; they get their own modules (`src/rack.rs`, `src/pedals.rs`, declared in `lib.rs`).

**Everything in this crate is synchronous and blocking, and only reads or writes files.** No
network, no processes, no process environment. Directories come in as arguments. From async code,
call these functions inside `tokio::task::spawn_blocking`.

Nothing panics on bad input. A file that cannot be used is skipped and described by a `Warning`.
Fatal errors are `thiserror` enums implementing `recode_core::Coded`.

## `Warning` (crate root)

```rust
pub struct Warning { pub code: &'static str, pub message: String,
                     pub path: Option<PathBuf>, pub line: Option<usize>, pub column: Option<usize> }
```

`Display` prints `path:line:column: message`. `Serialize`. Lines and columns count from 1.
Codes are stable; the full list is at the end.

## `jsonc`

| Item | Returns |
| --- | --- |
| `strip(text) -> Result<String, JsoncError>` | Plain JSON of the same byte length: comments, trailing commas and a BOM become spaces; strings untouched |
| `parse(text) -> Result<Value, JsoncError>` / `parse_as::<T>(text)` | The parsed document |
| `is_blank(text) -> Result<bool, JsoncError>` | Whether there is nothing but white space and comments |
| `position_of(text, &["a","b"]) -> Option<(line, column)>` | Where the key `a.b` is written |
| `set_value(text, &["a","b"], &value) -> Result<String, JsoncError>` | New text with the value set; comments and layout kept; missing objects created; a one-line object stays on one line; text returned unchanged when the key already holds the value |
| `remove_value(text, &["a","b"]) -> Result<String, JsoncError>` | New text without the member; unchanged when absent |

`JsoncError`: `UnterminatedComment { line, column }` (`jsonc_unterminated_comment`),
`Syntax { line, column, message }` (`jsonc_syntax`), `NotAnObject` (`jsonc_not_object`),
`EmptyPath` (`jsonc_empty_path`). `position()` gives `(line, column)`; columns count characters.

## `settings`

```rust
pub fn load(dirs: &Dirs, project_root: Option<&Path>, overrides: Option<&Value>)
    -> Result<LoadedSettings, SettingsError>;

pub struct LoadedSettings {
    settings: Settings,              // private: read it with merged_untrusted()
    pub merged: Value,               // merged JSON, unknown keys still in it
    pub files: Vec<PathBuf>,         // files read and merged, in order
    pub layers: Vec<SettingsLayer>,  // { source: User|Project|Overrides, path, value }
    pub warnings: Vec<Warning>,
}
impl LoadedSettings {
    pub fn origin_of(&self, &["mcp","servers","x"]) -> Option<SettingsSource>;
    pub fn merged_untrusted(&self) -> &Settings;   // every file merged, the project file trusted
}
```

- Order: user file (`dirs.settings_file()`), project file (`<root>/.recode/settings.json`),
  `overrides`. Merged with `recode_core::config::merge_json`. A `null` means "not set".
- Missing file: ignored. Unreadable, unparsable or non-object file: warning with line and column,
  file skipped. Only a regular file of at most 1 MiB is read: a directory, a named pipe or a
  device in the file's place is skipped without being opened (`settings_unreadable`), a larger
  file is skipped (`settings_too_large`). Unknown key: warning with dotted path
  (`mcp.servers.files.comand`, `gate.rules[1].tol`), the file and the key's line and column.
  `$schema` at the top is allowed.
- A known key with a wrong value is **fatal**: `SettingsError::Invalid { key, file, message }`
  (`invalid_settings`). This is deliberate: a mistyped `gate.mode` must not become the default.
  `key` is narrowed to the wrong value (`gate.rules[6000].context`); when two members of the same
  list or map are wrong, it names the list or map.
- Other errors: `OverridesNotObject` (`settings_overrides_not_object`), `Io` (`settings_io`),
  `Unparsable` (`settings_unparsable`), `EmptyKey` (`settings_empty_key`).
- `origin_of` says which layer decided a key: the highest layer that writes it, **or that removes
  it** with a `null` at the key or above it. User `"gate": {"mode": "ask"}` plus project
  `"gate": null` gives the default mode and `origin_of(&["gate","mode"]) == Some(Project)`.
  `None` means a default nobody touched. A parent and its child can have different origins
  (`mcp.servers.x` from the user, `mcp.servers.x.args` from the project): ask about the key you
  act on.

**`load` trusts the project file as much as the user file.** It can set the gate mode, hooks,
pedals, MCP servers and `routing.connections.*.base_url` (which decides where your API key is
sent). Act on `applied` instead:

```rust
impl LoadedSettings {
    pub fn project_text(&self) -> Option<&str>;   // the project file's bytes as merged
    pub fn applied(&self, trust: ProjectSettingsTrust) -> Result<AppliedSettings, SettingsError>;
}
pub enum ProjectSettingsTrust { Trusted, NotTrusted, Unchecked { code: String } }
pub struct AppliedSettings {
    pub settings: Settings,          // what to act on; mcp.servers holds your own only
    pub user_only: Vec<String>,      // USER_ONLY_SETTINGS the project tried to set
    pub held_back: Vec<HeldBack>,    // { key, what }: waiting for trust
    pub trust: ProjectSettingsTrust,
}
impl AppliedSettings {
    pub fn is_set(&self, path: &[&str]) -> bool;  // written by a layer that was applied
    pub fn user_only_notice(&self) -> Option<String>;
    pub fn trust_notice(&self) -> Option<String>;
}
pub fn project_settings_policy() -> Vec<(String, &'static str)>;  // key, treatment
pub fn read_project_text(root: &Path) -> Result<Option<String>, SettingsError>;
```

`USER_ONLY_SETTINGS` (among them `gate.mode` and `booth.mode`) never come from a project file,
and neither does `mcp.servers` (project servers go through `recode_mcp`'s own trust and
approval). Unless the trust is `Trusted`, the keys in `TRUSTED_PROJECT_SETTINGS` keep the user's
value, project `allow` and `delegate` gate rules are dropped (project `reject` rules go first,
`ask` rules last), safety switches and limits keep the project's value only when it is stricter,
and `gate.guarded_files`
and `tools.disable` are added to the user's. `merged_untrusted` is for showing what files say
and for the MCP commands; a value copied into the user's own file comes from a load without a
project. Each item held back is listed, never dropped silently. This crate does not decide
the trust: the caller checks it against `project_text` (the CLI and dashboard use
`recode_mcp::trust::applied_settings`).

Environment references are **not** expanded by `load`. Expand them where they are used:

```rust
pub fn expand_env(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<String, ExpandError>;
pub fn expand_env_map(map: &BTreeMap<String,String>, env: ...) -> Result<BTreeMap<String,String>, ExpandError>;
pub fn env_references(text: &str) -> Result<Vec<String>, ExpandError>;   // names only
```

`${NAME}`: the value; unset is `ExpandError::Missing` (`env_missing`). `${NAME:-default}`: the
default when unset or empty. `$${` is a literal `${`. Also `Unterminated` (`env_unterminated`),
`BadName` (`env_bad_name`), `Entry { key, source }` (code of the source). Messages hold names,
never values. In the binary pass `&|name| std::env::var(name).ok()`.

Writing back:

```rust
pub fn settings_file(dirs, project_root, scope: SettingsSource) -> Option<PathBuf>;
pub fn split_key("ui.sound") -> Vec<&str>;
pub fn write_setting(file: &Path, key: &[&str], value: Option<&Value>) -> Result<(), SettingsError>;
```

`write_setting` sets one key (`None` removes it), keeps comments and layout, creates the file and
directory when missing, writes through a symlink, keeps permissions, and replaces the file
atomically. It refuses to touch a file that does not parse (`settings_unparsable`), a path that
is not a regular file, and a file over 1 MiB (both `settings_io`). Writing a value the key
already holds leaves the file untouched. It does not check the value against the typed tree; call
`load` afterwards. Two writers at once are not coordinated: the last one wins.

## `charts`

```rust
pub fn discover(dirs: &Dirs, cwd: &Path) -> Vec<PathBuf>;   // always-on charts, general -> specific
pub fn find_in_dir(dir: &Path) -> Option<PathBuf>;          // AGENTS.md, else AGENT.md, else CLAUDE.md
pub fn render(charts: &[Chart]) -> String;                  // "Contents of <path> (<why>):\n\n<text>" per file

pub struct ChartBook;                                       // the charts of one take; Send, not Clone
impl ChartBook {
    pub fn open(dirs: &Dirs, cwd: &Path, options: ChartOptions) -> ChartBook;
    pub fn initial(&self) -> &[Chart];                      // charts to load at the start
    pub fn render(&self) -> String;                         // initial() rendered, plus a note on omitted files
    pub fn on_read(&mut self, path: &Path) -> Vec<Chart>;   // charts that become active for this path, once each
    pub fn replay(&mut self, paths: impl IntoIterator<Item = &Path>); // on_read without the results
    pub fn activated(&self) -> &[Chart];                    // everything on_read has returned
    pub fn active(&self) -> Vec<&Chart>;                    // initial + activated
    pub fn pending(&self) -> Vec<PendingChart>;             // conditional charts still waiting
    pub fn omitted(&self) -> &[PathBuf];                    // left out by the total size cap
    pub fn warnings(&self) -> &[Warning];
    pub fn take_warnings(&mut self) -> Vec<Warning>;        // those not handed out yet
}

pub struct Chart { pub path, pub scope: ChartScope, pub mentioned_by: Option<PathBuf>,
                   pub text: String, pub globs: Vec<String>, pub bytes: u64, pub truncated: bool }
pub enum ChartScope { User, Ancestor, Subdirectory, Mention }
pub struct ChartOptions { pub max_depth: usize /*5*/, pub max_file_bytes: u64 /*64 KiB*/,
                          pub max_total_bytes: u64 /*256 KiB*/, pub ignore: Vec<String>, pub deny: Vec<String> }
```

How to use it: call `open` once per take and put `render()` in the system prompt (it is stable
for the same files). After each file the agent reads, call `on_read(path)`; when it returns
charts, give `charts::render(&those)` to the model as a harness message. To resume a take, `open`
again and `replay` the paths the take has read.

Rules: order is the user's chart (`<config>/AGENTS.md`), then each directory from the outermost
parent down to `cwd`; the walk up stops at home, or at `/` when `cwd` is not under home. `@path`
mentions are relative to the mentioning file, `@~/` is home, globs expand in name order, mentions
in fenced blocks and backtick spans are ignored, absolute paths are ignored with a warning, each
file is included once, chains stop at `max_depth`. A mentioned file with `globs` front matter
waits until `on_read` sees a matching path (`alwaysApply: true` overrides). Directories below
`cwd` get their chart when a file in or under them is read. Files that look like secrets, files in
the data directory and files matching `deny` are never pulled in by a mention
(`mention_guarded`). The check ignores letter case and follows symlinks. A directory chart that is
itself a link to such a file (`AGENTS.md -> ~/.ssh/id_rsa`) is skipped too (`chart_guarded`).
`ignore: ["*"]` turns charts off.

What the secret check does not do: it is a list of names (`.ssh/`, `.aws/`, `.env`, `*.pem`,
`.git/config`, `.npmrc`, ...). A private file with an ordinary name, reached with `@~/...` or
`@../...` from a chart in a repository you did not write, is read into the prompt. A caller that
wants more than that passes `deny` patterns, or does not open a book for an untrusted directory.

## `riffs`

```rust
pub fn roots(dirs, project_root: Option<&Path>, extra_dirs: &[String]) -> Vec<(RiffSource, PathBuf)>;
pub fn discover(dirs, project_root, extra_dirs) -> RiffSet;      // extra_dirs = settings.riff_dirs
pub fn load(riff: &Riff, arguments: Option<&str>) -> Result<LoadedRiff, RiffError>;
pub fn valid_riff_name(name: &str) -> bool;
pub fn parse_selected(text: &str) -> Result<SelectedRiff, SelectedRiffError>;
pub struct SelectedRiff { pub name: String, pub description: String, pub body: String }

pub struct RiffSet { pub riffs: Vec<Riff> /*sorted by name*/, pub masked: Vec<MaskedRiff>, pub warnings: Vec<Warning> }
impl RiffSet { pub fn get(&self, name) -> Option<&Riff>;
               pub fn listing(&self) -> String;                  // "- name: description" lines for the system prompt
               pub fn load(&self, name, arguments) -> Result<LoadedRiff, RiffError>; }
pub struct Riff { pub name, pub description, pub source: RiffSource, pub dir: PathBuf, pub file: PathBuf,
                  pub argument_hint: Option<String>, pub model: Option<String>, pub allowed_tools: Vec<String>,
                  pub license: Option<String>, pub compatibility: Option<String>,
                  pub metadata: Map<String, Value>, pub extra: Map<String, Value> }
pub struct LoadedRiff { pub name, pub dir, pub body: String, pub files: Vec<String>, pub files_truncated: bool }
impl LoadedRiff { pub fn render(&self) -> String; }               // what `load_riff` returns to the model
```

`RiffSource` in precedence order: `Project` (`.recode/riffs`), `ProjectAgents` (`.agents/skills`),
`ProjectClaude` (`.claude/skills`), `User`, `UserAgents`, `UserClaude`, `Extra`. First found wins;
losers are in `masked`. Riffs may sit up to five directories below a root.
`name` (lowercase letters, digits, hyphens, at most 64) and `description` are required; a riff
without them is skipped with a warning. A name that differs from the directory name is a warning
only. `load` reads the file again, fills `{baseDir}` and `$ARGUMENTS`, appends
`Arguments: ...` when there is no placeholder, and lists bundled files (at most 200).
`RiffError`: `NotFound` (`riff_not_found`), `Io` (`riff_io`), `Malformed` (`riff_malformed`).
The discovery and load types are `Serialize`, for `--json` listings.

## `riff_book` and `builtin_riffs`

```rust
pub const BUILTIN_RIFFS: &[BuiltinRiff];                         // the folders under crates/recode-ext/riffs/
pub enum Reach { Typed, Model, Used }                            // who asks; project riffs count only when typed
pub fn typed_only(riff: &Riff) -> bool;                          // `disable-model-invocation: true`: not for `Model`
impl RiffBook { pub fn open(dirs, project_root, extra_dirs, with_builtin: bool) -> Self;
                pub fn get(&self, name, reach) -> Option<&Riff>;
                pub fn all(&self, reach) -> Vec<&Riff>;
                pub fn sections(&self, riff: &Riff) -> Vec<String>;
                pub fn text(&self, part: &PartName, arguments: Option<&str>, reach) -> Result<String, RiffError>;
                pub fn model_notes(&self, riff: &Riff, model: &str) -> Option<String>;
                pub fn plan(&self, name, sections: &[String], reach) -> Result<LoadPlan, RiffError>; // with `recode-uses`
                pub fn fitting(&self, request: &str, limit: usize) -> Vec<Fit>;
                pub fn fitting_sections(&self, riff: &Riff, request: &str) -> Vec<String>; }
```

`fitting` looks for the phrases in `metadata.recode-triggers`; it calls no model. Order for
`Typed`: the person's riffs, the project's, built in. For `Model`: the person's, built in.

`parse_selected` reads no files. It accepts at most 64 KiB of UTF-8 text with valid, unambiguous
YAML front matter, a valid name, a description up to 1024 bytes and a nonempty body. Nesting and
parser events are limited to 2048, nodes to 1024 and depth to 16; anchors, aliases and merge keys
are refused. Only `name`, `description`,
`license`, `compatibility` and `metadata` are accepted; other top-level fields are refused. It
returns the name, description and body only; the other accepted fields are not enforced. It does
not use the lenient YAML fallback or execute anything. Its error code
is `selected_riff_invalid`. The older `discover` and `load` functions follow symlinks, and
discovery has no aggregate entry limit; callers must not treat them as a sandbox. The CLI's
explicit skill selection uses `parse_selected` on separately opened, bounded snapshots.

## `presets`

```rust
pub fn roots(dirs, project_root) -> Vec<(PresetSource, PathBuf)>;
pub fn discover(dirs: &Dirs, project_root: Option<&Path>) -> PresetSet;
pub fn substitute(body: &str, arguments: &str) -> String;
pub fn split_arguments(arguments: &str) -> Vec<String>;
pub fn valid_preset_name(name: &str) -> bool;

pub struct PresetSet { pub presets: Vec<Preset> /*sorted by name*/, pub masked: Vec<MaskedPreset>, pub warnings: Vec<Warning> }
impl PresetSet { pub fn get(&self, name) -> Option<&Preset>;
                 pub fn expand(&self, name, arguments) -> Result<String, PresetError>; }   // preset_not_found
pub struct Preset { pub name, pub description: Option<String>, pub argument_hint: Option<String>,
                    pub source: PresetSource /*Project|User*/, pub path: PathBuf, pub body: String }
impl Preset { pub fn expand(&self, arguments: &str) -> String; pub fn summary(&self) -> String; }
```

`.md` files directly in `<project>/.recode/presets` and `dirs.user_presets()`; the project wins.
`$ARGUMENTS` is the whole argument string, `$1`..`$9` its words (quotes group). No placeholder in
the body: the arguments are appended after a blank line. A preset file that is a link to a file
on the secret list (the one charts use) or into the data directory is skipped
(`preset_guarded`); a link to any other file is read.

## `folder_files`, `home_folder` and `turn_undo::start`

For a folder that no repository is kept in.

- `folder_files::list(folder, home) -> Result<FolderFiles, FolderError>`: the files of a folder by their names and sizes,
  for a copy of all of it. At most 10,000 files and 256 MiB together; no home folder. `MADE_AGAIN` names what is passed over.
- `home_folder::wide(folder, home) -> Option<Wide>`: set when `folder` is the person's home folder or holds it. Nothing walks
  such a folder. `home_folder::told` is the line that says so.
- `turn_undo::changed_files`, `take_back` and `keep_changes`: what turns changed since the person last kept the changes,
  against how each file was before, from the journal of undo alone.
- `TurnUndoGuard::of_files`: the state of named files, for who writes them outside a turn.

## `spelling`

For disks that do not tell `Readme.md` and `README.md` apart, nor the two ways to write an accent.

- `Listed::of(root)`: the names in the folders below `root`, each folder read once. `.name_of(path) -> Option<PathBuf>` is how the
  folders list what `path` leads to, `.has(path)` whether `path` is that name. Two paths are one file when that is the same.
- `.respell(to) -> io::Result<Option<PathBuf>>` and `respell(root, from, to)`: give a file, and the folders on the way to it,
  another spelling. When one name cannot be changed all stay as they were.
- `number(path)`: the disk and the number of a file there, which two hard links have in common as well.

## Warning codes

| Module | Codes |
| --- | --- |
| settings | `settings_unreadable`, `settings_too_large`, `settings_parse_error`, `settings_not_object`, `settings_unknown_key` |
| charts | `chart_unreadable`, `chart_not_text`, `chart_truncated`, `chart_over_budget`, `chart_bad_glob`, `chart_guarded`, `mention_not_found`, `mention_absolute`, `mention_guarded`, `mention_bad_glob`, `mention_glob_truncated`, `mention_too_deep` |
| riffs | `riff_dir_unreadable`, `riff_unreadable`, `riff_too_large`, `riff_no_front_matter`, `riff_bad_front_matter`, `riff_missing_name`, `riff_bad_name`, `riff_missing_description` (all skip the riff); `riff_front_matter_lenient`, `riff_name_mismatch`, `riff_name_style`, `riff_description_long` (riff kept) |
| presets | `preset_dir_unreadable`, `preset_unreadable`, `preset_too_large`, `preset_bad_name`, `preset_empty`, `preset_guarded` (all skip the preset); `preset_bad_front_matter` (preset kept) |

## Shared behaviour worth knowing

- Front matter is parsed as YAML with `serde-saphyr`. When that fails, a line-by-line reader
  takes over (it understands `key: value`, quoted values and simple lists), because hand-written
  front matter often has an unquoted `:` or `*`. Riffs report this as `riff_front_matter_lenient`.
- Paths in results are as found (not canonicalised), so they read well. Duplicates are detected on
  canonical paths, so a symlinked file or directory counts once.
- Only regular files are opened, everywhere: a named pipe or a device where a settings file,
  chart, `SKILL.md` or preset should be is passed over, never read. Every file read has a size
  cap (settings 1 MiB, a chart 64 KiB by default, `SKILL.md` 1 MiB, a preset 256 KiB).
- Listings and rendered text are sorted and contain no timestamps: the same files give the same
  text, which keeps the prompt cache warm.

## Not done

- `rack` and `pedals`: not part of this work.
- Settings: no `settings.jsonc` file name, no system-wide or managed settings, no settings from
  environment variables (the binary turns flags and variables into `overrides`). `write_setting`
  cannot address array elements and takes no lock. `load` itself applies no policy to a project
  file; `applied` does, given the trust the caller found (see `settings` above). Trust binds
  the settings file, not programs or files it names.
- Charts: the `RECODE_`-prefixed variable for ignoring charts is not read here (pass
  `ChartOptions::ignore`); no system-wide chart; indented code blocks are not treated as code; a
  conditional chart reacts only to reads that happen after it became known. Mentions may leave
  the project (`@~/`, `@../`), held back only by the deny list. Outside home the walk up reaches
  `/`, so a chart in a directory other people can write to (`/tmp/AGENTS.md`) is read.
- Riffs: parent directories of the project are not searched; `allowed-tools` and `model` are
  returned, not enforced; `mcpServers` / `mcp.json` are not started; nothing installs or updates
  riffs.
- Presets: no executable presets, no subdirectories.
- Nothing watches files. Call `discover` / `load` / `ChartBook::open` again to pick up changes.
- Paths are POSIX paths; Windows is not handled.
- Verified by unit and integration tests on macOS only (`cargo test -p recode-ext`).
