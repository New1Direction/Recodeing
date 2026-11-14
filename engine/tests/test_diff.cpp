// Tests for the diff module: rce_diff_unified, rce_patch_apply and rce_locate.
//
// Diffs are checked three ways: against expected text for each rule in the header, by a strict
// reader of the unified format written in this file (so the diff tests do not lean on the engine's
// own patch code), and by patch(1) when the machine has one.
#include "check.hpp"
#include "recode_engine.h"

#include <atomic>
#include <cerrno>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <string_view>
#include <thread>
#include <vector>

#include <dirent.h>
#include <fcntl.h>
#include <spawn.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

extern char** environ;

namespace {

using namespace std::string_view_literals;

// ---- calling the engine -------------------------------------------------------------------------

const uint8_t* bytes(std::string_view text) { return reinterpret_cast<const uint8_t*>(text.data()); }

std::string take(rce_buf& buf) {
  std::string text = buf.ptr == nullptr ? std::string() : std::string(reinterpret_cast<const char*>(buf.ptr), buf.len);
  rce_buf_free(&buf);
  return text;
}

struct Diff {
  rce_status status = RCE_OK;
  std::string text;
  uint32_t added = 99;
  uint32_t removed = 99;
};

Diff diff(std::string_view a, std::string_view b, uint32_t context = 3, const char* label_a = "a",
          const char* label_b = "b") {
  rce_buf out{};
  Diff result;
  result.status = rce_diff_unified(bytes(a), a.size(), bytes(b), b.size(), label_a, label_b, context, &out,
                                   &result.added, &result.removed);
  result.text = take(out);
  return result;
}

struct Patched {
  rce_status status = RCE_OK;
  bool out_is_null = false;
  std::string out;
  std::string info;
  std::string err;
};

Patched apply_patch(std::string_view orig, std::string_view patch, uint32_t fuzz = 0) {
  rce_buf out{};
  rce_buf info{};
  rce_buf err{};
  Patched result;
  result.status = rce_patch_apply(bytes(orig), orig.size(), bytes(patch), patch.size(), fuzz, &out, &info, &err);
  result.out_is_null = out.ptr == nullptr;
  result.out = take(out);
  result.info = take(info);
  result.err = take(err);
  return result;
}

struct Located {
  rce_status status = RCE_OK;
  std::string json;
};

Located locate(std::string_view hay, std::string_view needle, int32_t max_rung = RCE_LOCATE_INDENT) {
  rce_buf out{};
  Located result;
  result.status = rce_locate(bytes(hay), hay.size(), bytes(needle), needle.size(), max_rung, &out);
  result.json = take(out);
  return result;
}

bool contains(std::string_view text, std::string_view part) { return text.find(part) != std::string_view::npos; }

std::string with_headers(std::string_view hunks) { return "--- a\n+++ b\n" + std::string(hunks); }

double seconds_since(std::chrono::steady_clock::time_point start) {
  return std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count();
}

// Generous enough for a sanitizer build on a busy machine, tight enough to catch quadratic work.
constexpr double kSlow = 20.0;

// ---- a strict reader of unified diffs -----------------------------------------------------------

std::vector<std::string_view> lines_of(std::string_view text) {
  std::vector<std::string_view> lines;
  size_t pos = 0;
  while (pos < text.size()) {
    const size_t hit = text.find('\n', pos);
    const size_t end = hit == std::string_view::npos ? text.size() : hit + 1;
    lines.push_back(text.substr(pos, end - pos));
    pos = end;
  }
  return lines;
}

bool read_uint(std::string_view& rest, uint64_t& value) {
  size_t digits = 0;
  value = 0;
  while (digits < rest.size() && rest[digits] >= '0' && rest[digits] <= '9') {
    value = value * 10 + static_cast<uint64_t>(rest[digits] - '0');
    digits++;
  }
  rest.remove_prefix(digits);
  return digits > 0 && digits < 15;
}

struct Range {
  uint64_t start = 0;
  uint64_t count = 1;
  // 0-based index of the first line covered; an empty range names the line before it.
  uint64_t begin() const { return count == 0 ? start : start - 1; }
};

bool read_range(std::string_view& rest, char sign, Range& range) {
  if (rest.empty() || rest[0] != sign) return false;
  rest.remove_prefix(1);
  if (!read_uint(rest, range.start)) return false;
  if (rest.starts_with(",")) {
    rest.remove_prefix(1);
    // The format leaves ",1" out; writing it would be a different (if equivalent) diff.
    if (!read_uint(rest, range.count) || range.count == 1) return false;
  }
  return range.count == 0 || range.start > 0;
}

bool read_header(std::string_view line, Range& old_range, Range& new_range) {
  if (!line.starts_with("@@ ")) return false;
  line.remove_prefix(3);
  if (!read_range(line, '-', old_range) || !line.starts_with(" ")) return false;
  line.remove_prefix(1);
  return read_range(line, '+', new_range) && line == " @@\n";
}

struct Checked {
  bool ok = false;
  std::string why;
  std::string result;
  uint32_t added = 0;
  uint32_t removed = 0;
  size_t hunks = 0;
};

// Applies `text` to `a` the way the format defines it, refusing anything the header of
// rce_diff_unified does not allow: wrong counts or line numbers, context that is not in `a`, more
// or less context than asked for, hunks that should have been one, text after a line that has no
// terminator.
class DiffReader {
 public:
  DiffReader(std::string_view a, std::string_view text, uint64_t context)
      : a_(lines_of(a)), d_(lines_of(text)), context_(context) {}

  Checked run() {
    if (d_.size() < 3 || !d_[0].starts_with("--- ") || !d_[1].starts_with("+++ ")) return fail("file headers");
    at_ = 2;
    while (at_ < d_.size()) {
      if (!hunk()) return std::move(out_);
    }
    if (sealed_ && a_pos_ < a_.size()) return fail("lines after one without a terminator");
    for (; a_pos_ < a_.size(); a_pos_++) out_.result += a_[a_pos_];
    out_.ok = true;
    return std::move(out_);
  }

 private:
  Checked fail(std::string_view why) {
    out_.ok = false;
    out_.why = std::string(why) + " (diff line " + std::to_string(at_ + 1) + ")";
    return std::move(out_);
  }
  bool bad(std::string_view why) {
    out_.why = std::string(why) + " (diff line " + std::to_string(at_ + 1) + ")";
    return false;
  }

  bool hunk() {
    Range old_range;
    Range new_range;
    if (!read_header(d_[at_], old_range, new_range)) return bad("hunk header");
    if (old_range.begin() < a_pos_) return bad("hunks overlap or are out of order");
    for (; a_pos_ < old_range.begin(); a_pos_++) {
      if (a_pos_ >= a_.size()) return bad("hunk starts past the end");
      out_.result += a_[a_pos_];
      new_lines_++;
    }
    if (new_range.begin() != new_lines_) return bad("new-side line number");
    at_++;
    out_.hunks++;
    return body(old_range, new_range);
  }

  bool body(const Range& old_range, const Range& new_range) {
    uint64_t seen_old = 0;
    uint64_t seen_new = 0;
    uint64_t run = 0;  // context lines since the last change
    bool changed = false;
    while (seen_old < old_range.count || seen_new < new_range.count) {
      if (at_ >= d_.size()) return bad("hunk is cut short");
      const std::string_view line = d_[at_];
      if (line.size() < 2 || line.back() != '\n') return bad("body line");
      std::string_view content = line.substr(1);
      at_++;
      if (at_ < d_.size() && d_[at_].starts_with("\\")) {
        if (d_[at_] != "\\ No newline at end of file\n") return bad("marker text");
        content.remove_suffix(1);
        at_++;
      }
      if (sealed_) return bad("text after a line without a terminator");
      const char mark = line[0];
      if (mark != ' ' && mark != '-' && mark != '+') return bad("line prefix");
      if (mark != '+' && (a_pos_ >= a_.size() || a_[a_pos_] != content)) return bad("old line is not in a");
      if (mark == ' ') {
        run++;
      } else if (!note_change(run, changed)) {
        return false;
      } else {
        run = 0;
        changed = true;
      }
      if (mark != '+') {
        a_pos_++;
        seen_old++;
      }
      if (mark != '-') {
        out_.result += content;
        new_lines_++;
        seen_new++;
        if (!content.ends_with('\n')) sealed_ = true;
      }
      out_.added += mark == '+' ? 1 : 0;
      out_.removed += mark == '-' ? 1 : 0;
      if (mark != ' ') last_change_end_ = a_pos_;
    }
    if (!changed) return bad("hunk without a change");
    if (run != context_ && !(run < context_ && a_pos_ == a_.size())) return bad("trailing context count");
    return true;
  }

  // Called at each changed line with the number of context lines before it.
  bool note_change(uint64_t run, bool changed) {
    if (changed) return run <= 2 * context_ || bad("a hunk holds a gap that should split it");
    // First change of the hunk: the leading context is `context` lines, or everything above.
    const uint64_t first_change = a_pos_;
    if (run != context_ && !(run < context_ && first_change == run)) return bad("leading context count");
    if (out_.hunks > 1 && first_change - last_change_end_ <= 2 * context_) return bad("hunks should have been merged");
    return true;
  }

  std::vector<std::string_view> a_;
  std::vector<std::string_view> d_;
  uint64_t context_;
  Checked out_;
  size_t at_ = 0;
  uint64_t a_pos_ = 0;
  uint64_t new_lines_ = 0;
  uint64_t last_change_end_ = 0;
  bool sealed_ = false;
};

Checked read_diff(std::string_view a, std::string_view text, uint32_t context) {
  return DiffReader(a, text, context == 0 ? 3 : context).run();
}

// The whole contract for one pair: the diff reads back as b, the counts are right, and the engine's
// own patch code agrees, landing every hunk where the diff said.
bool round_trip(std::string_view a, std::string_view b, uint32_t context, std::string& why) {
  const Diff d = diff(a, b, context);
  if (d.status != RCE_OK) return why = "diff status " + std::to_string(d.status), false;
  if (a == b) return d.text.empty() && d.added == 0 && d.removed == 0 ? true : (why = "equal inputs gave output", false);
  const Checked checked = read_diff(a, d.text, context);
  if (!checked.ok) return why = "malformed diff: " + checked.why, false;
  if (checked.result != b) return why = "the diff does not describe b", false;
  if (checked.added != d.added || checked.removed != d.removed) return why = "added/removed counts", false;
  const Patched p = apply_patch(a, d.text);
  if (p.status != RCE_OK) return why = "patch status " + std::to_string(p.status) + ": " + p.err, false;
  if (p.out != b) return why = "rce_patch_apply produced something other than b", false;
  std::string info = "{\"hunks\":" + std::to_string(checked.hunks) + ",\"offsets\":[";
  std::string zeros;
  for (size_t h = 0; h < checked.hunks; h++) zeros += h == 0 ? "0" : ",0";
  info += zeros + "],\"fuzz_used\":[" + zeros + "]}";
  if (p.info != info) return why = "info was " + p.info, false;
  return true;
}

std::string escaped(std::string_view text) {
  std::string out;
  for (const char c : text) {
    const auto b = static_cast<unsigned char>(c);
    if (c == '\n') {
      out += "\\n";
    } else if (c == '\r') {
      out += "\\r";
    } else if (b < 0x20 || b >= 0x7F) {
      char hex[8];
      std::snprintf(hex, sizeof hex, "\\x%02x", static_cast<unsigned>(b));
      out += hex;
    } else {
      out.push_back(c);
    }
  }
  return out;
}

void check_round_trip(std::string_view a, std::string_view b, uint32_t context, const char* what) {
  std::string why;
  const bool ok = round_trip(a, b, context, why);
  CHECK(ok);
  if (!ok) {
    std::fprintf(stderr, "  %s, context %u: %s\n  a: %s\n  b: %s\n  diff: %s\n", what, context, why.c_str(),
                 escaped(a.substr(0, 2000)).c_str(), escaped(b.substr(0, 2000)).c_str(),
                 escaped(diff(a, b, context).text.substr(0, 4000)).c_str());
  }
}

// ---- deterministic random text ------------------------------------------------------------------

struct Rng {
  uint64_t state;
  uint64_t next() {
    state += 0x9E3779B97F4A7C15ull;
    uint64_t z = state;
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ull;
    z = (z ^ (z >> 27)) * 0x94D049BB133111EBull;
    return z ^ (z >> 31);
  }
  uint32_t below(uint32_t n) { return static_cast<uint32_t>(next() % n); }
  bool chance(uint32_t percent) { return below(100) < percent; }
};

// Ordinary lines first, then lines chosen to look like parts of a patch or to carry odd bytes.
constexpr std::string_view kWords[] = {
    "alpha", "beta", "gamma", "delta", "}", "{", "", "    return x;", "\tif (y) {", "  ", "x = 1", "x = 2",
    "-- x", "++ y", "--- a", "+++ b", "@@ -1 +1 @@", "@@", "\\ No newline at end of file", "diff --git a/x b/x",
    "Index: x", "--", "-- ", "-", "+", " ", "\\", "a\rb", "tail\r", "\r", "nul\0byte"sv, "\xff\xfe", "\xc3\xa9t\xc3\xa9",
    "index 1..2", "+++ ", "--- "};
constexpr uint32_t kPlainWords = 12;
constexpr uint32_t kAllWords = sizeof kWords / sizeof kWords[0];

std::string random_line(Rng& rng, uint32_t words, uint32_t crlf_percent) {
  std::string line(kWords[rng.below(words)]);
  line += rng.chance(crlf_percent) ? "\r\n" : "\n";
  return line;
}

std::string random_text(Rng& rng, uint32_t max_lines, uint32_t words, uint32_t crlf_percent) {
  std::string text;
  const uint32_t n = rng.below(max_lines + 1);
  for (uint32_t i = 0; i < n; i++) text += random_line(rng, words, crlf_percent);
  if (!text.empty() && rng.chance(25)) text.pop_back();  // no final newline
  return text;
}

// A few local edits, the way a file really changes.
std::string mutate(Rng& rng, std::string_view a, uint32_t words, uint32_t crlf_percent) {
  std::vector<std::string> lines;
  for (std::string_view line : lines_of(a)) lines.emplace_back(line);
  const uint32_t edits = 1 + rng.below(4);
  for (uint32_t e = 0; e < edits; e++) {
    const auto at = rng.below(static_cast<uint32_t>(lines.size()) + 1);
    const uint32_t span = std::min<uint32_t>(1 + rng.below(3), static_cast<uint32_t>(lines.size()) - at);
    switch (rng.below(5)) {
      case 0: lines.erase(lines.begin() + at, lines.begin() + at + span); break;
      case 1:
        for (uint32_t k = 0; k <= rng.below(3); k++) lines.insert(lines.begin() + at, random_line(rng, words, crlf_percent));
        break;
      case 2:
        if (span > 0) lines[at] = random_line(rng, words, crlf_percent);
        break;
      case 3:
        if (span > 0) lines.insert(lines.begin() + rng.below(static_cast<uint32_t>(lines.size()) + 1), lines[at]);
        break;
      default:
        // Flip the last line's terminator: the classic way to get the marker line wrong.
        if (!lines.empty() && lines.back().ends_with('\n')) {
          lines.back().pop_back();
        } else if (!lines.empty()) {
          lines.back() += "\n";
        }
    }
  }
  std::string b;
  for (const std::string& line : lines) b += line;
  return b;
}

std::string numbered(size_t first, size_t last) {
  std::string text;
  for (size_t i = first; i <= last; i++) text += std::to_string(i) + "\n";
  return text;
}

// ---- rce_diff_unified: the header's rules -------------------------------------------------------

void test_diff_identical() {
  const Diff same = diff("a\nb\n", "a\nb\n");
  CHECK_EQ(same.status, RCE_OK);
  CHECK_STR(same.text, "");
  CHECK_EQ(same.added, 0u);
  CHECK_EQ(same.removed, 0u);

  rce_buf out{};
  CHECK_EQ(rce_diff_unified(nullptr, 0, nullptr, 0, "a", "b", 3, &out, nullptr, nullptr), RCE_OK);
  CHECK_EQ(out.len, size_t{0});
  CHECK(out.ptr != nullptr && out.ptr[0] == 0);  // an empty result is still NUL-terminated
  rce_buf_free(&out);

  CHECK_STR(diff("no newline", "no newline").text, "");
  CHECK_STR(diff("a\r\n", "a\r\n").text, "");
}

void test_diff_empty_sides() {
  const Diff grow = diff("", "x\ny\n");
  CHECK_EQ(grow.status, RCE_OK);
  CHECK_STR(grow.text, "--- a\n+++ b\n@@ -0,0 +1,2 @@\n+x\n+y\n");
  CHECK_EQ(grow.added, 2u);
  CHECK_EQ(grow.removed, 0u);
  CHECK_STR(diff("", "x\n").text, "--- a\n+++ b\n@@ -0,0 +1 @@\n+x\n");
  CHECK_STR(diff("", "x").text, "--- a\n+++ b\n@@ -0,0 +1 @@\n+x\n\\ No newline at end of file\n");

  const Diff shrink = diff("x\ny\n", "");
  CHECK_STR(shrink.text, "--- a\n+++ b\n@@ -1,2 +0,0 @@\n-x\n-y\n");
  CHECK_EQ(shrink.added, 0u);
  CHECK_EQ(shrink.removed, 2u);
  CHECK_STR(diff("x\n", "").text, "--- a\n+++ b\n@@ -1 +0,0 @@\n-x\n");
  CHECK_STR(diff("x", "").text, "--- a\n+++ b\n@@ -1 +0,0 @@\n-x\n\\ No newline at end of file\n");
  // A file that is one empty line is not an empty file.
  CHECK_STR(diff("", "\n").text, "--- a\n+++ b\n@@ -0,0 +1 @@\n+\n");
}

void test_diff_no_trailing_newline() {
  CHECK_STR(diff("a\nb", "a\nb\n").text,
            "--- a\n+++ b\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+b\n");
  CHECK_STR(diff("a\nb\n", "a\nb").text,
            "--- a\n+++ b\n@@ -1,2 +1,2 @@\n a\n-b\n+b\n\\ No newline at end of file\n");
  // Neither side ends in a newline and the last line is only context.
  CHECK_STR(diff("x\ny\nz", "x\nY\nz").text,
            "--- a\n+++ b\n@@ -1,3 +1,3 @@\n x\n-y\n+Y\n z\n\\ No newline at end of file\n");
  // Both last lines lack a newline and both change.
  CHECK_STR(diff("x\ny", "x\nz").text,
            "--- a\n+++ b\n@@ -1,2 +1,2 @@\n x\n-y\n\\ No newline at end of file\n+z\n\\ No newline at end of file\n");
  // Lines appended after a last line that had no newline.
  CHECK_STR(diff("x", "x\ny\n").text, "--- a\n+++ b\n@@ -1 +1,2 @@\n-x\n\\ No newline at end of file\n+x\n+y\n");
}

void test_diff_crlf_is_content() {
  const Diff d = diff("a\r\nb\r\nc\r\n", "a\r\nB\r\nc\r\n");
  CHECK_STR(d.text, "--- a\n+++ b\n@@ -1,3 +1,3 @@\n a\r\n-b\r\n+B\r\n c\r\n");
  // A line that only changes its terminator is a changed line.
  const Diff eol = diff("a\r\nb\r\n", "a\r\nb\n");
  CHECK_STR(eol.text, "--- a\n+++ b\n@@ -1,2 +1,2 @@\n a\r\n-b\r\n+b\n");
  CHECK_EQ(eol.added, 1u);
  CHECK_EQ(eol.removed, 1u);
  // A lone CR is not a line break, and a final CR without LF still gets the marker.
  CHECK_STR(diff("a\rb\n", "a\rc\n").text, "--- a\n+++ b\n@@ -1 +1 @@\n-a\rb\n+a\rc\n");
  CHECK_STR(diff("x\r", "x\r\n").text, "--- a\n+++ b\n@@ -1 +1 @@\n-x\r\n\\ No newline at end of file\n+x\r\n");
}

void test_diff_single_line() {
  CHECK_STR(diff("x\n", "y\n").text, "--- a\n+++ b\n@@ -1 +1 @@\n-x\n+y\n");
  CHECK_STR(diff("x", "y").text,
            "--- a\n+++ b\n@@ -1 +1 @@\n-x\n\\ No newline at end of file\n+y\n\\ No newline at end of file\n");
  CHECK_STR(diff("x\n", "x\ny\n").text, "--- a\n+++ b\n@@ -1 +1,2 @@\n x\n+y\n");
  CHECK_STR(diff("x\ny\n", "y\n").text, "--- a\n+++ b\n@@ -1,2 +1 @@\n-x\n y\n");
}

std::string replace_line(std::string text, std::string_view from, std::string_view to) {
  const size_t at = text.find(from);
  text.replace(at, from.size(), to);
  return text;
}

void test_diff_hunk_merging() {
  const std::string a = numbered(1, 10);
  // Two unchanged lines between the changes: with one line of context the hunks touch, so they merge.
  const std::string near = replace_line(replace_line(a, "2\n", "two\n"), "5\n", "five\n");
  CHECK_STR(diff(a, near, 1).text, "--- a\n+++ b\n@@ -1,6 +1,6 @@\n 1\n-2\n+two\n 3\n 4\n-5\n+five\n 6\n");
  // Three unchanged lines between them: one line belongs to neither hunk.
  const std::string far = replace_line(replace_line(a, "2\n", "two\n"), "6\n", "six\n");
  CHECK_STR(diff(a, far, 1).text,
            "--- a\n+++ b\n@@ -1,3 +1,3 @@\n 1\n-2\n+two\n 3\n@@ -5,3 +5,3 @@\n 5\n-6\n+six\n 7\n");

  // The same boundary at the default context: six lines merge, seven do not.
  const std::string long_a = numbered(10, 40);
  const std::string six = replace_line(replace_line(long_a, "14\n", "x\n"), "21\n", "y\n");
  const std::string seven = replace_line(replace_line(long_a, "14\n", "x\n"), "22\n", "y\n");
  CHECK_EQ(read_diff(long_a, diff(long_a, six).text, 3).hunks, size_t{1});
  CHECK_EQ(read_diff(long_a, diff(long_a, seven).text, 3).hunks, size_t{2});
  CHECK(contains(diff(long_a, seven).text, "@@ -2,7 +2,7 @@\n"));
  CHECK(contains(diff(long_a, seven).text, "@@ -10,7 +10,7 @@\n"));
}

void test_diff_context_sizes() {
  const std::string a = numbered(1, 30);
  const std::string b = replace_line(a, "15\n", "fifteen\n");
  // Zero asks for the default, so it cannot ask for no context at all.
  CHECK_STR(diff(a, b, 0).text, diff(a, b, 3).text);
  CHECK_STR(diff(a, b, 3).text, "--- a\n+++ b\n@@ -12,7 +12,7 @@\n 12\n 13\n 14\n-15\n+fifteen\n 16\n 17\n 18\n");
  CHECK_STR(diff(a, b, 1).text, "--- a\n+++ b\n@@ -14,3 +14,3 @@\n 14\n-15\n+fifteen\n 16\n");
  // More context than the file has, up to the largest value the type holds.
  for (const uint32_t context : {100u, UINT32_MAX}) {
    const Diff whole = diff(a, b, context);
    CHECK(whole.text.starts_with("--- a\n+++ b\n@@ -1,30 +1,30 @@\n 1\n 2\n"));
    CHECK(whole.text.ends_with(" 29\n 30\n"));
    check_round_trip(a, b, context, "large context");
  }
}

void test_diff_line_numbers() {
  const std::string a = numbered(1, 10);
  // Deleting line 2 moves the new-side numbers of the second hunk up by one.
  std::string b = replace_line(a, "2\n", "");
  b = replace_line(b, "8\n", "8\nnew\n");
  const Diff d = diff(a, b, 1);
  CHECK_STR(d.text, "--- a\n+++ b\n@@ -1,3 +1,2 @@\n 1\n-2\n 3\n@@ -8,2 +7,3 @@\n 8\n+new\n 9\n");
  CHECK_EQ(d.added, 1u);
  CHECK_EQ(d.removed, 1u);
  // Changes at the very start and the very end have no context beyond the file.
  CHECK_STR(diff("a\nb\nc\nd\ne\n", "A\nb\nc\nd\nE\n", 1).text,
            "--- a\n+++ b\n@@ -1,2 +1,2 @@\n-a\n+A\n b\n@@ -4,2 +4,2 @@\n d\n-e\n+E\n");
}

void test_diff_labels() {
  rce_buf out{};
  CHECK_EQ(rce_diff_unified(bytes("x\n"), 2, bytes("y\n"), 2, nullptr, nullptr, 3, &out, nullptr, nullptr), RCE_OK);
  CHECK(take(out).starts_with("--- a\n+++ b\n@@"));
  CHECK(diff("x\n", "y\n", 3, "a/src/main.rs", "b/src/main.rs").text.starts_with("--- a/src/main.rs\n+++ b/src/main.rs\n@@"));
  CHECK(diff("x\n", "y\n", 3, "old name.txt\t2026-01-01", "/dev/null").text.starts_with(
      "--- old name.txt\t2026-01-01\n+++ /dev/null\n"));
  // A label holding a line break would forge a header line.
  const Diff forged = diff("x\n", "y\n", 3, "a\n+++ evil", "b");
  CHECK_EQ(forged.status, RCE_E_INVAL);
  CHECK_STR(forged.text, "");
  CHECK_EQ(diff("x\n", "y\n", 3, "a", "b\r").status, RCE_E_INVAL);
}

void test_diff_bytes_are_kept() {
  const std::string_view a = "a\0b\n\xff\xfe\n\xc3\n"sv;
  const std::string_view b = "a\0c\n\xff\xfe\n\xc3\n"sv;
  const Diff d = diff(a, b);
  CHECK_EQ(d.status, RCE_OK);
  CHECK(d.text == "--- a\n+++ b\n@@ -1,3 +1,3 @@\n-a\0b\n+a\0c\n \xff\xfe\n \xc3\n"sv);
  check_round_trip(a, b, 3, "odd bytes");
  // A file of NUL bytes is one long line.
  const std::string zeros(4096, '\0');
  check_round_trip(zeros, zeros + "\n", 3, "NUL file");
}

void test_diff_bad_arguments() {
  uint32_t added = 7;
  CHECK_EQ(rce_diff_unified(bytes("x"), 1, bytes("y"), 1, "a", "b", 3, nullptr, &added, nullptr), RCE_E_INVAL);
  rce_buf out{};
  CHECK_EQ(rce_diff_unified(nullptr, 1, bytes("y"), 1, "a", "b", 3, &out, nullptr, nullptr), RCE_E_INVAL);
  CHECK_EQ(rce_diff_unified(bytes("x"), 1, nullptr, 1, "a", "b", 3, &out, nullptr, nullptr), RCE_E_INVAL);
  CHECK(out.ptr == nullptr);
}

void test_diff_size_limit() {
  const size_t half = size_t{32} << 20;
  auto* a = static_cast<uint8_t*>(std::calloc(half + 1, 1));
  auto* b = static_cast<uint8_t*>(std::calloc(half + 1, 1));
  CHECK(a != nullptr && b != nullptr);
  if (a != nullptr && b != nullptr) {
    rce_buf out{};
    uint32_t added = 5;
    // Exactly 64 MiB together is allowed; one byte more is not.
    CHECK_EQ(rce_diff_unified(a, half, b, half, "a", "b", 3, &out, &added, nullptr), RCE_OK);
    CHECK_EQ(out.len, size_t{0});
    rce_buf_free(&out);
    CHECK_EQ(rce_diff_unified(a, half + 1, b, half, "a", "b", 3, &out, &added, nullptr), RCE_E_LIMIT);
    CHECK(out.ptr == nullptr);
    CHECK_EQ(added, 0u);
    CHECK_EQ(rce_diff_unified(a, half, b, half + 1, "a", "b", 3, &out, nullptr, nullptr), RCE_E_LIMIT);
    CHECK_EQ(rce_diff_unified(a, 0, b, (half << 1) + 1, "a", "b", 3, &out, nullptr, nullptr), RCE_E_LIMIT);
    // Lengths whose sum wraps around must not slip under the limit. Nothing is read from them.
    CHECK_EQ(rce_diff_unified(a, SIZE_MAX, b, 2, "a", "b", 3, &out, nullptr, nullptr), RCE_E_LIMIT);
    CHECK_EQ(rce_diff_unified(a, 2, b, SIZE_MAX, "a", "b", 3, &out, nullptr, nullptr), RCE_E_LIMIT);
    CHECK(out.ptr == nullptr);
  }
  std::free(a);
  std::free(b);
}

// ---- rce_diff_unified: properties and scale -----------------------------------------------------

void run_property(uint64_t seed, int cases, uint32_t max_lines, uint32_t words, uint32_t crlf_percent) {
  Rng rng{seed};
  static constexpr uint32_t contexts[] = {0, 1, 2, 3, 7, 1000};
  int failures = 0;
  for (int i = 0; i < cases && failures < 3; i++) {
    const std::string a = random_text(rng, max_lines, words, crlf_percent);
    const std::string b = rng.chance(10) ? random_text(rng, max_lines, words, crlf_percent) : mutate(rng, a, words, crlf_percent);
    const uint32_t context = contexts[rng.below(6)];
    std::string why;
    if (round_trip(a, b, context, why)) continue;
    failures++;
    std::fprintf(stderr, "  seed %llu case %d context %u: %s\n  a: %s\n  b: %s\n  diff: %s\n",
                 static_cast<unsigned long long>(seed), i, context, why.c_str(), escaped(a).c_str(), escaped(b).c_str(),
                 escaped(diff(a, b, context).text).c_str());
  }
  CHECK_EQ(failures, 0);
}

void test_property_plain_text() { run_property(1, 3000, 40, kPlainWords, 0); }
void test_property_hostile_lines() { run_property(2, 3000, 30, kAllWords, 20); }
void test_property_crlf_files() { run_property(3, 1000, 40, kPlainWords, 100); }
// Few distinct lines, so nothing is unique and the Myers search does the work.
void test_property_repetitive() { run_property(4, 1500, 120, 3, 0); }
void test_property_longer() { run_property(5, 300, 600, kPlainWords, 5); }

std::string big_file(size_t lines, uint64_t seed) {
  Rng rng{seed};
  std::string text;
  for (size_t i = 0; i < lines; i++) {
    text += "line " + std::to_string(i) + " " + std::to_string(rng.next() % 1000) + (i % 9 == 0 ? "\n\n" : "\n");
  }
  return text;
}

void test_diff_large_scattered_edits() {
  const std::string a = big_file(45000, 11);  // a little over 50,000 lines with the blank ones
  std::vector<std::string> lines;
  for (std::string_view line : lines_of(a)) lines.emplace_back(line);
  CHECK(lines.size() >= 50000);
  std::string b;
  for (size_t i = 0; i < lines.size(); i++) {
    if (i % 997 == 3) continue;                       // deleted
    if (i % 1009 == 5) b += "inserted " + std::to_string(i) + "\n";
    b += i % 499 == 7 ? "changed " + std::to_string(i) + "\n" : lines[i];
  }
  const auto start = std::chrono::steady_clock::now();
  const Diff d = diff(a, b);
  const double took = seconds_since(start);
  CHECK_EQ(d.status, RCE_OK);
  CHECK(took < kSlow);
  const Checked checked = read_diff(a, d.text, 3);
  CHECK(checked.ok);
  CHECK(checked.result == b);
  CHECK(checked.hunks > 100);
  // Local edits must stay local: a minimal diff here touches a few hundred lines, not thousands.
  CHECK(d.removed < 400 && d.added < 400);
  const Patched p = apply_patch(a, d.text);
  CHECK_EQ(p.status, RCE_OK);
  CHECK(p.out == b);
}

// Two big files with nothing useful in common must come back as a valid diff in bounded time.
void test_diff_large_unrelated() {
  Rng rng{21};
  std::string coin_a;
  std::string coin_b;
  for (int i = 0; i < 60000; i++) coin_a += rng.chance(50) ? "heads\n" : "tails\n";
  for (int i = 0; i < 60000; i++) coin_b += rng.chance(50) ? "heads\n" : "tails\n";
  const std::string distinct_a = big_file(60000, 31);
  std::string distinct_b;
  for (int i = 0; i < 60000; i++) distinct_b += "other " + std::to_string(rng.next()) + "\n";

  const std::pair<const std::string*, const std::string*> pairs[] = {{&coin_a, &coin_b}, {&distinct_a, &distinct_b}};
  for (const auto& [a, b] : pairs) {
    const auto start = std::chrono::steady_clock::now();
    const Diff d = diff(*a, *b);
    CHECK(seconds_since(start) < kSlow);
    CHECK_EQ(d.status, RCE_OK);
    const Checked checked = read_diff(*a, d.text, 3);
    CHECK(checked.ok);
    CHECK(checked.result == *b);
    CHECK_EQ(checked.added, d.added);
    CHECK_EQ(checked.removed, d.removed);
  }
}

// A block moved from the top to the bottom: nothing is unique to one side.
void test_diff_moved_block() {
  const std::string head = numbered(1, 200);
  const std::string tail = numbered(1000, 1400);
  check_round_trip(head + tail, tail + head, 3, "moved block");
  check_round_trip(head + tail + head, tail + head + tail, 2, "repeated blocks");
}

// ---- patch(1) agrees --------------------------------------------------------------------------

bool write_file(const std::string& path, std::string_view text) {
  std::FILE* file = std::fopen(path.c_str(), "wb");
  if (file == nullptr) return false;
  const bool ok = text.empty() || std::fwrite(text.data(), 1, text.size(), file) == text.size();
  return std::fclose(file) == 0 && ok;
}

// A missing file reads as empty: some versions of patch remove an output that ends up empty.
std::string read_file(const std::string& path) {
  std::string text;
  std::FILE* file = std::fopen(path.c_str(), "rb");
  if (file == nullptr) return text;
  char chunk[4096];
  size_t got = 0;
  while ((got = std::fread(chunk, 1, sizeof chunk, file)) > 0) text.append(chunk, got);
  std::fclose(file);
  return text;
}

void remove_tree(const std::string& dir) {
  if (DIR* handle = opendir(dir.c_str()); handle != nullptr) {
    while (const dirent* entry = readdir(handle)) {
      const std::string_view name = entry->d_name;
      if (name != "." && name != "..") unlink((dir + "/" + std::string(name)).c_str());
    }
    closedir(handle);
  }
  rmdir(dir.c_str());
}

// Runs "patch -s -o out -i diff orig" with its output discarded. Returns the exit status, or -1
// when the tool could not be started.
int run_patch(const std::string& dir) {
  const std::string out = dir + "/out";
  const std::string patch_file = dir + "/change.diff";
  const std::string orig = dir + "/orig";
  unlink(out.c_str());
  const char* const argv[] = {"patch", "-s", "-o", out.c_str(), "-i", patch_file.c_str(), orig.c_str(), nullptr};
  posix_spawn_file_actions_t actions;
  if (posix_spawn_file_actions_init(&actions) != 0) return -1;
  posix_spawn_file_actions_addopen(&actions, 0, "/dev/null", O_RDONLY, 0);
  posix_spawn_file_actions_addopen(&actions, 1, "/dev/null", O_WRONLY, 0);
  posix_spawn_file_actions_addopen(&actions, 2, "/dev/null", O_WRONLY, 0);
  pid_t pid = 0;
  const int rc = posix_spawnp(&pid, "patch", &actions, nullptr, const_cast<char* const*>(argv), environ);
  posix_spawn_file_actions_destroy(&actions);
  if (rc != 0) return -1;
  int status = 0;
  while (waitpid(pid, &status, 0) < 0) {
    if (errno != EINTR) return -1;
  }
  return WIFEXITED(status) ? WEXITSTATUS(status) : -1;
}

// True when patch(1) turned `a` into `b` using our diff.
bool patch_tool_agrees(const std::string& dir, std::string_view a, std::string_view b, uint32_t context) {
  const Diff d = diff(a, b, context, "orig", "out");
  if (!write_file(dir + "/orig", a) || !write_file(dir + "/change.diff", d.text)) return false;
  return run_patch(dir) == 0 && read_file(dir + "/out") == b;
}

void test_system_patch_accepts_our_diffs() {
  const char* tmp = std::getenv("TMPDIR");
  std::string dir = std::string(tmp != nullptr && tmp[0] != '\0' ? tmp : "/tmp") + "/rce-diff-XXXXXX";
  if (mkdtemp(dir.data()) == nullptr) {
    std::fprintf(stderr, "skip test_system_patch_accepts_our_diffs: mkdtemp failed (%s)\n", std::strerror(errno));
    return;
  }
  // A diff written by hand tells a missing or sandboxed patch(1) apart from one that dislikes ours.
  const bool usable = write_file(dir + "/orig", "a\nb\nc\n") &&
                      write_file(dir + "/change.diff", "--- orig\n+++ out\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n") &&
                      run_patch(dir) == 0 && read_file(dir + "/out") == "a\nB\nc\n";
  if (!usable) {
    std::fprintf(stderr, "skip test_system_patch_accepts_our_diffs: patch(1) is missing or cannot run here\n");
    remove_tree(dir);
    return;
  }
  CHECK(patch_tool_agrees(dir, "a\nb\nc\n", "a\nb\nc", 3));
  CHECK(patch_tool_agrees(dir, "a\nb\nc", "a\nb\nc\n", 3));
  CHECK(patch_tool_agrees(dir, "a\nb\nc", "a\nB\nc", 3));
  CHECK(patch_tool_agrees(dir, "", "new\nfile\n", 3));
  CHECK(patch_tool_agrees(dir, "one\n", "two\n", 3));
  CHECK(patch_tool_agrees(dir, numbered(1, 60), replace_line(replace_line(numbered(1, 60), "9\n", "nine\n"), "40\n", ""), 3));

  Rng rng{77};
  int failures = 0;
  static constexpr uint32_t contexts[] = {1, 3, 5};
  for (int i = 0; i < 120 && failures < 3; i++) {
    const std::string a = random_text(rng, 40, kPlainWords, 0);
    const std::string b = mutate(rng, a, kPlainWords, 0);
    // An empty result is left out: versions of patch differ on whether they keep an empty file.
    if (a == b || b.empty()) continue;
    const uint32_t context = contexts[rng.below(3)];
    if (patch_tool_agrees(dir, a, b, context)) continue;
    failures++;
    std::fprintf(stderr, "  patch(1) case %d context %u\n  a: %s\n  b: %s\n  diff: %s\n", i, context, escaped(a).c_str(),
                 escaped(b).c_str(), escaped(diff(a, b, context, "orig", "out").text).c_str());
  }
  CHECK_EQ(failures, 0);
  remove_tree(dir);
}

// ---- rce_patch_apply: what a patch may look like ----------------------------------------------

void test_patch_basic() {
  const Patched p = apply_patch("a\nb\nc\n", with_headers("@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n"));
  CHECK_EQ(p.status, RCE_OK);
  CHECK_STR(p.out, "a\nB\nc\n");
  CHECK_STR(p.info, "{\"hunks\":1,\"offsets\":[0],\"fuzz_used\":[0]}");
  CHECK_STR(p.err, "");

  // info and err are optional.
  rce_buf out{};
  const std::string_view patch = "@@ -1 +1 @@\n-a\n+b\n";
  CHECK_EQ(rce_patch_apply(bytes("a\n"), 2, bytes(patch), patch.size(), 0, &out, nullptr, nullptr), RCE_OK);
  CHECK_STR(take(out), "b\n");
  const std::string_view wrong = "@@ -1 +1 @@\n-z\n+b\n";
  CHECK_EQ(rce_patch_apply(bytes("a\n"), 2, bytes(wrong), wrong.size(), 0, &out, nullptr, nullptr), RCE_E_CONFLICT);
  CHECK(out.ptr == nullptr);
}

void test_patch_git_dress() {
  const std::string_view git =
      "diff --git a/src/x.txt b/src/x.txt\n"
      "index 83db48f..bf269f4 100644\n"
      "--- a/src/x.txt\n"
      "+++ b/src/x.txt\n"
      "@@ -1,3 +1,3 @@ fn main() {\n"
      " a\n-b\n+B\n c\n";
  CHECK_STR(apply_patch("a\nb\nc\n", git).out, "a\nB\nc\n");

  const std::string_view renamed =
      "diff --git a/old.txt b/new.txt\nsimilarity index 80%\nrename from old.txt\nrename to new.txt\n"
      "index 1..2 100644\n--- a/old.txt\n+++ b/new.txt\n@@ -2 +2 @@\n-b\n+B\n";
  CHECK_STR(apply_patch("a\nb\nc\n", renamed).out, "a\nB\nc\n");

  const std::string_view created =
      "diff --git a/n.txt b/n.txt\nnew file mode 100644\nindex 0000000..1\n--- /dev/null\n+++ b/n.txt\n"
      "@@ -0,0 +1,2 @@\n+one\n+two\n";
  CHECK_STR(apply_patch("", created).out, "one\ntwo\n");

  const std::string_view deleted =
      "diff --git a/n.txt b/n.txt\ndeleted file mode 100644\n--- a/n.txt\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-one\n-two\n";
  const Patched gone = apply_patch("one\ntwo\n", deleted);
  CHECK_EQ(gone.status, RCE_OK);
  CHECK_STR(gone.out, "");

  // Prefixes are optional, and so are the file headers themselves.
  CHECK_STR(apply_patch("a\nb\nc\n", "--- x.txt\n+++ x.txt\n@@ -2 +2 @@\n-b\n+B\n").out, "a\nB\nc\n");
  CHECK_STR(apply_patch("a\nb\nc\n", "Index: x.txt\n===================================================================\n"
                               "--- x.txt\t(revision 1)\n+++ x.txt\t(working copy)\n@@ -2 +2 @@\n-b\n+B\n").out,
            "a\nB\nc\n");
  CHECK_STR(apply_patch("a\nb\nc\n", "@@ -2 +2 @@\n-b\n+B\n").out, "a\nB\nc\n");
  // A mail signature after the last hunk is not part of it.
  CHECK_STR(apply_patch("a\nb\nc\n", with_headers("@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n-- \n2.43.0\n")).out, "a\nB\nc\n");
}

void test_patch_missing_counts() {
  // "@@ -2 +2 @@" means one line on each side.
  CHECK_STR(apply_patch("a\nb\nc\n", "@@ -2 +2 @@\n-b\n+B\n").out, "a\nB\nc\n");
  // Hand-written hunks leave the counts out whatever their size.
  CHECK_STR(apply_patch("a\nb\nc\nd\n", "@@ -1 +1 @@\n a\n-b\n-c\n+X\n d\n").out, "a\nX\nd\n");
  // No ranges at all: the hunk is found by its text.
  const Patched bare = apply_patch("x\ny\na\nb\nc\n", "@@ @@\n a\n-b\n+B\n c\n");
  CHECK_EQ(bare.status, RCE_OK);
  CHECK_STR(bare.out, "x\ny\na\nB\nc\n");
  CHECK_STR(apply_patch("x\ny\na\nb\nc\n", "@@\n-b\n+B\n").out, "x\ny\na\nB\nc\n");
  // Two such hunks apply in order, the second below the first.
  CHECK_STR(apply_patch("k\nv\nk\nv\nk\nv\n", "@@ @@\n k\n-v\n+1\n@@ @@\n k\n-v\n+2\n").out, "k\n1\nk\n2\nk\nv\n");
  // An empty context line whose leading space was stripped by an editor or a mail client.
  CHECK_STR(apply_patch("a\n\nb\n", "@@ -1,3 +1,3 @@\n a\n\n-b\n+B\n").out, "a\n\nB\n");
  CHECK_STR(apply_patch("a\n\nb\n", "@@ @@\n a\n\n-b\n+B\n").out, "a\n\nB\n");
}

void test_patch_malformed() {
  const Patched cut = apply_patch("a\nb\nc\n", with_headers("@@ -1,3 +1,3 @@\n a\n-b\n"));
  CHECK_EQ(cut.status, RCE_E_INVAL);
  CHECK(cut.out_is_null);
  CHECK(contains(cut.err, "hunk 1") && contains(cut.err, "cut short"));

  const Patched longer = apply_patch("a\nb\nc\n", with_headers("@@ -1,2 +1,2 @@\n a\n-b\n+B\n c\n"));
  CHECK_EQ(longer.status, RCE_E_INVAL);
  CHECK(contains(longer.err, "more lines than its header says"));

  const Patched two = apply_patch("a\nb\nc\n", "--- a\n+++ b\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n--- c\n+++ d\n@@ -1 +1 @@\n-x\n+y\n");
  CHECK_EQ(two.status, RCE_E_INVAL);
  CHECK(contains(two.err, "more than one file"));
  CHECK_EQ(apply_patch("a\n", "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/y b/y\n").status, RCE_E_INVAL);

  const Patched prose = apply_patch("a\n", "please change a to b\n");
  CHECK_EQ(prose.status, RCE_E_INVAL);
  CHECK(contains(prose.err, "no hunks"));

  CHECK_EQ(apply_patch("a\n", "@@ -1,1 +1,1\n-a\n+b\n").status, RCE_E_INVAL);
  CHECK_EQ(apply_patch("a\n", "@@ -1,x +1 @@\n-a\n+b\n").status, RCE_E_INVAL);
  CHECK_EQ(apply_patch("a\n", "@@ -99999999999999999999 +1 @@\n-a\n+b\n").status, RCE_E_INVAL);
  // A count far beyond the body is a truncated patch, not a reason to allocate.
  CHECK_EQ(apply_patch("a\n", "@@ -1,999999999999999999 +1,999999999999999999 @@\n-a\n+b\n").status, RCE_E_INVAL);

  rce_buf out{};
  rce_buf err{};
  CHECK_EQ(rce_patch_apply(bytes("a"), 1, bytes("x"), 1, 0, nullptr, nullptr, &err), RCE_E_INVAL);
  CHECK(!take(err).empty());
  CHECK_EQ(rce_patch_apply(nullptr, 1, bytes("x"), 1, 0, &out, nullptr, nullptr), RCE_E_INVAL);
  CHECK_EQ(rce_patch_apply(bytes("a"), 1, nullptr, 1, 0, &out, nullptr, nullptr), RCE_E_INVAL);
  CHECK(out.ptr == nullptr);
}

void test_patch_empty_patch_changes_nothing() {
  for (const std::string_view patch : {""sv, "\n\n"sv, "--- a\n+++ b\n"sv, "diff --git a/x b/x\nindex 1..2\n"sv}) {
    const Patched p = apply_patch("keep\r\nme", patch);
    CHECK_EQ(p.status, RCE_OK);
    CHECK_STR(p.out, "keep\r\nme");
    CHECK_STR(p.info, "{\"hunks\":0,\"offsets\":[],\"fuzz_used\":[]}");
  }
  rce_buf out{};
  rce_buf info{};
  CHECK_EQ(rce_patch_apply(nullptr, 0, nullptr, 0, 0, &out, &info, nullptr), RCE_OK);
  CHECK_EQ(out.len, size_t{0});
  rce_buf_free(&out);
  rce_buf_free(&info);
}

// ---- rce_patch_apply: placement -----------------------------------------------------------------

void test_patch_offsets() {
  const std::string base = numbered(1, 30);
  const std::string changed = replace_line(replace_line(base, "5\n", "five\n"), "25\n", "twenty-five\n");
  const std::string patch = diff(base, changed).text;

  // Two lines added above everything: both hunks land two lines lower.
  const Patched lower = apply_patch("top\ntop\n" + base, patch);
  CHECK_EQ(lower.status, RCE_OK);
  CHECK_STR(lower.out, "top\ntop\n" + changed);
  CHECK_STR(lower.info, "{\"hunks\":2,\"offsets\":[2,2],\"fuzz_used\":[0,0]}");

  // One line gone from the top: both land one line higher.
  const Patched higher = apply_patch(base.substr(2), patch);
  CHECK_STR(higher.out, changed.substr(2));
  CHECK_STR(higher.info, "{\"hunks\":2,\"offsets\":[-1,-1],\"fuzz_used\":[0,0]}");

  // Lines added between the hunks: only the second moves.
  const std::string middle = replace_line(base, "15\n", "15\nmid\nmid\nmid\n");
  const Patched second = apply_patch(middle, patch);
  CHECK_STR(second.out, replace_line(changed, "15\n", "15\nmid\nmid\nmid\n"));
  CHECK_STR(second.info, "{\"hunks\":2,\"offsets\":[0,3],\"fuzz_used\":[0,0]}");
}

void test_patch_nearest_place_wins() {
  // The same three lines sit at lines 2-4 and 10-12.
  const std::string file = "1\nk\nv\nk2\n5\n6\n7\n8\n9\nk\nv\nk2\n13\n";
  const Patched late = apply_patch(file, "@@ -9,3 +9,3 @@\n k\n-v\n+V\n k2\n");
  CHECK_STR(late.out, "1\nk\nv\nk2\n5\n6\n7\n8\n9\nk\nV\nk2\n13\n");
  CHECK_STR(late.info, "{\"hunks\":1,\"offsets\":[1],\"fuzz_used\":[0]}");
  const Patched early = apply_patch(file, "@@ -4,3 +4,3 @@\n k\n-v\n+V\n k2\n");
  CHECK_STR(early.out, "1\nk\nV\nk2\n5\n6\n7\n8\n9\nk\nv\nk2\n13\n");
  CHECK_STR(early.info, "{\"hunks\":1,\"offsets\":[-2],\"fuzz_used\":[0]}");
  // The stated line itself is tried first even when another copy sits right above it.
  const Patched exact = apply_patch("k\nv\nk\nv\nk\nv\n", "@@ -3,2 +3,2 @@\n k\n-v\n+V\n");
  CHECK_STR(exact.out, "k\nv\nk\nV\nk\nv\n");
  // A line number beyond the file falls back to the nearest place that fits.
  CHECK_STR(apply_patch("a\nb\nc\n", "@@ -500,1 +500,1 @@\n-b\n+B\n").out, "a\nB\nc\n");
}

void test_patch_hunks_stay_in_order() {
  // The second hunk's text also occurs above the first hunk; it must not be applied there.
  const std::string file = "x\nmark\ny\nmark\nz\n";
  const Patched p = apply_patch(file, "@@ -3 +3 @@\n-y\n+Y\n@@ -2 +2 @@\n-mark\n+MARK\n");
  CHECK_EQ(p.status, RCE_OK);
  CHECK_STR(p.out, "x\nmark\nY\nMARK\nz\n");
  // With nothing left below, it is a conflict rather than an out-of-order edit.
  const Patched none = apply_patch("mark\ny\n", "@@ -2 +2 @@\n-y\n+Y\n@@ -1 +1 @@\n-mark\n+MARK\n");
  CHECK_EQ(none.status, RCE_E_CONFLICT);
  CHECK(none.out_is_null);
  CHECK(contains(none.err, "hunk 2 of 2"));
}

void test_patch_fuzz() {
  const std::string_view patch = "@@ -1,7 +1,7 @@\n a\n b\n c\n-d\n+D\n e\n f\n g\n";
  // The outermost context line differs.
  const std::string_view outer = "A\nb\nc\nd\ne\nf\ng\n";
  const Patched strict = apply_patch(outer, patch, 0);
  CHECK_EQ(strict.status, RCE_E_CONFLICT);
  CHECK(strict.out_is_null);
  const Patched loose = apply_patch(outer, patch, 1);
  CHECK_EQ(loose.status, RCE_OK);
  CHECK_STR(loose.out, "A\nb\nc\nD\ne\nf\ng\n");
  CHECK_STR(loose.info, "{\"hunks\":1,\"offsets\":[0],\"fuzz_used\":[1]}");

  // The second context line differs: fuzz 1 is not enough, fuzz 2 is.
  const std::string_view inner = "a\nb\nc\nd\ne\nF\ng\n";
  CHECK_EQ(apply_patch(inner, patch, 1).status, RCE_E_CONFLICT);
  const Patched two = apply_patch(inner, patch, 2);
  CHECK_STR(two.out, "a\nb\nc\nD\ne\nF\ng\n");
  CHECK_STR(two.info, "{\"hunks\":1,\"offsets\":[0],\"fuzz_used\":[2]}");

  // Fuzz is capped at three lines, however much is asked for.
  const std::string_view deep = "a\nb\nc\nd\ne\nf\ng\nh\ni\n";
  const std::string_view wide = "@@ -1,9 +1,9 @@\n a\n b\n c\n d\n-e\n+E\n f\n g\n h\n i\n";
  CHECK_STR(apply_patch("a\nb\nc\nX\ne\nf\ng\nh\ni\n", wide, 3).info, "");  // the 4th context line: out of reach
  CHECK_EQ(apply_patch("a\nb\nc\nX\ne\nf\ng\nh\ni\n", wide, 1000).status, RCE_E_CONFLICT);
  CHECK_STR(apply_patch("a\nb\nX\nd\ne\nf\ng\nh\ni\n", wide, 1000).out, "a\nb\nX\nd\nE\nf\ng\nh\ni\n");
  CHECK_STR(apply_patch("a\nb\nX\nd\ne\nf\ng\nh\ni\n", wide, 1000).info, "{\"hunks\":1,\"offsets\":[0],\"fuzz_used\":[3]}");
  CHECK_EQ(apply_patch(deep, wide, 0).status, RCE_OK);

  // Fuzz never forgives a removed line that is not there.
  CHECK_EQ(apply_patch("a\nb\nc\nZ\ne\nf\ng\n", patch, 3).status, RCE_E_CONFLICT);
  // An exact fit is preferred over a fuzzy one, and reported as such.
  CHECK_STR(apply_patch("a\nb\nc\nd\ne\nf\ng\n", patch, 3).info, "{\"hunks\":1,\"offsets\":[0],\"fuzz_used\":[0]}");
}

void test_patch_fuzz_with_offset() {
  const std::string_view patch = "@@ -1,5 +1,5 @@\n a\n b\n-c\n+C\n d\n e\n";
  const Patched p = apply_patch("new\nnew\nA\nb\nc\nd\ne\n", patch, 1);
  CHECK_EQ(p.status, RCE_OK);
  CHECK_STR(p.out, "new\nnew\nA\nb\nC\nd\ne\n");
  CHECK_STR(p.info, "{\"hunks\":1,\"offsets\":[2],\"fuzz_used\":[1]}");
}

void test_patch_conflict_report() {
  const Patched p = apply_patch("alpha\nbeta\ngamma\ndelta\n", with_headers("@@ -2,2 +2,2 @@\n betta\n-gamma\n+GAMMA\n"));
  CHECK_EQ(p.status, RCE_E_CONFLICT);
  CHECK(p.out_is_null);
  CHECK_STR(p.info, "");
  CHECK(contains(p.err, "hunk 1 of 1"));
  CHECK(contains(p.err, "@@ -2,2 +2,2 @@"));
  CHECK(contains(p.err, "did not apply"));
  CHECK(contains(p.err, "The nearest text is lines 2-3 (94% similar)"));
  CHECK(contains(p.err, "the hunk expects:\n  | betta\n  | gamma\n"));
  CHECK(contains(p.err, "the file has:\n  | beta\n  | gamma\n"));

  // All or nothing: the first hunk fits, the second does not, and nothing comes back.
  const Patched half = apply_patch(numbered(1, 20), "@@ -2 +2 @@\n-2\n+two\n@@ -10 +10 @@\n-ten\n+10\n@@ -15 +15 @@\n-15\n+x\n");
  CHECK_EQ(half.status, RCE_E_CONFLICT);
  CHECK(half.out_is_null);
  CHECK_STR(half.info, "");
  CHECK(contains(half.err, "hunk 2 of 3"));

  const Patched empty = apply_patch("", "@@ -1 +1 @@\n-a\n+b\n");
  CHECK_EQ(empty.status, RCE_E_CONFLICT);
  CHECK(contains(empty.err, "hunk 1 of 1") && contains(empty.err, "empty"));

  // File bytes quoted in the message are made safe to print and bounded.
  const std::string odd = "bad \xff byte \x01 here " + std::string(5000, 'w') + "\n";
  const Patched quoted = apply_patch(odd, "@@ -1 +1 @@\n-bad byte here\n+x\n");
  CHECK_EQ(quoted.status, RCE_E_CONFLICT);
  CHECK(quoted.err.size() < 2000);
  CHECK(!contains(quoted.err, "\xff") && !contains(quoted.err, "\x01"));
}

// ---- rce_patch_apply: line endings and the final newline ---------------------------------------

void test_patch_crlf_and_lf() {
  const std::string_view lf_patch = "--- a\n+++ b\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n";
  const std::string_view crlf_patch = "--- a\r\n+++ b\r\n@@ -1,3 +1,3 @@\r\n a\r\n-b\r\n+B\r\n c\r\n";
  // An LF patch against a CRLF file keeps the file's endings on the new line.
  CHECK_STR(apply_patch("a\r\nb\r\nc\r\n", lf_patch).out, "a\r\nB\r\nc\r\n");
  // A patch that travelled as CRLF text against an LF file must not add CRs.
  CHECK_STR(apply_patch("a\nb\nc\n", crlf_patch).out, "a\nB\nc\n");
  CHECK_STR(apply_patch("a\r\nb\r\nc\r\n", crlf_patch).out, "a\r\nB\r\nc\r\n");
  // A diff of CRLF files carries the CRs as content, with plain LF header lines.
  const std::string_view content_cr = "--- a\n+++ b\n@@ -1,3 +1,3 @@\n a\r\n-b\r\n+B\r\n c\r\n";
  CHECK_STR(apply_patch("a\r\nb\r\nc\r\n", content_cr).out, "a\r\nB\r\nc\r\n");
  CHECK_STR(apply_patch("a\nb\nc\n", content_cr).out, "a\nB\nc\n");
  // The patch itself changes one line's ending: that is a change, not noise.
  CHECK_STR(apply_patch("a\r\nb\r\n", "@@ -1,2 +1,2 @@\n a\r\n-b\r\n+b\n").out, "a\r\nb\n");
  CHECK_STR(apply_patch("a\nb\n", "@@ -1,2 +1,2 @@\n a\n-b\n+b\r\n").out, "a\nb\r\n");
  // New lines with nothing beside them to compare take the ending of the file around them.
  CHECK_STR(apply_patch("a\r\nb\r\n", "@@ -1,0 +2 @@\n+new\n").out, "a\r\nnew\r\nb\r\n");
}

void test_patch_final_newline() {
  // The patch does not mention the final newline, so the file keeps its state.
  CHECK_STR(apply_patch("a\nb", "@@ -1,2 +1,2 @@\n a\n-b\n+c\n").out, "a\nc");
  CHECK_STR(apply_patch("a\nb", "@@ -1,2 +1,3 @@\n a\n b\n+c\n").out, "a\nb\nc");
  CHECK_STR(apply_patch("a\r\nb", "@@ -1,2 +1,3 @@\n a\n b\n+c\n").out, "a\r\nb\r\nc");
  CHECK_STR(apply_patch("a\nb\n", "@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+c\n\\ No newline at end of file\n").out,
            "a\nc\n");
  // The patch changes it, in either direction.
  CHECK_STR(apply_patch("a\nb\n", "@@ -1,2 +1,2 @@\n a\n-b\n+b\n\\ No newline at end of file\n").out, "a\nb");
  CHECK_STR(apply_patch("a\nb", "@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+b\n").out, "a\nb\n");
  // A hunk that stops short of the last line leaves it alone.
  CHECK_STR(apply_patch("a\nb\nc", "@@ -1 +1 @@\n-a\n+A\n").out, "A\nb\nc");
  // Deleting everything leaves nothing, with or without a final newline.
  CHECK_STR(apply_patch("a\nb", "@@ -1,2 +0,0 @@\n-a\n-b\n\\ No newline at end of file\n").out, "");
}

// ---- rce_patch_apply: defects found in review ---------------------------------------------------

// A combined diff ("@@@", from a merge) has two columns of marks. Read as a unified hunk with no
// line numbers, its "++x" line used to be written into the file as "+x" once fuzz let go of the
// context.
void test_patch_combined_diff_is_refused() {
  const std::string_view combined = "@@@ -1,2 -1,2 +1,3 @@@\n  a\n++x\n  b\n";
  for (const uint32_t fuzz : {0u, 1u, 3u}) {
    const Patched p = apply_patch("a\nb\n", combined, fuzz);
    CHECK_EQ(p.status, RCE_E_INVAL);
    CHECK(p.out_is_null);
    CHECK(contains(p.err, "hunk header"));
  }
}

// A hunk without line numbers is found by its text. With no text to find it used to be written at
// the top of the file, or wherever fuzz had stopped looking.
void test_patch_needs_a_place() {
  const Patched bare = apply_patch("a\nb\n", "@@ @@\n+new\n");
  CHECK_EQ(bare.status, RCE_E_CONFLICT);
  CHECK(bare.out_is_null);
  CHECK(contains(bare.err, "hunk 1 of 1") && contains(bare.err, "no line numbers"));
  for (const uint32_t fuzz : {1u, 3u}) {
    const Patched lost = apply_patch("a\nb\nc\n", "@@ @@\n not there\n+new\n", fuzz);
    CHECK_EQ(lost.status, RCE_E_CONFLICT);
    CHECK(lost.out_is_null);
    CHECK(contains(lost.err, "The nearest text is"));
  }
  CHECK_EQ(apply_patch("a\nb\nc\n", "@@ @@\n a\n-b\n+B\n@@ @@\n+tail\n").status, RCE_E_CONFLICT);
  // An empty file leaves no choice to make, and a stated line is a place even without context.
  CHECK_STR(apply_patch("", "@@ @@\n+new\n").out, "new\n");
  CHECK_STR(apply_patch("a\nb\n", "@@ -1,0 +2 @@\n+new\n").out, "a\nnew\nb\n");
  // Fuzz still works for such a hunk while some of its text is left to find.
  const Patched found = apply_patch("x\na\nb\nc\n", "@@ @@\n WRONG\n b\n+new\n c\n", 1);
  CHECK_STR(found.out, "x\na\nb\nnew\nc\n");
}

void test_patch_later_unique_hunk_disambiguates_shifted_context() {
  const std::string file = "one\ntwo\na\nx\na\nx\nmid\nanchor\n";
  const std::string patch = "@@ -3,2 +3,3 @@\n a\n+NEW\n x\n@@ -5,2 +6,2 @@\n mid\n-anchor\n+ANCHOR\n";
  const Patched result = apply_patch(file, patch);
  CHECK_EQ(result.status, RCE_OK);
  CHECK_STR(result.out, "one\ntwo\na\nx\na\nNEW\nx\nmid\nANCHOR\n");
  CHECK_STR(result.info, "{\"hunks\":2,\"offsets\":[2,2],\"fuzz_used\":[0,0]}");
}

void test_patch_missing_newline_marker_anchors_at_end() {
  const Patched result = apply_patch("top\ns\n-\ns\n-\n", "@@ -3,2 +3,2 @@\n s\n--\n+-\n\\ No newline at end of file\n");
  CHECK_EQ(result.status, RCE_OK);
  CHECK_STR(result.out, "top\ns\n-\ns\n-");
}

// git format-patch ends with "-- " and a version. After a hunk whose counts were left out (one
// line each), that line used to be read as the removal of a line "- ".
void test_patch_mail_signature() {
  const std::string_view mail =
      "From 1234 Mon Sep 17 00:00:00 2001\nSubject: [PATCH] one line\n---\n f | 2 +-\n 1 file changed\n\n"
      "diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-a\n+b\n-- \n2.43.0\n\n";
  const Patched p = apply_patch("a\n", mail);
  CHECK_EQ(p.status, RCE_OK);
  CHECK_STR(p.out, "b\n");
  // A removed line "- " inside the counted part of a hunk is still a removed line.
  CHECK_STR(apply_patch("- \nq\n", "@@ -1,2 +1 @@\n-- \n q\n").out, "q\n");
  CHECK_STR(apply_patch("- \nq\n", "@@ -1 +0,0 @@\n-- \n").out, "q\n");
}

// A header with nothing under it is a patch cut short. It used to "apply" and change nothing.
void test_patch_header_without_body() {
  for (const std::string_view patch : {"@@ -1 +1 @@\n"sv, "@@ -1 +1 @@"sv, "@@ @@\n"sv, "@@\n\n\n"sv,
                                       "@@ -1 +1 @@\n-a\n+b\n@@ -3 +3 @@\n"sv}) {
    const Patched p = apply_patch("a\nb\nc\n", patch);
    CHECK_EQ(p.status, RCE_E_INVAL);
    CHECK(p.out_is_null);
    CHECK(contains(p.err, "cut short"));
  }
  // A hunk that says it holds no lines is at least consistent.
  CHECK_STR(apply_patch("a\n", "@@ -1,0 +1,0 @@\n").out, "a\n");
}

std::string repeated(std::string_view text, size_t times) {
  std::string out;
  out.reserve(text.size() * times);
  for (size_t i = 0; i < times; i++) out += text;
  return out;
}

// Unfixed, each of these took tens of seconds: lines x lines work on input a model can write.
constexpr double kQuick = 5.0;

// A long run of one line in the file and in the hunk: every place nearly fits.
void test_patch_repetitive_file_is_linear() {
  const size_t run = 20000;
  const std::string hunk = "@@ -1," + std::to_string(run + 1) + " +1," + std::to_string(run + 1) + " @@\n" +
                           repeated(" x\n", run) + "-y\n+z\n";
  const std::string file = repeated("x\n", 200000);
  auto start = std::chrono::steady_clock::now();
  const Patched miss = apply_patch(file, hunk);
  CHECK(seconds_since(start) < kQuick);
  CHECK_EQ(miss.status, RCE_E_CONFLICT);
  CHECK(contains(miss.err, "hunk 1 of 1"));

  // The only place that fits is the very end.
  start = std::chrono::steady_clock::now();
  const Patched hit = apply_patch(file + "y\n", hunk, 3);
  CHECK(seconds_since(start) < kQuick);
  CHECK_EQ(hit.status, RCE_OK);
  CHECK(hit.out == file + "z\n");
  CHECK_STR(hit.info, "{\"hunks\":1,\"offsets\":[180000],\"fuzz_used\":[0]}");
}

// The same search must still pick the place nearest the stated line, the later of two equally near.
void test_patch_repetitive_file_nearest_place() {
  const size_t run = 20000;
  // "y" at lines 25001 and 48001, so the hunk fits at lines 5001 and 28001 and nowhere else.
  const std::string file = repeated("x\n", 25000) + "y\n" + repeated("x\n", 22999) + "y\n" + repeated("x\n", 30000);
  const std::string body = repeated(" x\n", run) + "-y\n+z\n";
  const auto patch_at = [&](size_t line) {
    return "@@ -" + std::to_string(line) + "," + std::to_string(run + 1) + " +" + std::to_string(line) + "," +
           std::to_string(run + 1) + " @@\n" + body;
  };
  const std::string first_changed = repeated("x\n", 25000) + "z\n" + repeated("x\n", 22999) + "y\n" + repeated("x\n", 30000);
  const std::string second_changed = repeated("x\n", 25000) + "y\n" + repeated("x\n", 22999) + "z\n" + repeated("x\n", 30000);
  const auto start = std::chrono::steady_clock::now();
  const Patched tie = apply_patch(file, patch_at(16501));
  CHECK(tie.out == second_changed);
  CHECK_STR(tie.info, "{\"hunks\":1,\"offsets\":[11500],\"fuzz_used\":[0]}");
  const Patched lower = apply_patch(file, patch_at(16500));
  CHECK(lower.out == first_changed);
  CHECK_STR(lower.info, "{\"hunks\":1,\"offsets\":[-11499],\"fuzz_used\":[0]}");
  const Patched upper = apply_patch(file, patch_at(16502));
  CHECK(upper.out == second_changed);
  CHECK_STR(upper.info, "{\"hunks\":1,\"offsets\":[11499],\"fuzz_used\":[0]}");
  CHECK(seconds_since(start) < kSlow);
}

// A hunk without counts that is mostly blank lines: each blank line used to rescan all the rest.
void test_patch_blank_lines_are_linear() {
  const std::string blanks = repeated("\n", 200000);
  const auto start = std::chrono::steady_clock::now();
  const Patched p = apply_patch(blanks + "x\ny\n", "@@ @@\n" + blanks + " x\n-y\n+z\n");
  CHECK(seconds_since(start) < kQuick);
  CHECK_EQ(p.status, RCE_OK);
  CHECK(p.out == blanks + "x\nz\n");
  // Blank lines at the end of a patch are not context; CRLF ones neither.
  CHECK_STR(apply_patch("a\nb\n\n\n", "@@ @@\n-a\n+A\n\n\n\n").out, "A\nb\n\n\n");
  CHECK_STR(apply_patch("a\nb\n\n\n", "@@ @@\n-a\n+A\n\r\n\r\n").out, "A\nb\n\n\n");
  CHECK_STR(apply_patch("a\r\n\r\n\r\nb\r\n", "@@ @@\n a\r\n\r\n\r\n-b\r\n+B\r\n").out, "a\r\n\r\n\r\nB\r\n");
}

// A diff applied to a file with lines added above it: every hunk lands that much lower.
void test_property_shifted_file() {
  Rng rng{6};
  int failures = 0;
  for (int i = 0; i < 1500 && failures < 3; i++) {
    const std::string a = random_text(rng, 40, kAllWords, 10);
    const std::string b = mutate(rng, a, kAllWords, 10);
    if (a.empty() || a == b) continue;
    const uint32_t shift = 1 + rng.below(7);
    std::string above;
    for (uint32_t k = 0; k < shift; k++) above += "only above " + std::to_string(k) + "\n";
    const std::string patch = diff(a, b, 1 + rng.below(4)).text;
    const Patched p = apply_patch(above + a, patch);
    const std::string offset = "[" + std::to_string(shift);
    if (p.status == RCE_OK && p.out == above + b && contains(p.info, "\"offsets\":" + offset)) continue;
    failures++;
    std::fprintf(stderr, "  shifted case %d by %u: status %d info %s err %s\n  a: %s\n  b: %s\n  got: %s\n  patch: %s\n", i,
                 shift, p.status, p.info.c_str(), p.err.c_str(), escaped(a).c_str(), escaped(b).c_str(),
                 escaped(p.out).c_str(), escaped(patch).c_str());
  }
  CHECK_EQ(failures, 0);
}

// ---- rce_locate ---------------------------------------------------------------------------------

void test_locate_exact() {
  const std::string_view hay = "one\ntwo\nthree\ntwo\n";
  const Located twice = locate(hay, "two");
  CHECK_EQ(twice.status, RCE_OK);
  CHECK_STR(twice.json, "{\"rung\":0,\"matches\":[{\"start\":4,\"end\":7,\"line_start\":2,\"line_end\":2},"
                        "{\"start\":14,\"end\":17,\"line_start\":4,\"line_end\":4}]}");
  CHECK_STR(locate(hay, "two\nthree\n").json,
            "{\"rung\":0,\"matches\":[{\"start\":4,\"end\":14,\"line_start\":2,\"line_end\":3}]}");
  // A match inside one line, and one that starts and ends inside lines.
  CHECK_STR(locate(hay, "hre").json, "{\"rung\":0,\"matches\":[{\"start\":9,\"end\":12,\"line_start\":3,\"line_end\":3}]}");
  CHECK_STR(locate(hay, "o\nthr").json, "{\"rung\":0,\"matches\":[{\"start\":6,\"end\":11,\"line_start\":2,\"line_end\":3}]}");
  // The whole file, and the last bytes of a file without a final newline.
  CHECK_STR(locate(hay, hay).json, "{\"rung\":0,\"matches\":[{\"start\":0,\"end\":18,\"line_start\":1,\"line_end\":4}]}");
  CHECK_STR(locate("a\nbc", "c").json, "{\"rung\":0,\"matches\":[{\"start\":3,\"end\":4,\"line_start\":2,\"line_end\":2}]}");
  // Matches do not overlap: "aa" is in "aaaaa" twice, as replace-all would see it.
  CHECK_STR(locate("aaaaa", "aa").json, "{\"rung\":0,\"matches\":[{\"start\":0,\"end\":2,\"line_start\":1,\"line_end\":1},"
                                         "{\"start\":2,\"end\":4,\"line_start\":1,\"line_end\":1}]}");
  // A needle that is only a line break.
  CHECK_STR(locate("a\nb\n", "\n", RCE_LOCATE_EXACT).json,
            "{\"rung\":0,\"matches\":[{\"start\":1,\"end\":2,\"line_start\":1,\"line_end\":1},"
            "{\"start\":3,\"end\":4,\"line_start\":2,\"line_end\":2}]}");
}

void test_locate_bytes() {
  // Offsets count bytes, whatever the bytes are.
  CHECK_STR(locate("\xff\xfe x\n\xc3\xa9t\xc3\xa9\n"sv, "t\xc3\xa9"sv).json,
            "{\"rung\":0,\"matches\":[{\"start\":7,\"end\":10,\"line_start\":2,\"line_end\":2}]}");
  CHECK_STR(locate("a\0b\nc\0d\n"sv, "c\0d"sv).json,
            "{\"rung\":0,\"matches\":[{\"start\":4,\"end\":7,\"line_start\":2,\"line_end\":2}]}");
  CHECK_STR(locate("\xff\n\xfe\n"sv, "\xfe"sv).json,
            "{\"rung\":0,\"matches\":[{\"start\":2,\"end\":3,\"line_start\":2,\"line_end\":2}]}");
}

void test_locate_line_endings() {
  const std::string_view crlf = "a\r\nb\r\nc\r\n";
  CHECK_STR(locate(crlf, "a\nb\n").json, "{\"rung\":1,\"matches\":[{\"start\":0,\"end\":6,\"line_start\":1,\"line_end\":2}]}");
  // Without a terminator on the needle's last line, the file's terminator stays outside the match.
  CHECK_STR(locate(crlf, "a\nb").json, "{\"rung\":1,\"matches\":[{\"start\":0,\"end\":4,\"line_start\":1,\"line_end\":2}]}");
  CHECK_STR(locate(crlf, "b\nc").json, "{\"rung\":1,\"matches\":[{\"start\":3,\"end\":7,\"line_start\":2,\"line_end\":3}]}");
  // The reverse: a CRLF needle against an LF file.
  CHECK_STR(locate("a\nb\nc\n", "a\r\nb\r\n").json,
            "{\"rung\":1,\"matches\":[{\"start\":0,\"end\":4,\"line_start\":1,\"line_end\":2}]}");
  // The file's last line has no terminator at all.
  CHECK_STR(locate("a\r\nb", "a\nb\n").json, "{\"rung\":1,\"matches\":[{\"start\":0,\"end\":4,\"line_start\":1,\"line_end\":2}]}");
  // Several matches, and no overlap between them.
  CHECK_STR(locate("x\r\nx\r\nx\r\nx\r\nx\r\n", "x\nx\n").json,
            "{\"rung\":1,\"matches\":[{\"start\":0,\"end\":6,\"line_start\":1,\"line_end\":2},"
            "{\"start\":6,\"end\":12,\"line_start\":3,\"line_end\":4}]}");
  // Capped at rung 0 the same needle is not found, and the nearest window says where it almost is.
  CHECK_STR(locate(crlf, "a\nb\n", RCE_LOCATE_EXACT).json,
            "{\"rung\":0,\"matches\":[],\"nearest\":{\"line_start\":1,\"line_end\":2,\"similarity\":100}}");
}

void test_locate_trailing_whitespace() {
  const std::string_view hay = "foo  \nbar\t\nbaz\n";
  CHECK_STR(locate(hay, "foo\nbar\n").json,
            "{\"rung\":2,\"matches\":[{\"start\":0,\"end\":11,\"line_start\":1,\"line_end\":2}]}");
  CHECK_STR(locate(hay, "foo\nbar\n", RCE_LOCATE_LINE_ENDINGS).json,
            "{\"rung\":1,\"matches\":[],\"nearest\":{\"line_start\":1,\"line_end\":2,\"similarity\":100}}");
  // The needle is the side with the stray blanks, and the file is CRLF.
  CHECK_STR(locate("foo\r\nbar\r\n", "foo \nbar\t\t\n").json,
            "{\"rung\":2,\"matches\":[{\"start\":0,\"end\":10,\"line_start\":1,\"line_end\":2}]}");
  // Leading whitespace still counts at this rung.
  CHECK_STR(locate("  foo\nbar \n", "foo\nbar\n", RCE_LOCATE_TRAILING_WS).json,
            "{\"rung\":2,\"matches\":[],\"nearest\":{\"line_start\":1,\"line_end\":2,\"similarity\":100}}");
}

void test_locate_indent() {
  const std::string_view hay = "fn main() {\n    if x {\n        y();\n    }\n}\n";
  CHECK_STR(locate(hay, "if x {\n    y();\n}\n").json,
            "{\"rung\":3,\"matches\":[{\"start\":12,\"end\":42,\"line_start\":2,\"line_end\":4}],\"indent_delta\":\"    \"}");
  // Tabs in the file.
  CHECK_STR(locate("\tif x {\n\t\ty();\n\t}\n", "if x {\n\ty();\n}\n").json,
            "{\"rung\":3,\"matches\":[{\"start\":0,\"end\":18,\"line_start\":1,\"line_end\":3}],\"indent_delta\":\"\\t\"}");
  // A needle that is itself indented, moved one level deeper with a tab in front of its spaces.
  CHECK_STR(locate("\t  a\n\t    b\n", "  a\n    b\n").json,
            "{\"rung\":3,\"matches\":[{\"start\":0,\"end\":12,\"line_start\":1,\"line_end\":2}],\"indent_delta\":\"\\t\"}");
  // Blank lines inside the block carry no indentation and do not have to.
  CHECK_STR(locate("  a\n\n  b\n", "a\n\nb\n").json,
            "{\"rung\":3,\"matches\":[{\"start\":0,\"end\":9,\"line_start\":1,\"line_end\":3}],\"indent_delta\":\"  \"}");
  CHECK_STR(locate("  a\n   \n  b\n", "a\n\nb").json,
            "{\"rung\":3,\"matches\":[{\"start\":0,\"end\":11,\"line_start\":1,\"line_end\":3}],\"indent_delta\":\"  \"}");
  // CRLF and trailing blanks are still forgiven at this rung.
  CHECK_STR(locate("    a \r\n    b\r\n", "a\nb\n").json,
            "{\"rung\":3,\"matches\":[{\"start\":0,\"end\":15,\"line_start\":1,\"line_end\":2}],\"indent_delta\":\"    \"}");
}

void test_locate_indent_must_be_common() {
  // The lines moved by different amounts: that is not a common change.
  CHECK_STR(locate("  a\n      b\n", "a\n  b\n").json,
            "{\"rung\":3,\"matches\":[],\"nearest\":{\"line_start\":1,\"line_end\":2,\"similarity\":100}}");
  // Spaces in the needle where the file has a tab: no text to prepend turns one into the other.
  CHECK_STR(locate("\ta\n\t\tb\n", "    a\n        b\n").json,
            "{\"rung\":3,\"matches\":[],\"nearest\":{\"line_start\":1,\"line_end\":2,\"similarity\":100}}");
  // The needle is deeper than the file: nothing to prepend takes indentation away.
  CHECK_STR(locate("a\n  b\n", "    a\n      b\n").json,
            "{\"rung\":3,\"matches\":[],\"nearest\":{\"line_start\":1,\"line_end\":2,\"similarity\":100}}");
  // Capped below rung 3, re-indented text is not a match.
  CHECK_STR(locate("    a\n    b\n", "a\nb\n", RCE_LOCATE_TRAILING_WS).json,
            "{\"rung\":2,\"matches\":[],\"nearest\":{\"line_start\":1,\"line_end\":2,\"similarity\":100}}");
}

void test_locate_indent_multiple() {
  // Two copies at the same depth, with a third at the wrong relative depth between them.
  const std::string_view hay = "  a\n  b\n  a\n    b\n  a\n  b\n";
  CHECK_STR(locate(hay, "a\nb\n").json,
            "{\"rung\":3,\"matches\":[{\"start\":0,\"end\":8,\"line_start\":1,\"line_end\":2},"
            "{\"start\":18,\"end\":26,\"line_start\":5,\"line_end\":6}],\"indent_delta\":\"  \"}");
  // Copies at different depths are all reported; the delta is the first one's.
  CHECK_STR(locate("  a\n  b\n\ta\n\tb\n", "a\nb\n").json,
            "{\"rung\":3,\"matches\":[{\"start\":0,\"end\":8,\"line_start\":1,\"line_end\":2},"
            "{\"start\":8,\"end\":14,\"line_start\":3,\"line_end\":4}],\"indent_delta\":\"  \"}");
}

// Rung 3 checks each candidate window line by line. A file that repeats the needle's text at every
// line with indentation that never agrees is refused with RCE_E_LIMIT instead of being searched
// for minutes; the header does not name this limit.
void test_locate_indent_work_limit() {
  std::string hay;
  for (int i = 0; i < 200000; i++) hay += i % 2 == 0 ? "  x\n" : " x\n";
  const auto start = std::chrono::steady_clock::now();
  const Located refused = locate(hay, repeated("x\n", 2000));
  CHECK_EQ(refused.status, RCE_E_LIMIT);
  CHECK_STR(refused.json, "");
  // Below rung 3 the same input is simply not found.
  const Located plain = locate(hay, repeated("x\n", 2000), RCE_LOCATE_TRAILING_WS);
  CHECK_EQ(plain.status, RCE_OK);
  CHECK(plain.json.starts_with("{\"rung\":2,\"matches\":[],\"nearest\":{\"line_start\":1,\"line_end\":2000,"));
  CHECK(seconds_since(start) < kSlow);
}

void test_locate_stops_at_first_rung() {
  // An exact copy and a copy with trailing blanks: only the exact one is reported.
  CHECK_STR(locate("foo\nbar\nfoo \nbar\n", "foo\nbar\n").json,
            "{\"rung\":0,\"matches\":[{\"start\":0,\"end\":8,\"line_start\":1,\"line_end\":2}]}");
  // A CRLF copy and an indented copy: rung 1 wins, rung 3 is never tried.
  CHECK_STR(locate("  a\n  b\na\r\nb\r\n", "a\nb\n").json,
            "{\"rung\":1,\"matches\":[{\"start\":8,\"end\":14,\"line_start\":3,\"line_end\":4}]}");
}

void test_locate_nearest() {
  const std::string_view hay = "alpha\nbeta\ngamma\ndelta\n";
  CHECK_STR(locate(hay, "betta\ngamma\n").json,
            "{\"rung\":3,\"matches\":[],\"nearest\":{\"line_start\":2,\"line_end\":3,\"similarity\":94}}");
  // A one-line needle with a typo, somewhere in a longer file.
  const std::string file = numbered(1, 300) + "let total = compute(items);\n" + numbered(400, 700);
  CHECK_STR(locate(file, "let total = compute(item);\n").json,
            "{\"rung\":3,\"matches\":[],\"nearest\":{\"line_start\":301,\"line_end\":301,\"similarity\":98}}");
  // Nothing alike at all still reports a window, with a low score.
  const Located none = locate("aaa\nbbb\n", "zzz\n");
  CHECK_STR(none.json, "{\"rung\":3,\"matches\":[],\"nearest\":{\"line_start\":1,\"line_end\":1,\"similarity\":0}}");
  // A needle longer than the file: the window is the whole file.
  CHECK_STR(locate("a\nb\n", "a\nb\nc\nd\n").json,
            "{\"rung\":3,\"matches\":[],\"nearest\":{\"line_start\":1,\"line_end\":2,\"similarity\":50}}");
  // An empty file has no window to report.
  CHECK_STR(locate("", "a\n").json, "{\"rung\":3,\"matches\":[]}");
  rce_buf out{};
  CHECK_EQ(rce_locate(nullptr, 0, bytes("a"), 1, RCE_LOCATE_EXACT, &out), RCE_OK);
  CHECK_STR(take(out), "{\"rung\":0,\"matches\":[]}");
}

void test_locate_bad_arguments() {
  rce_buf out{};
  CHECK_EQ(rce_locate(bytes("abc"), 3, bytes(""), 0, RCE_LOCATE_INDENT, &out), RCE_E_INVAL);
  CHECK_EQ(rce_locate(bytes("abc"), 3, nullptr, 0, RCE_LOCATE_INDENT, &out), RCE_E_INVAL);
  CHECK_EQ(rce_locate(bytes("abc"), 3, nullptr, 2, RCE_LOCATE_INDENT, &out), RCE_E_INVAL);
  CHECK_EQ(rce_locate(nullptr, 3, bytes("a"), 1, RCE_LOCATE_INDENT, &out), RCE_E_INVAL);
  CHECK_EQ(rce_locate(bytes("abc"), 3, bytes("a"), 1, -1, &out), RCE_E_INVAL);
  CHECK_EQ(rce_locate(bytes("abc"), 3, bytes("a"), 1, 4, &out), RCE_E_INVAL);
  CHECK_EQ(rce_locate(bytes("abc"), 3, bytes("a"), 1, RCE_LOCATE_INDENT, nullptr), RCE_E_INVAL);
  CHECK(out.ptr == nullptr);
}

void test_locate_large() {
  const std::string hay = big_file(45000, 5);
  const std::vector<std::string_view> lines = lines_of(hay);
  const size_t first = lines.size() - 40;
  std::string needle;
  for (size_t i = first; i < first + 5; i++) needle += lines[i];
  const size_t start = static_cast<size_t>(lines[first].data() - hay.data());
  const std::string want = "{\"rung\":0,\"matches\":[{\"start\":" + std::to_string(start) + ",\"end\":" +
                           std::to_string(start + needle.size()) + ",\"line_start\":" + std::to_string(first + 1) +
                           ",\"line_end\":" + std::to_string(first + 5) + "}]}";
  const auto begin = std::chrono::steady_clock::now();
  CHECK_STR(locate(hay, needle).json, want);
  // The same block re-indented needs every rung, over the whole file.
  std::string shifted;
  for (std::string_view line : lines) shifted += line.size() > 1 ? "\t" + std::string(line) : std::string(line);
  const Located deep = locate(shifted, needle);
  CHECK(deep.json.starts_with("{\"rung\":3,\"matches\":[{\"start\":"));
  CHECK(deep.json.ends_with("\"indent_delta\":\"\\t\"}"));
  // And a block that is nowhere: all rungs fail, then the nearest window is searched for.
  const Located missing = locate(hay, "line 100 nope\nline 101 nope\n");
  CHECK(contains(missing.json, "\"matches\":[],\"nearest\":{\"line_start\":"));
  CHECK(seconds_since(begin) < kSlow);
}

// ---- use from many threads, and again and again -------------------------------------------------

struct Baseline {
  std::string a;
  std::string b;
  std::string diff_text;
  std::string located;
};

void test_threads_and_repeated_use() {
  Rng rng{99};
  std::vector<Baseline> cases;
  for (int i = 0; i < 24; i++) {
    Baseline c;
    c.a = random_text(rng, 80, kAllWords, 10);
    c.b = mutate(rng, c.a, kAllWords, 10);
    c.diff_text = diff(c.a, c.b).text;
    c.located = locate(c.a, "gamma\n").json;
    cases.push_back(std::move(c));
  }
  std::atomic<int> wrong{0};
  const auto work = [&]() {
    for (int round = 0; round < 40; round++) {
      for (const Baseline& c : cases) {
        if (diff(c.a, c.b).text != c.diff_text) wrong++;
        const Patched p = apply_patch(c.a, c.diff_text);
        if (p.status != RCE_OK || p.out != c.b) wrong++;
        if (locate(c.a, "gamma\n").json != c.located) wrong++;
        if (apply_patch(c.b, "@@ -1 +1 @@\n-never there\n+x\n", 3).status != RCE_E_CONFLICT) wrong++;
      }
    }
  };
  std::vector<std::thread> threads;
  for (int t = 0; t < 8; t++) threads.emplace_back(work);
  for (std::thread& thread : threads) thread.join();
  CHECK_EQ(wrong.load(), 0);
}

}  // namespace

int main() {
  RUN(test_diff_identical);
  RUN(test_diff_empty_sides);
  RUN(test_diff_no_trailing_newline);
  RUN(test_diff_crlf_is_content);
  RUN(test_diff_single_line);
  RUN(test_diff_hunk_merging);
  RUN(test_diff_context_sizes);
  RUN(test_diff_line_numbers);
  RUN(test_diff_labels);
  RUN(test_diff_bytes_are_kept);
  RUN(test_diff_bad_arguments);
  RUN(test_diff_size_limit);
  RUN(test_property_plain_text);
  RUN(test_property_hostile_lines);
  RUN(test_property_crlf_files);
  RUN(test_property_repetitive);
  RUN(test_property_longer);
  RUN(test_diff_large_scattered_edits);
  RUN(test_diff_large_unrelated);
  RUN(test_diff_moved_block);
  RUN(test_system_patch_accepts_our_diffs);
  RUN(test_patch_basic);
  RUN(test_patch_git_dress);
  RUN(test_patch_missing_counts);
  RUN(test_patch_malformed);
  RUN(test_patch_empty_patch_changes_nothing);
  RUN(test_patch_offsets);
  RUN(test_patch_nearest_place_wins);
  RUN(test_patch_hunks_stay_in_order);
  RUN(test_patch_fuzz);
  RUN(test_patch_fuzz_with_offset);
  RUN(test_patch_conflict_report);
  RUN(test_patch_crlf_and_lf);
  RUN(test_patch_final_newline);
  RUN(test_patch_combined_diff_is_refused);
  RUN(test_patch_needs_a_place);
  RUN(test_patch_later_unique_hunk_disambiguates_shifted_context);
  RUN(test_patch_missing_newline_marker_anchors_at_end);
  RUN(test_patch_mail_signature);
  RUN(test_patch_header_without_body);
  RUN(test_patch_repetitive_file_is_linear);
  RUN(test_patch_repetitive_file_nearest_place);
  RUN(test_patch_blank_lines_are_linear);
  RUN(test_property_shifted_file);
  RUN(test_locate_exact);
  RUN(test_locate_bytes);
  RUN(test_locate_line_endings);
  RUN(test_locate_trailing_whitespace);
  RUN(test_locate_indent);
  RUN(test_locate_indent_must_be_common);
  RUN(test_locate_indent_multiple);
  RUN(test_locate_indent_work_limit);
  RUN(test_locate_stops_at_first_rung);
  RUN(test_locate_nearest);
  RUN(test_locate_bad_arguments);
  RUN(test_locate_large);
  RUN(test_threads_and_repeated_use);
  return check_done();
}
