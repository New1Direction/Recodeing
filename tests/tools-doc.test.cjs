// Keeps the tool names in docs/TOOLS.md equal to the ones the code declares. A built-in tool is
// declared in Rust as `ToolSpec::builtin("name", ...)`. The test reads those names from
// crates/recode-tools/src and crates/recode-agent/src and compares them with the page. Nothing is
// built and nothing leaves the machine.
//
// Limits: it compares names only, so a section can still describe a tool wrongly. It reads the
// source as text: a name built at run time is not seen, and a fixture declared in a test module
// inside a file that is not a test file would be counted as a tool. Tools other crates declare
// (the Pressings tools, the server's worktree command) are not read. A name counts as on the page
// when it appears anywhere in backticks, in a section, a table or a sentence.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const ROOT = path.join(__dirname, "..");
const TOOLS_DOC = path.join("docs", "TOOLS.md");
const SOURCE_FOLDERS = [
  path.join("crates", "recode-tools", "src"),
  path.join("crates", "recode-agent", "src"),
];
const TEST_FOLDER = "tests";
const TEST_FILE_ENDING = "tests.rs";
// `ToolSpec::builtin(` and the name may be on different lines.
const DECLARATION = /ToolSpec::builtin\(\s*"([^"]+)"/g;
const SECTION_HEADING = /^### /;
const NAME_IN_BACKTICKS = /`([^`]+)`/g;

/** Every Rust file under `folder`, less test folders and files whose names end `tests.rs`. */
function rustSources(folder) {
  return fs.readdirSync(path.join(ROOT, folder), { withFileTypes: true }).flatMap((entry) => {
    const inner = path.join(folder, entry.name);
    if (entry.isDirectory()) return entry.name === TEST_FOLDER ? [] : rustSources(inner);
    const isSource = entry.name.endsWith(".rs") && !entry.name.endsWith(TEST_FILE_ENDING);
    return isSource ? [inner] : [];
  });
}

/** The names the code declares as built-in tools, sorted. */
function declaredTools() {
  const names = SOURCE_FOLDERS.flatMap(rustSources).flatMap((file) =>
    [...fs.readFileSync(path.join(ROOT, file), "utf8").matchAll(DECLARATION)].map((m) => m[1]),
  );
  return [...new Set(names)].sort();
}

/** The names in backticks on the page's `### ` headings, sorted. */
function sectionNames(page) {
  const names = page
    .split("\n")
    .filter((line) => SECTION_HEADING.test(line))
    .flatMap((line) => [...line.matchAll(NAME_IN_BACKTICKS)].map((m) => m[1]));
  return [...new Set(names)].sort();
}

const page = fs.readFileSync(path.join(ROOT, TOOLS_DOC), "utf8");
const declared = declaredTools();

test("the source declares built-in tools where this test looks for them", () => {
  assert.ok(
    declared.length > 0,
    `no ToolSpec::builtin("name" was found under ${SOURCE_FOLDERS.join(" or ")}; ` +
      "the declarations moved, so this test checks nothing until it is pointed at them",
  );
});

test("every tool section in the tool reference is a tool the code declares", () => {
  const extra = sectionNames(page).filter((name) => !declared.includes(name));

  assert.deepEqual(
    extra,
    [],
    `${TOOLS_DOC} has a "### " section for ${extra.length} name(s) no source declares: ` +
      `${extra.join(", ")}. Remove the section, or list the name under "Not built yet".`,
  );
});

test("every tool the code declares is named in the tool reference", () => {
  const missing = declared.filter((name) => !page.includes(`\`${name}\``));

  assert.deepEqual(
    missing,
    [],
    `${TOOLS_DOC} does not name ${missing.length} tool(s) the code declares: ` +
      `${missing.join(", ")}. Give each a section, or a row under "Built in, not described here yet".`,
  );
});
