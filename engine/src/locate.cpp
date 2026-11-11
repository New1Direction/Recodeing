// The edit locator (rce_locate) and the nearest-window search it shares with the patch applier.
//
// Rung 0 is a byte search. Rungs 1 to 3 compare whole lines after normalising them a little more
// at each rung, so the lines are interned and the needle is found with KMP over line ids: linear
// time however repetitive the file is.
#include "diff.hpp"

#include <algorithm>
#include <functional>
#include <string>
#include <unordered_map>

namespace rce::diff {
namespace {

// ---- similarity ---------------------------------------------------------------------------------

constexpr size_t kLcsSide = 256;                      // longest differing middle compared exactly
constexpr uint64_t kLcsCells = uint64_t{16} << 20;    // table cells one search may fill
constexpr uint64_t kVoteWork = uint64_t{16} << 20;    // line pairs one search may vote on
constexpr size_t kCandidates = 8;                     // windows kept from each way of proposing them

size_t common_prefix(std::string_view a, std::string_view b) {
  const size_t limit = std::min(a.size(), b.size());
  size_t n = 0;
  while (n < limit && a[n] == b[n]) n++;
  return n;
}

size_t common_suffix(std::string_view a, std::string_view b) {
  const size_t limit = std::min(a.size(), b.size());
  size_t n = 0;
  while (n < limit && a[a.size() - 1 - n] == b[b.size() - 1 - n]) n++;
  return n;
}

// Length of the longest common subsequence, by the two-row table.
size_t lcs(std::string_view a, std::string_view b) {
  std::vector<uint16_t> prev(b.size() + 1, 0);
  std::vector<uint16_t> row(b.size() + 1, 0);
  for (char ca : a) {
    for (size_t j = 0; j < b.size(); j++) {
      row[j + 1] = ca == b[j] ? static_cast<uint16_t>(prev[j] + 1) : std::max(prev[j + 1], row[j]);
    }
    std::swap(prev, row);
  }
  return prev[b.size()];
}

// How alike two lines are, in thousandths: twice the bytes they share over their total length.
// The shared ends are counted directly; only the differing middles need the table, and `cells`
// caps how much table one search may fill. Past the cap the middles count as different, which
// only lowers a score.
uint32_t line_similarity(std::string_view a, std::string_view b, uint64_t* cells) {
  if (a == b) return 1000;
  const size_t total = a.size() + b.size();
  const size_t head = common_prefix(a, b);
  a.remove_prefix(head);
  b.remove_prefix(head);
  const size_t tail = common_suffix(a, b);
  a.remove_suffix(tail);
  b.remove_suffix(tail);
  size_t shared = head + tail;
  if (cells != nullptr && !a.empty() && !b.empty()) {
    a = a.substr(0, kLcsSide);
    b = b.substr(0, kLcsSide);
    const uint64_t cost = uint64_t{a.size()} * b.size();
    if (cost <= *cells) {
      *cells -= cost;
      shared += lcs(a, b);
    }
  }
  return static_cast<uint32_t>(2000 * uint64_t{shared} / total);
}

struct Scored {
  uint64_t score;
  size_t index;
};

// Keep the `kCandidates` best entries: higher score first, then the earlier index.
void keep_best(std::vector<Scored>& best, Scored entry) {
  const auto better = [](const Scored& l, const Scored& r) { return l.score != r.score ? l.score > r.score : l.index < r.index; };
  if (best.size() == kCandidates && !better(entry, best.back())) return;
  best.insert(std::upper_bound(best.begin(), best.end(), entry, better), entry);
  if (best.size() > kCandidates) best.pop_back();
}

class NearestSearch {
 public:
  NearestSearch(std::span<const std::string_view> hay, std::span<const std::string_view> needle) {
    hay_.reserve(hay.size());
    for (std::string_view line : hay) hay_.push_back(strip(line));
    needle_.reserve(needle.size());
    for (std::string_view line : needle) needle_.push_back(strip(line));
    last_start_ = hay_.size() > needle_.size() ? hay_.size() - needle_.size() : 0;
  }

  Nearest run() {
    Nearest nearest;
    if (hay_.empty() || needle_.empty()) return nearest;
    std::vector<size_t> starts = by_shared_lines();
    const std::vector<size_t> more = by_longest_line();
    starts.insert(starts.end(), more.begin(), more.end());
    starts.push_back(0);
    std::sort(starts.begin(), starts.end());
    starts.erase(std::unique(starts.begin(), starts.end()), starts.end());

    uint64_t best = 0;
    size_t best_start = starts.front();
    for (size_t start : starts) {
      const uint64_t score = window_score(start);
      if (score > best) {
        best = score;
        best_start = start;
      }
    }
    nearest.found = true;
    nearest.first_line = best_start;
    nearest.line_count = std::min(needle_.size(), hay_.size());
    nearest.similarity = static_cast<uint32_t>(best / (10 * needle_.size()));
    return nearest;
  }

 private:
  // Windows where many lines agree exactly, found by letting each agreeing pair of lines vote
  // for the window start that would align them. Blank lines agree everywhere and say nothing.
  std::vector<size_t> by_shared_lines() const {
    std::unordered_map<std::string_view, std::vector<size_t>> where;
    for (size_t i = 0; i < needle_.size(); i++) {
      if (!needle_[i].empty()) where[needle_[i]].push_back(i);
    }
    std::vector<uint32_t> votes(last_start_ + 1, 0);
    uint64_t work = kVoteWork;
    for (size_t j = 0; j < hay_.size() && work > 0; j++) {
      const auto found = where.find(hay_[j]);
      if (found == where.end()) continue;
      for (size_t i : found->second) {
        if (i <= j && j - i <= last_start_) votes[j - i]++;
        if (--work == 0) break;
      }
    }
    std::vector<Scored> best;
    for (size_t start = 0; start < votes.size(); start++) {
      if (votes[start] != 0) keep_best(best, {votes[start], start});
    }
    return starts_of(best, 0);
  }

  // Windows that put the needle's longest line next to a line resembling it. This is what finds
  // the place when no line agrees exactly, a one-line needle with a typo above all.
  std::vector<size_t> by_longest_line() const {
    size_t pivot = 0;
    for (size_t i = 1; i < needle_.size(); i++) {
      if (needle_[i].size() > needle_[pivot].size()) pivot = i;
    }
    std::vector<Scored> best;
    for (size_t j = 0; j < hay_.size(); j++) {
      const uint32_t score = line_similarity(needle_[pivot], hay_[j], nullptr);
      if (score != 0) keep_best(best, {score, j});
    }
    return starts_of(best, pivot);
  }

  std::vector<size_t> starts_of(const std::vector<Scored>& best, size_t pivot) const {
    std::vector<size_t> starts;
    for (const Scored& entry : best) {
      starts.push_back(std::min(entry.index >= pivot ? entry.index - pivot : 0, last_start_));
    }
    return starts;
  }

  // Needle lines past the end of a short file have nothing to match and score nothing.
  uint64_t window_score(size_t start) {
    uint64_t score = 0;
    for (size_t i = 0; i < needle_.size() && start + i < hay_.size(); i++) {
      score += line_similarity(needle_[i], hay_[start + i], &cells_);
    }
    return score;
  }

  std::vector<std::string_view> hay_;
  std::vector<std::string_view> needle_;
  size_t last_start_ = 0;
  uint64_t cells_ = kLcsCells;
};

}  // namespace

Nearest nearest_window(std::span<const std::string_view> hay, std::span<const std::string_view> needle) {
  return NearestSearch(hay, needle).run();
}

namespace {

// ---- locating -----------------------------------------------------------------------------------

// Line checks rung 3 may spend confirming candidates. Only a file that repeats the needle's text
// at overlapping positions with inconsistent indentation can get near it.
constexpr uint64_t kIndentWork = uint64_t{1} << 27;

struct Match {
  size_t start;
  size_t end;
  size_t line_start;  // 1-based
  size_t line_end;
};

std::string_view normalise(std::string_view line, int rung) {
  if (rung == RCE_LOCATE_LINE_ENDINGS) return chomp(line);
  if (rung == RCE_LOCATE_TRAILING_WS) return rstrip(line);
  return strip(line);
}

class Locator {
 public:
  Locator(std::string_view hay, std::string_view needle)
      : hay_(hay), needle_(needle), hay_lines_(split_lines(hay)), needle_lines_(split_lines(needle)) {}

  std::vector<Match> exact() const {
    std::vector<Match> matches;
    if (needle_.size() > hay_.size()) return matches;
    const std::boyer_moore_searcher searcher(needle_.begin(), needle_.end());
    size_t line = 0;
    auto from = hay_.begin();
    while (true) {
      const auto hit = std::search(from, hay_.end(), searcher);
      if (hit == hay_.end()) break;
      const auto start = static_cast<size_t>(hit - hay_.begin());
      const size_t end = start + needle_.size();
      // Matches come in order, so the line counter only ever moves forward.
      while (line + 1 < hay_lines_.size() && offset_of(line + 1) <= start) line++;
      size_t last = line;
      while (last + 1 < hay_lines_.size() && offset_of(last + 1) < end) last++;
      matches.push_back({start, end, line + 1, last + 1});
      from = hit + static_cast<std::ptrdiff_t>(needle_.size());
    }
    return matches;
  }

  // Whole-line matches at `rung` (1 to 3). For rung 3, `delta` receives the first match's
  // indentation. Returns false when the work limit was hit.
  bool by_lines(int rung, std::vector<Match>& matches, std::string& delta) const {
    const size_t n = needle_lines_.size();
    if (n > hay_lines_.size()) return true;
    if (rung == RCE_LOCATE_INDENT && first_inked() == n) return true;  // nothing to measure indentation on
    uint64_t work = kIndentWork;
    size_t next_free = 0;
    for (size_t start : occurrences(rung)) {
      if (start < next_free) continue;  // matches do not overlap, as in a replace-all
      if (rung == RCE_LOCATE_INDENT) {
        std::string_view indent;
        if (work < n) return false;
        work -= n;
        if (!shifted_by_one_indent(start, indent)) continue;
        if (matches.empty()) delta.assign(indent);
      }
      matches.push_back(to_match(start));
      next_free = start + n;
    }
    return true;
  }

  Nearest nearest() const { return nearest_window(hay_lines_, needle_lines_); }

 private:
  size_t offset_of(size_t line) const { return static_cast<size_t>(hay_lines_[line].data() - hay_.data()); }

  // Index of the first needle line that is not blank, or the line count.
  size_t first_inked() const {
    size_t i = 0;
    while (i < needle_lines_.size() && strip(needle_lines_[i]).empty()) i++;
    return i;
  }

  // Every window start where the normalised lines agree, by KMP over interned lines.
  std::vector<size_t> occurrences(int rung) const {
    std::unordered_map<std::string_view, uint32_t> ids;
    std::vector<uint32_t> pattern;
    pattern.reserve(needle_lines_.size());
    for (std::string_view line : needle_lines_) {
      pattern.push_back(ids.try_emplace(normalise(line, rung), static_cast<uint32_t>(ids.size())).first->second);
    }
    std::vector<size_t> fail(pattern.size(), 0);
    for (size_t i = 1, k = 0; i < pattern.size(); i++) {
      while (k > 0 && pattern[i] != pattern[k]) k = fail[k - 1];
      if (pattern[i] == pattern[k]) k++;
      fail[i] = k;
    }
    std::vector<size_t> starts;
    size_t k = 0;
    for (size_t j = 0; j < hay_lines_.size(); j++) {
      const auto found = ids.find(normalise(hay_lines_[j], rung));
      if (found == ids.end()) {
        k = 0;  // a line the needle does not contain ends every partial match
        continue;
      }
      while (k > 0 && found->second != pattern[k]) k = fail[k - 1];
      if (found->second == pattern[k]) k++;
      if (k == pattern.size()) {
        starts.push_back(j + 1 - pattern.size());
        k = fail[k - 1];
      }
    }
    return starts;
  }

  // Rung 3: every inked line of the window must be the needle's line with the same whitespace
  // put in front of it. Blank lines carry no indentation worth comparing.
  bool shifted_by_one_indent(size_t start, std::string_view& indent) const {
    bool have = false;
    for (size_t i = 0; i < needle_lines_.size(); i++) {
      const std::string_view want = rstrip(needle_lines_[i]);
      const std::string_view got = rstrip(hay_lines_[start + i]);
      if (strip(want).empty()) continue;
      if (got.size() < want.size() || !got.ends_with(want)) return false;
      const std::string_view extra = got.substr(0, got.size() - want.size());
      if (have && extra != indent) return false;
      indent = extra;
      have = true;
    }
    return have;
  }

  // The match ends after the last line's terminator only when the needle's last line had one, so
  // that swapping in a replacement written the same way cannot join two lines.
  Match to_match(size_t start) const {
    const size_t last = start + needle_lines_.size() - 1;
    const std::string_view tail = hay_lines_[last];
    size_t end = offset_of(last) + tail.size();
    if (!has_newline(needle_lines_.back()) && has_newline(tail)) {
      end -= tail.ends_with("\r\n") ? 2 : 1;
    }
    return {offset_of(start), end, start + 1, last + 1};
  }

  std::string_view hay_;
  std::string_view needle_;
  std::vector<std::string_view> hay_lines_;
  std::vector<std::string_view> needle_lines_;
};

void put_field(std::string& out, std::string_view name, size_t value) {
  out.push_back('"');
  out.append(name);
  out += "\":";
  out += std::to_string(value);
}

std::string to_json(int rung, const std::vector<Match>& matches, const std::string& delta, const Nearest& nearest) {
  std::string out = "{\"rung\":" + std::to_string(rung) + ",\"matches\":[";
  for (size_t i = 0; i < matches.size(); i++) {
    out += i == 0 ? "{" : ",{";
    put_field(out, "start", matches[i].start);
    out.push_back(',');
    put_field(out, "end", matches[i].end);
    out.push_back(',');
    put_field(out, "line_start", matches[i].line_start);
    out.push_back(',');
    put_field(out, "line_end", matches[i].line_end);
    out.push_back('}');
  }
  out.push_back(']');
  if (!matches.empty() && rung == RCE_LOCATE_INDENT) {
    out += ",\"indent_delta\":";
    rce::json_append_string(out, delta);
  }
  if (matches.empty() && nearest.found) {
    out += ",\"nearest\":{";
    put_field(out, "line_start", nearest.first_line + 1);
    out.push_back(',');
    put_field(out, "line_end", nearest.first_line + nearest.line_count);
    out.push_back(',');
    put_field(out, "similarity", nearest.similarity);
    out.push_back('}');
  }
  out.push_back('}');
  return out;
}

}  // namespace
}  // namespace rce::diff

extern "C" rce_status rce_locate(const uint8_t* hay, size_t hay_len, const uint8_t* needle, size_t needle_len,
                                 int32_t max_rung, rce_buf* out) {
  using namespace rce::diff;
  return rce::guard(nullptr, [&]() -> rce_status {
    if (out == nullptr || (hay == nullptr && hay_len != 0) || needle == nullptr || needle_len == 0) return RCE_E_INVAL;
    if (max_rung < RCE_LOCATE_EXACT || max_rung > RCE_LOCATE_INDENT) return RCE_E_INVAL;
    *out = rce_buf{};
    const Locator locator(as_view(hay, hay_len), as_view(needle, needle_len));

    std::string delta;
    std::vector<Match> matches = locator.exact();
    int rung = RCE_LOCATE_EXACT;
    while (matches.empty() && rung < max_rung) {
      rung++;
      if (!locator.by_lines(rung, matches, delta)) return RCE_E_LIMIT;
    }
    // With no match, "rung" is the last rung tried and "nearest" says where to look instead.
    const Nearest nearest = matches.empty() ? locator.nearest() : Nearest{};
    return rce::to_buf(to_json(rung, matches, delta, nearest), out);
  });
}
