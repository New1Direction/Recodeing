// Globs: brace expansion first, then one token list per alternative. Common shapes ("*.rs",
// "**/*.rs", "dir/**", "**/name", plain text) are answered with a comparison or two; everything
// else goes through an iterative matcher that keeps one restart point for the last "*" and one
// for the last "**", so a glob written by a model costs at most path length times glob length.
//
// Where the header leaves a choice open, this file makes it as follows (each has a test):
//   - a class never takes "/", and a backslash escapes inside a class as it does outside;
//   - a reversed range ("[z-a]") has no members; a "}" or "," outside a group and a final lone
//     backslash are plain text;
//   - only exactly "**" filling a whole segment is special; any other run of stars is one "*";
//   - "**" is recognised after braces are expanded, so "{a/,b}**" contains "a/**";
//   - each alternative of a group decides for itself whether it has a "/" (the basename rule),
//     and a leading "./" counts as one;
//   - a byte that is not valid UTF-8 is one character.
//
// Limits: ICASE folds ASCII only. Nothing is normalised, so an "é" stored in decomposed form (macOS
// file names can be) is two characters. Expansion holds every alternative in memory, up to 256
// times the glob's length, and takes time in proportion to that, however the groups are nested
// or lined up.
#include "glob.hpp"

#include "rce_internal.hpp"

#include <cstring>
#include <utility>
#include <vector>

namespace rce {
namespace {

constexpr size_t kMaxAlternatives = 256;
constexpr size_t kNone = static_cast<size_t>(-1);

// A byte that is not valid UTF-8 counts as one character. Giving it a value above the Unicode
// range keeps it distinct from every real character, so "[!a]" matches it and "[\xff]" still
// means that exact byte.
constexpr char32_t kInvalidBase = 0x110000;

uint8_t fold(uint8_t c) noexcept { return c >= 'A' && c <= 'Z' ? static_cast<uint8_t>(c + 32) : c; }

struct Char {
  char32_t cp;
  size_t len;
};

Char char_at(std::string_view s, size_t i) noexcept {
  const auto* p = reinterpret_cast<const uint8_t*>(s.data());
  if (p[i] < 0x80) return {p[i], 1};
  const Decoded d = utf8_decode(p + i, p + s.size());
  return {d.valid ? d.cp : kInvalidBase + p[i], d.len};
}

// The members of one "[...]". ASCII is a bitmap because almost every class is ASCII.
struct ClassSet {
  uint64_t ascii[2] = {0, 0};
  std::vector<std::pair<char32_t, char32_t>> wide;  // inclusive ranges at or above 0x80
  bool negated = false;

  void set(char32_t c) noexcept { ascii[c >> 6] |= uint64_t{1} << (c & 63); }

  void add(char32_t lo, char32_t hi, bool icase) {
    for (char32_t c = lo; c <= hi && c < 0x80; c++) {
      set(c);
      if (!icase) continue;
      if (c >= 'a' && c <= 'z') set(c - 32);
      if (c >= 'A' && c <= 'Z') set(c + 32);
    }
    if (hi >= 0x80) wide.emplace_back(lo < 0x80 ? char32_t{0x80} : lo, hi);
  }

  bool matches(char32_t c) const noexcept {
    bool in = false;
    if (c < 0x80) {
      in = ((ascii[c >> 6] >> (c & 63)) & 1) != 0;
    } else {
      for (const auto& range : wide) in = in || (c >= range.first && c <= range.second);
    }
    return in != negated;
  }
};

enum class Op : uint8_t {
  Literal,   // bytes [at, at + len) of Alt::text; may contain "/"
  Any,       // "?"
  Star,      // "*"
  Class,     // classes[at]
  DeepDirs,  // "**/": nothing, or any text that ends with "/"
  DeepRest,  // a final "**": the rest of the path
};

struct Token {
  Op op;
  size_t at = 0;
  size_t len = 0;
};

// What an alternative boils down to. Everything but General has at most one literal, so that
// literal is the whole of Alt::text.
enum class Shape : uint8_t {
  General,
  Exact,       // plain text
  Suffix,      // "*.rs"
  DeepSuffix,  // "**/*.rs"
  Prefix,      // "dir/**"
  DeepName,    // "**/name"
};

struct Alt {
  std::string text;  // literal bytes, lower-cased under ICASE
  std::vector<Token> tokens;
  std::vector<ClassSet> classes;
  Shape shape = Shape::General;
  bool anchored = false;  // written with a "/": compared with the whole path, not the basename
};

}  // namespace

struct Glob::Impl {
  std::vector<Alt> alts;
  bool icase = false;
  bool has_separator = false;
};

namespace {

// ---- brace expansion ------------------------------------------------------------------------

// Index of the "]" that closes the class opened at `open`, or kNone.
size_t class_end(std::string_view p, size_t open) noexcept {
  size_t i = open + 1;
  if (i < p.size() && (p[i] == '!' || p[i] == '^')) i++;
  if (i < p.size() && p[i] == ']') i++;  // a "]" in first place is a member, not the end
  for (; i < p.size(); i++) {
    if (p[i] == '\\') {
      i++;
    } else if (p[i] == ']') {
      return i;
    }
  }
  return kNone;
}

using Strings = std::vector<std::string>;

void append_all(Strings& set, std::string_view chunk) {
  for (auto& s : set) s += chunk;
}

void move_all(Strings& from, Strings* to) {
  for (auto& s : from) to->push_back(std::move(s));
}

rce_status malformed(const char* message, rce_status status, std::string* error) {
  if (error != nullptr) *error = message;
  return status;
}

rce_status too_many(std::string* error) {
  return malformed("glob expands to more than 256 alternatives", RCE_E_LIMIT, error);
}

// Does `c` end a run of plain bytes during brace expansion?
bool ends_plain_run(char c, bool in_group) noexcept {
  return c == '\\' || c == '[' || c == '{' || (in_group && (c == ',' || c == '}'));
}

// Length of the run starting at `i` that brace expansion copies untouched: an escape pair, a whole
// class, or plain bytes up to the next character that could matter. 0 means an unclosed "[".
size_t verbatim_len(std::string_view p, size_t i, bool in_group) noexcept {
  if (p[i] == '\\') return i + 1 < p.size() ? 2 : 1;
  if (p[i] == '[') {
    const size_t end = class_end(p, i);
    return end == kNone ? 0 : end - i + 1;
  }
  size_t j = i + 1;
  while (j < p.size() && !ends_plain_run(p[j], in_group)) j++;
  return j - i;
}

// Expansion takes two passes over the glob. The first only counts: it checks that classes and
// groups are closed and that the glob stays within kMaxAlternatives, and notes which groups have
// a comma. The second builds the strings. Knowing the answer first is what keeps the second
// linear: it never builds a string that is thrown away, a group without a comma costs nothing,
// and no string is copied to put a prefix in front of it. Building while counting took time
// quadratic in the number of groups, which a glob of a few hundred kilobytes turned into minutes.
// Both passes keep their own stacks: nesting depth comes from the caller and must not become call
// depth.

// One "{" that has not been closed yet, while counting.
struct Tally {
  size_t ordinal = 0;    // which "{" of the glob this is, counting from 0
  uint32_t done = 0;     // what the alternatives that have ended expand to
  uint32_t current = 1;  // what the alternative being read expands to so far
};

// The first pass. has_comma receives one entry per "{", in the order they appear.
rce_status survey_braces(std::string_view p, std::vector<bool>* has_comma, std::string* error) {
  std::vector<Tally> open(1);  // open[0] stands for the glob outside every group
  for (size_t i = 0; i < p.size();) {
    const char c = p[i];
    const bool in_group = open.size() > 1;
    if (c == '{') {
      open.push_back(Tally{has_comma->size(), 0, 1});
      has_comma->push_back(false);
      i++;
    } else if (in_group && (c == ',' || c == '}')) {
      Tally& group = open.back();
      if (group.done + group.current > kMaxAlternatives) return too_many(error);
      group.done += group.current;
      group.current = 1;
      if (c == ',') {
        (*has_comma)[group.ordinal] = true;
      } else {
        const uint32_t count = group.done;
        open.pop_back();
        if (open.back().current * count > kMaxAlternatives) return too_many(error);
        open.back().current *= count;
      }
      i++;
    } else {
      const size_t len = verbatim_len(p, i, in_group);
      if (len == 0) return malformed("unclosed '[' in glob", RCE_E_INVAL, error);
      i += len;
    }
  }
  if (open.size() > 1) return malformed("unclosed '{' in glob", RCE_E_INVAL, error);
  return RCE_OK;
}

// A group with a comma, while its strings are being built.
struct Group {
  Strings prefix;  // what stood before the "{": every alternative starts as a copy of it
  Strings done;    // the alternatives that have ended, each with its prefix in front
};

// The second pass, for a glob that survey_braces accepted. Classes and escapes are copied as
// they are, for the tokeniser to read.
Strings expand_surveyed(std::string_view p, const std::vector<bool>& has_comma) {
  std::vector<Group> groups;  // the open groups that have a comma
  std::vector<bool> open;     // every open group: does it have a comma?
  Strings cur(1);
  size_t ordinal = 0;
  for (size_t i = 0; i < p.size();) {
    const char c = p[i];
    const bool in_group = !open.empty();
    if (c == '{') {
      open.push_back(has_comma[ordinal++]);
      if (open.back()) groups.push_back(Group{cur, {}});
      i++;
    } else if (in_group && c == ',') {
      // A comma belongs to the innermost open group, which is therefore the last one in `groups`.
      move_all(cur, &groups.back().done);
      cur = groups.back().prefix;
      i++;
    } else if (in_group && c == '}') {
      if (open.back()) {
        move_all(cur, &groups.back().done);
        cur = std::move(groups.back().done);
        groups.pop_back();
      }
      open.pop_back();
      i++;
    } else {
      const size_t len = verbatim_len(p, i, in_group);
      append_all(cur, p.substr(i, len));
      i += len;
    }
  }
  return cur;
}

// Expand "{a,b}" groups into the list of plain globs they stand for.
rce_status expand_braces(std::string_view p, Strings* out, std::string* error) {
  std::vector<bool> has_comma;
  const rce_status status = survey_braces(p, &has_comma, error);
  if (status != RCE_OK) return status;
  *out = expand_surveyed(p, has_comma);
  return RCE_OK;
}

// ---- tokeniser ------------------------------------------------------------------------------

void push_literal(Alt& alt, char byte, bool icase) {
  if (byte == '/') alt.anchored = true;
  const char stored = icase ? static_cast<char>(fold(static_cast<uint8_t>(byte))) : byte;
  if (alt.tokens.empty() || alt.tokens.back().op != Op::Literal) {
    alt.tokens.push_back(Token{Op::Literal, alt.text.size(), 0});
  }
  alt.text.push_back(stored);
  alt.tokens.back().len++;
}

bool last_is(const Alt& alt, Op op) noexcept { return !alt.tokens.empty() && alt.tokens.back().op == op; }

// Is the next token the first thing in a path segment?
bool at_segment_start(const Alt& alt) noexcept {
  if (alt.tokens.empty() || last_is(alt, Op::DeepDirs)) return true;
  return last_is(alt, Op::Literal) && alt.text.back() == '/';
}

// Bytes taken by a "/" at `i`, written plainly or escaped; 0 when there is none.
size_t slash_len(std::string_view p, size_t i) noexcept {
  if (i < p.size() && p[i] == '/') return 1;
  if (i + 1 < p.size() && p[i] == '\\' && p[i + 1] == '/') return 2;
  return 0;
}

// Read a run of "*" starting at `i`. Exactly two that fill a whole segment are "**"; any other
// run is one "*", because a star already matches whatever several would.
size_t read_stars(std::string_view p, size_t i, Alt& alt) {
  size_t end = i;
  while (end < p.size() && p[end] == '*') end++;
  const size_t slash = slash_len(p, end);
  const bool whole_segment = end - i == 2 && at_segment_start(alt) && (end == p.size() || slash != 0);
  if (!whole_segment) {
    if (!last_is(alt, Op::Star)) alt.tokens.push_back(Token{Op::Star});
    return end;
  }
  if (end == p.size()) {
    alt.tokens.push_back(Token{Op::DeepRest});
    return end;
  }
  alt.anchored = true;
  if (!last_is(alt, Op::DeepDirs)) alt.tokens.push_back(Token{Op::DeepDirs});
  return end + slash;
}

// One class member starting at `*i`; a backslash makes the next character literal.
char32_t read_member(std::string_view p, size_t* i, size_t end) noexcept {
  if (p[*i] == '\\' && *i + 1 < end) (*i)++;
  const Char c = char_at(p, *i);
  *i += c.len;
  return c.cp;
}

// Read the class opened at `i` (brace expansion has already checked that it is closed). Returns
// the index after its "]".
size_t read_class(std::string_view p, size_t i, bool icase, Alt& alt) {
  const size_t end = class_end(p, i);
  ClassSet set;
  size_t j = i + 1;
  if (p[j] == '!' || p[j] == '^') {
    set.negated = true;
    j++;
  }
  while (j < end) {
    const char32_t lo = read_member(p, &j, end);
    char32_t hi = lo;
    // "a-z" is a range; a "-" in last place is a member.
    if (j + 1 < end && p[j] == '-') {
      j++;
      hi = read_member(p, &j, end);
    }
    if (lo <= hi) set.add(lo, hi, icase);  // a reversed range has no members
  }
  alt.tokens.push_back(Token{Op::Class, alt.classes.size(), 0});
  alt.classes.push_back(std::move(set));
  return end + 1;
}

bool literal_has_slash(const Alt& alt) noexcept { return alt.text.find('/') != std::string::npos; }

// Can the text after a "*" be found by comparing the end of the path? Not when it has a "/", and
// not when it starts with a UTF-8 continuation byte: those bytes also end a longer character, and
// a star stops between characters, never inside one. The general matcher knows where they are.
bool is_plain_suffix(const Alt& alt) noexcept {
  return !literal_has_slash(alt) && (static_cast<uint8_t>(alt.text.front()) & 0xC0) != 0x80;
}

Shape classify(const Alt& alt) noexcept {
  const auto& t = alt.tokens;
  const auto is = [&t](size_t i, Op op) { return t[i].op == op; };
  if (t.empty()) return Shape::Exact;
  if (t.size() == 1 && is(0, Op::Literal)) return Shape::Exact;
  if (t.size() == 2 && is(0, Op::Star) && is(1, Op::Literal) && is_plain_suffix(alt)) return Shape::Suffix;
  if (t.size() == 2 && is(0, Op::Literal) && is(1, Op::DeepRest)) return Shape::Prefix;
  if (t.size() == 2 && is(0, Op::DeepDirs) && is(1, Op::Literal)) return Shape::DeepName;
  if (t.size() == 3 && is(0, Op::DeepDirs) && is(1, Op::Star) && is(2, Op::Literal) && is_plain_suffix(alt)) {
    return Shape::DeepSuffix;
  }
  return Shape::General;
}

// Turn one brace-free glob into tokens.
void tokenise(std::string_view p, bool icase, Alt& alt) {
  size_t i = 0;
  // "./x" means x at the top, so it stays tied to the whole path once the "./" is gone.
  while (p.substr(i).starts_with("./")) {
    alt.anchored = true;
    i += 2;
  }
  while (i < p.size()) {
    if (p[i] == '*') {
      i = read_stars(p, i, alt);
    } else if (p[i] == '?') {
      alt.tokens.push_back(Token{Op::Any});
      i++;
    } else if (p[i] == '[') {
      i = read_class(p, i, icase, alt);
    } else {
      if (p[i] == '\\' && i + 1 < p.size()) i++;  // a final lone backslash stands for itself
      push_literal(alt, p[i], icase);
      i++;
    }
  }
  alt.shape = classify(alt);
}

rce_status compile_into(std::string_view pattern, uint32_t flags, Glob::Impl& impl, std::string* error) {
  if ((flags & ~RCE_GLOB_ICASE) != 0) {
    if (error != nullptr) *error = "unknown glob flag";
    return RCE_E_INVAL;
  }
  Strings expanded;
  const rce_status status = expand_braces(pattern, &expanded, error);
  if (status != RCE_OK) return status;
  impl.icase = (flags & RCE_GLOB_ICASE) != 0;
  impl.alts.resize(expanded.size());
  for (size_t i = 0; i < expanded.size(); i++) {
    tokenise(expanded[i], impl.icase, impl.alts[i]);
    impl.has_separator = impl.has_separator || impl.alts[i].anchored;
  }
  return RCE_OK;
}

// ---- matching -------------------------------------------------------------------------------

// Compare path bytes with stored literal bytes (already lower-cased under ICASE).
bool same(const char* path, const char* lit, size_t n, bool icase) noexcept {
  if (!icase) return n == 0 || std::memcmp(path, lit, n) == 0;
  for (size_t i = 0; i < n; i++) {
    if (fold(static_cast<uint8_t>(path[i])) != static_cast<uint8_t>(lit[i])) return false;
  }
  return true;
}

bool ends_with(std::string_view s, const std::string& lit, bool icase) noexcept {
  return s.size() >= lit.size() && same(s.data() + s.size() - lit.size(), lit.data(), lit.size(), icase);
}

// Bytes of `s` at `si` taken by a token that matches exactly one thing, or 0 when it does not match.
size_t consume(const Alt& alt, const Token& tok, std::string_view s, size_t si, bool icase) noexcept {
  if (tok.op == Op::Literal) {
    const bool fits = s.size() - si >= tok.len;
    return fits && same(s.data() + si, alt.text.data() + tok.at, tok.len, icase) ? tok.len : 0;
  }
  if (si == s.size() || s[si] == '/') return 0;
  const Char c = char_at(s, si);
  if (tok.op == Op::Class && !alt.classes[tok.at].matches(c.cp)) return 0;
  return c.len;
}

// The general matcher. No recursion: when the tokens stop fitting, the most recent "*" takes one
// more character and matching resumes after it; when that star can take no more (it never
// crosses "/"), the most recent "**/" moves on to the next directory. Earlier restart points are
// not kept, and need not be: whatever follows a "*" inside one segment, or a "**/" across
// segments, fits at its first possible place whenever it fits at all.
bool match_tokens(const Alt& alt, std::string_view s, bool icase) noexcept {
  const size_t count = alt.tokens.size();
  size_t ti = 0, si = 0;
  size_t star_ti = kNone, star_si = 0;
  size_t deep_ti = kNone, deep_si = 0;
  for (;;) {
    if (ti == count) {
      if (si == s.size()) return true;
    } else if (alt.tokens[ti].op == Op::DeepRest) {
      return true;
    } else if (alt.tokens[ti].op == Op::Star) {
      star_ti = ++ti;
      star_si = si;
      continue;
    } else if (alt.tokens[ti].op == Op::DeepDirs) {
      deep_ti = ++ti;
      deep_si = si;
      star_ti = kNone;
      continue;
    } else if (const size_t used = consume(alt, alt.tokens[ti], s, si, icase); used != 0) {
      si += used;
      ti++;
      continue;
    }
    if (star_ti != kNone && star_si < s.size() && s[star_si] != '/') {
      // Whole characters, so a later "?" can never start in the middle of one.
      star_si += char_at(s, star_si).len;
      ti = star_ti;
      si = star_si;
      continue;
    }
    if (deep_ti == kNone) return false;
    const size_t slash = s.find('/', deep_si);
    if (slash == std::string_view::npos) return false;
    deep_si = slash + 1;
    ti = deep_ti;
    si = deep_si;
    star_ti = kNone;
  }
}

std::string_view basename_of(std::string_view path) noexcept {
  const size_t slash = path.rfind('/');
  return slash == std::string_view::npos ? path : path.substr(slash + 1);
}

// Match one alternative against the whole of `s`.
bool match_alt(const Alt& alt, std::string_view s, bool icase) noexcept {
  const std::string& lit = alt.text;
  switch (alt.shape) {
    case Shape::Exact:
      return s.size() == lit.size() && same(s.data(), lit.data(), lit.size(), icase);
    case Shape::Suffix:
      return ends_with(s, lit, icase) && s.find('/') == std::string_view::npos;
    case Shape::DeepSuffix:
      return ends_with(basename_of(s), lit, icase);
    case Shape::Prefix:
      return s.size() >= lit.size() && same(s.data(), lit.data(), lit.size(), icase);
    case Shape::DeepName:
      return ends_with(s, lit, icase) && (s.size() == lit.size() || s[s.size() - lit.size() - 1] == '/');
    case Shape::General:
      break;
  }
  return match_tokens(alt, s, icase);
}

std::string_view without_dot_slash(std::string_view path) noexcept {
  while (path.starts_with("./")) path.remove_prefix(2);
  return path;
}

bool match_user_rule(const Glob::Impl& impl, std::string_view path) noexcept {
  path = without_dot_slash(path);
  const std::string_view name = basename_of(path);
  for (const Alt& alt : impl.alts) {
    if (match_alt(alt, alt.anchored ? path : name, impl.icase)) return true;
  }
  return false;
}

bool match_any(const Glob::Impl& impl, std::string_view s) noexcept {
  for (const Alt& alt : impl.alts) {
    if (match_alt(alt, s, impl.icase)) return true;
  }
  return false;
}

}  // namespace

Glob::Glob() = default;
Glob::~Glob() = default;
Glob::Glob(Glob&&) noexcept = default;
Glob& Glob::operator=(Glob&&) noexcept = default;

bool Glob::compile(std::string_view pattern, uint32_t flags, Glob* out, std::string* error) {
  if (out == nullptr) {
    if (error != nullptr) *error = "no place to put the compiled glob";
    return false;
  }
  auto impl = std::make_unique<Impl>();
  if (compile_into(pattern, flags, *impl, error) != RCE_OK) return false;
  out->impl_ = std::move(impl);
  return true;
}

bool Glob::matches(std::string_view path) const { return impl_ != nullptr && match_user_rule(*impl_, path); }

bool Glob::matches_path(std::string_view path) const {
  return impl_ != nullptr && match_any(*impl_, without_dot_slash(path));
}

bool Glob::matches_name(std::string_view name) const { return impl_ != nullptr && match_any(*impl_, name); }

bool Glob::has_separator() const noexcept { return impl_ != nullptr && impl_->has_separator; }

}  // namespace rce

struct rce_glob {
  rce::Glob::Impl impl;
};

extern "C" rce_status rce_glob_new(const char* glob, size_t glob_len, uint32_t flags, rce_glob** out, rce_buf* err) {
  if (out == nullptr) {
    rce::set_err(err, "out is NULL");
    return RCE_E_INVAL;
  }
  *out = nullptr;
  if (glob == nullptr && glob_len != 0) {
    rce::set_err(err, "glob is NULL but its length is not 0");
    return RCE_E_INVAL;
  }
  return rce::guard(err, [&]() -> rce_status {
    auto handle = std::make_unique<rce_glob>();
    std::string message;
    const rce_status status = rce::compile_into(
        glob_len == 0 ? std::string_view() : std::string_view(glob, glob_len), flags, handle->impl, &message);
    if (status != RCE_OK) {
      rce::set_err(err, message);
      return status;
    }
    *out = handle.release();
    return RCE_OK;
  });
}

extern "C" int32_t rce_glob_test(const rce_glob* glob, const char* path, size_t path_len) {
  if (glob == nullptr || (path == nullptr && path_len != 0)) return RCE_E_INVAL;
  return rce::guard(nullptr, [&]() -> rce_status {
    const std::string_view subject = path_len == 0 ? std::string_view() : std::string_view(path, path_len);
    return rce::match_user_rule(glob->impl, subject) ? 1 : 0;
  });
}

extern "C" void rce_glob_free(rce_glob* glob) { delete glob; }

extern "C" int32_t rce_glob_match(const char* glob, size_t glob_len, const char* path, size_t path_len,
                                  uint32_t flags) {
  return rce::guard(nullptr, [&]() -> rce_status {
    if ((glob == nullptr && glob_len != 0) || (path == nullptr && path_len != 0)) return RCE_E_INVAL;
    rce::Glob::Impl impl;
    const rce_status status =
        rce::compile_into(glob_len == 0 ? std::string_view() : std::string_view(glob, glob_len), flags, impl, nullptr);
    if (status != RCE_OK) return status;
    const std::string_view subject = path_len == 0 ? std::string_view() : std::string_view(path, path_len);
    return rce::match_user_rule(impl, subject) ? 1 : 0;
  });
}
