//! Cache-safe insertion-time deduplication for unchanged `read_file` slices.
//!
//! Never mutates earlier conversation messages (preserving KV prompt-cache prefixes across turns).
//! Instead, when the model re-reads an identical `(path, offset, limit)` whose on-disk SHA-256
//! still matches a large read already present in the current uncompacted window, the newly
//! appended tool result is replaced with a compact pointer referencing the earlier read.
//! The cache is invalidated per-path on writes/deletes and cleared completely on compaction.

use recode_core::{Part, ToolCall, ToolOutput};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Minimum read output size (bytes) eligible for deduplication; tiny reads stay inline.
const MIN_DEDUP_BYTES: usize = 1024;
/// Minimum overlap fraction (percent) with already-loaded lines to compact a subsumed re-read.
const SUBSUMED_COVERAGE_PERCENT: usize = 80;
/// Thresholds for nudging against repeated small sequential slices of a large unchanged file.
const SMALL_SLICE_MAX_LINES: usize = 150;
const LARGE_FILE_MIN_LINES: usize = 300;
const SMALL_SLICE_HINT_EVERY: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SliceKey {
    path: PathBuf,
    offset: usize,
    limit: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
struct SeenSlice {
    sha256: [u8; 32],
    bytes: usize,
}

#[derive(Clone, Debug)]
struct PathIntervals {
    sha256: [u8; 32],
    ranges: Vec<(usize, usize)>,
    small_slices: u32,
}

#[derive(Default, Debug)]
pub(crate) struct ReadSliceCache {
    seen: HashMap<SliceKey, SeenSlice>,
    intervals: HashMap<PathBuf, PathIntervals>,
}

impl ReadSliceCache {
    /// Record a successful `read_file` call or, if the exact same slice (or an `>=80%` subsumed
    /// numbered line range) with the same on-disk SHA-256 is already present in this uncompacted
    /// context, compact the new output into a cache-safe pointer. Returns `true` when deduplicated.
    pub(crate) fn record_or_dedup(
        &mut self,
        root: &Path,
        call: &ToolCall,
        sha256: [u8; 32],
        output: &mut ToolOutput,
    ) -> bool {
        if call.name != "read_file"
            || output.is_error
            || call.input.get("line_byte_offset").is_some()
        {
            return false;
        }
        let Some(raw_path) = call.input.get("path").and_then(|v| v.as_str()) else {
            return false;
        };
        let path = recode_gate::paths::normalize(Path::new(raw_path), root).lexical;
        let offset = call
            .input
            .get("offset")
            .and_then(|v| v.as_u64())
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(1);
        let limit = call
            .input
            .get("limit")
            .and_then(|v| v.as_u64())
            .and_then(|n| usize::try_from(n).ok());

        let byte_len: usize = output
            .parts
            .iter()
            .map(|p| match p {
                Part::Text { text } => text.len(),
                Part::Image { .. } => 0,
            })
            .sum();

        let text = output.text();
        if let Some((start_line, end_line, total_lines)) = parse_numbered_range(&text) {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            let span_len = end_line.saturating_sub(start_line).saturating_add(1);
            let is_small_of_large = span_len <= SMALL_SLICE_MAX_LINES
                && total_lines.is_some_and(|t| t >= LARGE_FILE_MIN_LINES);

            if let Some(entry) = self.intervals.get_mut(&path)
                && entry.sha256 == sha256
            {
                let covered = covered_lines(&entry.ranges, start_line, end_line);
                if byte_len >= MIN_DEDUP_BYTES
                    && covered.saturating_mul(100)
                        >= span_len.saturating_mul(SUBSUMED_COVERAGE_PERCENT)
                {
                    let digest_hex: String =
                        sha256[..4].iter().map(|b| format!("{b:02x}")).collect();
                    output.parts = vec![Part::Text {
                        text: format!(
                            "[unchanged: `{}` (lines {start_line}-{end_line} already in context above; sha256={digest_hex}, {byte_len} bytes omitted. Use a non-overlapping offset/limit or edit the file to re-read.]",
                            rel.display(),
                        ),
                    }];
                    return true;
                }
                merge_interval(&mut entry.ranges, start_line, end_line);
                if is_small_of_large {
                    entry.small_slices = entry.small_slices.saturating_add(1);
                    if entry.small_slices >= SMALL_SLICE_HINT_EVERY
                        && entry.small_slices.is_multiple_of(SMALL_SLICE_HINT_EVERY)
                        && let Some(total) = total_lines
                    {
                        output.parts.push(Part::Text {
                            text: format!(
                                "[Recodeing read-hint] Read {} small slices of `{}` ({total} lines); `read_file` supports up to 2000 lines per page, or call `list_symbols` to jump directly to a definition.",
                                entry.small_slices,
                                rel.display()
                            ),
                        });
                    }
                }
                return false;
            }

            self.intervals.insert(
                path.clone(),
                PathIntervals {
                    sha256,
                    ranges: vec![(start_line, end_line)],
                    small_slices: u32::from(is_small_of_large),
                },
            );
            return false;
        }

        if byte_len < MIN_DEDUP_BYTES {
            return false;
        }

        let key = SliceKey {
            path: path.clone(),
            offset,
            limit,
        };
        if let Some(prev) = self.seen.get(&key)
            && prev.sha256 == sha256
        {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            let range = match limit {
                Some(lim) => format!("offset={offset}, limit={lim}"),
                None => format!("offset={offset}, full"),
            };
            let digest_hex: String = sha256[..4].iter().map(|b| format!("{b:02x}")).collect();
            output.parts = vec![Part::Text {
                text: format!(
                    "[unchanged: `{}` ({range}) is already in context above; sha256={digest_hex}, {} bytes omitted. Use a narrower offset/limit or edit the file to re-read.]",
                    rel.display(),
                    prev.bytes
                ),
            }];
            return true;
        }

        self.seen.insert(
            key,
            SeenSlice {
                sha256,
                bytes: byte_len,
            },
        );
        false
    }

    /// Forget cached slices for a modified or deleted file so the next read returns fresh text.
    pub(crate) fn invalidate_path(&mut self, lexical: &Path) {
        self.seen.retain(|k, _| k.path != lexical);
        self.intervals.remove(lexical);
    }

    /// Forget all cached slices (for example after context compaction or handoff).
    pub(crate) fn clear(&mut self) {
        self.seen.clear();
        self.intervals.clear();
    }
}

fn parse_numbered_range(text: &str) -> Option<(usize, usize, Option<usize>)> {
    let mut first: Option<usize> = None;
    let mut last: Option<usize> = None;
    let mut total: Option<usize> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("[Showing lines ")
            && let Some((_, tail)) = rest.split_once(" of ")
            && let Some(num) = tail.split_whitespace().next()
            && let Ok(parsed) = num.parse::<usize>()
        {
            total = Some(parsed);
            continue;
        }
        let Some((prefix, _)) = line.split_once(": ") else {
            continue;
        };
        if !prefix.is_empty()
            && prefix.bytes().all(|b| b.is_ascii_digit())
            && let Ok(line_no) = prefix.parse::<usize>()
            && line_no > 0
        {
            if first.is_none() {
                first = Some(line_no);
            }
            last = Some(line_no);
        }
    }
    Some((first?, last?, total))
}

fn covered_lines(ranges: &[(usize, usize)], start: usize, end: usize) -> usize {
    let mut total = 0usize;
    for &(r_start, r_end) in ranges {
        if r_end < start || r_start > end {
            continue;
        }
        let lo = r_start.max(start);
        let hi = r_end.min(end);
        total = total.saturating_add(hi.saturating_sub(lo).saturating_add(1));
    }
    total
}

fn merge_interval(ranges: &mut Vec<(usize, usize)>, start: usize, end: usize) {
    ranges.push((start, end));
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges.drain(..) {
        if let Some(last) = merged.last_mut()
            && s <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(e);
        } else {
            merged.push((s, e));
        }
    }
    *ranges = merged;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read_call(path: &str, offset: Option<u64>, limit: Option<u64>) -> ToolCall {
        let mut input = json!({ "path": path });
        if let Some(o) = offset {
            input["offset"] = json!(o);
        }
        if let Some(l) = limit {
            input["limit"] = json!(l);
        }
        ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            input,
        }
    }

    #[test]
    fn dedups_identical_large_read_and_invalidates_on_hash_or_write() {
        let root = Path::new("/tmp/proj");
        let mut cache = ReadSliceCache::default();
        let big = "x".repeat(4096);
        let h1 = [0xab; 32];
        let h2 = [0xcd; 32];

        // First read passes through verbatim.
        let mut out1 = ToolOutput::ok(big.clone());
        assert!(!cache.record_or_dedup(root, &read_call("src/lib.rs", None, None), h1, &mut out1));
        assert_eq!(out1.text().len(), 4096);

        // Identical unchanged re-read is replaced with a compact pointer.
        let mut out2 = ToolOutput::ok(big.clone());
        assert!(cache.record_or_dedup(root, &read_call("src/lib.rs", None, None), h1, &mut out2));
        assert!(out2.text().len() < 220);
        assert!(out2.text().contains("unchanged"));
        assert!(out2.text().contains("4096 bytes omitted"));

        // Different offset/limit slice is NOT deduped.
        let mut out3 = ToolOutput::ok(big.clone());
        assert!(!cache.record_or_dedup(
            root,
            &read_call("src/lib.rs", Some(10), Some(40)),
            h1,
            &mut out3
        ));
        assert_eq!(out3.text().len(), 4096);

        // Changed file hash returns fresh content verbatim.
        let mut out4 = ToolOutput::ok(big.clone());
        assert!(!cache.record_or_dedup(root, &read_call("src/lib.rs", None, None), h2, &mut out4));
        assert_eq!(out4.text().len(), 4096);

        // Clearing after compaction allows re-reading verbatim.
        cache.clear();
        let mut out5 = ToolOutput::ok(big);
        assert!(!cache.record_or_dedup(root, &read_call("src/lib.rs", None, None), h2, &mut out5));
        assert_eq!(out5.text().len(), 4096);
    }
}
