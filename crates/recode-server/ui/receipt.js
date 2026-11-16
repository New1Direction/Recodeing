"use strict";

// This is an in-memory view of reported events, not a complete change audit.
class WorkReceipt {
  constructor() {
    this.current = null;
    this.last = null;
  }

  start() {
    this.current = {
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
      return null;
    }
    let item = this.current.tools.get(id);
    if (!item) {
      if (this.current.tools.size >= 64) {
        this.current.incomplete = true;
        return null;
      }
      item = { name: "Unknown tool", status: "proposed", paths: [] };
      this.current.tools.set(id, item);
    }
    if (typeof name === "string" && name && name.length <= 256)
      item.name = name;
    return item;
  }

  observe(event) {
    if (!event || typeof event !== "object") return this.last;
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
          ["write_file", "edit_file"].includes(event.name) &&
          typeof input.path === "string"
        )
          paths = [input.path];
        if (event.name === "patch_files" && Array.isArray(input.edits))
          paths = input.edits.map((entry) => entry && entry.path);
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
        } else if (item.status !== "blocked")
          item.status = block.is_error ? "reported_error" : "reported_success";
      }
    }
    if (event.type === "system" && event.subtype === "turn_failed") {
      current.status = "failed";
      current.reason =
        typeof event.error_code === "string" ? event.error_code : null;
      current.done = true;
      this.last = current;
    } else if (event.type === "system" && event.subtype === "turn_finished") {
      if (current.status !== "failed") {
        current.status =
          event.stop_reason === "cancelled" ? "cancelled" : "ended";
        current.reason =
          typeof event.stop_reason === "string" ? event.stop_reason : null;
      }
      current.done = true;
      this.last = current;
    } else if (
      event.type === "system" &&
      event.subtype === "idle" &&
      !current.done
    ) {
      current.status = "unknown";
      current.done = true;
      this.last = current;
    } else if (
      event.type === "dashboard" &&
      ["error", "closed"].includes(event.subtype) &&
      !current.done
    ) {
      current.status = "unknown";
      current.done = true;
      this.last = current;
    } else if (event.type === "result" && event.is_error === true) {
      current.status =
        event.subtype === "error_cancelled" ? "cancelled" : "failed";
      current.reason =
        typeof event.error_code === "string" ? event.error_code : null;
      current.done = true;
      this.last = current;
    }
    return this.last;
  }
}

if (typeof module !== "undefined" && module.exports)
  module.exports = { WorkReceipt };
else globalThis.WorkReceipt = WorkReceipt;
