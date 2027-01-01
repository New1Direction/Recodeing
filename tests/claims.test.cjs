// Keeps the pages a stranger reads first (the README, the landing page and the docs hub) and the
// guides in docs/ to what the repository can back up. Each rule names a claim that was once made
// there and why it does not hold. A rule leaves this file when the thing it names becomes true:
// the package is published, the figure is measured, the check is written. Nothing is built and
// nothing leaves the machine.
//
// Limits: this is a list of known claims, matched as text. It cannot tell that a new sentence is
// untrue. Of docs/ it reads the *.md guides directly in that folder: not its subfolders, not
// docs/explorer.html, not the pictures and diagrams, and not the guides in GUIDES_NOT_READ. The
// docs site's own pages (docs-site/) are not read. The recode bench check reads the three first
// pages only.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const ROOT = path.join(__dirname, "..");
const HEADLINE = "Give your coding agent a task and walk away.";
const INSTALL_COMMAND =
  "curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh";
const FIRST_SCREEN_LINES = 30;

const PAGES = ["README.md", path.join("site", "index.html"), path.join("docs", "README.md")];
const read = (file) => fs.readFileSync(path.join(ROOT, file), "utf8");

// Guides the rules do not read, each with why. Both say under their title that they are drafts.
// One leaves this list when no rule matches it any more, and the test fails until it does, so
// the list only shrinks.
const GUIDES_NOT_READ = new Map([
  ["LAUNCH_POSTS.md", "posts never sent, from when the product was an app builder with paid plans"],
  ["LAUNCH_CHECKLIST.md", "the checklist for those posts: it names the prices and installs"],
]);
const DRAFT_NOTE = "**This is a draft that was never sent.**";
const DRAFT_NOTE_WITHIN_LINES = 3;

/** The guides the rules read: every *.md directly in docs/, less the hub (a page) and drafts. */
function guides() {
  return fs
    .readdirSync(path.join(ROOT, "docs"))
    .filter((name) => name.endsWith(".md") && name !== "README.md" && !GUIDES_NOT_READ.has(name))
    .sort()
    .map((name) => path.join("docs", name));
}

/** Every [page:line, why] where a page or a guide matches one of the rules. */
function findings(rules, files = [...PAGES, ...guides()]) {
  const found = [];
  for (const page of files) {
    read(page)
      .split("\n")
      .forEach((line, index) => {
        for (const [pattern, why] of rules) {
          if (pattern.test(line)) found.push(`${page}:${index + 1}: ${why}`);
        }
      });
  }
  return found;
}

// Speeds stated with no timing test or recorded measurement behind them.
const UNMEASURED_SPEEDS = [
  [/(<|&lt;)\s?1\s?s\b|under a second/i, "no test times app start or the live preview"],
  [/\b0\s?ms\b/i, "no test times theme or preset switching"],
  [/2-second|in 2 seconds/i, "no test times phone pairing"],
  [/(<|&lt;|under)\s?100\s?ms|sub-100ms/i, "no test times the jump to an editor"],
  [/60 FPS/i, "docs/WALLPAPERS.md says it has no frames-per-second figure"],
  [/in 60 seconds|2-minute|5-minute cloud setup/i, "no test times a first run or a server setup"],
  [/44% fewer/i, "RESULTS_V2.md: its token figures are low by an amount the records cannot recover"],
  [/~\s?2\s?ms startup/i, ".agents/uphill/uphill.yaml: the command line's start measured 4.3 ms"],
  [/in 1 second\b/i, "no test times recode bench"],
];

// Ways to install that do not exist yet.
const UNPUBLISHED_INSTALLS = [
  [/npx recodeing/, "the npm package is not published (packages/recodeing/README.md)"],
  [/install\.ps1 \| iex/, "there is no Windows build; install.ps1 has not been run on Windows in CI"],
];

// Statements about safety and guarantees that the code does not support as written.
const UNSUPPORTED_GUARANTEES = [
  [
    /unsafe-denied|unsafe forbidden|forbid\(unsafe_code\)/i,
    "two crates opt out of the lint and native/ and engine/ are C and C++ (AGENTS.md, rule 1)",
  ],
  [
    /append-only receipt ledger|refuses mutation or deletion/i,
    "only messages, bounce points and walk-away events are append-only (recode-store schema.rs)",
  ],
  [/HMAC/, "the remote agent webhook compares a token in the URL; only Bots verify an HMAC"],
  [/bwrap/i, "bwrap is used nowhere; the Linux sandbox is Landlock and seccomp"],
  [/\$\d+\s?\/\s?(mo|seat)\b/, "nothing is for sale: no payment is set up and there are no terms"],
  [/free hosted builds/i, "the hosted trial has no model key, so it cannot build anything"],
];

// Tools docs/TOOLS.md once gave a section each, as if a model could call them. No source registers
// one. A name leaves this list when a ToolSpec with that name is offered to the model.
const UNBUILT_TOOLS = [
  "command_status",
  "stop_command",
  "inspect_media",
  "second_ear",
];

test("the README's first screen holds the one sentence, the install command and one picture", () => {
  const firstScreen = read("README.md").split("\n").slice(0, FIRST_SCREEN_LINES).join("\n");

  assert.ok(firstScreen.includes(`**${HEADLINE}**`), "the sentence");
  assert.ok(firstScreen.includes(INSTALL_COMMAND), "the install command");
  assert.equal((firstScreen.match(/<img\b/g) || []).length, 1, "exactly one picture");
});

test("no page or guide states a speed that nothing measures", () => {
  assert.deepEqual(findings(UNMEASURED_SPEEDS), []);
});

test("no page or guide offers a way to install that does not exist", () => {
  assert.deepEqual(findings(UNPUBLISHED_INSTALLS), []);
});

// The release workflow writes these lines under the notes of every release. They follow the same
// rule as the pages: an install is offered once it is published.
test("the release notes offer no npm or Homebrew install, which do not exist", () => {
  const workflow = read(path.join(".github", "workflows", "release.yml"));
  const footer = workflow.match(/<<'FOOTER'\n([\s\S]*?)\n *FOOTER\n/);

  assert.ok(footer, "release.yml writes the install lines between FOOTER marks");
  assert.match(footer[1], /install\.sh \| sh/);
  assert.doesNotMatch(footer[1], /npx recodeing|brew install/);
});

test("no page or guide makes a guarantee the code does not keep", () => {
  assert.deepEqual(findings(UNSUPPORTED_GUARANTEES), []);
});

test("the rules read the guides in docs/, and a guide they skip is a draft that says so", () => {
  const everyRule = [...UNMEASURED_SPEEDS, ...UNPUBLISHED_INSTALLS, ...UNSUPPORTED_GUARANTEES];

  assert.ok(guides().includes(path.join("docs", "TOOLS.md")), "the guides are read");
  for (const name of GUIDES_NOT_READ.keys()) {
    const file = path.join("docs", name);
    const top = read(file).split("\n").slice(0, DRAFT_NOTE_WITHIN_LINES).join("\n");

    assert.ok(top.includes(DRAFT_NOTE), `${file} says under its title that it is a draft`);
    assert.notDeepEqual(findings(everyRule, [file]), [], `${file}: take it off GUIDES_NOT_READ`);
  }
});

test("the tool reference gives no section to a tool that is not built", () => {
  const headings = read(path.join("docs", "TOOLS.md"))
    .split("\n")
    .filter((line) => /^#{1,6} /.test(line));
  const listed = UNBUILT_TOOLS.filter((name) =>
    headings.some((line) => line.includes(`\`${name}\``)),
  );

  assert.deepEqual(listed, []);
});

test("a number from recode bench is quoted only on a line that says it is simulated", () => {
  const BENCH_FIGURE = /\b(67\.5|69\.2|34\.1|83\.0|22\.6)\s?(%|pp)/;
  const unlabelled = [];
  for (const page of PAGES) {
    read(page)
      .split("\n")
      .forEach((line, index) => {
        if (BENCH_FIGURE.test(line) && !/simulat/i.test(line)) unlabelled.push(`${page}:${index + 1}`);
      });
  }

  assert.deepEqual(unlabelled, []);
});

test("the README names a published comparison only if the file it names exists", () => {
  const cited = [...read("README.md").matchAll(/\]\((RESULTS[^)#]*\.md)/g)].map((m) => m[1]);

  for (const file of cited) assert.ok(fs.existsSync(path.join(ROOT, file)), file);
});

// ---- The first things a new person sees after installing ------------------------------------
// The product is a coding agent. These three places still described the app builder it used to
// lead with, or a hosting service that was removed in 1.27.0.

test("where a page names the two models of --pair, they are the ones it starts", () => {
  const offers = fs.readFileSync(path.join(ROOT, "crates", "recode-llm", "src", "offers.rs"), "utf8");
  const pair = offers.match(/LEAD_PAIR: LeadPair = LeadPair \{\s*claude: "([^"]+)",[^}]*gemini: "([^"]+)"/);
  const label = (model) => offers.match(new RegExp(`"${model}",\\s*"([^"]+)"`))[1];
  const now = [label(pair[1]).replace("Claude ", ""), label(pair[2])];
  const diagrams = fs.readdirSync(path.join(ROOT, "docs", "assets")).filter((name) => name.endsWith(".svg"));
  const pages = ["README.md", "docs/explorer.html", ".agents/skills/swarm/SKILL.md", "docs-site/scripts/sync-content.mjs",
    ...diagrams.map((name) => `docs/assets/${name}`)];
  const older = [];
  let named = 0;
  for (const page of pages) {
    for (const [index, line] of fs.readFileSync(path.join(ROOT, page), "utf8").split("\n").entries()) {
      const names = line.match(/Opus \d+(\.\d+)?|Gemini \d+(\.\d+)? Neon/gi) ?? [];
      if (!/opus/i.test(line) || !/neon/i.test(line) || names.length === 0) continue;
      named += 1;
      if (names.some((name) => !now.some((one) => one.toLowerCase() === name.toLowerCase()))) older.push(`${page}:${index + 1}`);
    }
  }
  assert.deepEqual(older, [], `--pair starts ${now.join(" and ")}`);
  assert.ok(named > 5, "the pages name the pair");
});

test("recode --help opens by saying what the product is", () => {
  const about = read(path.join("crates", "recode", "src", "args.rs")).match(/\n    about = "([^"]+)",/);
  assert.ok(about, "args.rs sets the help text's first line");
  assert.equal(about[1], "An open-source coding agent you run on your own machine, with any model or AI plan");
});

test("the Mac app's starter project is a coding agent's, not an app builder's", () => {
  const swift = read(path.join("packaging", "macos", "RecodeingFirstOpen.swift"));
  assert.doesNotMatch(swift, /Builder|business app|Quotes|Inventory|Booking|recode-app-sdk/);
  assert.match(swift, /<title>Welcome to Recodeing<\/title>/);
  // It says the two things a new person can do next: ask in the chat, or open their own code.
  assert.match(swift, /in the chat/);
  assert.match(swift, /Open folder/);
});

test("the More menu does not offer the hosting that was removed", () => {
  const hub = read(path.join("crates", "recode-server", "ui", "studio-hub.js"));
  assert.doesNotMatch(hub, /Cloud RecodeDB|Deploy live public HTTPS URL/);
  assert.match(hub, /"Publish", "Put an app online with your own hosting account, or open a pull request"/);
});
