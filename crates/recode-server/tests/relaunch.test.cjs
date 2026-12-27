// After an update the page waits for the next dashboard on the same port. The old one may take a while to end.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const read = (file) => fs.readFileSync(path.join(__dirname, "..", file), "utf8");

/** Runs the page's own wait on a clock of its own. The next dashboard answers from `ready` on, in milliseconds. */
async function waitFor(ready) {
  const page = read("ui/studio-hub.js");
  const start = page.indexOf("  const RELAUNCH_");
  const end = page.indexOf("  async function applyOneClickUpdate()");
  assert.ok(start > 0 && end > start, "the page waits in another way");
  let now = 0;
  const said = [];
  const window = { location: { reload: () => said.push("reload"), replace() {}, pathname: "/", search: "" } };
  const api = async () => {
    if (now < ready) throw new Error("no answer");
    return { current_version: "v2.0.0" };
  };
  const setTimeout = (next, wait) => {
    now += wait;
    next();
  };
  const make = new Function(
    "window", "api", "setTimeout", "token", "showUpdateToast",
    `${page.slice(start, end)}\nreturn waitForRelaunchedServerAndReload;`,
  );
  await make(window, api, setTimeout, () => "t", (text) => said.push(text))();
  return { said, waited: now };
}

test("the page waits for as long as the old dashboard may take to end", async () => {
  const [, seconds] = read("src/closing.rs").match(/pub const LONGEST_END: Duration = Duration::from_secs\((\d+)\);/);
  const { said } = await waitFor((Number(seconds) + 5) * 1000);
  assert.deepEqual(said, ["reload"]);
});

test("a dashboard that never comes back is said, and is not waited for without end", async () => {
  const { said, waited } = await waitFor(Infinity);
  assert.equal(said.length, 1);
  assert.match(said[0], /Reload this tab/);
  assert.ok(waited < 60_000, `${waited} ms`);
});
