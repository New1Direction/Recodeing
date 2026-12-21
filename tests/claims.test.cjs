// Keeps the pages a stranger reads first (the README, the landing page and the docs hub) to what the
// repository can back up. Each rule names a claim that was once made there and why it does not
// hold. A rule leaves this file when the thing it names becomes true: the package is published,
// the figure is measured, the check is written. Nothing is built and nothing leaves the machine.
//
// Limits: this is a list of known claims, matched as text. It cannot tell that a new sentence is
// untrue, and it does not read the guides under docs/.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const ROOT = path.join(__dirname, "..");
const HEADLINE = "The frontier coding agent you actually own.";
const INSTALL_COMMAND =
  "curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh";
const FIRST_SCREEN_LINES = 30;

const PAGES = ["README.md", path.join("site", "index.html"), path.join("docs", "README.md")];
const read = (file) => fs.readFileSync(path.join(ROOT, file), "utf8");

/** Every [page:line, why] where a page matches one of the rules. */
function findings(rules) {
  const found = [];
  for (const page of PAGES) {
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
  [/(<|&lt;)\s?100\s?ms|sub-100ms/i, "no test times the jump to an editor"],
  [/60 FPS/i, "docs/WALLPAPERS.md says it has no frames-per-second figure"],
  [/in 60 seconds|2-minute/i, "no test times a first run"],
  [/44% fewer/i, "RESULTS_V2.md: its token figures are low by an amount the records cannot recover"],
];

// Ways to install that do not exist yet.
const UNPUBLISHED_INSTALLS = [
  [/npx recodeing/, "the npm package is not published (packages/recodeing/README.md)"],
  [/brew install/, "the Homebrew tap has no recode formula"],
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

test("the README's first screen holds the one sentence, the install command and one picture", () => {
  const firstScreen = read("README.md").split("\n").slice(0, FIRST_SCREEN_LINES).join("\n");

  assert.ok(firstScreen.includes(`**${HEADLINE}**`), "the sentence");
  assert.ok(firstScreen.includes(INSTALL_COMMAND), "the install command");
  assert.equal((firstScreen.match(/<img\b/g) || []).length, 1, "exactly one picture");
});

test("the README and the landing page state no speed that nothing measures", () => {
  assert.deepEqual(findings(UNMEASURED_SPEEDS), []);
});

test("the README and the landing page offer no way to install that does not exist", () => {
  assert.deepEqual(findings(UNPUBLISHED_INSTALLS), []);
});

test("the README and the landing page make no guarantee the code does not keep", () => {
  assert.deepEqual(findings(UNSUPPORTED_GUARANTEES), []);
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
