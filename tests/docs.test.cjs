// Checks that keep the docs in step with the code: every link between docs reaches a file and a
// heading that exist, and every command in the README's table of app slash commands is one the
// app knows. Nothing is built and nothing leaves the machine.
//
// Limits: anchors are matched with GitHub's heading rules (lower case, punctuation dropped,
// spaces to hyphens, -1, -2 for repeats) plus explicit <a name> and <a id>; a heading made by
// HTML is not seen. Links inside fenced code blocks and links to other sites are not checked.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const ROOT = path.join(__dirname, "..");

function docFiles() {
  const docs = fs
    .readdirSync(path.join(ROOT, "docs"))
    .filter((name) => name.endsWith(".md"))
    .map((name) => path.join(ROOT, "docs", name));
  const crates = fs
    .readdirSync(path.join(ROOT, "crates"))
    .map((name) => path.join(ROOT, "crates", name, "README.md"))
    .filter((file) => fs.existsSync(file));
  return [path.join(ROOT, "README.md"), ...docs, ...crates];
}

/** Each line outside fenced code blocks, with its 1-based number. */
function proseLines(text) {
  const out = [];
  let fenced = false;
  text.split("\n").forEach((line, index) => {
    if (line.startsWith("```")) {
      fenced = !fenced;
      return;
    }
    if (!fenced) out.push([index + 1, line]);
  });
  return out;
}

function slug(heading) {
  return heading
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{N}_\- ]/gu, "")
    .replace(/ /g, "-");
}

const anchorCache = new Map();
function anchorsOf(file) {
  if (anchorCache.has(file)) return anchorCache.get(file);
  const text = fs.readFileSync(file, "utf8");
  const anchors = new Set();
  const seen = new Map();
  for (const [, line] of proseLines(text)) {
    const heading = line.match(/^#{1,6}\s+(.*?)\s*#*\s*$/);
    if (!heading) continue;
    const base = slug(heading[1]);
    const count = seen.get(base) || 0;
    seen.set(base, count + 1);
    anchors.add(count === 0 ? base : `${base}-${count}`);
  }
  for (const match of text.matchAll(/<a\s+(?:name|id)="([^"]+)"/g)) anchors.add(match[1]);
  anchorCache.set(file, anchors);
  return anchors;
}

/** Every relative link in the docs that names a missing file or heading. */
function brokenLinks() {
  const broken = [];
  for (const file of docFiles()) {
    const shown = path.relative(ROOT, file);
    for (const [number, line] of proseLines(fs.readFileSync(file, "utf8"))) {
      for (const match of line.matchAll(/\]\(([^)\s]+)\)/g)) {
        const target = match[1];
        if (/^[a-z][a-z0-9+.-]*:/i.test(target)) continue;
        const [linked, anchor] = target.split("#");
        const destination = linked ? path.resolve(path.dirname(file), linked) : file;
        if (linked && !fs.existsSync(destination)) {
          broken.push(`${shown}:${number}: no file ${target}`);
        } else if (anchor && destination.endsWith(".md") && !anchorsOf(destination).has(anchor)) {
          broken.push(`${shown}:${number}: no heading for ${target}`);
        }
      }
    }
  }
  return broken;
}

test("every link between docs reaches a file and a heading that exist", () => {
  assert.deepEqual(brokenLinks(), []);
});

test("the anchor rules match GitHub's for the headings these docs use", () => {
  assert.equal(slug("Running a riff by name"), "running-a-riff-by-name");
  assert.equal(slug("Durable goals in containers (`recode imorb`, Linux and Docker)"),
    "durable-goals-in-containers-recode-imorb-linux-and-docker");
  assert.equal(slug("Two models at once (Opus 5.5 + Gemini 4 Neon)"),
    "two-models-at-once-opus-55--gemini-4-neon");
});

/** Names and aliases of the app's slash commands, from the source the app is built from. */
function appCommands() {
  const source = fs.readFileSync(
    path.join(ROOT, "crates", "recode-server", "ui", "src", "commands.ts"),
    "utf8",
  );
  const names = new Set([...source.matchAll(/name: "([a-z-]+)"/g)].map((m) => m[1]));
  for (const group of source.matchAll(/aliases: \[([^\]]*)\]/g)) {
    for (const alias of group[1].matchAll(/"([a-z-]+)"/g)) names.add(alias[1]);
  }
  return names;
}

test("every command in the README's table of app slash commands is one the app knows", () => {
  const readme = fs.readFileSync(path.join(ROOT, "README.md"), "utf8");
  const start = readme.indexOf("### Slash commands");
  assert.notEqual(start, -1, "the README has no Slash commands section");
  const table = readme.slice(start).split("\n").slice(1);
  const rows = table.slice(0, table.findIndex((line, i) => i > 2 && !line.startsWith("|")));
  const known = appCommands();
  const unknown = rows
    .map((row) => row.split("|")[1] || "")
    .flatMap((cell) => [...cell.matchAll(/`\/([a-z-]+)/g)].map((m) => m[1]))
    .filter((name) => !known.has(name));
  assert.ok(rows.length > 3, "the Slash commands table was not found");
  assert.deepEqual(unknown, []);
});

// Docs in docs/ that state no limits, each with why (AGENTS.md: every feature states its limits).
// One leaves this list when it gains a Limits heading or a `**Limits:**` paragraph, and the test
// fails until it does, so the list only shrinks.
const WITHOUT_LIMITS = new Map([
  ["NAMES.md", "the map of names and their status; each feature's doc states its limits"],
  ["EXPLAINED.md", "the overview of the ideas; each feature's doc states its limits"],
  ["MEMORY_AND_VAULT.md", "unfinished: a feature doc with no Limits yet"],
  ["SANDBOX.md", "unfinished: a feature doc with no Limits yet"],
  ["THEMES_AND_MODS.md", "unfinished: a feature doc with no Limits yet"],
]);

/** Whether a doc has a heading naming Limits, or a paragraph that starts `Limits:`. */
function statesLimits(text) {
  return proseLines(text).some(
    ([, line]) => /^#+ .*\bLimits\b/i.test(line) || /\*\*Limits:?\*\*|(^|\s)Limits:/.test(line),
  );
}

test("every doc in docs/ states its limits, or is listed with why it does not", () => {
  const names = fs.readdirSync(path.join(ROOT, "docs")).filter((name) => name.endsWith(".md"));
  const text = (name) => fs.readFileSync(path.join(ROOT, "docs", name), "utf8");
  const missing = names.filter((name) => !WITHOUT_LIMITS.has(name) && !statesLimits(text(name)));
  const stale = [...WITHOUT_LIMITS.keys()].filter(
    (name) => !names.includes(name) || statesLimits(text(name)),
  );
  assert.deepEqual(missing, [], "add a ## Limits section or a **Limits:** paragraph");
  assert.deepEqual(stale, [], "these now state limits or are gone: take them off WITHOUT_LIMITS");
});

test("a Limits heading or paragraph counts, and a word in passing does not", () => {
  assert.ok(statesLimits("# A\n\n## Limits\n\nNone known.\n"));
  assert.ok(statesLimits("Some text.\n\n**Limits:** only on macOS.\n"));
  assert.ok(!statesLimits("It stays within its limits.\n"));
  assert.ok(!statesLimits("```\n## Limits\n```\n"));
});
