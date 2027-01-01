/* The debugger in words: what an event is called, how it went, and what a number says. No page is needed for it. */
(function (root, factory) {
  if (typeof module === "object" && module.exports) module.exports = factory();
  else root.RecodeDebuggerWords = factory();
})(typeof self !== "undefined" ? self : this, function () {
  "use strict";

  /** How something went, and the tone of its tag. */
  const STATES = {
    open: ["Running", "run"],
    done: ["Done", ""],
    failed: ["Failed", "bad"],
    refused: ["Refused", "wait"],
    stopped: ["Stopped", "wait"],
    unknown: ["No result", "bad"],
  };

  /** The sorts of events, as the filter offers them. */
  const KINDS = {
    message: "Messages",
    turn: "Turns",
    request: "Model requests",
    tool: "Tool calls",
    ask: "Questions and approvals",
    command: "Commands",
    helper: "Helpers",
    files: "File changes",
    cut: "Shortened conversation",
    pause: "Pauses",
    begin: "Starts of Recodeing",
    gap: "Not recorded",
  };

  const MESSAGES = {
    normal: "You",
    line_up: "You",
    punch_in: "You, while it worked",
    unfinished_reply: "Unfinished answer",
    bounce_summary: "Summary of what came before",
    harness: "Note from Recodeing",
    pedal: "Automatic message",
    helper_report: "Report of a helper",
    tool_results: "Results",
  };

  const PLACES = {
    sandbox: "in the sandbox",
    online: "in the sandbox, with network",
    outside: "outside the sandbox",
  };

  /** What a helper does, after its number. */
  const HELPERS = { code: "", tests: " for tests", review: " for a review", edit: " that edits" };

  const GUIDANCE = [["[Recodeing guidance snapshot]", "Rules of the project"], ["[Recodeing nested guidance]", "Rules of a folder"]];

  /** Without the marks of Markdown, which mean nothing in one line. */
  const plain = (text) => String(text ?? "").replace(/^#{1,6}\s+/, "").replace(/\*\*|`/g, "").trim();

  const sentence = (text) => {
    const words = String(text).replace(/[_-]+/g, " ").trim();
    return words.charAt(0).toUpperCase() + words.slice(1);
  };

  /** The model of `anthropic/claude-sonnet-5-5`, as the message box names it. */
  function modelOf(name) {
    const id = String(name || "").split("/").slice(1).join("/") || String(name || "");
    return globalThis.friendlyModelName?.(id) ?? id;
  }

  /** How much a model thinks, as the page names it: what a branch can be given. */
  const EFFORTS = { low: "Low", medium: "Medium", high: "High", xhigh: "Extra high", max: "Max" };
  /** The name of any effort, also of one that only some models have. */
  const effortOf = (id) => EFFORTS[id] ?? sentence(id);

  /** What a call did, or does: the same verbs as in the chat. */
  function verbOf(tool, isOpen) {
    const said = globalThis.RecodeChatActivity?.describeStep(tool, {}, isOpen ? "running" : "done");
    return said?.verb || sentence(tool);
  }

  /** What an event is called, and what it is about. `isCode` when that is a path or a command. */
  function named(event) {
    const about = plain(event.label);
    switch (event.kind) {
      case "message": {
        const [, rules] = GUIDANCE.find(([mark]) => event.label.startsWith(mark)) ?? [];
        return rules ? { title: rules, about: "What applies here, such as AGENTS.md" } : { title: MESSAGES[event.name] ?? "Message", about };
      }
      case "turn":
        return { title: "Turn", about };
      case "request":
        // One that failed has the code of what was wrong.
        return { title: modelOf(event.name), about: event.state === "failed" ? sentence(about) : about };
      case "tool":
        return { title: verbOf(event.name, event.state === "open"), about, isCode: Boolean(about) && !/^(?:ask|delegate)/.test(event.name) };
      case "ask":
        return { title: event.state === "open" ? "Waits for you" : "Waited for you", about };
      case "command":
        return { title: `${event.state === "open" ? "Runs" : "Ran"} ${PLACES[event.name] ?? "somewhere"}`, about };
      case "helper":
        return { title: `Helper ${event.by}${HELPERS[event.name] ?? `, ${event.name.replaceAll("_", " ")}`}`, about };
      case "files":
        return { title: "Changed files", about, isCode: Boolean(about) };
      case "cut":
        return { title: "Shortened the conversation", about };
      case "pause":
        return { title: event.state === "open" ? "Paused" : "Was paused", about };
      case "begin":
        return { title: "Recodeing started", about };
      default:
        return { title: "Not recorded", about };
    }
  }

  /** Whether an agent can go on from here: at what its model was asked, or at what a person wrote when it was not at work.
   *  At any other step a branch begins at the one of these before it. The server decides by the same rule. */
  const isCheckpoint = ({ kind, name, by }) => (kind === "request" ? by === 0 : kind === "message" && (name === "normal" || name === "line_up"));

  /** The helper that took a step, or "" for the agent of the chat. */
  const whose = ({ by, kind }) => (by && kind !== "helper" ? `Helper ${by}` : "");

  const stateOf = (state) => STATES[state] ?? STATES.unknown;

  /** An amount in micro-dollars, exact enough to tell one request from another. */
  const money = (micro) => globalThis.RecodeDollars.text(micro, "four", "not known");

  /** A number of tokens. Nobody knows it when the provider did not say it. */
  function tokens(count) {
    if (count === null || count === undefined) return "not known";
    if (count < 10_000) return count.toLocaleString("en-US");
    if (count < 1e6) return `${(count / 1000).toFixed(count < 100_000 ? 1 : 0)}k`;
    return `${(count / 1e6).toFixed(2)}M`;
  }

  function bytes(count) {
    if (count === null || count === undefined) return "not known";
    if (count < 1000) return `${count} B`;
    if (count < 1e6) return `${(count / 1000).toFixed(count < 10_000 ? 1 : 0)} kB`;
    if (count < 1e9) return `${(count / 1e6).toFixed(count < 1e7 ? 1 : 0)} MB`;
    return `${(count / 1e9).toFixed(1)} GB`;
  }

  /** `3 steps`, `1 step`. */
  const many = (count, one, more = `${one}s`) => `${count.toLocaleString("en-US")} ${count === 1 ? one : more}`;

  return { KINDS, STATES, EFFORTS, effortOf, plain, modelOf, verbOf, named, whose, isCheckpoint, stateOf, money, tokens, bytes, many };
});
