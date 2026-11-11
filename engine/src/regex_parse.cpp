// Pattern text to syntax tree.
//
// The syntax is the one documented above rce_regex_new: the common subset of Rust's `regex`
// crate. Where a construct could be read two ways (a "[" inside a class, "&&" in a class, "\<")
// the parser either follows Rust or refuses, so that a pattern accepted here means the same
// thing there. Flags are applied while parsing: by the time a node exists it already says
// exactly which characters it matches, and the later stages know nothing about flags.
//
// The parser keeps its own stack of open groups instead of recursing, so a pattern of thousands
// of nested parentheses costs heap, not call stack.
#include "regex_internal.hpp"

#include <algorithm>

namespace rce::rx {

// ---- character sets -------------------------------------------------------------------------

void CharSet::add(const CharSet& other) {
  ranges.insert(ranges.end(), other.ranges.begin(), other.ranges.end());
  invalid = invalid || other.invalid;
}

void CharSet::normalise() {
  std::sort(ranges.begin(), ranges.end(), [](const Range& a, const Range& b) { return a.lo < b.lo; });
  size_t out = 0;
  for (const Range& r : ranges) {
    if (out > 0 && r.lo <= ranges[out - 1].hi + 1) {
      ranges[out - 1].hi = std::max(ranges[out - 1].hi, r.hi);
    } else {
      ranges[out++] = r;
    }
  }
  ranges.resize(out);
}

void CharSet::negate() {
  std::vector<Range> flipped;
  char32_t next = 0;
  for (const Range& r : ranges) {
    if (r.lo > next) flipped.push_back({next, r.lo - 1});
    next = r.hi + 1;
  }
  if (next <= kMaxCodePoint) flipped.push_back({next, kMaxCodePoint});
  ranges = std::move(flipped);
  invalid = !invalid;
}

bool CharSet::contains(char32_t cp) const {
  const auto it = std::upper_bound(ranges.begin(), ranges.end(), cp,
                                   [](char32_t value, const Range& r) { return value < r.lo; });
  return it != ranges.begin() && cp <= (it - 1)->hi;
}

// Unicode simple case folding, for the orbits that contain an ASCII or Latin-1 character. That
// covers a-z, the accented Latin-1 letters, and the few characters elsewhere that fold onto them
// (the Kelvin sign onto k, the long s onto s, and so on). Other scripts are matched exactly.
size_t fold_orbit(char32_t cp, char32_t out[3]) {
  char32_t lower = cp;
  if ((cp >= 'A' && cp <= 'Z') || (cp >= 0xC0 && cp <= 0xDE && cp != 0xD7)) lower = cp + 32;
  switch (cp) {
    case 0x212A: lower = 'k'; break;   // KELVIN SIGN
    case 0x017F: lower = 's'; break;   // LATIN SMALL LETTER LONG S
    case 0x212B: lower = 0xE5; break;  // ANGSTROM SIGN
    case 0x0178: lower = 0xFF; break;  // Y WITH DIAERESIS, capital
    case 0x1E9E: lower = 0xDF; break;  // SHARP S, capital
    case 0x039C:                       // GREEK MU, capital and small, fold onto the micro sign
    case 0x03BC: lower = 0xB5; break;
    default: break;
  }
  size_t n = 0;
  if ((lower >= 'a' && lower <= 'z') || (lower >= 0xE0 && lower <= 0xFE && lower != 0xF7)) {
    out[n++] = lower;
    out[n++] = lower - 32;
    if (lower == 'k') out[n++] = 0x212A;
    if (lower == 's') out[n++] = 0x017F;
    if (lower == 0xE5) out[n++] = 0x212B;
  } else if (lower == 0xB5) {
    out[n++] = 0xB5;
    out[n++] = 0x039C;
    out[n++] = 0x03BC;
  } else if (lower == 0xDF) {
    out[n++] = 0xDF;
    out[n++] = 0x1E9E;
  } else if (lower == 0xFF) {
    out[n++] = 0xFF;
    out[n++] = 0x0178;
  }
  return n;
}

namespace {

constexpr uint32_t kNone = UINT32_MAX;
// Counts in x{n,m} saturate here. Anything this large is over the program limit anyway.
constexpr uint32_t kMaxRepeatCount = 1'000'000'000;

[[noreturn]] void fail(rce_status status, size_t offset, std::string message) {
  throw PatternError{status, offset, std::move(message)};
}

[[noreturn]] void invalid(size_t offset, std::string message) { fail(RCE_E_REGEX, offset, std::move(message)); }

[[noreturn]] void unsupported(size_t offset, std::string_view what) {
  fail(RCE_E_REGEX, offset, std::string(what) + " is not supported");
}

bool is_digit(uint8_t b) { return b >= '0' && b <= '9'; }
bool is_alpha(uint8_t b) { return (b >= 'A' && b <= 'Z') || (b >= 'a' && b <= 'z'); }

int hex_value(uint8_t b) {
  if (b >= '0' && b <= '9') return b - '0';
  if (b >= 'a' && b <= 'f') return b - 'a' + 10;
  if (b >= 'A' && b <= 'F') return b - 'A' + 10;
  return -1;
}

// Unicode White_Space: what (?x) skips, the same set Rust skips.
bool is_space(char32_t cp) {
  return (cp >= 0x09 && cp <= 0x0D) || cp == 0x20 || cp == 0x85 || cp == 0xA0 || cp == 0x1680 ||
         (cp >= 0x2000 && cp <= 0x200A) || cp == 0x2028 || cp == 0x2029 || cp == 0x202F || cp == 0x205F ||
         cp == 0x3000;
}

struct NamedSet {
  std::string_view name;
  Range ranges[4];
  uint8_t count;
};

// The POSIX classes. \d, \w and \s are "digit", "word" and "space".
constexpr NamedSet kNamedSets[] = {
    {"alnum", {{'0', '9'}, {'A', 'Z'}, {'a', 'z'}}, 3},
    {"alpha", {{'A', 'Z'}, {'a', 'z'}}, 2},
    {"ascii", {{0x00, 0x7F}}, 1},
    {"blank", {{'\t', '\t'}, {' ', ' '}}, 2},
    {"cntrl", {{0x00, 0x1F}, {0x7F, 0x7F}}, 2},
    {"digit", {{'0', '9'}}, 1},
    {"graph", {{'!', '~'}}, 1},
    {"lower", {{'a', 'z'}}, 1},
    {"print", {{' ', '~'}}, 1},
    {"punct", {{'!', '/'}, {':', '@'}, {'[', '`'}, {'{', '~'}}, 4},
    {"space", {{'\t', '\r'}, {' ', ' '}}, 2},
    {"upper", {{'A', 'Z'}}, 1},
    {"word", {{'0', '9'}, {'A', 'Z'}, {'_', '_'}, {'a', 'z'}}, 4},
    {"xdigit", {{'0', '9'}, {'A', 'F'}, {'a', 'f'}}, 3},
};

// The named set, normalised, or false when there is no set of that name.
bool named_set(std::string_view name, bool negated, CharSet* out) {
  for (const NamedSet& entry : kNamedSets) {
    if (entry.name != name) continue;
    CharSet set;
    for (uint8_t i = 0; i < entry.count; i++) set.add(entry.ranges[i].lo, entry.ranges[i].hi);
    set.normalise();
    if (negated) set.negate();
    *out = std::move(set);
    return true;
  }
  return false;
}

// Close `set` under case folding.
void fold(CharSet& set) {
  set.normalise();
  CharSet extra;
  auto close_orbit = [&](char32_t lower) {
    char32_t orbit[3];
    const size_t n = fold_orbit(lower, orbit);
    bool any = false;
    for (size_t i = 0; i < n; i++) any = any || set.contains(orbit[i]);
    for (size_t i = 0; any && i < n; i++) extra.add(orbit[i], orbit[i]);
  };
  for (char32_t cp = 'a'; cp <= 'z'; cp++) close_orbit(cp);
  for (char32_t cp = 0xDF; cp <= 0xFF; cp++) close_orbit(cp);
  close_orbit(0xB5);
  set.add(extra);
  set.normalise();
}

struct Flags {
  bool icase = false;
  bool multiline = false;
  bool dotall = false;
  bool swap_greed = false;
  bool verbose = false;
};

// An open group: where its pieces begin on the parser's two stacks, the flags to restore when it
// closes, and where it opened (for the "unclosed group" message).
struct Frame {
  size_t items_base;
  size_t branches_base;
  Flags saved;
  size_t open;
};

struct Escape {
  enum Kind { Literal, Perl, Assertion } kind;
  char32_t cp = 0;                               // Literal
  char letter = 0;                               // Perl: one of d D w W s S
  AssertKind assertion = AssertKind::TextStart;  // Assertion
};

class Parser {
 public:
  Parser(std::string_view pattern, uint32_t flags, Ast& ast) : pat_(pattern), ast_(ast) {
    flags_.icase = (flags & RCE_RX_ICASE) != 0;
    flags_.multiline = (flags & RCE_RX_MULTILINE) != 0;
    flags_.dotall = (flags & RCE_RX_DOTALL) != 0;
  }

  void check_utf8() const;
  uint32_t parse_pattern();
  uint32_t parse_plain_text();
  uint32_t wrap_in_word_boundaries(uint32_t root);

 private:
  // Reading the pattern.
  bool eof() const { return pos_ >= pat_.size(); }
  uint8_t byte() const { return static_cast<uint8_t>(pat_[pos_]); }
  bool at(char c) const { return pos_ < pat_.size() && pat_[pos_] == c; }
  bool at(size_t ahead, char c) const { return pos_ + ahead < pat_.size() && pat_[pos_ + ahead] == c; }
  char32_t next_char();
  std::string char_text(size_t offset) const;
  void skip_space();

  // Building nodes.
  uint32_t add(Node node, uint64_t size, size_t offset);
  uint32_t add_leaf(NodeKind kind, uint32_t a);
  uint32_t add_assertion(AssertKind kind);
  uint32_t add_set(CharSet set);
  uint32_t literal(char32_t cp);
  uint32_t set_or_char(CharSet set);
  uint32_t make_sequence(NodeKind kind, std::vector<uint32_t>& pool, size_t base);
  uint32_t make_repeat(uint32_t child, uint32_t min, uint32_t max, bool greedy, size_t offset);
  uint32_t dot();
  uint32_t perl_set(char letter);

  // Groups and flags.
  void push_frame(size_t open);
  void push_item(uint32_t node);
  void end_branch();
  uint32_t finish_frame();
  void open_group();
  void close_group();
  void parse_group_name(size_t open);
  void parse_flags(size_t open);

  // Atoms and repetition.
  uint32_t parse_atom();
  uint32_t parse_escape_atom();
  Escape parse_escape(bool in_class);
  char32_t parse_hex(size_t offset, char letter);
  [[noreturn]] void refuse_escape(size_t offset, char32_t c);
  void parse_repetition();
  void parse_counted(uint32_t* min, uint32_t* max);
  bool parse_decimal(uint32_t* value);

  // Bracketed classes.
  uint32_t parse_class();
  void parse_class_item(CharSet& folded, CharSet& fixed);
  bool parse_class_atom(CharSet& fixed, char32_t* cp);
  void parse_posix_class(CharSet& folded);

  std::string_view pat_;
  Ast& ast_;
  size_t pos_ = 0;
  Flags flags_;
  std::vector<Frame> frames_;
  std::vector<uint32_t> items_;     // pieces of the concatenation being read, for every open group
  std::vector<uint32_t> branches_;  // finished alternatives, for every open group
  bool repeatable_ = false;         // the last item can take a repetition operator
  std::vector<std::string> names_;
  uint32_t dot_sets_[2] = {kNone, kNone};
  uint32_t perl_sets_[6] = {kNone, kNone, kNone, kNone, kNone, kNone};
  std::vector<std::pair<char32_t, uint32_t>> orbit_sets_;
};

// ---- reading --------------------------------------------------------------------------------

void Parser::check_utf8() const {
  const auto* begin = reinterpret_cast<const uint8_t*>(pat_.data());
  const auto* end = begin + pat_.size();
  for (const uint8_t* p = begin; p < end;) {
    const Decoded d = utf8_decode(p, end);
    if (!d.valid) invalid(static_cast<size_t>(p - begin), "pattern is not valid UTF-8");
    p += d.len;
  }
}

// The pattern is known to be valid UTF-8, so this always lands on a character boundary.
char32_t Parser::next_char() {
  const auto* p = reinterpret_cast<const uint8_t*>(pat_.data());
  const Decoded d = utf8_decode(p + pos_, p + pat_.size());
  pos_ += d.len;
  return d.cp;
}

// The character at `offset`, for an error message. Control characters are spelled out so that
// the message stays on one line.
std::string Parser::char_text(size_t offset) const {
  const auto* p = reinterpret_cast<const uint8_t*>(pat_.data());
  const Decoded d = utf8_decode(p + offset, p + pat_.size());
  if (d.cp >= 0x20 && d.cp != 0x7F) return std::string(pat_.substr(offset, d.len));
  static constexpr char kHex[] = "0123456789abcdef";
  return std::string("\\x") + kHex[d.cp >> 4] + kHex[d.cp & 0xF];
}

// In (?x) mode white space and "# comments" mean nothing, inside classes too.
void Parser::skip_space() {
  if (!flags_.verbose) return;
  while (!eof()) {
    if (byte() == '#') {
      while (!eof() && byte() != '\n') pos_++;
      continue;
    }
    const size_t before = pos_;
    if (!is_space(next_char())) {
      pos_ = before;
      return;
    }
  }
}

// ---- building nodes -------------------------------------------------------------------------

uint32_t Parser::add(Node node, uint64_t size, size_t offset) {
  if (node.height > kMaxNestDepth) {
    fail(RCE_E_LIMIT, offset, "pattern is nested more than " + std::to_string(kMaxNestDepth) + " levels deep");
  }
  if (size > kMaxProgramInsts) {
    fail(RCE_E_LIMIT, offset,
         "pattern compiles past the program size limit of " + std::to_string(kMaxProgramInsts) + " instructions");
  }
  node.size = static_cast<uint32_t>(size);
  ast_.nodes.push_back(node);
  return static_cast<uint32_t>(ast_.nodes.size() - 1);
}

uint32_t Parser::add_leaf(NodeKind kind, uint32_t a) {
  Node node;
  node.kind = kind;
  node.a = a;
  node.nullable = kind == NodeKind::Empty;
  return add(node, kind == NodeKind::Empty ? 0 : 1, pos_);
}

uint32_t Parser::add_assertion(AssertKind kind) {
  Node node;
  node.kind = NodeKind::Assert;
  node.assertion = kind;
  return add(node, 1, pos_);
}

uint32_t Parser::add_set(CharSet set) {
  ast_.sets.push_back(std::move(set));
  return static_cast<uint32_t>(ast_.sets.size() - 1);
}

// A set of exactly one code point is a literal, which lets the prefilter see it.
uint32_t Parser::set_or_char(CharSet set) {
  if (!set.invalid && set.ranges.size() == 1 && set.ranges[0].lo == set.ranges[0].hi) {
    return add_leaf(NodeKind::Char, set.ranges[0].lo);
  }
  return add_leaf(NodeKind::Set, add_set(std::move(set)));
}

uint32_t Parser::literal(char32_t cp) {
  char32_t orbit[3];
  const size_t n = flags_.icase ? fold_orbit(cp, orbit) : 0;
  if (n == 0) return add_leaf(NodeKind::Char, cp);
  for (const auto& [first, index] : orbit_sets_) {
    if (first == orbit[0]) return add_leaf(NodeKind::Set, index);
  }
  CharSet set;
  for (size_t i = 0; i < n; i++) set.add(orbit[i], orbit[i]);
  set.normalise();
  const uint32_t index = add_set(std::move(set));
  orbit_sets_.emplace_back(orbit[0], index);
  return add_leaf(NodeKind::Set, index);
}

uint32_t Parser::dot() {
  uint32_t& cached = dot_sets_[flags_.dotall ? 1 : 0];
  if (cached == kNone) {
    CharSet set;
    if (!flags_.dotall) set.add('\n', '\n');
    set.negate();  // everything else, an invalid byte included
    cached = add_set(std::move(set));
  }
  return add_leaf(NodeKind::Set, cached);
}

uint32_t Parser::perl_set(char letter) {
  static constexpr std::string_view kLetters = "dDwWsS";
  static constexpr std::string_view kNames[] = {"digit", "word", "space"};
  const size_t slot = kLetters.find(letter);
  if (perl_sets_[slot] == kNone) {
    CharSet set;
    named_set(kNames[slot / 2], slot % 2 == 1, &set);
    perl_sets_[slot] = add_set(std::move(set));
  }
  return perl_sets_[slot];
}

// A Concat or Alt of pool[base..], or the piece itself when there is only one.
uint32_t Parser::make_sequence(NodeKind kind, std::vector<uint32_t>& pool, size_t base) {
  const size_t count = pool.size() - base;
  if (count == 0) return add_leaf(NodeKind::Empty, 0);
  if (count == 1) return pool[base];
  const bool alt = kind == NodeKind::Alt;
  Node node;
  node.kind = kind;
  node.a = static_cast<uint32_t>(ast_.kids.size());
  node.b = static_cast<uint32_t>(count);
  node.nullable = !alt;
  uint64_t size = alt ? 2 * (count - 1) : 0;  // each alternative but the last costs a Split and a Jump
  uint16_t height = 0;
  for (size_t i = base; i < pool.size(); i++) {
    const Node& kid = ast_.nodes[pool[i]];
    size += kid.size;
    height = std::max(height, kid.height);
    node.nullable = alt ? (node.nullable || kid.nullable) : (node.nullable && kid.nullable);
    ast_.kids.push_back(pool[i]);
  }
  node.height = static_cast<uint16_t>(height + 1);
  return add(node, size, pos_);
}

uint32_t Parser::make_repeat(uint32_t child, uint32_t min, uint32_t max, bool greedy, size_t offset) {
  const Node kid = ast_.nodes[child];
  // Something that compiles to nothing matches the empty string and only that, however often it
  // is repeated. Dropping the repetition here also keeps "(){1000000000}" from costing anything.
  if (kid.size == 0 || (min == 1 && max == 1)) return child;
  if (max == 0) return add_leaf(NodeKind::Empty, 0);
  uint64_t size = 0;
  if (max == kUnbounded) {
    size = min == 0 ? uint64_t{kid.size} + 2 : uint64_t{min} * kid.size + 1;
  } else {
    size = uint64_t{min} * kid.size + uint64_t{max - min} * (uint64_t{kid.size} + 1);
  }
  if (size > kMaxProgramInsts) {
    fail(RCE_E_LIMIT, offset,
         "repetition expands past the program size limit of " + std::to_string(kMaxProgramInsts) + " instructions");
  }
  Node node;
  node.kind = NodeKind::Repeat;
  node.greedy = greedy;
  node.nullable = min == 0 || kid.nullable;
  node.height = static_cast<uint16_t>(kid.height + 1);
  node.a = child;
  node.b = min;
  node.c = max;
  return add(node, size, offset);
}

// ---- groups and flags -----------------------------------------------------------------------

void Parser::push_frame(size_t open) {
  frames_.push_back({items_.size(), branches_.size(), flags_, open});
  repeatable_ = false;
}

void Parser::push_item(uint32_t node) {
  items_.push_back(node);
  repeatable_ = true;
}

void Parser::end_branch() {
  const size_t base = frames_.back().items_base;
  const uint32_t node = make_sequence(NodeKind::Concat, items_, base);
  items_.resize(base);
  branches_.push_back(node);
  repeatable_ = false;
}

uint32_t Parser::finish_frame() {
  end_branch();
  const size_t base = frames_.back().branches_base;
  const uint32_t node = make_sequence(NodeKind::Alt, branches_, base);
  branches_.resize(base);
  frames_.pop_back();
  return node;
}

void Parser::open_group() {
  const size_t open = pos_;
  pos_++;
  if (!at('?')) return push_frame(open);
  pos_++;
  if (eof()) invalid(open, "unclosed group: missing )");
  switch (byte()) {
    case ':':
      pos_++;
      return push_frame(open);
    case '=': unsupported(open, "look-ahead (?=...)");
    case '!': unsupported(open, "negative look-ahead (?!...)");
    case '>': unsupported(open, "atomic group (?>...)");
    case '#': unsupported(open, "inline comment (?#...)");
    case '|': unsupported(open, "branch reset group (?|...)");
    case '(': unsupported(open, "conditional group (?(...)...)");
    case '\'': unsupported(open, "quoted group name (?'name'...)");
    case '&':
    case '+': unsupported(open, "subroutine call");
    case '<':
      if (at(1, '=')) unsupported(open, "look-behind (?<=...)");
      if (at(1, '!')) unsupported(open, "negative look-behind (?<!...)");
      pos_++;
      parse_group_name(open);
      return push_frame(open);
    case 'P':
      if (at(1, '=')) unsupported(open, "named back-reference (?P=name)");
      if (at(1, '>')) unsupported(open, "subroutine call (?P>name)");
      if (!at(1, '<')) invalid(open, "(?P must be followed by <name>");
      pos_ += 2;
      parse_group_name(open);
      return push_frame(open);
    default:
      if (is_digit(byte())) unsupported(open, "subroutine call (?N)");
      return parse_flags(open);
  }
}

void Parser::close_group() {
  if (frames_.size() == 1) invalid(pos_, "unmatched )");
  pos_++;
  const Flags saved = frames_.back().saved;
  const uint32_t node = finish_frame();
  flags_ = saved;
  push_item(node);
}

// Positioned after "(?<" or "(?P<". Names are checked and then forgotten: captures are not reported.
void Parser::parse_group_name(size_t open) {
  const size_t begin = pos_;
  while (!eof() && byte() != '>') {
    const uint8_t b = byte();
    const bool first_ok = is_alpha(b) || b == '_';
    const bool rest_ok = first_ok || is_digit(b) || b == '.' || b == '[' || b == ']';
    if (pos_ == begin ? !first_ok : !rest_ok) invalid(pos_, "invalid character in group name");
    pos_++;
  }
  if (eof()) invalid(open, "unclosed group name: missing >");
  if (pos_ == begin) invalid(open, "empty group name");
  std::string name(pat_.substr(begin, pos_ - begin));
  if (std::find(names_.begin(), names_.end(), name) != names_.end()) {
    invalid(begin, "duplicate group name <" + name + ">");
  }
  names_.push_back(std::move(name));
  pos_++;
}

// Positioned after "(?". Reads "flags)" (which changes the flags until the enclosing group ends)
// or "flags:" (which opens a group with its own flags).
void Parser::parse_flags(size_t open) {
  static constexpr std::string_view kLetters = "imsUx";
  Flags next = flags_;
  bool* const slots[] = {&next.icase, &next.multiline, &next.dotall, &next.swap_greed, &next.verbose};
  bool negate = false;
  bool dangling = false;  // a "-" with no flag after it yet
  uint32_t seen = 0;
  for (;;) {
    if (eof()) invalid(open, "unclosed group: missing )");
    const uint8_t b = byte();
    if (b == ')' || b == ':') break;
    if (b == '-') {
      if (negate) invalid(pos_, "flag group has more than one -");
      negate = true;
      dangling = true;
      pos_++;
      continue;
    }
    if (b == 'u' || b == 'R') unsupported(pos_, std::string("flag ") + static_cast<char>(b));
    const size_t slot = kLetters.find(static_cast<char>(b));
    if (slot == std::string_view::npos) invalid(pos_, "unrecognised flag or group type " + char_text(pos_));
    if ((seen >> slot) & 1u) invalid(pos_, std::string("flag ") + static_cast<char>(b) + " is given twice");
    seen |= 1u << slot;
    *slots[slot] = !negate;
    dangling = false;
    pos_++;
  }
  if (seen == 0 && !dangling) invalid(open, "(? is not followed by a flag or a group type");
  if (dangling) invalid(pos_, "the - in a flag group must be followed by a flag");
  const bool scoped = byte() == ':';
  pos_++;
  if (scoped) push_frame(open);
  flags_ = next;
  repeatable_ = false;
}

// ---- atoms ----------------------------------------------------------------------------------

uint32_t Parser::parse_atom() {
  switch (byte()) {
    case '[': return parse_class();
    case '\\': return parse_escape_atom();
    case '.':
      pos_++;
      return dot();
    case '^':
      pos_++;
      return add_assertion(flags_.multiline ? AssertKind::LineStart : AssertKind::TextStart);
    case '$':
      pos_++;
      return add_assertion(flags_.multiline ? AssertKind::LineEnd : AssertKind::TextEnd);
    default: return literal(next_char());
  }
}

uint32_t Parser::parse_escape_atom() {
  const Escape e = parse_escape(false);
  if (e.kind == Escape::Perl) return add_leaf(NodeKind::Set, perl_set(e.letter));
  if (e.kind == Escape::Assertion) return add_assertion(e.assertion);
  return literal(e.cp);
}

// Positioned at a backslash.
Escape Parser::parse_escape(bool in_class) {
  const size_t offset = pos_;
  pos_++;
  if (eof()) invalid(offset, "pattern ends with a lone backslash");
  const char32_t c = next_char();
  auto lit = [](char32_t cp) { return Escape{Escape::Literal, cp}; };
  auto assertion = [&](AssertKind kind) {
    if (in_class) invalid(offset, "\\" + char_text(offset + 1) + " is not allowed inside a character class");
    return Escape{Escape::Assertion, 0, 0, kind};
  };
  switch (c) {
    case 'd': case 'D': case 'w': case 'W': case 's': case 'S':
      return Escape{Escape::Perl, 0, static_cast<char>(c)};
    case 'n': return lit('\n');
    case 'r': return lit('\r');
    case 't': return lit('\t');
    case 'f': return lit('\f');
    case 'v': return lit('\v');
    case '0':
      // "\012" is a newline in Perl and NUL, "1", "2" in other dialects. Refusing beats guessing.
      if (!eof() && is_digit(byte())) unsupported(offset, "octal escape (write \\x{..})");
      return lit(0);
    case 'x':
    case 'u': return lit(parse_hex(offset, static_cast<char>(c)));
    case 'A': return assertion(AssertKind::TextStart);
    case 'z': return assertion(AssertKind::TextEnd);
    case 'B': return assertion(AssertKind::NotWordBoundary);
    case 'b': {
      // Rust reads \b{start}, \b{end} and friends as one-sided boundaries; \b{2} is a repetition.
      const size_t after = pos_;
      if (at('{')) {
        pos_++;
        skip_space();
        const bool named = !eof() && (is_alpha(byte()) || byte() == '-');
        pos_ = after;
        if (named) unsupported(offset, "one-sided word boundary \\b{...}");
      }
      return assertion(AssertKind::WordBoundary);
    }
    default: break;
  }
  if (c < 0x80 && !is_digit(static_cast<uint8_t>(c)) && !is_alpha(static_cast<uint8_t>(c))) return lit(c);
  refuse_escape(offset, c);
}

// Say why an escape is refused, naming the construct when it is a known one.
void Parser::refuse_escape(size_t offset, char32_t c) {
  if (c >= '1' && c <= '9') unsupported(offset, "back-reference \\" + char_text(offset + 1));
  switch (c) {
    case 'p':
    case 'P': unsupported(offset, "Unicode property class \\" + char_text(offset + 1) + "{..}");
    case 'k': unsupported(offset, "named back-reference \\k<name>");
    case 'g': unsupported(offset, "back-reference \\g");
    case 'Z': unsupported(offset, "\\Z (write \\z for the end of the text)");
    case 'G': unsupported(offset, "\\G anchor");
    case 'K': unsupported(offset, "\\K match reset");
    case 'Q':
    case 'E': unsupported(offset, "\\Q...\\E quoting");
    default: invalid(offset, "unrecognised escape sequence \\" + char_text(offset + 1));
  }
}

// Positioned after "\x" or "\u". "\xHH" takes exactly two digits; the braced form takes any
// number. Either way the value is a code point, as in Rust: "\xE9" is U+00E9, not the byte E9.
char32_t Parser::parse_hex(size_t offset, char letter) {
  uint32_t value = 0;
  if (at('{')) {
    pos_++;
    size_t digits = 0;
    while (!eof() && hex_value(byte()) >= 0) {
      if (++digits > 8) invalid(offset, "too many digits in a hex escape");
      value = value * 16 + static_cast<uint32_t>(hex_value(byte()));
      pos_++;
    }
    if (digits == 0 || !at('}')) invalid(offset, "malformed hex escape: expected hex digits and a closing }");
    pos_++;
  } else if (letter == 'x') {
    for (int i = 0; i < 2; i++) {
      if (eof() || hex_value(byte()) < 0) invalid(offset, "\\x must be followed by two hex digits or {hex digits}");
      value = value * 16 + static_cast<uint32_t>(hex_value(byte()));
      pos_++;
    }
  } else {
    invalid(offset, "\\u must be followed by {hex digits}");
  }
  if (value > kMaxCodePoint || (value >= 0xD800 && value <= 0xDFFF)) {
    invalid(offset, "hex escape is not a Unicode scalar value");
  }
  return value;
}

// ---- repetition -----------------------------------------------------------------------------

// Positioned at one of * + ? {. Applies it to the item just read.
void Parser::parse_repetition() {
  const size_t offset = pos_;
  if (!repeatable_) {
    if (byte() == '{') {
      invalid(offset, "{ starts a counted repetition and has nothing to repeat; write \\{ for a brace");
    }
    invalid(offset, "repetition operator " + char_text(offset) + " has nothing to repeat");
  }
  uint32_t min = 0;
  uint32_t max = kUnbounded;
  switch (byte()) {
    case '*': pos_++; break;
    case '+': min = 1; pos_++; break;
    case '?': max = 1; pos_++; break;
    default: parse_counted(&min, &max);
  }
  bool greedy = true;
  if (at('?')) {
    greedy = false;
    pos_++;
  } else if (at('+')) {
    unsupported(offset, "possessive quantifier");
  }
  if (flags_.swap_greed) greedy = !greedy;
  items_.back() = make_repeat(items_.back(), min, max, greedy, offset);
}

// Positioned at "{". Only {n}, {n,} and {n,m} are accepted; a brace that is not one of those is
// an error rather than a literal, as in Rust.
void Parser::parse_counted(uint32_t* min, uint32_t* max) {
  const size_t open = pos_;
  auto malformed = [&]() {
    invalid(open, "malformed counted repetition: expected {n}, {n,} or {n,m}; write \\{ for a brace");
  };
  pos_++;
  skip_space();
  if (!parse_decimal(min)) malformed();
  skip_space();
  *max = *min;
  if (at(',')) {
    pos_++;
    skip_space();
    *max = kUnbounded;
    if (!at('}') && !parse_decimal(max)) malformed();
    skip_space();
  }
  if (!at('}')) malformed();
  pos_++;
  if (*max < *min) invalid(open, "counted repetition has a minimum greater than its maximum");
}

bool Parser::parse_decimal(uint32_t* value) {
  if (eof() || !is_digit(byte())) return false;
  uint64_t n = 0;
  while (!eof() && is_digit(byte())) {
    n = std::min<uint64_t>(n * 10 + (byte() - '0'), kMaxRepeatCount);
    pos_++;
  }
  *value = static_cast<uint32_t>(n);
  return true;
}

// ---- bracketed classes ----------------------------------------------------------------------

// Positioned at "[". Case folding widens literals, ranges and POSIX classes but not \d \w \s,
// which stay plain ASCII as the header says; so the two kinds are gathered separately.
uint32_t Parser::parse_class() {
  const size_t open = pos_;
  pos_++;
  skip_space();
  const bool negated = at('^');
  if (negated) pos_++;
  CharSet folded;
  CharSet fixed;
  skip_space();
  while (at('-')) {  // any number of leading dashes are literal
    folded.add('-', '-');
    pos_++;
    skip_space();
  }
  if (folded.ranges.empty() && at(']')) {  // "[]" does not close: a leading ] is literal
    folded.add(']', ']');
    pos_++;
  }
  for (;;) {
    skip_space();
    if (eof()) invalid(open, "unclosed character class: missing ]");
    const uint8_t b = byte();
    if (b == ']') break;
    if (b == '[') {
      parse_posix_class(folded);
    } else if ((b == '&' || b == '~' || b == '-') && at(1, static_cast<char>(b))) {
      unsupported(pos_, std::string("character class set operation ") + static_cast<char>(b) + static_cast<char>(b));
    } else {
      parse_class_item(folded, fixed);
    }
  }
  pos_++;
  if (flags_.icase) fold(folded);
  folded.add(fixed);
  folded.normalise();
  if (negated) folded.negate();
  return set_or_char(std::move(folded));
}

// One member of a class: a character, a range, or \d and friends.
void Parser::parse_class_item(CharSet& folded, CharSet& fixed) {
  const size_t offset = pos_;
  char32_t lo = 0;
  const bool lo_is_char = parse_class_atom(fixed, &lo);
  skip_space();
  // A dash makes a range unless it is the last thing in the class or the start of "--".
  bool range = false;
  if (at('-')) {
    const size_t dash = pos_;
    pos_++;
    skip_space();
    range = !eof() && byte() != ']' && byte() != '-';
    if (!range) pos_ = dash;
  }
  if (!range) {
    if (lo_is_char) folded.add(lo, lo);
    return;
  }
  char32_t hi = 0;
  const bool hi_is_char = parse_class_atom(fixed, &hi);
  if (!lo_is_char || !hi_is_char) invalid(offset, "a class such as \\d cannot be an end of a range");
  if (hi < lo) invalid(offset, "character class range is out of order");
  folded.add(lo, hi);
}

// Reads one character (returns true) or one of \d \w \s and their negations, which goes straight
// into `fixed` (returns false).
bool Parser::parse_class_atom(CharSet& fixed, char32_t* cp) {
  if (!at('\\')) {
    *cp = next_char();
    return true;
  }
  const Escape e = parse_escape(true);
  if (e.kind == Escape::Literal) {
    *cp = e.cp;
    return true;
  }
  fixed.add(ast_.sets[perl_set(e.letter)]);
  return false;
}

// Positioned at a "[" inside a class. Only [:name:] and [:^name:] may follow: Rust would read
// anything else as a nested class, which this engine does not have.
void Parser::parse_posix_class(CharSet& folded) {
  const size_t offset = pos_;
  if (!at(1, ':')) unsupported(offset, "nested character class (write \\[ for a bracket)");
  size_t p = pos_ + 2;
  const bool negated = p < pat_.size() && pat_[p] == '^';
  if (negated) p++;
  const size_t name_begin = p;
  while (p < pat_.size() && is_alpha(static_cast<uint8_t>(pat_[p]))) p++;
  if (pat_.substr(p, 2) != ":]") invalid(offset, "malformed POSIX class: expected [:name:]");
  const std::string_view name = pat_.substr(name_begin, p - name_begin);
  CharSet set;
  if (!named_set(name, false, &set)) invalid(offset, "unknown POSIX class [:" + std::string(name) + ":]");
  if (negated) {
    // Fold before negating, as for a negated bracket: (?i)[[:^upper:]] must not match "a".
    if (flags_.icase) fold(set);
    set.negate();
  }
  folded.add(set);
  pos_ = p + 2;
}

// ---- whole patterns -------------------------------------------------------------------------

uint32_t Parser::parse_pattern() {
  push_frame(0);
  for (;;) {
    skip_space();
    if (eof()) break;
    switch (byte()) {
      case '(': open_group(); break;
      case ')': close_group(); break;
      case '|':
        pos_++;
        end_branch();
        break;
      case '*': case '+': case '?': case '{':
        parse_repetition();
        break;
      default: push_item(parse_atom());
    }
  }
  if (frames_.size() > 1) invalid(frames_.back().open, "unclosed group: missing )");
  return finish_frame();
}

// RCE_RX_LITERAL: every character stands for itself.
uint32_t Parser::parse_plain_text() {
  while (!eof()) items_.push_back(literal(next_char()));
  return make_sequence(NodeKind::Concat, items_, 0);
}

// RCE_RX_WORD: \b(?:pattern)\b.
uint32_t Parser::wrap_in_word_boundaries(uint32_t root) {
  std::vector<uint32_t> parts = {add_assertion(AssertKind::WordBoundary), root,
                                 add_assertion(AssertKind::WordBoundary)};
  return make_sequence(NodeKind::Concat, parts, 0);
}

}  // namespace

Ast parse(std::string_view pattern, uint32_t flags) {
  if (pattern.size() > kMaxPatternBytes) {
    fail(RCE_E_LIMIT, kMaxPatternBytes, "pattern is longer than " + std::to_string(kMaxPatternBytes) + " bytes");
  }
  Ast ast;
  Parser parser(pattern, flags, ast);
  parser.check_utf8();
  uint32_t root = (flags & RCE_RX_LITERAL) != 0 ? parser.parse_plain_text() : parser.parse_pattern();
  if ((flags & RCE_RX_WORD) != 0) root = parser.wrap_in_word_boundaries(root);
  ast.root = root;
  return ast;
}

}  // namespace rce::rx
