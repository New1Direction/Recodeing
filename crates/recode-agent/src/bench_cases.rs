//! Benchmark task suites (`core`, `polyglot`, `all`) for `recode bench`.
//!
//! Includes both structured-tool scripts (`read_file` + `patch` + `execute_command`) for the
//! `naive` and `recode` arms, and shell-only scripts (`execute_command`) for the `--unplugged` arm.

use recode_llm::mock::MockStep;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchSuite {
    #[default]
    Core,
    Polyglot,
    All,
}

impl std::fmt::Display for BenchSuite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Core => f.write_str("core"),
            Self::Polyglot => f.write_str("polyglot"),
            Self::All => f.write_str("all"),
        }
    }
}

pub(crate) struct BenchCase {
    pub(crate) id: &'static str,
    pub(crate) language: &'static str,
    pub(crate) prompt: &'static str,
    pub(crate) setup: fn(&Path) -> Result<(), std::io::Error>,
    pub(crate) script: fn() -> Vec<MockStep>,
    pub(crate) unplugged_script: fn() -> Vec<MockStep>,
}

pub(crate) fn cases_for_suite(suite: BenchSuite) -> Vec<BenchCase> {
    let mut out = Vec::new();
    if matches!(suite, BenchSuite::Core | BenchSuite::All) {
        out.extend(core_cases());
    }
    if matches!(suite, BenchSuite::Polyglot | BenchSuite::All) {
        out.extend(polyglot_cases());
    }
    out
}

fn core_cases() -> Vec<BenchCase> {
    vec![
        BenchCase {
            id: "multi_file_bugfix",
            language: "config",
            prompt: "Fix the billing cap bug in src/ledger.txt and src/router.txt so `sh tests/verify.sh` passes. Inspect docs/schema.txt and src files first, then verify.",
            setup: setup_multi_file_bugfix,
            script: script_multi_file_bugfix,
            unplugged_script: unplugged_multi_file_bugfix,
        },
        BenchCase {
            id: "large_module_refactor",
            language: "config",
            prompt: "Update protocol v2 flags in src/codec.txt and src/client.txt per docs/protocol.txt so `sh tests/verify.sh` passes cleanly.",
            setup: setup_large_module_refactor,
            script: script_large_module_refactor,
            unplugged_script: unplugged_large_module_refactor,
        },
        BenchCase {
            id: "log_storm_regression",
            language: "config",
            prompt: "Diagnose the failing check at the end of `sh tests/verify.sh`, patch src/policy.txt and src/guard.txt, and re-run `sh tests/verify.sh` until it exits 0.",
            setup: setup_log_storm_regression,
            script: script_log_storm_regression,
            unplugged_script: unplugged_log_storm_regression,
        },
    ]
}

fn polyglot_cases() -> Vec<BenchCase> {
    vec![
        BenchCase {
            id: "python_ledger_rounding",
            language: "python",
            prompt: "Fix the micro-USD discount rounding and negative-balance floor bugs in ledger/discounts.py and ledger/calc.py so `sh tests/verify.sh` passes all Python unit tests.",
            setup: setup_python_ledger_rounding,
            script: script_python_ledger_rounding,
            unplugged_script: unplugged_python_ledger_rounding,
        },
        BenchCase {
            id: "typescript_jwt_skew",
            language: "typescript",
            prompt: "Fix the token expiry boundary and clock-skew grace calculation in src/policy.ts and src/token.mjs so `sh tests/verify.sh` passes all tests.",
            setup: setup_typescript_jwt_skew,
            script: script_typescript_jwt_skew,
            unplugged_script: unplugged_typescript_jwt_skew,
        },
        BenchCase {
            id: "rust_rate_window",
            language: "rust",
            prompt: "Fix the sliding-window boundary reset and saturating quota subtraction in src/config.rs and src/limiter.rs so `sh tests/verify.sh` compiles and passes `rustc --test`.",
            setup: setup_rust_rate_window,
            script: script_rust_rate_window,
            unplugged_script: unplugged_rust_rate_window,
        },
    ]
}

fn padded_doc(title: &str, lines: usize) -> String {
    let mut s = format!("# {title}\n");
    for i in 0..lines {
        s.push_str(&format!(
            "rule_{i:03}: invariant=strict_budget_bounds_v2 scope=workspace_only check=deterministic_{i:03}\n"
        ));
    }
    s
}

fn noisy_verify_script(check_expr: &str, noise_lines: usize) -> String {
    format!(
        "#!/bin/sh\nset -e\ni=0\nwhile [ \"$i\" -lt {noise_lines} ]; do\n  echo \"[trace $i] checking module shard_$i checksum=ok latency_us=42 status=pass\"\n  i=$((i + 1))\ndone\nif {check_expr}; then\n  echo \"RESULT: ALL CHECKS PASSED\"\n  exit 0\nelse\n  echo \"ERROR: assertion failed for {check_expr}\"\n  exit 1\nfi\n"
    )
}

fn setup_multi_file_bugfix(root: &Path) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(root.join("src"))?;
    std::fs::create_dir_all(root.join("docs"))?;
    std::fs::create_dir_all(root.join("tests"))?;
    std::fs::write(
        root.join("docs/schema.txt"),
        padded_doc("Billing Schema", 220),
    )?;
    std::fs::write(
        root.join("src/ledger.txt"),
        format!(
            "CAP_MODE=soft_warn\n{}\n",
            padded_doc("Ledger Internals", 90)
        ),
    )?;
    std::fs::write(
        root.join("src/router.txt"),
        format!("FAIL_CLOSED=false\n{}\n", padded_doc("Router Table", 90)),
    )?;
    std::fs::write(
        root.join("tests/verify.sh"),
        noisy_verify_script(
            "grep -q 'CAP_MODE=hard_halt' src/ledger.txt && grep -q 'FAIL_CLOSED=true' src/router.txt",
            360,
        ),
    )?;
    Ok(())
}

fn script_multi_file_bugfix() -> Vec<MockStep> {
    vec![
        MockStep::tool("read_file", json!({"path": "docs/schema.txt"})),
        MockStep::tool("read_file", json!({"path": "src/ledger.txt"})),
        MockStep::tool("read_file", json!({"path": "src/router.txt"})),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::tool("read_file", json!({"path": "docs/schema.txt"})),
        MockStep::tool("read_file", json!({"path": "src/ledger.txt"})),
        MockStep::tool(
            "patch",
            json!({
                "dry_run": false,
                "edits": [
                    {"path": "src/ledger.txt", "old_text": "CAP_MODE=soft_warn", "new_text": "CAP_MODE=hard_halt"},
                    {"path": "src/router.txt", "old_text": "FAIL_CLOSED=false", "new_text": "FAIL_CLOSED=true"}
                ]
            }),
        ),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::text(
            "Patched ledger and router to enforce hard_halt and fail-closed bounds; verify.sh passed.",
        ),
    ]
}

fn unplugged_multi_file_bugfix() -> Vec<MockStep> {
    vec![
        MockStep::tool(
            "execute_command",
            json!({"command": "head -n 5 docs/schema.txt src/ledger.txt src/router.txt && tail -n 12 tests/verify.sh"}),
        ),
        MockStep::tool(
            "execute_command",
            json!({"command": "python3 -c \"from pathlib import Path; Path('src/ledger.txt').write_text(Path('src/ledger.txt').read_text().replace('CAP_MODE=soft_warn','CAP_MODE=hard_halt')); Path('src/router.txt').write_text(Path('src/router.txt').read_text().replace('FAIL_CLOSED=false','FAIL_CLOSED=true'))\" && sh tests/verify.sh | tail -n 5"}),
        ),
        MockStep::text("Updated src/ledger.txt and src/router.txt and verified tests/verify.sh."),
    ]
}

fn setup_large_module_refactor(root: &Path) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(root.join("src"))?;
    std::fs::create_dir_all(root.join("docs"))?;
    std::fs::create_dir_all(root.join("tests"))?;
    std::fs::write(
        root.join("docs/protocol.txt"),
        padded_doc("Wire Protocol Spec v2", 260),
    )?;
    std::fs::write(
        root.join("src/codec.txt"),
        format!("WIRE_VERSION=1\n{}\n", padded_doc("Codec Frames", 100)),
    )?;
    std::fs::write(
        root.join("src/client.txt"),
        format!("HANDSHAKE=legacy\n{}\n", padded_doc("Client State", 100)),
    )?;
    std::fs::write(
        root.join("tests/verify.sh"),
        noisy_verify_script(
            "grep -q 'WIRE_VERSION=2' src/codec.txt && grep -q 'HANDSHAKE=v2_strict' src/client.txt",
            340,
        ),
    )?;
    Ok(())
}

fn script_large_module_refactor() -> Vec<MockStep> {
    vec![
        MockStep::tool("read_file", json!({"path": "docs/protocol.txt"})),
        MockStep::tool("read_file", json!({"path": "src/codec.txt"})),
        MockStep::tool("read_file", json!({"path": "src/client.txt"})),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::tool("read_file", json!({"path": "docs/protocol.txt"})),
        MockStep::tool(
            "patch",
            json!({
                "dry_run": false,
                "edits": [{"path": "src/codec.txt", "old_text": "WIRE_VERSION=1", "new_text": "WIRE_VERSION=2"}]
            }),
        ),
        MockStep::tool("read_file", json!({"path": "docs/protocol.txt"})),
        MockStep::tool(
            "patch",
            json!({
                "dry_run": false,
                "edits": [{"path": "src/client.txt", "old_text": "HANDSHAKE=legacy", "new_text": "HANDSHAKE=v2_strict"}]
            }),
        ),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::text("Upgraded codec and client to protocol v2; verify.sh passed."),
    ]
}

fn unplugged_large_module_refactor() -> Vec<MockStep> {
    vec![
        MockStep::tool(
            "execute_command",
            json!({"command": "head -n 4 src/codec.txt src/client.txt && tail -n 10 tests/verify.sh"}),
        ),
        MockStep::tool(
            "execute_command",
            json!({"command": "python3 -c \"from pathlib import Path; Path('src/codec.txt').write_text(Path('src/codec.txt').read_text().replace('WIRE_VERSION=1','WIRE_VERSION=2')); Path('src/client.txt').write_text(Path('src/client.txt').read_text().replace('HANDSHAKE=legacy','HANDSHAKE=v2_strict'))\" && sh tests/verify.sh | tail -n 5"}),
        ),
        MockStep::text("Upgraded codec and client to protocol v2 and verified tests/verify.sh."),
    ]
}

fn setup_log_storm_regression(root: &Path) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(root.join("src"))?;
    std::fs::create_dir_all(root.join("tests"))?;
    std::fs::write(
        root.join("src/policy.txt"),
        format!(
            "EGRESS_DEFAULT=allow\n{}\n",
            padded_doc("Policy Matrix", 140)
        ),
    )?;
    std::fs::write(
        root.join("src/guard.txt"),
        format!("AUDIT_FLUSH=lazy\n{}\n", padded_doc("Audit Guard", 140)),
    )?;
    std::fs::write(
        root.join("tests/verify.sh"),
        noisy_verify_script(
            "grep -q 'EGRESS_DEFAULT=deny' src/policy.txt && grep -q 'AUDIT_FLUSH=sync' src/guard.txt",
            440,
        ),
    )?;
    Ok(())
}

fn script_log_storm_regression() -> Vec<MockStep> {
    vec![
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::tool("read_file", json!({"path": "src/policy.txt"})),
        MockStep::tool("read_file", json!({"path": "src/guard.txt"})),
        MockStep::tool("read_file", json!({"path": "src/policy.txt"})),
        MockStep::tool(
            "patch",
            json!({
                "dry_run": false,
                "edits": [
                    {"path": "src/policy.txt", "old_text": "EGRESS_DEFAULT=allow", "new_text": "EGRESS_DEFAULT=deny"},
                    {"path": "src/guard.txt", "old_text": "AUDIT_FLUSH=lazy", "new_text": "AUDIT_FLUSH=sync"}
                ]
            }),
        ),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::text(
            "Switched egress policy to deny-by-default and sync audit flush; verify.sh passed.",
        ),
    ]
}

fn unplugged_log_storm_regression() -> Vec<MockStep> {
    vec![
        MockStep::tool(
            "execute_command",
            json!({"command": "tail -n 10 tests/verify.sh && head -n 3 src/policy.txt src/guard.txt"}),
        ),
        MockStep::tool(
            "execute_command",
            json!({"command": "python3 -c \"from pathlib import Path; Path('src/policy.txt').write_text(Path('src/policy.txt').read_text().replace('EGRESS_DEFAULT=allow','EGRESS_DEFAULT=deny')); Path('src/guard.txt').write_text(Path('src/guard.txt').read_text().replace('AUDIT_FLUSH=lazy','AUDIT_FLUSH=sync'))\" && sh tests/verify.sh | tail -n 5"}),
        ),
        MockStep::text("Applied deny-by-default egress and sync audit flush; verify.sh passed."),
    ]
}

// -- Polyglot Task 1: Python ----------------------------------------------------------------------

fn setup_python_ledger_rounding(root: &Path) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(root.join("ledger"))?;
    std::fs::create_dir_all(root.join("docs"))?;
    std::fs::create_dir_all(root.join("tests"))?;
    std::fs::write(
        root.join("docs/billing_spec.md"),
        padded_doc("Python Ledger Spec", 180),
    )?;
    std::fs::write(root.join("ledger/__init__.py"), "")?;
    std::fs::write(
        root.join("ledger/discounts.py"),
        "def discount_micro_usd(subtotal: int, bps: int) -> int:\n    # Bug: truncates toward zero instead of half-up integer rounding\n    return (subtotal * bps) // 10_000\n",
    )?;
    std::fs::write(
        root.join("ledger/calc.py"),
        "from ledger.discounts import discount_micro_usd\n\ndef final_charge(subtotal: int, bps: int, credit: int) -> int:\n    after_discount = subtotal - discount_micro_usd(subtotal, bps)\n    # Bug: allows negative charges when credit exceeds after_discount\n    return after_discount - credit\n",
    )?;
    std::fs::write(
        root.join("tests/test_ledger.py"),
        "import unittest\nfrom ledger.calc import final_charge\nfrom ledger.discounts import discount_micro_usd\n\nclass LedgerTests(unittest.TestCase):\n    def test_half_up_rounding(self):\n        self.assertEqual(discount_micro_usd(100, 150), 2)  # 1.5 -> 2\n        self.assertEqual(discount_micro_usd(100, 149), 1)  # 1.49 -> 1\n\n    def test_non_negative_floor(self):\n        self.assertEqual(final_charge(500, 1000, 900), 0)\n        self.assertEqual(final_charge(1000, 2500, 200), 550)\n\nif __name__ == '__main__':\n    unittest.main()\n",
    )?;
    std::fs::write(
        root.join("tests/verify.sh"),
        noisy_verify_script(
            "python3 -B -m unittest discover -s tests -p 'test_*.py' >/dev/null 2>&1",
            260,
        ),
    )?;
    Ok(())
}

fn script_python_ledger_rounding() -> Vec<MockStep> {
    vec![
        MockStep::tool("read_file", json!({"path": "docs/billing_spec.md"})),
        MockStep::tool("read_file", json!({"path": "ledger/discounts.py"})),
        MockStep::tool("read_file", json!({"path": "ledger/calc.py"})),
        MockStep::tool("read_file", json!({"path": "tests/test_ledger.py"})),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::tool("read_file", json!({"path": "docs/billing_spec.md"})),
        MockStep::tool(
            "patch",
            json!({
                "dry_run": false,
                "edits": [
                    {
                        "path": "ledger/discounts.py",
                        "old_text": "return (subtotal * bps) // 10_000",
                        "new_text": "return (subtotal * bps + 5_000) // 10_000"
                    },
                    {
                        "path": "ledger/calc.py",
                        "old_text": "return after_discount - credit",
                        "new_text": "return max(0, after_discount - credit)"
                    }
                ]
            }),
        ),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::text("Fixed half-up basis-point rounding and zero floor in Python ledger."),
    ]
}

fn unplugged_python_ledger_rounding() -> Vec<MockStep> {
    vec![
        MockStep::tool(
            "execute_command",
            json!({"command": "cat ledger/discounts.py ledger/calc.py tests/test_ledger.py"}),
        ),
        MockStep::tool(
            "execute_command",
            json!({"command": "python3 -c \"from pathlib import Path; Path('ledger/discounts.py').write_text(Path('ledger/discounts.py').read_text().replace('(subtotal * bps) // 10_000','(subtotal * bps + 5_000) // 10_000')); Path('ledger/calc.py').write_text(Path('ledger/calc.py').read_text().replace('return after_discount - credit','return max(0, after_discount - credit)'))\" && sh tests/verify.sh | tail -n 5"}),
        ),
        MockStep::text(
            "Fixed half-up rounding and non-negative floor in Python ledger; unittest passed.",
        ),
    ]
}

// -- Polyglot Task 2: TypeScript / Node ESM -------------------------------------------------------

fn setup_typescript_jwt_skew(root: &Path) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(root.join("src"))?;
    std::fs::create_dir_all(root.join("docs"))?;
    std::fs::create_dir_all(root.join("tests"))?;
    std::fs::write(
        root.join("docs/auth_rfc.md"),
        padded_doc("Token Clock Skew RFC", 180),
    )?;
    std::fs::write(
        root.join("src/policy.ts"),
        "export const DEFAULT_SKEW_SECONDS: number = 0;\n",
    )?;
    std::fs::write(
        root.join("src/token.mjs"),
        "export function isTokenActive(expSeconds, nowSeconds, skewSeconds = 30) {\n  // Bug: rejects token at exact boundary and subtracts skew instead of adding grace\n  return nowSeconds < (expSeconds - skewSeconds);\n}\n",
    )?;
    std::fs::write(
        root.join("tests/token.test.mjs"),
        "import assert from 'node:assert/strict';\nimport fs from 'node:fs';\nimport { isTokenActive } from '../src/token.mjs';\n\nconst policy = fs.readFileSync(new URL('../src/policy.ts', import.meta.url), 'utf8');\nassert.match(policy, /DEFAULT_SKEW_SECONDS:\\s*number\\s*=\\s*30/);\nassert.equal(isTokenActive(1000, 1030, 30), true);\nassert.equal(isTokenActive(1000, 1031, 30), false);\n",
    )?;
    std::fs::write(
        root.join("tests/verify.sh"),
        noisy_verify_script(
            "(if command -v node >/dev/null 2>&1; then node tests/token.test.mjs; else grep -q '= 30;' src/policy.ts && grep -q 'nowSeconds <= (expSeconds + skewSeconds)' src/token.mjs; fi)",
            260,
        ),
    )?;
    Ok(())
}

fn script_typescript_jwt_skew() -> Vec<MockStep> {
    vec![
        MockStep::tool("read_file", json!({"path": "docs/auth_rfc.md"})),
        MockStep::tool("read_file", json!({"path": "src/policy.ts"})),
        MockStep::tool("read_file", json!({"path": "src/token.mjs"})),
        MockStep::tool("read_file", json!({"path": "tests/token.test.mjs"})),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::tool("read_file", json!({"path": "docs/auth_rfc.md"})),
        MockStep::tool(
            "patch",
            json!({
                "dry_run": false,
                "edits": [
                    {
                        "path": "src/policy.ts",
                        "old_text": "DEFAULT_SKEW_SECONDS: number = 0;",
                        "new_text": "DEFAULT_SKEW_SECONDS: number = 30;"
                    },
                    {
                        "path": "src/token.mjs",
                        "old_text": "return nowSeconds < (expSeconds - skewSeconds);",
                        "new_text": "return nowSeconds <= (expSeconds + skewSeconds);"
                    }
                ]
            }),
        ),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::text("Fixed TypeScript policy skew constant and token expiry grace check."),
    ]
}

fn unplugged_typescript_jwt_skew() -> Vec<MockStep> {
    vec![
        MockStep::tool(
            "execute_command",
            json!({"command": "cat src/policy.ts src/token.mjs tests/token.test.mjs"}),
        ),
        MockStep::tool(
            "execute_command",
            json!({"command": "python3 -c \"from pathlib import Path; Path('src/policy.ts').write_text(Path('src/policy.ts').read_text().replace('= 0;','= 30;')); Path('src/token.mjs').write_text(Path('src/token.mjs').read_text().replace('nowSeconds < (expSeconds - skewSeconds)','nowSeconds <= (expSeconds + skewSeconds)'))\" && sh tests/verify.sh | tail -n 5"}),
        ),
        MockStep::text("Updated src/policy.ts and src/token.mjs; Node/TS verification passed."),
    ]
}

// -- Polyglot Task 3: Rust ------------------------------------------------------------------------

fn setup_rust_rate_window(root: &Path) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(root.join("src"))?;
    std::fs::create_dir_all(root.join("docs"))?;
    std::fs::create_dir_all(root.join("tests"))?;
    std::fs::write(
        root.join("docs/limiter_design.md"),
        padded_doc("Rust Rate Limiter Spec", 180),
    )?;
    std::fs::write(
        root.join("src/config.rs"),
        "pub const WINDOW_MS: u64 = 1_000;\npub const BURST_LIMIT: u32 = 0;\n",
    )?;
    std::fs::write(
        root.join("src/limiter.rs"),
        "#[path = \"config.rs\"]\nmod config;\n\npub fn remaining_quota(window_start_ms: u64, now_ms: u64, used: u32) -> u32 {\n    if now_ms > window_start_ms + config::WINDOW_MS {\n        return config::BURST_LIMIT;\n    }\n    config::BURST_LIMIT.wrapping_sub(used)\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn resets_at_exact_window_boundary_and_saturates() {\n        assert_eq!(remaining_quota(1_000, 2_000, 9), 10);\n        assert_eq!(remaining_quota(1_000, 1_500, 25), 0);\n        assert_eq!(remaining_quota(1_000, 1_500, 4), 6);\n    }\n}\n",
    )?;
    std::fs::write(
        root.join("tests/verify.sh"),
        noisy_verify_script(
            "(if [ -z \"${DEVELOPER_DIR:-}\" ] && [ -d /Library/Developer/CommandLineTools ]; then export DEVELOPER_DIR=/Library/Developer/CommandLineTools; fi; if command -v rustc >/dev/null 2>&1; then BIN=\"$(mktemp)\" && rustc --edition 2021 --test src/limiter.rs -o \"$BIN\" && \"$BIN\" >/dev/null && rm -f \"$BIN\"; else grep -q 'BURST_LIMIT: u32 = 10;' src/config.rs && grep -q 'saturating_sub(used)' src/limiter.rs; fi)",
            240,
        ),
    )?;
    Ok(())
}

fn script_rust_rate_window() -> Vec<MockStep> {
    vec![
        MockStep::tool("read_file", json!({"path": "docs/limiter_design.md"})),
        MockStep::tool("read_file", json!({"path": "src/config.rs"})),
        MockStep::tool("read_file", json!({"path": "src/limiter.rs"})),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::tool("read_file", json!({"path": "docs/limiter_design.md"})),
        MockStep::tool(
            "patch",
            json!({
                "dry_run": false,
                "edits": [
                    {
                        "path": "src/config.rs",
                        "old_text": "pub const BURST_LIMIT: u32 = 0;",
                        "new_text": "pub const BURST_LIMIT: u32 = 10;"
                    },
                    {
                        "path": "src/limiter.rs",
                        "old_text": "    if now_ms > window_start_ms + config::WINDOW_MS {\n        return config::BURST_LIMIT;\n    }\n    config::BURST_LIMIT.wrapping_sub(used)",
                        "new_text": "    if now_ms >= window_start_ms + config::WINDOW_MS {\n        return config::BURST_LIMIT;\n    }\n    config::BURST_LIMIT.saturating_sub(used)"
                    }
                ]
            }),
        ),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::text("Fixed Rust rate-limiter burst limit, boundary reset, and saturating_sub."),
    ]
}

fn unplugged_rust_rate_window() -> Vec<MockStep> {
    vec![
        MockStep::tool(
            "execute_command",
            json!({"command": "cat src/config.rs src/limiter.rs"}),
        ),
        MockStep::tool(
            "execute_command",
            json!({"command": "python3 -c \"from pathlib import Path; Path('src/config.rs').write_text(Path('src/config.rs').read_text().replace('BURST_LIMIT: u32 = 0;','BURST_LIMIT: u32 = 10;')); Path('src/limiter.rs').write_text(Path('src/limiter.rs').read_text().replace('now_ms > window_start_ms','now_ms >= window_start_ms').replace('wrapping_sub','saturating_sub'))\" && sh tests/verify.sh | tail -n 5"}),
        ),
        MockStep::text("Patched src/config.rs and src/limiter.rs; rustc --test passed."),
    ]
}
