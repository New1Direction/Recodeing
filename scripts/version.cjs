#!/usr/bin/env node
// The release version, and every place outside Cargo that writes it.
//
//   node scripts/version.cjs print          the version in Cargo.toml
//   node scripts/version.cjs check          every place below agrees with it, and CHANGELOG.md
//                                           has a section for it; names each place that does not
//   node scripts/version.cjs set X.Y.Z      writes X.Y.Z everywhere, dates CHANGELOG.md's
//                                           Unreleased section, and updates both Cargo.lock files
//   node scripts/version.cjs notes [X.Y.Z]  the CHANGELOG.md section of that version (default:
//                                           the current one), for the release notes
//
// It works on the checkout it sits in. Crates read their version from Cargo.toml
// (version.workspace = true), so only Cargo.toml is listed for them.
"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const VERSION = String.raw`(\d+\.\d+\.\d+)`;
const VALID_VERSION = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;
const CHANGELOG = "CHANGELOG.md";
const UNRELEASED = "## [Unreleased]";

// Each place is the text around the version, as a regular expression; the version sits between
// `before` and `after`. A place must match at least once, and every match must be the version.
const PLACES = [
  { file: "Cargo.toml", before: String.raw`\[workspace\.package\][^\[]*?\nversion = "`, after: `"` },
  { file: ".github/ISSUE_TEMPLATE/first-run.yml", before: "placeholder: recode ", after: "$" },
  { file: "README.md", before: String.raw`\[!\[Release v`, after: String.raw`\]` },
  { file: "README.md", before: "badge/Release-v", after: "-" },
  { file: "README.md", before: "releases/tag/v", after: String.raw`\)` },
  { file: "README.md", before: "Recodeing \\*\\*`v", after: "`\\*\\*" },
  { file: "README.md", before: "`RECODE_VERSION=v", after: "`" },
  { file: "README.md", before: "recodeing-", after: String.raw`\.vsix` },
  { file: "README.md", before: String.raw`Changelog \(v`, after: String.raw`\)` },
  { file: "site/index.html", before: String.raw`Changelog \(v`, after: String.raw`\)` },
  { file: "docs/README.md", before: "Changelog \\(`v", after: "`\\)" },
  { file: "install.sh", before: "#   RECODE_VERSION=v", after: " " },
  { file: "packages/recodeing/README.md", before: "`RECODE_VERSION=v", after: "`" },
  { file: "packages/recodeing/bin/recode.mjs", before: String.raw`RECODE_VERSION \|\| "v`, after: `"` },
  { file: "packages/recodeing/package.json", before: '^  "version": "', after: `"` },
  { file: "integrations/vscode/package.json", before: '^  "version": "', after: `"` },
  { file: "integrations/vscode/README.md", before: String.raw`Windsurf \(\`v`, after: String.raw`\`` },
  { file: "integrations/vscode/README.md", before: "recodeing-", after: String.raw`\.vsix` },
  { file: "docs/STUDIO_AND_CLOUD.md", before: "recodeing-", after: String.raw`\.vsix` },
  { file: "packaging/homebrew/recode.rb", before: '^  version "', after: `"` },
];

function placeRegex(place) {
  return new RegExp(`(${place.before})${VERSION}(${place.after})`, "gm");
}

function read(root, file) {
  return fs.readFileSync(path.join(root, file), "utf8");
}

function lineOf(text, index) {
  return text.slice(0, index).split("\n").length;
}

function escapeRegex(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function readVersion(root) {
  const [cargo] = PLACES;
  const match = placeRegex(cargo).exec(read(root, cargo.file));
  if (!match) throw new Error(`${cargo.file}: no version under [workspace.package]`);
  return match[2];
}

function sectionHeading(version) {
  return new RegExp(`^## \\[${escapeRegex(version)}\\]`, "m");
}

// Every place that does not say `expected`, as { file, line, message }. Empty when all agree.
function checkVersions(root, expected = readVersion(root)) {
  const problems = [];
  for (const place of PLACES) {
    const text = read(root, place.file);
    const matches = [...text.matchAll(placeRegex(place))];
    if (matches.length === 0) {
      problems.push({
        file: place.file,
        line: 0,
        message: `no version found where ${place.before}…${place.after} should be`,
      });
    }
    for (const match of matches.filter((m) => m[2] !== expected)) {
      problems.push({
        file: place.file,
        line: lineOf(text, match.index),
        message: `says ${match[2]}, expected ${expected}`,
      });
    }
  }
  const section = sectionBody(read(root, CHANGELOG), sectionHeading(expected));
  if (section === undefined) {
    problems.push({ file: CHANGELOG, line: 0, message: `no "## [${expected}]" section` });
  } else if (section.body === "") {
    const message = `the ${expected} section is empty`;
    problems.push({ file: CHANGELOG, line: section.line, message });
  }
  return problems;
}

// The section under the first line matching `heading`: its text up to the next "## [" heading
// or a `---` line, trimmed, and the heading's line number. Undefined when no line matches.
function sectionBody(text, heading) {
  const lines = text.split("\n");
  const start = lines.findIndex((line) => heading.test(line));
  if (start === -1) return undefined;
  const rest = lines.slice(start + 1);
  const end = rest.findIndex((line) => line.startsWith("## [") || line.trim() === "---");
  const body = (end === -1 ? rest : rest.slice(0, end)).join("\n").trim();
  return { body, line: start + 1 };
}

// The CHANGELOG with a section for `version`: kept if there is one, else the Unreleased one dated.
function datedChangelog(text, version, today) {
  if (sectionHeading(version).test(text)) return text;
  const heading = new RegExp(`^${escapeRegex(UNRELEASED)}$`, "m");
  const unreleased = sectionBody(text, heading);
  if (unreleased === undefined) {
    throw new Error(`${CHANGELOG}: no "${UNRELEASED}" section to release as ${version}`);
  }
  if (unreleased.body === "") {
    throw new Error(`${CHANGELOG}: the "${UNRELEASED}" section is empty; say what changes in ${version}`);
  }
  return text.replace(heading, `## [${version}] - ${today}`);
}

// Writes `version` to every place and returns the files it changed. Everything is checked and
// worked out before the first write, so a refusal changes nothing. (The command line then runs
// cargo for the lockfiles; if that fails, these files are already written.)
function setVersion(root, version, today) {
  if (!VALID_VERSION.test(version)) {
    throw new Error(`version must be X.Y.Z, such as 1.6.0 (got ${JSON.stringify(version)})`);
  }
  const current = readVersion(root);
  const problems = checkVersions(root, current).filter((problem) => problem.file !== CHANGELOG);
  if (problems.length > 0) {
    throw new Error(`fix these first:\n${formatProblems(problems)}`);
  }
  const updated = new Map();
  for (const place of PLACES) {
    const text = updated.get(place.file) ?? read(root, place.file);
    const replaced = text.replace(placeRegex(place), (_, before, _old, after) => before + version + after);
    updated.set(place.file, replaced);
  }
  updated.set(CHANGELOG, datedChangelog(read(root, CHANGELOG), version, today));
  const changed = [...updated].filter(([file, text]) => text !== read(root, file));
  for (const [file, text] of changed) fs.writeFileSync(path.join(root, file), text);
  return changed.map(([file]) => file);
}

// The body of `version`'s CHANGELOG section: after its heading, before the next one or a `---`.
function releaseNotes(root, version) {
  const section = sectionBody(read(root, CHANGELOG), sectionHeading(version));
  if (section === undefined) throw new Error(`${CHANGELOG}: no "## [${version}]" section`);
  if (section.body === "") throw new Error(`${CHANGELOG}: the "## [${version}]" section is empty`);
  return section.body;
}

function formatProblems(problems) {
  return problems
    .map((problem) => `${problem.file}${problem.line ? `:${problem.line}` : ""}: ${problem.message}`)
    .join("\n");
}

function runCargo(root, args) {
  const result = spawnSync("cargo", args, { cwd: root, stdio: "inherit" });
  if (result.error) throw new Error(`could not run cargo: ${result.error.message}`);
  if (result.status !== 0) throw new Error(`cargo ${args.join(" ")} failed`);
}

function today() {
  return new Date().toISOString().slice(0, 10);
}

const USAGE = "usage: node scripts/version.cjs print | check | set X.Y.Z | notes [X.Y.Z]";

function main(argv) {
  const root = path.join(__dirname, "..");
  const [command, value, ...extra] = argv;
  if (extra.length > 0) return usage();
  switch (command) {
    case "print":
      if (value !== undefined) return usage();
      console.log(readVersion(root));
      return 0;
    case "check": {
      if (value !== undefined) return usage();
      const problems = checkVersions(root);
      if (problems.length > 0) {
        console.error(formatProblems(problems));
        return 1;
      }
      console.log(`every place says ${readVersion(root)}`);
      return 0;
    }
    case "set": {
      if (value === undefined) return usage();
      const changed = setVersion(root, value, today());
      console.log(`wrote ${value} to ${changed.join(", ")}; updating the lockfiles`);
      runCargo(root, ["update", "--workspace", "--offline"]);
      runCargo(root, [
        "update",
        "--package",
        "recode-kernel",
        "--offline",
        "--manifest-path",
        "crates/recode-kernel/link-check/Cargo.toml",
      ]);
      const problems = checkVersions(root);
      if (problems.length > 0) throw new Error(formatProblems(problems));
      console.log(`set ${value}, with Cargo.lock and link-check's Cargo.lock`);
      return 0;
    }
    case "notes":
      console.log(releaseNotes(root, value ?? readVersion(root)));
      return 0;
    default:
      return usage();
  }
}

function usage() {
  console.error(USAGE);
  return 2;
}

if (require.main === module) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (error) {
    console.error(`version: ${error.message}`);
    process.exitCode = 1;
  }
}

module.exports = { PLACES, readVersion, checkVersions, setVersion, releaseNotes };
