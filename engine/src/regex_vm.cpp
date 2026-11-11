// The matcher: a Pike VM with leftmost-first priorities, and the literal scans in front of it.
//
// One pass over the haystack, one character per step. The threads alive at a position are kept
// in priority order: a thread that started further left outranks one that started later, and of
// two threads with the same start the one that took the preferred side of a Split outranks the
// other. When a thread reaches Match, every thread ranked below it is dropped; the ones above it
// carry on and may still replace that match. What is left when the list runs dry is the match
// Perl or Rust's regex crate would report.
//
// Each instruction is on a list at most once per position, so a step costs O(program) and a
// search O(haystack * program), with no way for a pattern to make it worse.
#include "regex_internal.hpp"

#include <algorithm>
#include <cstring>
#include <utility>

namespace rce {

void Regex::Scratch::fit(const rx::Program& program) {
  const size_t insts = program.insts.size();
  if (mark.size() < insts) mark.resize(insts, 0);
  // One pending branch per Split met, plus the instruction the walk starts from.
  if (stack.size() < size_t{program.splits} + 1) stack.resize(size_t{program.splits} + 1);
  for (std::vector<Thread>& list : lists) {
    if (list.size() < program.leaves) list.resize(program.leaves);
  }
}

namespace rx {
namespace {

// How common a byte is in source code, roughly. Only the order matters.
uint8_t commonness(uint8_t b) {
  if (b == ' ') return 255;
  if (b == '\n' || b == '\t') return 230;
  if (b >= 'a' && b <= 'z') return std::strchr("etaoinsrl", b) != nullptr ? 210 : 160;
  if (b == '_') return 140;
  if (b >= '0' && b <= '9') return 120;
  if (std::strchr("()[]{}.,;:=\"'/-*<>", b) != nullptr && b != 0) return 130;
  if (b >= 'A' && b <= 'Z') return 90;
  if (b >= 0x80) return 50;
  return b < 0x20 ? 20 : 70;
}

bool is_word_byte(uint8_t b) {
  return (b >= '0' && b <= '9') || (b >= 'A' && b <= 'Z') || (b >= 'a' && b <= 'z') || b == '_';
}

constexpr uint32_t bit(AssertKind kind) { return uint32_t{1} << static_cast<unsigned>(kind); }

// The assertions that hold at `pos`, one bit per AssertKind. They look at the bytes on both
// sides of `pos` in the whole haystack, so a search that starts mid-text still sees what came
// before it.
uint32_t assertions_at(const uint8_t* hay, size_t len, size_t pos) {
  uint32_t bits = 0;
  if (pos == 0) bits |= bit(AssertKind::TextStart);
  if (pos == len) bits |= bit(AssertKind::TextEnd);
  if (pos == 0 || hay[pos - 1] == '\n') bits |= bit(AssertKind::LineStart);
  if (pos == len || hay[pos] == '\n') bits |= bit(AssertKind::LineEnd);
  const bool before = pos > 0 && is_word_byte(hay[pos - 1]);
  const bool after = pos < len && is_word_byte(hay[pos]);
  bits |= bit(before != after ? AssertKind::WordBoundary : AssertKind::NotWordBoundary);
  return bits;
}

struct Character {
  char32_t cp;
  size_t len;
  bool valid;
};

Character decode(const uint8_t* hay, size_t len, size_t pos) {
  if (hay[pos] < 0x80) return {hay[pos], 1, true};
  const Decoded d = utf8_decode(hay + pos, hay + len);
  return {d.cp, d.len, d.valid};
}

bool in_set(const Program& program, const ProgSet& set, const Character& ch) {
  if (!ch.valid) return set.invalid;
  if (ch.cp < 128) return ((set.ascii[ch.cp >> 6] >> (ch.cp & 63)) & 1) != 0;
  uint32_t lo = set.begin;
  uint32_t hi = set.end;
  while (lo < hi) {
    const uint32_t mid = lo + (hi - lo) / 2;
    if (program.ranges[mid].hi < ch.cp) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  return lo < set.end && program.ranges[lo].lo <= ch.cp;
}

class Machine {
 public:
  Machine(const Regex::Impl& regex, Regex::Scratch& scratch, const uint8_t* hay, size_t len)
      : program_(regex.program), facts_(regex.facts), scratch_(scratch), hay_(hay), len_(len) {}

  bool run(size_t start, size_t* match_start, size_t* match_end);

 private:
  using Thread = Regex::Scratch::Thread;

  struct List {
    Thread* threads;
    size_t count;
  };

  size_t after_required(size_t pos);
  size_t next_candidate(size_t pos);
  void follow(List& list, uint32_t pc, size_t start, uint32_t asserts);
  uint32_t asserts_at(size_t pos) const { return program_.has_assertions ? assertions_at(hay_, len_, pos) : 0; }

  const Program& program_;
  const Facts& facts_;
  Regex::Scratch& scratch_;
  const uint8_t* hay_;
  size_t len_;
  // The last scan for the required literal: where it was found, and the earliest start that
  // leaves room for it.
  bool required_scanned_ = false;
  size_t required_at_ = 0;
  size_t required_floor_ = 0;
};

// The earliest place at or after `pos` where a match could begin, going by the literal every
// match contains: there is no match without a copy of it further on, and a match that cannot hold
// a newline begins on the line of that copy. The scan is remembered until `pos` passes what it
// found, so the haystack is covered once however often the threads die out.
size_t Machine::after_required(size_t pos) {
  if (facts_.required.empty()) return pos;
  if (!required_scanned_ || (required_at_ != kNotFound && required_at_ < pos)) {
    required_scanned_ = true;
    required_at_ = find_bytes(hay_, len_, pos, facts_.required, facts_.required_rare);
    required_floor_ = pos;
    if (required_at_ != kNotFound && !facts_.newline) {
      size_t line = required_at_;
      while (line > pos && hay_[line - 1] != '\n') line--;
      required_floor_ = line;
    }
  }
  if (required_at_ == kNotFound) return kNotFound;
  return std::max(pos, required_floor_);
}

// With no thread alive, the next place worth starting one: past whatever the required literal
// rules out, then the next occurrence of the literal every match begins with, or the next byte
// some match can begin with. kNotFound when there is nowhere left.
size_t Machine::next_candidate(size_t pos) {
  if (facts_.anchored) return pos == 0 ? 0 : kNotFound;
  pos = after_required(pos);
  if (pos == kNotFound) return kNotFound;
  if (!facts_.prefix.empty()) return find_bytes(hay_, len_, pos, facts_.prefix, facts_.prefix_rare);
  if (!facts_.first_known) return pos;
  // The table holds ASCII and UTF-8 lead bytes only, so stopping on one never lands inside a
  // character.
  while (pos < len_ && !facts_.first[hay_[pos]]) pos++;
  return pos < len_ ? pos : kNotFound;
}

// Add to `list` every consuming instruction (and Match) reachable from `pc` without consuming,
// in priority order. Explicit stack: a pattern can chain tens of thousands of Splits.
void Machine::follow(List& list, uint32_t pc, size_t start, uint32_t asserts) {
  const Inst* insts = program_.insts.data();
  uint64_t* mark = scratch_.mark.data();
  uint32_t* stack = scratch_.stack.data();
  const uint64_t generation = scratch_.generation;
  size_t depth = 0;
  stack[depth++] = pc;
  while (depth > 0) {
    pc = stack[--depth];
    // An instruction already seen at this position was reached by a thread that outranks this
    // one; whatever it leads to is on the list already.
    while (mark[pc] != generation) {
      mark[pc] = generation;
      const Inst& inst = insts[pc];
      if (inst.op == Op::Split) {
        stack[depth++] = inst.y;
        pc = inst.x;
      } else if (inst.op == Op::Assert) {
        if (((asserts >> inst.assertion) & 1) == 0) break;
        pc = inst.x;
      } else {
        list.threads[list.count++] = {start, pc};
        break;
      }
    }
  }
}

bool Machine::run(size_t start, size_t* match_start, size_t* match_end) {
  const Inst* insts = program_.insts.data();
  List now{scratch_.lists[0].data(), 0};   // threads at `pos`
  List next{scratch_.lists[1].data(), 0};  // threads one character on
  bool matched = false;
  size_t pos = start;
  scratch_.generation++;
  for (;;) {
    if (now.count == 0) {
      if (matched) break;
      pos = next_candidate(pos);
      if (pos == kNotFound) break;
      scratch_.generation++;  // `pos` may have moved; marks made at the old one say nothing here
    }
    // A match may also start here. It ranks below every thread that started earlier, and once
    // something has matched, a later start can never win.
    if (!matched && !(facts_.anchored && pos > 0)) follow(now, program_.entry, pos, asserts_at(pos));

    const bool at_end = pos >= len_;
    const Character ch = at_end ? Character{0, 0, false} : decode(hay_, len_, pos);
    const uint32_t asserts = at_end ? 0 : asserts_at(pos + ch.len);
    scratch_.generation++;
    next.count = 0;
    for (size_t i = 0; i < now.count; i++) {
      const Thread thread = now.threads[i];
      const Inst& inst = insts[thread.pc];
      if (inst.op == Op::Match) {
        matched = true;
        *match_start = thread.start;
        *match_end = pos;
        break;  // everything after this thread ranks below it
      }
      if (at_end) continue;
      const bool consumes = inst.op == Op::Char ? (ch.valid && ch.cp == inst.y)
                                                : in_set(program_, program_.sets[inst.y], ch);
      if (consumes) follow(next, inst.x, thread.start, asserts);
    }
    std::swap(now, next);
    if (at_end) break;
    pos += ch.len;
  }
  return matched;
}

}  // namespace

size_t rarest_byte(std::string_view text) noexcept {
  size_t best = 0;
  for (size_t i = 1; i < text.size(); i++) {
    if (commonness(static_cast<uint8_t>(text[i])) < commonness(static_cast<uint8_t>(text[best]))) best = i;
  }
  return best;
}

// memchr for the rarest byte of the needle, then compare the rest. Each candidate costs at most
// one pass over the needle, which keeps the scan within the matcher's own time bound.
size_t find_bytes(const uint8_t* hay, size_t len, size_t from, std::string_view needle, size_t rare) noexcept {
  const size_t n = needle.size();
  if (n == 0) return from <= len ? from : kNotFound;
  if (from > len || len - from < n) return kNotFound;
  const auto rare_byte = static_cast<uint8_t>(needle[rare]);
  const uint8_t* p = hay + from + rare;                  // where the rare byte of a match may be
  const uint8_t* const end = hay + len - (n - 1 - rare);  // one past the last such place
  while (p < end) {
    const auto* hit = static_cast<const uint8_t*>(std::memchr(p, rare_byte, static_cast<size_t>(end - p)));
    if (hit == nullptr) return kNotFound;
    const uint8_t* candidate = hit - rare;
    if (std::memcmp(candidate, needle.data(), n) == 0) return static_cast<size_t>(candidate - hay);
    p = hit + 1;
  }
  return kNotFound;
}

Quick quick_find(const Regex::Impl& regex, const uint8_t* hay, size_t len, size_t start, size_t* match_start,
                 size_t* match_end) noexcept {
  const Facts& facts = regex.facts;
  if (facts.required.empty()) return Quick::Unknown;
  const size_t at = find_bytes(hay, len, start, facts.required, facts.required_rare);
  if (at == kNotFound) return Quick::Absent;
  if (!facts.plain) return Quick::Unknown;
  *match_start = at;
  *match_end = at + facts.required.size();
  return Quick::Found;
}

bool vm_find(const Regex::Impl& regex, Regex::Scratch& scratch, const uint8_t* hay, size_t len, size_t start,
             size_t* match_start, size_t* match_end) noexcept {
  if (regex.facts.anchored && start > 0) return false;
  return Machine(regex, scratch, hay, len).run(start, match_start, match_end);
}

}  // namespace rx
}  // namespace rce
