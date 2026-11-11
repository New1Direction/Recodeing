// Line diff and unified diff output (rce_diff_unified).
//
// Lines are interned to integers, the common prefix and suffix are set aside, and the middle is
// aligned by patience diff (lines that occur exactly once on both sides anchor the alignment),
// recursing into the gaps and falling back to Myers' O(ND) search where no such line exists.
// All of it draws on one work budget, so two large unrelated files cost a bounded amount and come
// back as a plain replacement instead of hanging the caller.
#include "diff.hpp"

#include <algorithm>
#include <cstring>
#include <stdexcept>
#include <string>
#include <unordered_map>

namespace rce::diff {

std::vector<std::string_view> split_lines(std::string_view text) {
  std::vector<std::string_view> lines;
  size_t pos = 0;
  while (pos < text.size()) {
    const void* hit = std::memchr(text.data() + pos, '\n', text.size() - pos);
    const size_t end = hit == nullptr ? text.size() : static_cast<size_t>(static_cast<const char*>(hit) - text.data()) + 1;
    lines.push_back(text.substr(pos, end - pos));
    pos = end;
  }
  return lines;
}

namespace {

// Work allowed for one diff, counted in line comparisons. The base keeps small inputs exact (a
// region with a few thousand edits and no unique line still gets a minimal diff); the cap bounds
// the worst case to about a second.
constexpr uint64_t kBaseWork = uint64_t{32} << 20;
constexpr uint64_t kWorkPerLine = 32;
constexpr uint64_t kMaxWork = uint64_t{512} << 20;

// Patience recursion only goes deeper when a gap between anchors holds lines that became unique
// inside it. Real text needs a handful of levels; the limit stops crafted input from recursing
// once per line.
constexpr int kMaxPatienceDepth = 48;

struct Anchor {
  uint32_t a;
  uint32_t b;
};

struct Snake {
  uint32_t x0, y0, x1, y1;
};

class Differ {
 public:
  Differ(std::span<const uint32_t> a, std::span<const uint32_t> b, uint32_t id_count)
      : a_(a), b_(b), changed_a_(a.size(), 0), changed_b_(b.size(), 0), count_a_(id_count, 0), count_b_(id_count, 0),
        pos_b_(id_count, 0) {
    const uint64_t lines = a.size() + b.size();
    budget_ = std::min(kMaxWork, kBaseWork + kWorkPerLine * lines);
  }

  std::vector<Change> run() {
    patience(0, static_cast<uint32_t>(a_.size()), 0, static_cast<uint32_t>(b_.size()), 0);
    return collect();
  }

 private:
  bool spend(uint64_t work) {
    if (work > budget_) {
      budget_ = 0;
      return false;
    }
    budget_ -= work;
    return true;
  }

  void mark(uint32_t alo, uint32_t ahi, uint32_t blo, uint32_t bhi) {
    std::fill(changed_a_.begin() + alo, changed_a_.begin() + ahi, uint8_t{1});
    std::fill(changed_b_.begin() + blo, changed_b_.begin() + bhi, uint8_t{1});
  }

  void trim(uint32_t& alo, uint32_t& ahi, uint32_t& blo, uint32_t& bhi) const {
    while (alo < ahi && blo < bhi && a_[alo] == b_[blo]) {
      alo++;
      blo++;
    }
    while (alo < ahi && blo < bhi && a_[ahi - 1] == b_[bhi - 1]) {
      ahi--;
      bhi--;
    }
  }

  // Lines occurring exactly once in each range, as the longest chain that keeps both orders.
  std::vector<Anchor> anchors(uint32_t alo, uint32_t ahi, uint32_t blo, uint32_t bhi) {
    for (uint32_t i = alo; i < ahi; i++) count_a_[a_[i]]++;
    for (uint32_t j = blo; j < bhi; j++) {
      count_b_[b_[j]]++;
      pos_b_[b_[j]] = j;
    }
    std::vector<Anchor> unique;
    for (uint32_t i = alo; i < ahi; i++) {
      const uint32_t id = a_[i];
      if (count_a_[id] == 1 && count_b_[id] == 1) unique.push_back({i, pos_b_[id]});
    }
    // The counters are shared by every level of the recursion, so they go back to zero before
    // anything else runs.
    for (uint32_t i = alo; i < ahi; i++) count_a_[a_[i]] = 0;
    for (uint32_t j = blo; j < bhi; j++) count_b_[b_[j]] = 0;
    return longest_increasing(unique);
  }

  // Patience sorting: `tails[k]` is the entry ending the best chain of length k+1 seen so far.
  static std::vector<Anchor> longest_increasing(const std::vector<Anchor>& unique) {
    std::vector<uint32_t> tails;
    std::vector<uint32_t> prev(unique.size(), UINT32_MAX);
    for (uint32_t k = 0; k < unique.size(); k++) {
      const auto it = std::lower_bound(tails.begin(), tails.end(), unique[k].b,
                                       [&](uint32_t tail, uint32_t b) { return unique[tail].b < b; });
      if (it != tails.begin()) prev[k] = *(it - 1);
      if (it == tails.end()) {
        tails.push_back(k);
      } else {
        *it = k;
      }
    }
    std::vector<Anchor> chain(tails.size());
    uint32_t k = tails.empty() ? UINT32_MAX : tails.back();
    for (size_t n = tails.size(); n > 0; n--) {
      chain[n - 1] = unique[k];
      k = prev[k];
    }
    return chain;
  }

  void patience(uint32_t alo, uint32_t ahi, uint32_t blo, uint32_t bhi, int depth) {
    trim(alo, ahi, blo, bhi);
    if (alo == ahi || blo == bhi) {
      mark(alo, ahi, blo, bhi);
      return;
    }
    const uint64_t size = uint64_t{ahi - alo} + (bhi - blo);
    if (depth >= kMaxPatienceDepth || !spend(size)) {
      myers(alo, ahi, blo, bhi);
      return;
    }
    const std::vector<Anchor> chain = anchors(alo, ahi, blo, bhi);
    if (chain.empty()) {
      myers(alo, ahi, blo, bhi);
      return;
    }
    uint32_t pa = alo;
    uint32_t pb = blo;
    for (const Anchor& anchor : chain) {
      patience(pa, anchor.a, pb, anchor.b, depth + 1);
      pa = anchor.a + 1;
      pb = anchor.b + 1;
    }
    patience(pa, ahi, pb, bhi, depth + 1);
  }

  // Myers' linear-space diff: find the snake in the middle of a shortest edit path, then solve
  // the two halves. The depth is logarithmic because each half holds half of the edits.
  void myers(uint32_t alo, uint32_t ahi, uint32_t blo, uint32_t bhi) {
    trim(alo, ahi, blo, bhi);
    if (alo == ahi || blo == bhi) {
      mark(alo, ahi, blo, bhi);
      return;
    }
    Snake snake{};
    // No snake means the ceiling was hit: the whole stretch becomes one replacement. A split that
    // leaves one half as large as the whole cannot happen (see middle_snake), but recursing on it
    // would never end, so it is refused rather than trusted.
    const bool split = middle_snake(alo, ahi, blo, bhi, snake) && !(snake.x0 == ahi && snake.y0 == bhi) &&
                       !(snake.x1 == alo && snake.y1 == blo);
    if (!split) {
      mark(alo, ahi, blo, bhi);
      return;
    }
    myers(alo, snake.x0, blo, snake.y0);
    myers(snake.x1, ahi, snake.y1, bhi);
  }

  // Forward and reverse searches run in step until their furthest-reaching paths meet. Both
  // sides are non-empty and differ at both ends, so the shortest path has at least two edits and
  // each half is strictly smaller than the whole. Returns false when the budget runs out first.
  bool middle_snake(uint32_t alo, uint32_t ahi, uint32_t blo, uint32_t bhi, Snake& out) {
    const int64_t n = ahi - alo;
    const int64_t m = bhi - blo;
    const int64_t delta = n - m;
    const bool odd = (delta & 1) != 0;
    const int64_t max_d = (n + m + 1) / 2;
    // Reaching round d costs about d*d comparisons, so the budget also bounds the table size.
    int64_t reach = 2;
    while (reach < max_d && static_cast<uint64_t>(reach) * static_cast<uint64_t>(reach) <= budget_) reach *= 2;
    const int64_t limit = std::min(max_d, reach);
    const int64_t off = limit + 1;
    vf_.assign(static_cast<size_t>(2 * limit + 3), kNoPath);
    vb_.assign(static_cast<size_t>(2 * limit + 3), kNoPath);

    for (int64_t d = 0; d <= limit; d++) {
      uint64_t work = static_cast<uint64_t>(2 * d + 2);
      for (int64_t k = -d; k <= d; k += 2) {
        int64_t x = step(vf_, off, k, d, n, m);
        vf_[off + k] = x;
        if (x == kNoPath) continue;
        int64_t y = x - k;
        const int64_t x0 = x;
        while (x < n && y < m && a_[alo + x] == b_[blo + y]) {
          x++;
          y++;
        }
        work += static_cast<uint64_t>(x - x0);
        vf_[off + k] = x;
        const int64_t rk = delta - k;  // the same diagonal as the reverse search numbers it
        if (odd && rk >= -(d - 1) && rk <= d - 1 && vb_[off + rk] != kNoPath && x + vb_[off + rk] >= n) {
          out = {alo + narrow(x0), blo + narrow(x0 - k), alo + narrow(x), blo + narrow(y)};
          return spend(work);
        }
      }
      for (int64_t k = -d; k <= d; k += 2) {
        int64_t x = step(vb_, off, k, d, n, m);
        vb_[off + k] = x;
        if (x == kNoPath) continue;
        int64_t y = x - k;
        const int64_t x0 = x;
        while (x < n && y < m && a_[ahi - 1 - x] == b_[bhi - 1 - y]) {
          x++;
          y++;
        }
        work += static_cast<uint64_t>(x - x0);
        vb_[off + k] = x;
        const int64_t fk = delta - k;
        if (!odd && fk >= -d && fk <= d && vf_[off + fk] != kNoPath && x + vf_[off + fk] >= n) {
          out = {alo + narrow(n - x), blo + narrow(m - y), alo + narrow(n - x0), blo + narrow(m - (x0 - k))};
          return spend(work);
        }
      }
      if (!spend(work)) return false;
    }
    return false;
  }

  static constexpr int64_t kNoPath = -1;

  // Where the furthest path with d edits starts its snake on diagonal k: one step right from
  // diagonal k-1 or one step down from diagonal k+1, whichever is further and stays inside the
  // grid. Stepping outside is never recorded, so every snake reported lies within both ranges.
  static int64_t step(const std::vector<int64_t>& v, int64_t off, int64_t k, int64_t d, int64_t n, int64_t m) {
    if (d == 0) return 0;
    int64_t x = kNoPath;
    if (k > -d) {
      const int64_t left = v[off + k - 1];
      if (left != kNoPath && left < n) x = left + 1;
    }
    if (k < d) {
      const int64_t up = v[off + k + 1];
      if (up != kNoPath && up - k <= m && up > x) x = up;
    }
    return x;
  }

  static uint32_t narrow(int64_t value) { return static_cast<uint32_t>(value); }

  // Unmarked lines pair up in order, so walking both flag arrays yields the changes.
  std::vector<Change> collect() const {
    std::vector<Change> changes;
    const auto n = static_cast<uint32_t>(a_.size());
    const auto m = static_cast<uint32_t>(b_.size());
    uint32_t i = 0;
    uint32_t j = 0;
    while (i < n || j < m) {
      if (i < n && j < m && changed_a_[i] == 0 && changed_b_[j] == 0) {
        i++;
        j++;
        continue;
      }
      Change change{i, i, j, j};
      while (i < n && changed_a_[i] != 0) i++;
      while (j < m && changed_b_[j] != 0) j++;
      change.a_end = i;
      change.b_end = j;
      if (change.a_end == change.a_begin && change.b_end == change.b_begin) {
        throw std::logic_error("diff: the two sides fell out of step");
      }
      changes.push_back(change);
    }
    return changes;
  }

  std::span<const uint32_t> a_;
  std::span<const uint32_t> b_;
  std::vector<uint8_t> changed_a_;
  std::vector<uint8_t> changed_b_;
  std::vector<uint32_t> count_a_;
  std::vector<uint32_t> count_b_;
  std::vector<uint32_t> pos_b_;
  std::vector<int64_t> vf_;
  std::vector<int64_t> vb_;
  uint64_t budget_ = 0;
};

}  // namespace

std::vector<Change> diff_ids(std::span<const uint32_t> a, std::span<const uint32_t> b, uint32_t id_count) {
  return Differ(a, b, id_count).run();
}

namespace {

constexpr std::string_view kNoNewline = "\\ No newline at end of file\n";

struct Sides {
  std::vector<std::string_view> a;
  std::vector<std::string_view> b;
  std::vector<uint32_t> a_ids;
  std::vector<uint32_t> b_ids;
  uint32_t id_count = 0;
};

// Two lines get the same id exactly when their bytes, terminator included, are the same.
Sides intern(std::string_view a, std::string_view b) {
  Sides sides;
  sides.a = split_lines(a);
  sides.b = split_lines(b);
  std::unordered_map<std::string_view, uint32_t> ids;
  ids.reserve(sides.a.size() + sides.b.size());
  const auto id_of = [&](std::string_view line) {
    return ids.try_emplace(line, static_cast<uint32_t>(ids.size())).first->second;
  };
  sides.a_ids.reserve(sides.a.size());
  for (std::string_view line : sides.a) sides.a_ids.push_back(id_of(line));
  sides.b_ids.reserve(sides.b.size());
  for (std::string_view line : sides.b) sides.b_ids.push_back(id_of(line));
  sides.id_count = static_cast<uint32_t>(ids.size());
  return sides;
}

void put_line(std::string& out, char mark, std::string_view line) {
  out.push_back(mark);
  out.append(line);
  if (!has_newline(line)) {
    out.push_back('\n');
    out.append(kNoNewline);
  }
}

// "l,s", with ",s" left out when s is 1. An empty range names the line before it.
void put_range(std::string& out, uint64_t begin, uint64_t count) {
  out += std::to_string(count == 0 ? begin : begin + 1);
  if (count != 1) {
    out.push_back(',');
    out += std::to_string(count);
  }
}

// One hunk covering all of `changes`, with up to `context` equal lines before and after.
void put_hunk(std::string& out, const Sides& sides, std::span<const Change> changes, uint64_t context) {
  const Change& head = changes.front();
  const Change& tail = changes.back();
  const uint64_t lead = std::min<uint64_t>(context, head.a_begin);
  const uint64_t trail = std::min<uint64_t>(context, sides.a.size() - tail.a_end);
  const uint64_t a_begin = head.a_begin - lead;
  const uint64_t b_begin = head.b_begin - lead;
  const uint64_t a_end = tail.a_end + trail;
  const uint64_t b_end = tail.b_end + trail;

  out += "@@ -";
  put_range(out, a_begin, a_end - a_begin);
  out += " +";
  put_range(out, b_begin, b_end - b_begin);
  out += " @@\n";

  uint64_t i = a_begin;
  for (const Change& change : changes) {
    for (; i < change.a_begin; i++) put_line(out, ' ', sides.a[i]);
    for (; i < change.a_end; i++) put_line(out, '-', sides.a[i]);
    for (uint64_t j = change.b_begin; j < change.b_end; j++) put_line(out, '+', sides.b[j]);
  }
  for (; i < a_end; i++) put_line(out, ' ', sides.a[i]);
}

std::string render(const Sides& sides, std::span<const Change> changes, std::string_view label_a,
                   std::string_view label_b, uint64_t context) {
  std::string out;
  out.append("--- ").append(label_a).append("\n+++ ").append(label_b).append("\n");
  size_t first = 0;
  while (first < changes.size()) {
    // Two changes share a hunk when their context would touch or overlap.
    size_t last = first;
    while (last + 1 < changes.size() && uint64_t{changes[last + 1].a_begin} - changes[last].a_end <= 2 * context) last++;
    put_hunk(out, sides, changes.subspan(first, last - first + 1), context);
    first = last + 1;
  }
  return out;
}

bool has_line_break(std::string_view label) { return label.find_first_of("\r\n") != std::string_view::npos; }

}  // namespace

}  // namespace rce::diff

extern "C" rce_status rce_diff_unified(const uint8_t* a, size_t a_len, const uint8_t* b, size_t b_len,
                                       const char* label_a, const char* label_b, uint32_t context, rce_buf* out,
                                       uint32_t* added, uint32_t* removed) {
  using namespace rce::diff;
  return rce::guard(nullptr, [&]() -> rce_status {
    if (out == nullptr || (a == nullptr && a_len != 0) || (b == nullptr && b_len != 0)) return RCE_E_INVAL;
    *out = rce_buf{};
    if (added != nullptr) *added = 0;
    if (removed != nullptr) *removed = 0;
    const std::string_view name_a = label_a == nullptr ? "a" : label_a;
    const std::string_view name_b = label_b == nullptr ? "b" : label_b;
    // A label with a line break would split the header and make the diff unreadable to patch.
    if (has_line_break(name_a) || has_line_break(name_b)) return RCE_E_INVAL;
    if (a_len > kMaxDiffBytes || b_len > kMaxDiffBytes - a_len) return RCE_E_LIMIT;

    const std::string_view text_a = as_view(a, a_len);
    const std::string_view text_b = as_view(b, b_len);
    if (text_a == text_b) return rce::to_buf({}, out);

    const Sides sides = intern(text_a, text_b);
    const std::vector<Change> changes = diff_ids(sides.a_ids, sides.b_ids, sides.id_count);
    uint64_t plus = 0;
    uint64_t minus = 0;
    for (const Change& change : changes) {
      minus += change.a_end - change.a_begin;
      plus += change.b_end - change.b_begin;
    }
    const std::string text = render(sides, changes, name_a, name_b, context == 0 ? 3 : context);
    if (added != nullptr) *added = static_cast<uint32_t>(plus);
    if (removed != nullptr) *removed = static_cast<uint32_t>(minus);
    return rce::to_buf(text, out);
  });
}
