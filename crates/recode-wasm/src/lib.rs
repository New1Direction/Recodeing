//! WebAssembly-compilable coding harness: an in-memory workspace with diffs and checkpoints.
//!
//! Compiles to `wasm32-unknown-unknown` with `wasm-bindgen` for in-browser execution
//! inside Recodeing's Standalone Browser OS mode as well as native `cargo test -p recode-wasm`.

#![deny(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap};
use wasm_bindgen::prelude::*;

// -----------------------------------------------------------------------------
// Virtual Workspace Harness (fx-style in-memory/OPFS tools + diffs/checkpoints)
// -----------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WasmCheckpoint {
    pub id: String,
    pub label: String,
    pub files_count: usize,
    #[serde(skip_serializing)]
    pub snapshot: BTreeMap<String, String>,
}

pub struct WasmWorkspaceHarness {
    baseline: BTreeMap<String, String>,
    files: BTreeMap<String, String>,
    checkpoints: Vec<WasmCheckpoint>,
}

fn default_workspace_files() -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    m.insert(
        "README.md".to_string(),
        "# Browser Sandbox Project\n\nRunning locally in Recodeing Browser OS (`recode-wasm` + OPFS).\n"
            .to_string(),
    );
    m.insert(
        "main.py".to_string(),
        "def format_items(items):\n    \"\"\"Return comma-separated clean items.\"\"\"\n    return \", \".join(str(x).strip() for x in items)\n\nif __name__ == \"__main__\":\n    print(format_items([\"alpha\", \"beta\", \"gamma\"]))\n"
            .to_string(),
    );
    m.insert(
        "test_main.py".to_string(),
        "from main import format_items\n\ndef test_format_items():\n    assert format_items([\" a \", \"b\"]) == \"a, b\"\n"
            .to_string(),
    );
    m
}

impl Default for WasmWorkspaceHarness {
    fn default() -> Self {
        let seed = default_workspace_files();
        Self {
            baseline: seed.clone(),
            files: seed,
            checkpoints: Vec::new(),
        }
    }
}

fn sanitize_rel_path(raw: &str) -> Result<String, &'static str> {
    let cleaned = raw.trim().trim_start_matches("./").trim_start_matches('/');
    if cleaned.is_empty()
        || cleaned.len() > 160
        || cleaned.contains("..")
        || cleaned.contains('\\')
        || cleaned.chars().any(char::is_control)
    {
        return Err("Invalid workspace-relative path.");
    }
    Ok(cleaned.to_string())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WasmDiffHunk {
    pub index: usize,
    pub header: String,
    pub old_start: usize,
    pub old_len: usize,
    pub new_start: usize,
    pub new_len: usize,
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

fn compute_line_ops<'a>(old_lines: &[&'a str], new_lines: &[&'a str]) -> Vec<DiffOp> {
    let n = old_lines.len();
    let m = new_lines.len();
    // Bound DP table for very large files; fall back to coarse diff beyond 1200x1200.
    if n.saturating_mul(m) > 1_440_000 {
        let mut ops = Vec::with_capacity(n + m);
        for i in 0..n {
            ops.push(DiffOp::Delete(i));
        }
        for j in 0..m {
            ops.push(DiffOp::Insert(j));
        }
        return ops;
    }
    let cols = m + 1;
    let mut dp = vec![0_u32; (n + 1) * cols];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * cols + j] = if old_lines[i] == new_lines[j] {
                dp[(i + 1) * cols + (j + 1)] + 1
            } else {
                dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
            };
        }
    }
    let mut ops = Vec::with_capacity(n + m);
    let mut i = 0;
    let mut j = 0;
    while i < n && j < m {
        if old_lines[i] == new_lines[j] {
            ops.push(DiffOp::Equal(i, j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
            ops.push(DiffOp::Delete(i));
            i += 1;
        } else {
            ops.push(DiffOp::Insert(j));
            j += 1;
        }
    }
    while i < n {
        ops.push(DiffOp::Delete(i));
        i += 1;
    }
    while j < m {
        ops.push(DiffOp::Insert(j));
        j += 1;
    }
    ops
}

fn build_diff_hunks(old: Option<&str>, new: Option<&str>) -> Vec<WasmDiffHunk> {
    let old_lines: Vec<&str> = old.map(|s| s.lines().collect()).unwrap_or_default();
    let new_lines: Vec<&str> = new.map(|s| s.lines().collect()).unwrap_or_default();
    let ops = compute_line_ops(&old_lines, &new_lines);
    let change_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| (!matches!(op, DiffOp::Equal(_, _))).then_some(idx))
        .collect();
    if change_indices.is_empty() {
        return Vec::new();
    }

    const CONTEXT: usize = 3;
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(CONTEXT);
        let end = (idx + CONTEXT + 1).min(ops.len());
        if let Some((_, last_end)) = ranges.last_mut()
            && start <= *last_end
        {
            *last_end = (*last_end).max(end);
        } else {
            ranges.push((start, end));
        }
    }

    let mut hunks = Vec::with_capacity(ranges.len());
    for (h_idx, (start, end)) in ranges.into_iter().enumerate() {
        let slice = &ops[start..end];
        let mut old_start = None;
        let mut new_start = None;
        let mut old_len = 0usize;
        let mut new_len = 0usize;
        let mut added = 0usize;
        let mut removed = 0usize;
        let mut lines = Vec::with_capacity(slice.len());

        for op in slice {
            match *op {
                DiffOp::Equal(oi, ni) => {
                    old_start.get_or_insert(oi + 1);
                    new_start.get_or_insert(ni + 1);
                    old_len += 1;
                    new_len += 1;
                    lines.push(format!(" {}", old_lines[oi]));
                }
                DiffOp::Delete(oi) => {
                    old_start.get_or_insert(oi + 1);
                    old_len += 1;
                    removed += 1;
                    lines.push(format!("-{}", old_lines[oi]));
                }
                DiffOp::Insert(ni) => {
                    new_start.get_or_insert(ni + 1);
                    new_len += 1;
                    added += 1;
                    lines.push(format!("+{}", new_lines[ni]));
                }
            }
        }
        let os = old_start.unwrap_or(0);
        let ns = new_start.unwrap_or(0);
        let header = format!("@@ -{os},{old_len} +{ns},{new_len} @@");
        hunks.push(WasmDiffHunk {
            index: h_idx,
            header,
            old_start: os,
            old_len,
            new_start: ns,
            new_len,
            added,
            removed,
            lines,
        });
    }
    hunks
}

fn build_unified_diff(
    path: &str,
    old: Option<&str>,
    new: Option<&str>,
) -> (String, Vec<WasmDiffHunk>) {
    let old_label = if old.is_none() {
        "/dev/null".to_string()
    } else {
        format!("a/{path}")
    };
    let new_label = if new.is_none() {
        "/dev/null".to_string()
    } else {
        format!("b/{path}")
    };
    let hunks = build_diff_hunks(old, new);
    let mut out = format!("--- {old_label}\n+++ {new_label}\n");
    for h in &hunks {
        out.push_str(&h.header);
        out.push('\n');
        for ln in &h.lines {
            out.push_str(ln);
            out.push('\n');
        }
    }
    (out, hunks)
}

impl WasmWorkspaceHarness {
    pub fn list_files(&self) -> Vec<String> {
        self.files.keys().cloned().collect()
    }

    pub fn read_file(&self, raw_path: &str) -> Result<&str, &'static str> {
        let path = sanitize_rel_path(raw_path)?;
        self.files
            .get(&path)
            .map(String::as_str)
            .ok_or("File not found in workspace.")
    }

    pub fn write_file(&mut self, raw_path: &str, content: &str) -> Result<String, &'static str> {
        let path = sanitize_rel_path(raw_path)?;
        self.files.insert(path.clone(), content.to_string());
        Ok(path)
    }

    pub fn edit_file(
        &mut self,
        raw_path: &str,
        target: &str,
        replacement: &str,
    ) -> Result<String, &'static str> {
        let path = sanitize_rel_path(raw_path)?;
        let current = self
            .files
            .get(&path)
            .ok_or("File not found in workspace.")?;
        if target.is_empty() {
            return Err("Edit target cannot be empty.");
        }
        let matches = current.matches(target).count();
        if matches == 0 {
            return Err("Edit target text was not found in file.");
        }
        if matches > 1 {
            return Err("Edit target matched multiple locations; provide a more specific snippet.");
        }
        let updated = current.replacen(target, replacement, 1);
        self.files.insert(path.clone(), updated);
        Ok(path)
    }

    pub fn search_files(&self, query: &str) -> Vec<Value> {
        let needle = query.trim().to_ascii_lowercase();
        let mut hits = Vec::new();
        if needle.is_empty() {
            return hits;
        }
        for (path, body) in &self.files {
            for (idx, line) in body.lines().enumerate() {
                if line.to_ascii_lowercase().contains(&needle) {
                    hits.push(json!({
                        "path": path,
                        "line": idx + 1,
                        "text": line.chars().take(140).collect::<String>(),
                    }));
                    if hits.len() >= 25 {
                        return hits;
                    }
                }
            }
        }
        hits
    }

    pub fn checkpoint(&mut self, note: &str) -> WasmCheckpoint {
        let idx = self.checkpoints.len() + 1;
        let label = if note.trim().is_empty() {
            format!("Checkpoint #{idx}")
        } else {
            note.trim().chars().take(64).collect()
        };
        let cp = WasmCheckpoint {
            id: format!("wasm-cp-{idx}"),
            label,
            files_count: self.files.len(),
            snapshot: self.files.clone(),
        };
        self.checkpoints.push(cp.clone());
        cp
    }

    pub fn commit(&mut self, message: &str) -> Result<WasmCheckpoint, &'static str> {
        let clean = message.trim();
        if clean.is_empty() || clean.chars().any(char::is_control) {
            return Err("Commit message must be non-empty clean text.");
        }
        let cp = self.checkpoint(&format!("Commit: {clean}"));
        self.baseline = self.files.clone();
        Ok(cp)
    }

    pub fn rewind(&mut self, id: &str) -> Result<String, &'static str> {
        let found = if id.trim().is_empty() {
            self.checkpoints.last()
        } else {
            self.checkpoints.iter().find(|c| c.id == id.trim())
        };
        let Some(cp) = found else {
            return Err("Checkpoint not found.");
        };
        self.files = cp.snapshot.clone();
        Ok(cp.label.clone())
    }

    pub fn delete_file(&mut self, raw_path: &str) -> Result<String, &'static str> {
        let path = sanitize_rel_path(raw_path)?;
        if self.files.remove(&path).is_none() {
            return Err("File not found in workspace.");
        }
        Ok(path)
    }

    pub fn replace_workspace(&mut self, raw_files: BTreeMap<String, String>) -> usize {
        let mut clean = BTreeMap::new();
        for (raw_path, content) in raw_files {
            if let Ok(path) = sanitize_rel_path(&raw_path) {
                clean.insert(path, content);
            }
        }
        let count = clean.len();
        self.baseline = clean.clone();
        self.files = clean;
        self.checkpoints.clear();
        count
    }

    pub fn revert_file(&mut self, raw_path: &str) -> Result<String, &'static str> {
        let path = sanitize_rel_path(raw_path)?;
        if let Some(orig) = self.baseline.get(&path) {
            self.files.insert(path.clone(), orig.clone());
        } else {
            self.files.remove(&path);
        }
        Ok(path)
    }

    pub fn revert_hunk(
        &mut self,
        raw_path: &str,
        hunk_index: usize,
    ) -> Result<String, &'static str> {
        let path = sanitize_rel_path(raw_path)?;
        let old = self.baseline.get(&path).cloned();
        let new = self.files.get(&path).cloned();
        match (old.as_deref(), new.as_deref()) {
            (None, None) => return Err("File not found in workspace."),
            (None, Some(_)) => {
                if hunk_index != 0 {
                    return Err("Hunk index out of range.");
                }
                self.files.remove(&path);
                return Ok(path);
            }
            (Some(old_str), None) => {
                if hunk_index != 0 {
                    return Err("Hunk index out of range.");
                }
                self.files.insert(path.clone(), old_str.to_string());
                return Ok(path);
            }
            (Some(old_str), Some(new_str)) => {
                let old_lines: Vec<&str> = old_str.lines().collect();
                let new_lines: Vec<&str> = new_str.lines().collect();
                let ops = compute_line_ops(&old_lines, &new_lines);
                let change_indices: Vec<usize> = ops
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, op)| (!matches!(op, DiffOp::Equal(_, _))).then_some(idx))
                    .collect();
                if change_indices.is_empty() {
                    return Err("No diff hunks exist for this file.");
                }
                const CONTEXT: usize = 3;
                let mut ranges: Vec<(usize, usize)> = Vec::new();
                for idx in change_indices {
                    let start = idx.saturating_sub(CONTEXT);
                    let end = (idx + CONTEXT + 1).min(ops.len());
                    if let Some((_, last_end)) = ranges.last_mut()
                        && start <= *last_end
                    {
                        *last_end = (*last_end).max(end);
                    } else {
                        ranges.push((start, end));
                    }
                }
                let Some(&(t_start, t_end)) = ranges.get(hunk_index) else {
                    return Err("Hunk index out of range.");
                };
                let mut out_lines: Vec<&str> =
                    Vec::with_capacity(new_lines.len().max(old_lines.len()));
                for (op_idx, op) in ops.iter().enumerate() {
                    let in_target = op_idx >= t_start && op_idx < t_end;
                    match *op {
                        DiffOp::Equal(_, ni) => out_lines.push(new_lines[ni]),
                        DiffOp::Delete(oi) => {
                            if in_target {
                                out_lines.push(old_lines[oi]);
                            }
                        }
                        DiffOp::Insert(ni) => {
                            if !in_target {
                                out_lines.push(new_lines[ni]);
                            }
                        }
                    }
                }
                let mut rebuilt = out_lines.join("\n");
                if new_str.ends_with('\n') && !rebuilt.is_empty() {
                    rebuilt.push('\n');
                }
                self.files.insert(path.clone(), rebuilt);
            }
        }
        Ok(path)
    }

    pub fn diff_json(&self) -> Value {
        let mut changed = Vec::new();
        let mut all_paths: Vec<String> = self.files.keys().cloned().collect();
        for p in self.baseline.keys() {
            if !all_paths.contains(p) {
                all_paths.push(p.clone());
            }
        }
        all_paths.sort();

        for path in all_paths {
            let old = self.baseline.get(&path).map(String::as_str);
            let new = self.files.get(&path).map(String::as_str);
            if old == new {
                continue;
            }
            let status = match (old, new) {
                (None, Some(_)) => "added",
                (Some(_), None) => "deleted",
                _ => "modified",
            };
            let (diff, hunks) = build_unified_diff(&path, old, new);
            let additions: usize = hunks.iter().map(|h| h.added).sum();
            let deletions: usize = hunks.iter().map(|h| h.removed).sum();
            changed.push(json!({
                "path": path,
                "status": status,
                "additions": additions,
                "deletions": deletions,
                "diff": diff,
                "hunks": hunks,
            }));
        }

        json!({
            "project": "browser-opfs://workspace",
            "git_available": true,
            "changed_files": changed,
            "checkpoints": self.checkpoints.iter().map(|c| json!({
                "id": c.id,
                "label": c.label,
                "files_count": c.files_count,
            })).collect::<Vec<_>>(),
            "files": self.list_files(),
        })
    }

    pub fn run_tool_json(&mut self, tool: &str, args_json: &str) -> Value {
        let args: Value = serde_json::from_str(args_json).unwrap_or(Value::Null);
        match tool.trim() {
            "list_files" => json!({ "ok": true, "files": self.list_files() }),
            "read_file" => {
                let path = args["path"].as_str().unwrap_or("");
                match self.read_file(path) {
                    Ok(content) => json!({ "ok": true, "path": path, "content": content }),
                    Err(msg) => json!({ "ok": false, "error": msg }),
                }
            }
            "write_file" => {
                let path = args["path"].as_str().unwrap_or("");
                let content = args["content"].as_str().unwrap_or("");
                match self.write_file(path, content) {
                    Ok(saved) => json!({ "ok": true, "path": saved }),
                    Err(msg) => json!({ "ok": false, "error": msg }),
                }
            }
            "edit_file" => {
                let path = args["path"].as_str().unwrap_or("");
                let target = args["target"].as_str().unwrap_or("");
                let replacement = args["replacement"].as_str().unwrap_or("");
                match self.edit_file(path, target, replacement) {
                    Ok(saved) => json!({ "ok": true, "path": saved }),
                    Err(msg) => json!({ "ok": false, "error": msg }),
                }
            }
            "delete_file" => {
                let path = args["path"].as_str().unwrap_or("");
                match self.delete_file(path) {
                    Ok(deleted) => json!({ "ok": true, "path": deleted }),
                    Err(msg) => json!({ "ok": false, "error": msg }),
                }
            }
            "search_files" => {
                let q = args["query"].as_str().unwrap_or("");
                json!({ "ok": true, "hits": self.search_files(q) })
            }
            "checkpoint" => {
                let note = args["note"].as_str().unwrap_or("");
                let cp = self.checkpoint(note);
                json!({ "ok": true, "checkpoint": cp })
            }
            "rewind" => {
                let id = args["id"].as_str().unwrap_or("");
                match self.rewind(id) {
                    Ok(label) => json!({ "ok": true, "restored": label }),
                    Err(msg) => json!({ "ok": false, "error": msg }),
                }
            }
            _ => json!({ "ok": false, "error": "Unsupported Wasm workspace tool." }),
        }
    }
}

#[derive(Default)]
struct BrowserRuntime {
    workspace: WasmWorkspaceHarness,
}

thread_local! {
    static RUNTIME: RefCell<BrowserRuntime> = RefCell::new(BrowserRuntime::default());
}

#[wasm_bindgen]
pub fn wasm_version() -> String {
    "recode-wasm 0.1.0 (harness)".to_string()
}

#[wasm_bindgen]
pub fn ws_list_files() -> String {
    RUNTIME.with(|rt| json!(rt.borrow().workspace.list_files()).to_string())
}

#[wasm_bindgen]
pub fn ws_read_file(path: &str) -> String {
    RUNTIME.with(|rt| match rt.borrow().workspace.read_file(path) {
        Ok(content) => json!({ "ok": true, "content": content }).to_string(),
        Err(msg) => json!({ "ok": false, "error": msg }).to_string(),
    })
}

#[wasm_bindgen]
pub fn ws_write_file(path: &str, content: &str) -> String {
    RUNTIME.with(
        |rt| match rt.borrow_mut().workspace.write_file(path, content) {
            Ok(saved) => json!({ "ok": true, "path": saved }).to_string(),
            Err(msg) => json!({ "ok": false, "error": msg }).to_string(),
        },
    )
}

#[wasm_bindgen]
pub fn ws_edit_file(path: &str, target: &str, replacement: &str) -> String {
    RUNTIME.with(|rt| {
        match rt
            .borrow_mut()
            .workspace
            .edit_file(path, target, replacement)
        {
            Ok(saved) => json!({ "ok": true, "path": saved }).to_string(),
            Err(msg) => json!({ "ok": false, "error": msg }).to_string(),
        }
    })
}

#[wasm_bindgen]
pub fn ws_delete_file(path: &str) -> String {
    RUNTIME.with(|rt| match rt.borrow_mut().workspace.delete_file(path) {
        Ok(deleted) => json!({ "ok": true, "path": deleted }).to_string(),
        Err(msg) => json!({ "ok": false, "error": msg }).to_string(),
    })
}

#[wasm_bindgen]
pub fn ws_replace_workspace(files_json: &str) -> String {
    RUNTIME.with(|rt| {
        let parsed: Result<BTreeMap<String, String>, _> = serde_json::from_str(files_json);
        match parsed {
            Ok(map) => {
                let count = rt.borrow_mut().workspace.replace_workspace(map);
                json!({ "ok": true, "files_count": count, "files": rt.borrow().workspace.list_files() }).to_string()
            }
            Err(_) => json!({ "ok": false, "error": "Invalid workspace files JSON." }).to_string(),
        }
    })
}

#[wasm_bindgen]
pub fn ws_revert_file(path: &str) -> String {
    RUNTIME.with(|rt| match rt.borrow_mut().workspace.revert_file(path) {
        Ok(saved) => json!({ "ok": true, "path": saved }).to_string(),
        Err(msg) => json!({ "ok": false, "error": msg }).to_string(),
    })
}

#[wasm_bindgen]
pub fn ws_revert_hunk(path: &str, hunk_index: usize) -> String {
    RUNTIME.with(
        |rt| match rt.borrow_mut().workspace.revert_hunk(path, hunk_index) {
            Ok(saved) => json!({ "ok": true, "path": saved }).to_string(),
            Err(msg) => json!({ "ok": false, "error": msg }).to_string(),
        },
    )
}

#[wasm_bindgen]
pub fn ws_diff_json() -> String {
    RUNTIME.with(|rt| rt.borrow().workspace.diff_json().to_string())
}

#[wasm_bindgen]
pub fn ws_checkpoint(note: &str) -> String {
    RUNTIME.with(|rt| json!(rt.borrow_mut().workspace.checkpoint(note)).to_string())
}

#[wasm_bindgen]
pub fn ws_commit(message: &str) -> String {
    RUNTIME.with(|rt| match rt.borrow_mut().workspace.commit(message) {
        Ok(cp) => json!({ "ok": true, "checkpoint": cp }).to_string(),
        Err(msg) => json!({ "ok": false, "error": msg }).to_string(),
    })
}

#[wasm_bindgen]
pub fn ws_rewind(id: &str) -> String {
    RUNTIME.with(|rt| match rt.borrow_mut().workspace.rewind(id) {
        Ok(label) => json!({ "ok": true, "restored": label }).to_string(),
        Err(msg) => json!({ "ok": false, "error": msg }).to_string(),
    })
}

#[wasm_bindgen]
pub fn ws_reset() -> String {
    RUNTIME.with(|rt| {
        rt.borrow_mut().workspace = WasmWorkspaceHarness::default();
        rt.borrow().workspace.diff_json().to_string()
    })
}

#[wasm_bindgen]
pub fn ws_run_tool(tool_name: &str, args_json: &str) -> String {
    RUNTIME.with(|rt| {
        rt.borrow_mut()
            .workspace
            .run_tool_json(tool_name, args_json)
            .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasm_workspace_write_diff_checkpoint_and_rewind() {
        let mut ws = WasmWorkspaceHarness::default();
        assert!(ws.list_files().contains(&"main.py".to_string()));
        ws.write_file("helper.py", "def add(a, b):\n    return a + b\n")
            .unwrap();
        let cp = ws.checkpoint("Added helper");
        ws.write_file("helper.py", "broken").unwrap();
        assert_eq!(ws.read_file("helper.py").unwrap(), "broken");
        ws.rewind(&cp.id).unwrap();
        assert!(ws.read_file("helper.py").unwrap().contains("return a + b"));
        let diff = ws.diff_json();
        assert_eq!(diff["changed_files"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn wasm_workspace_multi_hunk_diff_and_single_hunk_revert() {
        let mut ws = WasmWorkspaceHarness::default();
        let mut init = BTreeMap::new();
        let lines: Vec<String> = (1..=24).map(|i| format!("line {i}")).collect();
        init.insert("app.py".to_string(), lines.join("\n") + "\n");
        assert_eq!(ws.replace_workspace(init), 1);

        let mut modified = lines;
        modified[1] = "line 2 edited".to_string();
        modified[20] = "line 21 edited".to_string();
        ws.write_file("app.py", &(modified.join("\n") + "\n"))
            .unwrap();

        let diff = ws.diff_json();
        let hunks = diff["changed_files"][0]["hunks"].as_array().unwrap();
        assert_eq!(hunks.len(), 2);

        ws.revert_hunk("app.py", 0).unwrap();
        let after = ws.read_file("app.py").unwrap();
        assert!(!after.contains("line 2 edited"));
        assert!(after.contains("line 2\n"));
        assert!(after.contains("line 21 edited"));

        let diff_after = ws.diff_json();
        assert_eq!(
            diff_after["changed_files"][0]["hunks"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        assert!(ws.delete_file("app.py").is_ok());
        assert!(!ws.list_files().contains(&"app.py".to_string()));
    }

    #[test]
    fn wasm_workspace_commit_clears_diff_and_records_checkpoint() {
        let mut ws = WasmWorkspaceHarness::default();
        ws.write_file("main.py", "print('v2')\n").unwrap();
        assert_eq!(ws.diff_json()["changed_files"].as_array().unwrap().len(), 1);
        let cp = ws.commit("Update main.py").unwrap();
        assert!(cp.label.contains("Commit: Update main.py"));
        assert_eq!(ws.diff_json()["changed_files"].as_array().unwrap().len(), 0);
    }
}
