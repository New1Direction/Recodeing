/**
 * The changes in the in-browser build, answered as the server answers them (`changes_api.rs`) for a folder without a
 * repository: there is no Git in a browser. The workspace is in `recode-wasm`, which compares it with how it was opened
 * or last kept.
 *
 * Limits: what is changed by hand has a copy from before, and the copies are gone when the page is closed.
 */

import { listCheckpoints, rewindTo } from "./browser_checkpoints";
import type { Workspace } from "./browser_checkpoints";

/** What of `recode-wasm` is used here beside the files. */
interface Changes extends Workspace {
  ws_commit(message: string): string;
  ws_revert_file(path: string): string;
  ws_revert_hunk(path: string, index: number): string;
}

interface Hunk {
  readonly index: number;
  readonly header: string;
  readonly added: number;
  readonly removed: number;
  readonly lines: readonly string[];
}

interface ChangedFile {
  readonly path: string;
  readonly status: "A" | "D" | "M";
  readonly added: number;
  readonly removed: number;
  readonly untracked: boolean;
  readonly truncated: boolean;
  readonly diff: string;
  readonly hunks: readonly Hunk[];
}

interface Finding {
  readonly severity: string;
  readonly title: string;
  readonly detail: string;
  readonly fix_prompt: string;
}

type Answer = readonly [status: number, body: Record<string, unknown>];

export function changedFiles(mod: Changes): ChangedFile[] {
  const list: any[] = JSON.parse(mod.ws_diff_json())?.changed_files ?? [];
  const letters: Record<string, ChangedFile["status"]> = { added: "A", deleted: "D" };
  return list.map((file) => ({
    path: String(file.path),
    status: letters[file.status] ?? "M",
    added: Number(file.additions || 0),
    removed: Number(file.deletions || 0),
    untracked: file.status === "added",
    truncated: false,
    diff: String(file.diff || ""),
    hunks: file.hunks ?? [],
  }));
}

/** What the page shows of the changes. */
function changesNow(mod: Changes): Record<string, unknown> {
  const checkpoints = listCheckpoints(JSON.parse(mod.ws_diff_json()));
  return { is_git_repo: false, branch: null, files: changedFiles(mod), more: 0, notes: [], checkpoints };
}

const refused = (message: string): Answer => [400, { error: "changes_failed", message }];

/** Where a line of a group is in the file as it is now, counted from 0. For one that was removed, where it was. */
function placeOf(hunk: Hunk, line: number): number {
  const [, first = "1", count = "1"] = /\+(\d+)(?:,(\d+))? @@/.exec(hunk.header) ?? [];
  const before = hunk.lines.slice(0, line).filter((text) => !text.startsWith("-")).length;
  return Number(first) - (Number(count) === 0 ? 0 : 1) + before;
}

/** The text of a file with one of its lines as it was before, or `null` when that line has not changed. */
function withoutLine(mod: Changes, path: string, hunk: Hunk, line: number): string | null {
  const text = hunk.lines[line] ?? "";
  if (!/^[+-]/.test(text)) return null;
  const lines = String(JSON.parse(mod.ws_read_file(path)).content ?? "").split("\n");
  if (text.startsWith("+")) lines.splice(placeOf(hunk, line), 1);
  else lines.splice(placeOf(hunk, line), 0, text.slice(1));
  return lines.join("\n");
}

/** Takes back a file, a group of lines or one line. The copy that is made first is what Undo goes back to. */
function revert(mod: Changes, what: "file" | "hunk" | "line", body: Record<string, any>): Answer {
  const path = String(body.path || "");
  const file = changedFiles(mod).find((one) => one.path === path);
  if (!file) return refused(`Nothing has changed in ${path}.`);
  const hunk = file.hunks[Number(body.hunk_index ?? 0)];
  if (what !== "file" && !hunk) return refused(`${path} is not as it is shown here. Look at the changes again.`);
  const text = what === "line" ? withoutLine(mod, path, hunk, Number(body.line ?? -1)) : "";
  if (text === null) return refused("This line is not one that changed.");
  const copy = JSON.parse(mod.ws_checkpoint(`Before a change in ${path} was taken back`));
  if (what === "file") mod.ws_revert_file(path);
  else if (what === "hunk") mod.ws_revert_hunk(path, hunk.index);
  else mod.ws_write_file(path, text);
  return [200, { ...changesNow(mod), revert: { safety_checkpoint: String(copy.id) } }];
}

// ---- the check for known problems ----

/** The server knows more of them (`changes_api/findings.rs`), and says the same of these. */
function inLine(path: string, number: number, line: string): Finding | null {
  if (!path.includes("test") && /eval\(|innerHTML/.test(line)) {
    return {
      severity: "bug",
      title: "Text that is run or put in a page as code",
      detail: `\`${line}\` does harm when the text comes from outside.`,
      fix_prompt: `Make @${path}:${number} safe for text from outside: no \`eval\` and no \`innerHTML\` (${line}).`,
    };
  }
  if (!/TODO|FIXME|console\.log\(|print\(/.test(line)) return null;
  return {
    severity: "suggestion",
    title: "Left over from working on it",
    detail: `\`${line}\` is a note or prints something to look at.`,
    fix_prompt: `Clean up the debug statement or TODO at @${path}:${number}.`,
  };
}

function review(mod: Changes, only: string): Answer {
  const files = changedFiles(mod).filter((file) => !only || file.path === only);
  const findings = files.flatMap((file) => file.hunks.flatMap((hunk) => hunk.lines.flatMap((text, at) => {
    const line = placeOf(hunk, at) + 1;
    const found = text.startsWith("+") ? inLine(file.path, line, text.slice(1).trim()) : null;
    return found ? [{ ...found, path: file.path, line }] : [];
  })));
  const count = (many: number, thing: string): string => `${many} ${thing}${many === 1 ? "" : "s"}`;
  const looked = `Looked at ${count(files.length, "changed file")}`;
  let summary = `${looked} and found ${count(findings.length, "possible problem")}.`;
  if (files.length === 0) summary = "Nothing has changed, so there is nothing to look at.";
  else if (findings.length === 0) summary = `${looked}. None of the known problems is in the lines that were added.`;
  return [200, { ok: true, files_reviewed: files.length, summary, findings }];
}

/** Answers a request about the changes, or gives back `null` when it is about something else. */
export function answerChanges(mod: Changes, pathname: string, body: Record<string, any>): Answer | null {
  switch (pathname) {
    case "/api/changes":
      return [200, changesNow(mod)];
    case "/api/changes/checkpoint":
      mod.ws_checkpoint(String(body.label || ""));
      return [200, changesNow(mod)];
    case "/api/changes/rewind": {
      const rewind = rewindTo(mod, String(body.checkpoint_id || ""));
      if (!rewind) return [404, { error: "checkpoint_not_found", message: "This checkpoint is not there any more." }];
      return [200, { ...changesNow(mod), rewind }];
    }
    case "/api/changes/revert-file":
      return revert(mod, "file", body);
    case "/api/changes/revert-hunk":
      return revert(mod, "hunk", body);
    case "/api/changes/revert-line":
      return revert(mod, "line", body);
    case "/api/changes/keep":
      mod.ws_commit("When the changes were kept");
      return [200, changesNow(mod)];
    case "/api/changes/commit":
    case "/api/changes/push":
    case "/api/changes/stage-hunk":
      return refused("There is no Git in the browser. Download the files as a .zip, or use Recodeing on a computer.");
    case "/api/changes/pr-status":
      return [200, { ok: true, is_git_repo: false, gh_available: false, branch: "", has_pr: false, pr: null }];
    case "/api/changes/review":
      return review(mod, String(body.path || ""));
    default:
      return null;
  }
}
