/*
 * recode_engine.h - the C++ engine of Recodeing, behind a C ABI.
 *
 * C++20 inside, plain C at the boundary. No dependencies beyond the standard library.
 * Modules:
 *
 *   regex   a linear-time regex engine (Pike VM with a literal prefilter). No backtracking, so a
 *           pattern written by a model cannot hang a search.
 *   search  experimental serial line search over a directory tree.
 *   files   list files by glob, newest first; rank file paths against a fuzzy query.
 *   glob    one glob against one path.
 *   diff    line diff, unified diff output, unified patch application, and the edit locator
 *           behind edit_file.
 *   html    HTML to Markdown, for fetch_page.
 *
 * ABI rules
 *   - Every function returns rce_status unless documented otherwise. 0 is success, negative is failure.
 *   - No C++ exception crosses this boundary: every entry point catches everything and returns a code.
 *   - Inputs are (pointer, length) pairs and need not be NUL-terminated unless typed `const char *`
 *     with no length, in which case they are NUL-terminated UTF-8. A NULL pointer with length 0 is
 *     a valid empty input.
 *   - Option structs start with struct_size; set it to sizeof(the struct).
 *   - Variable-size results come back as JSON text in an rce_buf owned by the caller and released
 *     with rce_buf_free. JSON is UTF-8; bytes that are not valid UTF-8 (in a path or a line of a
 *     file) are replaced with U+FFFD and the enclosing record carries "lossy": true.
 *   - All functions are thread-safe. A compiled rce_regex may be used from many threads at once.
 *   - Results are deterministic for the same tree and inputs, except search elapsed time and
 *     time-limited partial results.
 */
#ifndef RECODE_ENGINE_H
#define RECODE_ENGINE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RCE_ABI_VERSION 1u

typedef int32_t rce_status;
#define RCE_OK 0
#define RCE_E_INVAL (-1)     /* a NULL or malformed argument */
#define RCE_E_NOMEM (-2)
#define RCE_E_IO (-3)        /* the root directory could not be read */
#define RCE_E_REGEX (-4)     /* the pattern is invalid or uses an unsupported construct */
#define RCE_E_LIMIT (-5)     /* a size or complexity limit was exceeded */
#define RCE_E_CONFLICT (-6)  /* a patch did not apply */
#define RCE_E_CANCELLED (-7)
#define RCE_E_INTERNAL (-8)  /* a bug; the message says where */

uint32_t rce_abi_version(void);

/* A short static English description of a status code. Never NULL. */
const char *rce_status_str(rce_status status);

/* A byte buffer handed to the caller. ptr[len] is a NUL for convenience; len does not count it.
 * A zeroed rce_buf is a valid empty buffer. */
typedef struct rce_buf {
  uint8_t *ptr;
  size_t len;
  size_t cap;
} rce_buf;

void rce_buf_free(rce_buf *buf);

/* A flag another thread can raise to stop a running search. */
typedef struct rce_cancel rce_cancel;
rce_cancel *rce_cancel_new(void);
void rce_cancel_trigger(rce_cancel *cancel); /* any thread; idempotent */
void rce_cancel_free(rce_cancel *cancel);    /* NULL is allowed */

/* ============================================================================================
 * regex
 * ========================================================================================== */

typedef struct rce_regex rce_regex;

#define RCE_RX_ICASE 1u     /* case-insensitive (Unicode simple folding for ASCII and Latin-1; ASCII elsewhere) */
#define RCE_RX_MULTILINE 2u /* ^ and $ match at line boundaries */
#define RCE_RX_DOTALL 4u    /* . matches \n */
#define RCE_RX_LITERAL 8u   /* the pattern is plain text, not a regex */
#define RCE_RX_WORD 16u     /* only match where both ends are word boundaries */

/* Compile a pattern. Supported syntax (the common subset of Rust's `regex` crate, so results can
 * be checked against it):
 *   literals; escapes \n \r \t \f \v \0 \xHH \x{H..} \u{H..} and \ before any punctuation;
 *   .                      any character except \n (any character with DOTALL)
 *   [abc] [a-z] [^x] and POSIX classes [[:alpha:]] etc. inside brackets
 *   \d \D \w \W \s \S      ASCII digit, word and space classes
 *   \b \B                  ASCII word boundary and its negation
 *   ^ $ \A \z              anchors
 *   x* x+ x? x{n} x{n,} x{n,m}   greedy, and lazy with a trailing ?
 *   (x) (?:x) (?P<name>x) (?<name>x)   groups (captures are parsed but not reported)
 *   x|y                    alternation
 *   (?i) (?m) (?s) (?U) (?x) and scoped forms (?i:x), also negated (?-i)
 * Matching is leftmost-first, the same as Rust's `regex` crate and Perl.
 * Input is treated as UTF-8: . and classes consume one whole character; an invalid byte counts as
 * one character that only a negated class or . can match.
 * Not supported, reported as RCE_E_REGEX with a message naming the construct: look-ahead,
 * look-behind, back-references, possessive quantifiers, atomic groups, Unicode property classes
 * (\p{..}). A counted repetition that would expand past the program size limit is RCE_E_LIMIT.
 * err (may be NULL) receives a one-line message on failure, including the byte offset. */
rce_status rce_regex_new(const char *pattern, size_t len, uint32_t flags, rce_regex **out, rce_buf *err);

/* Find the leftmost match in hay[start..len). Returns 1 and sets the half-open byte range
 * [*match_start, *match_end) when found, 0 when not. Runs in O(len * program size) time. */
int32_t rce_regex_find(const rce_regex *regex, const uint8_t *hay, size_t len, size_t start,
                       size_t *match_start, size_t *match_end);

void rce_regex_free(rce_regex *regex); /* NULL is allowed */

/* ============================================================================================
 * walking a tree
 * ========================================================================================== */

typedef struct rce_walk_opts {
  uint32_t struct_size;
  const char *root;          /* directory to walk, or a single file. Required. */
  const char *const *globs;  /* NULL-terminated include globs relative to root; a leading "!" excludes.
                                NULL or empty = everything. Later entries win. */
  int32_t no_ignore;         /* must be 1: ignore files are not implemented */
  int32_t skip_hidden;       /* 1 = skip names starting with "." (default 0: dotfiles are searched) */
  int32_t follow_symlinks;   /* must be 0; symlinks are skipped */
  uint32_t max_depth;        /* 0 = up to 64 levels */
  uint64_t max_file_bytes;   /* files larger than this are skipped by content search; 0 = 8 MiB */
  uint32_t threads;          /* reserved; this implementation is serial */
} rce_walk_opts;

/* Experimental limits: no_ignore must be 1 and follow_symlinks must be 0, or the call returns
 * RCE_E_INVAL. Ignore-file parsing is not implemented. The .git directory is always skipped.
 * The walker is serial and rejects trees over 100,000 entries, or deeper than 64 levels when
 * max_depth is 0. It returns an error for unreadable entries rather than reporting a complete
 * result. Path checks can race concurrent filesystem changes; this is not a security boundary. */

/* ============================================================================================
 * search
 * ========================================================================================== */

typedef struct rce_search_opts {
  uint32_t struct_size;
  const char *pattern;       /* required */
  size_t pattern_len;
  uint32_t regex_flags;      /* RCE_RX_* */
  uint32_t before;           /* context lines before each match */
  uint32_t after;            /* context lines after each match */
  uint32_t max_matches;      /* total matching lines returned; 0 = 250 */
  uint32_t max_per_file;     /* matching lines returned per file; 0 = 50 */
  uint32_t max_line_bytes;   /* longer lines are cut with a marker; 0 = 400 */
  int32_t files_only;        /* 1 = report each matching file once, with its match count */
  uint32_t deadline_ms;      /* wall-clock limit for the whole search; 0 = 20000 */
} rce_search_opts;

/* Search file contents under walk->root. Patterns that can match a newline return RCE_E_INVAL;
 * this implementation searches individual lines. max_file_bytes is limited to 64 MiB, and a file
 * with more than 500,000 lines returns RCE_E_LIMIT.
 * Deadlines and cancellation are checked between operations, not during an individual file
 * read or regex match. Output is limited to 16 MiB. In files_only mode, match caps do not limit
 * the file counts. Files containing a NUL byte in their first 8 KiB are
 * binary and skipped. A UTF-8 byte-order mark is not part of the first line.
 * Results are sorted by path (byte order), then by line. out receives JSON:
 *   {"matches":[{"path":"src/a.rs","line":12,"col":5,"text":"...","submatches":[[4,9]],
 *                "before":["..."],"after":["..."],"cut":false}],
 *    "files":[{"path":"src/a.rs","count":3}],     (files_only: matches is empty and files is filled)
 *    "files_searched":120,"files_matched":4,"files_skipped_binary":2,"files_skipped_large":0,
 *    "matches_seen":17,"truncated":false,"timed_out":false,"elapsed_ms":12}
 * path is relative to root and uses "/". line and col are 1-based; col and submatches count bytes
 * within the (uncut) line. "truncated" is true when a cap hid results; "matches_seen" still counts
 * every matching line found before the search stopped.
 * cancel may be NULL. Returns RCE_E_CANCELLED if it was triggered. err (may be NULL) receives a
 * message on failure. */
rce_status rce_search(const rce_walk_opts *walk, const rce_search_opts *opts, const rce_cancel *cancel,
                      rce_buf *out, rce_buf *err);

/* ============================================================================================
 * files
 * ========================================================================================== */

#define RCE_SORT_PATH 0  /* byte order of the relative path */
#define RCE_SORT_MTIME 1 /* most recently modified first; ties by path */

/* List files under walk->root that pass the globs and ignore rules. out receives JSON:
 *   {"files":[{"path":"src/a.rs","size":120,"mtime_ms":1731200000000}],"total":812,"truncated":true}
 * limit 0 = 1000. offset skips that many entries after sorting. "total" counts every file that
 * matched before limit and offset were applied. */
rce_status rce_files(const rce_walk_opts *walk, int32_t sort, uint32_t limit, uint32_t offset,
                     const rce_cancel *cancel, rce_buf *out, rce_buf *err);

/* Rank candidates against a fuzzy query (fzf v2 scoring, path scheme, integer scores, smart case:
 * case-insensitive unless the query contains a recognized uppercase letter). Uppercase detection and
 * folding cover ASCII, most Latin-1 and Latin Extended-A, and parts of Greek and Cyrillic; full
 * Unicode case mapping is not implemented. U+0130 is recognized as uppercase but remains exact.
 * candidates is a list of paths
 * separated by "\n". out receives JSON, best first, ties by shorter path then byte order:
 *   {"results":[{"index":3,"path":"src/agent/loop.rs","score":142,"positions":[4,5,10]}]}
 * index is the 0-based position of the candidate in the input; positions are byte offsets of the
 * matched characters. An empty query returns the first `limit` candidates with score 0.
 * limit 0 = 50. */
rce_status rce_fuzzy_rank(const char *candidates, size_t candidates_len, const char *query, size_t query_len,
                          uint32_t limit, rce_buf *out);

/* Walk and rank in one call: the candidates are the files rce_files would list. Same JSON shape
 * (without "index"). */
rce_status rce_fuzzy_files(const rce_walk_opts *walk, const char *query, size_t query_len, uint32_t limit,
                           const rce_cancel *cancel, rce_buf *out, rce_buf *err);

/* ============================================================================================
 * glob
 * ========================================================================================== */

#define RCE_GLOB_ICASE 1u /* ASCII case-insensitive */

/* Does `glob` match `path`? Returns 1 yes, 0 no, negative rce_status for a malformed glob.
 * Syntax: "*" (not across "/"), "?" (one character, not "/"), "[abc]" "[a-z]" "[!x]" "[^x]",
 * "**" as a whole path segment (any number of directories), "{a,b}" alternation (nesting allowed,
 * at most 256 expansions), and backslash to escape. A glob without "/" matches the basename at any
 * depth; a glob with "/" matches the whole relative path. */
int32_t rce_glob_match(const char *glob, size_t glob_len, const char *path, size_t path_len, uint32_t flags);

/* Compile once and test many paths. The immutable handle may be used from multiple threads.
 * The syntax and match rules are identical to rce_glob_match. On failure, *out is NULL and
 * err (if non-NULL) receives a message; release it with rce_buf_free. A NULL path with zero
 * length is the empty path. rce_glob_test returns 1, 0, or a negative status; free accepts NULL. */
typedef struct rce_glob rce_glob;
rce_status rce_glob_new(const char *glob, size_t glob_len, uint32_t flags, rce_glob **out, rce_buf *err);
int32_t rce_glob_test(const rce_glob *glob, const char *path, size_t path_len);
void rce_glob_free(rce_glob *glob);

/* ============================================================================================
 * diff
 * ========================================================================================== */

/* Unified diff of a (old) against b (new), by lines, with `context` lines around each change
 * (0 = 3). Headers are "--- <label_a>" and "+++ <label_b>". Lines keep their own terminators;
 * a last line without one is followed by "\ No newline at end of file". out is empty when the
 * inputs are equal. added and removed (may be NULL) receive line counts. Inputs larger than
 * 64 MiB together are RCE_E_LIMIT. */
rce_status rce_diff_unified(const uint8_t *a, size_t a_len, const uint8_t *b, size_t b_len,
                            const char *label_a, const char *label_b, uint32_t context,
                            rce_buf *out, uint32_t *added, uint32_t *removed);

/* Apply a unified diff for one file to `orig`. Hunks are searched nearest their stated lines,
 * adjusted by the previous hunk's offset. Before the first hunk, a later hunk with exactly one
 * exact match may supply an initial offset hint for an otherwise ambiguous earlier hunk. Ties
 * favor the later position. A no-final-newline marker requires placement at the file's end.
 * With fuzz > 0 up to that many leading and trailing context lines may be ignored (at most 3).
 * Either every hunk applies, or nothing is produced and the call returns RCE_E_CONFLICT with
 * err naming the first hunk that failed and the nearest text. Repeated identical contexts can
 * still be ambiguous; callers should review the resulting changes.
 * info (may be NULL) receives JSON: {"hunks":2,"offsets":[0,-3],"fuzz_used":[0,1]}. */
rce_status rce_patch_apply(const uint8_t *orig, size_t orig_len, const uint8_t *patch, size_t patch_len,
                           uint32_t fuzz, rce_buf *out, rce_buf *info, rce_buf *err);

#define RCE_LOCATE_EXACT 0      /* byte-for-byte */
#define RCE_LOCATE_LINE_ENDINGS 1 /* CRLF and LF treated alike */
#define RCE_LOCATE_TRAILING_WS 2  /* also ignoring spaces and tabs at line ends */
#define RCE_LOCATE_INDENT 3       /* also ignoring a common change of leading whitespace */

/* Find where `needle` occurs in `hay`, for edit_file. Tries each rung from RCE_LOCATE_EXACT up to
 * max_rung and stops at the first rung with at least one match. out receives JSON:
 *   {"rung":0,"matches":[{"start":120,"end":188,"line_start":7,"line_end":9}],
 *    "indent_delta":"    ",                      (rung 3 only: what to prepend to each new line)
 *    "nearest":{"line_start":40,"line_end":42,"similarity":81}}   (only when there is no match)
 * start/end are byte offsets in hay covering whole matched text (whole lines for rungs above 0).
 * "nearest" is the most similar window of the same line count, with similarity in percent, so the
 * caller can show the model what the file really says. An empty needle is RCE_E_INVAL. */
rce_status rce_locate(const uint8_t *hay, size_t hay_len, const uint8_t *needle, size_t needle_len,
                      int32_t max_rung, rce_buf *out);

/* ============================================================================================
 * html
 * ========================================================================================== */

/* Convert an HTML document to Markdown for a model to read. Tolerant of broken markup.
 *   - drops script, style, noscript, template, svg, iframe, form controls and comments;
 *   - prefers the content of <main> or <article> when present, and drops <nav>, <header>,
 *     <footer> and <aside> otherwise found at the top level;
 *   - headings, paragraphs, emphasis, links (made absolute against base_url when given), images
 *     as ![alt](src), ordered and unordered lists with nesting, blockquotes, <pre>/<code> as
 *     fenced blocks (language taken from class="language-x"), tables as pipe tables, <br>, <hr>;
 *   - decodes character references; collapses whitespace outside <pre>;
 *   - the title, when present, becomes a leading "# " heading unless the body starts with the
 *     same heading.
 * Input is UTF-8 (other encodings must be transcoded by the caller). base_url may be NULL. */
rce_status rce_html_to_markdown(const uint8_t *html, size_t html_len, const char *base_url, rce_buf *out);

#ifdef __cplusplus
}
#endif

#endif /* RECODE_ENGINE_H */
