// Fuzzy ranking: fzf's v2 algorithm (Smith-Waterman with affine gaps and position bonuses) in its
// path scheme, plus a bonus for matches inside the file name. All state lives in a Scratch owned
// by the call, so the functions here are thread-safe and their output depends on nothing else.
#include "fuzzy.hpp"

#include "rce_internal.hpp"

#include <algorithm>
#include <array>
#include <stdexcept>

#if defined(__AARCH64EL__) && defined(__ARM_NEON) && defined(__GNUC__) && !defined(RCE_FUZZY_PORTABLE)
#include <arm_neon.h>
#include <bit>
#define RCE_FUZZY_NEON 1
#endif

namespace rce {
namespace {

// ---- fzf's constants, path scheme -----------------------------------------------------------

constexpr int kScoreMatch = 16;
constexpr int kScoreGapStart = -3;
constexpr int kScoreGapExtension = -1;
constexpr int kBonusBoundary = kScoreMatch / 2;
constexpr int kBonusNonWord = kScoreMatch / 2;
constexpr int kBonusCamel123 = kBonusBoundary + kScoreGapExtension;
constexpr int kBonusConsecutive = -(kScoreGapStart + kScoreGapExtension);
constexpr int kBonusFirstCharMultiplier = 2;
constexpr int kBonusBoundaryWhite = kBonusBoundary;  // the path scheme gives a space no extra weight
constexpr int kBonusBoundaryDelimiter = kBonusBoundary + 1;

// Ours, not fzf's: added when every matched character is in the last path component.
constexpr int kBonusBasename = kScoreMatch;

// Above this many matrix cells the greedy scorer runs instead (fzf's slab size). The cap also
// keeps every score inside int16: the query is then at most 320 characters at 34 points or less.
constexpr size_t kMaxCells = 100 * 1024;

// The order matters: bonus_for compares classes, as fzf does.
enum CharClass : uint8_t { kWhite, kNonWord, kDelimiter, kLower, kUpper, kLetter, kNumber };
constexpr size_t kClassCount = 7;

// The start of a path counts as following a "/". It also means a file name scores the same alone
// as it does after its directories.
constexpr CharClass kInitialClass = kDelimiter;

constexpr int bonus_for(CharClass prev, CharClass cur) {
  if (cur > kNonWord) {
    if (prev == kWhite) return kBonusBoundaryWhite;
    if (prev == kDelimiter) return kBonusBoundaryDelimiter;
    if (prev == kNonWord) return kBonusBoundary;
  }
  if ((prev == kLower && cur == kUpper) || (prev != kNumber && cur == kNumber)) return kBonusCamel123;
  if (cur == kNonWord || cur == kDelimiter) return kBonusNonWord;
  if (cur == kWhite) return kBonusBoundaryWhite;
  return 0;
}

using BonusTable = std::array<std::array<int16_t, kClassCount>, kClassCount>;

constexpr BonusTable make_bonus_table() {
  BonusTable table{};
  for (size_t prev = 0; prev < kClassCount; prev++) {
    for (size_t cur = 0; cur < kClassCount; cur++) {
      table[prev][cur] = static_cast<int16_t>(bonus_for(static_cast<CharClass>(prev), static_cast<CharClass>(cur)));
    }
  }
  return table;
}

constexpr BonusTable kBonus = make_bonus_table();

constexpr CharClass ascii_class(uint8_t c) {
  if (c >= 'a' && c <= 'z') return kLower;
  if (c >= 'A' && c <= 'Z') return kUpper;
  if (c >= '0' && c <= '9') return kNumber;
  if (c == ' ' || (c >= '\t' && c <= '\r')) return kWhite;
  if (c == '/') return kDelimiter;
  return kNonWord;
}

constexpr std::array<CharClass, 128> make_ascii_classes() {
  std::array<CharClass, 128> table{};
  for (size_t c = 0; c < table.size(); c++) table[c] = ascii_class(static_cast<uint8_t>(c));
  return table;
}

constexpr std::array<CharClass, 128> kAsciiClass = make_ascii_classes();

// ---- characters beyond ASCII ----------------------------------------------------------------
// There are no Unicode tables here. The alphabets with a regular case mapping are handled; the
// rest of Unicode counts as letters without case, which is right for most file names.

char32_t lower_latin_extended_a(char32_t c) noexcept {
  // Unicode folds U+0130 (dotted capital I) to an ASCII "i". Nothing here may fold into ASCII:
  // the first check a candidate has to pass (ascii_window) looks at bytes, so it would turn the
  // candidate away unless it happened to hold a real "i" as well. The letter keeps its case.
  if (c == 0x130) return c;
  if (c == 0x178) return 0xFF;
  if (c == 0x138) return c;  // a small letter sitting where the pattern expects a capital
  const bool capitals_are_odd = (c >= 0x139 && c <= 0x148) || (c >= 0x179 && c <= 0x17E);
  const bool capital = ((c & 1) == 1) == capitals_are_odd;
  return capital ? c + 1 : c;
}

char32_t lower_wide(char32_t c) noexcept {
  if (c < 0x100) return c >= 0xC0 && c <= 0xDE && c != 0xD7 ? c + 32 : c;
  if (c < 0x180) return lower_latin_extended_a(c);
  if (c >= 0x391 && c <= 0x3A9 && c != 0x3A2) return c + 32;  // Greek
  if (c >= 0x400 && c <= 0x40F) return c + 80;                // Cyrillic
  if (c >= 0x410 && c <= 0x42F) return c + 32;
  return c;
}

bool is_small_wide(char32_t c) noexcept {
  if (c < 0x100) return c >= 0xDF && c != 0xF7;
  if (c < 0x180) return true;  // the capitals of this block were ruled out by the caller
  return (c >= 0x3AC && c <= 0x3CE) || (c >= 0x430 && c <= 0x45F);
}

bool is_space_wide(char32_t c) noexcept {
  if (c == 0x85 || c == 0xA0 || c == 0x1680 || c == 0x3000) return true;
  return (c >= 0x2000 && c <= 0x200A) || c == 0x2028 || c == 0x2029 || c == 0x202F || c == 0x205F;
}

bool is_number_wide(char32_t c) noexcept {
  return c == 0xB2 || c == 0xB3 || c == 0xB9 || (c >= 0xBC && c <= 0xBE) || (c >= 0xFF10 && c <= 0xFF19);
}

bool is_punctuation_wide(char32_t c) noexcept {
  if (c < 0xC0) return c != 0xAA && c != 0xB5 && c != 0xBA;
  if (c == 0xD7 || c == 0xF7 || c == 0xFFFD) return true;
  return (c >= 0x2010 && c <= 0x206F) || (c >= 0x3001 && c <= 0x303F);
}

bool is_upper(char32_t c) noexcept {
  if (c < 0x80) return c >= 'A' && c <= 'Z';
  // U+0130 is uppercase even though this engine deliberately does not fold it to ASCII.
  return c == 0x130 || lower_wide(c) != c;
}

CharClass wide_class(char32_t c) noexcept {
  if (is_upper(c)) return kUpper;
  if (is_space_wide(c)) return kWhite;
  if (is_number_wide(c)) return kNumber;
  if (is_punctuation_wide(c)) return kNonWord;
  return is_small_wide(c) ? kLower : kLetter;
}

// ---- query and scratch space ----------------------------------------------------------------

struct Query {
  std::vector<char32_t> chars;  // all lower-case unless case_sensitive
  bool case_sensitive = false;  // smart case: only when the query has a capital
  bool ascii = true;
};

Query read_query(std::string_view text) {
  Query q;
  const auto* p = reinterpret_cast<const uint8_t*>(text.data());
  const auto* end = p + text.size();
  while (p < end) {
    const Decoded d = utf8_decode(p, end);
    q.chars.push_back(d.cp);
    q.ascii = q.ascii && d.cp < 0x80;
    q.case_sensitive = q.case_sensitive || is_upper(d.cp);
    p += d.len;
  }
  return q;
}

// Buffers reused from one candidate to the next.
struct Scratch {
  // The part of the candidate that can hold the match, one entry per character:
  std::vector<char32_t> text;     // the character, lower-cased unless the query is case-sensitive
  std::vector<int16_t> bonus;     // what matching it is worth, from its class and its neighbour's
  std::vector<uint32_t> offsets;  // where it starts in the candidate, in bytes
  // The matrices of the optimal scorer:
  std::vector<int16_t> h0, c0;  // row 0, over the whole of `text`
  std::vector<int16_t> h, c;    // all rows, over the columns that matter
  std::vector<size_t> first;    // the first column each query character can use
  std::vector<size_t> found;    // result: indices into `text` of the matched characters
  std::vector<uint32_t> whole_positions;
};

// ---- loading a candidate --------------------------------------------------------------------

bool all_ascii(std::string_view s) noexcept {
  uint8_t seen = 0;
  for (const char c : s) seen |= static_cast<uint8_t>(c);
  return seen < 0x80;
}

bool same_ascii(char have, char want, bool fold) noexcept {
  return have == want || (fold && want >= 'a' && want <= 'z' && have == want - 32);
}

// First occurrence of a query byte in one candidate. Calls advance `from` monotonically.
class AsciiSearch {
 public:
  size_t find(std::string_view s, size_t from, char want, bool fold) noexcept {
    // Setting bit 5 is safe only when looking for a letter: '@' and '`' must stay distinct.
    if (!fold || want < 'a' || want > 'z') return s.find(want, from);
#ifdef RCE_FUZZY_NEON
    if (from >= s.size()) return std::string_view::npos;
    const auto target = vdupq_n_u8(static_cast<uint8_t>(want));
    const auto bit = vdupq_n_u8(0x20);
    while (s.size() - from >= 16) {
      // Keep the bounded, possibly unaligned load visible to the compiler and sanitizers.
      auto block = vld1q_u8(reinterpret_cast<const uint8_t*>(s.data() + from));
      // Compare both cases at once. Narrow pairs of 00/ff bytes to two nibbles.
      // On little-endian ARM64 the lowest set nibble names the first matching byte.
      __asm__("orr %0.16b, %0.16b, %1.16b\n\t"
              "cmeq %0.16b, %0.16b, %2.16b\n\t"
              "shrn %0.8b, %0.8h, #4"
              : "+&w"(block)
              : "w"(bit), "w"(target));
      const uint64_t hits = vgetq_lane_u64(vreinterpretq_u64_u8(block), 0);
      if (hits != 0) return from + std::countr_zero(hits) / 4;
      from += 16;
    }
    for (; from < s.size(); from++) {
      if ((static_cast<uint8_t>(s[from]) | 0x20) == want) return from;
    }
    return std::string_view::npos;
#else
    // Remember the next lowercase hit so repeated letters in a long all-capitals
    // candidate don't cause a scan of the entire remaining path on every call.
    size_t& lower_at = seen_[static_cast<size_t>(want - 'a')];
    if (lower_at <= from) lower_at = s.find(want, from);
    const size_t capital = s.substr(0, std::min(lower_at, s.size())).find(static_cast<char>(want - 32), from);
    return capital != std::string_view::npos ? capital : lower_at;
#endif
  }

 private:
#ifndef RCE_FUZZY_NEON
  std::array<size_t, 26> seen_{};
#endif
};

// The byte range of `s` that an all-ASCII query can match in: from the first place its first
// character occurs to the last place its last character occurs. False when the query's
// characters do not occur in order at all, which settles most candidates without any scoring.
// Works on UTF-8 as it is, because an ASCII byte is never part of a longer character.
bool ascii_window(std::string_view s, const Query& q, size_t* begin, size_t* end) noexcept {
  const bool fold = !q.case_sensitive;
  AsciiSearch search;
  size_t from = 0, last = 0;
  for (size_t k = 0; k < q.chars.size(); k++) {
    const size_t hit = search.find(s, from, static_cast<char>(q.chars[k]), fold);
    if (hit == std::string_view::npos) return false;
    if (k == 0) *begin = hit;
    last = hit;
    from = hit + 1;
  }
  size_t stop = s.size();
  while (stop > last + 1 && !same_ascii(s[stop - 1], static_cast<char>(q.chars.back()), fold)) stop--;
  *end = stop;
  return true;
}

void push_char(Scratch& s, char32_t c, CharClass prev, CharClass cls, size_t offset) {
  s.text.push_back(c);
  s.bonus.push_back(kBonus[prev][cls]);
  s.offsets.push_back(static_cast<uint32_t>(offset));
}

// The fast path: bytes are characters.
void load_ascii(std::string_view text, size_t begin, size_t end, bool fold, Scratch& s) {
  CharClass prev = begin == 0 ? kInitialClass : kAsciiClass[static_cast<uint8_t>(text[begin - 1])];
  for (size_t i = begin; i < end; i++) {
    const auto c = static_cast<uint8_t>(text[i]);
    const CharClass cls = kAsciiClass[c];
    push_char(s, fold && cls == kUpper ? c + 32u : c, prev, cls, i);
    prev = cls;
  }
}

void load_decoded(std::string_view text, bool fold, Scratch& s) {
  const auto* base = reinterpret_cast<const uint8_t*>(text.data());
  const auto* end = base + text.size();
  CharClass prev = kInitialClass;
  for (const uint8_t* p = base; p < end;) {
    const Decoded d = utf8_decode(p, end);
    const CharClass cls = d.cp < 0x80 ? kAsciiClass[d.cp] : wide_class(d.cp);
    char32_t c = d.cp;
    if (fold && cls == kUpper) c = c < 0x80 ? c + 32 : lower_wide(c);
    push_char(s, c, prev, cls, static_cast<size_t>(p - base));
    prev = cls;
    p += d.len;
  }
}

// Fill the scratch text for `text`. False when the query plainly cannot match.
bool load(std::string_view text, const Query& q, Scratch& s) {
  s.text.clear();
  s.bonus.clear();
  s.offsets.clear();
  if (text.size() < q.chars.size()) return false;
  const bool ascii = all_ascii(text);
  if (ascii && !q.ascii) return false;
  size_t begin = 0, end = text.size();
  if (q.ascii && !ascii_window(text, q, &begin, &end)) return false;
  if (ascii) {
    load_ascii(text, begin, end, !q.case_sensitive, s);
  } else {
    load_decoded(text, !q.case_sensitive, s);
  }
  return s.text.size() >= q.chars.size();
}

// ---- the optimal scorer (fzf FuzzyMatchV2) --------------------------------------------------

struct Best {
  int score = 0;
  size_t col = 0;
};

int16_t after_gap(int left, bool in_gap) noexcept {
  return static_cast<int16_t>(std::max(left + (in_gap ? kScoreGapExtension : kScoreGapStart), 0));
}

// Row 0 of the matrix, and for each query character the first column it can use. *last becomes
// the last column the final query character can use. False when the query does not fit.
bool first_row(const Query& q, Scratch& s, size_t* last, Best* best) {
  const size_t n = s.text.size(), m = q.chars.size();
  s.h0.resize(n);
  s.c0.resize(n);
  s.first.resize(m);
  size_t placed = 0;
  int16_t left = 0;
  bool in_gap = false;
  for (size_t col = 0; col < n; col++) {
    const char32_t ch = s.text[col];
    if (ch == q.chars[std::min(placed, m - 1)]) {
      if (placed < m) s.first[placed++] = col;
      *last = col;
    }
    if (ch == q.chars[0]) {
      const int score = kScoreMatch + s.bonus[col] * kBonusFirstCharMultiplier;
      s.h0[col] = static_cast<int16_t>(score);
      s.c0[col] = 1;
      in_gap = false;
      if (m == 1 && score > best->score) *best = Best{score, col};
    } else {
      s.h0[col] = after_gap(left, in_gap);
      s.c0[col] = 0;
      in_gap = true;
    }
    left = s.h0[col];
  }
  return placed == m;
}

// One more row: the best score with query character `row` matched at or before each column.
// `c` holds the length of the run of consecutive matches ending in each cell.
void fill_row(const Query& q, Scratch& s, size_t row, size_t f0, size_t width, size_t last, Best* best) {
  int16_t* h = s.h.data() + row * width;
  int16_t* c = s.c.data() + row * width;
  const int16_t* h_above = h - width;
  const int16_t* c_above = c - width;
  bool in_gap = false;
  int left = 0;  // nothing lies to the left of the first column this character can use
  for (size_t col = s.first[row]; col <= last; col++) {
    const size_t j = col - f0;  // at least 1: this character's first column is past the first row's
    const int skip = left + (in_gap ? kScoreGapExtension : kScoreGapStart);
    int take = 0, run = 0;
    if (s.text[col] == q.chars[row]) {
      take = h_above[j - 1] + kScoreMatch;
      int bonus = s.bonus[col];
      run = c_above[j - 1] + 1;
      if (run > 1) {
        // A run keeps the bonus of the character it started on, unless this character starts
        // something better, in which case the run begins again here.
        const int run_bonus = s.bonus[col - static_cast<size_t>(run) + 1];
        if (bonus >= kBonusBoundary && bonus > run_bonus) {
          run = 1;
        } else {
          bonus = std::max(bonus, std::max(kBonusConsecutive, run_bonus));
        }
      }
      if (take + bonus < skip) {
        take += s.bonus[col];
        run = 0;
      } else {
        take += bonus;
      }
    }
    c[j] = static_cast<int16_t>(run);
    in_gap = take < skip;
    const int score = std::max(std::max(take, skip), 0);
    if (best != nullptr && score > best->score) *best = Best{score, col};
    h[j] = static_cast<int16_t>(score);
    left = score;
  }
}

// Walk back from the best final cell to learn which characters were matched. Inside a run of
// consecutive matches the diagonal is preferred, so the run comes out whole.
void backtrace(const Query& q, Scratch& s, size_t f0, size_t width, size_t end_col) {
  s.found.clear();
  size_t row = q.chars.size() - 1, col = end_col;
  bool prefer_match = true;
  for (;;) {
    const size_t at = row * width + (col - f0);
    const int here = s.h[at];
    const int diagonal = row > 0 && col >= s.first[row] ? s.h[at - width - 1] : 0;
    const int left = col > s.first[row] ? s.h[at - 1] : 0;
    const bool matched = here > diagonal && (here > left || (here == left && prefer_match));
    if (matched) s.found.push_back(col);
    if (matched && row == 0) break;
    const size_t below = at + width + 1;
    prefer_match = s.c[at] > 1 || (below < s.c.size() && s.c[below] > 0);
    if (matched) row--;
    if (col == f0) break;  // never taken with a sound matrix; it keeps the walk inside regardless
    col--;
  }
  if (s.found.size() != q.chars.size()) throw std::logic_error("fuzzy: backtrace lost a character");
  std::reverse(s.found.begin(), s.found.end());
}

bool align_optimal(const Query& q, Scratch& s, bool want_positions, int32_t* score) {
  const size_t m = q.chars.size();
  size_t last = 0;
  Best best;
  if (!first_row(q, s, &last, &best)) return false;
  if (m == 1) {
    *score = best.score;
    if (want_positions) s.found.assign(1, best.col);
    return true;
  }
  const size_t f0 = s.first[0];
  const size_t width = last - f0 + 1;
  s.h.assign(width * m, 0);
  s.c.assign(width * m, 0);
  std::copy_n(s.h0.begin() + static_cast<std::ptrdiff_t>(f0), width, s.h.begin());
  std::copy_n(s.c0.begin() + static_cast<std::ptrdiff_t>(f0), width, s.c.begin());
  for (size_t row = 1; row < m; row++) fill_row(q, s, row, f0, width, last, row + 1 == m ? &best : nullptr);
  *score = best.score;
  if (want_positions) backtrace(q, s, f0, width, best.col);
  return true;
}

// ---- the greedy scorer (fzf FuzzyMatchV1), for inputs too large for the matrix -----------------

// Score the match that takes each query character at its first chance within [begin, end).
int32_t score_span(const Query& q, Scratch& s, size_t begin, size_t end, bool want_positions) {
  int32_t score = 0;
  size_t placed = 0;
  int run = 0, run_bonus = 0;
  bool in_gap = false;
  s.found.clear();
  for (size_t i = begin; i < end; i++) {
    if (placed == q.chars.size() || s.text[i] != q.chars[placed]) {
      score += in_gap ? kScoreGapExtension : kScoreGapStart;
      in_gap = true;
      run = 0;
      run_bonus = 0;
      continue;
    }
    if (want_positions) s.found.push_back(i);
    int bonus = s.bonus[i];
    if (run == 0) {
      run_bonus = bonus;
    } else {
      if (bonus >= kBonusBoundary && bonus > run_bonus) run_bonus = bonus;
      bonus = std::max(std::max(bonus, run_bonus), kBonusConsecutive);
    }
    score += kScoreMatch + (placed == 0 ? bonus * kBonusFirstCharMultiplier : bonus);
    in_gap = false;
    run++;
    placed++;
  }
  return score;
}

bool align_greedy(const Query& q, Scratch& s, bool want_positions, int32_t* score) {
  const size_t n = s.text.size(), m = q.chars.size();
  size_t begin = 0, end = 0, placed = 0;
  for (size_t i = 0; i < n && placed < m; i++) {
    if (s.text[i] != q.chars[placed]) continue;
    if (placed == 0) begin = i;
    if (++placed == m) end = i + 1;
  }
  if (placed != m) return false;
  // Walk back from the end: the latest start that still fits gives a tighter match.
  for (size_t i = end; i-- > begin;) {
    if (s.text[i] == q.chars[placed - 1] && --placed == 0) {
      begin = i;
      break;
    }
  }
  *score = score_span(q, s, begin, end, want_positions);
  return true;
}

// ---- one candidate --------------------------------------------------------------------------

// Score `text` on its own. `positions` (may be null) receives byte offsets into `text`.
bool score_text(std::string_view text, const Query& q, Scratch& s, int32_t* score,
                std::vector<uint32_t>* positions) {
  if (!load(text, q, s)) return false;
  const bool want_positions = positions != nullptr;
  const bool too_large = q.chars.size() > kMaxCells / s.text.size();
  const bool hit =
      too_large ? align_greedy(q, s, want_positions, score) : align_optimal(q, s, want_positions, score);
  if (!hit || !want_positions) return hit;
  positions->clear();
  for (const size_t at : s.found) positions->push_back(s.offsets[at]);
  return true;
}

// Score a path: the better of the match anywhere in it and the match inside its last component
// with the basename bonus. The second is tried on its own because the best match overall may
// wander into a directory when a slightly weaker one fits in the file name.
bool score_path(std::string_view path, const Query& q, Scratch& s, int32_t* score,
                std::vector<uint32_t>* positions) {
  const size_t slash = path.rfind('/');
  const size_t base = slash == std::string_view::npos ? 0 : slash + 1;
  int32_t in_name = 0;
  const bool name_hit = score_text(path.substr(base), q, s, &in_name, positions);
  if (name_hit) {
    in_name += kBonusBasename;
    if (positions != nullptr) {
      for (uint32_t& at : *positions) at += static_cast<uint32_t>(base);
    }
  }
  int32_t whole = 0;
  const bool want_positions = positions != nullptr;
  if (base != 0 && score_text(path, q, s, &whole, want_positions ? &s.whole_positions : nullptr) &&
      (!name_hit || whole > in_name)) {
    *score = whole;
    if (want_positions) positions->swap(s.whole_positions);
    return true;
  }
  *score = in_name;
  return name_hit;
}

struct Scored {
  int32_t score;
  uint32_t index;
};

constexpr size_t kMaxIndex = UINT32_MAX;

std::vector<FuzzyHit> first_candidates(size_t count, uint32_t limit) {
  std::vector<FuzzyHit> hits;
  for (uint32_t i = 0; i < limit && i < count; i++) hits.push_back(FuzzyHit{i, 0, {}});
  return hits;
}

void append_hit(std::string& out, std::string_view path, const FuzzyHit& hit, bool with_index) {
  out += '{';
  if (with_index) out += "\"index\":" + std::to_string(hit.index) + ',';
  out += "\"path\":";
  bool lossy = false;
  json_append_string(out, path, &lossy);
  out += ",\"score\":" + std::to_string(hit.score) + ",\"positions\":[";
  for (size_t i = 0; i < hit.positions.size(); i++) {
    if (i != 0) out += ',';
    out += std::to_string(hit.positions[i]);
  }
  out += ']';
  if (lossy) out += ",\"lossy\":true";
  out += '}';
}

// Split on "\n". A final newline ends the last candidate; it does not add an empty one.
std::vector<std::string_view> split_lines(std::string_view text) {
  std::vector<std::string_view> lines;
  while (!text.empty()) {
    const size_t newline = text.find('\n');
    lines.push_back(text.substr(0, newline));
    if (newline == std::string_view::npos) break;
    text.remove_prefix(newline + 1);
  }
  return lines;
}

}  // namespace

std::vector<FuzzyHit> fuzzy_rank(const std::vector<std::string_view>& candidates, std::string_view query,
                                 uint32_t limit) {
  if (candidates.size() > kMaxIndex) throw std::length_error("fuzzy: too many candidates");
  if (limit == 0) limit = kFuzzyDefaultLimit;
  const Query q = read_query(query);
  if (q.chars.empty()) return first_candidates(candidates.size(), limit);

  // Scores first, for everything; positions afterwards, only for what is returned.
  Scratch scratch;
  std::vector<Scored> scored;
  for (size_t i = 0; i < candidates.size(); i++) {
    int32_t score = 0;
    if (candidates[i].size() > kMaxIndex || !score_path(candidates[i], q, scratch, &score, nullptr)) continue;
    scored.push_back(Scored{score, static_cast<uint32_t>(i)});
  }
  const auto better = [&candidates](const Scored& a, const Scored& b) {
    if (a.score != b.score) return a.score > b.score;
    const std::string_view x = candidates[a.index], y = candidates[b.index];
    if (x.size() != y.size()) return x.size() < y.size();
    if (const int order = x.compare(y); order != 0) return order < 0;
    return a.index < b.index;
  };
  const size_t keep = std::min<size_t>(limit, scored.size());
  std::partial_sort(scored.begin(), scored.begin() + static_cast<std::ptrdiff_t>(keep), scored.end(), better);

  std::vector<FuzzyHit> hits(keep);
  for (size_t i = 0; i < keep; i++) {
    hits[i].index = scored[i].index;
    (void)score_path(candidates[scored[i].index], q, scratch, &hits[i].score, &hits[i].positions);
  }
  return hits;
}

bool fuzzy_score(std::string_view text, std::string_view query, int32_t* score, std::vector<uint32_t>* positions) {
  const Query q = read_query(query);
  if (q.chars.empty() || text.size() > kMaxIndex) return false;
  Scratch scratch;
  int32_t value = 0;
  if (!score_text(text, q, scratch, &value, positions)) return false;
  if (score != nullptr) *score = value;
  return true;
}

void fuzzy_json(std::string& out, const std::vector<std::string_view>& candidates, const std::vector<FuzzyHit>& hits,
                bool with_index) {
  out += "{\"results\":[";
  for (size_t i = 0; i < hits.size(); i++) {
    if (i != 0) out += ',';
    append_hit(out, candidates.at(hits[i].index), hits[i], with_index);
  }
  out += "]}";
}

}  // namespace rce

extern "C" rce_status rce_fuzzy_rank(const char* candidates, size_t candidates_len, const char* query,
                                     size_t query_len, uint32_t limit, rce_buf* out) {
  return rce::guard(nullptr, [&]() -> rce_status {
    if (out == nullptr) return RCE_E_INVAL;
    *out = rce_buf{nullptr, 0, 0};
    if ((candidates == nullptr && candidates_len != 0) || (query == nullptr && query_len != 0)) return RCE_E_INVAL;
    if (candidates_len > rce::kMaxIndex) return RCE_E_LIMIT;  // positions are 32-bit byte offsets
    // A null pointer with length 0 is a valid empty input, but not a valid string_view source.
    const auto view = [](const char* p, size_t n) { return n == 0 ? std::string_view() : std::string_view(p, n); };
    const std::vector<std::string_view> list = rce::split_lines(view(candidates, candidates_len));
    const std::vector<rce::FuzzyHit> hits = rce::fuzzy_rank(list, view(query, query_len), limit);
    std::string json;
    rce::fuzzy_json(json, list, hits, true);
    return rce::to_buf(json, out);
  });
}
