// What can be said about every match before the program runs: the bytes it must contain, the
// bytes it must begin with, whether it can only begin at offset 0, and whether it can hold a
// newline. The searcher and the matcher use these to skip most of the haystack with memchr.
//
// Every fact here is a promise about all matches, so each rule gives up as soon as it is unsure:
// an empty literal or a `false` costs time, a wrong one would hide matches.
#include "regex_internal.hpp"

#include <algorithm>

namespace rce::rx {
namespace {

// An exact string repeated a fixed number of times is written out up to this many bytes.
constexpr size_t kMaxRepeatedLiteral = 256;

// The literal bytes of one node.
struct Literals {
  bool exact = false;  // the node consumes exactly `text`, whenever it matches at all
  bool pure = false;   // exact, and with no assertions: every occurrence of `text` is a match
  std::string text;    // when exact
  std::string prefix;  // otherwise: what every match starts with, ends with, and contains
  std::string suffix;
  std::string inner;

  const std::string& first() const { return exact ? text : prefix; }
  const std::string& last() const { return exact ? text : suffix; }
  const std::string& best() const { return exact ? text : inner; }
};

void keep_longer(std::string& best, const std::string& candidate) {
  if (candidate.size() > best.size()) best = candidate;
}

std::string common_prefix(const std::string& a, const std::string& b) {
  size_t n = 0;
  while (n < a.size() && n < b.size() && a[n] == b[n]) n++;
  return a.substr(0, n);
}

std::string common_suffix(const std::string& a, const std::string& b) {
  size_t n = 0;
  while (n < a.size() && n < b.size() && a[a.size() - 1 - n] == b[b.size() - 1 - n]) n++;
  return a.substr(a.size() - n);
}

uint8_t lead_byte(char32_t cp) {
  if (cp < 0x80) return static_cast<uint8_t>(cp);
  if (cp < 0x800) return static_cast<uint8_t>(0xC0 | (cp >> 6));
  if (cp < 0x10000) return static_cast<uint8_t>(0xE0 | (cp >> 12));
  return static_cast<uint8_t>(0xF0 | (cp >> 18));
}

struct FirstBytes {
  std::array<bool, 256> table{};
  bool invalid = false;  // a match can begin with a byte that is not valid UTF-8
};

class Analyser {
 public:
  explicit Analyser(const Ast& ast) : ast_(ast) {}

  Literals literals(uint32_t id) const;
  bool anchored(uint32_t id) const;
  bool first_bytes(uint32_t id, FirstBytes& out) const;
  bool mentions_newline() const;

 private:
  Literals concat_literals(const Node& node) const;
  Literals alt_literals(const Node& node) const;
  Literals repeat_literals(const Node& node) const;

  const Ast& ast_;
};

Literals Analyser::literals(uint32_t id) const {
  const Node& node = ast_.nodes[id];
  Literals out;
  switch (node.kind) {
    case NodeKind::Empty:
      out.exact = true;
      out.pure = true;
      break;
    case NodeKind::Assert: out.exact = true; break;  // consumes nothing, but only matches in places
    case NodeKind::Char:
      out.exact = true;
      out.pure = true;
      utf8_append(out.text, node.a);
      break;
    case NodeKind::Set: break;
    case NodeKind::Concat: return concat_literals(node);
    case NodeKind::Alt: return alt_literals(node);
    case NodeKind::Repeat: return repeat_literals(node);
  }
  return out;
}

// Exact pieces that sit next to each other join into one run. A piece that is not exact ends the
// run: the run plus that piece's own prefix is a candidate, and a new run starts from its suffix.
Literals Analyser::concat_literals(const Node& node) const {
  Literals out;
  out.exact = true;
  out.pure = true;
  std::string run;
  for (uint32_t i = 0; i < node.b; i++) {
    const Literals kid = literals(ast_.kids[node.a + i]);
    out.pure = out.pure && kid.pure;
    if (kid.exact) {
      run += kid.text;
      continue;
    }
    run += kid.prefix;
    if (out.exact) out.prefix = run;
    keep_longer(out.inner, run);
    keep_longer(out.inner, kid.inner);
    run = kid.suffix;
    out.exact = false;
  }
  if (out.exact) {
    out.text = std::move(run);
  } else {
    keep_longer(out.inner, run);
    out.suffix = std::move(run);
  }
  return out;
}

Literals Analyser::alt_literals(const Node& node) const {
  Literals out;
  for (uint32_t i = 0; i < node.b; i++) {
    const Literals kid = literals(ast_.kids[node.a + i]);
    out.prefix = i == 0 ? kid.first() : common_prefix(out.prefix, kid.first());
    out.suffix = i == 0 ? kid.last() : common_suffix(out.suffix, kid.last());
  }
  out.inner = out.prefix.size() >= out.suffix.size() ? out.prefix : out.suffix;
  return out;
}

Literals Analyser::repeat_literals(const Node& node) const {
  if (node.b == 0) return Literals{};  // may match nothing at all
  Literals kid = literals(node.a);
  if (!kid.exact) return kid;  // the first pass gives the prefix, the last one the suffix
  const size_t fits = kid.text.empty() ? 0 : kMaxRepeatedLiteral / kid.text.size();
  const size_t copies = std::min<size_t>(node.b, fits);
  std::string text;
  for (size_t i = 0; i < copies; i++) text += kid.text;
  Literals out;
  if (node.b == node.c && (copies == node.b || kid.text.empty())) {
    out.exact = true;
    out.pure = kid.pure;
    out.text = std::move(text);
    return out;
  }
  // At least `copies` of the text at either end, and in between.
  if (text.empty()) text = kid.text;
  out.prefix = text;
  out.suffix = text;
  out.inner = std::move(text);
  return out;
}

// Can every match only begin at offset 0?
bool Analyser::anchored(uint32_t id) const {
  const Node& node = ast_.nodes[id];
  switch (node.kind) {
    case NodeKind::Assert: return node.assertion == AssertKind::TextStart;
    case NodeKind::Concat: return anchored(ast_.kids[node.a]);
    case NodeKind::Repeat: return node.b > 0 && anchored(node.a);
    case NodeKind::Alt:
      for (uint32_t i = 0; i < node.b; i++) {
        if (!anchored(ast_.kids[node.a + i])) return false;
      }
      return true;
    default: return false;
  }
}

void add_first_bytes(const CharSet& set, FirstBytes& out) {
  out.invalid = out.invalid || set.invalid;
  for (const Range& r : set.ranges) {
    // UTF-8 keeps code point order, so the lead bytes of a range are a range too.
    for (unsigned b = lead_byte(r.lo); b <= lead_byte(r.hi); b++) out.table[b] = true;
  }
}

// Marks every byte a match of the node can begin with. Returns whether the node can also match
// without consuming anything, in which case whatever follows it contributes too.
bool Analyser::first_bytes(uint32_t id, FirstBytes& out) const {
  const Node& node = ast_.nodes[id];
  switch (node.kind) {
    case NodeKind::Empty:
    case NodeKind::Assert: return true;
    case NodeKind::Char:
      out.table[lead_byte(node.a)] = true;
      return false;
    case NodeKind::Set:
      add_first_bytes(ast_.sets[node.a], out);
      return false;
    case NodeKind::Concat:
      for (uint32_t i = 0; i < node.b; i++) {
        if (!first_bytes(ast_.kids[node.a + i], out)) return false;
      }
      return true;
    case NodeKind::Alt: {
      bool nullable = false;
      for (uint32_t i = 0; i < node.b; i++) nullable = first_bytes(ast_.kids[node.a + i], out) || nullable;
      return nullable;
    }
    case NodeKind::Repeat: return first_bytes(node.a, out) || node.b == 0;
  }
  return true;
}

// Looks at every node the parser made, including ones a later {0} threw away. That can only err
// towards "yes".
bool Analyser::mentions_newline() const {
  for (const Node& node : ast_.nodes) {
    if (node.kind == NodeKind::Char && node.a == '\n') return true;
    if (node.kind == NodeKind::Set && ast_.sets[node.a].contains('\n')) return true;
  }
  return false;
}

}  // namespace

Facts analyse(const Ast& ast) {
  const Analyser analyser(ast);
  Facts facts;
  const Literals lit = analyser.literals(ast.root);
  facts.prefix = lit.first();
  facts.required = lit.best();
  keep_longer(facts.required, lit.first());
  keep_longer(facts.required, lit.last());
  facts.plain = lit.exact && lit.pure && !lit.text.empty();
  facts.required_rare = rarest_byte(facts.required);
  facts.prefix_rare = rarest_byte(facts.prefix);
  facts.newline = analyser.mentions_newline();
  facts.anchored = analyser.anchored(ast.root);
  FirstBytes first;
  const bool nullable = analyser.first_bytes(ast.root, first);
  facts.first_known = !nullable && !first.invalid;
  if (facts.first_known) facts.first = first.table;
  return facts;
}

}  // namespace rce::rx
