/**
 * Bidirectional Google WebMCP (`navigator.modelContext`) bridge.
 * Registers Recodeing's own Dashboard tools for external WebMCP browsers/agents and
 * provides typed invocation & inspection helpers for Field, the agent browser.
 */

export interface WebMcpToolView {
  readonly name: string;
  readonly description: string;
  readonly source: string;
  readonly readOnlyHint: boolean;
  readonly inputSchema: Record<string, unknown>;
}

export interface DashboardHandlers {
  sendTask: (prompt: string) => Promise<unknown> | unknown;
  setPermissionMode: (mode: string) => Promise<unknown> | unknown;
  openCli: (tool: string, prompt?: string) => Promise<unknown> | unknown;
  fieldNavigate: (url: string) => Promise<unknown> | unknown;
  fieldAction?: (payload: Record<string, unknown>) => Promise<unknown> | unknown;
  fieldExtract?: () => Promise<unknown> | unknown;
  switchTheme: (themeId: string) => Promise<unknown> | unknown;
  reviewChanges: () => Promise<unknown> | unknown;
}

export interface RecodeWebMcpApi {
  readonly registered: boolean;
  registerDashboardTools(handlers: DashboardHandlers): readonly WebMcpToolView[];
  listDashboardTools(): readonly WebMcpToolView[];
  invokeDashboardTool(name: string, input?: Record<string, unknown>): Promise<unknown>;
}

interface NavigatorModelContext {
  registerTool?: (def: {
    name: string;
    description: string;
    inputSchema: Record<string, unknown>;
    annotations?: { readOnlyHint?: boolean };
    execute: (input: Record<string, unknown>) => Promise<unknown>;
  }) => void;
}

declare global {
  interface Window {
    RecodeWebMCP?: RecodeWebMcpApi;
  }
  var RecodeWebMCP: RecodeWebMcpApi | undefined;
}

const VALID_PERMISSION_MODES = new Set(["ask", "workspace", "free"]);
const VALID_CLI_TOOLS = new Set(["claude", "codex"]);

function isPlainRecord(val: unknown): val is Record<string, unknown> {
  return typeof val === "object" && val !== null && !Array.isArray(val);
}

interface InternalToolEntry {
  readonly meta: WebMcpToolView;
  readonly run: (input: Record<string, unknown>) => Promise<unknown>;
}

const registeredTools = new Map<string, InternalToolEntry>();
let nativeHookRegistered = false;

function registerToolEntry(entry: InternalToolEntry): void {
  registeredTools.set(entry.meta.name, entry);
  const nav = globalThis.navigator as Navigator & { modelContext?: NavigatorModelContext };
  if (nav && nav.modelContext && typeof nav.modelContext.registerTool === "function") {
    try {
      nav.modelContext.registerTool({
        name: entry.meta.name,
        description: entry.meta.description,
        inputSchema: entry.meta.inputSchema,
        annotations: { readOnlyHint: entry.meta.readOnlyHint },
        execute: entry.run,
      });
      nativeHookRegistered = true;
    } catch {
      // Some browser previews expose a partial navigator.modelContext object.
    }
  }
}

export function registerDashboardTools(handlers: DashboardHandlers): readonly WebMcpToolView[] {
  registeredTools.clear();
  const defs: InternalToolEntry[] = [
    {
      meta: {
        name: "recode.send_task",
        description: "Send a task to the chat that is open in Recodeing.",
        source: "dashboard",
        readOnlyHint: false,
        inputSchema: {
          type: "object",
          properties: { prompt: { type: "string", description: "The task" } },
          required: ["prompt"],
        },
      },
      run: async (input) => {
        if (!isPlainRecord(input) || typeof input.prompt !== "string") {
          throw new Error("Invalid `prompt` string.");
        }
        return await handlers.sendTask(input.prompt);
      },
    },
    {
      meta: {
        name: "recode.set_permission_mode",
        description: "Set what the agent may do without asking (`ask`, `workspace` or `free`).",
        source: "dashboard",
        readOnlyHint: false,
        inputSchema: {
          type: "object",
          properties: {
            mode: { type: "string", enum: ["ask", "workspace", "free"] },
          },
          required: ["mode"],
        },
      },
      run: async (input) => {
        if (!isPlainRecord(input) || typeof input.mode !== "string" || !VALID_PERMISSION_MODES.has(input.mode)) {
          throw new Error("`mode` must be `ask`, `workspace`, or `free`.");
        }
        return await handlers.setPermissionMode(input.mode);
      },
    },
    {
      meta: {
        name: "recode.open_cli",
        description: "Open Claude Code or Codex in the page, with a first prompt if one is given.",
        source: "dashboard",
        readOnlyHint: false,
        inputSchema: {
          type: "object",
          properties: {
            tool: { type: "string", enum: ["claude", "codex"] },
            prompt: { type: "string" },
          },
          required: ["tool"],
        },
      },
      run: async (input) => {
        if (
          !isPlainRecord(input) ||
          typeof input.tool !== "string" ||
          !VALID_CLI_TOOLS.has(input.tool) ||
          (input.prompt !== undefined && typeof input.prompt !== "string")
        ) {
          throw new Error("`tool` must be `claude` or `codex`.");
        }
        return await handlers.openCli(input.tool, input.prompt);
      },
    },
    {
      meta: {
        name: "recode.field_navigate",
        description: "Open Field, the dashboard's agent browser, at an http(s) URL.",
        source: "dashboard",
        readOnlyHint: false,
        inputSchema: {
          type: "object",
          properties: { url: { type: "string" } },
          required: ["url"],
        },
      },
      run: async (input) => {
        if (!isPlainRecord(input) || typeof input.url !== "string") {
          throw new Error("Invalid `url` string.");
        }
        return await handlers.fieldNavigate(input.url);
      },
    },
    {
      meta: {
        name: "recode.switch_theme",
        description: "Change the look of the page to a theme: one that comes with it, a moving background, or a Claude Code theme.",
        source: "dashboard",
        readOnlyHint: true,
        inputSchema: {
          type: "object",
          properties: { theme_id: { type: "string" } },
          required: ["theme_id"],
        },
      },
      run: async (input) => {
        if (!isPlainRecord(input) || typeof input.theme_id !== "string") {
          throw new Error("Invalid `theme_id` string.");
        }
        return await handlers.switchTheme(input.theme_id);
      },
    },
    {
      meta: {
        name: "recode.review_changes",
        description: "Open Changes, which shows what is different and the checkpoints.",
        source: "dashboard",
        readOnlyHint: true,
        inputSchema: { type: "object", properties: {} },
      },
      run: async () => await handlers.reviewChanges(),
    },
  ];

  if (handlers.fieldAction) {
    const runFieldAction = handlers.fieldAction;
    defs.push({
      meta: {
        name: "recode.field_action",
        description:
          "Act on the page open in Field (`click_ref`, `fill`, `select`, `press`, `wait_for`, `scroll`, `hover`, `snapshot`).",
        source: "dashboard",
        readOnlyHint: false,
        inputSchema: {
          type: "object",
          properties: {
            action: { type: "string" },
            ref: { type: "string" },
            selector: { type: "string" },
            value: { type: "string" },
            text: { type: "string" },
            key: { type: "string" },
            direction: { type: "string" },
          },
          required: ["action"],
        },
      },
      run: async (input) => {
        if (!isPlainRecord(input) || typeof input.action !== "string" || !input.action.trim()) {
          throw new Error("Invalid `action` string.");
        }
        return await runFieldAction(input);
      },
    });
  }

  if (handlers.fieldExtract) {
    const runExtract = handlers.fieldExtract;
    defs.push({
      meta: {
        name: "recode.field_extract",
        description: "Read the page that is open in Field: its headings, links, tables, forms and text.",
        source: "dashboard",
        readOnlyHint: true,
        inputSchema: { type: "object", properties: {} },
      },
      run: async () => await runExtract(),
    });
  }

  for (const entry of defs) {
    registerToolEntry(entry);
  }
  return listDashboardTools();
}

export function listDashboardTools(): readonly WebMcpToolView[] {
  return Array.from(registeredTools.values()).map((e) => e.meta);
}

export async function invokeDashboardTool(
  name: string,
  input: Record<string, unknown> = {},
): Promise<unknown> {
  const entry = registeredTools.get(name);
  if (!entry) {
    throw new Error(`Unknown dashboard WebMCP tool: ${name}`);
  }
  return await entry.run(input);
}

const recodeWebMcp: RecodeWebMcpApi = {
  get registered() {
    return nativeHookRegistered || registeredTools.size > 0;
  },
  registerDashboardTools,
  listDashboardTools,
  invokeDashboardTool,
};

globalThis.RecodeWebMCP = recodeWebMcp;
