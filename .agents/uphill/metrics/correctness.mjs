// Correctness: what AGENTS.md and the tests require, one item each, so the list names what fails.
//
// - server-tests: each test in `cargo test -p recode-server`, the dashboard's server.
// - page-tests: each test of the page's scripts, `node --test` on crates/recode-server/tests.
// - no-unwrap: each Rust source file of the Recodeing crates, which passes when clippy's
//   `unwrap_used` and `expect_used` find nothing in it. AGENTS.md allows neither outside tests and
//   build.rs, except where a comment proves it cannot fail; such a site still counts here, so the
//   comment's proof is better made a type or a `match`.
// - clippy-clean: each of those files, which passes when clippy's default lints find nothing.
//
// A failing check is a measurement, so the script still exits 0. It fails only when a tool
// cannot run, such as a test that does not compile.

import { readdirSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { ROOT, emit, quote, run } from "./lib.mjs";

const MAX_NOTE_LINES = 6;

function serverTests() {
  const result = run("cargo", ["test", "--locked", "-p", "recode-server", "--no-fail-fast"], { allowFailure: true });
  const lines = [...result.stdout.matchAll(/^test (\S+) \.\.\. (ok|FAILED|ignored)$/gm)];
  if (!lines.length) {
    process.stderr.write(result.stderr.slice(-4000));
    throw new Error("cargo test -p recode-server ran no tests");
  }
  for (const [, name, status] of lines) {
    const verdict = status === "ok" ? "pass" : status === "ignored" ? "skip" : "fail note \"see cargo test -p recode-server\"";
    emit(`server-tests ${quote(name)} ${verdict}`);
  }
}

/**
 * The `error:` of a failed test in its TAP YAML block. A long message is a block scalar
 * (`error: |-`), with the text on the indented lines after it.
 */
function failureReason(block) {
  const at = block.findIndex((line) => /^\s+error: /.test(line));
  if (at < 0) return "see node --test";
  const inline = block[at].trim().replace(/^error:\s*/, "");
  if (!/^[|>][+-]?$/.test(inline)) return inline.replace(/^['"]|['"]$/g, "").slice(0, 200);
  const indent = block[at].search(/\S/);
  const text = [];
  for (const line of block.slice(at + 1)) {
    if (line.trim() && line.search(/\S/) <= indent) break;
    if (line.trim()) text.push(line.trim());
  }
  return text.join(" ").slice(0, 200) || "see node --test";
}

function pageTests() {
  const folder = join(ROOT, "crates", "recode-server", "tests");
  for (const file of readdirSync(folder).filter((name) => name.endsWith(".test.cjs")).sort()) {
    const result = run("node", ["--test", "--test-reporter=tap", join(folder, file)], { allowFailure: true });
    const lines = result.stdout.split("\n");
    let counted = 0;
    lines.forEach((line, index) => {
      const match = /^(not )?ok \d+ - (.+?)(?: # SKIP.*)?$/.exec(line);
      if (!match) return;
      counted++;
      const item = quote(`${file} > ${match[2]}`);
      if (!match[1]) {
        emit(`page-tests ${item} ${/# SKIP/.test(line) ? "skip" : "pass"}`);
        return;
      }
      emit(`page-tests ${item} fail note ${quote(failureReason(lines.slice(index + 1, index + 40)))}`);
    });
    if (!counted) {
      process.stderr.write(result.stderr.slice(-4000));
      throw new Error(`node --test ${file} reported no tests`);
    }
  }
}

function rustFiles(folder) {
  const found = [];
  for (const name of readdirSync(folder)) {
    const path = join(folder, name);
    if (statSync(path).isDirectory()) found.push(...rustFiles(path));
    else if (name.endsWith(".rs")) found.push(relative(ROOT, path));
  }
  return found;
}

function clippyFindings() {
  const metadata = JSON.parse(run("cargo", ["metadata", "--locked", "--no-deps", "--format-version", "1"]).stdout);
  const ours = metadata.packages.filter((pkg) => relative(ROOT, pkg.manifest_path).startsWith("crates/"));
  const args = ["clippy", "--locked", "--message-format=json", ...ours.flatMap((pkg) => ["-p", pkg.name]), "--", "-W", "clippy::unwrap_used", "-W", "clippy::expect_used"];
  const result = run("cargo", args, { allowFailure: true });
  const findings = new Map(); // file -> { unwrap: [line], other: [text] }
  for (const line of result.stdout.split("\n")) {
    if (!line.startsWith("{")) continue;
    const message = JSON.parse(line);
    if (message.reason !== "compiler-message" || message.message.level !== "warning") continue;
    const span = message.message.spans.find((entry) => entry.is_primary);
    if (!span || !span.file_name.startsWith("crates/")) continue;
    const code = message.message.code?.code || "";
    const entry = findings.get(span.file_name) || { unwrap: [], other: [] };
    if (code === "clippy::unwrap_used" || code === "clippy::expect_used") entry.unwrap.push(span.line_start);
    else entry.other.push(`line ${span.line_start}: ${message.message.message}`);
    findings.set(span.file_name, entry);
  }
  if (result.status !== 0 && !findings.size) {
    process.stderr.write(result.stderr.slice(-4000));
    throw new Error("cargo clippy failed before it reported anything");
  }
  return { packages: ours, findings };
}

function lintChecks() {
  const { packages, findings } = clippyFindings();
  const files = packages.flatMap((pkg) => rustFiles(join(ROOT, relative(ROOT, pkg.manifest_path).replace(/Cargo\.toml$/, ""), "src")));
  for (const file of files.sort()) {
    if (file.endsWith("/build.rs")) continue; // AGENTS.md allows unwrap and expect in build.rs
    const entry = findings.get(file) || { unwrap: [], other: [] };
    const sites = entry.unwrap;
    emit(
      sites.length
        ? `no-unwrap ${quote(file)} fail note ${quote(`${sites.length} unwrap/expect: line ${sites.slice(0, MAX_NOTE_LINES).join(", ")}${sites.length > MAX_NOTE_LINES ? ", ..." : ""}`)}`
        : `no-unwrap ${quote(file)} pass`,
    );
    emit(entry.other.length ? `clippy-clean ${quote(file)} fail note ${quote(entry.other[0].slice(0, 200))}` : `clippy-clean ${quote(file)} pass`);
  }
}

serverTests();
pageTests();
lintChecks();
