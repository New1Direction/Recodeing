// ImOrb engine driver: runs the unmodified Claude Code CLI as an agent engine.
//
// Spawned by agentd instead of the first-party loop for `--engine claude-code`.
// It is a trusted host process, like the loop, and holds no provider key: only
// a per-run gateway token, which it hands to Claude Code as its API key. The
// gateway (in agentd) swaps in the host's Anthropic API key, journals every
// model call and enforces budgets.
//
// Claude Code runs with:
//   * a clean environment and its own HOME / CLAUDE_CONFIG_DIR under the run
//     directory, so no user login, settings, hooks, plugins or MCP servers of
//     the machine are loaded (and none of its credentials are visible);
//   * every built-in tool disabled (--tools "" plus --disallowedTools) and the
//     ImOrb MCP broker as its only MCP server (--strict-mcp-config);
//   * a session id recorded in agentd, so a restarted driver resumes the same
//     conversation (--resume) instead of starting over.
// None of this is relied on alone: the gateway refuses requests that offer any
// non-broker tool, and the broker executes only calls the gateway attested.

import { existsSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { randomUUID } from "node:crypto";

const SOCK = process.env.ORBD_AGENTD_SOCK!;
const RUN = process.env.ORBD_RUN!;
const RUNTIME = process.env.ORBD_RUNTIME!;
const DIR = process.env.ORBD_ENGINE_DIR!;
const GATEWAY = process.env.ORBD_ENGINE_GATEWAY!;
const TOKEN = process.env.ORBD_ENGINE_TOKEN!;
const CLAUDE = process.env.ORBD_CLAUDE_BIN || "claude";
const LOOP = join(RUNTIME, "agent-loop.ts");
const BUILTINS = ["Bash", "Edit", "Write", "Read", "Glob", "Grep", "MultiEdit", "NotebookEdit", "WebFetch", "WebSearch", "Task", "TodoWrite", "KillShell", "BashOutput", "Skill", "SlashCommand"];

function log(msg: string) {
  console.log(`${new Date().toISOString()} [engine ${RUN}] ${msg}`);
}

async function api(path: string, body: unknown): Promise<any> {
  const until = Date.now() + 10 * 60 * 1000;
  let delay = 200;
  while (true) {
    try {
      const r = await fetch(`http://agentd${path}`, { method: "POST", unix: SOCK, headers: { "content-type": "application/json" }, body: JSON.stringify(body) } as any);
      const j = await r.json();
      if (r.status >= 500) throw new Error(j.error ?? `HTTP ${r.status}`);
      return j;
    } catch (e) {
      if (Date.now() > until) throw e;
      if (!existsSync(SOCK) && Date.now() > until - 9 * 60 * 1000) throw e;
      log(`supervisor unavailable (${(e as Error).message}); retrying`);
      await Bun.sleep(delay);
      delay = Math.min(delay * 2, 2000);
    }
  }
}

async function untilDone(path: string, body: unknown): Promise<any> {
  while (true) {
    const r = await api(path, body);
    if (!r.pending) return r;
  }
}

const note = (message: string) => api("/v1/engine/event", { run: RUN, event: { type: "driver", message } });

function sessionExists(id: string): boolean {
  const root = join(DIR, "home", ".claude", "projects");
  if (!existsSync(root)) return false;
  for (const d of readdirSync(root)) {
    const p = join(root, d);
    if (statSync(p).isDirectory() && existsSync(join(p, `${id}.jsonl`))) return true;
  }
  return false;
}

/** Settle broker calls the engine may not have seen finish (driver restart). */
async function settleInflight(st: any): Promise<string | null> {
  const lines: string[] = [];
  for (const id of st.inflight ?? []) {
    const r = await untilDone("/v1/tool", { run: RUN, call_id: id, client_validation: null });
    if (r.stop) return null;
    const out = typeof r.output === "string" ? r.output : JSON.stringify(r.output);
    lines.push(`- ${id}: ${r.is_error ? "ERROR: " : ""}${out.slice(0, 1500)}`);
  }
  return lines.join("\n");
}

async function runEngine(st: any): Promise<"ok" | "stopped" | "failed" | string> {
  const msgs: any[] = st.messages;
  const last = msgs[msgs.length - 1];
  let session: string = st.engine_session;
  if (!session) session = (await api("/v1/engine/session", { run: RUN, session: randomUUID() })).session;
  const resume = sessionExists(session);
  let prompt: string;
  if (!resume) {
    prompt = msgs.filter((m) => m.role === "user").map((m) => m.content).join("\n\n");
    if (msgs.some((m) => m.role === "assistant")) prompt += "\n\n(The engine session was lost; earlier work may already be in the workspace. Check before redoing it.)";
  } else if (last?.role === "user") {
    prompt = last.content;
  } else {
    const settled = await settleInflight(st);
    if (settled === null) return "stopped";
    prompt = "The engine process was restarted. Re-check the workspace and continue the task.";
    if (settled) prompt += `\nThese tool calls completed while you were interrupted (do not repeat them blindly):\n${settled}`;
  }
  const mcp = join(DIR, "mcp.json");
  writeFileSync(mcp, JSON.stringify({ mcpServers: { imorb: { type: "stdio", command: "bun", args: [join(RUNTIME, "engine-broker.ts")],
    env: { ORBD_AGENTD_SOCK: SOCK, ORBD_RUN: RUN, ORBD_LOOP_TS: LOOP, PATH: process.env.PATH ?? "" } } } }));
  const { SYSTEM_PROMPT, TOOLS } = await import(LOOP);
  const system = `${SYSTEM_PROMPT}\n\nYour tools are provided by the ImOrb MCP server (names start with mcp__imorb__). You have no other tools; the repository is not on this machine, it is inside the sandbox those tools reach.`;
  const remainingTurns = Math.max(1, st.limits.max_turns - st.usage.turns);
  const args = [
    "-p", prompt, "--output-format", "stream-json", "--verbose", "--model", st.model,
    resume ? "--resume" : "--session-id", session,
    "--tools", "", "--disallowedTools", ...BUILTINS,
    "--strict-mcp-config", "--mcp-config", mcp, "--setting-sources", "",
    "--allowedTools", ...TOOLS.map((t: any) => `mcp__imorb__${t.name}`),
    "--permission-mode", "default", "--max-turns", String(remainingTurns), "--system-prompt", system,
  ];
  const home = join(DIR, "home");
  const env: Record<string, string> = {
    PATH: process.env.PATH ?? "/usr/local/bin:/usr/bin:/bin",
    HOME: home,
    CLAUDE_CONFIG_DIR: join(home, ".claude"),
    LANG: "C.UTF-8",
    ANTHROPIC_BASE_URL: GATEWAY,
    ANTHROPIC_API_KEY: TOKEN,
    ANTHROPIC_SMALL_FAST_MODEL: st.model,
    ANTHROPIC_DEFAULT_HAIKU_MODEL: st.model,
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
    DISABLE_TELEMETRY: "1",
    DISABLE_AUTOUPDATER: "1",
    DISABLE_ERROR_REPORTING: "1",
    DISABLE_NON_ESSENTIAL_MODEL_CALLS: "1",
    MCP_TIMEOUT: "30000",
    MCP_TOOL_TIMEOUT: String(24 * 3600 * 1000),
  };
  log(`${resume ? "resuming" : "starting"} claude session ${session} (${remainingTurns} turns left)`);
  let child;
  try {
    child = Bun.spawn([CLAUDE, ...args], { cwd: join(DIR, "work"), env, stdin: "ignore", stdout: "pipe", stderr: "pipe" });
  } catch (e) {
    return `claude-code engine unavailable: cannot start ${CLAUDE} (${(e as Error).message})`;
  }
  let result: any = null;
  let refused: string | null = null;
  const reader = (async () => {
    let buf = "";
    for await (const chunk of child.stdout as any) {
      buf += new TextDecoder().decode(chunk);
      let i;
      while ((i = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, i).trim();
        buf = buf.slice(i + 1);
        if (!line) continue;
        let e: any;
        try {
          e = JSON.parse(line);
        } catch {
          continue;
        }
        if (e.type === "system" && e.subtype === "init") {
          const broker = (e.mcp_servers ?? []).find((s: any) => s.name === "imorb");
          const foreign = (e.tools ?? []).filter((t: string) => !t.startsWith("mcp__imorb__"));
          if (broker?.status !== "connected") refused = `ImOrb broker not connected (${broker?.status ?? "missing"}); fail closed`;
          else if (foreign.length) refused = `engine exposes non-broker tools ${foreign.join(", ")}; fail closed`;
          if (refused) child.kill("SIGKILL");
        }
        if (e.type === "result") result = e;
        if (e.type === "system" || e.type === "result") await api("/v1/engine/event", { run: RUN, event: e });
      }
    }
  })();
  const errText = new Response(child.stderr as any).text();
  const code = await child.exited;
  await reader;
  const stderr = (await errText).slice(-2000);
  if (refused) return refused;
  if (result?.subtype === "success" && !result.is_error) return "ok";
  if (result?.subtype === "error_max_turns") return "budget exceeded: engine reached its turn limit";
  await note(`claude exited ${code}${result ? ` (${result.subtype})` : ""}: ${stderr}`);
  return "failed";
}

export async function main() {
  log("start");
  let failures = 0;
  while (true) {
    const st = await api("/v1/state", { run: RUN });
    if (st.state !== "Running") {
      log(`run is ${st.state}${st.reason ? ` (${st.reason})` : ""}; exiting`);
      return;
    }
    const msgs: any[] = st.messages;
    const last = msgs[msgs.length - 1];
    if (last?.role === "assistant" && !last.tool_calls?.length) {
      log("final message; requesting independent verification");
      const r = await untilDone("/v1/finish", { run: RUN });
      log(`verification: ${r.status ?? r.stop}`);
      continue;
    }
    const before = msgs.length;
    const r = await runEngine(st);
    if (r === "stopped") continue;
    if (r !== "ok" && r !== "failed") {
      log(r);
      await api("/v1/engine/fail", { run: RUN, reason: r });
      continue;
    }
    const after = (await api("/v1/state", { run: RUN })).messages.length;
    if (r === "failed" || after === before) {
      failures++;
      if (failures >= 3) {
        await api("/v1/engine/fail", { run: RUN, reason: "the engine exited three times without progress" });
        continue;
      }
      await Bun.sleep(Math.min(1000 * 2 ** failures, 15000));
    } else {
      failures = 0;
    }
  }
}

if (import.meta.main) {
  main().catch((e) => {
    log(`fatal: ${e?.stack ?? e}`);
    process.exit(1);
  });
}
