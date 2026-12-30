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
    usage: "/perm <ask|project|full>",
    description: "What the agent may do without asking you",
    category: "permissions",
    argHint: "ask | project | full",
  },
  {
    name: "claude",
    aliases: [],
    usage: "/claude [prompt]",
    description: "Run Claude Code here, in this folder",
    category: "agents",
    argHint: "[prompt]",
  },
  {
    name: "codex",
    aliases: [],
    usage: "/codex [prompt]",
    description: "Run Codex here, in this folder",
    category: "agents",
    argHint: "[prompt]",
  },
  {
    name: "pi",
    aliases: [],
    usage: "/pi [prompt]",
    description: "Run Pi here, in this folder",
    category: "agents",
    argHint: "[prompt]",
  },
  {
    name: "browser",
    aliases: ["field"],
    usage: "/browser [url]",
    description: "Open the browser that agents use",
    category: "browser",
    argHint: "[url]",
  },
  {
    name: "webmcp",
    aliases: [],
    usage: "/webmcp",
    description: "The tools that the open web page offers",
    category: "browser",
    argHint: "",
  },
  {
    name: "mode",
    aliases: ["orch"],
    usage: "/mode <quick|standard|thorough|plan|auto>",
    description: "How the agent works: from a quick answer to a thorough one",
    category: "agents",
    argHint: "quick | standard | thorough | plan | auto",
  },
  {
    name: "model",
    aliases: ["models"],
    usage: "/model",
    description: "Choose a model, or connect a plan or a key",
    category: "agents",
    argHint: "",
  },
  {
    name: "pair",
    aliases: ["sota"],
    usage: "/pair [opus+neon|neon+opus]",
    description: "Let Claude Opus and Gemini Neon work together",
    category: "agents",
    argHint: "opus+neon | neon+opus",
  },
  {
    name: "theme",
    aliases: ["style"],
    usage: "/theme [name]",
    description: "Change the look, or pick a theme by its name",
    category: "workspace",
    argHint: "[name]",
  },
  {
    name: "files",
    aliases: ["editor", "edit", "tree"],
    usage: "/files [path]",
    description: "Open the files, or one of them by its path",
    category: "workspace",
    argHint: "[path]",
  },
  {
    name: "import",
    aliases: ["clone", "upload"],
    usage: "/import [owner/repo]",
    description: "Bring in files from GitHub, a folder or a .zip",
    category: "workspace",
    argHint: "[owner/repo]",
  },
  {
    name: "changes",
    aliases: ["diff"],
    usage: "/changes",
    description: "What is different in your files",
    category: "workspace",
    argHint: "",
  },
  {
    name: "checkpoint",
    aliases: [],
    usage: "/checkpoint [note]",
    description: "Save the state of your files before a risky step",
    category: "workspace",
    argHint: "[note]",
  },
  {
    name: "rewind",
    aliases: [],
    usage: "/rewind",
    description: "Go back to the state that was saved last",
    category: "workspace",
    argHint: "",
  },
  {
    name: "sandbox",
    aliases: ["vm"],
    usage: "/sandbox [cmd]",
    description: "Run a command in a separate copy of your project",
    category: "workspace",
    argHint: "[cmd]",
  },
  {
    name: "new",
    aliases: ["clear"],
    usage: "/new",
    description: "Start a new chat",
    category: "session",
    argHint: "",
  },
  {
    name: "handoff",
    aliases: ["branch", "carry"],
    usage: "/handoff [next goal]",
    description: "Go on in a new chat, with a short summary of this one",
    category: "session",
    argHint: "[next goal]",
  },
  {
    name: "catch-up",
    aliases: ["catchup"],
    usage: "/catch-up",
    description: "Where the project stands, and what to do next",
    category: "session",
    argHint: "",
  },
  {
    name: "vault",
    aliases: ["traces", "export-traces"],
    usage: "/vault [now|all|on|off]",
    description: "Export your chats as a .zip, with the secrets taken out",
    category: "session",
    argHint: "[now | all | on | off]",
  },
  {
    name: "recall",
    aliases: ["memory", "mem"],
    usage: "/recall [query]",
    description: "Find what was said and decided in earlier chats",
    category: "session",
    argHint: "[query]",
  },
  {
    name: "oracle",
    aliases: ["reason"],
    usage: "/oracle <question>",
    description: "Get a second opinion that changes nothing",
    category: "agents",
    argHint: "<question>",
  },
  {
    name: "librarian",
    aliases: ["lib", "docs"],
    usage: "/librarian <query>",
    description: "Find something in the files and docs, and change nothing",
    category: "agents",
    argHint: "<query>",
  },
  {
    name: "review",
    aliases: ["rev"],
    usage: "/review [path]",
    description: "Check the changes for bugs and risks",
    category: "workspace",
    argHint: "[path]",
  },
  {
    name: "fork",
    aliases: [],
    usage: "/fork [note]",
    description: "Try another way in a copy of this chat",
    category: "session",
    argHint: "[note]",
  },
  {
    name: "toolbox",
    aliases: ["rules", "skills"],
    usage: "/toolbox",
    description: "The rules, skills and tools of this project",
    category: "workspace",
    argHint: "",
  },
  {
    name: "split",
    aliases: ["pane"],
    usage: "/split <files|field|cli|sandbox|swarms|sessions|swap|off>",
    description: "Put another screen beside the chat",
    category: "workspace",
    argHint: "files | field | cli | sandbox | swarms | off",
  },
  {
    name: "swarm",
    aliases: ["swarms"],
    usage: "/swarm [goal]",
    description: "Give one task to several agents",
    category: "agents",
    argHint: "[goal]",
  },
  {
    name: "sidebar",
    aliases: ["layout", "focus"],
    usage: "/sidebar [left|right|focus|reset]",
    description: "Show or hide the panels at the sides",
    category: "workspace",
    argHint: "left | right | focus | reset",
  },
  {
    name: "webgpu",
    aliases: ["gpu", "localbrain"],
    usage: "/webgpu [status|bench|load]",
    description: "Run a small model on the graphics chip of this computer",
    category: "agents",
    argHint: "[status | bench | load]",
  },
  {
    name: "wasm",
    aliases: ["browseros"],
    usage: "/wasm [status|diff|checkpoint]",
    description: "The version of Recodeing that runs in the browser alone",
    category: "workspace",
    argHint: "[status | diff | checkpoint]",
  },
  {
    name: "export",
    aliases: ["zip", "download"],
    usage: "/export [md|html|zip]",
    description: "Save this chat as Markdown or HTML, or the files as a .zip",
    category: "session",
    argHint: "md | html | zip",
  },
  {
    name: "thread",
    aliases: ["worktree", "wt"],
    usage: "/thread <prompt>",
    description: "Do a task in a separate copy of the project",
    category: "agents",
    argHint: "<task prompt>",
  },
  {
    name: "hooks",
    aliases: ["rules"],
    usage: "/hooks",
    description: "What runs before and after each step of the agent",
    category: "permissions",
    argHint: "",
  },
  {
    name: "automations",
    aliases: ["cron", "inbox"],
    usage: "/automations",
    description: "Jobs on a schedule, and what they found",
    category: "workspace",
    argHint: "",
  },
  {
    name: "pr",
    aliases: ["ci"],
    usage: "/pr",
    description: "The pull request of this branch: its checks and its review",
    category: "workspace",
    argHint: "",
  },
  {
    name: "ralph",
    aliases: ["loop"],
    usage: "/ralph <goal> [--max N] | stop",
    description: "Keep working until the checks pass",
    category: "agents",
    argHint: "<goal> [--max 5] | stop",
  },
  {
    name: "critique",
    aliases: ["audit", "polish"],
    usage: "/critique [focus]",
    description: "Check how the app looks against DESIGN.md",
    category: "workspace",
    argHint: "[focus]",
  },
  {
    name: "graph",
    aliases: ["deps", "map"],
    usage: "/graph [query]",
    description: "How the files depend on each other",
    category: "workspace",
    argHint: "[query]",
  },
  {
    name: "help",
    aliases: ["commands"],
    usage: "/help",
    description: "Every command, !command for the shell, @file and the keys",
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
