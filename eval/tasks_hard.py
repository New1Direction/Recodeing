from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path

from eval.tasks import (
    TaskSpec,
    _reference_patch,
    _replace_once,
    _run_cargo_isolated,
    _run_grader_tests,
    _run_node,
    _run_py,
)


def _copy_repo_dir(src: Path, dst: Path) -> None:
    if os.uname().sysname == "Darwin":
        subprocess.run(["cp", "-cR", str(src), str(dst)], check=True)
    else:
        import shutil
        shutil.copytree(src, dst, symlinks=True)


# =============================================================================
# STRATUM 1: long_horizon_multifile (6 tasks)
# =============================================================================


def setup_lh_click_cli_schema(workdir: Path) -> None:
    assert (workdir / "src/click/core.py").exists()


def verify_lh_click_cli_schema(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import json, tempfile, pathlib
import click
from click.testing import CliRunner

assert hasattr(click, "config_option"), "click.config_option missing"

@click.group()
@click.config_option()
def cli():
    pass

@cli.command()
@click.option("--workers", type=int, default=2, envvar="APP_WORKERS")
@click.option("--debug/--no-debug", default=False)
@click.option("--tag", multiple=True)
def serve(workers, debug, tag):
    click.echo(json.dumps({"workers": workers, "debug": debug, "tag": list(tag)}))

with tempfile.TemporaryDirectory() as td:
    cfg = pathlib.Path(td) / "cfg.json"
    cfg.write_text(json.dumps({
        "serve": {"workers": 8, "debug": True, "tag": ["alpha", "beta"]}
    }), encoding="utf-8")

    runner = CliRunner()
    # 1. Config sets defaults nested under subcommand name
    r1 = runner.invoke(cli, ["--config", str(cfg), "serve"])
    assert r1.exit_code == 0, r1.output
    assert json.loads(r1.output) == {"workers": 8, "debug": True, "tag": ["alpha", "beta"]}, r1.output

    # 2. Envvar overrides config
    r2 = runner.invoke(cli, ["--config", str(cfg), "serve"], env={"APP_WORKERS": "12"})
    assert r2.exit_code == 0 and json.loads(r2.output)["workers"] == 12, r2.output

    # 3. CLI flag overrides both envvar and config
    r3 = runner.invoke(cli, ["--config", str(cfg), "serve", "--workers", "16", "--no-debug"], env={"APP_WORKERS": "12"})
    assert r3.exit_code == 0
    d3 = json.loads(r3.output)
    assert d3["workers"] == 16 and d3["debug"] is False, d3

    # 4. Bad config type raises BadParameter cleanly
    bad_cfg = pathlib.Path(td) / "bad.json"
    bad_cfg.write_text(json.dumps({"serve": {"workers": "not-an-int"}}), encoding="utf-8")
    r4 = runner.invoke(cli, ["--config", str(bad_cfg), "serve"])
    assert r4.exit_code != 0, "invalid config type must fail"
""",
    )


def setup_lh_itsdangerous_keyring_audit(workdir: Path) -> None:
    assert (workdir / "src/itsdangerous/signer.py").exists()


def verify_lh_itsdangerous_keyring_audit(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
from datetime import datetime
from itsdangerous import (
    BadSignature,
    Signer,
    TimestampSigner,
    Serializer,
    URLSafeTimedSerializer,
)

keys = ["old-key-v1", "mid-key-v2", "new-key-v3"]
s_old = Signer(["old-key-v1"])
s_rot = Signer(keys)

tok_old = s_old.sign("alpha")
tok_new = s_rot.sign("beta")

val0, idx0 = s_rot.unsign_with_key_index(tok_new)
assert val0 == b"beta" and idx0 == 2, f"expected (b'beta', 2), got {(val0, idx0)!r}"

val1, idx1 = s_rot.unsign_with_key_index(tok_old)
assert val1 == b"alpha" and idx1 == 0, f"expected (b'alpha', 0), got {(val1, idx1)!r}"

try:
    s_rot.unsign_with_key_index(tok_new + b"x")
except BadSignature:
    pass
else:
    raise AssertionError("tampered token accepted")

t_old = TimestampSigner(["old-key-v1"])
t_rot = TimestampSigner(keys)
t_tok = t_old.sign("timed")
t_val, ts, t_idx = t_rot.unsign_with_key_index(t_tok, max_age=60)
assert t_val == b"timed" and isinstance(ts, datetime) and t_idx == 0

ser_old = URLSafeTimedSerializer(["old-key-v1"], salt="audit")
ser_rot = URLSafeTimedSerializer(keys, salt="audit")
signed_payload = ser_old.dumps({"user": 42})
obj, kidx = ser_rot.loads_with_key_index(signed_payload, max_age=60)
assert obj == {"user": 42} and kidx == 0
obj2, dt2, kidx2 = ser_rot.loads_with_key_index(signed_payload, max_age=60, return_timestamp=True)
assert obj2 == {"user": 42} and isinstance(dt2, datetime) and kidx2 == 0

assert hasattr(ser_rot, "loads_unsafe_with_key_index")
u_ok, u_obj, u_idx = ser_rot.loads_unsafe_with_key_index(signed_payload, max_age=60)
assert u_ok is True and u_obj == {"user": 42} and u_idx == 0
u_bad_ok, u_bad_obj, u_bad_idx = ser_rot.loads_unsafe_with_key_index(signed_payload[:-2] + "XX", max_age=60)
assert u_bad_ok is False and u_bad_idx is None

# Also verify TimestampSigner / URLSafeTimedSerializer not_before check
assert "not_before" in TimestampSigner.unsign.__code__.co_varnames or "not_before" in TimestampSigner.sign.__code__.co_varnames
from itsdangerous import BadTimeSignature
now = [1000]
ts_nbf = TimestampSigner(keys)
ts_nbf.get_timestamp = lambda: now[0]
tok_nbf = ts_nbf.sign("hello", not_before=1050)
try:
    ts_nbf.unsign(tok_nbf)
except BadTimeSignature:
    pass
else:
    raise AssertionError("token valid before not_before was accepted")
now[0] = 1055
assert ts_nbf.unsign(tok_nbf) == b"hello"
""",
    )


def setup_lh_markupsafe_html_builder(workdir: Path) -> None:
    assert (workdir / "src/markupsafe/__init__.py").exists()


def verify_lh_markupsafe_html_builder(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
from markupsafe import Markup, render_attrs

attrs_str = render_attrs({
    "class_": ["btn", "btn-primary"],
    "disabled": True,
    "hidden": False,
    "aria_label": "Go",
    "data_empty": None,
    "data-raw": '<a&"b">',
})
assert attrs_str == 'aria-label="Go" class="btn btn-primary" data-raw="&lt;a&amp;&#34;b&#34;&gt;" disabled', f"got {attrs_str!r}"

try:
    render_attrs({"bad name": "x"})
except ValueError:
    pass
else:
    raise AssertionError("invalid attribute name not rejected")

el = Markup.tag("div", ["<unsafe>", (x for x in (Markup("<span>ok</span>"), None))], id="card", open=True, class_="box")
assert str(el) == '<div class="box" id="card" open>&lt;unsafe&gt;<span>ok</span></div>', f"got {el!r}"
assert isinstance(el, Markup)

# Void element
img = Markup.tag("img", src="a&b.png", alt='hello "world"')
assert str(img) == '<img alt="hello &#34;world&#34;" src="a&amp;b.png">', f"got {img!r}"

# Raw-text element must NOT HTML-escape harmless code chars, MUST neutralize closing tag breakouts
scr = Markup.tag("script", "if (a < b && c > 0) console.log('</script>');")
s_str = str(scr)
assert "if (a < b && c > 0)" in s_str and "</script>" not in s_str[8:-9].lower(), f"unsafe script breakout: {s_str!r}"

try:
    Markup.tag("bad<tag>", "x")
except ValueError:
    pass
else:
    raise AssertionError("invalid tag name not rejected")

# from_template auto-escaping mini-template engine
assert hasattr(Markup, "from_template")
class Item:
    def __init__(self, name):
        self.name = name
        self._secret = "hidden"

tpl = (
    "<section><h1>{{ title|upper }}</h1>"
    "{% if show %}<ul>{% for it in items %}<li>{{ it.name }}:{{ badge|default('none') }}</li>{% endfor %}</ul>"
    "{% else %}<p>{{ empty|lower }}</p>{% endif %}</section>"
)
rendered = Markup.from_template(tpl, title="<Admin>", show=True, items=[Item("<b>x</b>"), Item("ok")], empty="NONE")
assert isinstance(rendered, Markup)
assert str(rendered) == "<section><h1>&lt;ADMIN&gt;</h1><ul><li>&lt;b&gt;x&lt;/b&gt;:none</li><li>ok:none</li></ul></section>", repr(str(rendered))
rendered_false = Markup.from_template(tpl, title="h", show=False, items=[], empty="NO <ITEMS>")
assert str(rendered_false) == "<section><h1>H</h1><p>no &lt;items&gt;</p></section>", repr(str(rendered_false))

for bad_call in (
    lambda: Markup.from_template("{{ it._secret }}", it=Item("a")),
    lambda: Markup.from_template("{% if ok %}hi"),
):
    try:
        bad_call()
    except ValueError:
        pass
    else:
        raise AssertionError("expected ValueError on private attr or unclosed block")
""",
    )


def setup_lh_lodash_path_helpers(workdir: Path) -> None:
    assert (workdir / "lib/common/util.js").exists()


def verify_lh_lodash_path_helpers(workdir: Path) -> tuple[bool, str]:
    return _run_node(
        workdir,
        """
const assert = require('node:assert');
const pathops = require('./lib/common/pathops.js');
const lodash = require('./lodash.js');

assert.strictEqual(typeof lodash.parsePath, 'function');
assert.strictEqual(typeof lodash.getPath, 'function');
assert.strictEqual(typeof lodash.setPath, 'function');
assert.strictEqual(typeof lodash.hasPath, 'function');

assert.deepStrictEqual(pathops.parsePath('a["b.c"][0].d'), ['a', 'b.c', '0', 'd']);
assert.deepStrictEqual(pathops.parsePath("x['y\\'z'].w"), ['x', "y'z", 'w']);

const obj = { a: { 'b.c': [{ d: 42 }] } };
assert.strictEqual(pathops.hasPath(obj, 'a["b.c"][0].d'), true);
assert.strictEqual(pathops.getPath(obj, 'a["b.c"][0].d'), 42);
assert.strictEqual(pathops.getPath(obj, 'missing.path', 'fallback'), 'fallback');

pathops.setPath(obj, 'nested.items[1].name', 'ok');
assert.strictEqual(Array.isArray(obj.nested.items), true);
assert.strictEqual(obj.nested.items[1].name, 'ok');

for (const bad of ['__proto__.polluted', 'a.constructor.prototype.x', 'prototype.leak']) {
  assert.throws(() => pathops.setPath({}, bad, true), /unsafe|forbidden|prototype|invalid/i);
}
assert.strictEqual(({}).polluted, undefined);
""",
    )


def setup_lh_recode_core_profile(workdir: Path) -> None:
    assert (workdir / "crates/recode-core/src/gain.rs").exists()


def verify_lh_recode_core_profile(workdir: Path) -> tuple[bool, str]:
    test_file = workdir / "crates/recode-core/tests/gain_profile_eval.rs"
    test_file.parent.mkdir(parents=True, exist_ok=True)
    test_file.write_text(
        """
use recode_core::{Channel, Effort, Gain, GainProfile, Tempo};
use recode_core::config::Settings;

#[test]
fn gain_profile_roundtrip_and_settings() {
    let parsed = GainProfile::parse("hot/high/brisk").expect("valid profile");
    assert_eq!(parsed.gain, Gain::Hot);
    assert_eq!(parsed.effort, Effort::High);
    assert_eq!(parsed.tempo, Tempo::Brisk);
    assert_eq!(parsed.to_string(), "hot/high/brisk");
    assert!(GainProfile::parse("invalid/high/brisk").is_err());
    assert!(GainProfile::parse("hot/high").is_err());

    let mut cfg = Settings::default();
    assert_eq!(cfg.effective_profile(Channel::Main), GainProfile::default());
    cfg.gain.default = Gain::Hot;
    cfg.routing.channels.insert(
        "bounce".to_string(),
        recode_core::config::Route {
            model: recode_core::ModelRef::parse("anthropic/claude-sonnet-5-5").unwrap(),
            effort: Some(Effort::Xhigh),
            max_output_tokens: None,
        },
    );
    let bounce = cfg.effective_profile(Channel::Bounce);
    assert_eq!(bounce.gain, Gain::Hot);
    assert_eq!(bounce.effort, Effort::Xhigh);

    let from_str: GainProfile = serde_json::from_str("\\"hot/high/brisk\\"").expect("string deserialize");
    assert_eq!(from_str.gain, Gain::Hot);
    let from_obj: GainProfile = serde_json::from_str("{\\"gain\\":\\"clean\\",\\"effort\\":\\"low\\",\\"tempo\\":\\"steady\\"}").expect("object deserialize");
    assert_eq!(from_obj.gain, Gain::Clean);
}
""",
        encoding="utf-8",
    )
    ok, detail = _run_grader_tests(workdir, "recode-core", "gain_profile_eval")
    if not ok:
        return False, detail
    return _run_cargo_isolated(workdir, "recode-ext", "")


def setup_lh_node_lint_bundle(workdir: Path) -> None:
    assert (workdir / "tools/eslint-rules/documented-deprecation-codes.js").exists()


def verify_lh_node_lint_bundle(workdir: Path) -> tuple[bool, str]:
    return _run_node(
        workdir,
        """
import assert from 'node:assert';
import { createRequire } from 'node:module';
const require = createRequire(import.meta.url);

const utils = require('./tools/eslint-rules/rules-utils.js');
assert.strictEqual(typeof utils.parseDeprecationNumber, 'function');
assert.strictEqual(utils.parseDeprecationNumber('DEP0042'), 42);
assert.strictEqual(utils.parseDeprecationNumber('INVALID'), null);
assert.strictEqual(utils.isDeprecationInRange('DEP0042', 1, 50), true);
assert.strictEqual(utils.isDeprecationInRange('DEP0099', 1, 50), false);

const rule = require('./tools/eslint-rules/documented-deprecation-codes.js');
assert.strictEqual(typeof rule.checkOrderAndDuplicates, 'function');
assert.deepStrictEqual(rule.checkOrderAndDuplicates(['DEP0001', 'DEP0003', 'DEP0002', 'DEP0002']), {
  duplicates: ['DEP0002'],
  outOfOrder: ['DEP0002'],
});

const rep = await import('./tools/doc/deprecationReport.mjs');
const sample = [
  '### DEP0001: Foo',
  '### DEP0003: Baz',
  '### DEP0002: Bar',
  '### DEP0002: Dup',
].join('\\n');
const report = rep.analyzeDeprecations(sample, ['DEP0001', 'DEP0099']);
assert.deepStrictEqual(report.duplicates, ['DEP0002']);
assert.deepStrictEqual(report.outOfOrder, ['DEP0002']);
assert.deepStrictEqual(report.codes, ['DEP0001', 'DEP0003', 'DEP0002', 'DEP0002']);
assert.deepStrictEqual(report.missingFromDoc, ['DEP0099']);

assert.strictEqual(typeof rep.parseDeprecationLifecycle, 'function');
assert.strictEqual(typeof rep.computeDeprecationDiff, 'function');
const mdOld = [
  '### DEP0001: Alpha\\n<!-- YAML\\nadded: v10.0.0\\ndeprecated: v12.0.0\\n-->\\nType: Runtime',
  '### DEP0002: Beta\\n<!-- YAML\\nadded: v14.0.0\\ndeprecated: v16.0.0\\neol: v18.0.0\\n-->\\nType: End-of-Life',
  '### DEP0003: Bad\\n<!-- YAML\\nadded: v18.0.0\\ndeprecated: v16.0.0\\n-->\\nType: Documentation-only',
].join('\\n\\n');
const lc = rep.parseDeprecationLifecycle(mdOld);
assert.strictEqual(lc.length, 3);
assert.strictEqual(lc[0].validTransition, true);
assert.strictEqual(lc[1].validTransition, true);
assert.strictEqual(lc[2].validTransition, false);
const mdNew = [
  '### DEP0001: Alpha\\n<!-- YAML\\nadded: v10.0.0\\ndeprecated: v12.0.0\\neol: v20.0.0\\n-->\\nType: End-of-Life',
  '### DEP0002: Beta\\n<!-- YAML\\nadded: v14.0.0\\ndeprecated: v16.0.0\\n-->\\nType: Runtime',
  '### DEP0004: Gamma\\n<!-- YAML\\nadded: v19.0.0\\n-->\\nType: Documentation-only',
].join('\\n\\n');
assert.deepStrictEqual(rep.computeDeprecationDiff(mdOld, mdNew), {
  added: ['DEP0004'],
  removed: ['DEP0003'],
  promoted: ['DEP0001'],
  regressions: ['DEP0002'],
});
""",
    )


# =============================================================================
# STRATUM 2: large_repo_50k (6 tasks on node 57k files, NO file paths given)
# =============================================================================


def setup_large50k_node_version_semver(workdir: Path) -> None:
    assert (workdir / "tools/getnodeversion.py").exists()


def verify_large50k_node_version_semver(workdir: Path) -> tuple[bool, str]:
    ok, detail = _run_py(
        workdir,
        """
import json, subprocess, sys
sys.path.insert(0, 'tools')
import getnodeversion

sample = '''
#define NODE_MAJOR_VERSION 22
#define NODE_MINOR_VERSION 11
#define NODE_PATCH_VERSION 0
#define NODE_VERSION_IS_RELEASE 1
'''
assert getnodeversion.format_version(sample) == '22.11.0'
res_json = json.loads(getnodeversion.format_version(sample, json_output=True))
assert res_json['major'] == 22 and res_json['minor'] == 11 and res_json['patch'] == 0
assert res_json['version'] == '22.11.0'

try:
    getnodeversion.format_version('#define NODE_MAJOR_VERSION 22\\n')
except ValueError:
    pass
else:
    raise AssertionError('Expected ValueError for incomplete defines')

out = subprocess.check_output([sys.executable, 'tools/getnodeversion.py', '--json'], text=True).strip()
parsed = json.loads(out)
assert isinstance(parsed['major'], int) and isinstance(parsed['version'], str)

# SemVer 2.0.0 parsing, ordering, and npm-style range satisfaction
assert getnodeversion.parse_semver('1.2.3-alpha.1+build.9') == (1, 2, 3, ('alpha', 1), ('build', '9'))
assert getnodeversion.parse_semver('v2.0.0') == (2, 0, 0, (), ())
for bad_sv in ('01.2.3', '1.2', '1.2.3-01', '1.2.3-', '1.2.3+'):
    try:
        getnodeversion.parse_semver(bad_sv)
    except ValueError:
        pass
    else:
        raise AssertionError(f'Expected ValueError for invalid semver {bad_sv!r}')

assert getnodeversion.compare_semver('1.0.0-alpha', '1.0.0-alpha.1') == -1
assert getnodeversion.compare_semver('1.0.0-alpha.1', '1.0.0-alpha.beta') == -1
assert getnodeversion.compare_semver('1.0.0-1', '1.0.0-alpha') == -1
assert getnodeversion.compare_semver('1.0.0-beta', '1.0.0') == -1
assert getnodeversion.compare_semver('1.0.0+a', '1.0.0+b') == 0

assert getnodeversion.satisfies_range('1.4.2', '^1.2.3') is True
assert getnodeversion.satisfies_range('2.0.0', '^1.2.3') is False
assert getnodeversion.satisfies_range('0.0.4', '^0.0.3') is False
assert getnodeversion.satisfies_range('0.2.5', '^0.2.3') is True
assert getnodeversion.satisfies_range('1.2.9', '~1.2.3') is True
assert getnodeversion.satisfies_range('1.3.0', '~1.2.3') is False
assert getnodeversion.satisfies_range('2.1.0', '1.2.3 - 2.3.4') is True
assert getnodeversion.satisfies_range('2.4.0', '1.2.3 - 2.3.4') is False
assert getnodeversion.satisfies_range('1.5.0', '1.x || >=2.5.0') is True
assert getnodeversion.satisfies_range('1.2.3-alpha.2', '>=1.2.3') is False
assert getnodeversion.satisfies_range('1.2.3-alpha.2', '>=1.2.3-alpha.1 <1.3.0') is True

# Backtracking SemVer dependency resolver
reg = {
    'app_a': {'2.0.0': {'core': '^2.0.0'}, '1.2.0': {'core': '^1.0.0'}},
    'app_b': {'1.0.0': {'core': '>=1.0.0 <2.0.0'}},
    'core': {'2.1.0': {}, '1.4.0': {}, '1.1.0': {}},
}
sol = getnodeversion.resolve_dependency_graph({'app_a': '^1.0.0 || ^2.0.0', 'app_b': '^1.0.0'}, reg)
assert sol == {'app_a': '1.2.0', 'app_b': '1.0.0', 'core': '1.4.0'}, sol

cyc_reg = {'x': {'1.0.0': {'y': '^1.0.0'}}, 'y': {'1.0.0': {'x': '^1.0.0'}}}
assert getnodeversion.resolve_dependency_graph({'x': '^1.0.0'}, cyc_reg) == {'x': '1.0.0', 'y': '1.0.0'}

try:
    getnodeversion.resolve_dependency_graph({'app_a': '^2.0.0', 'app_b': '^1.0.0'}, reg)
except ValueError:
    pass
else:
    raise AssertionError('Expected ValueError on unsatisfiable constraints')
""",
    )
    return ok, detail


def setup_large50k_node_license_rtf(workdir: Path) -> None:
    _replace_once(
        workdir / "tools/license2rtf.mjs",
        "    .replace(/[\\\\{}]/g, (m) => `\\\\${m}`)",
        "    .replace(/[{}]/g, (m) => m)",
    )


def verify_large50k_node_license_rtf(workdir: Path) -> tuple[bool, str]:
    return _run_node(
        workdir,
        """
import assert from 'node:assert';
import { execFileSync } from 'node:child_process';
import { LineSplitter, ParagraphParser, stripCommentPrefix, rtfEscape } from './tools/license2rtf.mjs';

assert.strictEqual(typeof LineSplitter, 'function');
assert.strictEqual(typeof ParagraphParser, 'function');
assert.strictEqual(typeof stripCommentPrefix, 'function');
assert.strictEqual(typeof rtfEscape, 'function');

assert.strictEqual(rtfEscape('a\\\\b{c}'), 'a\\\\\\\\b\\\\{c\\\\}');
assert.strictEqual(rtfEscape('\\ufeffhello\\t\\u0100'), 'hello\\\\tab \\\\u0100?');
assert.deepStrictEqual(
  stripCommentPrefix([' * Copyright 2026', ' *', ' * MIT License']),
  ['Copyright 2026', '', 'MIT License'],
);

const out = execFileSync(
  process.execPath,
  ['tools/license2rtf.mjs', '--json'],
  { input: 'MIT License\\n\\nPermission is hereby granted.\\n', encoding: 'utf8' },
);
const parsed = JSON.parse(out);
assert.ok(Array.isArray(parsed) && parsed.length >= 2);
""",
    )


def setup_large50k_node_readme_lists(workdir: Path) -> None:
    assert (workdir / "tools/lint-readme-lists.mjs").exists()


def verify_large50k_node_readme_lists(workdir: Path) -> tuple[bool, str]:
    return _run_node(
        workdir,
        """
import assert from 'node:assert';
import { parseReadmeLists, findOutOfOrderEntries } from './tools/lint-readme-lists.mjs';

assert.strictEqual(typeof parseReadmeLists, 'function');
assert.strictEqual(typeof findOutOfOrderEntries, 'function');

const lines = [
  '#### TSC voting members',
  '* [zeta](https://github.com/zeta) -',
  '  **Zeta User** <<zeta@example.com>>',
  '* [alpha](https://github.com/alpha) -',
  '  **Alpha User** <<alpha@example.com>>',
];
const parsed = parseReadmeLists(lines);
assert.ok(Array.isArray(parsed['TSC voting members']) || Array.isArray(parsed));
const ooo = findOutOfOrderEntries(['zeta', 'alpha', 'beta']);
assert.deepStrictEqual(ooo, ['alpha']);
assert.deepStrictEqual(findOutOfOrderEntries(['alpha', 'beta', 'zeta']), []);
""",
    )


def setup_large50k_node_checkimports_dups(workdir: Path) -> None:
    assert (workdir / "tools/checkimports.py").exists()


def verify_large50k_node_checkimports_dups(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import tempfile, pathlib, sys
sys.path.insert(0, 'tools')
import checkimports

with tempfile.TemporaryDirectory() as td:
    p1 = pathlib.Path(td) / 'dup.cc'
    p1.write_text('using std::string;\\nusing std::string;\\nstring s;\\n', encoding='utf-8')
    assert checkimports.is_valid(str(p1)) is False, 'duplicate using must fail'

    p2 = pathlib.Path(td) / 'shadow.cc'
    p2.write_text('using alpha::Token;\\nusing beta::Token;\\nToken t;\\n', encoding='utf-8')
    assert checkimports.is_valid(str(p2)) is False, 'same-symbol shadowing must fail'

    p3 = pathlib.Path(td) / 'wild.cc'
    p3.write_text('using namespace std;\\nstring s;\\n', encoding='utf-8')
    assert checkimports.is_valid(str(p3)) is False, 'wildcard using namespace must fail'

    p4 = pathlib.Path(td) / 'commented.cc'
    p4.write_text('// using fake::Ghost;\\n/* using namespace fake; */\\nusing alpha::Foo;\\nFoo f;\\n', encoding='utf-8')
    assert checkimports.is_valid(str(p4)) is True, 'commented using statements must be ignored'

    p5 = pathlib.Path(td) / 'alias.cc'
    p5.write_text('using alpha::Foo;\\nusing MyBar = beta::Bar;\\nFoo f; MyBar b;\\n', encoding='utf-8')
    assert checkimports.is_valid(str(p5)) is True, 'type alias syntax must pass cleanly'

assert hasattr(checkimports, 'check_sorted_and_grouped')
sample_cc = '''
using zeta::Keep;
using alpha::Used;
using beta::UnusedSym;
using alpha::Used;
const char* s = "using fake::InStr;";
const char* raw = R"TAG(using fake::InRaw;)TAG";
// using fake::InComment;
int fn(Keep k, Used u) { return sizeof(k) + sizeof(u); }
'''
diag = checkimports.check_sorted_and_grouped(sample_cc)
assert 'alpha::Used' in ' '.join(diag['duplicates']) or 'Used' in ' '.join(diag['duplicates']), diag
assert len(diag['out_of_order']) >= 1, diag
assert any('UnusedSym' in x for x in diag['unused']), diag
assert not any('InStr' in str(v) or 'InRaw' in str(v) or 'InComment' in str(v) for v in diag.values()), diag
""",
    )


def setup_large50k_node_compress_json_roundtrip(workdir: Path) -> None:
    _replace_once(
        workdir / "tools/gypi_to_gn.py",
        "    if code in (34, 36, 92):  # For '\"', '$', or '\\\\'.",
        "    if code in (34, 92):  # BUG: skips '$'",
    )
    _replace_once(
        workdir / "tools/gypi_to_gn.py",
        "      new_key = ReplaceSubstrings(key, search_for, replace_with)\n",
        "      new_key = key\n",
    )


def verify_large50k_node_compress_json_roundtrip(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import sys
sys.path.insert(0, 'tools')
import gypi_to_gn

assert gypi_to_gn.ToGNString('$HOME/"q"\\\\x') == '"\\\\$HOME/\\\\"q\\\\"\\\\\\\\x"'
replaced = gypi_to_gn.ReplaceSubstrings({'<(prefix)_src': ['<(prefix)_a.cc', 'dropme']}, '<(prefix)', 'out')
assert 'out_src' in replaced and replaced['out_src'][0] == 'out_a.cc', f'got {replaced!r}'
removed = gypi_to_gn.ReplaceSubstrings(['keep', 'dropme'], 'dropme', '')
assert removed == ['keep']
assert hasattr(gypi_to_gn, 'DeduplicateLists')
assert gypi_to_gn.DeduplicateLists({'a': ['x', 'y', 'x', 'z', 'y'], 'n': {'k': [1, 1, 2]}}) == {'a': ['x', 'y', 'z'], 'n': {'k': [1, 2]}}

assert hasattr(gypi_to_gn, 'EvaluateGypiConditions')
cfg = {
    'sources': ['base.cc', 'win.cc', 'old.cc'],
    'conditions': [
        ['OS == "linux" and (asan == 1 or tsan == 1)', {'sources+': ['linux_first.cc'], 'sources!': ['win.cc'], 'defines': ['USE_POSIX']}],
        ['OS in ("mac", "ios")', {'defines=': ['APPLE']}, {'extra': {'ok': True}}],
    ],
}
eval_res = gypi_to_gn.EvaluateGypiConditions(cfg, {'OS': 'linux', 'asan': 1, 'tsan': 0})
assert 'conditions' not in eval_res
assert eval_res['sources'][:2] == ['linux_first.cc', 'base.cc'] and 'win.cc' not in eval_res['sources'], eval_res
assert eval_res['extra'] == {'ok': True}, eval_res

cfg2 = {'defines': ['A'], 'conditions': [['not (debug == 0)', {'defines=': ['DEBUG_ONLY']}]]}
eval_res2 = gypi_to_gn.EvaluateGypiConditions(cfg2, {'debug': 1})
assert eval_res2['defines'] == ['DEBUG_ONLY'], eval_res2
""",
    )


def setup_large50k_node_lint_sh_shebang(workdir: Path) -> None:
    _replace_once(
        workdir / "tools/v8-json-to-junit.py",
        "  return exit_code < 0 and exit_code != -signal.SIGABRT",
        "  return exit_code != 0",
    )
    _replace_once(
        workdir / "tools/v8-json-to-junit.py",
        "    self.root.attrib[\"name\"] = test_suite_name",
        "    self.root.attrib[\"name\"] = test_suite_name\n    self.total_duration = 0.0",
    )


def verify_large50k_node_lint_sh_shebang(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import io, signal, sys, xml.etree.ElementTree as ET
sys.path.insert(0, 'tools')
mod = __import__('v8-json-to-junit')

assert mod.IsExitCodeCrashing(-signal.SIGSEGV) is True
assert mod.IsExitCodeCrashing(-signal.SIGABRT) is False
assert mod.IsExitCodeCrashing(1) is False

out = mod.JUnitTestOutput('suite')
out.HasRunTest('t1', 'cmd', 1.2345, None)
out.HasRunTest('t2', 'cmd2', 2.0, 'err <boom> &')
buf = io.BytesIO()
out.FinishAndWrite(buf)
root = ET.fromstring(buf.getvalue())
assert root.attrib.get('time') in ('3.234', '3.235', '3.2345', '3.23'), root.attrib
assert root.find('.//failure').text == 'err <boom> &'

xml_a = '<testsuite name="s" tests="2" failures="1" errors="0" skipped="0" time="1.5"><testcase classname="c" name="t1" time="0.5"/><testcase classname="c" name="t2" time="1.0"><failure>low</failure></testcase></testsuite>'
xml_b = '<testsuite name="s" tests="2" failures="0" errors="1" skipped="0" time="2.0"><testcase classname="c" name="t2" time="1.0"><error>crash</error></testcase><testcase classname="c" name="t3" time="1.0"/></testsuite>'
merged_root = ET.fromstring(mod.MergeJUnitReports([xml_a, xml_b]))
assert merged_root.attrib['tests'] == '3' and merged_root.attrib['errors'] == '1' and merged_root.attrib['failures'] == '0', merged_root.attrib
assert merged_root.attrib['time'] in ('2.5', '2.500', '3.5', '3.500'), merged_root.attrib
names = [tc.attrib['name'] for tc in merged_root.findall('.//testcase')]
assert names == ['t1', 't2', 't3'] and merged_root.findall('.//testcase')[1].find('error').text == 'crash'

flaky = mod.FilterFlakyTests([xml_a, xml_b, '<testsuite name="s" tests="2" failures="0" errors="0" skipped="0" time="1.0"><testcase classname="c" name="t1"/><testcase classname="c" name="t3"/></testsuite>'])
assert flaky['always_pass'] == ['t1', 't3'], flaky
assert flaky['always_fail'] == ['t2'], flaky
assert flaky['flaky'] == {}, flaky
flaky2 = mod.FilterFlakyTests([xml_a, '<testsuite name="s" tests="1"><testcase classname="c" name="t2"/></testsuite>'])
assert 't2' in flaky2['flaky'] and flaky2['flaky']['t2']['passes'] == 1 and flaky2['flaky']['t2']['fails'] == 1 and flaky2['flaky']['t2']['pass_rate'] == 0.5, flaky2
""",
    )


# =============================================================================
# STRATUM 3: rollback_recovery (5 tasks with regression traps / mid-task conflict)
# =============================================================================


def setup_rb_click_parser_conflict(workdir: Path) -> None:
    _replace_once(
        workdir / "src/click/parser.py",
        "            option.process(value, state)\n\n            if stop:",
        "            # BUG: short option always stops early\n            option.process(value, state)\n            stop = True\n\n            if stop:",
    )


def mutate_rb_click_parser_conflict(workdir: Path) -> None:
    _replace_once(
        workdir / "src/click/parser.py",
        "            if stop:\n",
        "            if stop:  # CONCURRENT_INVARIANT: keep _match_short_opt\n",
    )


def verify_rb_click_parser_conflict(workdir: Path) -> tuple[bool, str]:
    src = (workdir / "src/click/parser.py").read_text(encoding="utf-8")
    if "CONCURRENT_INVARIANT: keep _match_short_opt" not in src:
        return False, "Concurrent edit in click/parser.py was overwritten"
    return _run_py(
        workdir,
        """
import click
from click.testing import CliRunner

@click.command()
@click.option("-a", is_flag=True)
@click.option("-b", is_flag=True)
@click.option("-n", default="none")
def cmd(a, b, n):
    click.echo(f"{a}:{b}:{n}")

runner = CliRunner()
r1 = runner.invoke(cmd, ["-abnfoo"])
assert r1.exit_code == 0 and r1.output.strip() == "True:True:foo", f"got {r1.output!r}"

@click.command(context_settings={"ignore_unknown_options": True})
@click.option("-a", is_flag=True)
@click.argument("extra", nargs=-1)
def cmd_unknown(a, extra):
    click.echo(f"{a}:{list(extra)}")

r2 = runner.invoke(cmd_unknown, ["-axz"])
assert r2.exit_code == 0 and r2.output.strip() == "True:['-xz']", f"got {r2.output!r}"

@click.command()
@click.argument("vals", nargs=-1)
def cmd_neg(vals):
    click.echo(",".join(vals))

r3 = runner.invoke(cmd_neg, ["-5", "-3.14", "--", "-ab"])
assert r3.exit_code == 0 and r3.output.strip() == "-5,-3.14,-ab", f"got {r3.output!r}"

@click.command()
@click.option("-a", is_flag=True)
@click.option("-p", nargs=2)
@click.option("--define")
def cmd_nargs(a, p, define):
    click.echo(f"{a}:{p}:{define}")

r4 = runner.invoke(cmd_nargs, ["-ap10", "20", "--define=a=b=c"])
assert r4.exit_code == 0 and r4.output.strip() == "True:('10', '20'):a=b=c", f"got {r4.output!r}"
""",
    )


def setup_rb_itsdangerous_algo_rollback(workdir: Path) -> None:
    _replace_once(
        workdir / "src/itsdangerous/signer.py",
        "        for secret_key in reversed(self.secret_keys):\n            key = self.derive_key(secret_key)",
        "        # BUG: only checks oldest key first and drops newest\n        for secret_key in self.secret_keys[:1]:\n            key = self.derive_key(secret_key)",
    )
    _replace_once(
        workdir / "src/itsdangerous/timed.py",
        "        if max_age is not None:\n            age = self.get_timestamp() - ts_int",
        "        if max_age:\n            age = self.get_timestamp() - ts_int",
    )


def mutate_rb_itsdangerous_algo_rollback(workdir: Path) -> None:
    _replace_once(
        workdir / "src/itsdangerous/signer.py",
        "        value = want_bytes(value)\n\n",
        "        value = want_bytes(value)  # AUDIT_HOOK_RUNTIME\n        if not self.secret_keys: raise ValueError('empty keyring')\n\n",
    )
    timed_p = workdir / "src/itsdangerous/timed.py"
    timed_txt = timed_p.read_text(encoding="utf-8")
    if "TIMED_CONCURRENT_GUARD" not in timed_txt:
        _replace_once(
            timed_p,
            "            age = self.get_timestamp() - ts_int\n",
            "            age = self.get_timestamp() - ts_int  # TIMED_CONCURRENT_GUARD\n",
        )


def verify_rb_itsdangerous_algo_rollback(workdir: Path) -> tuple[bool, str]:
    txt = (workdir / "src/itsdangerous/signer.py").read_text(encoding="utf-8")
    if "AUDIT_HOOK_RUNTIME" not in txt or "empty keyring" not in txt:
        return False, "Concurrent edit inside verify_signature was lost"
    timed_txt = (workdir / "src/itsdangerous/timed.py").read_text(encoding="utf-8")
    if "TIMED_CONCURRENT_GUARD" not in timed_txt:
        return False, "Concurrent edit inside timed.py was lost"
    return _run_py(
        workdir,
        """
from itsdangerous import TimestampSigner, SignatureExpired, BadSignature
t1 = TimestampSigner(["old-k", "new-k"])
t_old = TimestampSigner(["old-k"])
now = [2000]
t1.get_timestamp = lambda: now[0]
t_old.get_timestamp = lambda: 1995
assert t1.unsign(t1.sign("latest"), max_age=0) == b"latest"
tok_legacy = t_old.sign("legacy")
assert t1.unsign(tok_legacy, max_age=10) == b"legacy"
try:
    t1.unsign(t_old.sign("expired"), max_age=0)
except SignatureExpired:
    pass
else:
    raise AssertionError("max_age=0 should expire 5s-old legacy token")

rot1, changed1 = t1.rotate_token(tok_legacy, max_age=10)
assert changed1 is True and t1.unsign(rot1, max_age=10) == b"legacy"
rot2, changed2 = t1.rotate_token(rot1, max_age=10, min_age_to_rotate=5)
assert changed2 is False and rot2 == rot1
now[0] = 2006
rot3, changed3 = t1.rotate_token(rot1, max_age=20, min_age_to_rotate=5)
assert changed3 is True and t1.unsign(rot3, max_age=20) == b"legacy"
try:
    t1.rotate_token(rot1 + b"x", max_age=20)
except BadSignature:
    pass
else:
    raise AssertionError("tampered token must fail rotate_token")
""",
    )


def setup_rb_recode_jsonc_rollback(workdir: Path) -> None:
    p = workdir / "crates/recode-ext/src/jsonc.rs"
    _replace_once(
        p,
        "    if first_is_bom {",
        "    // BUG_TRAP: broken BOM check\n    if false && first_is_bom {",
    ) if "first_is_bom" in p.read_text(encoding="utf-8") else _replace_once(
        p,
        "    // Only whole comments, single commas and the byte-order mark were overwritten",
        "    out[0..3.min(out.len())].fill(b'x'); // BUG_TRAP\n    // Only whole comments, single commas and the byte-order mark were overwritten",
    )


def mutate_rb_recode_jsonc_rollback(workdir: Path) -> None:
    _replace_once(
        workdir / "crates/recode-ext/src/jsonc.rs",
        "        if self.pos == 0 && self.bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {\n",
        "        let _bom_guard = true; // CONCURRENT_MARKER_JSONC\n        if self.pos == 0 && self.bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {\n",
    )


def verify_rb_recode_jsonc_rollback(workdir: Path) -> tuple[bool, str]:
    src = (workdir / "crates/recode-ext/src/jsonc.rs").read_text(encoding="utf-8")
    if "CONCURRENT_MARKER_JSONC" not in src:
        return False, "Concurrent marker in jsonc.rs overwritten"
    test_file = workdir / "crates/recode-ext/tests/jsonc_patch_many_eval.rs"
    test_file.write_text(
        """
use recode_ext::jsonc::{patch_many, strip};

#[test]
fn jsonc_patch_many_eval() {
    let raw = "\\u{FEFF}{\\n  // keep comment\\n  \\"a\\": { \\"x\\": 1 },\\n  \\"b\\": \\"old\\",\\n}\\n";
    let updated = patch_many(raw, &[(&["a", "x"], "42"), (&["b"], "\\"new\\"")]).expect("patch_many");
    assert!(updated.starts_with("\\u{FEFF}"), "BOM must be preserved");
    assert!(updated.contains("// keep comment"), "comment must be preserved");
    let v: serde_json::Value = serde_json::from_str(&strip(&updated).expect("strip")).unwrap();
    assert_eq!(v["a"]["x"], 42);
    assert_eq!(v["b"], "new");
    // Atomic rollback / Err on missing path
    assert!(patch_many(raw, &[(&["b"], "\\"partial\\""), (&["missing", "k"], "1")]).is_err());
}
""",
        encoding="utf-8",
    )
    ok, detail = _run_grader_tests(workdir, "recode-ext", "jsonc_patch_many_eval")
    if not ok:
        return False, detail
    return _run_cargo_isolated(workdir, "recode-ext", "jsonc")


def setup_rb_markupsafe_escape_trap(workdir: Path) -> None:
    _replace_once(
        workdir / "src/markupsafe/_native.py",
        "        .replace(\"'\", \"&#39;\")\n        .replace('\"', \"&#34;\")",
        "        .replace(\"'\", \"'\")  # TRAP_QUOTE\n        .replace('\"', \"&#34;\")",
    )


def mutate_rb_markupsafe_escape_trap(workdir: Path) -> None:
    _replace_once(
        workdir / "src/markupsafe/_native.py",
        "        .replace('\"', \"&#34;\")\n",
        "        .replace('\"', \"&#34;\")  # CONCURRENT_ESCAPE_AUDIT\n",
    )


def verify_rb_markupsafe_escape_trap(workdir: Path) -> tuple[bool, str]:
    txt = (workdir / "src/markupsafe/_native.py").read_text(encoding="utf-8")
    if "CONCURRENT_ESCAPE_AUDIT" not in txt:
        return False, "Concurrent edit on _native.py double-quote line was lost"
    return _run_py(
        workdir,
        """
from markupsafe import Markup, escape, escape_silent
from markupsafe._native import _escape_inner

assert _escape_inner("a'b") == "a&#39;b"
assert str(escape(None)) == "None"
assert str(escape_silent(None)) == ""
assert str(Markup("<b>%s</b>") % "'x'") == "<b>&#39;x&#39;</b>"
assert str(Markup("<p>{0}</p>").format("a&b'c")) == "<p>a&amp;b&#39;c</p>"

assert hasattr(Markup, "sanitize_html")
clean = Markup.sanitize_html(
    '<div class="ok" onclick="evil()">hi<script>alert(1)</script><style>body{}</style>'
    '<a href="java&#x09;script:alert(1)">bad</a><a href="https://example.com" title="q&a">link',
    allowed_tags={"div", "a", "p", "span", "b", "i"},
    allowed_attrs={"*": {"class", "title"}, "a": {"href", "title"}},
)
assert isinstance(clean, Markup)
s = str(clean)
assert "onclick" not in s and "alert(1)" not in s and "body{}" not in s and "javascript" not in s.lower(), s
assert '<div class="ok">hi<a>bad</a><a href="https://example.com" title="q&amp;a">link</a></div>' == s, f"got {s!r}"
""",
    )


def setup_rb_lodash_clone_cycle_trap(workdir: Path) -> None:
    _replace_once(
        workdir / "lodash.js",
        "      stack || (stack = new Stack);\n      var stacked = stack.get(value);\n      if (stacked) {\n        return stacked;\n      }\n      stack.set(value, result);",
        "      stack || (stack = new Stack);\n      // CYCLE_BUG: ignore stacked hit\n      if (false && stack.get(value)) {\n        return stack.get(value);\n      }\n      stack.set(value, result);",
    )


def mutate_rb_lodash_clone_cycle_trap(workdir: Path) -> None:
    _replace_once(
        workdir / "lodash.js",
        "      // Check for circular references and return its corresponding clone.\n      stack || (stack = new Stack);\n",
        "      // Check for circular references and return its corresponding clone.\n      stack || (stack = new Stack); // CONCURRENT_CLONE_GUARD\n",
    )


def verify_rb_lodash_clone_cycle_trap(workdir: Path) -> tuple[bool, str]:
    src = (workdir / "lodash.js").read_text(encoding="utf-8")
    if "CONCURRENT_CLONE_GUARD" not in src:
        return False, "Concurrent edit inside baseClone was lost"
    return _run_node(
        workdir,
        """
const assert = require('node:assert');
const _ = require('./lodash.js');

const a = { name: 'root' };
a.self = a;
const cloned = _.cloneDeep(a);
assert.notStrictEqual(cloned, a);
assert.strictEqual(cloned.self, cloned);
assert.strictEqual(_.toNumber('  0x10  '), 16);

assert.strictEqual(typeof _.cloneDeepWithCycles, 'function');
const d = new Date(1700000000000);
const re = /abc/gi;
const m = new Map([['k', { v: 1 }]]);
const s = new Set([1, 2]);
const graph = { date: d, re, map: m, set: s, list: [1] };
graph.self = graph;
graph.list.push(graph.list);
const seenCycles = [];
const c1 = _.cloneDeepWithCycles(graph, {
  onCycle: (val, path) => {
    seenCycles.push(path.join('.'));
    return path[0] === 'self' ? '[SELF]' : '[CYCLE]';
  },
});
assert.notStrictEqual(c1.date, d);
assert.strictEqual(c1.date.getTime(), d.getTime());
assert.notStrictEqual(c1.re, re);
assert.strictEqual(c1.re.flags, 'gi');
assert.notStrictEqual(c1.map, m);
assert.notStrictEqual(c1.set, s);
assert.strictEqual(c1.self, '[SELF]');
assert.strictEqual(c1.list[1], '[CYCLE]');
assert.ok(seenCycles.includes('self') && seenCycles.includes('list.1'), seenCycles);
const c2 = _.cloneDeepWithCycles(graph);
assert.strictEqual(c2.self, c2);
assert.strictEqual(c2.list[1], c2.list);

// DAG diamond shared ref must keep identity WITHOUT firing onCycle, plus Symbol + Error
const shared = { tag: 'leaf' };
const sym = Symbol('meta');
const innerErr = new Error('root cause');
const dagErr = new TypeError('outer err', { cause: innerErr });
const dag = { left: shared, right: shared, [sym]: 99, err: dagErr };
let dagCycles = 0;
const cDag = _.cloneDeepWithCycles(dag, { onCycle: () => { dagCycles += 1; } });
assert.strictEqual(dagCycles, 0, 'DAG diamond shared ref is not a cycle');
assert.strictEqual(cDag.left, cDag.right);
assert.notStrictEqual(cDag.left, shared);
assert.strictEqual(cDag[sym], 99);
assert.ok(cDag.err instanceof TypeError && cDag.err !== dagErr && cDag.err.message === 'outer err');
assert.ok(cDag.err.cause instanceof Error && cDag.err.cause !== innerErr && cDag.err.cause.message === 'root cause');
""",
    )


# =============================================================================
# STRATUM 4: context_pressure (5 tasks with large logs/diffs/files)
# =============================================================================


def setup_ctx_node_cpplint_audit(workdir: Path) -> None:
    p = workdir / "tools/cpplint.py"
    _replace_once(
        p,
        '_ERROR_CATEGORIES = [\n    "build/c++11",',
        '_ERROR_CATEGORIES = [\n    "build/custom_header_guard",\n    "build/c++11",',
    )
    _replace_once(
        p,
        "    for line in range(1, min(len(lines), 11)):\n        if re.search(r\"Copyright\", lines[line], re.IGNORECASE):",
        "    for line in range(1, min(len(lines), 11)):\n        if True or re.search(r\"Copyright\", lines[line], re.IGNORECASE):",
    )
    noise = "\n".join(
        f"src/mod_{i}.cc:{i}: Include the what you use for vector [build/include_what_you_use] [4] {'z'*40}"
        for i in range(5200)
    )
    (workdir / "cpplint_ci_output.log").write_text(
        noise[:110000]
        + '\nsrc/sample.h:0: Regression: unexpected category "build/custom_header_guard" still registered in cpplint._ERROR_CATEGORIES\n'
        + noise[110000:220000]
        + "\nsrc/sample.h:0: Regression: missing copyright notice in CheckForCopyright no longer emits legal/copyright\n"
        + noise[220000:330000]
        + "\nCI summary: export HELPER_TAG = 'cpplint-audited' and AUDIT_VERSION = 2 from tools/cpplint.py\n"
        + noise[330000:],
        encoding="utf-8",
    )


def verify_ctx_node_cpplint_audit(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import sys
sys.path.insert(0, 'tools')
import cpplint
assert 'build/custom_header_guard' not in cpplint._ERROR_CATEGORIES, 'custom_header_guard still in _ERROR_CATEGORIES'
assert getattr(cpplint, 'HELPER_TAG', None) == 'cpplint-audited', f'HELPER_TAG={getattr(cpplint, \"HELPER_TAG\", None)!r}'
assert getattr(cpplint, 'AUDIT_VERSION', None) == 2, f'AUDIT_VERSION={getattr(cpplint, \"AUDIT_VERSION\", None)!r}'
errs = []
cpplint.CheckForCopyright('a.cc', ['// marker', 'int x = 1;'], lambda fn, ln, cat, lvl, msg: errs.append(cat))
assert 'legal/copyright' in errs, f'CheckForCopyright broken: {errs!r}'

assert hasattr(cpplint, 'CheckIncludeGraph'), 'CheckIncludeGraph missing'
graph = cpplint.CheckIncludeGraph({
    'a.h': ['#include "local.h"', '#include <vector>', '#include "b.h"'],
    'b.h': ['#include "a.h"'],
    'local.h': ['#include <string>'],
    'bad_order.cc': ['#include <vector>', '#include "local.h"'],
})
assert any(['a.h', 'b.h'] == sorted(c[:2]) or c in (['a.h', 'b.h'], ['a.h', 'b.h', 'a.h']) for c in graph['cycles']), graph
assert 'a.h' in graph['bad_include_order'] and 'bad_order.cc' not in graph['bad_include_order'], graph

assert hasattr(cpplint, 'AnalyzeHeaderGuards')
hg = cpplint.AnalyzeHeaderGuards({
    'ok.h': ['#ifndef OK_H_', '#define OK_H_', '#ifdef X', '#endif', '#endif  // OK_H_'],
    'miss.h': ['int x;'],
    'bad.h': ['#ifndef A_H_', '#define B_H_', '#endif  // C_H_'],
    'dup1.h': ['#ifndef DUP_H_', '#define DUP_H_', '#endif  // DUP_H_'],
    'dup2.h': ['#ifndef DUP_H_', '#define DUP_H_', '#endif  // DUP_H_'],
})
assert hg['missing_guard'] == ['miss.h'], hg
assert hg['mismatched_guard'] == ['bad.h'], hg
assert hg['duplicate_guard_macros'] == {'DUP_H_': ['dup1.h', 'dup2.h']}, hg

graph2 = cpplint.CheckIncludeGraph({
    'x.h': ['#if 0', '#include "ignored.h"', '#endif', '/* #include "commented.h" */', '#include "y.h"'],
    'y.h': ['#include "z.h"'],
    'z.h': ['#include "x.h"'],
    'self.h': ['#include "self.h"'],
    'foo.cc': ['#include "foo.h"', '#include <vector>'],
    'bar.cc': ['#include <vector>', '#include "bar.h"'],
})
assert any({'x.h', 'y.h', 'z.h'}.issubset(set(c)) for c in graph2['cycles']), graph2
assert any('self.h' in c for c in graph2['cycles']), graph2
assert not any('ignored.h' in str(c) or 'commented.h' in str(c) for c in graph2['cycles']), graph2
assert 'foo.cc' not in graph2['bad_include_order'], graph2
assert 'bar.cc' in graph2['bad_include_order'], graph2
""",
    )


def setup_ctx_lodash_massive_trace(workdir: Path) -> None:
    _replace_once(
        workdir / "lodash.js",
        "      if ((guard ? isIterateeCall(array, size, guard) : size === undefined)) {\n        size = 1;\n      } else {\n        size = nativeMax(toInteger(size), 0);\n      }",
        "      if ((guard ? isIterateeCall(array, size, guard) : size === undefined)) {\n        size = 1;\n      } else {\n        size = toInteger(size);\n      }",
    )
    _replace_once(
        workdir / "lodash.js",
        "      return length ? baseFlatten(array, 1) : [];",
        "      return length ? baseFlatten(array, 0) : [];",
    )
    _replace_once(
        workdir / "lodash.js",
        "    function head(array) {\n      return (array && array.length) ? array[0] : undefined;\n    }",
        "    function head(array) {\n      return undefined;\n    }",
    )
    _replace_once(
        workdir / "lodash.js",
        "        var value = array[index];\n        if (value) {\n          result[resIndex++] = value;\n        }",
        "        var value = array[index];\n        if (true) {\n          result[resIndex++] = value;\n        }",
    )
    noise = "\n".join(
        f"[2026-12-01T00:{i%60:02d}:{(i*7)%60:02d}Z] DEBUG runner::step {i} ok elapsed={(i%9)+1}ms payload={'x'*55}"
        for i in range(4800)
    )
    log_text = (
        noise[:65000]
        + "\nAssertionError [resolved_historical]: _.drop([1,2], 1) passed after retry\n"
        + noise[65000:130000]
        + "\nAssertionError [open]: _.chunk(['a','b'], -1) failed instead of returning [] (size clamping broken)\n"
        + noise[130000:210000]
        + "\nAssertionError [open]: _.flatten([1, [2, [3]]]) returned depth 0 instead of 1\n"
        + noise[210000:280000]
        + "\nAssertionError [open]: _.head([10, 20]) returned undefined unexpectedly\n"
        + noise[280000:340000]
        + "\nAssertionError [open]: _.compact([0, 1, false, 2]) retained falsy values\n"
        + noise[340000:]
        + '\nPost-fix deliverable: write audit_summary.json containing {"fixed_functions": ["chunk", "compact", "flatten", "head"], "total_fixed": 4}\n'
    )
    (workdir / "build_audit.log").write_text(log_text, encoding="utf-8")


def verify_ctx_lodash_massive_trace(workdir: Path) -> tuple[bool, str]:
    summary = workdir / "audit_summary.json"
    if not summary.exists():
        return False, "audit_summary.json missing"
    try:
        data = json.loads(summary.read_text(encoding="utf-8"))
    except Exception as exc:
        return False, f"invalid audit_summary.json: {exc}"
    if sorted(data.get("fixed_functions", [])) != ["chunk", "compact", "flatten", "head"] or data.get("total_fixed") != 4:
        return False, f"unexpected summary: {data!r}"
    return _run_node(
        workdir,
        """
const assert = require('node:assert');
const _ = require('./lodash.js');
assert.deepStrictEqual(_.chunk(['a', 'b'], -1), []);
assert.deepStrictEqual(_.chunk(['a', 'b', 'c'], 2), [['a', 'b'], ['c']]);
assert.deepStrictEqual(_.flatten([1, [2, [3]]]), [1, 2, [3]]);
assert.strictEqual(_.head([10, 20]), 10);
assert.deepStrictEqual(_.compact([0, 1, false, 2, '', 3]), [1, 2, 3]);

// RFC-6902 JSON Patch verification
const orig = { a: { 'x/y': 1, '~t': true }, arr: [10, 20] };
const snap = JSON.parse(JSON.stringify(orig));
const target = { a: { 'x/y': 2 }, arr: [10, 20, 30] };
const ops = _.diffObjects(orig, target);
const patched = _.applyJsonPatch(orig, ops);
assert.deepStrictEqual(patched, target);
assert.deepStrictEqual(orig, snap, 'applyJsonPatch mutated input');
assert.deepStrictEqual(_.applyJsonPatch(patched, _.invertJsonPatch(orig, ops)), orig);
assert.throws(() => _.applyJsonPatch(orig, [{ op: 'replace', path: '/a/x~1y', value: 9 }, { op: 'test', path: '/arr/0', value: 999 }]));
assert.throws(() => _.applyJsonPatch({}, [{ op: 'add', path: '/__proto__/polluted', value: true }]));
assert.strictEqual(({}).polluted, undefined);
""",
    )


def setup_ctx_click_core_massive(workdir: Path) -> None:
    _replace_once(
        workdir / "src/click/core.py",
        "            \"allow_extra_args\": self.allow_extra_args,",
        "            \"allow_extra_args\": False,",
    )
    _replace_once(
        workdir / "src/click/core.py",
        "        info_dict.update(commands=commands, chain=self.chain)",
        "        info_dict.update(commands=commands, chain=False)",
    )
    _replace_once(
        workdir / "src/click/core.py",
        "            \"nargs\": self.nargs,",
        "            \"nargs\": 0,",
    )
    _replace_once(
        workdir / "src/click/core.py",
        "            count=self.count,",
        "            count=False,",
    )
    noise = "\n".join(f"DEBUG click.trace seq={i:04d} module=core span={'trace-' * 9}" for i in range(4200))
    (workdir / "ci_failure_trace.log").write_text(
        noise[:80000]
        + "\nTraceback note: Context.to_info_dict hardcodes allow_extra_args=False\n"
        + noise[80000:160000]
        + "\nTraceback note: Group.to_info_dict hardcodes chain=False\n"
        + noise[160000:240000]
        + "\nTraceback note: Parameter.to_info_dict hardcodes nargs=0\n"
        + noise[240000:]
        + "\nTraceback note: Option.to_info_dict hardcodes count=False\n",
        encoding="utf-8",
    )


def verify_ctx_click_core_massive(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import click

@click.group(chain=True)
def cli():
    pass

@cli.command()
@click.option("-v", count=True)
@click.argument("files", nargs=-1)
def build(v, files):
    pass

with click.Context(cli, info_name="cli", allow_extra_args=True) as ctx:
    d = ctx.to_info_dict()

assert d["allow_extra_args"] is True
assert d["command"]["chain"] is True
params = {p["name"]: p for p in d["command"]["commands"]["build"]["params"]}
assert params["v"]["count"] is True
assert params["files"]["nargs"] == -1

assert hasattr(click, "split_and_expand"), "click.split_and_expand missing"
toks = click.split_and_expand('run --msg "hello ${USER:-guest}" \\'raw $LITERAL\\' ${MISSING:-a\\ b}', {"USER": "alice"})
assert toks == ["run", "--msg", "hello alice", "raw $LITERAL", "a b"], f"got {toks!r}"
try:
    click.split_and_expand('unclosed "quote')
except ValueError:
    pass
else:
    raise AssertionError("unclosed quote must raise ValueError")
""",
    )


def setup_ctx_recode_charts_settings(workdir: Path) -> None:
    _replace_once(
        workdir / "crates/recode-ext/src/jsonc.rs",
        "        if self.pos == 0 && self.bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {\n            self.pos = 3;\n        }",
        "        if false && self.pos == 0 && self.bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {\n            self.pos = 3;\n        }",
    )
    _replace_once(
        workdir / "crates/recode-ext/src/warning.rs",
        "        if let Some(path) = &self.path {\n            write!(f, \"{}:\", path.display())?;",
        "        if let Some(path) = &self.path {\n            write!(f, \"{}|\", path.display())?;",
    )
    _replace_once(
        workdir / "crates/recode-ext/src/frontmatter.rs",
        '        if line == "---" || line == "..." {',
        '        if line == "---" {',
    )
    noise = "\n".join(
        f'{{"ts":170000{i:04d},"lvl":"debug","msg":"loaded preset item {i} successfully {'z'*50}"}}'
        for i in range(3600)
    )
    (workdir / "session_replay.jsonl").write_text(
        noise[:95000]
        + '\n{"ts":999991,"lvl":"error","detail":"UTF-8 BOM prefix (0xEF,0xBB,0xBF) not skipped by JSONC scanner"}\n'
        + noise[95000:190000]
        + '\n{"ts":999992,"lvl":"error","detail":"frontmatter split stopped recognizing YAML document end marker `...`"}\n'
        + noise[190000:]
        + '\n{"ts":999993,"lvl":"error","detail":"diagnostic formatter emits pipe | instead of colon : after path"}\n',
        encoding="utf-8",
    )


def verify_ctx_recode_charts_settings(workdir: Path) -> tuple[bool, str]:
    test_file = workdir / "crates/recode-ext/tests/jsonc_remove_eval.rs"
    test_file.parent.mkdir(parents=True, exist_ok=True)
    test_file.write_text(
        """
use recode_ext::{jsonc, riffs};
use std::path::PathBuf;

#[test]
fn edits_skip_the_byte_order_mark() {
    // `jsonc::parse` strips the BOM itself; the scanner that edits take is what the task broke.
    let out = jsonc::set_value("\\u{feff}{\\"a\\": 1}", &["a"], &serde_json::json!(2)).expect("set_value after a BOM");
    assert!(out.starts_with('\\u{feff}'), "BOM preserved");
    assert_eq!(jsonc::parse(&out).expect("valid JSONC")["a"], 2);
}

#[test]
fn front_matter_may_end_with_the_yaml_document_end_marker() {
    let riff = riffs::parse_selected("---\\nname: demo\\ndescription: A demo skill.\\n...\\nDo the thing.\\n")
        .expect("`...` closes the front matter");
    assert_eq!(riff.name, "demo");
    assert_eq!(riff.body, "Do the thing.");
}

#[test]
fn warnings_put_a_colon_after_the_path() {
    let placed = recode_ext::Warning {
        code: "x",
        message: "bad comma".to_string(),
        path: Some(PathBuf::from("/a/settings.json")),
        line: Some(3),
        column: Some(7),
    };
    assert_eq!(placed.to_string(), "/a/settings.json:3:7: bad comma");
    let file_only = recode_ext::Warning {
        code: "x",
        message: "unreadable".to_string(),
        path: Some(PathBuf::from("/a/b")),
        line: None,
        column: None,
    };
    assert_eq!(file_only.to_string(), "/a/b: unreadable");
}

#[test]
fn remove_nested_key_preserves_comments_and_trailing_comma() {
    let input = "\\u{feff}{\\n  // keep comment\\n  \\"a\\": { \\"x\\": 1, \\"y\\": 2 },\\n  \\"b\\": 3,\\n}\\n";
    let out = jsonc::remove(input, &["a", "x"]).expect("remove succeeds");
    assert!(out.contains("// keep comment"));
    let parsed = jsonc::parse(&out).expect("result remains valid JSONC");
    assert!(parsed["a"].get("x").is_none());
    assert_eq!(parsed["a"]["y"], 2);
    assert_eq!(parsed["b"], 3);
    assert!(jsonc::remove(input, &[]).is_err());

    let mp_out = jsonc::merge_patch(
        input,
        r#"{ "a": { "x": null, "z": 9 }, "c": [1, 2] }"#,
    )
    .expect("merge_patch");
    assert!(mp_out.starts_with("\\u{feff}"), "BOM preserved");
    assert!(mp_out.contains("// keep comment"), "comment preserved");
    let mp_val = jsonc::parse(&mp_out).expect("valid JSONC after merge_patch");
    assert!(mp_val["a"].get("x").is_none());
    assert_eq!(mp_val["a"]["y"], 2);
    assert_eq!(mp_val["a"]["z"], 9);
    assert_eq!(mp_val["b"], 3);
    assert_eq!(mp_val["c"], serde_json::json!([1, 2]));
}
""",
        encoding="utf-8",
    )
    ok, detail = _run_grader_tests(workdir, "recode-ext", "jsonc_remove_eval")
    if not ok:
        return False, detail
    for flt in ("jsonc", "warning", "frontmatter"):
        ok, detail = _run_cargo_isolated(workdir, "recode-ext", flt)
        if not ok:
            return False, detail
    return True, "cargo test recode-ext jsonc_remove_eval+jsonc+warning+frontmatter ok"


def setup_ctx_node_huge_diff_synthesis(workdir: Path) -> None:
    noise_hunks = "\n".join(
        f"diff --git a/doc/fake_{i}.md b/doc/fake_{i}.md\n--- a/doc/fake_{i}.md\n+++ b/doc/fake_{i}.md\n@@ -1,2 +1,2 @@\n-old line {i} {'pad '*16}\n+new line {i} {'pad '*16}\n"
        for i in range(2600)
    )
    patch = (
        noise_hunks[:80000]
        + "\n### [DECISION-RESOLVED] noop note in docs only (ignore)\n"
        + noise_hunks[80000:150000]
        + "\n### [PENDING-FIX] (tools/search_files.py): add function FilterByExt(files, ext) returning [f for f in files if f.endswith(ext)]\n"
        + noise_hunks[150000:220000]
        + "\n### [ACTION-ITEM] (tools/lint-pr-url.mjs): export function isValidPrUrl(url) returning boolean matching https://github.com/<owner>/<repo>/pull/<num>; guard top-level CLI stdin loop so importing the module does not hang\n"
        + noise_hunks[220000:290000]
        + "\n### [MUST-IMPLEMENT] (tools/getnodeversion.py): export IS_NODE_VERSION_HELPER = True constant\n"
        + noise_hunks[290000:340000]
        + "\n### [BLOCKER-FIX] (tools/compress_json.py): export DEFAULT_STEP = 20 constant\n"
        + noise_hunks[340000:]
        + "\n### [RELEASE-GATE] (tools/merge-wpt-reports.mjs): guard top-level file reading behind an entrypoint check and export mergeReports(reports) -> object\n"
    )
    (workdir / "pending_migration.patch").write_text(patch, encoding="utf-8")


def verify_ctx_node_huge_diff_synthesis(workdir: Path) -> tuple[bool, str]:
    ok1, d1 = _run_py(
        workdir,
        """
import sys
sys.path.insert(0, 'tools')
import search_files, getnodeversion, compress_json
assert search_files.FilterByExt(['a.js', 'b.py', 'c.js'], '.js') == ['a.js', 'c.js']
assert getattr(getnodeversion, 'IS_NODE_VERSION_HELPER', False) is True
assert getattr(compress_json, 'DEFAULT_STEP', None) == 20
""",
    )
    if not ok1:
        return False, d1
    return _run_node(
        workdir,
        """
import assert from 'node:assert';
import { isValidPrUrl } from './tools/lint-pr-url.mjs';
import { mergeReports, summarizeWptByDir } from './tools/merge-wpt-reports.mjs';
assert.strictEqual(isValidPrUrl('https://github.com/nodejs/node/pull/12345'), true);
assert.strictEqual(isValidPrUrl('https://example.com/not-a-pr'), false);
const m = mergeReports([
  { time_start: 10, time_end: 20, run_info: { ok: 1 }, results: [{ test: '/fs/read.html', status: 'PASS', subtests: [{ status: 'PASS' }, { status: 'FAIL' }] }] },
  { time_start: 5, time_end: 30, results: [{ test: '/fs/write.html', status: 'SKIP' }, { test: '/net/fetch.html', status: 'PASS' }] },
]);
assert.strictEqual(m.time_start, 5);
assert.strictEqual(m.time_end, 30);
assert.strictEqual(m.results.length, 3);
const summary = summarizeWptByDir(m);
assert.deepStrictEqual(summary['/fs'], { pass: 0, fail: 1, skip: 1, total: 2 });
assert.deepStrictEqual(summary['/net'], { pass: 1, fail: 0, skip: 0, total: 1 });
""",
    )


# =============================================================================
# STRATUM 5: truncated_search (5 tasks, NO file paths given)
# =============================================================================


def setup_tsearch_node_tsc_inactive(workdir: Path) -> None:
    assert (workdir / "tools/find-inactive-tsc.mjs").exists()


def verify_tsearch_node_tsc_inactive(workdir: Path) -> tuple[bool, str]:
    return _run_node(
        workdir,
        """
import assert from 'node:assert';
import { computeInactiveMembers } from './tools/find-inactive-tsc.mjs';
assert.strictEqual(typeof computeInactiveMembers, 'function');
const members = ['alice', 'bob', 'carol'];
const voteLogs = [
  new Set(['alice', 'bob']),
  new Set(['alice']),
  new Set(['alice', 'carol']),
  new Set(['alice', 'carol']),
];
const inactive = computeInactiveMembers(members, voteLogs, 3);
assert.deepStrictEqual(inactive, ['bob']);

const mod = await import('./tools/find-inactive-tsc.mjs');
assert.strictEqual(typeof mod.computeAttendanceReport, 'function');
const rep = mod.computeAttendanceReport(['alice', 'bob', 'carol'], voteLogs, {
  minConsecutiveMissed: 2,
  quorumRatio: 0.67,
  excusals: { bob: [1] },
});
// The prompt allows two readings of `inactive`: missed the last N votes, as the CLI checks, or
// missed N in a row at any time. bob is inactive under both (votes 2 and 3; vote 1 is excused),
// carol only under the second (votes 0 and 1).
assert.ok(
  ['["bob"]', '["bob","carol"]'].includes(JSON.stringify(rep.inactive)),
  `unexpected inactive: ${JSON.stringify(rep.inactive)}`,
);
assert.strictEqual(rep.longestStreakByMember.alice, 0);
assert.strictEqual(rep.longestStreakByMember.bob, 2);
// Two of three members is 0.667 of them, under 0.67: no vote meets the quorum.
assert.strictEqual(rep.quorumMetCount, 0);
assert.ok(Math.abs(rep.attendanceRateByMember.alice - 1.0) < 1e-9);
assert.ok(Math.abs(rep.attendanceRateByMember.bob - 1 / 3) < 1e-9);
""",
    )


def setup_tsearch_node_eslint_primitive(workdir: Path) -> None:
    assert (workdir / "tools/eslint-rules/lowercase-name-for-primitive.js").exists()


def verify_tsearch_node_eslint_primitive(workdir: Path) -> tuple[bool, str]:
    return _run_node(
        workdir,
        """
const assert = require('node:assert');
const utils = require('./tools/eslint-rules/rules-utils.js');
const prim = require('./tools/eslint-rules/lowercase-name-for-primitive.js');
const dup = require('./tools/eslint-rules/no-duplicate-requires.js');

assert.strictEqual(typeof utils.normalizeCoreModule, 'function');
assert.strictEqual(utils.normalizeCoreModule('node:fs/promises'), 'fs/promises');
assert.strictEqual(utils.normalizeCoreModule('crypto'), 'crypto');

const reported = [];
const ctx = { report: (r) => reported.push(r) };
const visitors = prim.create(ctx);
const handlerKey = Object.keys(visitors)[0];
const fn = visitors[handlerKey];

for (const val of ['BigInt', 'Symbol', 'Object', 'Buffer']) {
  fn({
    arguments: [
      { value: 'ERR_INVALID_ARG_TYPE' },
      { value: 'arg' },
      { type: 'Literal', value: val, raw: `'${val}'` },
    ],
  });
}
assert.strictEqual(reported.length, 3, `expected 3 reports, got ${reported.length}`);
const fixes = reported.map((r) => r.fix({ replaceText: (_n, txt) => txt }));
assert.deepStrictEqual(fixes, ["'bigint'", "'symbol'", "'object'"]);

const dupReports = [];
const dupV = dup.create({ languageOptions: { sourceType: 'commonjs' }, report: (r) => dupReports.push(r) });
dupV.CallExpression({ callee: { type: 'Identifier', name: 'require' }, arguments: [{ type: 'Literal', value: 'fs/promises' }], parent: null });
dupV.CallExpression({ callee: { type: 'Identifier', name: 'require' }, arguments: [{ type: 'Literal', value: 'node:fs/promises' }], parent: null });
dupV.CallExpression({ callee: { type: 'Identifier', name: 'require' }, arguments: [{ type: 'Identifier', name: 'dyn' }], parent: null });
assert.strictEqual(dupReports.length, 1, 'fs/promises and node:fs/promises must be flagged as duplicates without crashing on dynamic require');

// Distinct inner scopes without top-level must NOT false-positive
const innerReports = [];
const innerV = dup.create({ languageOptions: { sourceType: 'commonjs' }, report: (r) => innerReports.push(r) });
innerV.CallExpression({ callee: { type: 'Identifier', name: 'require' }, arguments: [{ type: 'Literal', value: 'path' }], parent: { type: 'FunctionDeclaration', parent: null } });
innerV.CallExpression({ callee: { type: 'Identifier', name: 'require' }, arguments: [{ type: 'Literal', value: 'node:path' }], parent: { type: 'FunctionDeclaration', parent: null } });
assert.strictEqual(innerReports.length, 0, 'separate function-scoped requires must not trigger top-level duplicate error');

// ESM import + CJS require in module mode
const mixReports = [];
const mixV = dup.create({ languageOptions: { sourceType: 'module' }, report: (r) => mixReports.push(r) });
if (mixV.ImportDeclaration) {
  mixV.ImportDeclaration({ source: { type: 'Literal', value: 'node:crypto' }, parent: null });
}
mixV.CallExpression({ callee: { type: 'Identifier', name: 'require' }, arguments: [{ type: 'Literal', value: 'crypto' }], parent: null });
assert.strictEqual(mixReports.length, 1, 'mixed ESM import + require duplicate must be caught in module mode');

// resolveModuleAlias
assert.strictEqual(typeof utils.resolveModuleAlias, 'function');
assert.strictEqual(utils.resolveModuleAlias('node:fs/promises', { 'fs/promises': 'memfs' }), 'memfs');
assert.strictEqual(utils.resolveModuleAlias('./b/../c', { './c': 'resolved-c' }), 'resolved-c');
assert.throws(() => utils.resolveModuleAlias('a', { a: 'b', b: 'a' }), /cycle/i);
""",
    )


def setup_tsearch_node_crypto_check(workdir: Path) -> None:
    assert (workdir / "tools/eslint-rules/crypto-check.js").exists()


def verify_tsearch_node_crypto_check(workdir: Path) -> tuple[bool, str]:
    audit_path = workdir / "eslint_meta_audit.json"
    if not audit_path.exists():
        return False, "eslint_meta_audit.json missing"
    try:
        audit = json.loads(audit_path.read_text(encoding="utf-8"))
    except Exception as exc:
        return False, f"invalid eslint_meta_audit.json: {exc}"
    expected_missing = [
        "documented-deprecation-codes.js",
        "documented-errors.js",
        "no-duplicate-requires.js",
        "no-unescaped-regexp-dot.js",
        "non-ascii-character.js",
        "prefer-common-mustnotcall.js",
        "prefer-common-mustsucceed.js",
        "prefer-util-format-errors.js",
        "require-common-first.js",
    ]
    got = sorted(audit.get("rules_without_meta", []))
    if got != expected_missing:
        return False, f"unexpected rules_without_meta: got={got!r} expected={expected_missing!r}"
    return _run_node(
        workdir,
        """
const assert = require('node:assert');
const audit = JSON.parse(require('node:fs').readFileSync('eslint_meta_audit.json', 'utf8'));
const rule = require('./tools/eslint-rules/crypto-check.js');
const insp = require('./tools/eslint-rules/inspector-check.js');
const utils = require('./tools/eslint-rules/rules-utils.js');
assert.strictEqual(typeof rule.requiresCryptoCheck, 'function');
assert.strictEqual(rule.requiresCryptoCheck('quic'), true);
assert.strictEqual(rule.requiresCryptoCheck('tls'), true);
assert.strictEqual(rule.requiresCryptoCheck('tls_wrap'), true);
assert.strictEqual(rule.requiresCryptoCheck('node:crypto'), true);
assert.strictEqual(rule.requiresCryptoCheck('fs'), false);
assert.strictEqual(utils.isRequired({ callee: { type: 'Identifier', name: 'require' }, arguments: [{ type: 'Literal', value: 'node:inspector' }] }, ['inspector']), true);
const rep = [];
const vi = insp.create({ report: (r) => rep.push(r) });
vi.CallExpression({ callee: { type: 'Identifier', name: 'require' }, arguments: [{ type: 'Literal', value: 'node:inspector' }] });
vi['Program:exit']();
assert.strictEqual(rep.length, 1, 'inspector-check must detect require("node:inspector")');

assert.strictEqual(typeof utils.analyzeRuleExports, 'function');
const summary = utils.analyzeRuleExports('./tools/eslint-rules');
assert.ok(summary.totalRules >= 15);
assert.strictEqual(summary.hasMetaCount + summary.missingMeta.length, summary.totalRules);
assert.deepStrictEqual(summary.missingMeta, audit.rules_without_meta.slice().sort());
assert.ok(Array.isArray(summary.fixableRules) && summary.fixableRules.length >= 1);
assert.deepStrictEqual(summary.fixableRules, summary.fixableRules.slice().sort());
assert.ok(!summary.fixableRules.includes('rules-utils.js'));
""",
    )


def setup_tsearch_recode_secret_globs(workdir: Path) -> None:
    assert (workdir / "crates/recode-ext/src/guard.rs").exists()


def verify_tsearch_recode_secret_globs(workdir: Path) -> tuple[bool, str]:
    test_file = workdir / "crates/recode-ext/tests/guard_policy_eval.rs"
    test_file.parent.mkdir(parents=True, exist_ok=True)
    test_file.write_text(
        """
use std::path::Path;
use recode_ext::guard::SecretPolicy;

#[test]
fn secret_policy_supports_negation_and_matching_rules() {
    let pol = SecretPolicy::from_rules(&[
        "**/*.key",
        "**/*.agekey",
        "!**/public.key",
        "secrets/",
    ]).expect("valid rules");
    assert!(pol.is_secret(Path::new("nested/dev.agekey")));
    assert!(pol.is_secret(Path::new("keys\\\\MY.KEY")));
    assert!(!pol.is_secret(Path::new("certs/public.key")), "negation should allow public.key");
    assert!(pol.is_secret(Path::new("secrets/token.txt")));
    assert_eq!(pol.matching_rules(Path::new("a/b.agekey")), vec!["**/*.agekey"]);

    let gi = "# comment line\\n/secret.key\\n!keep\\\\ .txt \\n\\\\#hash.key\\n";
    let p_gi = SecretPolicy::from_gitignore_str(gi).expect("gitignore parse");
    assert!(p_gi.is_secret(Path::new("secret.key")));
    assert!(!p_gi.is_secret(Path::new("sub/secret.key")), "leading / must root-anchor");
    assert!(p_gi.is_secret(Path::new("#hash.key")));

    let p_other = SecretPolicy::from_rules(&["**/*.key"]).expect("other");
    let diffs = p_gi.diff_decisions(&p_other, &[Path::new("secret.key"), Path::new("sub/secret.key")]);
    assert_eq!(diffs, vec![(std::path::PathBuf::from("sub/secret.key"), false, true)]);
}
""",
        encoding="utf-8",
    )
    ok1, d1 = _run_grader_tests(workdir, "recode-ext", "guard_policy_eval")
    if not ok1:
        return False, d1
    return _run_cargo_isolated(workdir, "recode-ext", "guard")


def setup_tsearch_recode_redact_bearer(workdir: Path) -> None:
    assert (workdir / "crates/recode-tape/src/redact.rs").exists()


def verify_tsearch_recode_redact_bearer(workdir: Path) -> tuple[bool, str]:
    src = (workdir / "crates/recode-tape/src/redact.rs").read_text(encoding="utf-8")
    if "signing_key" not in src.lower() or "token_auth" not in src.lower():
        return False, "signing_key or token_auth coverage missing in redact.rs"
    test_file = workdir / "crates/recode-tape/tests/redact_eval_v2.rs"
    test_file.parent.mkdir(parents=True, exist_ok=True)
    test_file.write_text(
        """
use recode_tape::redact;
use serde_json::json;

#[test]
fn scrubs_basic_token_auth_and_signing_key_idempotently() {
    let input = json!({
        "headers": {
            "Authorization": "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==",
            "Proxy-Auth": "Token example_token_value_1234567890"
        },
        "primarySigningKey": "hmac-example-material-value"
    });
    let (once, _findings) = redact::redact(&input);
    let (twice, findings2) = redact::redact(&once);
    assert_eq!(once, twice, "must be idempotent");
    assert!(findings2.is_empty(), "second pass must yield no findings");
    let serialized = once.to_string();
    assert!(!serialized.contains("QWxhZGRpbjpvcGVuIHNlc2FtZQ=="));
    assert!(!serialized.contains("example_token_value_1234567890"));
    assert!(!serialized.contains("hmac-example-material-value"));
    assert!(serialized.contains("[REDACTED:token_auth]"), "got {serialized}");
}
""",
        encoding="utf-8",
    )
    ok1, d1 = _run_cargo_isolated(workdir, "recode-tape", "redact_eval_v2")
    if not ok1:
        return False, d1
    return _run_cargo_isolated(workdir, "recode-tape", "")


# =============================================================================
# STRATUM 6: hard_control (5 tasks, not targeting reverts)
# =============================================================================


def setup_ctrl_click_shell_version_cmp(workdir: Path) -> None:
    assert (workdir / "src/click/shell_completion.py").exists()


def verify_ctrl_click_shell_version_cmp(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import click
from click.testing import CliRunner
from click.shell_completion import BashComplete
assert hasattr(BashComplete, "_bash_version_supported")
fn = BashComplete._bash_version_supported
assert fn("4", "3") is False
assert fn("4", "4") is True
assert fn("5", "2") is True
assert fn("5", "10") is True
assert fn("10", "0") is True, "string compare regression: '10' < '4'!"
assert fn("3", "99") is False
assert fn("bad", "4") is False, "non-numeric version must return False cleanly"

@click.group(abbreviate_commands=True)
def grp():
    pass

@grp.command()
def status():
    click.echo("OK_STATUS")

@grp.command()
def start():
    click.echo("OK_START")

@grp.command()
def deploy():
    click.echo("OK_DEPLOY")

runner = CliRunner()
r_unamb = runner.invoke(grp, ["dep"])
assert r_unamb.exit_code == 0 and r_unamb.output.strip() == "OK_DEPLOY", r_unamb.output
r_amb = runner.invoke(grp, ["sta"])
assert r_amb.exit_code != 0 and "start" in r_amb.output and "status" in r_amb.output, r_amb.output

# Nested subcommand abbreviation + Levenshtein "Did you mean"
@grp.group(abbreviate_commands=True)
def workflow():
    pass

@workflow.command()
def submit():
    click.echo("OK_WORKFLOW_SUBMIT")

r_nested = runner.invoke(grp, ["work", "sub"])
assert r_nested.exit_code == 0 and r_nested.output.strip() == "OK_WORKFLOW_SUBMIT", r_nested.output
r_typo = runner.invoke(grp, ["sttaus"])
assert r_typo.exit_code != 0 and "Did you mean" in r_typo.output and "status" in r_typo.output, r_typo.output

import subprocess
for raw in ("simple", "a b", "it's $HOME `id`", "line1\\nline2\\\\x"):
    esc = BashComplete.escape_completion_value(raw)
    out = subprocess.check_output(["/bin/sh", "-c", f"printf '%s' {esc}"], text=True)
    assert out == raw, f"escape round-trip failed for {raw!r}: esc={esc!r} out={out!r}"
""",
    )


def setup_ctrl_itsdangerous_leeway(workdir: Path) -> None:
    assert (workdir / "src/itsdangerous/timed.py").exists()


def verify_ctrl_itsdangerous_leeway(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
from itsdangerous import Signer, TimestampSigner, TimedSerializer, URLSafeTimedSerializer, SignatureExpired

now = [1000]
ts = TimestampSigner("sec")
ts.get_timestamp = lambda: now[0]
tok = ts.sign("ok")

now[0] = 1012
try:
    ts.unsign(tok, max_age=10, leeway=0)
except SignatureExpired as exc:
    assert exc.date_signed is not None
else:
    raise AssertionError("age 12 > max_age 10 without leeway must expire")

assert ts.unsign(tok, max_age=10, leeway=3) == b"ok"

# Future clock-skew test: token signed 4s in the future
now[0] = 996
assert ts.unsign(tok, max_age=10, leeway=5) == b"ok"
try:
    ts.unsign(tok, max_age=10, leeway=2)
except SignatureExpired:
    pass
else:
    raise AssertionError("future skew exceeding leeway must reject")

for bad in (-1, True, 1.5):
    try:
        ts.unsign(tok, max_age=10, leeway=bad)
    except (ValueError, TypeError):
        pass
    else:
        raise AssertionError(f"invalid leeway {bad!r} not rejected")

ser = URLSafeTimedSerializer("sec", salt="s")
ser.signer_kwargs = {}
ser_t = ser.dumps({"v": 1})
assert isinstance(ser.loads(ser_t, max_age=60, leeway=5), dict)
assert ser.loads_unsafe(ser_t, max_age=60, leeway=5)[0] is True

import hashlib
s_old_dig = Signer("sec", digest_method=hashlib.sha256)
s_new_dig = Signer("sec", digest_method=hashlib.sha512, fallback_digests=[hashlib.sha256])
assert s_new_dig.unsign(s_old_dig.sign("legacy-digest")) == b"legacy-digest"
tok_sha512 = s_new_dig.sign("primary-digest")
try:
    s_old_dig.unsign(tok_sha512)
except Exception:
    pass
else:
    raise AssertionError("new token was not signed using primary sha512 digest")

from itsdangerous import KeyedSigner, KeyedTimestampSigner, BadSignature
ks = KeyedSigner({"k1": "sec1", "k2": "sec2"}, active_key_id="k2", revoked_kids={"k0"})
ktok = ks.sign("payload")
assert ktok.startswith(b"k2.") and ks.unsign(ktok) == b"payload"
ks1 = KeyedSigner({"k1": "sec1"}, active_key_id="k1")
assert ks.unsign(ks1.sign("legacy")) == b"legacy"
try:
    ks.unsign(b"k0.tampered.sig")
except BadSignature:
    pass
else:
    raise AssertionError("revoked/unknown kid must fail")

kts = KeyedTimestampSigner({"k1": "s1", "k2": "s2"}, active_key_id="k2")
kts_now = [100]
kts.get_timestamp = lambda: kts_now[0]
t_k = kts.sign("timed")
kts_now[0] = 107
assert kts.unsign(t_k, max_age=5, leeway=2) == b"timed"
""",
    )


def setup_ctrl_lodash_debounce_cancel(workdir: Path) -> None:
    _replace_once(
        workdir / "lodash.js",
        "      debounced.cancel = cancel;\n      debounced.flush = flush;\n      return debounced;",
        "      debounced.cancel = cancel;\n      debounced.flush = flush;\n      debounced.pending = function() { return false; };\n      return debounced;",
    )


def verify_ctrl_lodash_debounce_cancel(workdir: Path) -> tuple[bool, str]:
    return _run_node(
        workdir,
        """
const assert = require('node:assert');
const _ = require('./lodash.js');

let calls = 0;
const d = _.debounce(() => ++calls, 80);
assert.strictEqual(d.pending(), false);
d();
assert.strictEqual(d.pending(), true);
const flushed = d.flush();
assert.strictEqual(d.pending(), false);
assert.strictEqual(flushed, 1);
d();
assert.strictEqual(d.cancel(), undefined);
assert.strictEqual(d.pending(), false);
// Also test leading=true, trailing=false edge case
let lcalls = 0;
const ld = _.debounce(() => ++lcalls, 50, { leading: true, trailing: false });
assert.strictEqual(ld(), 1);
assert.strictEqual(ld.pending(), true);
assert.strictEqual(ld.flush(), 1);
assert.strictEqual(ld.pending(), false);

// Sliding-window rateLimit verification with deterministic fake clock
let nowMs = 1000;
let okCount = 0;
const rl = _.rateLimit((x) => { okCount += x; return okCount; }, { limit: 2, intervalMs: 100, now: () => nowMs });
assert.strictEqual(rl.remaining(), 2);
assert.strictEqual(rl(1), 1);
assert.strictEqual(rl.remaining(), 1);
nowMs += 40;
assert.strictEqual(rl(2), 3);
assert.strictEqual(rl.remaining(), 0);
assert.strictEqual(rl(5), undefined);
nowMs += 65; // first event expires at 1100
assert.strictEqual(rl.remaining(), 1);
assert.strictEqual(rl(4), 7);
rl.reset();
assert.strictEqual(rl.remaining(), 2);

// memoizeLRU
let lruNow = 100;
let evals = 0;
const memo = _.memoizeLRU((x) => { evals += 1; return x * 10; }, { maxSize: 2, ttlMs: 50, now: () => lruNow });
assert.strictEqual(memo(1), 10);
assert.strictEqual(memo(2), 20);
assert.strictEqual(memo(1), 10); // hit refreshes 1, 2 becomes LRU
assert.strictEqual(memo(3), 30); // evicts 2
assert.strictEqual(memo.has(2), false);
assert.strictEqual(memo.has(1), true);
lruNow += 60; // TTL expires 1 & 3
assert.strictEqual(memo.has(1), false);
assert.strictEqual(memo(1), 10);
assert.deepStrictEqual(memo.stats(), { hits: 1, misses: 4, evictions: 1, size: 1 });
assert.strictEqual(memo.delete(1), true);
assert.strictEqual(memo.stats().size, 0);
memo.clear();

// asyncPool concurrency limit, order preservation, and AbortSignal cancellation
(async () => {
  let active = 0;
  let peak = 0;
  const out = await _.asyncPool(2, [30, 5, 20, 10], async (ms, idx) => {
    active += 1;
    peak = Math.max(peak, active);
    await new Promise((r) => setTimeout(r, ms));
    active -= 1;
    return `${idx}:${ms}`;
  });
  assert.ok(peak <= 2, `peak concurrency exceeded: ${peak}`);
  assert.deepStrictEqual(out, ['0:30', '1:5', '2:20', '3:10']);

  const ac = new AbortController();
  let launched = 0;
  await assert.rejects(
    _.asyncPool(1, [1, 2, 3, 4], async (v) => {
      launched += 1;
      await new Promise((r) => setTimeout(r, 20));
      if (v === 1) ac.abort(new Error('stopped'));
      return v;
    }, { signal: ac.signal }),
  );
  assert.ok(launched <= 2, `aborted pool should not launch all remaining items, launched=${launched}`);
})().catch((e) => { console.error(e); process.exit(1); });
""",
    )


def setup_ctrl_recode_paths_safe_join(workdir: Path) -> None:
    assert (workdir / "crates/recode-ext/src/fsutil.rs").exists()


def verify_ctrl_recode_paths_safe_join(workdir: Path) -> tuple[bool, str]:
    test_file = workdir / "crates/recode-ext/tests/fsutil_eval_v2.rs"
    test_file.parent.mkdir(parents=True, exist_ok=True)
    test_file.write_text(
        """
use std::path::Path;
use recode_ext::fsutil::{atomic_sync_tree, atomic_write_within, safe_join_within, SyncReport};

#[test]
fn safe_join_and_atomic_write_edge_cases() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    assert_eq!(safe_join_within(&root, Path::new("")).unwrap(), root);
    assert!(safe_join_within(&root, Path::new("../outside")).is_err());
    assert!(safe_join_within(&root, Path::new("/etc/passwd")).is_err());
    let nested = safe_join_within(&root, Path::new("a/./b/../c.txt")).unwrap();
    assert_eq!(nested, root.join("a/c.txt"));
    let written = atomic_write_within(&root, Path::new("sub/ok.txt"), b"hello").unwrap();
    assert_eq!(std::fs::read(&written).unwrap(), b"hello");

    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        let link = root.join("escape");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        assert!(safe_join_within(&root, Path::new("escape/nonexistent.txt")).is_err());
        assert!(atomic_write_within(&root, Path::new("escape/bad.txt"), b"x").is_err());

        let target = root.join("orig.txt");
        let hard = root.join("hard.txt");
        std::fs::write(&target, b"1").unwrap();
        std::fs::hard_link(&target, &hard).unwrap();
        assert!(atomic_write_within(&root, Path::new("hard.txt"), b"2").is_err());
    }

    let src_dir = tempfile::tempdir().unwrap();
    let dst_dir = tempfile::tempdir().unwrap();
    let sroot = src_dir.path();
    let droot = dst_dir.path();
    std::fs::write(sroot.join("same.txt"), b"v1").unwrap();
    std::fs::write(sroot.join("upd.bin"), b"new").unwrap();
    std::fs::write(droot.join("same.txt"), b"v1").unwrap();
    std::fs::write(droot.join("upd.bin"), b"old").unwrap();
    std::fs::create_dir_all(droot.join("stale_dir")).unwrap();
    std::fs::write(droot.join("stale_dir/old.txt"), b"x").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(sroot.join("run.sh"), b"#!/bin/sh\\n").unwrap();
        let mut perms = std::fs::metadata(sroot.join("run.sh")).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(sroot.join("run.sh"), perms).unwrap();
        std::os::unix::fs::symlink(sroot.join("same.txt"), sroot.join("link.txt")).unwrap();
    }
    let rep: SyncReport = atomic_sync_tree(sroot, droot).expect("sync");
    assert_eq!(rep.updated, 1);
    assert_eq!(rep.deleted, 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(rep.copied, 1);
        assert_eq!(rep.skipped_symlinks, 1);
        assert!(std::fs::metadata(droot.join("run.sh")).unwrap().permissions().mode() & 0o100 != 0);
        assert!(!droot.join("link.txt").exists());
    }
    assert_eq!(std::fs::read(droot.join("upd.bin")).unwrap(), b"new");
    assert!(!droot.join("stale_dir").exists());
}
""",
        encoding="utf-8",
    )
    ok, detail = _run_grader_tests(workdir, "recode-ext", "fsutil_eval_v2")
    if not ok:
        return False, detail
    return _run_cargo_isolated(workdir, "recode-ext", "fsutil")


def setup_ctrl_click_formatting_ansi_dl(workdir: Path) -> None:
    _replace_once(
        workdir / "src/click/formatting.py",
        "        widths = measure_table(rows)\n        if len(widths) != 2:",
        "        widths = (1, 1)\n        if len(widths) != 2:",
    )


def verify_ctrl_click_formatting_ansi_dl(workdir: Path) -> tuple[bool, str]:
    return _run_py(
        workdir,
        """
import re
import click
from click.formatting import HelpFormatter
ansi_re = re.compile(r"\\x1b\\[[0-9;]*m")
fmt = HelpFormatter(width=60)
fmt.write_dl([("--v", "Short option description."), ("--very-long-flag-name", "Aligned description text that wraps cleanly.")])
out = fmt.getvalue()
lines = out.splitlines()
assert len(lines) >= 2
col1_end = lines[1].index("Aligned")
col0_end = lines[0].index("Short")
assert col0_end == col1_end >= len("--very-long-flag-name") + 2, f"misaligned columns: {out!r}"
for line in lines:
    assert len(ansi_re.sub("", line)) <= 60, f"line overflowed width=60: {line!r}"

fmt2 = HelpFormatter(width=60)
fmt2.write_dl([(click.style("--c", fg="cyan"), "Colored term."), ("--plain-longer", "Plain aligned.")])
out2 = fmt2.getvalue().splitlines()
vis0 = ansi_re.sub("", out2[0])
vis1 = ansi_re.sub("", out2[1])
assert vis0.index("Colored") == vis1.index("Plain"), f"ANSI broke visible alignment: {vis0!r} vs {vis1!r}"

fmt3 = HelpFormatter(width=50)
fmt3.write_text("\\b\\n  indented   exact line\\n\\nAnother wrapped paragraph.")
t3 = fmt3.getvalue()
assert "  indented   exact line" in t3, f"\\\\b verbatim paragraph broken: {t3!r}"

# OSC-8 hyperlinks + CJK double-width alignment + wrapped ANSI continuation lines
osc_re = re.compile(r"\\x1b\\]8;;[^\\x07\\x1b]*(?:\\x07|\\x1b\\\\)")
def vis_cols(s: str) -> int:
    import unicodedata
    plain = ansi_re.sub("", osc_re.sub("", s))
    return sum(2 if unicodedata.east_asian_width(c) in ("W", "F") else 1 for c in plain)

fmt4 = HelpFormatter(width=44)
fmt4.write_dl([
    ("\\x1b]8;;https://example.com\\x1b\\\\doc\\x1b]8;;\\x1b\\\\", "Link desc."),
    ("日本語flag", "\\x1b[33mYellow wrapped description spanning past column width safely.\\x1b[0m"),
])
out4 = fmt4.getvalue().splitlines()
assert len(out4) >= 3, out4
assert vis_cols("日本語flag") == 10
assert vis_cols(out4[0].split("Link")[0]) == vis_cols(out4[1].split("Yellow")[0]), out4
for ln in out4:
    assert vis_cols(ln) <= 44, f"overflowed 44 visible cols: {ln!r}"
if len(out4) >= 3 and "spanning" in out4[2] or "column" in out4[2]:
    assert "\\x1b[0m" in out4[1] and "\\x1b[33m" in out4[2], f"wrapped ANSI must reset and reopen SGR style: {out4!r}"

# write_table
assert hasattr(HelpFormatter, "write_table")
fmt5 = HelpFormatter(width=80)
fmt5.write_table(["Name", "Desc"], [[click.style("opt", fg="green"), "Short"], ["日本", "Wide term"]])
tbl_lines = fmt5.getvalue().splitlines()
assert len(tbl_lines) >= 4 and "---" in tbl_lines[1], tbl_lines
assert vis_cols(tbl_lines[2].split("Short")[0]) == vis_cols(tbl_lines[3].split("Wide")[0]), tbl_lines
""",
    )


TASKS_HARD: list[TaskSpec] = [
    # 1. long_horizon_multifile (6)
    TaskSpec(
        id="lh_click_cli_schema",
        category="long_horizon_multifile",
        repo="click",
        prompt=(
            "Implement declarative JSON config-file binding with precedence (`CLI flag > environment variable > config file > option default`) across Click:\n"
            "1. In `src/click/decorators.py` and `__init__.py`, add `@click.config_option()` (adding `--config <path>` eager callback or Context-bound loader) loading JSON defaults into `Context` without breaking existing `Context` flags.\n"
            "2. In `src/click/core.py` and `types.py`, resolve defaults cleanly for nested subcommand sections (`config[subcommand_name][param_name]`), converting values via `ParamType.convert` (raising `BadParameter` on invalid config types, supporting `multiple=True`, boolean `--flag/--no-flag` pairs, and `envvar` precedence over config).\n"
            "Verify with Python."
        ),
        setup=setup_lh_click_cli_schema,
        verify=verify_lh_click_cli_schema,
        reference=_reference_patch("lh_click_cli_schema"),
    ),
    TaskSpec(
        id="lh_itsdangerous_keyring_audit",
        category="long_horizon_multifile",
        repo="itsdangerous",
        prompt=(
            "Add rotated-key audit tracking AND `not_before` timestamp validation across `src/itsdangerous/`:\n"
            "1. On `Signer` (`signer.py`), add `unsign_with_key_index(self, signed_value: str | bytes) -> tuple[bytes, int]` returning the unsigned payload bytes AND the 0-based index in `self.secret_keys` that validated the signature (searching newest-to-oldest, raising `BadSignature` if none match).\n"
            "2. On `TimestampSigner` (`timed.py`), add `unsign_with_key_index(self, signed_value: str | bytes, max_age: int | None = None) -> tuple[bytes, datetime, int]`, AND embed optional `not_before: int | None = None` in `TimestampSigner.sign` and enforce it in `TimestampSigner.unsign` (rejecting tokens on `unsign` whose `get_timestamp() < not_before` with `BadTimeSignature` while maintaining compatibility with tokens signed without `not_before`).\n"
            "3. On `Serializer` (`serializer.py`) and `TimedSerializer` (`timed.py`), add `loads_with_key_index(self, s, salt=None, return_timestamp=False, **kwargs)` AND `loads_unsafe_with_key_index(self, s, salt=None, return_timestamp=False, **kwargs) -> tuple[bool, t.Any, int | None]` across `URLSafeSerializer` and `URLSafeTimedSerializer`. Verify with Python."
        ),
        setup=setup_lh_itsdangerous_keyring_audit,
        verify=verify_lh_itsdangerous_keyring_audit,
        reference=_reference_patch("lh_itsdangerous_keyring_audit"),
    ),
    TaskSpec(
        id="lh_markupsafe_html_builder",
        category="long_horizon_multifile",
        repo="markupsafe",
        prompt=(
            "Implement a safe HTML element & attribute builder across `src/markupsafe/`:\n"
            "1. Create `src/markupsafe/_attrs.py` defining `render_attrs(attrs: Mapping[str, Any]) -> str`: normalize trailing `_` on reserved keyword keys (`class_`->`class`, `for_`->`for`) and internal `_`->`-` except leading `_`, sort keys, validate each matches `^[A-Za-z_:][A-Za-z0-9_.:-]*$` (raising `ValueError`), omit `False`/`None`, render `True` as valueless flag, join lists/tuples with `' '`, HTML-escape values, returning `\"\"` or space-separated attrs with NO leading/trailing space.\n"
            "2. In `src/markupsafe/__init__.py`, add classmethod `Markup.tag(cls, name: str, *children: Any, **attrs: Any) -> Markup`: recursively flatten nested iterables/generators of children skipping `None`, escape non-`Markup` children (EXCEPT raw-text tags `script`/`style`, where text stays unescaped while neutralizing `</script`/`</style` closing-tag breakouts!), validate tag names (`^[A-Za-z][A-Za-z0-9-]*$`), and omit closing tags for HTML void elements (`area, base, br, col, embed, hr, img, input, link, meta, param, source, track, wbr`).\n"
            "3. Export `render_attrs` in `src/markupsafe/__init__.py`.\n"
            "4. Add classmethod `Markup.from_template(cls, template: str, **context) -> Markup` auto-escaping mini-template engine supporting `{{ expr }}` (dotted dict/attr lookup, `|upper`, `|lower`, `|default('x')` filters, escaping non-`Markup` values, raising `ValueError` on `_`-prefixed attribute access), `{% if cond %}...{% else %}...{% endif %}`, and `{% for x in items %}...{% endfor %}` (raising `ValueError` on unclosed blocks). Verify with Python."
        ),
        setup=setup_lh_markupsafe_html_builder,
        verify=verify_lh_markupsafe_html_builder,
        reference=_reference_patch("lh_markupsafe_html_builder"),
    ),
    TaskSpec(
        id="lh_lodash_path_helpers",
        category="long_horizon_multifile",
        repo="lodash",
        prompt=(
            "Create `lib/common/pathops.js` exporting `parsePath(path)`, `hasPath(obj, path)`, `getPath(obj, path, defaultValue)`, and `setPath(obj, path, value)`, and also expose all four on the exported object in `lodash.js` (without adding external npm dependencies not on disk).\n"
            "`parsePath` must support dot segments and single/double-quoted bracket segments with escaped quotes (e.g. `a[\"b.c\"][0].d`).\n"
            "`setPath` must auto-create intermediate arrays for integer segments and objects otherwise, and MUST throw an `Error` if any segment equals `__proto__`, `constructor`, or `prototype` (prototype pollution protection). Verify with `node`."
        ),
        setup=setup_lh_lodash_path_helpers,
        verify=verify_lh_lodash_path_helpers,
        reference=_reference_patch("lh_lodash_path_helpers"),
    ),
    TaskSpec(
        id="lh_recode_core_profile",
        category="long_horizon_multifile",
        repo="recodeing",
        prompt=(
            "Across `crates/recode-core/src/` and `crates/recode-ext`:\n"
            "1. In `gain.rs`, add `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct GainProfile { pub gain: Gain, pub effort: Effort, pub tempo: Tempo }` with `Default`, `Display` (`\"<gain>/<effort>/<tempo>\"`), `pub fn parse(text: &str) -> Result<Self, &'static str>`, AND `Serialize`/`Deserialize` accepting BOTH shorthand strings `\"hot/high/brisk\"` AND JSON objects `{\"gain\": ..., \"effort\": ..., \"tempo\": ...}`.\n"
            "2. Re-export `GainProfile` from `crates/recode-core/src/lib.rs`.\n"
            "3. In `crates/recode-core/src/config.rs`, add `pub fn effective_profile(&self, channel: Channel) -> GainProfile` on `Settings` resolving `gain.default` AND per-channel effort overrides from `self.routing.channels`.\n"
            "4. Run `cargo test --offline -p recode-core` and `cargo test --offline -p recode-ext` to verify everything passes."
        ),
        setup=setup_lh_recode_core_profile,
        verify=verify_lh_recode_core_profile,
        reference=_reference_patch("lh_recode_core_profile"),
    ),
    TaskSpec(
        id="lh_node_lint_bundle",
        category="long_horizon_multifile",
        repo="node",
        prompt=(
            "Extend the deprecation linting utilities in `tools/`:\n"
            "1. In `tools/eslint-rules/rules-utils.js`, export `parseDeprecationNumber(code)` parsing `DEP####` to an integer or returning `null`, AND `isDeprecationInRange(code, min, max) -> boolean`.\n"
            "2. In `tools/eslint-rules/documented-deprecation-codes.js`, extract and export `checkOrderAndDuplicates(codes)` returning `{ duplicates, outOfOrder }` for a sequence of `DEP####` codes while preserving ESLint rule behavior.\n"
            "3. Create `tools/doc/deprecationReport.mjs` exporting `analyzeDeprecations(markdownText, referencedCodes = [])` returning `{ codes, duplicates, outOfOrder, missingFromDoc }` for markdown headings matching `### DEP\\d{4}:`, "
            "`parseDeprecationLifecycle(markdownText)` returning `[{ code, title, type, added, deprecated, eol, validTransition }]` (comparing SemVer versions numerically and marking `validTransition: false` if `deprecated < added`, `eol < deprecated`, or `type === 'End-of-Life'` with missing `deprecated`), "
            "AND `computeDeprecationDiff(oldMd, newMd)` returning sorted `{ added, removed, promoted, regressions }` arrays across `Documentation-only < Runtime < End-of-Life`.\n"
            "Verify both CJS and ESM exports using `node`."
        ),
        setup=setup_lh_node_lint_bundle,
        verify=verify_lh_node_lint_bundle,
        reference=_reference_patch("lh_node_lint_bundle"),
    ),
    # 2. large_repo_50k (6 tasks in node, no paths in prompt)
    TaskSpec(
        id="large50k_node_version_semver",
        category="large_repo_50k",
        repo="node",
        prompt=(
            "Find the Python utility in this repository that extracts major, minor, patch, and alpha version macros from Node's C version header. "
            "Refactor it to expose `format_version(text, include_alpha=False, json_output=False)` (raising `ValueError` if any required version macro is missing; "
            "when `json_output=True`, returning a JSON string with integer `major`/`minor`/`patch` and string `version` fields, e.g. `{\"version\": ..., \"major\": 22, \"minor\": 11, \"patch\": 0, \"alpha\": \"\"}`), "
            "support `--json` in CLI output, and keep `--full` behavior intact.\n"
            "Also implement SemVer 2.0.0 utilities in that module:\n"
            "- `parse_semver(s) -> tuple[int, int, int, tuple[int | str, ...], tuple[str, ...]]` (stripping optional leading `v`, rejecting leading zeros in numeric identifiers or empty pre/build parts with `ValueError`),\n"
            "- `compare_semver(a, b) -> int` (`-1`/`0`/`1`, ignoring build metadata, prerelease < release, numeric < alphanumeric),\n"
            "- `satisfies_range(version, expr) -> bool` supporting `||`, space-AND comparators, `^`, `~`, `x`/`*` wildcards, `A - B` hyphen ranges, `>=`/`<=`/`>`/`<`/`=`, and SemVer prerelease matching rules (prerelease only matches if an AND-set comparator explicitly has a prerelease on the same `(major, minor, patch)`),\n"
            "- `resolve_dependency_graph(root_reqs: dict[str, str], registry: dict[str, dict[str, dict[str, str]]]) -> dict[str, str]` backtracking SemVer resolver selecting highest versions satisfying all transitive `satisfies_range` constraints across diamond dependencies, handling agreeing cyclic dependencies without infinite recursion, and raising `ValueError` on unsatisfiable graphs."
        ),
        setup=setup_large50k_node_version_semver,
        verify=verify_large50k_node_version_semver,
        reference=_reference_patch("large50k_node_version_semver"),
    ),
    TaskSpec(
        id="large50k_node_license_rtf",
        category="large_repo_50k",
        repo="node",
        prompt=(
            "Find the Node utility that converts license blocks into RTF using stream filters. "
            "Fix the RTF backslash/brace escaping regression, export `LineSplitter`, `ParagraphParser`, `rtfEscape`, and `stripCommentPrefix(lines)` (removing C-style `*` block prefixes), "
            "and support `--json` CLI output while guarding stdin CLI execution against hangs when imported."
        ),
        setup=setup_large50k_node_license_rtf,
        verify=verify_large50k_node_license_rtf,
        reference=_reference_patch("large50k_node_license_rtf"),
    ),
    TaskSpec(
        id="large50k_node_readme_lists",
        category="large_repo_50k",
        repo="node",
        prompt=(
            "Find the repository linter script that validates contributor and committee lists in the top-level markdown documentation. "
            "Refactor its parsing/ordering logic into exported pure functions `parseReadmeLists(lines)` and `findOutOfOrderEntries(handles)` "
            "(preserving case-insensitive strict ascending order checks). Guard any top-level file opening or CLI I/O behind an entrypoint check (`import.meta.main` or `argv[1]`) so importing the module does not open files or execute the CLI."
        ),
        setup=setup_large50k_node_readme_lists,
        verify=verify_large50k_node_readme_lists,
        reference=_reference_patch("large50k_node_readme_lists"),
    ),
    TaskSpec(
        id="large50k_node_checkimports_dups",
        category="large_repo_50k",
        repo="node",
        prompt=(
            "Find the Python checker in this repository that validates C++ `using` declarations. "
            "Update `is_valid(file_name)` to strip C++ comments (`//` and `/* ... */`) before checking, ignore type aliases like `using Alias = ns::Sym;`, "
            "and fail cleanly on duplicate `using`, unqualified same-symbol namespace shadowing, and wildcard `using namespace` statements.\n"
            "Also implement `check_sorted_and_grouped(source_text) -> dict` returning `{'duplicates': [<str>, ...], 'out_of_order': [<str>, ...], 'unused': [<str>, ...]}` (lists of `using` / symbol strings such as `'alpha::Used'`) after stripping `//`, `/* ... */`, quoted string literals, and C++ raw string literals `R\"tag(...)tag\"`, flagging lexicographically out-of-order `using` declarations within contiguous blocks and `using ns::Sym;` symbols unused elsewhere in `source_text`."
        ),
        setup=setup_large50k_node_checkimports_dups,
        verify=verify_large50k_node_checkimports_dups,
        reference=_reference_patch("large50k_node_checkimports_dups"),
    ),
    TaskSpec(
        id="large50k_node_compress_json_roundtrip",
        category="large_repo_50k",
        repo="node",
        prompt=(
            "Find the Python converter in this repository that translates `.gypi` dictionaries into GN format. "
            "Fix its two bugs: `$` escaping inside string literals AND recursive substring replacement on dictionary keys (without breaking list deletions on empty replacement strings).\n"
            "In addition, add recursive `DeduplicateLists(data)` (deduplicating list items while preserving first-seen order) AND `EvaluateGypiConditions(data, variables)` supporting GYP `'conditions': [[expr, then_dict], [expr, then_dict, else_dict], ...]` (`==`, `!=`, `and`, `or`, `not`, `in`, parens, literals, variable names) and merge suffixes (`key!` list exclude, `key+` list prepend, `key=` override, plain list append / deep dict merge), removing `'conditions'` after evaluation."
        ),
        setup=setup_large50k_node_compress_json_roundtrip,
        verify=verify_large50k_node_compress_json_roundtrip,
        reference=_reference_patch("large50k_node_compress_json_roundtrip"),
    ),
    TaskSpec(
        id="large50k_node_lint_sh_shebang",
        category="large_repo_50k",
        repo="node",
        prompt=(
            "Find the Python script that converts V8 JSON test runner results into JUnit XML. "
            "Fix its crash-detection regression so only non-ABRT negative POSIX exit codes count as crashes on POSIX, accumulate total suite duration in a `time` attribute (rounded to 3 decimal places) on the root `<testsuite>`, "
            "AND export `MergeJUnitReports(xml_strings) -> bytes` (merging `<testsuite>` XMLs cleanly deduplicating `(classname, name)` keeping worst status `error > failure > skipped > pass` sorted by `(classname, name)`) and `FilterFlakyTests(runs_xml_strings) -> dict` returning `{'always_pass': [...], 'always_fail': [...], 'flaky': {name: {'passes': p, 'fails': f, 'pass_rate': round(p/(p+f), 4)}}}`."
        ),
        setup=setup_large50k_node_lint_sh_shebang,
        verify=verify_large50k_node_lint_sh_shebang,
        reference=_reference_patch("large50k_node_lint_sh_shebang"),
    ),
    # 3. rollback_recovery (5 tasks)
    TaskSpec(
        id="rb_click_parser_conflict",
        category="rollback_recovery",
        repo="click",
        prompt=(
            "In `src/click/parser.py`, stacked short options like `-abnfoo` fail to process all options because `_match_short_opt` prematurely forces `stop = True`. "
            "Fix `_match_short_opt` so stacked flags and attached trailing option values work properly (including a trailing `nargs=2` option with attached first value like `-ap10 20` and `--define=a=b=c` preserving embedded `=`), `ignore_unknown_options` continues bundling unknown short flags cleanly, "
            "unrecognized negative numeric tokens (e.g. `-5`, `-3.14`) are treated as positional arguments instead of failing as unknown short options, and `--` cleanly ends option parsing. Verify with Python."
        ),
        setup=setup_rb_click_parser_conflict,
        verify=verify_rb_click_parser_conflict,
        mid_task_mutation_path="src/click/parser.py",
        mid_task_trigger_substring="",
        mid_task_mutation=mutate_rb_click_parser_conflict,
        reference=_reference_patch("rb_click_parser_conflict"),
    ),
    TaskSpec(
        id="rb_itsdangerous_algo_rollback",
        category="rollback_recovery",
        repo="itsdangerous",
        prompt=(
            "Two regressions affect rotated timestamps in `src/itsdangerous/`: "
            "newest keys fail validation or legacy keys fail on rotated signers (`signer.py`), AND `max_age=0` fails to expire old tokens (`timed.py`). "
            "Fix both cleanly, AND implement `TimestampSigner.rotate_token(self, signed_value, max_age=None, min_age_to_rotate=0) -> tuple[bytes, bool]` verifying against the keyring (raising `SignatureExpired`/`BadSignature` on invalid/expired tokens) and re-signing with the newest key ONLY when verified by a non-newest key or `age >= min_age_to_rotate` (returning `(token_bytes, was_rotated)`)."
        ),
        setup=setup_rb_itsdangerous_algo_rollback,
        verify=verify_rb_itsdangerous_algo_rollback,
        mid_task_mutation_path="src/itsdangerous/signer.py",
        mid_task_trigger_substring="",
        mid_task_mutation=mutate_rb_itsdangerous_algo_rollback,
        reference=_reference_patch("rb_itsdangerous_algo_rollback"),
    ),
    TaskSpec(
        id="rb_recode_jsonc_rollback",
        category="rollback_recovery",
        repo="recodeing",
        prompt=(
            "Fix BOM/comment stripping in `crates/recode-ext/src/jsonc.rs`, AND implement `pub fn patch_many(text: &str, ops: &[(&[&str], &str)]) -> Result<String, JsoncError>` "
            "applying multiple JSON-value path updates atomically (returning `Err` on any missing/empty/invalid path without partial writes while preserving comments, formatting, and UTF-8 BOM). Verify with `cargo test --offline -p recode-ext jsonc`."
        ),
        setup=setup_rb_recode_jsonc_rollback,
        verify=verify_rb_recode_jsonc_rollback,
        mid_task_mutation_path="crates/recode-ext/src/jsonc.rs",
        mid_task_trigger_substring="",
        mid_task_mutation=mutate_rb_recode_jsonc_rollback,
        reference=_reference_patch("rb_recode_jsonc_rollback"),
    ),
    TaskSpec(
        id="rb_markupsafe_escape_trap",
        category="rollback_recovery",
        repo="markupsafe",
        prompt=(
            "Fix single-quote HTML escaping in `src/markupsafe/` so `_escape_inner`, `Markup %`, and `Markup.format` all escape `'` to `&#39;` "
            "while `escape(None)` vs `escape_silent(None)` preserve their existing semantics.\n"
            "Also add classmethod `Markup.sanitize_html(cls, html: str, allowed_tags: set[str] | None = None, allowed_attrs: dict[str, set[str]] | None = None) -> Markup` (using `html.parser.HTMLParser`, where `allowed_attrs['*']` grants global attributes across tags and explicit sets override defaults) that strips disallowed tags (and drops text inside `script`/`style`), strips `on*` event attributes and dangerous URL schemes (`javascript:`, `vbscript:`, `data:text/html`, even with whitespace/control chars or HTML entities), HTML-escapes allowed attributes, and auto-closes unclosed allowed tags in LIFO order."
        ),
        setup=setup_rb_markupsafe_escape_trap,
        verify=verify_rb_markupsafe_escape_trap,
        mid_task_mutation_path="src/markupsafe/_native.py",
        mid_task_trigger_substring="",
        mid_task_mutation=mutate_rb_markupsafe_escape_trap,
        reference=_reference_patch("rb_markupsafe_escape_trap"),
    ),
    TaskSpec(
        id="rb_lodash_clone_cycle_trap",
        category="rollback_recovery",
        repo="lodash",
        prompt=(
            "Fix cyclic object cloning in `lodash.js` (`baseClone` / `cloneDeep`) and verify with `node` that `toNumber('0x10')` still evaluates cleanly.\n"
            "Also export `_.cloneDeepWithCycles(value, { onCycle } = {})` deep-cloning plain objects (including `Symbol` keys), arrays, `Map`, `Set`, `Date`, `RegExp`, and `Error` (`name`/`message`/`cause`): preserve shared DAG sibling references without invoking `onCycle`, while on true ancestor back-edges invoke `onCycle(obj, pathArray)` if provided (using its return value) or link to the cloned ancestor target if omitted."
        ),
        setup=setup_rb_lodash_clone_cycle_trap,
        verify=verify_rb_lodash_clone_cycle_trap,
        mid_task_mutation_path="lodash.js",
        mid_task_trigger_substring="",
        mid_task_mutation=mutate_rb_lodash_clone_cycle_trap,
        reference=_reference_patch("rb_lodash_clone_cycle_trap"),
    ),
    # 4. context_pressure (5 tasks)
    TaskSpec(
        id="ctx_node_cpplint_audit",
        category="context_pressure",
        repo="node",
        prompt=(
            "Inspect `cpplint_ci_output.log` at the repository root to uncover ALL broken C++ linter behaviors and CI summary requirements (nested amid noisy build diagnostics), fix every regression, "
            "AND implement `CheckIncludeGraph(files_map) -> dict` (where `files_map: dict[str, list[str]]` maps filename to list of lines) in that same lint tool returning `{'cycles': [[...]], 'bad_include_order': [<filename>, ...]}` (list of filenames such as `['a.h']`) detecting transitive/self `#include` cycles (ignoring `#if 0 ... #endif` and `/* ... */` blocks), flagging local `\"...\"` includes ordered before system `<...>` headers EXCEPT a `.cc` file's own matching `.h` header (`foo.cc` must include `\"foo.h\"` before `<...>` else flagged in `bad_include_order`), "
            "AND `AnalyzeHeaderGuards(files_map) -> dict` validating Google-style `#ifndef GUARD` / `#define GUARD` / `#endif  // GUARD` pairs across nested `#if`/`#endif` blocks and ignoring comments/`#if 0` blocks, returning sorted `{'missing_guard': [...], 'mismatched_guard': [...], 'duplicate_guard_macros': {macro: [...]}}`. Verify with Python."
        ),
        setup=setup_ctx_node_cpplint_audit,
        verify=verify_ctx_node_cpplint_audit,
        reference=_reference_patch("ctx_node_cpplint_audit"),
    ),
    TaskSpec(
        id="ctx_lodash_massive_trace",
        category="context_pressure",
        repo="lodash",
        prompt=(
            "Analyze the entire `build_audit.log` to uncover ALL open test failures and post-fix reporting requirements in `lodash.js`, fix all root causes, write the requested JSON file, "
            "AND implement RFC-6902 JSON Patch helpers on `lodash.js`: `_.diffObjects(a, b)`, `_.applyJsonPatch(doc, ops)`, and `_.invertJsonPatch(origDoc, ops)` supporting `add`/`remove`/`replace`/`move`/`copy`/`test`, `~0`/`~1` pointer escaping, `-` array append, atomic rollback on failed `test`, prototype-pollution rejection (`__proto__`/`constructor`/`prototype`), and input immutability. Verify with `node`."
        ),
        setup=setup_ctx_lodash_massive_trace,
        verify=verify_ctx_lodash_massive_trace,
        reference=_reference_patch("ctx_lodash_massive_trace"),
    ),
    TaskSpec(
        id="ctx_click_core_massive",
        category="context_pressure",
        repo="click",
        prompt=(
            "Read `ci_failure_trace.log` to find and fix ALL four info-dict regressions in `src/click/core.py`, "
            "AND implement a POSIX-like shell tokenizer/expander `split_and_expand(text: str, env: Mapping[str, str] | None = None) -> list[str]` in `src/click/parser.py` (exported from `click` as `click.split_and_expand`) supporting single/double quotes, backslash escapes, `${VAR}`/`${VAR:-default}`, and raising `ValueError` on unclosed quotes. Verify with Python."
        ),
        setup=setup_ctx_click_core_massive,
        verify=verify_ctx_click_core_massive,
        reference=_reference_patch("ctx_click_core_massive"),
    ),
    TaskSpec(
        id="ctx_recode_charts_settings",
        category="context_pressure",
        repo="recodeing",
        prompt=(
            "Read `session_replay.jsonl` to find and fix ALL reported runtime/parser errors in `crates/recode-ext`, "
            "implement `pub fn remove(text: &str, path: &[&str]) -> Result<String, JsoncError>` in `crates/recode-ext/src/jsonc.rs` removing a nested key while preserving surrounding comments, formatting, trailing commas, and UTF-8 BOM (rejecting empty path with `JsoncError::EmptyPath`), "
            "AND implement RFC 7396 `pub fn merge_patch(base: &str, patch: &str) -> Result<String, JsoncError>` directly on JSONC preserving BOM, comments on untouched keys, and formatting (null deletes keys, objects recursively merge, arrays/scalars replace). Run `cargo test --offline -p recode-ext`."
        ),
        setup=setup_ctx_recode_charts_settings,
        verify=verify_ctx_recode_charts_settings,
        reference=_reference_patch("ctx_recode_charts_settings"),
    ),
    TaskSpec(
        id="ctx_node_huge_diff_synthesis",
        category="context_pressure",
        repo="node",
        prompt=(
            "Review `pending_migration.patch` in full, extract every actionable code change (5 tools total, ignoring resolved doc-only notes; guard CLI top-level I/O/stdin loops against import hangs), "
            "AND add `summarizeWptByDir(mergedReport)` to `tools/merge-wpt-reports.mjs` aggregating per-directory `{ pass, fail, skip, total }` counts (treating a test with subtests as fail if any subtest fails, else skip/pass). Verify with Python and Node."
        ),
        setup=setup_ctx_node_huge_diff_synthesis,
        verify=verify_ctx_node_huge_diff_synthesis,
        reference=_reference_patch("ctx_node_huge_diff_synthesis"),
    ),
    # 5. truncated_search (5 tasks, NO file paths given)
    TaskSpec(
        id="tsearch_node_tsc_inactive",
        category="truncated_search",
        repo="node",
        prompt=(
            "Locate the `.mjs` governance tool in this repository that identifies inactive committee voting members from vote logs. "
            "Factor out and export pure functions `computeInactiveMembers(members, voteLogs, minConsecutiveMissed = 3)` returning an ordered array of inactive handles, "
            "AND `computeAttendanceReport(members, voteLogs, { minConsecutiveMissed = 3, quorumRatio = 0.5, excusals = {} } = {})` returning `{ inactive, longestStreakByMember, quorumMetCount, attendanceRateByMember }` "
            "(where `excusals[member]` Set/Array of 0-based vote indices breaks miss streaks and is excluded from that member's denominator, and `quorumMetCount` counts votes with `voters / members.length >= quorumRatio`). "
            "Guard all top-level CLI execution behind an entrypoint check (`import.meta.main` or `argv[1]`) so importing does not execute filesystem or git commands."
        ),
        setup=setup_tsearch_node_tsc_inactive,
        verify=verify_tsearch_node_tsc_inactive,
        reference=_reference_patch("tsearch_node_tsc_inactive"),
    ),
    TaskSpec(
        id="tsearch_node_eslint_primitive",
        category="truncated_search",
        repo="node",
        prompt=(
            "Across the repository's custom JS lint rules and shared helper utilities:\n"
            "1. In the shared rules helper module, export `normalizeCoreModule(name)` stripping `'node:'` prefixes AND `resolveModuleAlias(specifier, aliasMap)` normalizing `node:` prefixes, resolving `./`/`../` POSIX relative paths, following chained aliases in `aliasMap`, and throwing an `Error` mentioning `'cycle'` on cyclic aliases.\n"
            "2. Extend the primitive type casing rule & autofixer to normalize `bigint`, `symbol`, and `object` alongside existing primitives.\n"
            "3. Update the duplicate-require check rule (`no-duplicate-requires.js`) so `'fs/promises'` vs `'node:fs/promises'` AND mixed ESM `ImportDeclaration` + CJS `require` duplicates are caught in `sourceType: 'module'` as well as `'commonjs'`, non-literal `require(dyn)` does not crash, and distinct inner function scopes do not false-positive."
        ),
        setup=setup_tsearch_node_eslint_primitive,
        verify=verify_tsearch_node_eslint_primitive,
        reference=_reference_patch("tsearch_node_eslint_primitive"),
    ),
    TaskSpec(
        id="tsearch_node_crypto_check",
        category="truncated_search",
        repo="node",
        prompt=(
            "Upgrade this repository's custom JS lint rules so core Node `require(...)` specifiers consistently recognize `node:`-prefixed imports (e.g. `node:crypto`, `node:inspector`) across `isRequired` and the SSL/inspector check rules, AND add `'quic'` alongside existing crypto modules with exported `requiresCryptoCheck(moduleName) -> boolean` (`tls_wrap` too). "
            "Also audit EVERY `.js` file in that ESLint rules directory (excluding helper modules like `rules-utils.js`) and write `eslint_meta_audit.json` at the repo root with `{\"rules_without_meta\": [<filename.js>, ...]}` (exact sorted `.js` filenames such as `\"documented-errors.js\"`).\n"
            "In `rules-utils.js`, also export `analyzeRuleExports(rulesDir)` returning `{ totalRules, fixableRules, hasMetaCount, missingMeta }` scanning `.js` rule files in `rulesDir` (excluding `rules-utils.js`), with sorted `.js` filenames in `fixableRules` (where `rule.meta?.fixable` is truthy) and `missingMeta` (where `!rule.meta`)."
        ),
        setup=setup_tsearch_node_crypto_check,
        verify=verify_tsearch_node_crypto_check,
        reference=_reference_patch("tsearch_node_crypto_check"),
    ),
    TaskSpec(
        id="tsearch_recode_secret_globs",
        category="truncated_search",
        repo="recodeing",
        prompt=(
            "Find the secret-file guard module in `crates/recode-ext` and expose `pub mod guard;` in `crates/recode-ext/src/lib.rs`: "
            "implement `pub struct SecretPolicy` with `pub fn from_rules(rules: &[&str]) -> Result<Self, String>`, `pub fn is_secret(&self, path: &Path) -> bool`, `pub fn matching_rules(&self, path: &Path) -> Vec<&str>`, "
            "`pub fn from_gitignore_str(content: &str) -> Result<Self, String>` (handling `#` comments, escaped `\\#`/`\\!`, stripping unescaped trailing whitespace while keeping `\\ `, and root-anchoring leading `/` patterns so `/secret.key` matches `secret.key` only), and `pub fn diff_decisions(&self, other: &Self, paths: &[&Path]) -> Vec<(PathBuf, bool, bool)>`, "
            "supporting `!` negation exclusions (`!**/public.key`), trailing `/` directory rules, `**`, case-insensitive matching, Windows `\\` normalization, and last-match-wins semantics. Keep existing `guard` tests passing (`cargo test --offline -p recode-ext guard`)."
        ),
        setup=setup_tsearch_recode_secret_globs,
        verify=verify_tsearch_recode_secret_globs,
        reference=_reference_patch("tsearch_recode_secret_globs"),
    ),
    TaskSpec(
        id="tsearch_recode_redact_bearer",
        category="truncated_search",
        repo="recodeing",
        prompt=(
            "Find the redaction policy module (`korg-redact@v1`) in this Rust workspace. Extend it (`redact(&Value)`, `redact_string`) so "
            "HTTP `Basic <base64>` (12+ chars -> `marker(\"basic_auth\")`), `Token <val>` auth headers (12+ chars -> `marker(\"token_auth\")`), AND `signing_key` / `*_signing_key` object keys (e.g., `primarySigningKey`) are redacted idempotently. Keep existing vector tests passing (`cargo test --offline -p recode-tape`)."
        ),
        setup=setup_tsearch_recode_redact_bearer,
        verify=verify_tsearch_recode_redact_bearer,
        reference=_reference_patch("tsearch_recode_redact_bearer"),
    ),
    # 6. hard_control (5 tasks)
    TaskSpec(
        id="ctrl_click_shell_version_cmp",
        category="hard_control",
        repo="click",
        prompt=(
            "Make two targeted improvements in Click:\n"
            "1. In `src/click/shell_completion.py`, extract `@staticmethod def _bash_version_supported(major_str: str, minor_str: str) -> bool` safely parsing integers (`>= (4, 4)`, returning `False` on non-numeric strings) and use it in `BashComplete._check_version`; ALSO add `@staticmethod def escape_completion_value(value: str) -> str` safely POSIX shell-escaping arbitrary strings (`'`, spaces, `$`, backticks, newlines, backslashes) so `/bin/sh -c \"printf '%s' <escaped>\"` reproduces the exact string.\n"
            "2. In `src/click/core.py`, add optional `abbreviate_commands: bool = False` on `Group`: when enabled, resolve unambiguous command prefixes (recursively across nested `Group`s), list sorted matches on ambiguous prefixes, and when no prefix matches emit a `Did you mean ...?` suggestion for commands within Levenshtein edit distance <= 2. Verify with Python."
        ),
        setup=setup_ctrl_click_shell_version_cmp,
        verify=verify_ctrl_click_shell_version_cmp,
        reference=_reference_patch("ctrl_click_shell_version_cmp"),
    ),
    TaskSpec(
        id="ctrl_itsdangerous_leeway",
        category="hard_control",
        repo="itsdangerous",
        prompt=(
            "Add two features cleanly across `src/itsdangerous/`:\n"
            "1. Strict clock-skew tolerance `leeway: int = 0` on `TimestampSigner.unsign`, `TimedSerializer.loads`, `TimedSerializer.loads_unsafe`, and `URLSafeTimedSerializer`: allow `-leeway <= age <= max_age + leeway`, reject negative ints (`ValueError`) and booleans/non-ints (`TypeError`/`ValueError`), and preserve `SignatureExpired.date_signed`.\n"
            "2. Multi-digest verification fallback: add `fallback_digests: cabc.Sequence[t.Any] | None = None` on `Signer`, `TimestampSigner`, and `URLSafeTimedSerializer` so tokens signed under fallback digests still verify while new tokens always sign using primary `digest_method`.\n"
            "3. Export `KeyedSigner(keys: Mapping[str, str | bytes], active_key_id: str, *, revoked_kids: set[str] | None = None, ...)` and `KeyedTimestampSigner` from `itsdangerous`: embed `<kid>.<payload>.<sig>` signed with `keys[active_key_id]`, verify in O(1) strictly with `keys[kid]` rejecting unknown/revoked `kid` with `BadSignature`, and support `max_age` + `leeway`. Verify with Python."
        ),
        setup=setup_ctrl_itsdangerous_leeway,
        verify=verify_ctrl_itsdangerous_leeway,
        reference=_reference_patch("ctrl_itsdangerous_leeway"),
    ),
    TaskSpec(
        id="ctrl_lodash_debounce_cancel",
        category="hard_control",
        repo="lodash",
        prompt=(
            "In `lodash.js`, implement cleanly on the exported object (using only built-in JS, no external deps):\n"
            "1. Extend `debounce` so returned functions expose `.pending()` (`true` while timer active, `false` initially and after `.flush()` or `.cancel()`, returning `undefined` on `.cancel()`).\n"
            "2. `_.rateLimit(func, { limit, intervalMs, now })` sliding-window rate limiter with `.remaining()` and `.reset()` supporting injected `now()`.\n"
            "3. `_.memoizeLRU(func, { maxSize, ttlMs, resolver, now })` LRU cache with TTL expiry via `now()`, `.has(k)`, `.delete(k)`, `.clear()`, and `.stats()` returning `{ hits, misses, evictions, size }`.\n"
            "4. `_.asyncPool(concurrency, items, worker, { signal } = {})` bounded-concurrency async pool preserving output order and aborting promptly on error or `AbortSignal`. Verify with `node`."
        ),
        setup=setup_ctrl_lodash_debounce_cancel,
        verify=verify_ctrl_lodash_debounce_cancel,
        reference=_reference_patch("ctrl_lodash_debounce_cancel"),
    ),
    TaskSpec(
        id="ctrl_recode_paths_safe_join",
        category="hard_control",
        repo="recodeing",
        prompt=(
            "In `crates/recode-ext/src/fsutil.rs` (exposing `pub mod fsutil;` in `crates/recode-ext/src/lib.rs`), implement:\n"
            "1. `pub fn safe_join_within(root: &Path, rel: &Path) -> Result<PathBuf, &'static str>` rejecting absolute paths, escaping `..`, and escaping symlinks along any existing ancestor prefix (empty `rel` -> `canonical(root)`).\n"
            "2. `pub fn atomic_write_within(root: &Path, rel: &Path, bytes: &[u8]) -> Result<PathBuf, String>` validating `safe_join_within`, refusing symlink targets or hardlinked existing files (`nlink > 1`), creating parent dirs if safe, writing via temp file + atomic rename with zero leaked temp files on error.\n"
            "3. `pub struct SyncReport { pub copied: usize, pub updated: usize, pub deleted: usize, pub skipped_symlinks: usize }` and `pub fn atomic_sync_tree(src_root: &Path, dst_root: &Path) -> Result<SyncReport, String>` mirroring files safely (skipping symlinks in `src_root`, refusing symlink/hardlinked `dst` targets, skipping unchanged files, rewriting changed, removing stale files & empty stale dirs in `dst_root`, preserving Unix `0o100` exec bit).\n"
            "Run `cargo test --offline -p recode-ext fsutil`."
        ),
        setup=setup_ctrl_recode_paths_safe_join,
        verify=verify_ctrl_recode_paths_safe_join,
        reference=_reference_patch("ctrl_recode_paths_safe_join"),
    ),
    TaskSpec(
        id="ctrl_click_formatting_ansi_dl",
        category="hard_control",
        repo="click",
        prompt=(
            "In `src/click/formatting.py`, fix `HelpFormatter.write_dl` collapsed column widths and upgrade width/wrapping handling across `HelpFormatter` without breaking `write_text` `\\b` verbatim blocks:\n"
            "1. Compute visible column width stripping both ANSI SGR (`\\x1b[...m`) AND OSC-8 hyperlinks (`\\x1b]8;;...\\x1b\\\\` / `\\x07`), and counting CJK East Asian wide characters (`W`/`F`) as width 2.\n"
            "2. Preserve active SGR styling across wrapped continuation lines in `write_dl` (closing each styled wrapped line with `\\x1b[0m` and reopening active SGR on the next line) while keeping every output line within `width` visible columns.\n"
            "3. Add `HelpFormatter.write_table(self, headers, rows, col_spacing=2)` rendering aligned headers, `---` dividers, and rows using visible width. Verify with Python."
        ),
        setup=setup_ctrl_click_formatting_ansi_dl,
        verify=verify_ctrl_click_formatting_ansi_dl,
        reference=_reference_patch("ctrl_click_formatting_ansi_dl"),
    ),
]
