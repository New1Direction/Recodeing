//! Structured folding of repetitive passing/progress output for recognized test and build runners.

use super::OUTPUT_OMITTED;
use std::borrow::Cow;
use std::fmt::Write as _;
use std::path::Path;

pub(super) const FOLD_MIN_BYTES: usize = 2048;
const BUILD: &str = "build progress lines";
const TESTS: &str = "passing test lines";
const PKG: &str = "-C --dir --cwd -F --filter --prefix -w --workspace";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RunnerKind {
    Cargo,
    Pytest,
    GoTest,
    NodeTest,
    JestVitest,
    JsPackageTest,
}

#[derive(Clone, Copy)]
struct FoldRun {
    start: usize,
    end: usize,
    lines: usize,
    label: &'static str,
    nl: bool,
}

pub(super) struct FoldPlan {
    out: Vec<FoldRun>,
    err: Vec<FoldRun>,
    lines: usize,
}

pub(super) fn detect_kind(command: &str) -> Option<RunnerKind> {
    let segs = split_segments(command)?;
    let mut it = segs.iter().skip_while(|s| {
        s.is_empty()
            || s.iter().all(|t| is_env(t))
            || has_word("cd export unset set source .", &s[0])
    });
    let kind = classify_segment(it.next()?)?;
    for s in it {
        let silent = s.is_empty() || (s.len() == 1 && matches!(s[0].as_str(), "true" | ":"));
        if !silent && classify_segment(s) != Some(kind) {
            return None;
        }
    }
    Some(kind)
}

pub(super) fn plan(
    kind: RunnerKind,
    raw_out: &str,
    raw_err: &str,
    head: usize,
    tail: usize,
    plen: Option<usize>,
) -> Option<FoldPlan> {
    let kind = resolve_kind(kind, raw_out, raw_err)?;
    let (mut out, mut err) = (scan_stream(kind, raw_out), scan_stream(kind, raw_err));
    if est_len(raw_out.len(), &out, plen) >= raw_out.len() {
        out.clear();
    }
    if est_len(raw_err.len(), &err, plen) >= raw_err.len() {
        err.clear();
    }
    let lines: usize = out.iter().chain(&err).map(|r| r.lines).sum();
    let (eo, ee) = (
        est_len(raw_out.len(), &out, plen),
        est_len(raw_err.len(), &err, plen),
    );
    let (raw_tot, est_tot, cap) = (
        raw_out.len().saturating_add(raw_err.len()),
        eo.saturating_add(ee),
        head.saturating_add(tail),
    );
    let avoids = (raw_out.len() > cap && eo <= cap) || (raw_err.len() > cap && ee <= cap);
    if lines < 4 || est_tot >= raw_tot || (raw_tot - est_tot < 256 && !avoids) {
        return None;
    }
    Some(FoldPlan { out, err, lines })
}

impl FoldPlan {
    pub(super) fn render(
        &self,
        raw_out: &str,
        raw_err: &str,
        log: Option<&Path>,
    ) -> (String, String, usize, usize) {
        let out = apply_runs(raw_out, &self.out, log);
        let err = apply_runs(raw_err, &self.err, log);
        let saved = (raw_out.len().saturating_add(raw_err.len()))
            .saturating_sub(out.len().saturating_add(err.len()));
        (out, err, self.lines, saved)
    }
}

fn flush_seg(segs: &mut Vec<Vec<String>>, seg: &mut Vec<String>, tok: &mut String) {
    if !tok.is_empty() {
        seg.push(std::mem::take(tok));
    }
    if !seg.is_empty() {
        segs.push(std::mem::take(seg));
    }
}

fn split_segments(cmd: &str) -> Option<Vec<Vec<String>>> {
    let (mut segs, mut seg, mut tok, mut q, mut gt) =
        (Vec::new(), Vec::new(), String::new(), 0u8, false);
    let mut it = cmd.chars().peekable();
    while let Some(c) = it.next() {
        match (q, c) {
            (b'\'', '\'') | (b'"', '"') => q = 0,
            (b'"', '\\') if matches!(it.peek(), Some('"' | '\\' | '$' | '`')) => {
                tok.push(it.next()?);
            }
            (qc, _) if qc != 0 => tok.push(c),
            (0, '\'' | '"') => q = c as u8,
            (0, '\\') => {
                if let Some(n) = it.next()
                    && n != '\n'
                {
                    tok.push(n);
                }
            }
            (0, '#') if tok.is_empty() => {
                while it.peek().is_some_and(|&n| n != '\n') {
                    it.next();
                }
            }
            (0, ' ' | '\t' | '\r') if !tok.is_empty() => seg.push(std::mem::take(&mut tok)),
            (0, ' ' | '\t' | '\r') => {}
            (0, ';' | '\n') => flush_seg(&mut segs, &mut seg, &mut tok),
            (0, '|') if it.next_if_eq(&'|').is_some() => flush_seg(&mut segs, &mut seg, &mut tok),
            (0, '&') if it.next_if_eq(&'&').is_some() => flush_seg(&mut segs, &mut seg, &mut tok),
            (0, '&') if gt || it.peek() == Some(&'>') => tok.push('&'),
            (0, '|' | '&') => return None,
            _ => tok.push(c),
        }
        gt = q == 0 && c == '>';
    }
    (q == 0).then(|| {
        flush_seg(&mut segs, &mut seg, &mut tok);
        segs
    })
}

fn at(toks: &[String], i: usize) -> &str {
    toks.get(i).map_or("", String::as_str)
}

fn has_word(list: &str, s: &str) -> bool {
    !s.is_empty() && list.split(' ').any(|w| w == s)
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}

fn base(tok: &str) -> &str {
    let b = tok.rsplit(['/', '\\']).next().unwrap_or(tok);
    b.strip_suffix(".exe").unwrap_or(b)
}

fn is_env(tok: &str) -> bool {
    tok.split_once('=').is_some_and(|(k, _)| {
        let mut b = k.bytes();
        b.next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
            && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
    })
}

fn skip(toks: &[String], mut i: usize, val: &str) -> usize {
    while let Some(t) = toks.get(i).map(String::as_str) {
        if t == "--" {
            return i + 1;
        }
        i = if has_word(val, t) {
            (i + 2).min(toks.len())
        } else if t.starts_with('-') {
            i + 1
        } else {
            break;
        };
    }
    i
}

fn classify_segment(toks: &[String]) -> Option<RunnerKind> {
    let mut i = 0;
    while i < toks.len() {
        if is_env(&toks[i]) {
            i += 1;
            continue;
        }
        match base(&toks[i]) {
            "env" => i = skip(toks, i + 1, "-u --unset -C --chdir -S --split-string"),
            "time" => i = skip(toks, i + 1, "-f -o --format --output"),
            "nice" => i = skip(toks, i + 1, "-n --adjustment"),
            "stdbuf" => i = skip(toks, i + 1, "-i -o -e --input --output --error"),
            "timeout" => i = (skip(toks, i + 1, "-k --kill-after -s --signal") + 1).min(toks.len()),
            "npx" | "bunx" => {
                let j = skip(toks, i + 1, "-p --package");
                if toks[i + 1..j]
                    .iter()
                    .any(|t| matches!(t.as_str(), "-c" | "--call"))
                {
                    return None;
                }
                i = j;
            }
            "uv" | "poetry" | "pdm" => {
                let j = skip(toks, i + 1, "--directory --project -C");
                if at(toks, j) != "run" {
                    return None;
                }
                i = skip(
                    toks,
                    j + 1,
                    "-p --python --with --with-editable --extra --group --directory --project --package --env-file -C",
                );
            }
            "pnpm" | "yarn" => {
                let j = skip(toks, i + 1, PKG);
                match at(toks, j) {
                    "exec" => i = j + 1 + usize::from(at(toks, j + 1) == "--"),
                    "test" => break,
                    "run" if at(toks, j + 1) == "test" => break,
                    "" => return None,
                    _ => i = j,
                }
            }
            _ => break,
        }
    }
    let rest = toks.get(i..).filter(|r| !r.is_empty() && !forbidden(r))?;
    let (bin, args) = (base(&rest[0]), &rest[1..]);
    match bin {
        "cargo" => {
            let j = skip(
                args,
                usize::from(at(args, 0).starts_with('+')),
                "--color --config -Z -C --manifest-path",
            );
            match at(args, j) {
                "test" | "build" | "check" | "clippy" => Some(RunnerKind::Cargo),
                "nextest" => (at(
                    args,
                    skip(args, j + 1, "--manifest-path --config-file -P --profile"),
                ) != "list")
                    .then_some(RunnerKind::Cargo),
                _ => None,
            }
        }
        "pytest" | "py.test" => Some(RunnerKind::Pytest),
        _ if bin
            .strip_prefix("python")
            .is_some_and(|r| r.bytes().all(|b| b.is_ascii_digit() || b == b'.')) =>
        {
            let mut j = 0;
            while j < args.len() {
                let t = &args[j];
                if t.starts_with("-c") || t == "--" {
                    return None;
                }
                if t == "-m" {
                    return (at(args, j + 1) == "pytest").then_some(RunnerKind::Pytest);
                }
                if t == "-mpytest" {
                    return Some(RunnerKind::Pytest);
                }
                j += if matches!(t.as_str(), "-W" | "-X") {
                    2
                } else if t.starts_with('-') {
                    1
                } else {
                    return None;
                };
            }
            None
        }
        "gotestsum" => Some(RunnerKind::GoTest),
        "go" => (at(args, 0) == "test").then_some(RunnerKind::GoTest),
        "node" => {
            let mut j = 0;
            while j < args.len() {
                let t = args[j].as_str();
                if has_word("-e --eval -p --print --", t) {
                    return None;
                }
                if t == "--test" {
                    return Some(RunnerKind::NodeTest);
                }
                j += if has_word(
                    "-r --require --import --loader -C --conditions --env-file",
                    t,
                ) {
                    2
                } else if t.starts_with('-') {
                    1
                } else {
                    return None;
                };
            }
            None
        }
        "jest" | "vitest" => Some(RunnerKind::JestVitest),
        "npm" | "pnpm" | "yarn" => {
            let j = skip(args, 0, PKG);
            (at(args, j) == "test" || (at(args, j) == "run" && at(args, j + 1) == "test"))
                .then_some(RunnerKind::JsPackageTest)
        }
        _ => None,
    }
}

fn forbidden(toks: &[String]) -> bool {
    toks.iter().enumerate().any(|(i, tok)| {
        let t = tok.as_str();
        has_word("--json -json --list --collect-only --co", t)
            || "--format --message-format --reporter --test-reporter"
                .split(' ')
                .any(|f| {
                    t.strip_prefix(f).is_some_and(|r| r.starts_with("=json"))
                        || (t == f && at(toks, i + 1).starts_with("json"))
                })
    })
}

fn resolve_kind(kind: RunnerKind, out: &str, err: &str) -> Option<RunnerKind> {
    if kind != RunnerKind::JsPackageTest {
        return Some(kind);
    }
    for raw in out.split_inclusive('\n').chain(err.split_inclusive('\n')) {
        let Some(b) = safe_body(raw) else { continue };
        let c = strip_ansi(b);
        let t = c.trim_start();
        if t.starts_with("Test Suites:") || t.starts_with("Test Files ") {
            return Some(RunnerKind::JestVitest);
        }
        if t.starts_with("ℹ tests ") {
            return Some(RunnerKind::NodeTest);
        }
    }
    None
}

fn scan_stream(kind: RunnerKind, stream: &str) -> Vec<FoldRun> {
    let mut off = 0;
    let lines: Vec<_> = stream
        .split_inclusive('\n')
        .map(|s| {
            let o = off;
            off += s.len();
            (o, s)
        })
        .collect();
    let (mut fail, mut perm, mut runs, mut cur) = (false, false, Vec::new(), None::<FoldRun>);
    let push = |cur: &mut Option<FoldRun>, runs: &mut Vec<FoldRun>| {
        if let Some(r) = cur.take()
            && r.lines >= 2
            && (r.end - r.start) > mlen(&r, None)
        {
            runs.push(r);
        }
    };
    for (idx, &(o, raw)) in lines.iter().enumerate() {
        let next = lines.get(idx + 1).map(|&(_, s)| s);
        let lbl = safe_body(raw)
            .and_then(|b| classify_line(kind, &mut fail, &mut perm, &strip_ansi(b), next));
        match (lbl, &mut cur) {
            (Some(l), Some(r)) if r.label == l => {
                r.end = o + raw.len();
                r.lines += 1;
                r.nl = raw.ends_with('\n');
            }
            (Some(l), _) => {
                push(&mut cur, &mut runs);
                cur = Some(FoldRun {
                    start: o,
                    end: o + raw.len(),
                    lines: 1,
                    label: l,
                    nl: raw.ends_with('\n'),
                });
            }
            (None, _) => push(&mut cur, &mut runs),
        }
    }
    push(&mut cur, &mut runs);
    runs
}

fn safe_body(raw: &str) -> Option<&str> {
    let b = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw);
    (!b.contains('\r') && !b.contains("bytes left out") && !b.contains(OUTPUT_OMITTED)).then_some(b)
}

fn strip_ansi(s: &str) -> Cow<'_, str> {
    if !s.contains('\x1b') {
        return Cow::Borrowed(s);
    }
    let (b, mut out, mut c, mut i) = (s.as_bytes(), String::with_capacity(s.len()), 0, 0);
    while i < b.len() {
        if b[i] != 0x1b {
            i += 1;
            continue;
        }
        out.push_str(&s[c..i]);
        i += 1;
        if b.get(i) == Some(&b'[') {
            i += 1;
            while b.get(i).is_some_and(|x| (0x20..=0x3f).contains(x)) {
                i += 1;
            }
            i += usize::from(b.get(i).is_some_and(|x| (0x40..=0x7e).contains(x)));
        } else if b.get(i) == Some(&b']') {
            i += 1;
            while i < b.len() && b[i] != 0x07 && !(b[i] == 0x1b && b.get(i + 1) == Some(&b'\\')) {
                i += 1;
            }
            if b.get(i) == Some(&0x07) {
                i += 1;
            } else if b.get(i) == Some(&0x1b) && b.get(i + 1) == Some(&b'\\') {
                i += 2;
            }
        } else {
            i += usize::from(b.get(i).is_some_and(|x| (0x20..=0x7e).contains(x)));
        }
        c = i;
    }
    out.push_str(&s[c..]);
    Cow::Owned(out)
}

fn is_check(t: &str) -> bool {
    t.strip_prefix('✔')
        .or_else(|| t.strip_prefix('✓'))
        .is_some_and(|r| r.starts_with(char::is_whitespace) && !r.trim().is_empty())
}

fn is_timing(s: &str) -> bool {
    let t = s.trim();
    let x = t
        .strip_prefix('<')
        .and_then(|v| v.strip_suffix('>'))
        .or_else(|| t.strip_prefix('(').and_then(|v| v.strip_suffix(')')));
    x.is_some_and(|v| v.ends_with('s') && v.bytes().any(|c| c.is_ascii_digit()))
}

fn perm_latch(kind: RunnerKind, clean: &str, t: &str) -> bool {
    match kind {
        RunnerKind::Pytest => {
            let l = clean.trim_start();
            t.contains("=== FAILURES ===")
                || t.contains("=== ERRORS ===")
                || t.contains("=== short test summary info ===")
                || (l.starts_with("___") && l.trim_start_matches('_').starts_with(' '))
                || t.starts_with("Traceback (most recent call last):")
        }
        RunnerKind::GoTest => {
            t.starts_with("panic:") || t.starts_with("fatal error:") || t.starts_with("goroutine ")
        }
        RunnerKind::NodeTest => t.contains("failing tests:"),
        RunnerKind::JestVitest => {
            t.contains("Summary of all failing tests")
                || t.contains("Failed Tests")
                || t.starts_with("● ")
        }
        RunnerKind::Cargo | RunnerKind::JsPackageTest => false,
    }
}

fn classify_line(
    kind: RunnerKind,
    fail: &mut bool,
    off: &mut bool,
    clean: &str,
    next: Option<&str>,
) -> Option<&'static str> {
    let t = clean.trim();
    if *off || perm_latch(kind, clean, t) {
        *off = true;
        return None;
    }
    match kind {
        RunnerKind::Cargo => {
            if t.starts_with("test result:") {
                *fail = false;
                return None;
            }
            if t == "failures:"
                || (t.starts_with("---- ")
                    && (t.ends_with(" stdout ----") || t.ends_with(" stderr ----")))
            {
                *fail = true;
                return None;
            }
            if *fail
                || "error warning note: help: --> Finished Running Doc-tests"
                    .split(' ')
                    .any(|p| t.starts_with(p))
            {
                return None;
            }
            if let Some((n, s)) = clean
                .strip_prefix("test ")
                .and_then(|r| r.rsplit_once(" ... "))
            {
                let s = s.trim_end();
                if !n.trim().is_empty()
                    && (s == "ok" || is_timing(s.strip_prefix("ok ").unwrap_or("")))
                {
                    return Some(TESTS);
                }
            }
            if let Some((d, r)) = t.strip_prefix("PASS [").and_then(|a| a.split_once(']'))
                && d.trim().ends_with('s')
                && d.bytes().any(|c| c.is_ascii_digit())
                && r.starts_with(' ')
                && !r.trim().is_empty()
            {
                return Some(TESTS);
            }
            let mut w = t.split_whitespace();
            let (w0, w1, w2) = (
                w.next().unwrap_or(""),
                w.next().unwrap_or(""),
                w.next().unwrap_or(""),
            );
            let step = has_word("Compiling Checking Fresh Downloaded Documenting", w0)
                && w2.starts_with('v')
                && w2.as_bytes().get(1).is_some_and(u8::is_ascii_digit);
            let lock = w0 == "Locking" && all_digits(w1) && matches!(w2, "package" | "packages");
            (step
                || lock
                || t == "Downloading crates ..."
                || (w0 == "Updating" && t.ends_with(" index")))
            .then_some(BUILD)
        }
        RunnerKind::Pytest => {
            let core = t
                .strip_suffix("%]")
                .and_then(|b| b.rsplit_once('['))
                .and_then(|(h, p)| {
                    (p.trim().len() <= 3 && all_digits(p.trim())).then_some(h.trim_end())
                })
                .unwrap_or(t);
            let v = !core.starts_with("::")
                && core.contains("::")
                && core.ends_with(" PASSED")
                && !core.starts_with("FAILED ")
                && !core.starts_with("ERROR ");
            let d = core.split_once(' ').is_some_and(|(p, x)| {
                p.len() > 3
                    && p.ends_with(".py")
                    && !p.contains("::")
                    && !x.trim().is_empty()
                    && x.trim().bytes().all(|c| c == b'.')
            });
            (v || d).then_some(TESTS)
        }
        RunnerKind::GoTest => {
            if t.starts_with("--- FAIL:") {
                *fail = true;
                return None;
            }
            let ok_pkg = clean.starts_with("ok  \t") || clean.starts_with("ok\t");
            if clean.starts_with("=== RUN ") || ok_pkg {
                *fail = false;
            }
            if *fail {
                return None;
            }
            if let Some(name) = t.strip_prefix("=== RUN ").map(str::trim) {
                return (!name.is_empty()
                    && next.and_then(safe_body).is_some_and(|b| {
                        strip_ansi(b)
                            .trim()
                            .strip_prefix("--- PASS: ")
                            .and_then(|a| a.strip_prefix(name))
                            .is_some_and(|x| x.starts_with(" ("))
                    }))
                .then_some(TESTS);
            }
            let no_t = (clean.starts_with("?   \t") || clean.starts_with("?\t"))
                && t.ends_with("[no test files]");
            (t.starts_with("--- PASS: ") || ok_pkg || no_t).then_some(TESTS)
        }
        RunnerKind::NodeTest => {
            let tap = t.strip_prefix("ok ").is_some_and(|a| {
                let r = a.trim_start();
                let u = r.to_ascii_uppercase();
                all_digits(r.split_whitespace().next().unwrap_or(""))
                    && !u.contains("# SKIP")
                    && !u.contains("# TODO")
            });
            (is_check(t) || tap).then_some(TESTS)
        }
        RunnerKind::JestVitest => (is_check(t)
            || t.strip_prefix("PASS ")
                .is_some_and(|r| !r.trim().is_empty()))
        .then_some(TESTS),
        RunnerKind::JsPackageTest => None,
    }
}

fn mlen(r: &FoldRun, plen: Option<usize>) -> usize {
    let base = 18 + r.lines.to_string().len() + r.label.len() + usize::from(r.nl);
    plen.map_or(base, |p| base + 32 + p)
}

fn est_len(raw: usize, runs: &[FoldRun], plen: Option<usize>) -> usize {
    runs.iter().enumerate().fold(raw, |acc, (i, r)| {
        acc.saturating_sub(r.end - r.start) + mlen(r, plen.filter(|_| i == 0))
    })
}

fn apply_runs(s: &str, runs: &[FoldRun], log: Option<&Path>) -> String {
    let (mut out, mut cur) = (String::with_capacity(s.len().min(8192)), 0);
    for (i, r) in runs.iter().enumerate() {
        out.push_str(&s[cur..r.start]);
        let (n, l, nl) = (r.lines, r.label, if r.nl { "\n" } else { "" });
        match log.filter(|_| i == 0) {
            Some(p) => {
                let _ = write!(
                    out,
                    "... [folded {n} {l}; full redacted output saved to {}] ...{nl}",
                    p.display()
                );
            }
            None => {
                let _ = write!(out, "... [folded {n} {l}] ...{nl}");
            }
        }
        cur = r.end;
    }
    out.push_str(&s[cur..]);
    out
}

#[cfg(test)]
#[path = "fold_tests.rs"]
mod tests;
