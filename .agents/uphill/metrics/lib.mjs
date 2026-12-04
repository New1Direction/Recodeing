// Shared by the Uphill scripts: writing metric lines, running commands, and a dashboard started
// for a measurement. The dashboard runs on the mock provider, with HOME, RECODE_HOME and TMPDIR in
// a temporary folder, so a measurement never touches the real home, a real model or the network.

import { spawn, spawnSync } from "node:child_process";
import { appendFileSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export const ROOT = process.cwd();
export const BINARY = join(ROOT, "target", "release", "recode");
const READY_TIMEOUT_MS = 20_000;

/** Quotes an item or note for a metric line, escaping `"` and `\`. */
export function quote(text) {
  return `"${String(text).replace(/[\\"]/g, (char) => `\\${char}`)}"`;
}

/** Hides the dashboard's private token in text that may be shown, such as a failure's output. */
export function mask(text) {
  return String(text).replace(/#[0-9a-f]{16,}/g, "#<token>");
}

/** Headers a browser sends: WebKit asks for every encoding it reads. */
export const BROWSER_HEADERS = { "accept-encoding": "gzip, deflate, br" };

/** Appends one metric line to the file Uphill reads. */
export function emit(line) {
  const file = process.env.UPHILL_METRICS;
  if (!file) throw new Error("UPHILL_METRICS is not set: run this script through uphill");
  appendFileSync(file, `${line}\n`);
}

/** Runs a command to the end, failing the script when it fails. */
export function run(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: "utf8", maxBuffer: 256 * 1024 * 1024, ...options });
  if (result.error) throw result.error;
  if (result.status !== 0 && !options.allowFailure) {
    process.stderr.write(result.stderr || "");
    throw new Error(`${command} ${args.join(" ")} exited with ${result.status}`);
  }
  return result;
}

/** Builds the release binary the measurements use. Cargo does nothing when it is current. */
export function buildRelease() {
  run("cargo", ["build", "--release", "--locked", "-p", "recode", "--bin", "recode"], { stdio: ["ignore", "ignore", "inherit"] });
}

export function median(values) {
  const sorted = [...values].sort((left, right) => left - right);
  return sorted[Math.floor(sorted.length / 2)];
}

/** Nanoseconds as a metric value. */
export const ns = (value) => `${Math.round(value)}ns`;

/**
 * Starts `recode dashboard` on the mock provider in a temporary home. Resolves with its base URL,
 * token, the nanoseconds it took to print its link, and `stop()`.
 */
export function startDashboard() {
  const home = mkdtempSync(join(tmpdir(), "uphill-recode-"));
  const project = join(home, "project");
  run("mkdir", ["-p", project, join(home, "state"), join(home, "tmp")]);
  writeFileSync(join(project, "README.md"), "A project for Uphill's measurements.\n");
  const env = { ...process.env, HOME: home, RECODE_HOME: join(home, "state"), TMPDIR: join(home, "tmp") };
  delete env.RECODE_UI_DIR; // measure the page built into the binary
  const started = process.hrtime.bigint();
  const child = spawn(BINARY, ["dashboard", "--project", project, "--mock", join(ROOT, "examples", "mock-code-eval.json")], { env, stdio: ["ignore", "pipe", "pipe"] });
  const stop = () => {
    if (child.exitCode === null) child.kill("SIGTERM");
    rmSync(home, { recursive: true, force: true });
  };
  process.once("exit", stop);
  return new Promise((resolve, reject) => {
    let output = "";
    const timer = setTimeout(() => {
      stop();
      reject(new Error(`the dashboard printed no link within ${READY_TIMEOUT_MS} ms:\n${mask(output)}`));
    }, READY_TIMEOUT_MS);
    const onData = (chunk) => {
      output += chunk;
      const link = /(http:\/\/127\.0\.0\.1:\d+)\/#([0-9a-f]+)/.exec(output);
      if (!link) return;
      clearTimeout(timer);
      child.stdout.off("data", onData);
      resolve({ base: link[1], token: link[2], readyNs: Number(process.hrtime.bigint() - started), stop });
    };
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", onData);
    child.stderr.on("data", (chunk) => (output += chunk));
    child.on("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`the dashboard exited with ${code} before it was ready:\n${mask(output)}`));
    });
  });
}
