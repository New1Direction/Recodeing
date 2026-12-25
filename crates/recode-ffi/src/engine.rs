use std::ffi::{CString, c_char, c_void};
use std::ptr::{self, NonNull};

#[repr(C)]
struct EngineBuf {
    ptr: *mut u8,
    len: usize,
    cap: usize,
}

unsafe extern "C" {
    fn rce_locate(
        hay: *const u8,
        hay_len: usize,
        needle: *const u8,
        needle_len: usize,
        max_rung: i32,
        out: *mut EngineBuf,
    ) -> i32;
    fn rce_buf_free(buf: *mut EngineBuf);
    fn rce_diff_unified(
        a: *const u8,
        a_len: usize,
        b: *const u8,
        b_len: usize,
        label_a: *const c_char,
        label_b: *const c_char,
        context: u32,
        out: *mut EngineBuf,
        added: *mut u32,
        removed: *mut u32,
    ) -> i32;
    fn rce_regex_new(
        pattern: *const c_char,
        len: usize,
        flags: u32,
        out: *mut *mut c_void,
        err: *mut EngineBuf,
    ) -> i32;
    fn rce_regex_find(
        regex: *const c_void,
        hay: *const u8,
        len: usize,
        start: usize,
        match_start: *mut usize,
        match_end: *mut usize,
    ) -> i32;
    fn rce_regex_free(regex: *mut c_void);
    fn rce_glob_new(
        pattern: *const c_char,
        len: usize,
        flags: u32,
        out: *mut *mut c_void,
        err: *mut EngineBuf,
    ) -> i32;
    fn rce_glob_test(glob: *const c_void, path: *const c_char, len: usize) -> i32;
    fn rce_glob_free(glob: *mut c_void);
    fn rce_fuzzy_rank(
        candidates: *const c_char,
        candidates_len: usize,
        query: *const c_char,
        query_len: usize,
        limit: u32,
        out: *mut EngineBuf,
    ) -> i32;
}

struct Buffer(EngineBuf);
impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: the engine accepts a zeroed or populated buffer and releases it once.
        unsafe { rce_buf_free(&mut self.0) }
    }
}

/// A failure from the text engine or its returned JSON.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("text engine failed (status {0})")]
    Native(i32),
    #[error("text engine returned invalid output")]
    InvalidOutput,
    #[error("invalid search pattern: {0}")]
    Pattern(String),
    #[error("invalid glob pattern: {0}")]
    GlobPattern(String),
    #[error("fuzzy ranking input is invalid or exceeds its limits")]
    FuzzyInput,
}

impl recode_core::Coded for EngineError {
    fn code(&self) -> &'static str {
        match self {
            Self::Native(_) => "engine_error",
            Self::InvalidOutput => "engine_invalid_output",
            Self::Pattern(_) => "invalid_pattern",
            Self::GlobPattern(_) => "invalid_glob",
            Self::FuzzyInput => "invalid_fuzzy_input",
        }
    }
}

/// Maximum number of candidates accepted by the bounded fuzzy-ranking wrapper.
pub const FUZZY_MAX_CANDIDATES: usize = 5_000;
/// Maximum combined candidate bytes, including line separators.
pub const FUZZY_MAX_INPUT_BYTES: usize = 512 * 1024;
/// Maximum query length in UTF-8 bytes.
pub const FUZZY_MAX_QUERY_BYTES: usize = 128;
/// Maximum requested results, including any extra result used to detect truncation.
pub const FUZZY_MAX_RESULTS: usize = 1_001;
const FUZZY_MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

/// Return candidate indices ordered by the engine's fuzzy path score.
///
/// # Limits
/// Candidates must be non-empty UTF-8 strings without newlines, since the native interface
/// separates paths by newline. The query must be non-empty and contain no control characters.
/// Input, candidate count, query and output limits are enforced before or after the native call.
/// Unicode case mapping is partial; see `recode_engine.h`. This call is not cancellable.
pub fn fuzzy_rank_indices(
    candidates: &[&str],
    query: &str,
    limit: usize,
) -> Result<Vec<usize>, EngineError> {
    if candidates.len() > FUZZY_MAX_CANDIDATES
        || query.is_empty()
        || query.len() > FUZZY_MAX_QUERY_BYTES
        || query.chars().any(char::is_control)
        || !(1..=FUZZY_MAX_RESULTS).contains(&limit)
    {
        return Err(EngineError::FuzzyInput);
    }
    let mut total = 0usize;
    for candidate in candidates {
        if candidate.is_empty() || candidate.contains('\n') {
            return Err(EngineError::FuzzyInput);
        }
        total = total
            .checked_add(candidate.len())
            .and_then(|value| value.checked_add(1))
            .filter(|value| *value <= FUZZY_MAX_INPUT_BYTES)
            .ok_or(EngineError::FuzzyInput)?;
    }
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let input = candidates.join("\n");
    let mut output = Buffer(EngineBuf {
        ptr: ptr::null_mut(),
        len: 0,
        cap: 0,
    });
    // SAFETY: both UTF-8 slices stay live for their lengths and the output pointer is writable.
    let status = unsafe {
        rce_fuzzy_rank(
            input.as_ptr().cast(),
            input.len(),
            query.as_ptr().cast(),
            query.len(),
            limit as u32,
            &mut output.0,
        )
    };
    if status != 0 {
        return Err(EngineError::Native(status));
    }
    if output.0.ptr.is_null() || output.0.len > FUZZY_MAX_OUTPUT_BYTES {
        return Err(EngineError::InvalidOutput);
    }
    #[derive(serde::Deserialize)]
    struct Ranked {
        results: Vec<Hit>,
    }
    #[derive(serde::Deserialize)]
    struct Hit {
        index: usize,
        path: String,
    }
    // SAFETY: a successful engine call returns len initialized bytes until Buffer is dropped.
    let bytes = unsafe { std::slice::from_raw_parts(output.0.ptr, output.0.len) };
    let ranked: Ranked = serde_json::from_slice(bytes).map_err(|_| EngineError::InvalidOutput)?;
    if ranked.results.len() > limit {
        return Err(EngineError::InvalidOutput);
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut indices = Vec::with_capacity(ranked.results.len());
    for hit in ranked.results {
        if candidates.get(hit.index).copied() != Some(hit.path.as_str()) || !seen.insert(hit.index)
        {
            return Err(EngineError::InvalidOutput);
        }
        indices.push(hit.index);
    }
    Ok(indices)
}

/// An immutable compiled path glob, owned by the text engine.
pub struct Glob(NonNull<c_void>);

impl Glob {
    /// Compile a case-sensitive glob using the syntax in `recode_engine.h`.
    ///
    /// # Limits
    /// Brace expansion is limited to 256 alternatives. Matching is byte-oriented except that
    /// `?` and character classes consume UTF-8 characters.
    pub fn new(pattern: &str) -> Result<Self, EngineError> {
        let mut raw = ptr::null_mut();
        let mut err = Buffer(EngineBuf {
            ptr: ptr::null_mut(),
            len: 0,
            cap: 0,
        });
        // SAFETY: the pattern is readable for its length and the output pointers are valid.
        let status = unsafe {
            rce_glob_new(
                pattern.as_ptr().cast(),
                pattern.len(),
                0,
                &mut raw,
                &mut err.0,
            )
        };
        if status != 0 {
            let message = if !err.0.ptr.is_null() && err.0.len != 0 {
                // SAFETY: the engine owns len initialized error bytes until Buffer drops them.
                let bytes = unsafe { std::slice::from_raw_parts(err.0.ptr, err.0.len) };
                String::from_utf8_lossy(bytes).into_owned()
            } else {
                format!("engine status {status}")
            };
            return Err(match status {
                -1 | -5 => EngineError::GlobPattern(message),
                status if status < 0 => EngineError::Native(status),
                _ => EngineError::InvalidOutput,
            });
        }
        Ok(Self(NonNull::new(raw).ok_or(EngineError::InvalidOutput)?))
    }

    /// Match one path, without recompiling the pattern.
    pub fn matches(&self, path: &str) -> Result<bool, EngineError> {
        // SAFETY: the handle is live and path remains readable for the duration of the call.
        match unsafe { rce_glob_test(self.0.as_ptr(), path.as_ptr().cast(), path.len()) } {
            0 => Ok(false),
            1 => Ok(true),
            status if status < 0 => Err(EngineError::Native(status)),
            _ => Err(EngineError::InvalidOutput),
        }
    }
}

impl Drop for Glob {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful compile and is released exactly once.
        unsafe { rce_glob_free(self.0.as_ptr()) }
    }
}

/// A unified text diff and its observed line counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnifiedDiff {
    pub text: String,
    pub added: u32,
    pub removed: u32,
}

/// Produce a unified diff using the native text engine.
///
/// # Limits
/// The engine accepts at most 64 MiB of input in total. Labels cannot contain NUL bytes, and
/// this wrapper requires the resulting diff to be UTF-8.
pub fn diff_unified(
    before: &[u8],
    after: &[u8],
    old: &str,
    new: &str,
) -> Result<UnifiedDiff, EngineError> {
    diff_unified_with_context(before, after, old, new, 3)
}

/// Format a unified diff between two buffers with an explicit number of unchanged context lines.
pub fn diff_unified_with_context(
    before: &[u8],
    after: &[u8],
    old: &str,
    new: &str,
    context_lines: u32,
) -> Result<UnifiedDiff, EngineError> {
    let old = CString::new(old).map_err(|_| EngineError::InvalidOutput)?;
    let new = CString::new(new).map_err(|_| EngineError::InvalidOutput)?;
    let mut out = Buffer(EngineBuf {
        ptr: ptr::null_mut(),
        len: 0,
        cap: 0,
    });
    let mut added = 0;
    let mut removed = 0;
    // SAFETY: both slices and labels outlive the call, and the output pointers are writable.
    let status = unsafe {
        rce_diff_unified(
            before.as_ptr(),
            before.len(),
            after.as_ptr(),
            after.len(),
            old.as_ptr(),
            new.as_ptr(),
            context_lines,
            &mut out.0,
            &mut added,
            &mut removed,
        )
    };
    if status != 0 {
        return Err(EngineError::Native(status));
    }
    let text = if out.0.len == 0 {
        String::new()
    } else {
        if out.0.ptr.is_null() {
            return Err(EngineError::InvalidOutput);
        }
        // SAFETY: a successful call returns len initialized bytes owned by out.
        let bytes = unsafe { std::slice::from_raw_parts(out.0.ptr, out.0.len) };
        String::from_utf8(bytes.to_vec()).map_err(|_| EngineError::InvalidOutput)?
    };
    Ok(UnifiedDiff {
        text,
        added,
        removed,
    })
}

/// A compiled linear-time regular expression, owned by the text engine.
pub struct Regex(NonNull<c_void>);

// SAFETY: the engine ties a compiled expression to no thread: it holds no thread-local state, and
// it may be used and freed on another thread than the one that compiled it (recode_engine.h).
unsafe impl Send for Regex {}

impl Regex {
    /// Compile with optional literal, ASCII/Latin-1 case folding and whole-word matching.
    pub fn new(
        pattern: &str,
        literal: bool,
        case_insensitive: bool,
        word: bool,
    ) -> Result<Self, EngineError> {
        let flags =
            u32::from(case_insensitive) | (u32::from(literal) << 3) | (u32::from(word) << 4);
        let mut raw = ptr::null_mut();
        let mut err = Buffer(EngineBuf {
            ptr: ptr::null_mut(),
            len: 0,
            cap: 0,
        });
        // SAFETY: the pattern is readable for its length and both output pointers are valid.
        let status = unsafe {
            rce_regex_new(
                pattern.as_ptr().cast(),
                pattern.len(),
                flags,
                &mut raw,
                &mut err.0,
            )
        };
        if status != 0 {
            let message = if !err.0.ptr.is_null() && err.0.len != 0 {
                // SAFETY: a populated error buffer owns len initialized bytes until it is freed.
                let bytes = unsafe { std::slice::from_raw_parts(err.0.ptr, err.0.len) };
                String::from_utf8_lossy(bytes).into_owned()
            } else {
                format!("engine status {status}")
            };
            return Err(EngineError::Pattern(message));
        }
        Ok(Self(NonNull::new(raw).ok_or(EngineError::InvalidOutput)?))
    }

    /// Find the first match at or after start, in byte offsets.
    pub fn find(&self, hay: &[u8], start: usize) -> Result<Option<(usize, usize)>, EngineError> {
        if start > hay.len() {
            return Err(EngineError::InvalidOutput);
        }
        let mut from = 0;
        let mut to = 0;
        // SAFETY: the compiled expression is live, hay is readable, and both offsets are writable.
        let result = unsafe {
            rce_regex_find(
                self.0.as_ptr(),
                hay.as_ptr(),
                hay.len(),
                start,
                &mut from,
                &mut to,
            )
        };
        match result {
            0 => Ok(None),
            1 if from >= start && from <= to && to <= hay.len() => Ok(Some((from, to))),
            _ => Err(EngineError::InvalidOutput),
        }
    }
}

impl Drop for Regex {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful compile and is freed exactly once.
        unsafe { rce_regex_free(self.0.as_ptr()) }
    }
}

/// Byte offsets and one-based lines for a match.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    pub line_start: usize,
    pub line_end: usize,
}

/// The most permissive comparison, or the comparison that found a match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocateRung {
    Exact,
    LineEndings,
    TrailingWhitespace,
    Indentation,
}

impl LocateRung {
    fn number(self) -> i32 {
        match self {
            Self::Exact => 0,
            Self::LineEndings => 1,
            Self::TrailingWhitespace => 2,
            Self::Indentation => 3,
        }
    }
}

/// A nearby window suggested when no match was found.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct NearestMatch {
    pub line_start: usize,
    pub line_end: usize,
    pub similarity: u32,
}

/// Matches from the first comparison that found any, plus its indentation adjustment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocateResult {
    pub rung: LocateRung,
    pub matches: Vec<Match>,
    pub indent_delta: Option<String>,
    pub nearest: Option<NearestMatch>,
}

#[derive(serde::Deserialize)]
struct LocateOutput {
    rung: i32,
    matches: Vec<Match>,
    indent_delta: Option<String>,
    nearest: Option<NearestMatch>,
}

/// Find non-overlapping exact byte matches using the C++ locator.
pub fn locate_exact(hay: &[u8], needle: &[u8]) -> Result<Vec<Match>, EngineError> {
    Ok(locate(hay, needle, LocateRung::Exact)?.matches)
}

/// Find matches, starting with exact bytes and trying comparisons through `max_rung`.
///
/// # Limits
/// Matches from the engine do not overlap. A caller requiring a unique normalized match must
/// check for overlapping alternatives separately. Indentation matching only accepts a common
/// whitespace prefix added to each nonblank line, and reports that prefix for the first match.
pub fn locate(
    hay: &[u8],
    needle: &[u8],
    max_rung: LocateRung,
) -> Result<LocateResult, EngineError> {
    let mut out = Buffer(EngineBuf {
        ptr: ptr::null_mut(),
        len: 0,
        cap: 0,
    });
    // SAFETY: slices stay alive for the call, the output buffer is writable, and max_rung is
    // one of the values in the engine header. Buffer owns the result until it is dropped.
    let status = unsafe {
        rce_locate(
            hay.as_ptr(),
            hay.len(),
            needle.as_ptr(),
            needle.len(),
            max_rung.number(),
            &mut out.0,
        )
    };
    if status != 0 {
        return Err(EngineError::Native(status));
    }
    if out.0.ptr.is_null() || out.0.len == 0 {
        return Err(EngineError::InvalidOutput);
    }
    // SAFETY: a successful engine call returns len initialized bytes owned by out.
    let bytes = unsafe { std::slice::from_raw_parts(out.0.ptr, out.0.len) };
    let parsed: LocateOutput =
        serde_json::from_slice(bytes).map_err(|_| EngineError::InvalidOutput)?;
    let rung = match parsed.rung {
        0 => LocateRung::Exact,
        1 => LocateRung::LineEndings,
        2 => LocateRung::TrailingWhitespace,
        3 => LocateRung::Indentation,
        _ => return Err(EngineError::InvalidOutput),
    };
    if parsed.rung > max_rung.number()
        || parsed.indent_delta.as_ref().is_some_and(|delta| {
            rung != LocateRung::Indentation
                || parsed.matches.is_empty()
                || delta.len() > hay.len()
                || !delta.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
        })
        || (rung == LocateRung::Indentation
            && !parsed.matches.is_empty()
            && parsed.indent_delta.is_none())
        || parsed.nearest.as_ref().is_some_and(|nearest| {
            !parsed.matches.is_empty()
                || nearest.line_start == 0
                || nearest.line_end < nearest.line_start
                || nearest.similarity > 100
        })
    {
        return Err(EngineError::InvalidOutput);
    }
    let mut previous_end = 0;
    for found in &parsed.matches {
        if found.start < previous_end
            || found.start >= found.end
            || found.end > hay.len()
            || found.line_start == 0
            || found.line_end < found.line_start
        {
            return Err(EngineError::InvalidOutput);
        }
        previous_end = found.end;
    }
    Ok(LocateResult {
        rung,
        matches: parsed.matches,
        indent_delta: parsed.indent_delta,
        nearest: parsed.nearest,
    })
}
