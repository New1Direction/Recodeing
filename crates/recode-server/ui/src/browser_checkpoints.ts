/**
 * Checkpoints in the in-browser build, answered as the server answers them (`changes_api/checkpoints.rs`):
 * the newest first, a copy of what a rewind changes made before it, and files the checkpoint does not
 * have left alone. The workspace is in `recode-wasm`, whose own rewind swaps every file.
 *
 * Limits: checkpoints are in the page's memory and gone when it is closed. A folder opened from disk is
 * not written to.
 */

/** The parts of `recode-wasm` used here. Each answers with JSON. */
export interface Workspace {
  ws_list_files(): string;
  ws_read_file(path: string): string;
  ws_write_file(path: string, content: string): string;
  ws_delete_file(path: string): string;
  ws_checkpoint(label: string): string;
  ws_rewind(id: string): string;
  ws_diff_json(): string;
}

interface Checkpoint {
  readonly id: string;
  readonly label: string;
  readonly changed_count: number;
}

export interface RewindResult {
  readonly restored: number;
  readonly removed: number;
  readonly not_in_checkpoint: number;
  readonly safety_checkpoint: string | null;
}

type Files = ReadonlyMap<string, string>;

/** The files each rewind brought, by the copy that was made before it. */
const broughtBy = new Map<string, Files>();
const keyOf = (checkpoint: { id: string; label: string }): string => `${checkpoint.id} ${checkpoint.label}`;

/** The checkpoints in what `ws_diff_json` answered, the newest first. */
export function listCheckpoints(raw: any): Checkpoint[] {
  const list: any[] = Array.isArray(raw?.checkpoints) ? raw.checkpoints : [];
  return list
    .map((cp) => ({
      id: String(cp.id || ""),
      // The engine calls what was kept a commit. There is no Git in a browser.
      label: String(cp.label || "Checkpoint").replace(/^Commit: /, ""),
      changed_count: Number(cp.files_count || 0),
    }))
    .reverse();
}

function readFiles(mod: Workspace): Files {
  const paths: string[] = JSON.parse(mod.ws_list_files());
  return new Map(paths.map((path) => [path, String(JSON.parse(mod.ws_read_file(path))?.content ?? "")]));
}

/** Go back to the checkpoint `id`, or answer `null` when there is none. */
export function rewindTo(mod: Workspace, id: string): RewindResult | null {
  const target = listCheckpoints(JSON.parse(mod.ws_diff_json())).find((cp) => cp.id === id);
  if (!target) return null;
  const before = readFiles(mod);
  mod.ws_rewind(id);
  const after = readFiles(mod);
  const restored = [...after].filter(([path, text]) => before.get(path) !== text);
  const others = [...before].filter(([path]) => !after.has(path));
  const brought = broughtBy.get(keyOf(target));
  const isBrought = ([path, text]: [string, string]): boolean => brought?.get(path) === text;
  const removed = others.filter(isBrought);

  let safety: string | null = null;
  if (restored.length > 0 || removed.length > 0) {
    // Back to what was there, to make the copy of it.
    for (const [path] of restored) {
      const text = before.get(path);
      if (text === undefined) mod.ws_delete_file(path);
      else mod.ws_write_file(path, text);
    }
    for (const [path, text] of others) mod.ws_write_file(path, text);
    const copy = JSON.parse(mod.ws_checkpoint(`Before going back to "${target.label}"`));
    broughtBy.set(keyOf(copy), new Map(restored.filter(([path]) => !before.has(path))));
    safety = String(copy.id);
    mod.ws_rewind(id);
  }
  const left = others.filter((file) => !isBrought(file));
  for (const [path, text] of left) mod.ws_write_file(path, text);
  return {
    restored: restored.length,
    removed: removed.length,
    not_in_checkpoint: left.length,
    safety_checkpoint: safety,
  };
}
