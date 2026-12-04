// Footprint: what a person downloads and installs. Every value is exact, so one run is enough.
//
// - first-load: bytes on the wire for the page and every script and stylesheet index.html loads,
//   compressed as the server sends them. The page loads all of them before it is usable.
// - page-file: the same bytes for each file, so the list names the heaviest first.
// - binary-size: bytes of the release binary, which carries the page and every crate.
// - dependencies: third-party crates the binary compiles. A tripwire with no target: the
//   baseline records it, so a new dependency shows in review.

import { get } from "node:http";
import { statSync } from "node:fs";
import { BINARY, BROWSER_HEADERS, buildRelease, emit, quote, run, startDashboard } from "./lib.mjs";

/** The response body's length in bytes as sent, before any decompression. */
function wireBytes(url) {
  return new Promise((resolve, reject) => {
    get(url, { headers: BROWSER_HEADERS }, (response) => {
      let bytes = 0;
      response.on("data", (chunk) => (bytes += chunk.length));
      response.on("end", () => (response.statusCode === 200 ? resolve(bytes) : reject(new Error(`${url}: HTTP ${response.statusCode}`))));
    }).on("error", reject);
  });
}

/** The page's own text, uncompressed, to read which files it loads. */
function pageText(base) {
  return new Promise((resolve, reject) => {
    get(`${base}/`, (response) => {
      let text = "";
      response.setEncoding("utf8");
      response.on("data", (chunk) => (text += chunk));
      response.on("end", () => resolve(text));
    }).on("error", reject);
  });
}

buildRelease();
const dashboard = await startDashboard();
try {
  const pageBytes = await wireBytes(`${dashboard.base}/`);
  const files = [...(await pageText(dashboard.base)).matchAll(/(?:src|href)="\/([\w.-]+\.(?:js|css))"/g)].map((match) => match[1]);
  let total = pageBytes;
  emit(`page-file index.html ${pageBytes}B`);
  for (const file of files) {
    const bytes = await wireBytes(`${dashboard.base}/${file}`);
    total += bytes;
    emit(`page-file ${quote(file)} ${bytes}B`);
  }
  emit(`first-load ${total}B`);
} finally {
  dashboard.stop();
}

emit(`binary-size ${statSync(BINARY).size}B`);

// `cargo tree` lists each package once with --prefix none and -e normal; the workspace's own
// crates are the ones with a path, so they are left out.
const tree = run("cargo", ["tree", "--locked", "-p", "recode", "-e", "normal", "--prefix", "none", "--format", "{p}"]).stdout;
const thirdParty = new Set(tree.split("\n").filter((line) => line && !line.includes("(/") && !line.includes("(*)")).map((line) => line.split(" ").slice(0, 2).join(" ")));
emit(`dependencies ${thirdParty.size}`);
