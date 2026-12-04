// Speed: how long a person waits. Uphill runs this script 5 times and keeps each median.
//
// - cli-start: wall time of `recode --version` and `recode --help`, from spawn to exit. The floor
//   is the time to start any process, about a millisecond.
// - dashboard-ready: from spawning `recode dashboard` to the line with its private link, the
//   moment a person can open the page.
// - request-time: mean time to answer each request over 2000 requests on one kept-alive local
//   connection, measured by ApacheBench (`ab`, part of macOS): the page, its largest script and
//   stylesheet, and an API call with the token. Node's own HTTP client adds about 50 µs a request
//   on this Mac, more than the server takes, so the timing comes from ab, which adds about 10 µs.

import { spawnSync } from "node:child_process";
import { BINARY, buildRelease, emit, median, ns, quote, run, startDashboard } from "./lib.mjs";

const CLI_ROUNDS = 15;
const REQUESTS = 2000;
const PATHS = ["/", "/dashboard.js", "/dashboard.css", "/api/auth"];

function timeCommand(args) {
  const samples = [];
  for (let round = 0; round < CLI_ROUNDS; round++) {
    const started = process.hrtime.bigint();
    const result = spawnSync(BINARY, args, { stdio: "ignore" });
    samples.push(Number(process.hrtime.bigint() - started));
    if (result.status !== 0) throw new Error(`recode ${args.join(" ")} exited with ${result.status}`);
  }
  return median(samples);
}

/** Mean nanoseconds per request, as the page makes it: API calls carry the token as a bearer. */
function timeRequests(url, token) {
  const args = ["-q", "-k", "-n", String(REQUESTS), "-c", "1", "-H", "Accept-Encoding: gzip, deflate, br"];
  if (url.includes("/api/")) args.push("-H", `Authorization: Bearer ${token}`);
  let output;
  try {
    output = run("ab", [...args, url]).stdout;
  } catch (error) {
    throw new Error(`ApacheBench (ab) could not time ${new URL(url).pathname}: ${error.message.replace(token, "<token>")}`);
  }
  const mean = /Time per request:\s+([\d.]+) \[ms\] \(mean\)/.exec(output);
  const failed = Number(/Failed requests:\s+(\d+)/.exec(output)?.[1] ?? "1");
  const non2xx = Number(/Non-2xx responses:\s+(\d+)/.exec(output)?.[1] ?? "0");
  if (!mean || failed || non2xx) throw new Error(`ab: ${new URL(url).pathname} had ${failed} failed and ${non2xx} non-2xx responses`);
  return Number(mean[1]) * 1e6;
}

buildRelease();
for (const args of [["--version"], ["--help"]]) {
  emit(`cli-start ${quote(`recode ${args.join(" ")}`)} ${ns(timeCommand(args))}`);
}

const dashboard = await startDashboard();
try {
  emit(`dashboard-ready ${ns(dashboard.readyNs)}`);
  for (const path of PATHS) emit(`request-time ${quote(path)} ${ns(timeRequests(`${dashboard.base}${path}`, dashboard.token))}`);
} finally {
  dashboard.stop();
}
