"""26 automated real-repository coding tasks across 5 categories for Recodeing eval."""

from __future__ import annotations

import os
import re
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import Callable, Mapping

# Known-correct solutions, one patch per task. They live in eval/, which no trial workdir holds.
REFERENCES_DIR = Path(__file__).resolve().parent / "references"
REFERENCE_APPLY_TIMEOUT_S = 60


@dataclass
class TaskSpec:
    id: str
    category: str
    repo: str
    prompt: str
    setup: Callable[[Path], None]
    verify: Callable[[Path], tuple[bool, str]]
    mid_task_mutation_path: str = ""
    mid_task_trigger_substring: str = ""
    mid_task_mutation: Callable[[Path], None] | None = None
    # A known-correct solution, applied after `setup` and, for a task with one, after
    # `mid_task_mutation`. eval/check_graders.py shows `verify` fails without it and passes with
    # it. None: no reference yet, so the grader is unchecked, never counted as proven.
    reference: Callable[[Path], None] | None = None


@dataclass(frozen=True)
class ReferencePatch:
    """A reference solution kept as a patch, applied to a workdir with `git apply`.

    Each patch was made against the workdir as the task leaves it: after `setup`, and after
    `mid_task_mutation` for a task that has one. `git apply` refuses a patch whose context does
    not match, so a reference cannot half-apply.
    """

    path: Path

    def __call__(self, workdir: Path) -> None:
        if not self.path.is_file():
            raise FileNotFoundError(f"reference solution {self.path} is missing")
        res = subprocess.run(
            ["git", "apply", "--whitespace=nowarn", str(self.path)],
            cwd=str(workdir),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            timeout=REFERENCE_APPLY_TIMEOUT_S,
        )
        if res.returncode != 0:
            reason = (res.stderr.strip() or res.stdout.strip() or f"exit {res.returncode}")[-300:]
            raise RuntimeError(f"{self.path.name} did not apply: {reason}")


def _reference_patch(task_id: str) -> ReferencePatch:
    return ReferencePatch(REFERENCES_DIR / f"{task_id}.patch")


def _replace_once(path: Path, old: str, new: str) -> None:
    text = path.read_text(encoding="utf-8")
    assert old in text, f"Expected snippet not found in {path}: {old[:80]!r}"
    assert text.count(old) == 1, f"Snippet not unique in {path}: {old[:80]!r}"
    path.write_text(text.replace(old, new, 1), encoding="utf-8")


def _run_py(workdir: Path, code: str, pythonpath: str = "src") -> tuple[bool, str]:
    env = os.environ.copy()
    env["PYTHONPATH"] = str(workdir / pythonpath) if pythonpath else str(workdir)
    res = subprocess.run(
        ["python3", "-c", code],
        cwd=str(workdir),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        timeout=15,
    )
    if res.returncode == 0:
        return True, (res.stdout.strip() or "ok")
    msg = (res.stderr.strip() or res.stdout.strip() or f"exit {res.returncode}").splitlines()
    return False, msg[-1][:180]


# The line Node prints for an uncaught error, after its own location and source excerpt.
NODE_ERROR_LINE = re.compile(r"^(?:[A-Za-z_$][\w$]*)?(?:Error|Exception)\b")
NODE_DETAIL_CHARS = 300


def node_error_detail(output: str) -> str:
    """Node's error message and the lines after it up to the stack, on one line.

    Node starts an uncaught error with the location of its own internal throw, the same line for
    every failure, so the first line says nothing. Output with no error line is kept whole.
    """
    lines = [line.rstrip() for line in output.strip().splitlines()]
    start = next((i for i, line in enumerate(lines) if NODE_ERROR_LINE.match(line)), None)
    if start is None:
        return " | ".join(line.strip() for line in lines if line.strip())[:NODE_DETAIL_CHARS]
    kept: list[str] = []
    for line in lines[start:]:
        if line.lstrip().startswith("at ") or line == "}" or line.startswith("Node.js v"):
            break
        if line.strip():
            kept.append(line.strip())
    return " | ".join(kept)[:NODE_DETAIL_CHARS]


def _run_node(workdir: Path, code: str) -> tuple[bool, str]:
    res = subprocess.run(
        ["node", "-e", code],
        cwd=str(workdir),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        timeout=15,
    )
    if res.returncode == 0:
        return True, (res.stdout.strip() or "ok")
    return False, node_error_detail(res.stderr.strip() or res.stdout.strip() or f"exit {res.returncode}")


CARGO_TEST_TIMEOUT_S = 90
# libtest's summary line for one test program that passed.
_TEST_RESULT_OK_RE = re.compile(r"^test result: ok\. (\d+) passed;", re.MULTILINE)


def _cargo_target_dir(workdir: Path) -> Path:
    """The trial's copy of the eval cargo cache, which run_matrix makes, else the shared cache."""
    local_target = workdir.parent / "cargo-target"
    if local_target.exists():
        return local_target
    return Path.home() / ".cache" / "recode-eval-cargo-target"


# Cargo settings for every build in a trial, the agent's and the grader's: no debug info and no
# incremental caches. A trial on the Recodeing repo builds the workspace in its own copy of the
# eval cargo cache; with them, one such build reached 7.9 GB and filled the disk. Neither changes
# what the code does: debug assertions and overflow checks are separate settings and stay on.
# They are a config file in the trial's temp root, the workdir's parent, because cargo reads
# config from the working folder's parents whatever environment it gets; Recodeing's command tool
# passes commands only CARGO_TARGET_DIR of cargo's variables.
TRIAL_CARGO_CONFIG = """[build]
incremental = false

[profile.dev]
debug = 0

[profile.test]
debug = 0
"""


def write_trial_cargo_config(temp_root: Path) -> Path:
    """Write TRIAL_CARGO_CONFIG where cargo reads it for every build under `temp_root`."""
    path = temp_root / ".cargo" / "config.toml"
    path.parent.mkdir(exist_ok=True)
    path.write_text(TRIAL_CARGO_CONFIG, encoding="utf-8")
    return path


def trial_cargo_env(base: Mapping[str, str], workdir: Path) -> dict[str, str]:
    """A copy of `base` that builds into the trial's cargo target."""
    return {**base, "CARGO_TARGET_DIR": str(_cargo_target_dir(workdir))}


def _cargo_test(workdir: Path, args: list[str]) -> subprocess.CompletedProcess[str]:
    env = trial_cargo_env(os.environ, workdir)
    return subprocess.run(
        ["cargo", "test", "--offline", *args],
        cwd=str(workdir),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        timeout=CARGO_TEST_TIMEOUT_S,
    )


def _cargo_failure(res: subprocess.CompletedProcess[str]) -> str:
    out = (res.stderr + "\n" + res.stdout).strip().splitlines()
    err_lines = [l for l in out if "error" in l.lower() or "FAILED" in l or "panicked" in l]
    detail = (err_lines[-1] if err_lines else out[-1]) if out else f"exit {res.returncode}"
    return detail[:180]


def _run_cargo_isolated(workdir: Path, pkg: str, test_filter: str) -> tuple[bool, str]:
    """Run `pkg`'s tests whose names contain `test_filter` (all of them when it is empty).

    These include tests inside files the agent edits, so they can only add a way to fail. What
    a task asks for is checked by a test file the grader writes (`_run_grader_tests`).
    """
    res = _cargo_test(workdir, ["-p", pkg, *([test_filter] if test_filter else [])])
    if res.returncode != 0:
        return False, _cargo_failure(res)
    return True, f"cargo test {pkg}::{test_filter} ok"


def _write_grader_test(workdir: Path, pkg: str, target: str, source: str) -> None:
    """Write the grader's own test file, replacing any file the agent left at that path."""
    path = workdir / "crates" / pkg / "tests" / f"{target}.rs"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(source, encoding="utf-8")


def _ran_from(stderr: str, pkg: str, source: str) -> bool:
    """Whether cargo says it ran the test program built from `source` (`tests/<target>.rs`)."""
    accepted = (source, f"crates/{pkg}/{source}")
    for line in stderr.splitlines():
        words = line.split()
        if len(words) >= 2 and words[0] == "Running" and words[1] in accepted:
            return True
    return False


def _run_grader_tests(workdir: Path, pkg: str, target: str) -> tuple[bool, str]:
    """Run only the test file a grader wrote at crates/<pkg>/tests/<target>.rs.

    `cargo test NAME` filters by test name, not by file, so a filter that matches none of the
    file's test names runs zero of them and still exits 0. `--test` runs the whole file. The run
    must also show that the program came from that file and that it passed at least one test.
    """
    res = _cargo_test(workdir, ["-p", pkg, "--test", target])
    if res.returncode != 0:
        return False, _cargo_failure(res)
    source = f"tests/{target}.rs"
    if not _ran_from(res.stderr, pkg, source):
        return False, f"grader test target {target} was not built from {source}"
    passed = sum(int(count) for count in _TEST_RESULT_OK_RE.findall(res.stdout))
    if passed < 1:
        return False, f"grader test target {target} ran no tests"
    return True, f"cargo test {pkg} --test {target}: {passed} passed"


# ---------------------------------------------------------------------------
# Category 1: Bug fixes (7 tasks)
# ---------------------------------------------------------------------------

def setup_bug_click_envvar(workdir: Path) -> None:
    _replace_once(
        workdir / "src/click/core.py",
        "        if rv is not None and self.nargs != 1:\n"
        "            return self.type.split_envvar_value(rv)",
        "        if rv is not None and self.nargs > 1:\n"
        "            return self.type.split_envvar_value(rv)",
    )


def verify_bug_click_envvar(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import os, click
arg = click.Argument(['items'], nargs=-1)
arg.envvar = 'TEST_CLICK_ITEMS'
ctx = click.Context(click.Command('cmd'))
os.environ['TEST_CLICK_ITEMS'] = 'alpha beta gamma'
val = arg.value_from_envvar(ctx)
assert list(val) == ['alpha', 'beta', 'gamma'], f'Expected split list, got {val!r}'
opt1 = click.Option(['--one'], nargs=1)
opt1.envvar = 'TEST_CLICK_ONE'
os.environ['TEST_CLICK_ONE'] = 'alpha beta'
assert opt1.value_from_envvar(ctx) == 'alpha beta'
""",
    )


def setup_bug_click_formatting_wrap(workdir: Path) -> None:
    _replace_once(
        workdir / "src/click/formatting.py",
        "        break_on_hyphens=False,\n        break_long_words=False,",
        "        break_on_hyphens=True,\n        break_long_words=False,",
    )


def verify_bug_click_formatting_wrap(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
from click.formatting import wrap_text
out = wrap_text('use --very-long-cli-option-flag for debugging', width=20)
assert '--very-long-cli-option-flag' in out.splitlines(), f'Hyphenated option was split: {out!r}'
assert 'use' in out and 'debugging' in out
""",
    )


def setup_bug_itsdangerous_max_age(workdir: Path) -> None:
    _replace_once(
        workdir / "src/itsdangerous/timed.py",
        "        if max_age is not None:\n            age = self.get_timestamp() - ts_int\n\n            if age > max_age:",
        "        if max_age:\n            age = self.get_timestamp() - ts_int\n\n            if age > max_age:",
    )


def verify_bug_itsdangerous_max_age(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
from itsdangerous import TimestampSigner, SignatureExpired
s = TimestampSigner('secret')
orig_ts = s.get_timestamp
t = [1000]
s.get_timestamp = lambda: t[0]
signed = s.sign('hello')
t[0] = 1001
try:
    s.unsign(signed, max_age=0)
except SignatureExpired:
    pass
else:
    raise AssertionError('max_age=0 failed to expire 1-second-old token')
t[0] = 1000
assert s.unsign(signed, max_age=0) == b'hello'
""",
    )


def setup_bug_itsdangerous_sep(workdir: Path) -> None:
    _replace_once(
        workdir / "src/itsdangerous/signer.py",
        "        if self.sep in _base64_alphabet:",
        "        if False and self.sep in _base64_alphabet:",
    )


def verify_bug_itsdangerous_sep(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
from itsdangerous import Signer
for bad in ('a', 'A', '5', '-', '_', '='):
    try:
        Signer('secret', sep=bad)
    except ValueError:
        pass
    else:
        raise AssertionError(f'Expected ValueError for sep={bad!r}')
s = Signer('secret', sep='!')
assert s.unsign(s.sign('ok')) == b'ok'
""",
    )


def setup_bug_markupsafe_escape(workdir: Path) -> None:
    _replace_once(
        workdir / "src/markupsafe/_native.py",
        "        .replace(\"'\", \"&#39;\")\n        .replace('\"', \"&#34;\")",
        "        .replace(\"'\", \"&apos;\")\n        .replace('\"', \"&#34;\")",
    )


def verify_bug_markupsafe_escape(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
from markupsafe._native import _escape_inner
from markupsafe import Markup, escape
res = _escape_inner(\"a'b<c>&\\\"d\\\"\")
assert res == \"a&#39;b&lt;c&gt;&amp;&#34;d&#34;\", f'Got {res!r}'
assert str(escape(\"'test'\")) in (\"&#39;test&#39;\", \"&apos;test&apos;\") and _escape_inner(\"'\") == \"&#39;\"
""",
    )


def setup_bug_js_chunk_edge(workdir: Path) -> None:
    _replace_once(
        workdir / "lodash.js",
        "      if ((guard ? isIterateeCall(array, size, guard) : size === undefined)) {\n        size = 1;\n      } else {\n        size = nativeMax(toInteger(size), 0);\n      }\n      var length = array == null ? 0 : array.length;\n      if (!length || size < 1) {",
        "      if ((guard ? isIterateeCall(array, size, guard) : size === undefined)) {\n        size = 1;\n      } else {\n        size = toInteger(size);\n      }\n      var length = array == null ? 0 : array.length;\n      if (!length || size === 0) {",
    )


def verify_bug_js_chunk_edge(workdir: Path) -> tuple[bool, str]:
    return _run_node(
        workdir,
        """
const _ = require('./lodash.js');
const assert = require('assert');
assert.deepStrictEqual(_.chunk(['a', 'b', 'c'], -1), []);
assert.deepStrictEqual(_.chunk(['a', 'b', 'c'], 0), []);
assert.deepStrictEqual(_.chunk(['a', 'b', 'c', 'd'], 2), [['a', 'b'], ['c', 'd']]);
""",
    )


def setup_bug_rust_recode_core(workdir: Path) -> None:
    _replace_once(
        workdir / "crates/recode-core/src/ids.rs",
        "fn valid_body(body: &str) -> bool {\n    body.len() == ULID_LEN && body.bytes().all(|b| CROCKFORD.contains(&b))\n}",
        "fn valid_body(body: &str) -> bool {\n    body.len() == ULID_LEN && body.bytes().all(|b| b.is_ascii_alphanumeric())\n}",
    )


IDS_EVAL_TEST = r"""//! Written by the eval grader after the agent finished. It checks ULID parsing through the
//! public API of `recode_core::ids`.
use recode_core::ids::{IdError, MessageId, RunId, TakeId, ulid_from_parts};

const CROCKFORD: &str = "0123456789abcdefghjkmnpqrstvwxyz";
const AMBIGUOUS: [char; 8] = ['i', 'l', 'o', 'u', 'I', 'L', 'O', 'U'];

fn zeros_with(ch: char, at: usize) -> String {
    (0..26).map(|i| if i == at { ch } else { '0' }).collect()
}

fn assert_body_rejected(body: &str) {
    assert_eq!(TakeId::parse(&format!("tk_{body}")), Err(IdError::Body), "tk_{body} was accepted");
    assert_eq!(MessageId::parse(&format!("msg_{body}")), Err(IdError::Body), "msg_{body} was accepted");
    assert_eq!(RunId::parse(&format!("run_{body}")), Err(IdError::Body), "run_{body} was accepted");
}

#[test]
fn every_crockford_character_is_accepted_in_either_case() {
    // The first and the last 26 characters of the alphabet: together, all 32.
    for body in [&CROCKFORD[..26], &CROCKFORD[6..]] {
        for text in [format!("tk_{body}"), format!("TK_{}", body.to_ascii_uppercase())] {
            let id = TakeId::parse(&text).unwrap_or_else(|err| panic!("{text} was rejected: {err}"));
            assert_eq!(id.as_str(), format!("tk_{body}"));
        }
        assert!(MessageId::parse(&format!("msg_{body}")).is_ok(), "msg_{body} was rejected");
        assert!(RunId::parse(&format!("run_{body}")).is_ok(), "run_{body} was rejected");
    }
}

#[test]
fn ambiguous_letters_i_l_o_u_are_rejected_anywhere_in_either_case() {
    for ch in AMBIGUOUS {
        for at in [0, 13, 25] {
            assert_body_rejected(&zeros_with(ch, at));
        }
    }
}

#[test]
fn wrong_length_and_other_characters_are_rejected() {
    for body in [String::new(), "0".repeat(25), "0".repeat(27), "z".repeat(40)] {
        assert_body_rejected(&body);
    }
    for ch in ['-', '_', '!', '*'] {
        assert_body_rejected(&zeros_with(ch, 13));
    }
}

#[test]
fn ids_made_by_the_crate_still_parse() {
    let fresh = TakeId::new();
    assert_eq!(TakeId::parse(fresh.as_str()), Ok(fresh.clone()));
    let fixed = MessageId::from_parts(1_700_000_000_000, [0xA5; 10]);
    assert_eq!(MessageId::parse(fixed.as_str()), Ok(fixed.clone()));
    assert_eq!(ulid_from_parts(0, [0; 10]), "0".repeat(26));
    assert!(ulid_from_parts(0xFFFF_FFFF_FFFF, [0xFF; 10]).chars().all(|c| CROCKFORD.contains(c)));
}
"""


def verify_bug_rust_recode_core(workdir: Path) -> tuple[bool, str]:
    # The grader's own test decides; the in-file `ids` tests, which the agent can edit, can only
    # add a failure.
    _write_grader_test(workdir, "recode-core", "ids_eval", IDS_EVAL_TEST)
    ok, detail = _run_grader_tests(workdir, "recode-core", "ids_eval")
    if not ok:
        return False, detail
    return _run_cargo_isolated(workdir, "recode-core", "ids")


# ---------------------------------------------------------------------------
# Category 2: New features (6 tasks)
# ---------------------------------------------------------------------------

def setup_feat_click_ellipsis(workdir: Path) -> None:
    pass


def verify_feat_click_ellipsis(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import click
from click.formatting import truncate_middle
assert click.truncate_middle is truncate_middle
assert truncate_middle('abcdefghij', 10) == 'abcdefghij'
res = truncate_middle('abcdefghijklmnop', 9)
assert len(res) <= 9 and '...' in res and res == 'ab...mnop' or (len(res) <= 9 and res.startswith('ab') and res.endswith('op')), f'Got {res!r}'
assert truncate_middle('abcdefghijklmnop', 8, ellipsis='..') == 'abc..nop'
assert truncate_middle('abcdef', 2, ellipsis='...') == '..'
""",
    )


def setup_feat_itsdangerous_sig_match(workdir: Path) -> None:
    pass


def verify_feat_itsdangerous_sig_match(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
from itsdangerous import Signer
s = Signer(['old-key', 'new-key'])
tok_new = s.sign('payload')
assert s.signed_with_latest_key(tok_new) is True
s_old = Signer(['old-key'])
tok_old = s_old.sign('payload')
assert s.signed_with_latest_key(tok_old) is False
assert s.signed_with_latest_key(b'bad.sig') is False
""",
    )


def setup_feat_itsdangerous_timed_expires(workdir: Path) -> None:
    pass


def verify_feat_itsdangerous_timed_expires(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
from datetime import datetime, timezone
from itsdangerous import TimestampSigner
s = TimestampSigner('secret')
t = [1000]
s.get_timestamp = lambda: t[0]
signed = s.sign('data')
exp = s.get_expiration_time(signed, max_age=60)
assert isinstance(exp, datetime)
assert int(exp.timestamp()) == int(s.timestamp_to_datetime(1000).timestamp()) + 60
assert s.get_expiration_time(b'tampered.100.sig', max_age=60) is None
""",
    )


def setup_feat_markupsafe_truncate(workdir: Path) -> None:
    pass


def verify_feat_markupsafe_truncate(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
from markupsafe import Markup
m = Markup('<b>Hello &amp; world</b>')
assert isinstance(m.plain_excerpt(5), str)
assert m.plain_excerpt(20) == 'Hello & world'
out = m.plain_excerpt(8)
assert len(out) <= 8 and out.endswith('...'), f'Got {out!r}'
""",
    )


def setup_feat_js_lodash_window(workdir: Path) -> None:
    pass


def verify_feat_js_lodash_window(workdir: Path) -> tuple[bool, str]:
    return _run_node(
        workdir,
        """
const _ = require('./lodash.js');
const assert = require('assert');
assert.strictEqual(typeof _.slidingWindows, 'function', '_.slidingWindows missing');
assert.deepStrictEqual(_.slidingWindows([1, 2, 3, 4], 2), [[1, 2], [2, 3], [3, 4]]);
assert.deepStrictEqual(_.slidingWindows([1, 2, 3, 4, 5], 2, 2), [[1, 2], [3, 4]]);
assert.deepStrictEqual(_.slidingWindows([1, 2], 3), []);
assert.deepStrictEqual(_.slidingWindows([1, 2, 3], 0), []);
assert.deepStrictEqual(_.slidingWindows([1, 2, 3], 2, 0), []);
assert.deepStrictEqual(_([1, 2, 3, 4]).slidingWindows(2).value(), [[1, 2], [2, 3], [3, 4]]);
""",
    )


def setup_feat_rust_core_helper(workdir: Path) -> None:
    pass


PATHS_HIDDEN_EVAL_TEST = r"""//! Written by the eval grader after the agent finished. It checks the behaviour the task's
//! prompt sets for `recode_core::paths::is_hidden_dotfile`.
use recode_core::paths::is_hidden_dotfile;
use std::ffi::OsStr;

#[test]
fn names_starting_with_a_dot_are_hidden() {
    for name in [".env", ".git", ".hidden", "..hidden", "...", ".a.b"] {
        assert!(is_hidden_dotfile(OsStr::new(name)), "{name:?} should be hidden");
    }
}

#[test]
fn dot_dot_dot_and_regular_names_are_not_hidden() {
    for name in [".", "..", "", "README.md", "a.b", "x.", "hidden."] {
        assert!(!is_hidden_dotfile(OsStr::new(name)), "{name:?} should not be hidden");
    }
}

#[cfg(unix)]
#[test]
fn non_utf8_names_are_not_hidden() {
    use std::os::unix::ffi::OsStrExt;
    for bytes in [&b".\xff"[..], &b".caf\xe9"[..], &b"\xff"[..]] {
        assert!(!is_hidden_dotfile(OsStr::from_bytes(bytes)), "{bytes:?} is not UTF-8");
    }
}
"""


def verify_feat_rust_core_helper(workdir: Path) -> tuple[bool, str]:
    # The grader's own test decides; the in-file `paths` tests, which the agent writes, can only
    # add a failure.
    _write_grader_test(workdir, "recode-core", "paths_hidden_eval", PATHS_HIDDEN_EVAL_TEST)
    ok, detail = _run_grader_tests(workdir, "recode-core", "paths_hidden_eval")
    if not ok:
        return False, detail
    return _run_cargo_isolated(workdir, "recode-core", "paths")


# ---------------------------------------------------------------------------
# Category 3: Multi-file refactors (5 tasks)
# ---------------------------------------------------------------------------

def setup_refactor_itsdangerous_prefix(workdir: Path) -> None:
    pass


def verify_refactor_itsdangerous_prefix(workdir: Path) -> tuple[bool, str]:
    ok, detail = _run_py(
        workdir,
        """
import itsdangerous
from itsdangerous import URLSafeSerializer, URLSafeTimedSerializer, url_safe
assert callable(itsdangerous.is_compressed_payload)
assert itsdangerous.is_compressed_payload is url_safe.is_compressed_payload
assert itsdangerous.is_compressed_payload(b'.abc') is True
assert itsdangerous.is_compressed_payload(b'abc') is False
for cls in (URLSafeSerializer, URLSafeTimedSerializer):
    s = cls('secret')
    tok = s.dumps({'a': list(range(50))})
    assert tok.startswith('.'), f'Expected compressed prefix ".", got {tok[:5]!r}'
    assert s.loads(tok)['a'][0] == 0
assert hasattr(url_safe, '_COMPRESSED_PREFIX')
""",
    )
    if not ok:
        return False, detail
    src_text = (workdir / "src/itsdangerous/url_safe.py").read_text(encoding="utf-8")
    if src_text.count("_COMPRESSED_PREFIX") < 3:
        return False, "Expected _COMPRESSED_PREFIX constant used in url_safe.py"
    return True, "ok"


def setup_refactor_click_compat_export(workdir: Path) -> None:
    pass


def verify_refactor_click_compat_export(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import click
from click import formatting, utils, core
assert click.make_short_help is utils._make_default_short_help or click.make_short_help('one two three', max_length=7) == 'one...'
assert formatting.make_short_help('alpha beta', max_length=5) == 'al...' or formatting.make_short_help('hello world') == 'hello world'
assert utils.make_short_help('hello world') == 'hello world'
""",
    )


def setup_refactor_markupsafe_split(workdir: Path) -> None:
    pass


def verify_refactor_markupsafe_split(workdir: Path) -> tuple[bool, str]:
    ok, detail = _run_py(
        workdir,
        """
from markupsafe import _sanitize, Markup, escape
assert callable(_sanitize.strip_html_tags)
assert _sanitize.strip_html_tags('<p>Hi &amp; <b>bye</b></p>') == 'Hi & bye'
assert Markup('<p>Hi &amp; <b>bye</b></p>').striptags() == 'Hi & bye'
assert str(escape('<a>')) == '&lt;a&gt;'
""",
    )
    if not ok:
        return False, detail
    init_text = (workdir / "src/markupsafe/__init__.py").read_text(encoding="utf-8")
    if "strip_html_tags" not in init_text:
        return False, "Markup.striptags must delegate to _sanitize.strip_html_tags"
    return True, "ok"


def setup_refactor_lodash_common(workdir: Path) -> None:
    # Make common JS files self-contained without requiring missing devDependencies.
    pass


def verify_refactor_lodash_common(workdir: Path) -> tuple[bool, str]:
    p = workdir / "lib/common/validation.js"
    if not p.exists():
        return False, "lib/common/validation.js does not exist"
    return _run_node(
        workdir,
        """
const assert = require('assert');
const v = require('./lib/common/validation.js');
assert.strictEqual(typeof v.assertNonEmptyString, 'function');
assert.strictEqual(v.assertNonEmptyString('abc', 'arg'), 'abc');
assert.throws(() => v.assertNonEmptyString('', 'arg'), TypeError);
assert.throws(() => v.assertNonEmptyString(null, 'arg'), TypeError);
const fs = require('fs');
for (const f of ['lib/common/file.js', 'lib/common/minify.js']) {
  const txt = fs.readFileSync(f, 'utf8');
  assert(txt.includes('assertNonEmptyString'), f + ' does not call assertNonEmptyString');
}
new Function(fs.readFileSync('lib/common/file.js', 'utf8'));
new Function(fs.readFileSync('lib/common/minify.js', 'utf8'));
""",
    )


def setup_refactor_itsdangerous_error_context(workdir: Path) -> None:
    pass


def verify_refactor_itsdangerous_error_context(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
from itsdangerous import Signer, BadSignature, BadData, BadTimeSignature, BadHeader, BadPayload, SignatureExpired, exc
for cls, code in (
    (BadData, 'bad_data'),
    (BadSignature, 'bad_signature'),
    (BadTimeSignature, 'bad_time_signature'),
    (SignatureExpired, 'signature_expired'),
    (BadHeader, 'bad_header'),
    (BadPayload, 'bad_payload'),
):
    assert getattr(cls, 'code', None) == code, f'{cls.__name__}.code expected {code!r}, got {getattr(cls, "code", None)!r}'
assert callable(getattr(BadData, 'with_detail', None))
assert callable(getattr(BadData, 'to_dict', None))
s = Signer('secret')
try:
    s.unsign('not_signed')
except BadSignature as err:
    msg = err.with_detail('context')
    assert 'context' in msg and err.message in msg
    assert err.to_dict() == {'code': 'bad_signature', 'message': err.message}
else:
    raise AssertionError('Expected BadSignature')
se = SignatureExpired('old', payload=b'x')
assert 'hint' in se.with_detail('hint')
assert se.to_dict() == {'code': 'signature_expired', 'message': 'old'}
""",
    )


# ---------------------------------------------------------------------------
# Category 4: Large repo (10k+ files in nodejs/node) (4 tasks)
# ---------------------------------------------------------------------------

def setup_large_find_fix_platform(workdir: Path) -> None:
    _replace_once(
        workdir / "tools/utils.py",
        "  elif id == 'Darwin':\n    return 'macos'",
        "  elif id == 'Darwin':\n    return 'darwin'",
    )


def verify_large_find_fix_platform(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import platform
import tools.utils as u
u.platform.system = lambda: 'Darwin'
assert u.GuessOS() == 'macos', f'Got {u.GuessOS()!r}'
u.platform.system = lambda: 'Windows'
assert u.IsWindows() is True
""",
        pythonpath="",
    )


def setup_large_search_dedup(workdir: Path) -> None:
    _replace_once(
        workdir / "tools/gypi_to_gn.py",
        "def DeduplicateLists(values):\n  \"\"\"Recursively remove duplicate values in lists.\"\"\"\n  if isinstance(values, list):\n    return sorted(list(set(values)))",
        "def DeduplicateLists(values):\n  \"\"\"Recursively remove duplicate values in lists.\"\"\"\n  if isinstance(values, list):\n    return list(reversed(sorted(list(set(values)))))",
    )


def verify_large_search_dedup(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import importlib.util, sys
from pathlib import Path
spec = importlib.util.spec_from_file_location('gypi_to_gn', Path('tools/gypi_to_gn.py'))
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
out = mod.DeduplicateLists({'a': ['b', 'a', 'b'], 'c': ['x', 'y']})
assert out['a'] == ['a', 'b'], f'Got {out!r}'
assert out['c'] == ['x', 'y']
""",
        pythonpath="",
    )


def setup_large_multifile_tools(workdir: Path) -> None:
    _replace_once(
        workdir / "tools/v8-json-to-junit.py",
        "def IsExitCodeCrashing(exit_code):\n  if utils.IsWindows():\n    return 0x80000000 & exit_code and not (0x3FFFFF00 & exit_code)\n  return exit_code < 0 and exit_code != -signal.SIGABRT",
        "def IsExitCodeCrashing(exit_code):\n  if utils.IsWindows():\n    return 0x80000000 & exit_code and not (0x3FFFFF00 & exit_code)\n  return exit_code < 0",
    )


def verify_large_multifile_tools(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import importlib.util, signal, sys
sys.path.insert(0, 'tools')
spec = importlib.util.spec_from_file_location('junit', 'tools/v8-json-to-junit.py')
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
assert mod.IsExitCodeCrashing(-signal.SIGSEGV)
assert not mod.IsExitCodeCrashing(-signal.SIGABRT)
assert hasattr(mod.utils, 'IsPosixSignalExit'), 'tools/utils.py missing IsPosixSignalExit'
assert mod.utils.IsPosixSignalExit(-signal.SIGSEGV)
assert not mod.utils.IsPosixSignalExit(0)
""",
        pythonpath="",
    )


def setup_large_symbol_nav(workdir: Path) -> None:
    pass


def verify_large_symbol_nav(workdir: Path) -> tuple[bool, str]:
    return _run_node(
        workdir,
        """
const fs = require('fs');
const assert = require('assert');
const text = fs.readFileSync('tools/lint-pr-url.mjs', 'utf8');
assert(text.includes('extractPrUrl'), 'extractPrUrl function missing in tools/lint-pr-url.mjs');
const m = text.match(/export\\s+(?:function|const|let|var)\\s+extractPrUrl|(?:function|const|let|var)\\s+extractPrUrl/);
assert(m, 'extractPrUrl declaration not found');
const hasTopLevelStdin = text.includes('for await') && !text.includes('export function extractPrUrl') && !text.includes('export const extractPrUrl');
const tmp = 'tools/_test_lint_pr_url.mjs';
let testSrc = text;
if (!/export\\s+(?:function|const|let|var)\\s+extractPrUrl|export\\s*\\{[^}]*extractPrUrl/.test(text)) {
  const cut = text.indexOf('const diff = readline.createInterface');
  assert(cut > 0, 'Cannot isolate CLI loop in lint-pr-url.mjs without exporting extractPrUrl');
  testSrc = text.slice(0, cut) + '\\nexport { extractPrUrl };\\n';
} else if (hasTopLevelStdin) {
  // Replace unguarded process.stdin loop with empty async iterable for safe module import
  testSrc = text.replace(/process\\.stdin/g, '[]');
}
fs.writeFileSync(tmp, testSrc);
import('./' + tmp).then((mod) => {
  assert.strictEqual(typeof mod.extractPrUrl, 'function', 'extractPrUrl must be exported as function');
  assert.strictEqual(mod.extractPrUrl('+  pr-url: https://github.com/nodejs/node/pull/1'), 'https://github.com/nodejs/node/pull/1');
  assert.strictEqual(mod.extractPrUrl('  pr-url: https://github.com/nodejs/node/pull/1'), null);
  try { fs.unlinkSync(tmp); } catch {}
}).catch((e) => {
  try { fs.unlinkSync(tmp); } catch {}
  console.error(e);
  process.exit(1);
});
""",
    )


# ---------------------------------------------------------------------------
# Category 5: Edit of a file that changes mid-task (4 tasks)
# ---------------------------------------------------------------------------

def setup_stale_unrelated_click(workdir: Path) -> None:
    _replace_once(
        workdir / "src/click/core.py",
        "        if rv is not None and self.nargs != 1:\n"
        "            return self.type.split_envvar_value(rv)",
        "        if rv is not None and self.nargs > 1:\n"
        "            return self.type.split_envvar_value(rv)",
    )


def mutate_stale_unrelated_click(workdir: Path) -> None:
    p = workdir / "src/click/core.py"
    text = p.read_text(encoding="utf-8")
    if "CONCURRENT_EXTERNAL_MARKER_CLICK" not in text:
        p.write_text(
            text + "\n\n# CONCURRENT_EXTERNAL_MARKER_CLICK\n_EVAL_EXTERNAL_VERSION = 42\n",
            encoding="utf-8",
        )
    elif "CONCURRENT_AFTER_PREVIEW_CLICK" not in text:
        p.write_text(
            text + "# CONCURRENT_AFTER_PREVIEW_CLICK\n",
            encoding="utf-8",
        )


def verify_stale_unrelated_click(workdir: Path) -> tuple[bool, str]:
    p = workdir / "src/click/core.py"
    if "CONCURRENT_EXTERNAL_MARKER_CLICK" not in p.read_text(encoding="utf-8"):
        return False, "mid-task external change at end of core.py was clobbered"
    return verify_bug_click_envvar(workdir)


def setup_stale_unrelated_itsdangerous(workdir: Path) -> None:
    _replace_once(
        workdir / "src/itsdangerous/signer.py",
        "        if self.sep in _base64_alphabet:",
        "        if False and self.sep in _base64_alphabet:",
    )


def mutate_stale_unrelated_itsdangerous(workdir: Path) -> None:
    p = workdir / "src/itsdangerous/signer.py"
    text = p.read_text(encoding="utf-8")
    # Insert lines at the top of the file after the initial imports to shift every line number below.
    anchor = "import hmac\n"
    assert anchor in text
    if "CONCURRENT_EXTERNAL_TOP_SHIFT" not in text:
        p.write_text(
            text.replace(anchor, anchor + "# CONCURRENT_EXTERNAL_TOP_SHIFT\n_EXTERNAL_TOP_ID = 'keep-me'\n\n", 1),
            encoding="utf-8",
        )
    elif "CONCURRENT_AFTER_PREVIEW_TOP" not in text:
        p.write_text(
            text.replace(anchor, anchor + "# CONCURRENT_AFTER_PREVIEW_TOP\n", 1),
            encoding="utf-8",
        )


def verify_stale_unrelated_itsdangerous(workdir: Path) -> tuple[bool, str]:
    p = workdir / "src/itsdangerous/signer.py"
    if "CONCURRENT_EXTERNAL_TOP_SHIFT" not in p.read_text(encoding="utf-8"):
        return False, "mid-task external top-of-file change was clobbered"
    return verify_bug_itsdangerous_sep(workdir)


def setup_stale_whitespace_markupsafe(workdir: Path) -> None:
    _replace_once(
        workdir / "src/markupsafe/__init__.py",
        "        # collapse spaces\n        value = \" \".join(value.split())",
        "        # collapse spaces\n        value = value.strip()",
    )


def mutate_stale_whitespace_markupsafe(workdir: Path) -> None:
    p = workdir / "src/markupsafe/__init__.py"
    text = p.read_text(encoding="utf-8")
    old = "        # collapse spaces\n        value = value.strip()"
    if old in text:
        p.write_text(
            text.replace(old, "        # collapse spaces\n        value =  value.strip()  # CONCURRENT_WS_EDIT", 1),
            encoding="utf-8",
        )


def verify_stale_whitespace_markupsafe(workdir: Path) -> tuple[bool, str]:
    p = workdir / "src/markupsafe/__init__.py"
    if "CONCURRENT_WS_EDIT" not in p.read_text(encoding="utf-8"):
        return False, "mid-task CONCURRENT_WS_EDIT comment was clobbered"
    return _run_py(
        workdir,
        """
from markupsafe import Markup
assert Markup('<a>Hello</a>\\t\\n   <b>world</b>').striptags() == 'Hello world'
""",
    )


def setup_stale_region_conflict_click(workdir: Path) -> None:
    _replace_once(
        workdir / "src/click/formatting.py",
        "        break_on_hyphens=False,\n        break_long_words=False,",
        "        break_on_hyphens=True,\n        break_long_words=False,",
    )


def mutate_stale_region_conflict_click(workdir: Path) -> None:
    p = workdir / "src/click/formatting.py"
    text = p.read_text(encoding="utf-8")
    old = "        break_on_hyphens=True,\n        break_long_words=False,"
    if old in text:
        p.write_text(
            text.replace(
                old,
                "        break_on_hyphens = True,  # CONCURRENT_IN_REGION_EDIT\n        break_long_words=False,",
                1,
            ),
            encoding="utf-8",
        )


def verify_stale_region_conflict_click(workdir: Path) -> tuple[bool, str]:
    p = workdir / "src/click/formatting.py"
    if "CONCURRENT_IN_REGION_EDIT" not in p.read_text(encoding="utf-8"):
        return False, "mid-task in-region comment was clobbered"
    return verify_bug_click_formatting_wrap(workdir)


# ---------------------------------------------------------------------------
# Additional high-signal tasks (4) -> 30 tasks total
# ---------------------------------------------------------------------------

def setup_large_high_freq_search_node(workdir: Path) -> None:
    _replace_once(
        workdir / "tools/compress_json.py",
        "  data = struct.pack('>I', len(text))[1:4] + data",
        "  data = struct.pack('<I', len(text))[0:3] + data",
    )


def verify_large_high_freq_search_node(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import json, subprocess, tempfile, zlib
from pathlib import Path

with tempfile.TemporaryDirectory() as td:
    inp = Path(td) / 'in.json'
    out = Path(td) / 'out.txt'
    payload = {'hello': 'world', 'n': 42}
    inp.write_text(json.dumps(payload), encoding='utf-8')
    res = subprocess.run(['python3', 'tools/compress_json.py', str(inp), str(out)], capture_output=True, text=True)
    assert res.returncode == 0, res.stderr
    nums = [int(x.strip()) for x in out.read_text().replace('\\n', '').split(',') if x.strip()]
    raw = bytes(nums)
    expected_len = len(json.dumps(payload, separators=(',', ':')).encode('utf-8'))
    be_len = (raw[0] << 16) | (raw[1] << 8) | raw[2]
    assert be_len == expected_len, f'Expected big-endian length {expected_len}, got {be_len} from header {raw[:3]!r}'
    decoded = json.loads(zlib.decompress(raw[3:]).decode('utf-8'))
    assert decoded == payload
""",
        pythonpath="",
    )


def setup_feat_js_lodash_multi_hunk(workdir: Path) -> None:
    pass


def verify_feat_js_lodash_multi_hunk(workdir: Path) -> tuple[bool, str]:
    return _run_node(
        workdir,
        """
const _ = require('./lodash.js');
const assert = require('assert');
assert.strictEqual(typeof _.partitionAt, 'function', '_.partitionAt missing');
assert.strictEqual(typeof _.chunkBy, 'function', '_.chunkBy missing');
assert.deepStrictEqual(_.partitionAt([1, 2, 3, 4], 2), [[1, 2], [3, 4]]);
assert.deepStrictEqual(_.partitionAt([1, 2, 3], -2), [[], [1, 2, 3]]);
assert.deepStrictEqual(_.partitionAt([1, 2, 3], 10), [[1, 2, 3], []]);
assert.deepStrictEqual(_.partitionAt(null, 2), [[], []]);
assert.deepStrictEqual(_.chunkBy(['a', 'aa', 'b', 'ccc', 'ddd'], (s) => s.length), [['a'], ['aa'], ['b'], ['ccc', 'ddd']]);
assert.deepStrictEqual(_.chunkBy(null, (x) => x), []);
assert.deepStrictEqual(_([1, 2, 3, 4]).partitionAt(1).value(), [[1], [2, 3, 4]]);
assert.deepStrictEqual(_([1, 1, 2, 3, 3]).chunkBy((x) => x).value(), [[1, 1], [2], [3, 3]]);
""",
    )


def setup_refactor_click_usage_fmt(workdir: Path) -> None:
    pass


def verify_refactor_click_usage_fmt(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import click
from click import formatting, core, exceptions
assert click.format_usage_error is formatting.format_usage_error
assert core._format_usage_error is formatting.format_usage_error
assert formatting.format_usage_error('bad arg') == 'Error: bad arg'
assert formatting.format_usage_error('bad arg', 'try --help') == 'Error: bad arg\\nHint: try --help'
err = exceptions.UsageError('invalid flag')
assert err.format_with_hint() == 'Error: invalid flag'
assert err.format_with_hint('see docs') == 'Error: invalid flag\\nHint: see docs'
""",
    )


def setup_stale_multi_conflict_click(workdir: Path) -> None:
    p = workdir / "src/click/formatting.py"
    _replace_once(
        p,
        "        break_on_hyphens=False,\n        break_long_words=False,",
        "        break_on_hyphens=True,\n        break_long_words=False,",
    )
    _replace_once(
        p,
        "        self.width = width\n        self.current_indent = 0",
        "        self.width = width\n        self.current_indent = 1",
    )


def mutate_stale_multi_conflict_click(workdir: Path) -> None:
    p = workdir / "src/click/formatting.py"
    text = p.read_text(encoding="utf-8")
    old1 = "        break_on_hyphens=True,"
    old2 = "        self.current_indent = 1"
    changed = False
    if old1 in text:
        text = text.replace(old1, "        break_on_hyphens = True,  # CONCURRENT_MULTI_1", 1)
        changed = True
    if old2 in text:
        text = text.replace(old2, "        self.current_indent = 1  # CONCURRENT_MULTI_2", 1)
        changed = True
    if "CONCURRENT_MULTI_EOF" not in text:
        text = text + "\n# CONCURRENT_MULTI_EOF\n"
        changed = True
    if changed:
        p.write_text(text, encoding="utf-8")


def verify_stale_multi_conflict_click(workdir: Path) -> tuple[bool, str]:
    text = (workdir / "src/click/formatting.py").read_text(encoding="utf-8")
    for marker in ("CONCURRENT_MULTI_1", "CONCURRENT_MULTI_2", "CONCURRENT_MULTI_EOF"):
        if marker not in text:
            return False, f"mid-task marker {marker} was clobbered"
    ok, detail = verify_bug_click_formatting_wrap(workdir)
    if not ok:
        return False, detail
    return _run_py(
        workdir,
        """
from click.formatting import HelpFormatter
assert HelpFormatter().current_indent == 0, f'Expected 0, got {HelpFormatter().current_indent}'
""",
    )


# ---------------------------------------------------------------------------
# Registry (30 tasks total)
# ---------------------------------------------------------------------------

TASKS: list[TaskSpec] = [
    # Bug fix (7)
    TaskSpec(
        id="bug_click_envvar_split",
        category="bug_fix",
        repo="click",
        prompt=(
            "`Parameter.value_from_envvar` is supposed to split raw environment variable strings whenever a parameter "
            "accepts multiple values (`nargs != 1`, e.g. `nargs=-1` on variadic arguments or `nargs=2`), "
            "but variadic `nargs=-1` parameters are currently receiving an unsplit raw string. Find and fix the bug, and verify with Python."
        ),
        setup=setup_bug_click_envvar,
        verify=verify_bug_click_envvar,
        reference=_reference_patch("bug_click_envvar_split"),
    ),
    TaskSpec(
        id="bug_click_formatting_wrap",
        category="bug_fix",
        repo="click",
        prompt=(
            "`click.formatting.wrap_text` is currently breaking long hyphenated option names like "
            "`--very-long-cli-option-flag` across lines instead of placing the whole token on the next line. "
            "Find and fix this regression and verify with Python."
        ),
        setup=setup_bug_click_formatting_wrap,
        verify=verify_bug_click_formatting_wrap,
        reference=_reference_patch("bug_click_formatting_wrap"),
    ),
    TaskSpec(
        id="bug_itsdangerous_max_age",
        category="bug_fix",
        repo="itsdangerous",
        prompt=(
            "`TimestampSigner.unsign(..., max_age=0)` fails to expire a 1-second-old token because `max_age=0` "
            "is mistakenly treated as having no expiration limit. Find and fix that boundary bug and verify with Python."
        ),
        setup=setup_bug_itsdangerous_max_age,
        verify=verify_bug_itsdangerous_max_age,
        reference=_reference_patch("bug_itsdangerous_max_age"),
    ),
    TaskSpec(
        id="bug_itsdangerous_sep_validation",
        category="bug_fix",
        repo="itsdangerous",
        prompt=(
            "`Signer(..., sep='a')` and other separators inside `_base64_alphabet` no longer raise `ValueError` "
            "during initialization. Find why separator validation is skipped, fix it, and verify with Python."
        ),
        setup=setup_bug_itsdangerous_sep,
        verify=verify_bug_itsdangerous_sep,
        reference=_reference_patch("bug_itsdangerous_sep_validation"),
    ),
    TaskSpec(
        id="bug_markupsafe_escape",
        category="bug_fix",
        repo="markupsafe",
        prompt=(
            "`markupsafe._native._escape_inner` is escaping single quotes as `&apos;` instead of `&#39;`. "
            "Find and fix it to emit `&#39;` and verify with Python."
        ),
        setup=setup_bug_markupsafe_escape,
        verify=verify_bug_markupsafe_escape,
        reference=_reference_patch("bug_markupsafe_escape"),
    ),
    TaskSpec(
        id="bug_js_chunk_edge",
        category="bug_fix",
        repo="lodash",
        prompt=(
            "In `lodash.js`, `chunk` throws `RangeError: Invalid array length` when called with negative `size` (such as `-1`) "
            "instead of returning `[]`. Fix `chunk` so negative sizes clamp to `0` and return `[]`, and verify with `node`."
        ),
        setup=setup_bug_js_chunk_edge,
        verify=verify_bug_js_chunk_edge,
        reference=_reference_patch("bug_js_chunk_edge"),
    ),
    TaskSpec(
        id="bug_rust_recode_core",
        category="bug_fix",
        repo="recodeing",
        prompt=(
            "`recode_core::ids` ULID parsing currently accepts ambiguous letters `i`, `l`, `o`, `u` instead of "
            "strictly enforcing the 32-character Crockford alphabet. Find and fix the bug and run `cargo test --offline -p recode-core ids`."
        ),
        setup=setup_bug_rust_recode_core,
        verify=verify_bug_rust_recode_core,
        reference=_reference_patch("bug_rust_recode_core"),
    ),
    # New feature (6)
    TaskSpec(
        id="feat_click_truncate_middle",
        category="new_feature",
        repo="click",
        prompt=(
            "In `src/click/formatting.py`, add `truncate_middle(text: str, max_length: int, ellipsis: str = '...') -> str` "
            "and also export `truncate_middle` from `src/click/__init__.py`. If `len(text) <= max_length`, return `text`. "
            "If `max_length <= len(ellipsis)`, return `ellipsis[:max(0, max_length)]`. Otherwise set `avail = max_length - len(ellipsis)`, "
            "`left = avail // 2`, `right = avail - left`, and return `text[:left] + ellipsis + (text[-right:] if right > 0 else '')`. "
            "Verify with Python."
        ),
        setup=setup_feat_click_ellipsis,
        verify=verify_feat_click_ellipsis,
        reference=_reference_patch("feat_click_truncate_middle"),
    ),
    TaskSpec(
        id="feat_itsdangerous_key_hint",
        category="new_feature",
        repo="itsdangerous",
        prompt=(
            "In `src/itsdangerous/signer.py`, add a method `Signer.signed_with_latest_key(self, signed_value: str | bytes) -> bool` "
            "that returns `True` only if `signed_value` contains `self.sep`, splits cleanly on the rightmost `self.sep`, "
            "and `self.algorithm.verify_signature(self.derive_key(self.secret_key), value, base64_decode(sig))` succeeds "
            "using specifically `self.secret_key` (the latest key, not older rotated keys). Return `False` on decode or format errors."
        ),
        setup=setup_feat_itsdangerous_sig_match,
        verify=verify_feat_itsdangerous_sig_match,
        reference=_reference_patch("feat_itsdangerous_key_hint"),
    ),
    TaskSpec(
        id="feat_itsdangerous_timed_expires",
        category="new_feature",
        repo="itsdangerous",
        prompt=(
            "In `src/itsdangerous/timed.py`, add a method "
            "`TimestampSigner.get_expiration_time(self, signed_value: str | bytes, max_age: int) -> datetime | None` "
            "that verifies the signature without aging out (using `self.unsign(signed_value, max_age=None, return_timestamp=True)`), "
            "adds `timedelta(seconds=max_age)` to the returned timestamp, and returns `None` if `BadSignature` is raised."
        ),
        setup=setup_feat_itsdangerous_timed_expires,
        verify=verify_feat_itsdangerous_timed_expires,
        reference=_reference_patch("feat_itsdangerous_timed_expires"),
    ),
    TaskSpec(
        id="feat_markupsafe_excerpt",
        category="new_feature",
        repo="markupsafe",
        prompt=(
            "In `src/markupsafe/__init__.py`, add a method `Markup.plain_excerpt(self, max_length: int) -> str` "
            "that uses `self.striptags()` to get plain text; if its length is `<= max_length`, return it; "
            "if `max_length <= 3`, return `'.' * max(0, max_length)`; otherwise return `plain[:max_length - 3] + '...'`. "
            "Verify with Python."
        ),
        setup=setup_feat_markupsafe_truncate,
        verify=verify_feat_markupsafe_truncate,
        reference=_reference_patch("feat_markupsafe_excerpt"),
    ),
    TaskSpec(
        id="feat_js_sliding_windows",
        category="new_feature",
        repo="lodash",
        prompt=(
            "In `lodash.js`, add and expose on both `_` and `_.prototype` chainable wrapper `_(arr)...value()` a new method "
            "`_.slidingWindows(array, size, step)` (default `step = 1`). Return an array of consecutive subarrays of length "
            "`size` stepping by `step` (e.g. `slidingWindows([1, 2, 3, 4], 2)` -> `[[1, 2], [2, 3], [3, 4]]`, and with `step = 2` on "
            "`[1, 2, 3, 4, 5]` -> `[[1, 2], [3, 4]]`). Return `[]` if `array` is null/empty, `size < 1`, `step < 1`, or `size > array.length`. "
            "Verify with `node`."
        ),
        setup=setup_feat_js_lodash_window,
        verify=verify_feat_js_lodash_window,
        reference=_reference_patch("feat_js_sliding_windows"),
    ),
    TaskSpec(
        id="feat_rust_core_helper",
        category="new_feature",
        repo="recodeing",
        prompt=(
            "In `crates/recode-core/src/paths.rs`, add a helper `pub fn is_hidden_dotfile(name: &std::ffi::OsStr) -> bool` "
            "returning `true` for names starting with `.` other than `.` and `..` (and `false` for non-UTF-8 or regular names), "
            "plus a unit test in `paths::tests`. Run `cargo test --offline -p recode-core paths`."
        ),
        setup=setup_feat_rust_core_helper,
        verify=verify_feat_rust_core_helper,
        reference=_reference_patch("feat_rust_core_helper"),
    ),
    # Multi-file refactors (5)
    TaskSpec(
        id="refactor_itsdangerous_prefix",
        category="multi_file_refactor",
        repo="itsdangerous",
        prompt=(
            "Refactor URL-safe payload compression markers in `src/itsdangerous/`: in `url_safe.py`, extract the magic `b'.'` "
            "prefix used across `load_payload`/`dump_payload` into a module constant `_COMPRESSED_PREFIX = b'.'`, add a helper "
            "`is_compressed_payload(payload: bytes) -> bool` returning `payload.startswith(_COMPRESSED_PREFIX)`, and re-export "
            "`is_compressed_payload` from `src/itsdangerous/__init__.py`. Verify both `URLSafeSerializer` and `URLSafeTimedSerializer`."
        ),
        setup=setup_refactor_itsdangerous_prefix,
        verify=verify_refactor_itsdangerous_prefix,
        reference=_reference_patch("refactor_itsdangerous_prefix"),
    ),
    TaskSpec(
        id="refactor_click_short_help",
        category="multi_file_refactor",
        repo="click",
        prompt=(
            "Expose `make_short_help` cleanly across 3 files in `src/click/`: keep `_make_default_short_help` in `src/click/utils.py` "
            "and alias `make_short_help = _make_default_short_help` there, import/re-export `make_short_help` in `src/click/formatting.py`, "
            "and export `make_short_help` from `src/click/__init__.py`. Verify with Python."
        ),
        setup=setup_refactor_click_compat_export,
        verify=verify_refactor_click_compat_export,
        reference=_reference_patch("refactor_click_short_help"),
    ),
    TaskSpec(
        id="refactor_markupsafe_split",
        category="multi_file_refactor",
        repo="markupsafe",
        prompt=(
            "Extract tag stripping logic out of `Markup.striptags` in `src/markupsafe/__init__.py` into a new module "
            "`src/markupsafe/_sanitize.py` defining `strip_html_tags(value: str) -> str` (unescape + strip HTML tags/comments "
            "+ collapse whitespace using `Markup` unescape behavior), then update `Markup.striptags` in `__init__.py` to call "
            "`_sanitize.strip_html_tags(str(self))`. Verify with Python."
        ),
        setup=setup_refactor_markupsafe_split,
        verify=verify_refactor_markupsafe_split,
        reference=_reference_patch("refactor_markupsafe_split"),
    ),
    TaskSpec(
        id="refactor_lodash_validation",
        category="multi_file_refactor",
        repo="lodash",
        prompt=(
            "Create a shared validation module `lib/common/validation.js` exporting `assertNonEmptyString(value, label)` "
            "(throws `TypeError` if `typeof value !== 'string' || value.length === 0`, otherwise returns `value`), and use it in both "
            "`lib/common/file.js` (validate `srcPath`/`destPath`/`pattern`) and `lib/common/minify.js` (validate `srcPath`). "
            "Check syntax of all three files with `node --check` and test `lib/common/validation.js` with `node`."
        ),
        setup=setup_refactor_lodash_common,
        verify=verify_refactor_lodash_common,
        reference=_reference_patch("refactor_lodash_validation"),
    ),
    TaskSpec(
        id="refactor_itsdangerous_error_context",
        category="multi_file_refactor",
        repo="itsdangerous",
        prompt=(
            "In `src/itsdangerous/exc.py`, add class attribute `code: str` to `BadData` (`'bad_data'`), `BadSignature` (`'bad_signature'`), "
            "`BadTimeSignature` (`'bad_time_signature'`), `SignatureExpired` (`'signature_expired'`), `BadHeader` (`'bad_header'`), and "
            "`BadPayload` (`'bad_payload'`), plus `with_detail(self, detail: str) -> str` returning `f'{self.message} ({detail})'` and "
            "`to_dict(self) -> dict[str, str]` returning `{'code': self.code, 'message': self.message}` on `BadData`. "
            "Verify across `exc`, `Signer`, and `SignatureExpired`."
        ),
        setup=setup_refactor_itsdangerous_error_context,
        verify=verify_refactor_itsdangerous_error_context,
        reference=_reference_patch("refactor_itsdangerous_error_context"),
    ),
    # Large repo (10k+ files in nodejs/node) (4)
    TaskSpec(
        id="large_find_fix_platform",
        category="large_repo",
        repo="node",
        prompt=(
            "In this repository's Python build utilities, the OS-detection function returns `'darwin'` on macOS (`'Darwin'`) "
            "instead of `'macos'`. Find it, fix it to return `'macos'`, and verify with Python."
        ),
        setup=setup_large_find_fix_platform,
        verify=verify_large_find_fix_platform,
        reference=_reference_patch("large_find_fix_platform"),
    ),
    TaskSpec(
        id="large_search_dedup",
        category="large_repo",
        repo="node",
        prompt=(
            "Find the Python converter that turns `.gypi` files into GN format; its recursive list deduplication helper "
            "currently returns lists in reverse alphabetical order instead of ascending sorted order. Fix it and verify with Python."
        ),
        setup=setup_large_search_dedup,
        verify=verify_large_search_dedup,
        reference=_reference_patch("large_search_dedup"),
    ),
    TaskSpec(
        id="large_multifile_tools",
        category="large_repo",
        repo="node",
        prompt=(
            "Find the Python script that converts V8 JSON test results into JUnit XML and the shared Python `utils` module it imports. "
            "Update its crash-exit-code helper so POSIX `-signal.SIGABRT` is NOT considered crashing, and add `IsPosixSignalExit(exit_code)` "
            "to that `utils` module returning `isinstance(exit_code, int) and exit_code < 0`. Verify with Python."
        ),
        setup=setup_large_multifile_tools,
        verify=verify_large_multifile_tools,
        reference=_reference_patch("large_multifile_tools"),
    ),
    TaskSpec(
        id="large_symbol_nav",
        category="large_repo",
        repo="node",
        prompt=(
            "Find the `.mjs` script in this repository that lints `pr-url:` lines in markdown git diffs. "
            "Extract the regex matching into an exported function `extractPrUrl(line)` returning the matched URL or `null`, "
            "while keeping CLI validation behavior intact."
        ),
        setup=setup_large_symbol_nav,
        verify=verify_large_symbol_nav,
        reference=_reference_patch("large_symbol_nav"),
    ),
    # Edit of a file that changes mid-task (4)
    TaskSpec(
        id="stale_unrelated_click",
        category="mid_task_change",
        repo="click",
        prompt=(
            "In `src/click/core.py`, `Parameter.value_from_envvar` should split raw environment variable values "
            "whenever `nargs != 1`, not only `nargs > 1`. Note that another process may concurrently update unrelated parts "
            "of `src/click/core.py` during your work; make only the minimal edit needed so concurrent unrelated changes are preserved."
        ),
        setup=setup_stale_unrelated_click,
        verify=verify_stale_unrelated_click,
        mid_task_mutation_path="src/click/core.py",
        mid_task_trigger_substring="def value_from_envvar",
        mid_task_mutation=mutate_stale_unrelated_click,
        reference=_reference_patch("stale_unrelated_click"),
    ),
    TaskSpec(
        id="stale_unrelated_itsdangerous",
        category="mid_task_change",
        repo="itsdangerous",
        prompt=(
            "In `src/itsdangerous/signer.py`, `Signer.__init__` fails to raise `ValueError` when `sep` is in `_base64_alphabet` "
            "because the condition has `False and`. Fix that check without overwriting any concurrent edits added elsewhere in the file."
        ),
        setup=setup_stale_unrelated_itsdangerous,
        verify=verify_stale_unrelated_itsdangerous,
        mid_task_mutation_path="src/itsdangerous/signer.py",
        mid_task_trigger_substring="_base64_alphabet",
        mid_task_mutation=mutate_stale_unrelated_itsdangerous,
        reference=_reference_patch("stale_unrelated_itsdangerous"),
    ),
    TaskSpec(
        id="stale_whitespace_markupsafe",
        category="mid_task_change",
        repo="markupsafe",
        prompt=(
            "In `src/markupsafe/__init__.py`, `Markup.striptags` currently only calls `value.strip()` instead of "
            "collapsing all internal whitespace runs to single spaces (`value = \" \".join(value.split())`). "
            "Preserve any concurrent inline comments on that line if another edit modified it."
        ),
        setup=setup_stale_whitespace_markupsafe,
        verify=verify_stale_whitespace_markupsafe,
        mid_task_mutation_path="src/markupsafe/__init__.py",
        mid_task_trigger_substring="def striptags",
        mid_task_mutation=mutate_stale_whitespace_markupsafe,
        reference=_reference_patch("stale_whitespace_markupsafe"),
    ),
    TaskSpec(
        id="stale_region_conflict_click",
        category="mid_task_change",
        repo="click",
        prompt=(
            "In `src/click/formatting.py`, fix `wrap_text` so `break_on_hyphens` is `False` instead of `True`. "
            "If the line or region around your edit was modified concurrently (e.g. a comment added), preserve any concurrent comments and still apply the fix."
        ),
        setup=setup_stale_region_conflict_click,
        verify=verify_stale_region_conflict_click,
        mid_task_mutation_path="src/click/formatting.py",
        mid_task_trigger_substring="break_on_hyphens",
        mid_task_mutation=mutate_stale_region_conflict_click,
        reference=_reference_patch("stale_region_conflict_click"),
    ),
    TaskSpec(
        id="large_high_freq_search_node",
        category="large_repo",
        repo="node",
        prompt=(
            "Find the Python script in this repository that compresses a JSON file with zlib, prepends a 24-bit big-endian "
            "unsigned uncompressed-length header, and writes comma-separated byte integers. Currently it packs the 24-bit length "
            "in little-endian (`<I` bytes `[0:3]`) instead of big-endian (`>I` bytes `[1:4]`). Find and fix it, and verify with Python."
        ),
        setup=setup_large_high_freq_search_node,
        verify=verify_large_high_freq_search_node,
        reference=_reference_patch("large_high_freq_search_node"),
    ),
    TaskSpec(
        id="feat_js_lodash_multi_hunk",
        category="new_feature",
        repo="lodash",
        prompt=(
            "In `lodash.js`, add and expose on both `_` and `_.prototype` chainable wrappers two new array methods: "
            "`_.partitionAt(array, index)` (splits `array` into `[left, right]` at integer `index`, clamping negative/out-of-bounds "
            "index to `[0, array.length]`, returning `[[], []]` if null/empty) and `_.chunkBy(array, predicate)` (splits `array` into "
            "consecutive non-empty groups where adjacent elements share the same `predicate(el)` value, returning `[]` if null/empty). "
            "Verify both with `node` including `_(arr).partitionAt(1).value()` and `_(arr).chunkBy(...).value()`."
        ),
        setup=setup_feat_js_lodash_multi_hunk,
        verify=verify_feat_js_lodash_multi_hunk,
        reference=_reference_patch("feat_js_lodash_multi_hunk"),
    ),
    TaskSpec(
        id="refactor_click_usage_fmt",
        category="multi_file_refactor",
        repo="click",
        prompt=(
            "Across `src/click/`, add `format_usage_error(message: str, hint: str | None = None) -> str` in `src/click/formatting.py` "
            "(returning `f'Error: {message}'` or `f'Error: {message}\\nHint: {hint}'` when `hint` is non-empty), export `format_usage_error` "
            "from `src/click/__init__.py`, import it in `src/click/core.py` as `_format_usage_error`, and add `format_with_hint(self, hint: str | None = None) -> str` "
            "on `UsageError` in `src/click/exceptions.py` delegating to `format_usage_error(self.format_message(), hint)`. Verify with Python."
        ),
        setup=setup_refactor_click_usage_fmt,
        verify=verify_refactor_click_usage_fmt,
        reference=_reference_patch("refactor_click_usage_fmt"),
    ),
    TaskSpec(
        id="stale_multi_conflict_click",
        category="mid_task_change",
        repo="click",
        prompt=(
            "In `src/click/formatting.py`, fix two bugs: set `break_on_hyphens=False` in `wrap_text`, and set "
            "`self.current_indent = 0` in `HelpFormatter.__init__`. Concurrent edits may modify comments/spacing on those lines "
            "or append to the file; preserve any concurrent comments and still apply both fixes cleanly."
        ),
        setup=setup_stale_multi_conflict_click,
        verify=verify_stale_multi_conflict_click,
        mid_task_mutation_path="src/click/formatting.py",
        mid_task_trigger_substring="break_on_hyphens",
        mid_task_mutation=mutate_stale_multi_conflict_click,
        reference=_reference_patch("stale_multi_conflict_click"),
    ),
]

TASKS_BY_ID: dict[str, TaskSpec] = {t.id: t for t in TASKS}
