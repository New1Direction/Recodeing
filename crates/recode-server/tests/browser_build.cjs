"use strict";

// Runs the page's version without a server for tests: its built file, with its real `recode-wasm`.
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const vm = require("node:vm");
const { pathToFileURL } = require("node:url");

const ui = (name) => fs.readFileSync(path.join(__dirname, "../ui", name), "utf8");

const wasmCalls = [
  "ws_list_files", "ws_read_file", "ws_write_file", "ws_delete_file", "ws_checkpoint", "ws_rewind", "ws_diff_json",
  "ws_replace_workspace", "ws_edit_file", "ws_run_tool", "ws_commit", "ws_revert_file", "ws_revert_hunk",
];

/** The in-browser build with its real `recode-wasm`, and the page's requests to it. `page` is the whole page of
 *  `whole_page.cjs` to run it in; without one it runs alone. */
async function browserBuild(t, page = null) {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "recode-browser-"));
  t.after(() => fs.rmSync(folder, { recursive: true, force: true }));
  const wasm = (name) => pathToFileURL(path.join(__dirname, "../ui/wasm", name)).href;
  fs.mkdirSync(path.join(folder, "wasm"));
  fs.writeFileSync(path.join(folder, "package.json"), '{"type":"module"}');
  // The page would load the module over HTTP. Here it is read from its file, anew for every build: the files of the
  // project are in the module, and a test begins with those of the sample.
  fs.writeFileSync(
    path.join(folder, "wasm/recode_wasm.js"),
    `import fs from "node:fs";
    const source = fs.readFileSync(new URL(${JSON.stringify(wasm("recode_wasm.js"))}), "utf8");
    const glue = await import("data:text/javascript," + encodeURIComponent(source + "\\n// " + import.meta.url));
    export default () => glue.default({ module_or_path: fs.readFileSync(new URL(${JSON.stringify(wasm("recode_wasm_bg.wasm"))})) });
    export const { ${wasmCalls.join(", ")} } = glue;`,
  );
  const fetch = async () => new Response("{}", { status: 404 });
  const location = { href: pathToFileURL(path.join(folder, "index.html")).href, search: "", protocol: "file:" };
  const window = page ?? { location, fetch, addEventListener() {} };
  if (page) Object.assign(page, { Response, Request, Blob, fetch, location: { ...page.location, ...location } });
  const context = page ?? vm.createContext({
    window, navigator: {}, URL, URLSearchParams, Response, Request, Blob, TextEncoder, TextDecoder, console, setTimeout,
    // As if the button for the folder and the model were already on the page.
    document: { getElementById: () => ({}), readyState: "complete" },
  });
  vm.runInContext(ui("browser_os.js"), context, {
    importModuleDynamically: vm.constants.USE_MAIN_CONTEXT_DEFAULT_LOADER,
  });
  await context.RecodeBrowserOS.installStandaloneFetch();
  return async (route, body, method = "POST") => {
    const sent = body === undefined ? {} : { body: JSON.stringify(body) };
    const reply = await window.fetch(route, { method, ...sent });
    return { ...(await reply.json()), status: reply.status };
  };
}

module.exports = { browserBuild };
