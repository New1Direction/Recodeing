// ImOrb MCP broker: the only tools an engine (Claude Code) has.
//
// A stdio MCP server spawned by the engine. It holds no credentials and runs
// nothing itself: each tools/call is bound by agentd to a tool call the model
// gateway recorded from the model's response (unattested calls are refused),
// then executed through the ordinary tool journal (classification, human
// approvals, exactly-once execution inside the orb). If agentd is unreachable
// the call fails; there is no local fallback.

const SOCK = process.env.ORBD_AGENTD_SOCK!;
const RUN = process.env.ORBD_RUN!;
const LOOP = process.env.ORBD_LOOP_TS ?? new URL("./agent-loop.ts", import.meta.url).pathname;
const { TOOLS, validateToolCall } = await import(LOOP);

function log(msg: string) {
  process.stderr.write(`${new Date().toISOString()} [broker ${RUN}] ${msg}\n`);
}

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
      if (Date.now() > until) throw e;
      log(`agentd unavailable (${(e as Error).message}); retrying`);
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

const text = (t: string, isError = false) => ({ content: [{ type: "text", text: t }], isError });

export async function callTool(name: string, args: any): Promise<any> {
  const problem = validateToolCall({ function: { name, arguments: JSON.stringify(args ?? {}) } });
  const bound = await api("/v1/engine/bind", { run: RUN, name, arguments: args ?? {} });
  if (bound.refused) {
    log(`refused unattested ${name}`);
    return text(`ERROR: ${bound.refused}`, true);
  }
  log(`tool ${name} -> ${bound.call_id}${problem ? ` (invalid: ${problem})` : ""}`);
  const r = await untilDone("/v1/tool", { run: RUN, call_id: bound.call_id, client_validation: problem });
  if (r.stop) return text(`ERROR: the run is ${r.stop}; no further tools will execute.`, true);
  const out = typeof r.output === "string" ? r.output : JSON.stringify(r.output);
  return text(r.is_error ? `ERROR: ${out}` : out, !!r.is_error);
}

async function handle(m: any) {
  const reply = (result: any) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: m.id, result }) + "\n");
  const fail = (code: number, message: string) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: m.id, error: { code, message } }) + "\n");
  switch (m.method) {
    case "initialize":
      return reply({ protocolVersion: m.params?.protocolVersion ?? "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "imorb", version: "1" } });
    case "tools/list":
      return reply({ tools: TOOLS.map((t: any) => ({ name: t.name, description: t.description, inputSchema: t.parameters })) });
    case "tools/call":
      try {
        return reply(await callTool(m.params?.name, m.params?.arguments));
      } catch (e) {
        return reply(text(`ERROR: ImOrb authority unavailable (${(e as Error).message}); nothing was executed.`, true));
      }
    case "ping":
      return reply({});
    default:
      if (m.id !== undefined) return fail(-32601, `method not found: ${m.method}`);
  }
}

if (import.meta.main) {
  let buf = "";
  process.stdin.on("data", (d) => {
    buf += d.toString();
    let i;
    while ((i = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, i).trim();
      buf = buf.slice(i + 1);
      if (!line) continue;
      let m: any;
      try {
        m = JSON.parse(line);
      } catch {
        continue;
      }
      handle(m);
    }
  });
  process.stdin.on("end", () => process.exit(0));
}
