// scripts/version.cjs: the one place that knows where the release version is written.
// Each test works on a scratch copy of the versioned files, never on the repository itself,
// except the checks of the repository's own versions and Homebrew archive mapping.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const REPO = path.join(__dirname, "..");
const SCRIPT = path.join(REPO, "scripts", "version.cjs");
const version = require(SCRIPT);

const CHANGELOG = `# Changelog

## [Unreleased]

- **Next thing:** not released yet.

---

## [VERSION] - 2026-12-08

### A heading inside the release
- **Fixed:** the thing.

---

## [0.1.0] - 2026-01-01

- First.
`;

// A scratch copy of every versioned file, with a CHANGELOG whose sections we know.
function scratchRepo() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "recode-version-"));
  for (const file of new Set(version.PLACES.map((place) => place.file))) {
    fs.mkdirSync(path.join(root, path.dirname(file)), { recursive: true });
    fs.copyFileSync(path.join(REPO, file), path.join(root, file));
  }
  const current = version.readVersion(REPO);
  fs.writeFileSync(path.join(root, "CHANGELOG.md"), CHANGELOG.replace("VERSION", current));
  return { root, current };
}

function snapshot(root) {
  const files = {};
  for (const file of new Set([...version.PLACES.map((place) => place.file), "CHANGELOG.md"])) {
    files[file] = fs.readFileSync(path.join(root, file), "utf8");
  }
  return files;
}

function editFile(root, file, edit) {
  const full = path.join(root, file);
  fs.writeFileSync(full, edit(fs.readFileSync(full, "utf8")));
}

test("the repository's versions agree", () => {
  assert.deepEqual(version.checkVersions(REPO), []);
});

test("Homebrew selects each release archive by the requested OS and CPU", () => {
  const formula = fs.readFileSync(path.join(REPO, "packaging/homebrew/recode.rb"), "utf8");
  // A host CPU check ignores the target architecture during a cross-platform fetch.
  const branches = [...formula.matchAll(/on_(macos|linux) do|on_(arm|intel) do\s+url "[^"]*\/(recode-[^"]+)"/g)];
  let platform;
  const targets = {};
  for (const [, os, cpu, archive] of branches) {
    if (os) platform = os;
    else targets[platform + "-" + cpu] = archive;
  }
  assert.deepEqual(targets, {
    "macos-arm": "recode-aarch64-apple-darwin.tar.gz",
    "macos-intel": "recode-x86_64-apple-darwin.tar.gz",
    "linux-arm": "recode-aarch64-unknown-linux-musl.tar.gz",
    "linux-intel": "recode-x86_64-unknown-linux-musl.tar.gz",
  });
});

test("a place left at an old version is named with its file and line", () => {
  const { root, current } = scratchRepo();
  editFile(root, "packages/recodeing/package.json", (text) =>
    text.replace(`"version": "${current}"`, '"version": "0.0.1"'),
  );
  const problems = version.checkVersions(root);
  assert.equal(problems.length, 1, JSON.stringify(problems));
  assert.equal(problems[0].file, "packages/recodeing/package.json");
  assert.equal(problems[0].line, 3);
  assert.match(problems[0].message, /0\.0\.1/);
  assert.match(problems[0].message, new RegExp(current.replaceAll(".", "\\.")));
});

test("a place whose version line is gone is reported, not skipped", () => {
  const { root } = scratchRepo();
  editFile(root, "packaging/homebrew/recode.rb", (text) =>
    text.split("\n").filter((line) => !/^\s*version "/.test(line)).join("\n"),
  );
  const problems = version.checkVersions(root);
  assert.equal(problems.length, 1, JSON.stringify(problems));
  assert.equal(problems[0].file, "packaging/homebrew/recode.rb");
  assert.match(problems[0].message, /no version found/);
});

test("check reports a CHANGELOG with no section for the current version", () => {
  const { root, current } = scratchRepo();
  editFile(root, "CHANGELOG.md", (text) => text.replace(`## [${current}]`, "## [0.0.9]"));
  const problems = version.checkVersions(root);
  assert.equal(problems.length, 1, JSON.stringify(problems));
  assert.equal(problems[0].file, "CHANGELOG.md");
});

test("check reports a version section with nothing in it", () => {
  const { root, current } = scratchRepo();
  editFile(root, "CHANGELOG.md", (text) =>
    text.replace("### A heading inside the release\n- **Fixed:** the thing.\n", ""),
  );
  const problems = version.checkVersions(root);
  assert.equal(problems.length, 1, JSON.stringify(problems));
  assert.equal(problems[0].file, "CHANGELOG.md");
  assert.match(problems[0].message, new RegExp(`${current.replaceAll(".", "\\.")}.*empty`));
});

test("set refuses an Unreleased section with nothing in it, and writes nothing", () => {
  const { root } = scratchRepo();
  editFile(root, "CHANGELOG.md", (text) =>
    text.replace("- **Next thing:** not released yet.\n", ""),
  );
  const before = snapshot(root);
  assert.throws(() => version.setVersion(root, "9.8.7", "2027-01-02"), /Unreleased.*empty/);
  assert.deepEqual(snapshot(root), before);
});

test("set rewrites every place and nothing else, and dates the Unreleased section", () => {
  const { root, current } = scratchRepo();
  const before = snapshot(root);
  const changed = version.setVersion(root, "9.8.7", "2027-01-02");

  assert.equal(version.readVersion(root), "9.8.7");
  assert.deepEqual(version.checkVersions(root), []);
  const after = snapshot(root);
  for (const file of Object.keys(before)) {
    const oldLines = before[file].split("\n");
    const newLines = after[file].split("\n");
    assert.equal(newLines.length, oldLines.length, file);
    oldLines.forEach((oldLine, index) => {
      if (oldLine === newLines[index]) return;
      const expected =
        oldLine === "## [Unreleased]"
          ? "## [9.8.7] - 2027-01-02"
          : oldLine.replaceAll(current, "9.8.7");
      assert.equal(newLines[index], expected, `${file}:${index + 1}`);
    });
  }
  assert.ok(after["CHANGELOG.md"].includes(`## [${current}] - 2026-12-08`), "older section kept");
  assert.ok(changed.includes("CHANGELOG.md") && changed.includes("Cargo.toml"), changed.join());
});

test("set keeps an existing section for the new version instead of a second one", () => {
  const { root, current } = scratchRepo();
  editFile(root, "CHANGELOG.md", (text) =>
    text.replace("## [Unreleased]", "## [9.8.7] - 2027-01-02"),
  );
  version.setVersion(root, "9.8.7", "2027-03-04");
  const text = fs.readFileSync(path.join(root, "CHANGELOG.md"), "utf8");
  assert.equal(text.match(/^## \[9\.8\.7\]/gm).length, 1);
  assert.ok(text.includes("## [9.8.7] - 2027-01-02"));
  assert.ok(text.includes(`## [${current}]`));
});

for (const bad of ["v1.2.3", "1.2", "1.2.3-rc.1", "1.2.3 ", "01.2.3"]) {
  test(`set refuses ${JSON.stringify(bad)} and writes nothing`, () => {
    const { root } = scratchRepo();
    const before = snapshot(root);
    assert.throws(() => version.setVersion(root, bad, "2027-01-02"), /X\.Y\.Z/);
    assert.deepEqual(snapshot(root), before);
  });
}

test("set refuses when CHANGELOG has nothing to release, and writes nothing", () => {
  const { root } = scratchRepo();
  editFile(root, "CHANGELOG.md", (text) => text.replace("## [Unreleased]", "## [0.0.8]"));
  const before = snapshot(root);
  assert.throws(() => version.setVersion(root, "9.8.7", "2027-01-02"), /CHANGELOG\.md/);
  assert.deepEqual(snapshot(root), before);
});

test("notes are the version's CHANGELOG section, without its heading or the next one", () => {
  const { root, current } = scratchRepo();
  const notes = version.releaseNotes(root, current);
  assert.equal(notes, "### A heading inside the release\n- **Fixed:** the thing.");
});

test("notes for a version with no section fail instead of printing nothing", () => {
  const { root } = scratchRepo();
  assert.throws(() => version.releaseNotes(root, "4.4.4"), /CHANGELOG\.md/);
});

test("the command line prints, checks and gives notes for the repository", () => {
  const run = (...args) => spawnSync(process.execPath, [SCRIPT, ...args], { encoding: "utf8" });
  const printed = run("print");
  assert.equal(printed.status, 0, printed.stderr);
  assert.equal(printed.stdout, `${version.readVersion(REPO)}\n`);

  const checked = run("check");
  assert.equal(checked.status, 0, checked.stderr);

  const notes = run("notes");
  assert.equal(notes.status, 0, notes.stderr);
  assert.ok(notes.stdout.trim().length > 0);

  const unknown = run("bump");
  assert.equal(unknown.status, 2);
  assert.match(unknown.stderr, /usage/);
});

test("the command line names every disagreeing place and fails", () => {
  const { root, current } = scratchRepo();
  editFile(root, "install.sh", (text) =>
    text.replace(`RECODE_VERSION=v${current}`, "RECODE_VERSION=v0.0.2"),
  );
  // The script checks the checkout it sits in, so a copy of it checks the scratch files.
  fs.mkdirSync(path.join(root, "scripts"), { recursive: true });
  fs.copyFileSync(SCRIPT, path.join(root, "scripts", "version.cjs"));
  const checked = spawnSync(process.execPath, [path.join(root, "scripts", "version.cjs"), "check"], {
    encoding: "utf8",
  });
  assert.equal(checked.status, 1);
  assert.match(checked.stderr, /^install\.sh:\d+: /m);
});
