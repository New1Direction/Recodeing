"use strict";

const VERIFY_CMD_MARKERS = [
  "cargo test",
  "cargo check",
  "cargo clippy",
  "cargo build",
  "pytest",
  "unittest",
  "npm test",
  "npm run test",
  "npm run lint",
  "npm run build",
  "pnpm test",
  "yarn test",
  "bun test",
  "vitest",
  "jest",
  "playwright",
  "cypress",
  "maestro",
  "rattle",
  "go test",
  "make test",
  "node --check",
  "tsc",
  "ruff",
  "eslint",
];

function isVerifyCmd(cmd) {
  if (typeof cmd !== "string") return false;
  const low = cmd.toLowerCase();
  return VERIFY_CMD_MARKERS.some((m) => low.includes(m));
}

// This is an in-memory view of reported events, not a complete change audit.
class WorkReceipt {
  constructor() {
    this.current = null;
    this.last = null;
    this._nextId = 1;
  }

  start() {
    this.current = {
      _id: this._nextId++,
      _ver: 1,
      status: "working",
      reason: null,
      tools: new Map(),
      incomplete: false,
      done: false,
    };
  }

  tool(id, name) {
    if (typeof id !== "string" || !id || id.length > 256) {
      this.current.incomplete = true;
      this.current._ver += 1;
      return null;
    }
    let item = this.current.tools.get(id);
    if (!item) {
      if (this.current.tools.size >= 64) {
        this.current.incomplete = true;
        this.current._ver += 1;
        return null;
      }
      item = { name: "Unknown tool", status: "proposed", paths: [] };
      this.current.tools.set(id, item);
      this.current._ver += 1;
    }
    if (typeof name === "string" && name && name.length <= 256 && item.name !== name) {
      item.name = name;
      this.current._ver += 1;
    }
    return item;
  }

  observe(event) {
    if (!event || typeof event !== "object") return this.last;
    if (
      event.type === "stream_event" ||
      event.type === "delta" ||
      event.type === "thinking_delta" ||
      event.type === "text_delta"
    ) {
      return this.last;
    }
    const content =
      event.message && Array.isArray(event.message.content)
        ? event.message.content
        : [];
    const userText =
      event.type === "user" &&
      content.some((block) => block && block.type === "text");
    if (userText && (!this.current || this.current.done)) this.start();
    if (!this.current) return this.last;
    const current = this.current;
    if (event.type === "assistant" && !current.done) {
      for (const block of content) {
        if (block && block.type === "tool_use") this.tool(block.id, block.name);
      }
    }
    if (
      event.type === "system" &&
      !current.done &&
      event.subtype === "tool_started"
    ) {
      const item = this.tool(event.tool_use_id, event.name);
      if (item) {
        item.status = "started";
        const input =
          event.input && typeof event.input === "object" ? event.input : {};
        let paths = [];
        if (
          ["write_file", "edit_file", "patch", "delete_file"].includes(
            event.name,
          ) &&
          typeof input.path === "string"
        )
          paths = [input.path];
        if (event.name === "patch" && Array.isArray(input.files))
          paths = paths.concat(
            input.files
              .map((entry) => entry && entry.path)
              .filter((p) => typeof p === "string"),
          );
        // A dry run only previews; it writes nothing.
        if (
          ["patch", "patch_files"].includes(event.name) &&
          Array.isArray(input.edits) &&
          input.dry_run !== true
        )
          paths = paths.concat(input.edits.map((entry) => entry && entry.path));
        if (event.name === "move_file") {
          paths = [input.from, input.to].filter((p) => typeof p === "string");
        }
        if (event.name === "checkpoint" && Array.isArray(input.paths)) {
          paths = input.paths.filter((p) => typeof p === "string");
        }
        if (
          ["execute_command", "vm_exec"].includes(event.name) &&
          typeof input.command === "string"
        ) {
          item.command = input.command;
          item.isVerification = isVerifyCmd(input.command);
        }
        if (
          paths.length > 8 ||
          paths.some(
            (path) => typeof path !== "string" || !path || path.length > 1024,
          )
        ) {
          current.incomplete = true;
        } else item.paths = paths;
      }
    }
    if (
      event.type === "system" &&
      !current.done &&
      event.subtype === "gate" &&
      event.verdict === "blocked"
    ) {
      const item = this.tool(event.tool_use_id, event.tool_name);
      if (item) item.status = "blocked";
    }
    if (event.type === "user" && !current.done) {
      for (const block of content) {
        if (!block || block.type !== "tool_result") continue;
        const item = this.tool(
          block.tool_use_id,
          event.tool && event.tool.name,
        );
        if (!item) continue;
        if (typeof block.is_error !== "boolean") {
          item.status = "unknown";
          current.incomplete = true;
        } else if (item.status === "blocked" && !block.is_error) {
          item.status = "unknown";
          current.incomplete = true;
        } else if (item.status !== "blocked") {
          item.status = block.is_error ? "reported_error" : "reported_success";
          // A patch that files were not read for comes back as a preview and writes nothing.
          if (
            ["patch", "patch_files"].includes(item.name) &&
            resultText(block.content).startsWith("No file contents were written.")
          )
            item.paths = [];
        }
      }
    }
    if (event.type === "system" && event.subtype === "turn_failed") {
      current.status = "failed";
      current.reason =
        typeof event.error_code === "string" ? event.error_code : null;
      current.done = true;
      current._ver += 1;
      this.last = current;
    } else if (event.type === "system" && event.subtype === "turn_finished") {
      if (current.status !== "failed") {
        current.status =
          event.stop_reason === "cancelled" ? "cancelled" : "ended";
        current.reason =
          typeof event.stop_reason === "string" ? event.stop_reason : null;
      }
      current.done = true;
      current._ver += 1;
      this.last = current;
    } else if (
      event.type === "system" &&
      event.subtype === "idle" &&
      !current.done
    ) {
      current.status = "unknown";
      current.done = true;
      current._ver += 1;
      this.last = current;
    } else if (
      event.type === "dashboard" &&
      ["error", "closed"].includes(event.subtype) &&
      !current.done
    ) {
      current.status = "unknown";
      current.done = true;
      current._ver += 1;
      this.last = current;
    } else if (event.type === "result" && event.is_error === true) {
      current.status =
        event.subtype === "error_cancelled" ? "cancelled" : "failed";
      current.reason =
        typeof event.error_code === "string" ? event.error_code : null;
      current.done = true;
      current._ver += 1;
      this.last = current;
    }
    return this.last;
  }

  /**
   * The page to offer after a turn: the first web page the turn wrote, or, when it wrote only
   * styles or scripts, the page offered last. Null for a turn that did not end, wrote no page
   * file, or wrote outside the project. The answer is always under /app-preview/.
   */
  previewTarget(receipt, projectRoot) {
    if (!receipt || !receipt.tools || receipt.status !== "ended") return null;
    const written = [];
    for (const item of receipt.tools.values()) {
      if (item.status !== "reported_success") continue;
      if (!["write_file", "edit_file", "patch", "patch_files"].includes(item.name)) continue;
      for (const p of item.paths || []) {
        const inProject = projectRelative(p, projectRoot);
        if (inProject) written.push(inProject);
      }
    }
    const page = written.find((p) => /\.html?$/i.test(p));
    if (page) {
      const rest = page === "index.html" ? "" : page.split("/").map(encodeURIComponent).join("/");
      this.lastPreview = `/app-preview/${rest}`;
      return this.lastPreview;
    }
    return written.some((p) => /\.(css|m?js)$/i.test(p)) ? this.lastPreview || null : null;
  }

  summarizeVerification(receipt) {
    const r = receipt || this.last || this.current;
    if (!r || !r.tools) {
      return {
        filesModified: [],
        checksPassed: 0,
        checksFailed: 0,
        blockedCount: 0,
        verifyCommands: [],
        incomplete: false,
        rlGrade: "unverified",
      };
    }
    const filesSet = new Set();
    const verifyCommands = [];
    let checksPassed = 0;
    let checksFailed = 0;
    let blockedCount = 0;
    let lastCheckPassed = null;
    for (const item of r.tools.values()) {
      if (item.status === "blocked") blockedCount += 1;
      if (
        ["write_file", "edit_file", "patch", "patch_files", "delete_file", "move_file"].includes(
          item.name,
        ) &&
        item.status === "reported_success"
      ) {
        for (const p of item.paths || []) {
          if (typeof p === "string" && p) filesSet.add(p);
        }
      }
      if (item.isVerification) {
        if (item.status === "reported_success") {
          checksPassed += 1;
          lastCheckPassed = true;
          if (item.command) verifyCommands.push({ command: item.command, ok: true });
        } else if (item.status === "reported_error") {
          checksFailed += 1;
          lastCheckPassed = false;
          if (item.command) verifyCommands.push({ command: item.command, ok: false });
        }
      }
    }
    const rlGrade =
      lastCheckPassed === true
        ? "verified_pass"
        : lastCheckPassed === false
          ? "verified_fail"
          : "unverified";
    return {
      filesModified: Array.from(filesSet),
      checksPassed,
      checksFailed,
      blockedCount,
      verifyCommands,
      incomplete: Boolean(r.incomplete),
      rlGrade,
    };
  }
}

function resultText(content) {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content
    .filter((part) => part && part.type === "text" && typeof part.text === "string")
    .map((part) => part.text)
    .join("");
}

/** `path` as the project's own relative path, or null: outside the project, climbing out of it
 *  with `..`, or inside a dot folder such as the agent's `.recode`. */
function projectRelative(path, projectRoot) {
  if (typeof path !== "string" || !path) return null;
  const root = String(projectRoot || "").replace(/\/+$/, "");
  let rel = path;
  if (rel.startsWith("/")) {
    if (!root || !rel.startsWith(`${root}/`)) return null;
    rel = rel.slice(root.length + 1);
  }
  rel = rel.replace(/^(\.\/)+/, "");
  const parts = rel.split("/");
  return parts.some((part) => !part || part.startsWith(".")) ? null : rel;
}

if (typeof module !== "undefined" && module.exports)
  module.exports = { WorkReceipt };
else globalThis.WorkReceipt = WorkReceipt;
