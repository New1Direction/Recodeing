// The toolbox Run button on a script the person has not trusted: the page shows the script's path
// and contents and runs it only after "Trust and run", sending the digest of what it showed.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { dashboardScript } = require("./page_script.cjs");

/** dashboard.js's runToolboxTool and showToolboxReview, against a fake document and fetch. */
function toolbox(responses) {
  const source = dashboardScript();
  const start = source.indexOf("async function runToolboxTool(");
  const end = source.indexOf("\n}\n", source.indexOf("function showToolboxReview(", start)) + 3;
  assert.ok(start > 0 && end > start, "the toolbox functions were not found");
  const element = (tag) => {
    const node = {
      tagName: tag.toUpperCase(),
      children: [],
      listeners: {},
      hidden: false,
      append(...nodes) {
        this.children.push(...nodes);
      },
      replaceChildren(...nodes) {
        this.children = nodes;
      },
      addEventListener(type, listener) {
        this.listeners[type] = listener;
      },
      set textContent(value) {
        this.text = String(value);
        this.children = [];
      },
      get textContent() {
        return (this.text ?? "") + this.children.map((child) => child.textContent).join("");
      },
    };
    return node;
  };
  const ui = { "toolbox-output": element("pre"), "toolbox-review": element("div") };
  ui["toolbox-review"].hidden = true;
  const sent = [];
  const fetch = async (url, init) => {
    sent.push({ url, body: JSON.parse(init.body) });
    const [status, body] = responses.shift();
    return { ok: status < 400, status, json: async () => body };
  };
  let reloaded = 0;
  const build = new Function(
    "document",
    "ui",
    "fetch",
    "apiHeaders",
    "safe",
    "loadToolbox",
    `${source.slice(start, end)}; return runToolboxTool;`,
  );
  const run = build(
    { createElement: element },
    ui,
    fetch,
    () => ({}),
    (value) => String(value ?? ""),
    () => {
      reloaded += 1;
    },
  );
  const find = (node, tag, text) => {
    if (node.tagName === tag && (text === undefined || node.textContent === text)) return node;
    for (const child of node.children || []) {
      const found = find(child, tag, text);
      if (found) return found;
    }
    return null;
  };
  return { run, ui, sent, find, reloads: () => reloaded };
}

const review = {
  error: "toolbox_untrusted",
  needs_trust: true,
  message: ".recode/toolbox/info.sh is not trusted as it is now, so it was not run.",
  file: ".recode/toolbox/info.sh",
  contents: "#!/bin/sh\necho hi\n",
  reviewable: true,
  script_digest: "d".repeat(64),
};

test("an untrusted script is shown with its path and contents, and nothing is run", async () => {
  const page = toolbox([[409, review]]);
  await page.run(".recode/toolbox/info.sh");
  const host = page.ui["toolbox-review"];
  assert.equal(host.hidden, false);
  assert.ok(page.find(host, "STRONG", ".recode/toolbox/info.sh"));
  assert.ok(page.find(host, "PRE", "#!/bin/sh\necho hi\n"));
  assert.equal(page.ui["toolbox-output"].hidden, true);
  assert.equal(page.sent.length, 1);
  assert.equal(page.sent[0].body.acknowledge_untrusted, undefined);
});

test("Trust and run sends the digest of the script that was shown", async () => {
  const page = toolbox([
    [409, review],
    [200, { ok: true, exit_code: 0, stdout: "hi", stderr: "" }],
  ]);
  await page.run(".recode/toolbox/info.sh");
  const trust = page.find(page.ui["toolbox-review"], "BUTTON", "Trust and run");
  trust.listeners.click();
  // The click starts the run without returning it; let it finish.
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(page.sent.length, 2);
  assert.equal(page.sent[1].body.acknowledge_untrusted, true);
  assert.equal(page.sent[1].body.script_digest, review.script_digest);
  assert.equal(page.ui["toolbox-output"].textContent, "hi");
  assert.equal(page.ui["toolbox-review"].hidden, true);
  assert.equal(page.reloads(), 1, "the list is reloaded to show the script as trusted");
});

test("a script that cannot be shown offers no button to trust it", async () => {
  const page = toolbox([[409, { ...review, reviewable: false, contents: null }]]);
  await page.run(".recode/toolbox/info.sh");
  assert.equal(page.find(page.ui["toolbox-review"], "BUTTON"), null);
});

test("the review says how long the script is", async () => {
  const page = toolbox([[409, { ...review, line_count: 2, byte_count: 18 }]]);
  await page.run(".recode/toolbox/info.sh");
  assert.ok(page.find(page.ui["toolbox-review"], "P", "2 lines, 18 bytes."));
});

test("a script with hidden text offers no button and points to the terminal", async () => {
  const page = toolbox([
    [
      409,
      {
        ...review,
        contents: "#!/bin/sh\n[REDACTED]",
        contents_hidden_text: true,
        reviewable: false,
        line_count: 4,
        byte_count: 60,
      },
    ],
  ]);
  await page.run(".recode/toolbox/info.sh");
  const host = page.ui["toolbox-review"];
  assert.equal(page.find(host, "BUTTON"), null);
  assert.ok(page.find(host, "PRE", "#!/bin/sh\n[REDACTED]"), "what can be shown is still shown");
  assert.match(host.textContent, /recode mcp project-trust/);
});
