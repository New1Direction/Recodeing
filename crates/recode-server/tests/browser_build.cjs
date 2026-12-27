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
];

/** The in-browser build with its real `recode-wasm`, and the page's requests to it. */
async function browserBuild(t) {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "recode-browser-"));
  t.after(() => fs.rmSync(folder, { recursive: true, force: true }));
  const wasm = (name) => pathToFileURL(path.join(__dirname, "../ui/wasm", name)).href;
  fs.mkdirSync(path.join(folder, "wasm"));
  fs.writeFileSync(path.join(folder, "package.json"), '{"type":"module"}');
  // The page would load the module over HTTP. Here it is read from its file.
  fs.writeFileSync(
    path.join(folder, "wasm/recode_wasm.js"),
    `import fs from "node:fs";
    const source = fs.readFileSync(new URL(${JSON.stringify(wasm("recode_wasm.js"))}), "utf8");
    const glue = await import("data:text/javascript," + encodeURIComponent(source));
    export default () => glue.default({ module_or_path: fs.readFileSync(new URL(${JSON.stringify(wasm("recode_wasm_bg.wasm"))})) });
    export const { ${wasmCalls.join(", ")} } = glue;`,
  );
  const fetch = async () => new Response("{}", { status: 404 });
  const location = { href: pathToFileURL(path.join(folder, "index.html")).href, search: "", protocol: "file:" };
  const window = { location, fetch, addEventListener() {} };
  const context = vm.createContext({
    window, navigator: {}, URL, URLSearchParams, Response, Request, TextEncoder, TextDecoder, console, setTimeout,
    // As if the build's toolbar were already on the page.
    document: { getElementById: () => ({}), readyState: "complete" },
  });
  vm.runInContext(ui("browser_os.js"), context, {
    importModuleDynamically: vm.constants.USE_MAIN_CONTEXT_DEFAULT_LOADER,
  });
  await context.RecodeBrowserOS.installStandaloneFetch();
  return async (route, body, method = "POST") => {
    const sent = body === undefined ? {} : { body: JSON.stringify(body) };
    const reply = await window.fetch(route, { method, ...sent });
    return { status: reply.status, ...(await reply.json()) };
  };
}

module.exports = { browserBuild };
