// Unified patch application (rce_patch_apply).
//
// Parsing is strict about what a hunk claims and lenient about how it is dressed: git headers,
// "a/" and "b/" prefixes and CRLF transport are accepted, but a hunk whose body disagrees with
// the counts in its header is refused, because that is what a truncated patch looks like and
// applying half a hunk would corrupt the file quietly.
//
// Lines are compared without their terminators, so a patch written with LF applies to a CRLF
// file and the reverse. Context lines are copied from the file, never from the patch, and added
// lines take the file's line endings unless the patch itself matched the file byte for byte.
#include "diff.hpp"

#include <algorithm>
#include <optional>
#include <string>

namespace rce::diff {
namespace {

constexpr uint32_t kMaxFuzz = 3;
constexpr size_t kShownLines = 12;   // lines of each side quoted when a hunk does not apply
constexpr size_t kShownBytes = 200;  // bytes of one quoted line
constexpr size_t kMaxDigits = 18;    // a line number longer than this is not a line number

struct BodyLine {
  char kind;              // ' ' context, '-' removed, '+' added
  std::string_view text;  // without the "\n" that ended the patch line
  bool newline;           // false when followed by "\ No newline at end of file"
};

struct Hunk {
  size_t number = 0;      // 1-based, for messages
  size_t patch_line = 0;  // 1-based line of the header within the patch
  std::string_view header;
  bool has_range = false;
  uint64_t old_start = 0;
  std::vector<BodyLine> lines;

  size_t count(char other) const {
    return static_cast<size_t>(std::count_if(lines.begin(), lines.end(), [&](const BodyLine& l) { return l.kind != other; }));
  }
  size_t old_count() const { return count('+'); }
  size_t leading_context() const {
    size_t n = 0;
    while (n < lines.size() && lines[n].kind == ' ') n++;
    return n;
  }
  size_t trailing_context() const {
    size_t n = 0;
    while (n < lines.size() && lines[lines.size() - 1 - n].kind == ' ') n++;
    return n;
  }
};

std::string_view drop_cr(std::string_view line) {
  if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
  return line;
}

bool is_body_start(std::string_view line) {
  return !line.empty() && (line[0] == ' ' || line[0] == '+' || line[0] == '-' || line[0] == '\\');
}

// ---- parsing ------------------------------------------------------------------------------------

struct Counts {
  bool old_given = false;
  bool new_given = false;
  uint64_t old_count = 1;  // a count left out of the header means one line
  uint64_t new_count = 1;
};

class Parser {
 public:
  explicit Parser(std::string_view patch) {
    for (std::string_view line : split_lines(patch)) {
      if (has_newline(line)) line.remove_suffix(1);
      lines_.push_back(line);
    }
  }

  // Fills `hunks`; on a malformed patch returns false with the reason in `error`.
  bool parse(std::vector<Hunk>& hunks, std::string& error) {
    // One file's header has at most one line of each kind: "diff ", "Index: ", and the "---"/"+++"
    // pair. A second of any kind, or any of them after a hunk, is another file.
    bool seen[3] = {false, false, false};
    bool stray_text = false;
    while (at_ < lines_.size()) {
      const std::string_view line = lines_[at_];
      if (line.starts_with("@@")) {
        Hunk hunk;
        hunk.number = hunks.size() + 1;
        if (!read_hunk(hunk, error)) return false;
        hunks.push_back(std::move(hunk));
        continue;
      }
      const std::string_view bare = drop_cr(line);
      if (!hunks.empty() && (bare == "-- " || bare == "--")) break;  // a mail signature ends the patch
      if (const int kind = file_header_kind(at_); kind >= 0) {
        if (seen[kind] || !hunks.empty()) {
          error = "the patch covers more than one file (second file at patch line " + std::to_string(at_ + 1) + ")";
          return false;
        }
        seen[kind] = true;
      } else if (!hunks.empty() && is_body_start(line) && line[0] != '\\') {
        // Refused rather than skipped: these are lines someone meant to apply.
        error = "hunk " + std::to_string(hunks.size()) + " has more lines than its header says (patch line " +
                std::to_string(at_ + 1) + ")";
        return false;
      } else if (!bare.empty() && !is_preamble(bare)) {
        stray_text = true;
      }
      at_++;
    }
    if (hunks.empty() && stray_text) {
      error = "the patch has no hunks (no line starts with \"@@\")";
      return false;
    }
    return true;
  }

 private:
  // Which kind of file-header line is at `at`: 0 "diff ", 1 "Index: ", 2 the "---" line of a
  // "---"/"+++" pair, or -1 for none. "--- " only counts when "+++ " follows, since a removed line
  // whose text begins with "-- " looks the same.
  int file_header_kind(size_t at) const {
    const std::string_view line = lines_[at];
    if (line.starts_with("diff ")) return 0;
    if (line.starts_with("Index: ")) return 1;
    return line.starts_with("--- ") && at + 1 < lines_.size() && lines_[at + 1].starts_with("+++ ") ? 2 : -1;
  }
  bool starts_file(size_t at) const { return file_header_kind(at) >= 0; }

  static bool is_preamble(std::string_view line) {
    static constexpr std::string_view known[] = {"--- ", "+++ ", "index ", "old mode ", "new mode ",
                                                 "new file mode ", "deleted file mode ", "similarity index ",
                                                 "dissimilarity index ", "rename from ", "rename to ",
                                                 "copy from ", "copy to ", "===="};
    return std::any_of(std::begin(known), std::end(known), [&](std::string_view k) { return line.starts_with(k); });
  }

  static bool read_number(std::string_view& rest, uint64_t& value) {
    size_t digits = 0;
    value = 0;
    while (digits < rest.size() && rest[digits] >= '0' && rest[digits] <= '9') {
      value = value * 10 + static_cast<uint64_t>(rest[digits] - '0');
      if (++digits > kMaxDigits) return false;
    }
    rest.remove_prefix(digits);
    return digits > 0;
  }

  // "-l[,s]" or "+l[,s]".
  static bool read_range(std::string_view& rest, char sign, uint64_t& start, uint64_t& count, bool& given) {
    if (rest.empty() || rest[0] != sign) return false;
    rest.remove_prefix(1);
    if (!read_number(rest, start)) return false;
    given = !rest.empty() && rest[0] == ',';
    if (!given) return true;
    rest.remove_prefix(1);
    return read_number(rest, count);
  }

  static void skip_spaces(std::string_view& rest) {
    while (!rest.empty() && rest[0] == ' ') rest.remove_prefix(1);
  }

  // "@@ -l[,s] +l[,s] @@ ...". A header with no ranges at all ("@@ @@", as some tools and models
  // write) is accepted and means "find this text", with no line to start from.
  static bool read_header(std::string_view line, Hunk& hunk, Counts& counts) {
    if (line.starts_with("@@@")) return false;
    std::string_view rest = line.substr(2);
    skip_spaces(rest);
    if (rest.size() < 2 || rest[0] != '-' || rest[1] < '0' || rest[1] > '9') return true;
    uint64_t new_start = 0;
    if (!read_range(rest, '-', hunk.old_start, counts.old_count, counts.old_given)) return false;
    if (rest.empty() || rest[0] != ' ') return false;
    skip_spaces(rest);
    if (!read_range(rest, '+', new_start, counts.new_count, counts.new_given)) return false;
    skip_spaces(rest);
    hunk.has_range = true;
    return rest.starts_with("@@");
  }

  bool read_hunk(Hunk& hunk, std::string& error) {
    // A header ending in CR means the whole patch travelled as CRLF text: that CR is transport,
    // not content, on every line of the hunk.
    const bool transport = lines_[at_].ends_with('\r');
    hunk.patch_line = at_ + 1;
    hunk.header = drop_cr(lines_[at_]);
    Counts counts;
    if (!read_header(hunk.header, hunk, counts)) {
      error = "malformed hunk header at patch line " + std::to_string(at_ + 1);
      return false;
    }
    at_++;
    // With both counts written the body is exactly that long. With one left out the count is
    // one line, as the format says, but a longer body is read to its end: hand-written patches
    // leave counts out of hunks of any size.
    const bool exact = hunk.has_range && counts.old_given && counts.new_given;
    uint64_t seen_old = 0;
    uint64_t seen_new = 0;
    size_t blank_end = 0;
    bool blank_has_body = false;
    while (at_ < lines_.size()) {
      const bool full = hunk.has_range && seen_old == counts.old_count && seen_new == counts.new_count;
      if (exact && full) break;
      const std::string_view line = transport ? drop_cr(lines_[at_]) : lines_[at_];
      if (line.starts_with("@@")) break;
      if (!exact && full && drop_cr(line) == "-- ") break;
      if (!line.empty() && line[0] == '\\') {
        if (!hunk.lines.empty()) hunk.lines.back().newline = false;
        at_++;
        continue;
      }
      BodyLine body{' ', line, true};
      if (line.empty() || line == "\r") {
        // A context line for an empty line, with its leading space eaten along the way.
        if (!exact) {
          if (at_ >= blank_end) {
            blank_end = at_ + 1;
            while (blank_end < lines_.size() && drop_cr(lines_[blank_end]).empty()) blank_end++;
            blank_has_body = blank_end < lines_.size() && is_body_start(lines_[blank_end]) &&
                             !lines_[blank_end].starts_with("@@");
          }
          if (!blank_has_body) break;
          body.text = {};
        }
      } else if (line[0] == ' ' || line[0] == '+' || line[0] == '-') {
        body.kind = line[0];
        body.text = line.substr(1);
      } else {
        break;
      }
      if (!exact && (full || !hunk.has_range) && starts_file(at_)) break;
      const bool old_over = body.kind != '+' && seen_old == counts.old_count;
      const bool new_over = body.kind != '-' && seen_new == counts.new_count;
      if (exact && (old_over || new_over)) break;  // reported below as a count mismatch
      hunk.lines.push_back(body);
      seen_old += body.kind != '+' ? 1 : 0;
      seen_new += body.kind != '-' ? 1 : 0;
      at_++;
    }
    while (at_ < lines_.size() && lines_[at_].starts_with("\\")) {
      if (!hunk.lines.empty()) hunk.lines.back().newline = false;
      at_++;
    }
    const bool old_bad = counts.old_given && seen_old != counts.old_count;
    const bool new_bad = counts.new_given && seen_new != counts.new_count;
    const bool empty_bad = hunk.lines.empty() && !(hunk.has_range && counts.old_given && counts.new_given &&
                                                   counts.old_count == 0 && counts.new_count == 0);
    if (old_bad || new_bad || empty_bad) {
      error = "hunk " + std::to_string(hunk.number) + " (patch line " + std::to_string(hunk.patch_line) +
              "): its header and body disagree; the body has " + std::to_string(seen_old) + " old and " +
              std::to_string(seen_new) + " new lines. The patch may be cut short";
      return false;
    }
    return true;
  }

  std::vector<std::string_view> lines_;
  size_t at_ = 0;
};

// ---- applying -----------------------------------------------------------------------------------

// Where a hunk landed. Fuzz drops `lead_cut` context lines from the front of the hunk and
// `trail_cut` from the back; `pos` is the file line where the kept old lines begin.
struct Placement {
  size_t pos = 0;
  size_t lead_cut = 0;
  size_t trail_cut = 0;
  uint32_t fuzz = 0;
  int64_t offset = 0;
};

enum class Eol { keep, add_cr, strip_cr };

class Applier {
 public:
  Applier(std::string_view orig, std::span<const Hunk> hunks, uint32_t fuzz)
      : orig_(orig), hunks_(hunks), fuzz_(std::min(fuzz, kMaxFuzz)), lines_(split_lines(orig)) {
    keys_.reserve(lines_.size());
    size_t crlf = 0;
    size_t terminated = 0;
    for (std::string_view line : lines_) {
      keys_.push_back(chomp(line));
      crlf += line.ends_with("\r\n") ? 1 : 0;
      terminated += has_newline(line) ? 1 : 0;
    }
    eol_ = terminated != 0 && crlf * 2 > terminated ? "\r\n" : "\n";
  }

  // Place every hunk, in order. Returns false with `error` set at the first that fits nowhere.
  bool place(std::string& error) {
    size_t floor = 0;     // hunks apply in order: nothing may land above the previous one
    // A later uniquely placed hunk can disambiguate identical earlier contexts after lines
    // were inserted above the patch. A unique earlier match still wins regardless of this hint.
    int64_t drift = later_anchor().value_or(0);
    for (const Hunk& hunk : hunks_) {
      const std::optional<Placement> found = find(hunk, floor, drift);
      if (!found) {
        error = conflict(hunk);
        return false;
      }
      placements_.push_back(*found);
      if (hunk.has_range) drift = found->offset;
      // Cut lines are all context, so each is one old line that was not checked.
      floor = found->pos + hunk.old_count() - found->lead_cut - found->trail_cut;
    }
    return true;
  }

  std::string build() const {
    std::string out;
    out.reserve(orig_.size());
    size_t cursor = 0;
    for (size_t h = 0; h < hunks_.size(); h++) {
      const Placement& at = placements_[h];
      emit(out, file_range(cursor, at.pos));
      cursor = write_hunk(out, hunks_[h], at);
    }
    emit(out, file_range(cursor, lines_.size()));
    if (!hunks_.empty() && cursor == lines_.size() && !lines_.empty()) settle_final_newline(out);
    return out;
  }

  std::string info() const {
    std::string json = "{\"hunks\":" + std::to_string(hunks_.size()) + ",\"offsets\":[";
    for (size_t h = 0; h < placements_.size(); h++) {
      if (h != 0) json.push_back(',');
      json += std::to_string(placements_[h].offset);
    }
    json += "],\"fuzz_used\":[";
    for (size_t h = 0; h < placements_.size(); h++) {
      if (h != 0) json.push_back(',');
      json += std::to_string(placements_[h].fuzz);
    }
    json += "]}";
    return json;
  }

 private:
  std::span<const BodyLine> kept(const Hunk& hunk, const Placement& at) const {
    return std::span<const BodyLine>(hunk.lines).subspan(at.lead_cut, hunk.lines.size() - at.lead_cut - at.trail_cut);
  }

  bool matches(std::span<const std::string_view> want, size_t pos) const {
    for (size_t k = 0; k < want.size(); k++) {
      if (want[k] != keys_[pos + k]) return false;
    }
    return true;
  }

  template <class Visit>
  void each_match(std::span<const std::string_view> want, size_t first, Visit visit) const {
    std::vector<size_t> failure(want.size(), 0);
    for (size_t i = 1, k = 0; i < want.size(); i++) {
      while (k > 0 && want[i] != want[k]) k = failure[k - 1];
      if (want[i] == want[k]) k++;
      failure[i] = k;
    }
    for (size_t i = first, k = 0; i < keys_.size(); i++) {
      while (k > 0 && keys_[i] != want[k]) k = failure[k - 1];
      if (keys_[i] == want[k]) k++;
      if (k == want.size()) {
        if (!visit(i + 1 - want.size())) return;
        k = failure[k - 1];
      }
    }
  }

  static bool needs_end(std::span<const BodyLine> lines) {
    return std::any_of(lines.begin(), lines.end(), [](const BodyLine& line) { return !line.newline; });
  }

  std::optional<int64_t> later_anchor() const {
    for (size_t index = 1; index < hunks_.size(); index++) {
      const Hunk& hunk = hunks_[index];
      if (!hunk.has_range) continue;
      std::vector<std::string_view> want;
      for (const BodyLine& line : hunk.lines) if (line.kind != '+') want.push_back(drop_cr(line.text));
      if (want.empty()) continue;
      size_t count = 0;
      size_t only = 0;
      each_match(std::span<const std::string_view>(want), 0, [&](size_t candidate) {
        if (needs_end(hunk.lines) && candidate + want.size() != keys_.size()) return true;
        only = candidate;
        return ++count < 2;
      });
      if (count == 1) {
        const int64_t start = static_cast<int64_t>(hunk.old_start);
        return static_cast<int64_t>(only) - (start == 0 ? 0 : start - 1);
      }
    }
    return std::nullopt;
  }

  // Try the stated line (moved by the previous hunk's drift), then one line later, one earlier,
  // two later, and so on; only when no place fits is a context line given up at each end.
  std::optional<Placement> find(const Hunk& hunk, size_t floor, int64_t drift) const {
    std::vector<std::string_view> old_keys;
    for (const BodyLine& line : hunk.lines) {
      if (line.kind != '+') old_keys.push_back(drop_cr(line.text));
    }
    const int64_t file_lines = static_cast<int64_t>(lines_.size());
    int64_t stated = static_cast<int64_t>(floor);
    if (hunk.has_range) {
      const auto start = static_cast<int64_t>(hunk.old_start);
      // An empty old side names the line it follows; otherwise the first line it covers.
      stated = old_keys.empty() || start == 0 ? start : start - 1;
    }
    const int64_t expected = hunk.has_range ? stated + drift : stated;
    const size_t lead = hunk.leading_context();
    const size_t trail = hunk.trailing_context();
    const bool all_context = lead == hunk.lines.size();
    for (uint32_t fuzz = 0; fuzz <= fuzz_; fuzz++) {
      Placement at;
      at.fuzz = fuzz;
      at.lead_cut = std::min<size_t>(fuzz, lead);
      at.trail_cut = std::min<size_t>(fuzz, all_context ? trail - at.lead_cut : trail);
      // With no more context to give up, a higher fuzz would only repeat the last search.
      if (fuzz > 0 && at.lead_cut < fuzz && at.trail_cut < fuzz) break;
      const auto want = std::span<const std::string_view>(old_keys).subspan(
          at.lead_cut, old_keys.size() - at.lead_cut - at.trail_cut);
      // An unnumbered hunk cannot choose a location from no context in a nonempty file, and
      // fuzz must not discard every line that would identify its location.
      if (want.empty() && ((!hunk.has_range && !lines_.empty()) || !old_keys.empty())) continue;
      const auto first = static_cast<int64_t>(floor);
      const int64_t last = file_lines - static_cast<int64_t>(want.size());
      if (last < first) continue;
      // A stated line outside the file is as good as the nearest line inside it.
      const int64_t aim = std::clamp(expected + static_cast<int64_t>(at.lead_cut), first, last);
      int64_t pos = want.empty() ? aim : -1;
      // Keep the nearest start, preferring the later position when the distances tie.
      if (!want.empty()) {
        each_match(want, static_cast<size_t>(first), [&](size_t match) {
          const int64_t candidate = static_cast<int64_t>(match);
          if (needs_end(kept(hunk, at)) && candidate + static_cast<int64_t>(want.size()) != file_lines) return true;
          const auto distance = [](int64_t a, int64_t b) { return a > b ? a - b : b - a; };
          if (candidate <= last && (pos < 0 || distance(candidate, aim) < distance(pos, aim) ||
                                    (distance(candidate, aim) == distance(pos, aim) && candidate > pos))) pos = candidate;
          return true;
        });
      }
      if (pos < 0) continue;
      at.pos = static_cast<size_t>(pos);
      at.offset = pos - static_cast<int64_t>(at.lead_cut) - stated;
      return at;
    }
    return std::nullopt;
  }

  std::string_view file_range(size_t first, size_t last) const {
    if (first >= last) return {};
    const auto begin = static_cast<size_t>(lines_[first].data() - orig_.data());
    const auto end = static_cast<size_t>(lines_[last - 1].data() - orig_.data()) + lines_[last - 1].size();
    return orig_.substr(begin, end - begin);
  }

  // Append whole lines. Only the last line of a file may lack a terminator, so if what was
  // written so far ends without one, it gets one before anything follows it.
  void emit(std::string& out, std::string_view text) const {
    if (text.empty()) return;
    if (!out.empty() && out.back() != '\n') out += eol_;
    out += text;
  }

  // Which way the patch's line endings differ from the file's where this hunk landed.
  Eol eol_fix(const Hunk& hunk, const Placement& at) const {
    size_t patch_only = 0;
    size_t file_only = 0;
    size_t old_lines = 0;
    for (const BodyLine& line : kept(hunk, at)) {
      if (line.kind == '+') continue;
      std::string_view in_file = lines_[at.pos + old_lines++];
      if (has_newline(in_file)) in_file.remove_suffix(1);
      const bool file_cr = in_file.ends_with('\r');
      const bool patch_cr = line.text.ends_with('\r');
      patch_only += patch_cr && !file_cr ? 1 : 0;
      file_only += file_cr && !patch_cr ? 1 : 0;
    }
    if (file_only > 0 && patch_only == 0) return Eol::add_cr;
    if (patch_only > 0 && file_only == 0) return Eol::strip_cr;
    if (old_lines == 0 && !lines_.empty()) {
      // Nothing to compare against: follow the line the new text is put next to.
      const std::string_view neighbour = lines_[at.pos > 0 ? at.pos - 1 : 0];
      if (neighbour.ends_with("\r\n")) return Eol::add_cr;
    }
    return Eol::keep;
  }

  // Writes the hunk's new side and returns the file line that follows its old side.
  size_t write_hunk(std::string& out, const Hunk& hunk, const Placement& at) const {
    const Eol fix = eol_fix(hunk, at);
    size_t in_file = at.pos;
    for (const BodyLine& line : kept(hunk, at)) {
      if (line.kind == ' ') {
        emit(out, lines_[in_file++]);
      } else if (line.kind == '-') {
        in_file++;
      } else {
        std::string text(fix == Eol::strip_cr ? drop_cr(line.text) : line.text);
        if (line.newline) {
          if (fix == Eol::add_cr && !text.ends_with('\r')) text.push_back('\r');
          text.push_back('\n');
        }
        emit(out, text);
      }
    }
    return in_file;
  }

  // The last hunk ran to the end of the file. If the patch says the same about the final newline
  // on both sides, it did not mean to change it, and the file keeps what it had even when the
  // patch was wrong about it; otherwise the patch's new side decides.
  void settle_final_newline(std::string& out) const {
    if (out.empty()) return;
    const std::span<const BodyLine> lines = kept(hunks_.back(), placements_.back());
    bool old_newline = true;
    bool new_newline = true;
    for (const BodyLine& line : lines) {
      if (line.kind != '+') old_newline = line.newline;
      if (line.kind != '-') new_newline = line.newline;
    }
    const bool want = old_newline == new_newline ? has_newline(lines_.back()) : new_newline;
    const bool have = out.back() == '\n';
    if (want && !have) out += eol_;
    if (!want && have) {
      out.pop_back();
      if (!out.empty() && out.back() == '\r') out.pop_back();
    }
  }

  // One line of file or patch text made safe to show: valid UTF-8, no control bytes, bounded.
  static void quote(std::string& out, std::string_view line) {
    out += "  | ";
    const auto* p = reinterpret_cast<const uint8_t*>(line.data());
    const auto* end = p + std::min(line.size(), kShownBytes);
    while (p < end) {
      const rce::Decoded d = rce::utf8_decode(p, reinterpret_cast<const uint8_t*>(line.data()) + line.size());
      if (!d.valid || (d.cp < 0x20 && d.cp != '\t') || d.cp == 0x7F) {
        out += "\xEF\xBF\xBD";
      } else {
        out.append(reinterpret_cast<const char*>(p), d.len);
      }
      p += d.len;
    }
    if (line.size() > kShownBytes) out += "...";
    out.push_back('\n');
  }

  std::string conflict(const Hunk& hunk) const {
    std::vector<std::string_view> old_text;
    for (const BodyLine& line : hunk.lines) {
      if (line.kind != '+') old_text.push_back(line.text);
    }
    std::string msg = "hunk " + std::to_string(hunk.number) + " of " + std::to_string(hunks_.size()) + " (patch line " +
                      std::to_string(hunk.patch_line) + ", ";
    quote_inline(msg, hunk.header);
    msg += ") did not apply: the text it expects (" + std::to_string(old_text.size()) + " lines) is not in the file";
    if (old_text.empty() && !hunk.has_range && !lines_.empty()) {
      return msg + "; no line numbers or context identify a position.";
    }
    const Nearest nearest = nearest_window(lines_, old_text);
    if (!nearest.found) return msg + ", which is empty.";
    msg += ". The nearest text is lines " + std::to_string(nearest.first_line + 1) + "-" +
           std::to_string(nearest.first_line + nearest.line_count) + " (" + std::to_string(nearest.similarity) +
           "% similar).\nthe hunk expects:\n";
    for (size_t i = 0; i < old_text.size() && i < kShownLines; i++) quote(msg, drop_cr(old_text[i]));
    if (old_text.size() > kShownLines) msg += "  | ...\n";
    msg += "the file has:\n";
    for (size_t i = 0; i < nearest.line_count && i < kShownLines; i++) quote(msg, keys_[nearest.first_line + i]);
    if (nearest.line_count > kShownLines) msg += "  | ...\n";
    return msg;
  }

  static void quote_inline(std::string& out, std::string_view text) {
    std::string quoted;
    quote(quoted, text);
    out.append(quoted, 4, quoted.size() - 5);  // without the "  | " and the line break
  }

  std::string_view orig_;
  std::span<const Hunk> hunks_;
  uint32_t fuzz_;
  std::vector<std::string_view> lines_;
  std::vector<std::string_view> keys_;
  std::string_view eol_;
  std::vector<Placement> placements_;
};

}  // namespace
}  // namespace rce::diff

extern "C" rce_status rce_patch_apply(const uint8_t* orig, size_t orig_len, const uint8_t* patch, size_t patch_len,
                                      uint32_t fuzz, rce_buf* out, rce_buf* info, rce_buf* err) {
  using namespace rce::diff;
  return rce::guard(err, [&]() -> rce_status {
    if (out == nullptr || (orig == nullptr && orig_len != 0) || (patch == nullptr && patch_len != 0)) {
      rce::set_err(err, "a required argument is NULL");
      return RCE_E_INVAL;
    }
    *out = rce_buf{};
    if (info != nullptr) *info = rce_buf{};

    std::vector<Hunk> hunks;
    std::string error;
    if (!Parser(as_view(patch, patch_len)).parse(hunks, error)) {
      rce::set_err(err, error);
      return RCE_E_INVAL;
    }
    Applier applier(as_view(orig, orig_len), hunks, fuzz);
    if (!applier.place(error)) {
      rce::set_err(err, error);
      return RCE_E_CONFLICT;
    }
    // Everything is built before anything is handed over, so a failure leaves both buffers empty.
    const std::string result = applier.build();
    rce_status status = rce::to_buf(result, out);
    if (status == RCE_OK && info != nullptr) {
      status = rce::to_buf(applier.info(), info);
      if (status != RCE_OK) rce_buf_free(out);
    }
    if (status != RCE_OK) rce::set_err(err, "out of memory");
    return status;
  });
}
