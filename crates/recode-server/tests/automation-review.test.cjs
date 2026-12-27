// The click must refer to the displayed command, even if the list has changed.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboardScript } = require("./page_script.cjs");

test("Run now sends the displayed revision and refreshes a changed row without running again", async () => {
  const source = dashboardScript();
  const start = source.indexOf("function renderAutomationsUi()");
  const end = source.indexOf("async function markAutomationRunRead(", start);
  assert.ok(start > 0 && end > start);
  function element() {
    return {
      children: [], style: {},
      append(...nodes) { this.children.push(...nodes); },
      replaceChildren(...nodes) { this.children = nodes; },
      addEventListener(type, fn) { this[type] = fn; },
    };
  }
  const list = element();
  const ui = { "automations-list": list };
  const displayed = { id: "job", name: "Check", command: "echo first", run_revision: "first" };
  const next = { ...displayed, command: "echo next", run_revision: "next" };
  const sent = [];
  const messages = [];
  const fetch = async (url, init) => {
    sent.push([url, init.method, init.body && JSON.parse(init.body)]);
    if (init.method === "POST") {
      return { ok: false, status: 409, json: async () => ({ error: "automation_changed", message: "Review the updated command." }) };
    }
    return { ok: true, json: async () => ({ automations: [next] }) };
  };
  const render = new Function(
    "ui", "document", "apiHeaders", "safe", "fetch", "setBanner", "automationsData",
    source.slice(start, end) + "\nreturn renderAutomationsUi;",
  )(
    ui, { createElement: element }, () => ({}), String, fetch,
    (_, text) => messages.push(text), { automations: [displayed] },
  );
  render();
  const row = () => list.children[0].children;
  assert.equal(row()[0].children[1].textContent, "echo first");
  displayed.run_revision = "replaced";
  row()[1].children[0].click();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(sent, [
    ["/api/automations/job/run", "POST", { run_revision: "first" }],
    ["/api/automations", undefined, undefined],
  ]);
  assert.equal(row()[0].children[1].textContent, "echo next");
  assert.equal(messages.at(-1), "Review the updated command.");
});
