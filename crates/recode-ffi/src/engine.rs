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
}

impl recode_core::Coded for EngineError {
    fn code(&self) -> &'static str {
        match self {
            Self::Native(_) => "engine_error",
            Self::InvalidOutput => "engine_invalid_output",
            Self::Pattern(_) => "invalid_pattern",
        }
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
            3,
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

/// Byte offsets and one-based lines for an exact match.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(serde::Deserialize)]
struct LocateOutput {
    matches: Vec<Match>,
}

/// Find non-overlapping exact byte matches using the C++ locator.
pub fn locate_exact(hay: &[u8], needle: &[u8]) -> Result<Vec<Match>, EngineError> {
    let mut out = Buffer(EngineBuf {
        ptr: ptr::null_mut(),
        len: 0,
        cap: 0,
    });
    // SAFETY: slices stay alive for the call, the output buffer is writable, and rung 0 asks
    // for exact matches only. The engine owns the returned buffer until Buffer drops it.
    let status = unsafe {
        rce_locate(
            hay.as_ptr(),
            hay.len(),
            needle.as_ptr(),
            needle.len(),
            0,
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
    Ok(parsed.matches)
}
