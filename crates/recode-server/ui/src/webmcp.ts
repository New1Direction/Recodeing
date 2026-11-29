/**
 * Bidirectional Google WebMCP (`navigator.modelContext`) bridge powered by Effect 4.
 * Registers Recodeing's own Dashboard tools for external WebMCP browsers/agents and
 * provides typed invocation & inspection helpers for Recode Aside.
 */

import { Effect, Option, Schema } from "effect";

export const WebMcpToolViewSchema = Schema.Struct({
  name: Schema.String,
  description: Schema.String,
  source: Schema.String,
  readOnlyHint: Schema.Boolean,
  inputSchema: Schema.Record(Schema.String, Schema.Unknown),
});

export type WebMcpToolView = typeof WebMcpToolViewSchema.Type;

export interface DashboardHandlers {
  sendTask: (prompt: string) => Promise<unknown> | unknown;
  setPermissionMode: (mode: string) => Promise<unknown> | unknown;
  openCli: (tool: string, prompt?: string) => Promise<unknown> | unknown;
  asideNavigate: (url: string) => Promise<unknown> | unknown;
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

const SendTaskInputSchema = Schema.Struct({
  prompt: Schema.String,
});

const PermissionInputSchema = Schema.Struct({
  mode: Schema.Literals(["ask", "workspace", "free"]),
});

const OpenCliInputSchema = Schema.Struct({
  tool: Schema.Literals(["claude", "codex"]),
  prompt: Schema.optional(Schema.String),
});

const NavigateInputSchema = Schema.Struct({
  url: Schema.String,
});

const SwitchThemeInputSchema = Schema.Struct({
  theme_id: Schema.String,
});

const EmptyInputSchema = Schema.Struct({});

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
  return Effect.runSync(
    Effect.sync(() => {
      registeredTools.clear();
      const defs: InternalToolEntry[] = [
        {
          meta: {
            name: "recode.send_task",
            description: "Submit a coding prompt to the active Recodeing thread.",
            source: "dashboard",
            readOnlyHint: false,
            inputSchema: {
              type: "object",
              properties: { prompt: { type: "string", description: "Task prompt" } },
              required: ["prompt"],
            },
          },
          run: async (input) => {
            const parsed = Schema.decodeUnknownOption(SendTaskInputSchema)(input);
            if (Option.isNone(parsed)) throw new Error("Invalid `prompt` string.");
            return await handlers.sendTask(parsed.value.prompt);
          },
        },
        {
          meta: {
            name: "recode.set_permission_mode",
            description: "Switch execution permission tier (`ask`, `workspace`, or `free`).",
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
            const parsed = Schema.decodeUnknownOption(PermissionInputSchema)(input);
            if (Option.isNone(parsed)) throw new Error("`mode` must be `ask`, `workspace`, or `free`.");
            return await handlers.setPermissionMode(parsed.value.mode);
          },
        },
        {
          meta: {
            name: "recode.open_cli",
            description: "Open the embedded Claude Code or Codex CLI workspace.",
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
            const parsed = Schema.decodeUnknownOption(OpenCliInputSchema)(input);
            if (Option.isNone(parsed)) throw new Error("`tool` must be `claude` or `codex`.");
            return await handlers.openCli(parsed.value.tool, parsed.value.prompt);
          },
        },
        {
          meta: {
            name: "recode.aside_navigate",
            description: "Open and navigate Recode Aside Agent Browser to an http(s) URL.",
            source: "dashboard",
            readOnlyHint: false,
            inputSchema: {
              type: "object",
              properties: { url: { type: "string" } },
              required: ["url"],
            },
          },
          run: async (input) => {
            const parsed = Schema.decodeUnknownOption(NavigateInputSchema)(input);
            if (Option.isNone(parsed)) throw new Error("Invalid `url` string.");
            return await handlers.asideNavigate(parsed.value.url);
          },
        },
        {
          meta: {
            name: "recode.switch_theme",
            description: "Apply a built-in, BackdropKit animated scene, or Claude Code theme.",
            source: "dashboard",
            readOnlyHint: true,
            inputSchema: {
              type: "object",
              properties: { theme_id: { type: "string" } },
              required: ["theme_id"],
            },
          },
          run: async (input) => {
            const parsed = Schema.decodeUnknownOption(SwitchThemeInputSchema)(input);
            if (Option.isNone(parsed)) throw new Error("Invalid `theme_id` string.");
            return await handlers.switchTheme(parsed.value.theme_id);
          },
        },
        {
          meta: {
            name: "recode.review_changes",
            description: "Open the Review Changes modal to inspect diffs and checkpoints.",
            source: "dashboard",
            readOnlyHint: true,
            inputSchema: { type: "object", properties: {} },
          },
          run: async (input) => {
            Schema.decodeUnknownOption(EmptyInputSchema)(input);
            return await handlers.reviewChanges();
          },
        },
      ];

      for (const entry of defs) {
        registerToolEntry(entry);
      }
      return listDashboardTools();
    }),
  );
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
