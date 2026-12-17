/**
 * Typed `/` Slash Command Registry & Parser.
 * Compiled to ../commands.js via scripts/build-ui.sh (`bun build`).
 * Zero innerHTML, zero eval, strict CSP compliant.
 */

export type SlashCommandCategory =
  | "permissions"
  | "agents"
  | "browser"
  | "workspace"
  | "session";

export type PermissionTier = "ask" | "dev" | "workspace" | "full_auto" | "free";

export interface SlashCommandDef {
  readonly name: string;
  readonly aliases: readonly string[];
  readonly usage: string;
  readonly description: string;
  readonly category: SlashCommandCategory;
  readonly argHint: string;
}

export type ParsedCommand =
  | {
      readonly kind: "command";
      readonly name: string;
      readonly args: string;
      readonly raw: string;
    }
  | {
      readonly kind: "prompt";
      readonly text: string;
    };

export interface RecodeCommandsApi {
  readonly commands: readonly SlashCommandDef[];
  parseInput(input: string): ParsedCommand;
  suggest(input: string, limit?: number): readonly SlashCommandDef[];
  normalizePermissionTier(arg: string): PermissionTier | null;
}

declare global {
  interface Window {
    RecodeCommands?: RecodeCommandsApi;
  }
  var RecodeCommands: RecodeCommandsApi | undefined;
}

const RAW_COMMANDS: readonly SlashCommandDef[] = [
  {
    name: "perm",
    aliases: ["permissions", "gate"],
    usage: "/perm <ask|dev|workspace|full-auto|full>",
    description:
      "Switch permission tier (Ask, Dev Allowlist, Workspace Auto, Full Auto, or Full Access)",
    category: "permissions",
    argHint: "ask | dev | workspace | full-auto | full",
  },
  {
    name: "claude",
    aliases: [],
    usage: "/claude [prompt]",
    description: "Open embedded Claude Code CLI workspace (optional prompt)",
    category: "agents",
    argHint: "[prompt]",
  },
  {
    name: "codex",
    aliases: [],
    usage: "/codex [prompt]",
    description: "Open embedded Codex CLI workspace (optional prompt)",
    category: "agents",
    argHint: "[prompt]",
  },
  {
    name: "pi",
    aliases: [],
    usage: "/pi [prompt]",
    description: "Open embedded Pi CLI workspace (optional prompt)",
    category: "agents",
    argHint: "[prompt]",
  },
  {
    name: "browser",
    aliases: ["field"],
    usage: "/browser [url]",
    description: "Open Field, the agent browser (optional URL)",
    category: "browser",
    argHint: "[url]",
  },
  {
    name: "webmcp",
    aliases: [],
    usage: "/webmcp",
    description: "Inspect or invoke WebMCP tools on the active page",
    category: "browser",
    argHint: "",
  },
  {
    name: "mode",
    aliases: ["orch"],
    usage: "/mode <quick|standard|thorough|plan|auto>",
    description: "Switch mode (Quick, Standard, Thorough, Plan, or Auto)",
    category: "agents",
    argHint: "quick | standard | thorough | plan | auto",
  },
  {
    name: "model",
    aliases: ["models"],
    usage: "/model",
    description: "Open Models, Subscriptions & Agent Mix modal",
    category: "agents",
    argHint: "",
  },
  {
    name: "pair",
    aliases: ["sota"],
    usage: "/pair [opus+neon|neon+opus]",
    description: "Activate or inspect SOTA cross-provider pairing (Opus 5.5 + Gemini 4 Neon)",
    category: "agents",
    argHint: "opus+neon | neon+opus",
  },
  {
    name: "theme",
    aliases: ["style"],
    usage: "/theme [name]",
    description: "Open Style drawer or apply a theme / pixel-art scene",
    category: "workspace",
    argHint: "[name]",
  },
  {
    name: "files",
    aliases: ["editor", "edit", "tree"],
    usage: "/files [path]",
    description: "Open Workspace File Explorer & Code Editor (optional file path)",
    category: "workspace",
    argHint: "[path]",
  },
  {
    name: "import",
    aliases: ["clone", "upload"],
    usage: "/import [owner/repo]",
    description: "Import a GitHub repository, local folder, or .zip into Browser OS",
    category: "workspace",
    argHint: "[owner/repo]",
  },
  {
    name: "changes",
    aliases: ["diff"],
    usage: "/changes",
    description: "Review modified workspace diffs and checkpoints",
    category: "workspace",
    argHint: "",
  },
  {
    name: "checkpoint",
    aliases: [],
    usage: "/checkpoint [note]",
    description: "Save a Git checkpoint snapshot before risky edits",
    category: "workspace",
    argHint: "[note]",
  },
  {
    name: "rewind",
    aliases: [],
    usage: "/rewind",
    description: "Rewind workspace to the latest saved checkpoint",
    category: "workspace",
    argHint: "",
  },
  {
    name: "sandbox",
    aliases: ["vm"],
    usage: "/sandbox [cmd]",
    description: "Open Linux VM sandbox or run a shell command inside it",
    category: "workspace",
    argHint: "[cmd]",
  },
  {
    name: "new",
    aliases: ["clear"],
    usage: "/new",
    description: "Start a fresh conversation thread",
    category: "session",
    argHint: "",
  },
  {
    name: "handoff",
    aliases: ["branch", "carry"],
    usage: "/handoff [next goal]",
    description: "Distill current thread context into a fresh clean thread",
    category: "session",
    argHint: "[next goal]",
  },
  {
    name: "catch-up",
    aliases: ["catchup"],
    usage: "/catch-up",
    description: "Recover verified project state (git, tests, swarms) and next move",
    category: "session",
    argHint: "",
  },
  {
    name: "vault",
    aliases: ["traces", "export-traces"],
    usage: "/vault [now|all|on|off]",
    description: "Open Trace Vault or immediately bundle redacted .zip traces for labs",
    category: "session",
    argHint: "[now | all | on | off]",
  },
  {
    name: "recall",
    aliases: ["memory", "mem"],
    usage: "/recall [query]",
    description: "Search Bitter-Lesson local Markdown memory logs with take#seq pointers",
    category: "session",
    argHint: "[query]",
  },
  {
    name: "oracle",
    aliases: ["reason"],
    usage: "/oracle <question>",
    description:
      "Run read-only deep reasoning & architectural review over the codebase",
    category: "agents",
    argHint: "<question>",
  },
  {
    name: "librarian",
    aliases: ["lib", "docs"],
    usage: "/librarian <query>",
    description:
      "Search project files, manifests, and docs in a separate read-only context",
    category: "agents",
    argHint: "<query>",
  },
  {
    name: "review",
    aliases: ["rev"],
    usage: "/review [path]",
    description:
      "Run structured diff review for bugs, safety risks, and quick fixes",
    category: "workspace",
    argHint: "[path]",
  },
  {
    name: "fork",
    aliases: [],
    usage: "/fork [note]",
    description:
      "Fork the current conversation into a fresh branch thread",
    category: "session",
    argHint: "[note]",
  },
  {
    name: "toolbox",
    aliases: ["rules", "skills"],
    usage: "/toolbox",
    description:
      "Open Agents -> Tools & Rules (AGENTS.md, glob rules, skills, toolbox scripts)",
    category: "workspace",
    argHint: "",
  },
  {
    name: "split",
    aliases: ["pane"],
    usage: "/split <files|field|rl|cli|sandbox|swarm|swarms|sessions|swap|off>",
    description: "Open, swap, or close a side-by-side split workspace tab",
    category: "workspace",
    argHint: "files | field | rl | cli | sandbox | swarms | off",
  },
  {
    name: "swarm",
    aliases: ["swarms"],
    usage: "/swarm [goal]",
    description:
      "Launch a multi-agent Swarm with shared board, roster & live graph beside Chat",
    category: "agents",
    argHint: "[goal]",
  },
  {
    name: "sidebar",
    aliases: ["layout", "focus"],
    usage: "/sidebar [left|right|focus|reset]",
    description:
      "Toggle sidebars, toggle distraction-free Focus Mode, or reset pane sizes",
    category: "workspace",
    argHint: "left | right | focus | reset",
  },
  {
    name: "rl",
    aliases: ["puffer", "gym"],
    usage: "/rl [warehouse_drones|snake|cartpole|grid_forager|train|stop|export]",
    description:
      "Open PufferLib RL Studio, start training, or export C environment",
    category: "agents",
    argHint: "[env | train | stop | export]",
  },
  {
    name: "protein",
    aliases: ["pareto", "tune"],
    usage: "/protein [sweep|apply|reset]",
    description:
      "Run Protein Pareto Bayesian harness sweep or apply best configuration",
    category: "agents",
    argHint: "[sweep | apply | reset]",
  },
  {
    name: "webgpu",
    aliases: ["gpu", "localbrain"],
    usage: "/webgpu [status|bench|load]",
    description:
      "Inspect WebGPU GPU adapter, run WGSL compute check, or load local model",
    category: "agents",
    argHint: "[status | bench | load]",
  },
  {
    name: "wasm",
    aliases: ["browseros"],
    usage: "/wasm [status|diff|checkpoint]",
    description:
      "Inspect recode-wasm runtime & OPFS browser workspace harness",
    category: "workspace",
    argHint: "[status | diff | checkpoint]",
  },
  {
    name: "export",
    aliases: ["zip", "download"],
    usage: "/export [md|html|zip]",
    description:
      "Export conversation as Markdown/HTML or download workspace .zip",
    category: "session",
    argHint: "md | html | zip",
  },
  {
    name: "thread",
    aliases: ["worktree", "wt"],
    usage: "/thread <prompt>",
    description: "Spawn a parallel agent thread in an isolated Git worktree",
    category: "agents",
    argHint: "<task prompt>",
  },
  {
    name: "hooks",
    aliases: ["rules"],
    usage: "/hooks",
    description: "Open lifecycle Hooks & tool permission rules editor",
    category: "permissions",
    argHint: "",
  },
  {
    name: "automations",
    aliases: ["cron", "inbox"],
    usage: "/automations",
    description: "Open scheduled background Automations & Inbox",
    category: "workspace",
    argHint: "",
  },
  {
    name: "pr",
    aliases: ["ci"],
    usage: "/pr",
    description: "Inspect GitHub PR status, CI checks & inline diff review",
    category: "workspace",
    argHint: "",
  },
  {
    name: "ralph",
    aliases: ["loop"],
    usage: "/ralph <goal> [--max N] | stop",
    description:
      "Run autonomous Ralph verification loop until checks pass (max N iterations)",
    category: "agents",
    argHint: "<goal> [--max 5] | stop",
  },
  {
    name: "critique",
    aliases: ["audit", "polish"],
    usage: "/critique [focus]",
    description:
      "Audit UI and code against DESIGN.md to catch visual slop and rough edges",
    category: "workspace",
    argHint: "[focus]",
  },
  {
    name: "graph",
    aliases: ["deps", "map"],
    usage: "/graph [query]",
    description:
      "Open the local codebase dependency knowledge graph in Files",
    category: "workspace",
    argHint: "[query]",
  },
  {
    name: "help",
    aliases: ["commands"],
    usage: "/help",
    description: "List slash commands, `!cmd` inline shell, `@file` & shortcuts",
    category: "session",
    argHint: "",
  },
];

const VALIDATED_COMMANDS: readonly SlashCommandDef[] = RAW_COMMANDS;

const ALIAS_MAP: ReadonlyMap<string, SlashCommandDef> = (() => {
  const map = new Map<string, SlashCommandDef>();
  for (const cmd of VALIDATED_COMMANDS) {
    map.set(cmd.name, cmd);
    for (const alias of cmd.aliases) {
      map.set(alias, cmd);
    }
  }
  return map;
})();

const VALID_PERMISSION_TIERS = new Set<PermissionTier>([
  "ask",
  "dev",
  "workspace",
  "full_auto",
  "free",
]);

export function normalizePermissionTier(rawArg: string): PermissionTier | null {
  const cleaned = rawArg.trim().toLowerCase();
  const mapped =
    cleaned === "full" || cleaned === "unrestricted" || cleaned === "yolo"
      ? "free"
      : cleaned === "full-auto" || cleaned === "full_auto" || cleaned === "sandbox-auto"
        ? "full_auto"
        : cleaned === "allowlist"
          ? "dev"
          : cleaned === "auto" || cleaned === "project"
            ? "workspace"
            : cleaned === "guarded"
              ? "ask"
              : cleaned;
  return VALID_PERMISSION_TIERS.has(mapped as PermissionTier)
    ? (mapped as PermissionTier)
    : null;
}

export function parseInput(input: string): ParsedCommand {
  const trimmed = input.trim();
  if (!trimmed.startsWith("/")) {
    return { kind: "prompt", text: input };
  }
  const match = /^\/([a-z0-9_-]+)(?:\s+([\s\S]*))?$/i.exec(trimmed);
  if (!match) {
    return { kind: "prompt", text: input };
  }
  const token = match[1].toLowerCase();
  const args = (match[2] ?? "").trim();
  const resolved = ALIAS_MAP.get(token);
  if (!resolved) {
    return { kind: "prompt", text: input };
  }
  return {
    kind: "command",
    name: resolved.name,
    args,
    raw: trimmed,
  };
}

export function suggest(input: string, limit = 8): readonly SlashCommandDef[] {
  const trimmed = input.trimStart();
  if (!trimmed.startsWith("/")) {
    return [];
  }
  const body = trimmed.slice(1);
  // Once the user hits space and starts typing arguments, narrow to exact matching command if known.
  const spaceIdx = body.search(/\s/);
  const token = (spaceIdx >= 0 ? body.slice(0, spaceIdx) : body).toLowerCase();

  if (!token) {
    return VALIDATED_COMMANDS.slice(0, limit);
  }

  if (spaceIdx >= 0) {
    const exact = ALIAS_MAP.get(token);
    return exact ? [exact] : [];
  }

  const prefixMatches: SlashCommandDef[] = [];
  const fuzzyMatches: SlashCommandDef[] = [];
  for (const cmd of VALIDATED_COMMANDS) {
    if (
      cmd.name.startsWith(token) ||
      cmd.aliases.some((alias) => alias.startsWith(token))
    ) {
      prefixMatches.push(cmd);
    } else if (
      cmd.name.includes(token) ||
      cmd.description.toLowerCase().includes(token)
    ) {
      fuzzyMatches.push(cmd);
    }
  }
  return [...prefixMatches, ...fuzzyMatches].slice(0, limit);
}

const recodeCommands: RecodeCommandsApi = {
  commands: VALIDATED_COMMANDS,
  parseInput,
  suggest,
  normalizePermissionTier,
};

globalThis.RecodeCommands = recodeCommands;
