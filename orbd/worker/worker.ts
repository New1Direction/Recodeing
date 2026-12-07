// Persistent orb worker. Runs inside the Docker container, PID 2 under tini.
// It never talks to the supervisor directly: all coordination is through
// atomic renames in the bind-mounted spool (see src/spool.rs).
//
// Independence from the supervisor: the wall-clock deadline is enforced here,
// by SIGKILLing the job's whole process group. If this worker process dies,
// tini (PID 1) exits and Docker stops the container, killing the job too.
// Neither path needs the supervisor alive.
import { spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import {
  appendFileSync, closeSync, existsSync, fsyncSync, mkdirSync, openSync, readdirSync,
  readFileSync, renameSync, statSync, watch, writeFileSync,
} from "node:fs";

const SPOOL = process.env.SPOOL ?? "/spool";
const POLL_MS = Number(process.env.WORKER_POLL_MS ?? 1000);
const HEARTBEAT_MS = Number(process.env.WORKER_HEARTBEAT_MS ?? 1000);
const HEARTBEAT_PATH = existsSync("/run/orb") ? "/run/orb/heartbeat.json" : `${SPOOL}/worker/heartbeat.json`;
const USE_HEARTBEAT_FSYNC = !HEARTBEAT_PATH.startsWith("/run/orb");
const BOOT = randomBytes(8).toString("hex");
const JOB_TS = new URL("./job.ts", import.meta.url).pathname;
let busy: string | null = null;
let wakeInbox: (() => void) | null = null;

function atomicWrite(path: string, data: string, sync = true) {
  const tmp = `${path.substring(0, path.lastIndexOf("/"))}/.tmp-${randomBytes(6).toString("hex")}`;
  writeFileSync(tmp, data);
  if (sync) {
    const fd = openSync(tmp, "r");
    fsyncSync(fd);
    closeSync(fd);
  }
  renameSync(tmp, path);
}

function heartbeat() {
  atomicWrite(
    HEARTBEAT_PATH,
    JSON.stringify({ boot_id: BOOT, at: Date.now(), pid: process.pid, busy }),
    USE_HEARTBEAT_FSYNC,
  );
}

function log(msg: string) {
  appendFileSync(`${SPOOL}/worker/worker.log`, `${new Date().toISOString()} ${BOOT} ${msg}\n`);
}

function authorised(task: number, token: number): boolean {
  try {
    return readFileSync(`${SPOOL}/fence/${task}`, "utf8").trim() === String(token);
  } catch {
    return false;
  }
}

type Artifact = { name: string; sha256: string; size: number };

function publish(task: number, token: number, status: string, fields: Record<string, unknown>, fault?: string) {
  const body = JSON.stringify({
    task_id: task, fence_token: fault === "wrong_token" ? token + 1000 : token, boot_id: BOOT, status,
    exit_code: null, detail: null, artifacts: [], started_at: null, finished_at: Date.now(), ...fields,
  });
  let sha = createHash("sha256").update(body).digest("hex");
  if (fault === "bad_checksum") sha = sha.replace(/^./, sha[0] === "0" ? "1" : "0");
  let envelope = JSON.stringify({ body, sha256: sha });
  if (fault === "garbage") envelope = "\u0000ÿnot json at all";
  if (fault === "truncate") envelope = envelope.slice(0, Math.floor(envelope.length / 2));
  atomicWrite(`${SPOOL}/outbox/${task}-${token}.json`, envelope);
  log(`receipt task=${task} token=${token} status=${status}${fault ? ` fault=${fault}` : ""}`);
}

function collectArtifacts(dir: string): Artifact[] {
  const out: Artifact[] = [];
  for (const name of readdirSync(dir).sort()) {
    const bytes = readFileSync(`${dir}/${name}`);
    out.push({ name, sha256: createHash("sha256").update(bytes).digest("hex"), size: statSync(`${dir}/${name}`).size });
  }
  return out;
}

async function run(file: string) {
  const m = file.match(/^(\d+)-(\d+)\.json$/);
  if (!m) return;
  const task = Number(m[1]);
  const token = Number(m[2]);
  const claimed = `${SPOOL}/claimed/${task}-${token}@${BOOT}.json`;
  try {
    renameSync(`${SPOOL}/inbox/${file}`, claimed); // commit point; loses to a supervisor revoke
  } catch {
    return;
  }
  const job = JSON.parse(readFileSync(claimed, "utf8"));
  const fault: string | undefined = job.payload?.receipt_fault;
  busy = `${task}-${token}`;
  heartbeat();
  log(`claimed task=${task} token=${token}`);
  try {
    if (!authorised(task, token)) {
      return publish(task, token, "rejected", { detail: "fence token not authorised at start" });
    }
    const started = Date.now();
    const remaining = job.deadline_at - started;
    if (remaining <= 0) {
      return publish(task, token, "deadline_exceeded", { detail: "deadline passed before start" });
    }
    const staging = `${SPOOL}/staging/${task}/${token}`;
    mkdirSync(staging, { recursive: true });
    // No `timeout(1)` wrapper: busybox timeout forks a watcher that escapes the
    // process group and later SIGKILLs a PID that may have been reused.
    const child = spawn(process.execPath, [JOB_TS, claimed, staging], {
      detached: true, // own process group: deadline kills every descendant
      stdio: ["ignore", "pipe", "pipe"],
      // HOME must match setup and the independent verifier (the orb user's
      // home): toolchains and caches installed there must be visible to tools.
      env: { PATH: process.env.PATH, HOME: process.env.HOME, LANG: process.env.LANG ?? "C.UTF-8", WORKER_BOOT: BOOT, SPOOL, ORBD_EGRESS_FILE: process.env.ORBD_EGRESS_FILE },
    });
    let output = "";
    child.stdout.on("data", (d) => (output = (output + d).slice(-2000)));
    child.stderr.on("data", (d) => (output = (output + d).slice(-2000)));
    let deadlineHit = false;
    const timer = setTimeout(() => {
      deadlineHit = true;
      log(`deadline task=${task} token=${token}: killing process group ${child.pid}`);
      try { process.kill(-child.pid!, "SIGKILL"); } catch {}
    }, remaining);
    const code: number = await new Promise((res) => child.on("exit", (c, sig) => res(c ?? (sig ? 128 : 1))));
    clearTimeout(timer);
    if (code === 86) {
      log(`job requested worker crash task=${task}`);
      process.kill(process.pid, "SIGKILL");
    }
    if (deadlineHit || Date.now() > job.deadline_at) {
      return publish(task, token, "deadline_exceeded", { started_at: started, detail: "killed at wall-clock deadline", exit_code: code });
    }
    if (code !== 0) {
      return publish(task, token, "failed", { started_at: started, exit_code: code, detail: output });
    }
    const artifacts = collectArtifacts(staging);
    if (fault === "artifact_tamper" && artifacts.length > 0) {
      writeFileSync(`${staging}/${artifacts[0].name}`, "tampered after digest");
    }
    // Re-check: a token revoked while we ran may not publish a success.
    if (!authorised(task, token)) {
      return publish(task, token, "rejected", { started_at: started, detail: "fence token revoked during run" });
    }
    publish(task, token, "succeeded", { started_at: started, exit_code: 0, artifacts, detail: output }, fault);
  } finally {
    busy = null;
    heartbeat();
  }
}

mkdirSync(`${SPOOL}/worker`, { recursive: true });
heartbeat();
setInterval(heartbeat, HEARTBEAT_MS);
log(`boot pid=${process.pid}`);
appendFileSync(`${SPOOL}/worker/boots.log`, `${BOOT} ${Date.now()}\n`);

try {
  watch(`${SPOOL}/inbox`, () => {
    const wake = wakeInbox;
    wakeInbox = null;
    if (wake) wake();
  });
} catch {}

function waitInboxOrTimeout(ms: number): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      if (wakeInbox === done) wakeInbox = null;
      resolve();
    }, ms);
    const done = () => {
      clearTimeout(timer);
      resolve();
    };
    wakeInbox = done;
  });
}

while (true) {
  // Operator hold: keep heartbeating but take no new jobs.
  if (existsSync(`${SPOOL}/worker/hold`)) {
    await waitInboxOrTimeout(POLL_MS);
    continue;
  }
  const files = readdirSync(`${SPOOL}/inbox`).filter((f) => /^\d+-\d+\.json$/.test(f))
    .sort((a, b) => Number(a.split("-")[0]) - Number(b.split("-")[0]));
  if (files.length > 0) await run(files[0]);
  else await waitInboxOrTimeout(POLL_MS);
}
