// orbd agent loop: a minimal, first-party coding-agent loop (no framework).
//
//   load task + conversation  ->  call model with tool definitions  ->
//   parse + validate tool calls  ->  execute via the supervisor  ->
//   return structured results  ->  repeat, until the model stops calling
//   tools; then ask the supervisor to verify independently.
//
// This process holds no state and no credentials. Everything durable (the
// conversation, model calls, tool intents and results, budgets, approvals)
// lives in the Rust supervisor (`orbd host agentd`), which it reaches over a
// Unix socket. The loop can be killed at any point: on restart it reloads the
// conversation and continues. Model turns already answered are replayed from
// the journal, and tool calls already executed return their recorded result,
// so nothing is executed twice.

import { existsSync } from "node:fs";

const SOCK = process.env.ORBD_AGENTD_SOCK!;
const RUN = process.env.ORBD_RUN!;

export const SYSTEM_PROMPT = `You are an autonomous coding agent working inside an isolated sandbox that contains a git checkout of the project.

Work like a careful engineer:
- Explore with list_files and read_file before changing code.
- Change files only with edit_file. old_str must match the file exactly and occur exactly once; include enough surrounding context. To create a new file, pass an empty old_str.
- Run the project's tests with execute_command and fix failures. Commands run from the repository root with a time limit.
- Some builds need other machines (e.g. Swift/Xcode on macOS): use list_runners, then delegate_job. Its result comes from the runner, not from you.
- To run a web app for a human to preview, register_service with a command that listens on $PORT; it returns an authenticated Portal URL. Install dependencies with execute_command (network access is limited to an allowlist and audited).
- Follow the project instructions and load the matching task procedure with load_skill before working. Load only relevant skills. Use propose_improvement for shared rules; do not edit AGENTS.md or skills to promote your own conclusions. Explicitly requested skill generation or maintenance may edit that skill artifact.
- To understand why code exists or was changed, use find_related_changes, search_threads, get_decision_history and read_thread. Cite the real commit, thread or decision. If there is no recorded history, say so; never invent a reason.
- Some actions need human approval and may be denied: pushing (run exactly \`git push origin HEAD:<branch>\` as a standalone command), external effects (\`orb-effect <deploy|payment> '<json>'\`), and destructive commands (rm -r, git reset --hard, ...).
- When the task is complete, reply with a short summary and no tool calls. Your summary is not taken as proof: the supervisor independently re-runs the tests on your changes in a fresh sandbox, and tells you if they fail.`;

type Tool = { name: string; description: string; parameters: { type: "object"; properties: Record<string, any>; required: string[] } };

export const TOOLS: Tool[] = [
  {
    name: "load_skill",
    description: "Load a task playbook alias (bug-fix, feature, refactoring, perf, investigation, session-pickup, pause-safely), verification authoring procedure, or scoped project/user skill from the task index. Read SKILL.md first; use resource for a relative feature-map or reference file. Never executes skill scripts or MCP configuration.",
    parameters: { type: "object", properties: { name: { type: "string" }, resource: { type: "string" } }, required: ["name"] },
  },
  {
    name: "list_files",
    description: "List files and directories recursively under a path relative to the repository root (default: the root). Directories end with '/'. Large directories such as .git and node_modules are not descended into.",
    parameters: { type: "object", properties: { path: { type: "string", description: "Relative directory path. Optional." } }, required: [] },
  },
  {
    name: "read_file",
    description: "Read the contents of a file at a path relative to the repository root. Do not use this on directories.",
    parameters: { type: "object", properties: { path: { type: "string", description: "Relative file path." } }, required: ["path"] },
  },
  {
    name: "edit_file",
    description: "Edit a text file by replacing old_str with new_str. old_str must occur exactly once in the file. If the file does not exist and old_str is empty, the file is created with new_str as its content (parent directories are created).",
    parameters: {
      type: "object",
      properties: {
        path: { type: "string", description: "Relative file path." },
        old_str: { type: "string", description: "Exact text to replace; must match exactly once. Empty to create a new file." },
        new_str: { type: "string", description: "Replacement text." },
      },
      required: ["path", "old_str", "new_str"],
    },
  },
  {
    name: "execute_command",
    description: "Run a bash command in the repository root inside the sandbox and return exit code, stdout and stderr (bounded). Use it to run tests and builds.",
    parameters: {
      type: "object",
      properties: {
        command: { type: "string", description: "The bash command." },
        timeout_secs: { type: "number", description: "Optional time limit in seconds (capped by the run's limit)." },
      },
      required: ["command"],
    },
  },
  {
    name: "list_runners",
    description: "List the machines (runners) that can run delegated build/test jobs, with their OS, architecture, toolchains, supported operations and whether they are online.",
    parameters: { type: "object", properties: {}, required: [] },
  },
  {
    name: "search_threads",
    description: "Full-text search ImOrb's durable thread history (past agent work: messages, tool calls, diffs, test results, decisions, commits). Returns matches with provenance pointing to the authoritative event. Use this to find out whether something was done before and why.",
    parameters: { type: "object", properties: { query: { type: "string" }, limit: { type: "number" } }, required: ["query"] },
  },
  {
    name: "read_thread",
    description: "Read a thread by id. By default returns engine-neutral context (goal, status, verified decisions, changed files, commits). Pass full=true for the full event timeline.",
    parameters: { type: "object", properties: { thread_id: { type: "string" }, full: { type: "boolean" } }, required: ["thread_id"] },
  },
  {
    name: "find_related_changes",
    description: "Given a repository path or a commit sha, return the commits that touched it, the threads that produced them, and the decisions recorded in those threads. The core of answering \"why does this exist?\". Returns real evidence only; empty when there is no recorded history.",
    parameters: { type: "object", properties: { target: { type: "string", description: "A repo-relative path or a commit sha." }, limit: { type: "number" } }, required: ["target"] },
  },
  {
    name: "get_decision_history",
    description: "Return recorded decisions matching a query, or all decisions of a thread_id, with their rationale, evidence and whether they were independently verified. Never treat an unverified decision as an established rule.",
    parameters: { type: "object", properties: { query: { type: "string" }, thread_id: { type: "string" } }, required: [] },
  },
  {
    name: "register_service",
    description: "Register and start a long-running service (e.g. a dev server) inside this orb, then wait for it to become healthy. Returns an authenticated Portal URL so a human can preview the running application. The service keeps running while you continue editing. The command runs from cwd (relative to the repo root) and must listen on $PORT.",
    parameters: {
      type: "object",
      properties: {
        name: { type: "string", description: "Service name (lowercase, hyphens)." },
        command: { type: "string", description: "Shell command; must listen on $PORT." },
        port: { type: "number", description: "Fixed port the command listens on (bind 0.0.0.0)." },
        cwd: { type: "string", description: "Working directory relative to the repo root. Optional." },
        health: { type: "string", description: "HTTP path (2xx/3xx = ready). Optional." },
        env: { type: "object", description: "Extra environment variables. Optional." },
        restart: { type: "string", description: "always | on-failure | never. Optional." },
      },
      required: ["name", "command", "port"],
    },
  },
  {
    name: "propose_improvement",
    description: "Propose a change to shared engineering knowledge (a regression test, a rule in AGENTS.md, a skill, a script or a doc) for human review. It is recorded with this thread as evidence and is NOT applied: regression tests must pass verification and a human must approve before anything reaches the shared project. Use it when you learn something future agents should not have to rediscover.",
    parameters: {
      type: "object",
      properties: {
        kind: { type: "string", description: "regression_test | agents_rule | skill | script | doc" },
        path: { type: "string", description: "Repo-relative path (agents_rule: AGENTS.md; skill: .agents/skills/...; script: scripts/...; doc: docs/...)." },
        mode: { type: "string", description: "create | append | replace (relative to the committed version of the file)." },
        text: { type: "string", description: "The new file content (create/replace) or the text to append." },
        rationale: { type: "string", description: "Why, with the evidence from this thread." },
      },
      required: ["kind", "path", "mode", "text", "rationale"],
    },
  },
  {
    name: "service_status",
    description: "List the services registered for this orb with their state, port and health.",
    parameters: { type: "object", properties: {}, required: [] },
  },
  {
    name: "delegate_job",
    description: "Run an allowlisted build or test operation on a runner (e.g. a Mac for Swift/Xcode). The current working tree of this repository is sent as the source. Waits for the result and returns status, exit code, test counts, compiler diagnostics, a log tail and verified artifacts. Operations: swift_build {configuration?, product?}, swift_test {filter?}, xcodebuild_build/xcodebuild_test {project|workspace, scheme, configuration?}, bun_test {filter?}.",
    parameters: {
      type: "object",
      properties: {
        operation: { type: "string", description: "One of swift_build, swift_test, xcodebuild_build, xcodebuild_test, bun_test." },
        args: { type: "object", description: "Operation arguments (see description)." },
        runner: { type: "string", description: "Runner name or id. Optional; otherwise any capable runner." },
        timeout_secs: { type: "number", description: "Optional time limit in seconds." },
      },
      required: ["operation"],
    },
  },
];

/** Validate a model tool call against our schemas. Returns an error string or null. */
export function validateToolCall(tc: any): string | null {
  const tool = TOOLS.find((t) => t.name === tc?.function?.name);
  if (!tool) return `tool not found: ${tc?.function?.name}`;
  let args: any;
  try {
    args = JSON.parse(tc.function.arguments || "{}");
  } catch {
    return "arguments are not valid JSON";
  }
  if (typeof args !== "object" || args === null || Array.isArray(args)) return "arguments must be a JSON object";
  for (const r of tool.parameters.required) if (!(r in args)) return `missing required argument: ${r}`;
  for (const [k, v] of Object.entries(args)) {
    const spec = tool.parameters.properties[k];
    if (!spec) return `unknown argument: ${k}`;
    if (spec.type === "string" && typeof v !== "string") return `argument ${k} must be a string`;
    if (spec.type === "number" && typeof v !== "number") return `argument ${k} must be a number`;
    if (spec.type === "object" && (typeof v !== "object" || v === null || Array.isArray(v))) return `argument ${k} must be an object`;
  }
  return null;
}

function log(msg: string) {
  console.log(`${new Date().toISOString()} [loop ${RUN}] ${msg}`);
}

/** POST to the supervisor. Retries while the supervisor is down or restarting. */
async function api(path: string, body: unknown): Promise<any> {
  const until = Date.now() + 10 * 60 * 1000;
  let delay = 200;
  while (true) {
    try {
      const r = await fetch(`http://agentd${path}`, {
        method: "POST",
        unix: SOCK,
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      } as any);
      const j = await r.json();
      if (r.status >= 500) throw new Error(j.error ?? `HTTP ${r.status}`);
      return j;
    } catch (e) {
      // Never resend a potentially paid request on a transport error. The
      // supervisor journal decides whether it completed or requires an operator.
      if (path === "/v1/model") throw e;
      if (Date.now() > until) throw e;
      // Our supervisor's home is gone (deleted or moved): nothing to resume.
      if (!existsSync(SOCK) && Date.now() > until - 9 * 60 * 1000) throw e;
      log(`supervisor unavailable (${(e as Error).message}); retrying`);
      await Bun.sleep(delay);
      delay = Math.min(delay * 2, 2000);
    }
  }
}

/** Long-poll an idempotent endpoint until it reports a result. */
async function untilDone(path: string, body: unknown): Promise<any> {
  while (true) {
    const r = await api(path, body);
    if (!r.pending) return r;
    await Bun.sleep(200);
  }
}

export async function main() {
  log("start");
  while (true) {
    const st = await api("/v1/state", { run: RUN });
    if (st.state !== "Running") {
      log(`run is ${st.state}${st.reason ? ` (${st.reason})` : ""}; exiting`);
      return;
    }
    const msgs: any[] = st.messages;
    const last = msgs[msgs.length - 1];
    if (last?.role === "assistant" && last.tool_calls?.length) {
      const answered = new Set(msgs.filter((m) => m.role === "tool").map((m) => m.tool_call_id));
      const pending = last.tool_calls.filter((tc: any) => !answered.has(tc.id));
      if (pending.length > 0) {
        for (const tc of pending) {
          const problem = validateToolCall(tc);
          log(`tool ${tc.function?.name} ${tc.id}${problem ? ` (invalid: ${problem})` : ""}`);
          const r = await untilDone("/v1/tool", { run: RUN, call_id: tc.id, client_validation: problem });
          if (r.stop) break;
        }
        continue;
      }
    } else if (last?.role === "assistant") {
      log("final message; requesting independent verification");
      const r = await untilDone("/v1/finish", { run: RUN });
      log(`verification: ${r.status ?? r.stop}`);
      continue;
    }
    const request = {
      model: st.model,
      messages: [{ role: "system", content: SYSTEM_PROMPT }, ...msgs],
      tools: TOOLS.map((t) => ({ type: "function", function: t })),
      tool_choice: "auto",
      max_tokens: 4096,
    };
    const r = await untilDone("/v1/model", { run: RUN, turn: st.turn, request });
    if (r.error || r.stop) {
      log(`model stopped: ${r.stop ?? r.error}; no automatic paid retry`);
      return;
    }
    const calls = r.response?.choices?.[0]?.message?.tool_calls ?? [];
    log(`turn ${st.turn}: ${calls.length} tool call(s)${r.replayed ? " (replayed from journal)" : ""}`);
  }
}

if (import.meta.main) {
  main().catch((e) => {
    log(`fatal: ${e?.stack ?? e}`);
    process.exit(1);
  });
}
