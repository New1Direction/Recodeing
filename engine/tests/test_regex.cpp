// Tests for the regex engine: every piece of documented syntax, the matching rules (leftmost
// first, greedy and lazy, anchors, word boundaries, UTF-8, invalid bytes), every documented
// error, the limits, the prefilter facts, and the C entry points.
//
// Where a pattern is in the common subset with Rust's `regex` crate the expected ranges are what
// that crate reports. The engine was also run against it on millions of generated patterns; the
// disagreements that turned up are kept in test_found_by_fuzzer (two of them are the crate's
// doing and stay disagreements) and a sample of the agreeing cases in test_oracle_sample.
#include "check.hpp"
#include "recode_engine.h"
#include "regex.hpp"

#include <cctype>
#include <cstdint>
#include <cstring>
#include <ctime>
#include <string>
#include <string_view>
#include <thread>
#include <vector>

using namespace std::string_view_literals;

namespace {

constexpr uint32_t I = RCE_RX_ICASE;
constexpr uint32_t M = RCE_RX_MULTILINE;
constexpr uint32_t S = RCE_RX_DOTALL;
constexpr uint32_t L = RCE_RX_LITERAL;
constexpr uint32_t W = RCE_RX_WORD;

constexpr int NO = -1;  // "no match" in the tables

struct Case {
  std::string_view pattern;
  uint32_t flags;
  std::string_view hay;
  size_t start;
  int from;  // NO, or the expected half-open range [from, to)
  int to;
};

// Bytes as they would be written in a C string, so that a failure can be read and pasted.
std::string show(std::string_view bytes) {
  static const char hex[] = "0123456789abcdef";
  std::string out;
  for (const char ch : bytes) {
    const auto b = static_cast<unsigned char>(ch);
    if (b == '\n') {
      out += "\\n";
    } else if (b >= 0x20 && b < 0x7F) {
      out.push_back(ch);
    } else {
      out += "\\x";
      out.push_back(hex[b >> 4]);
      out.push_back(hex[b & 15]);
    }
  }
  return out;
}

std::string range_text(bool found, size_t from, size_t to) {
  return found ? "[" + std::to_string(from) + "," + std::to_string(to) + ")" : std::string("no match");
}

void fail_case(const char* table, const Case& c, const std::string& what) {
  check_failures++;
  std::fprintf(stderr, "FAIL %s: /%s/ flags=%u on \"%s\" from %zu: %s\n", table, show(c.pattern).c_str(), c.flags,
               show(c.hay).c_str(), c.start, what.c_str());
}

// The same search through the C ABI, which must agree with the C++ class.
void check_c_abi(const char* table, const Case& c, bool found, size_t from, size_t to) {
  rce_regex* regex = nullptr;
  rce_buf err{};
  const rce_status status = rce_regex_new(c.pattern.data(), c.pattern.size(), c.flags, &regex, &err);
  if (status != RCE_OK || regex == nullptr) {
    fail_case(table, c, "rce_regex_new failed");
    rce_buf_free(&err);
    return;
  }
  size_t c_from = 0;
  size_t c_to = 0;
  const int32_t rc = rce_regex_find(regex, reinterpret_cast<const uint8_t*>(c.hay.data()), c.hay.size(), c.start,
                                    &c_from, &c_to);
  if (rc != (found ? 1 : 0) || (found && (c_from != from || c_to != to))) {
    fail_case(table, c, "rce_regex_find gives " + range_text(rc == 1, c_from, c_to) + ", Regex::find gives " +
                            range_text(found, from, to));
  }
  rce_regex_free(regex);
  rce_buf_free(&err);
}

void run_case(const char* table, const Case& c) {
  check_count++;
  rce_status status = RCE_OK;
  std::string error;
  const auto regex = rce::Regex::compile(c.pattern, c.flags, &status, &error);
  if (!regex) return fail_case(table, c, "does not compile: " + error);
  size_t from = 0;
  size_t to = 0;
  const bool found = regex->find(c.hay, c.start, &from, &to);
  const bool want = c.from != NO;
  if (found != want || (found && (from != static_cast<size_t>(c.from) || to != static_cast<size_t>(c.to)))) {
    return fail_case(table, c, "expected " + range_text(want, static_cast<size_t>(c.from), static_cast<size_t>(c.to)) +
                                   ", got " + range_text(found, from, to));
  }
  check_c_abi(table, c, found, from, to);
}

template <size_t N>
void run_table(const char* table, const Case (&cases)[N]) {
  for (const Case& c : cases) run_case(table, c);
}

std::unique_ptr<rce::Regex> must_compile(std::string_view pattern, uint32_t flags = 0) {
  rce_status status = RCE_OK;
  std::string error;
  auto regex = rce::Regex::compile(pattern, flags, &status, &error);
  check_count++;
  if (!regex) {
    check_failures++;
    std::fprintf(stderr, "FAIL /%s/ flags=%u does not compile: %s\n", show(pattern).c_str(), flags, error.c_str());
  }
  return regex;
}

std::string repeat(std::string_view piece, size_t times) {
  std::string out;
  out.reserve(piece.size() * times);
  for (size_t i = 0; i < times; i++) out += piece;
  return out;
}

// ---- syntax -----------------------------------------------------------------------------------

void test_literals_and_escapes() {
  static const Case cases[] = {
      {"abc", 0, "xabcx", 0, 1, 4},
      {"", 0, "abc", 0, 0, 0},
      {"", 0, "", 0, 0, 0},
      {"abc", 0, "ab", 0, NO, 0},
      {R"(a\.c)", 0, "abc a.c", 0, 4, 7},
      {R"(\n)", 0, "a\nb", 0, 1, 2},
      {R"(\r\t\f\v)", 0, "x\r\t\f\v", 0, 1, 5},
      {R"(a\0b)", 0, "xa\0b"sv, 0, 1, 4},
      {"a\0b"sv, 0, "xa\0b"sv, 0, 1, 4},  // a raw NUL in the pattern is a literal too
      {R"(\x41\x7a)", 0, "xAz", 0, 1, 3},
      {R"(\x{41})", 0, "xA", 0, 1, 2},
      {R"(\x{000041})", 0, "xA", 0, 1, 2},
      {R"(\u{41})", 0, "xA", 0, 1, 2},
      {R"(\x{1F600})", 0, "a😀", 0, 1, 5},
      {R"(\u{e9})", 0, "café", 0, 3, 5},
      // \xHH names a code point, as in Rust: \xe9 is U+00E9, two bytes in the haystack.
      {R"(\xe9)", 0, "café", 0, 3, 5},
      {R"(\xe9)", 0, "caf\xe9"sv, 0, NO, 0},
      {R"(\*\+\?\(\)\[\]\{\}\|\^\$\.\\)", 0, R"(=*+?()[]{}|^$.\)", 0, 1, 15},
      {R"(\-\_\ \#\/\"\'\,\:\;\=\!\@\%\&\~\`)", 0, R"(x-_ #/"',:;=!@%&~`)", 0, 1, 18},
      // Unlike Rust, where \< and \> are word-start and word-end, a backslash before any
      // punctuation gives that character.
      {R"(Vec\<u8\>)", 0, "a Vec<u8>", 0, 2, 9},
      {"a]b}c", 0, "xa]b}c", 0, 1, 6},  // a lone ] or } is a literal
      {"héllo", 0, "say héllo", 0, 4, 10},
      {"a\nb", 0, "xa\nb", 0, 1, 4},
      {"日本", 0, "こんにちは日本語", 0, 15, 21},
  };
  run_table("literals", cases);
}

void test_dot() {
  static const Case cases[] = {
      {"a.c", 0, "a\nc abc", 0, 4, 7},
      {"a.c", S, "a\nc abc", 0, 0, 3},
      {".", 0, "\n", 0, NO, 0},
      {"(?s).", 0, "\n", 0, 0, 1},
      {".+", 0, "ab\ncd", 0, 0, 2},
      {".+", S, "ab\ncd", 0, 0, 5},
      {".", 0, "é", 0, 0, 2},
      {"...", 0, "a😀b", 0, 0, 6},
      {".", 0, "\r", 0, 0, 1},  // only \n ends a line
      {"a.b", 0, "a\0b"sv, 0, 0, 3},
  };
  run_table("dot", cases);
}

void test_classes() {
  static const Case cases[] = {
      {"[abc]+", 0, "xxcabx", 0, 2, 5},
      {"[a-c]+", 0, "zabcd", 0, 1, 4},
      {"[^a-c]+", 0, "abxyzc", 0, 2, 5},
      {"[^a]", 0, "a\n", 0, 1, 2},  // a negated class matches a newline
      {"[a-cx-z0]+", 0, "-b0y-", 0, 1, 4},
      {"[a-a]+", 0, "baab", 0, 1, 3},
      // Where ] and - are literal.
      {"[]a]+", 0, "]ab]", 0, 0, 2},
      {"[^]a]+", 0, "]ab]", 0, 2, 3},
      {"[a-]+", 0, "x-a-", 0, 1, 4},
      {"[-a]+", 0, "x-a-", 0, 1, 4},
      {"[--]+", 0, "a--b", 0, 1, 3},
      {"[^-a]+", 0, "-ab-", 0, 2, 3},
      {R"([a\-z]+)", 0, "xa-zb", 0, 1, 4},
      {"[a-c-e]+", 0, "b-e-d", 0, 0, 4},
      {R"([\]]+)", 0, "a]]", 0, 1, 3},
      {R"([\\]+)", 0, R"(a\\)", 0, 1, 3},
      {R"([\^a]+)", 0, "b^a", 0, 1, 3},
      {"[a^]+", 0, "b^a", 0, 1, 3},
      {"[.*+?()|{}$]+", 0, "x.*+?()|{}$y", 0, 1, 11},
      {"[a&]+", 0, "x&a&y", 0, 1, 4},  // a single & or ~ is a literal
      {"[a~]+", 0, "x~a~y", 0, 1, 4},
      // Escapes and \d \w \s inside brackets.
      {R"([\n\t]+)", 0, "a\n\tb", 0, 1, 3},
      {R"([\x41-\x43]+)", 0, "ABCD", 0, 0, 3},
      {R"([\u{1F600}-\u{1F64F}])", 0, "x😀", 0, 1, 5},
      {R"([\d\s]+)", 0, "a1 2\tb", 0, 1, 5},
      {R"([\w.]+)", 0, "<a_1.b>", 0, 1, 6},
      {R"([^\d]+)", 0, "12ab34", 0, 2, 4},
      {R"([\D]+)", 0, "12ab34", 0, 2, 4},
      {R"([^\D]+)", 0, "ab12", 0, 2, 4},
      {R"([\W]+)", 0, "a!? b", 0, 1, 4},
      {R"([^\W\d]+)", 0, "12ab_3", 0, 2, 5},
      {R"([\d-]+)", 0, "a1-2b", 0, 1, 4},  // a dash after a class escape is a literal
      // POSIX classes, alone and mixed.
      {"[[:alpha:]]+", 0, "12abC3", 0, 2, 5},
      {"[[:^alpha:]]+", 0, "ab12!c", 0, 2, 5},
      {"[[:digit:][:upper:]]+", 0, "aB1c", 0, 1, 3},
      {"[^[:space:]]+", 0, " ab ", 0, 1, 3},
      {"[[:alpha:]_-]+", 0, "1a_-b2", 0, 1, 5},
      {"[x[:^alpha:]]+", 0, "ax1!b", 0, 1, 4},
      {"[:alpha:]+", 0, "xhal:py", 0, 1, 6},  // without the outer brackets it is an ordinary class
      // Non-ASCII members.
      {"[α-ω]+", 0, "abγδz", 0, 2, 6},
      {"[^α-ω]+", 0, "γabδ", 0, 2, 4},
      {"[é😀]+", 0, "aé😀éb", 0, 1, 9},
      {"[^é]", 0, "éa", 0, 2, 3},
  };
  run_table("classes", cases);
}

int is_blank_char(int c) { return c == ' ' || c == '\t'; }
int is_ascii_char(int) { return 1; }
int is_word_char(int c) { return std::isalnum(c) != 0 || c == '_'; }
int is_alnum_char(int c) { return std::isalnum(c); }
int is_alpha_char(int c) { return std::isalpha(c); }
int is_cntrl_char(int c) { return std::iscntrl(c); }
int is_digit_char(int c) { return std::isdigit(c); }
int is_graph_char(int c) { return std::isgraph(c); }
int is_lower_char(int c) { return std::islower(c); }
int is_print_char(int c) { return std::isprint(c); }
int is_punct_char(int c) { return std::ispunct(c); }
int is_space_char(int c) { return std::isspace(c); }
int is_upper_char(int c) { return std::isupper(c); }
int is_xdigit_char(int c) { return std::isxdigit(c); }

// Every POSIX class and every \d \w \s escape, against the C library's idea of the class, for
// each ASCII character.
void test_class_membership() {
  struct Named {
    const char* pattern;
    int (*member)(int);
    bool negated;
  };
  static const Named named[] = {
      {"[[:alnum:]]", is_alnum_char, false},  {"[[:alpha:]]", is_alpha_char, false},
      {"[[:ascii:]]", is_ascii_char, false},  {"[[:blank:]]", is_blank_char, false},
      {"[[:cntrl:]]", is_cntrl_char, false},  {"[[:digit:]]", is_digit_char, false},
      {"[[:graph:]]", is_graph_char, false},  {"[[:lower:]]", is_lower_char, false},
      {"[[:print:]]", is_print_char, false},  {"[[:punct:]]", is_punct_char, false},
      {"[[:space:]]", is_space_char, false},  {"[[:upper:]]", is_upper_char, false},
      {"[[:word:]]", is_word_char, false},    {"[[:xdigit:]]", is_xdigit_char, false},
      {"[[:^alnum:]]", is_alnum_char, true},  {"[[:^space:]]", is_space_char, true},
      {"[[:^punct:]]", is_punct_char, true},  {"[^[:xdigit:]]", is_xdigit_char, true},
      {R"(\d)", is_digit_char, false},        {R"(\D)", is_digit_char, true},
      {R"(\w)", is_word_char, false},         {R"(\W)", is_word_char, true},
      {R"(\s)", is_space_char, false},        {R"(\S)", is_space_char, true},
      {R"([\d])", is_digit_char, false},      {R"([^\w])", is_word_char, true},
  };
  for (const Named& n : named) {
    const auto regex = must_compile(n.pattern);
    if (!regex) continue;
    int wrong = 0;
    for (int c = 0; c < 128; c++) {
      const char text[1] = {static_cast<char>(c)};
      const bool expected = (n.member(c) != 0) != n.negated;
      if (regex->find(std::string_view(text, 1), 0, nullptr, nullptr) != expected) wrong++;
    }
    CHECK_EQ(wrong, 0);
    // Outside ASCII nothing is a digit, a word character or a space: only the negations match.
    CHECK_EQ(regex->find("é", 0, nullptr, nullptr), n.negated);
    CHECK_EQ(regex->find("\xff", 0, nullptr, nullptr), n.negated);
  }
}

void test_word_boundaries() {
  static const Case cases[] = {
      {R"(\bfoo\b)", 0, "foo", 0, 0, 3},  // both ends of the haystack are boundaries
      {R"(\bfoo\b)", 0, "a foo.", 0, 2, 5},
      {R"(\bfoo\b)", 0, "foobar foo", 0, 7, 10},
      {R"(\bfoo\b)", 0, "xfoo foox", 0, NO, 0},
      {R"(\bfoo\b)", 0, "_foo foo_", 0, NO, 0},  // _ and digits are word characters
      {R"(\b)", 0, "", 0, NO, 0},
      {R"(\B)", 0, "", 0, 0, 0},
      {R"(\b)", 0, " a", 0, 1, 1},
      {R"(\b)", 0, "a", 0, 0, 0},
      {R"(\B)", 0, "a", 0, NO, 0},
      {R"(\B)", 0, "ab", 0, 1, 1},
      {R"(\B)", 0, " a", 0, 0, 0},
      {R"(a\b)", 0, "ab a", 0, 3, 4},
      {R"(\b\w+\b)", 0, "  hello_1 world", 0, 2, 9},
      {R"(\Boo\B)", 0, "foo food", 0, 5, 7},
      // ASCII only: é is not a word character, so there is a boundary between a and é.
      {R"(\b)", 0, "é", 0, NO, 0},
      {R"(\B)", 0, "é", 0, 0, 0},
      {R"(a\b)", 0, "aé", 0, 0, 1},
      {R"(\bé)", 0, "aé", 0, 1, 3},
      {R"(a\b)", 0, "a\xff"sv, 0, 0, 1},
      // Repeating an assertion is allowed and changes nothing.
      {R"(\b{2}a)", 0, "a", 0, 0, 1},
      {R"(\b+a\b*)", 0, " a ", 0, 1, 2},
      // A search that starts mid-text still sees the character before it.
      {R"(\bfoo)", 0, "xfoo foo", 1, 5, 8},
      {R"(\Bfoo)", 0, "xfoo foo", 1, 1, 4},
      {R"(\bb)", 0, "ab", 1, NO, 0},
      {R"(\Bb)", 0, "ab", 1, 1, 2},
      {R"(\bb)", 0, "a b", 2, 2, 3},
      {R"(\b)", 0, "ab", 2, 2, 2},
  };
  run_table("word boundaries", cases);
}

void test_anchors() {
  static const Case cases[] = {
      {"^abc", 0, "abc", 0, 0, 3},
      {"^abc", 0, "xabc", 0, NO, 0},
      {"^abc", 0, "x\nabc", 0, NO, 0},
      {"abc$", 0, "xabc", 0, 1, 4},
      {"abc$", 0, "abc\n", 0, NO, 0},  // without MULTILINE, $ is the very end and nothing else
      {"^$", 0, "", 0, 0, 0},
      {"^$", 0, "a", 0, NO, 0},
      {"^", 0, "abc", 0, 0, 0},
      {"$", 0, "abc", 0, 3, 3},
      {"a^b", 0, "ab", 0, NO, 0},
      {"a$b", 0, "ab", 0, NO, 0},
      {"^*a", 0, "ba", 0, 1, 2},
      // MULTILINE: at line boundaries too.
      {"^b", M, "a\nb", 0, 2, 3},
      {"a$", M, "a\nb", 0, 0, 1},
      {"^$", M, "a\n\nb", 0, 2, 2},
      {"^", M, "a\n", 1, 2, 2},  // an empty last line begins after the final newline
      {"$", M, "a\nb", 0, 1, 1},
      {"b$", M, "a\nb", 0, 2, 3},  // the end of the text ends a line as well
      {"^a$", M, "a", 0, 0, 1},
      {"^$", M, "", 0, 0, 0},
      {"$", M, "ab", 2, 2, 2},
      {"(?m)^b$", 0, "a\nb\nc", 0, 2, 3},
      {"(?m)^\\w+$", 0, "one two\nthree\n", 0, 8, 13},
      {"a$", M, "a\r\nb", 0, NO, 0},  // \r is an ordinary character
      {"a\\r$", M, "a\r\nb", 0, 0, 2},
      // \A and \z ignore MULTILINE.
      {R"(\Aabc)", 0, "abc", 0, 0, 3},
      {R"(\Ab)", M, "a\nb", 0, NO, 0},
      {R"(b\z)", M, "b\na", 0, NO, 0},
      {R"(a\z)", M, "b\na", 0, 2, 3},
      {R"(\A\z)", 0, "", 0, 0, 0},
      {R"((?m)^a\z)", 0, "b\na", 0, 2, 3},
      // Anchors look at the whole haystack, not at the part after `start`.
      {"^b", 0, "ab", 1, NO, 0},
      {R"(\Ab)", 0, "ab", 1, NO, 0},
      {"^b", M, "ab", 1, NO, 0},
      {"^b", M, "a\nb", 2, 2, 3},
      {"b$", 0, "ab", 1, 1, 2},
      {"$", 0, "ab", 2, 2, 2},
      {"^", 0, "ab", 1, NO, 0},
      {"^", M, "ab\ncd", 1, 3, 3},
  };
  run_table("anchors", cases);
}

void test_repetition() {
  static const Case cases[] = {
      {"a*", 0, "aaa", 0, 0, 3},
      {"a*?", 0, "aaa", 0, 0, 0},
      {"a+", 0, "baaa", 0, 1, 4},
      {"a+?", 0, "baaa", 0, 1, 2},
      {"a?", 0, "a", 0, 0, 1},
      {"a??", 0, "a", 0, 0, 0},
      {"a??b", 0, "ab", 0, 0, 2},
      {"ba*?c", 0, "baac", 0, 0, 4},  // lazy takes what it must
      {"a{2}", 0, "aaaa", 0, 0, 2},
      {"a{2,}", 0, "aaaa", 0, 0, 4},
      {"a{2,}?", 0, "aaaa", 0, 0, 2},
      {"a{2,3}", 0, "aaaa", 0, 0, 3},
      {"a{2,3}?", 0, "aaaa", 0, 0, 2},
      {"a{2,3}?b", 0, "aaab", 0, 0, 4},
      {"a{0}", 0, "aaa", 0, 0, 0},
      {"a{0}b", 0, "aab", 0, 2, 3},
      {"a{0,1}", 0, "aa", 0, 0, 1},
      {"a{0,}", 0, "aa", 0, 0, 2},
      {"a{1,}", 0, "baa", 0, 1, 3},
      {"a{1}", 0, "baa", 0, 1, 2},
      {"a{3}", 0, "aa", 0, NO, 0},
      {"a{3,4}", 0, "aa", 0, NO, 0},
      {"(?:ab){2}", 0, "ababab", 0, 0, 4},
      {"(?:ab){2,}c", 0, "abababc", 0, 0, 7},
      {"[ab]{2,3}c", 0, "abbac", 0, 1, 5},
      {"x{2}y{3}", 0, "xxxyyyy", 0, 1, 6},
      {"<.+>", 0, "<a><b>", 0, 0, 6},
      {"<.+?>", 0, "<a><b>", 0, 0, 3},
      {"<[^>]*>", 0, "x<a><b>", 0, 1, 4},
      // (?U) swaps the two.
      {"(?U)a+", 0, "aaa", 0, 0, 1},
      {"(?U)a+?", 0, "aaa", 0, 0, 3},
      {"(?U)<.+>", 0, "<aaa><b>", 0, 0, 5},
      {"(?U)a{2,3}", 0, "aaaa", 0, 0, 2},
      {"(?U:a*)a(?-U)a*", 0, "aaa", 0, 0, 3},
      // An operator after an operator repeats the repetition.
      {"a**", 0, "aaa", 0, 0, 3},
      {"a+*", 0, "baa", 0, 0, 0},
      {"a+{2}", 0, "aaa", 0, 0, 3},
      {"a{2}{3}", 0, "aaaaaaa", 0, 0, 6},
      {"a{2}{3}", 0, "aaaaa", 0, NO, 0},
      {"a{2}*", 0, "aaaaa", 0, 0, 4},
      {"a*?*", 0, "aa", 0, 0, 0},
      {"a+?+", 0, "aaa", 0, 0, 3},  // + after a lazy mark is a repetition, not a possessive mark
      {"(?:a+)+b", 0, "aaab", 0, 0, 4},
      // Loops whose body can match nothing.
      {"x*", 0, "", 0, 0, 0},
      {"(a*)*", 0, "b", 0, 0, 0},
      {"(a*)*", 0, "aaa", 0, 0, 3},
      {"(a*)+", 0, "aaa", 0, 0, 3},
      {"(a*)+", 0, "b", 0, 0, 0},
      {"(?:a?)*?", 0, "aa", 0, 0, 0},
      {"(?:|a)*", 0, "aaa", 0, 0, 0},  // the empty branch comes first, so the loop stops at once
      {"(?:a|)*", 0, "aaa", 0, 0, 3},
      {"(?:|a)+", 0, "aaa", 0, 0, 0},
      {"(?:a*?)*", 0, "aaa", 0, 0, 0},
      {"(?:a*?)*b", 0, "aaab", 0, 0, 4},
      {"(?:){3}a", 0, "a", 0, 0, 1},
      {"(?:){1000000000}a", 0, "a", 0, 0, 1},
      {"(?:^)*a", 0, "a", 0, 0, 1},
      {"(?:$|a)+", 0, "aa", 0, 0, 2},
  };
  run_table("repetition", cases);
}

void test_alternation() {
  static const Case cases[] = {
      {"foo|foobar", 0, "foobar", 0, 0, 3},  // the earlier branch wins, not the longer one
      {"foobar|foo", 0, "foobar", 0, 0, 6},
      {"a|ab|abc", 0, "abc", 0, 0, 1},
      {"abc|ab|a", 0, "abc", 0, 0, 3},
      {"(?:a|ab)c", 0, "abc", 0, 0, 3},
      {"b|a", 0, "ab", 0, 0, 1},  // leftmost beats branch order
      {"|a", 0, "a", 0, 0, 0},
      {"a|", 0, "b", 0, 0, 0},
      {"a||b", 0, "b", 0, 0, 0},
      {"(|a)b", 0, "ab", 0, 0, 2},
      {"(a|ab)(c|bcd)(d*)", 0, "abcd", 0, 0, 4},
      {"(a+|b+)*c", 0, "aabbc", 0, 0, 5},
      {"x(?:a|b|c|d)y", 0, "xcy", 0, 0, 3},
      {"a|b|", 0, "c", 0, 0, 0},
      {"ab|cd|ef", 0, "xxefcd", 0, 2, 4},
      {"a*?|b", 0, "b", 0, 0, 0},
      {"(?:a|b)*?c|a", 0, "abd", 0, 0, 1},
  };
  run_table("alternation", cases);
}

void test_groups() {
  static const Case cases[] = {
      {"(a)(b)", 0, "ab", 0, 0, 2},
      {"(?:a)(?:b)", 0, "ab", 0, 0, 2},
      {"(?P<x>a)(?<y>b)", 0, "ab", 0, 0, 2},
      {"(?P<n.a[0]_1>x)", 0, "x", 0, 0, 1},
      {"((a)|(b))+", 0, "abba", 0, 0, 4},
      {"()", 0, "a", 0, 0, 0},
      {"(a(b(c)))d", 0, "abcd", 0, 0, 4},
      {"(?:(?:(?:a)))+", 0, "aa", 0, 0, 2},
      {"a(?:)b", 0, "ab", 0, 0, 2},
      {"(a|b)c", 0, "bc", 0, 0, 2},
  };
  run_table("groups", cases);
}

void test_inline_flags() {
  static const Case cases[] = {
      // i
      {"(?i)abc", 0, "xABc", 0, 1, 4},
      {"a(?i)b", 0, "aB", 0, 0, 2},
      {"a(?i)b", 0, "AB", 0, NO, 0},
      {"(?i:a)b", 0, "Ab", 0, 0, 2},
      {"(?i:a)b", 0, "AB", 0, NO, 0},
      {"(?i)a(?-i)b", 0, "Ab", 0, 0, 2},
      {"(?i)a(?-i)b", 0, "AB", 0, NO, 0},
      {"(?-i)a", I, "A", 0, NO, 0},
      {"(?-i:a)b", I, "aB", 0, 0, 2},
      // A directive lasts to the end of its group, through any | on the way.
      {"(a(?i)b)c", 0, "aBc", 0, 0, 3},
      {"(a(?i)b)c", 0, "aBC", 0, NO, 0},
      {"a(?i)b|c", 0, "C", 0, 0, 1},
      // m and s
      {"(?m)^b", 0, "a\nb", 0, 2, 3},
      {"(?m:^b)|^c", 0, "a\nc\nb", 0, 4, 5},
      {"(?-m)^b", M, "a\nb", 0, NO, 0},
      {"(?s)a.b", 0, "a\nb", 0, 0, 3},
      {"(?s:.).", 0, "\n\n", 0, NO, 0},
      {"(?s:.).", 0, "\na", 0, 0, 2},
      {"(?-s)a.b", S, "a\nb", 0, NO, 0},
      // several at once, and turned off again
      {"(?im)^b", 0, "a\nB", 0, 2, 3},
      {"(?is-m:^a.b)", M, "x\nA\nB", 0, NO, 0},
      {"(?i-s:a.b)", S, "A\nB", 0, NO, 0},
      {"(?ims)^a.b$", 0, "x\nA\nB\ny", 0, 2, 5},
      // x: white space and comments mean nothing, inside classes too
      {"(?x) a b c ", 0, "abc", 0, 0, 3},
      {"(?x)a\\ b", 0, "a b", 0, 0, 3},
      {"(?x)a # the first letter\n b", 0, "ab", 0, 0, 2},
      {"(?x)a\\#b", 0, "a#b", 0, 0, 3},
      {"(?x)[a b]+", 0, "a b", 0, 0, 1},
      {"(?x)[a\\ b]+", 0, "a b", 0, 0, 3},
      {"(?x)[ ^ a ]+", 0, "ab", 0, 1, 2},
      {"(?x) a { 2 , 3 }", 0, "aaaa", 0, 0, 3},
      {"(?x) a * ?", 0, "aa", 0, 0, 2},  // "* ?" is (a*)?, not a lazy star
      {"(?x: a b )c d", 0, "abc d", 0, 0, 5},
      {"(?x)a(?-x) b", 0, "a b", 0, 0, 3},
      {"(?x)a\u00a0b\u3000c", 0, "abc", 0, 0, 3},  // any Unicode white space is skipped
      {"(?x)\\x20+", 0, "a  b", 0, 1, 3},
      // U is covered in test_repetition; here only that it scopes like the others.
      {"(?U:a+)a+", 0, "aaa", 0, 0, 3},
  };
  run_table("inline flags", cases);
}

void test_flag_bits() {
  static const Case cases[] = {
      {"hello", I, "say HeLLo", 0, 4, 9},
      {"[a-c]+", I, "xABCd", 0, 1, 4},
      {"^b$", M, "a\nb\nc", 0, 2, 3},
      {"a.b", S, "a\nb", 0, 0, 3},
      {"^a.b$", I | M | S, "x\nA\nB\ny", 0, 2, 5},
      // LITERAL: nothing in the pattern is special.
      {"a.c", L, "abc a.c", 0, 4, 7},
      {"(", L, "x(", 0, 1, 2},
      {R"(\d+)", L, R"(12 \d+)", 0, 3, 6},
      {"[a-z]*", L, "ab [a-z]*", 0, 3, 9},
      {"", L, "abc", 0, 0, 0},
      {"(?i)a", L, "A (?i)a", 0, 2, 7},
      {"A.c", L | I, "xa.C", 0, 1, 4},
      {"a\nb", L, "xa\nb", 0, 1, 4},
      // WORD: \b(?:pattern)\b.
      {"foo", W, "foobar foo", 0, 7, 10},
      {"a|ab", W, "ab", 0, 0, 2},  // the first branch fails the closing boundary
      {R"(\w+)", W, "  hi  ", 0, 2, 4},
      {R"(\+)", W, "a+b", 0, 1, 2},
      {"-", W, " - ", 0, NO, 0},  // no word character on either side: no boundary
      {"a.b", L | W, "xa.b a.b", 0, 5, 8},
      {"FOO", L | W | I, "foox foo", 0, 5, 8},
      {"", W, "ab", 0, 0, 0},  // \b\b: the boundary at the start
      {"", W, " ", 0, NO, 0},
  };
  run_table("flag bits", cases);
}

void test_empty_matches() {
  static const Case cases[] = {
      {"", 0, "abc", 3, 3, 3},
      {"", 0, "abc", 1, 1, 1},
      {"a*", 0, "baa", 0, 0, 0},
      {"a*", 0, "baa", 1, 1, 3},
      {"b*", 0, "aaa", 3, 3, 3},
      {"x*", 0, "é", 0, 0, 0},
      {"(?m)^", 0, "a\nb", 1, 2, 2},
      {"$", 0, "", 0, 0, 0},
      {R"(\b)", 0, "ab cd", 1, 2, 2},
      // The search begins exactly where it is told to, even inside a character: the bytes from
      // there on are decoded afresh.
      {"", 0, "é", 1, 1, 1},
      {".", 0, "é", 1, 1, 2},
  };
  run_table("empty matches", cases);

  // Walking a haystack match by match visits every character boundary once.
  const auto regex = must_compile("");
  const std::string_view hay = "aé😀";
  std::vector<size_t> seen;
  size_t start = 0;
  size_t from = 0;
  size_t to = 0;
  while (regex && start <= hay.size() && regex->find(hay, start, &from, &to)) {
    seen.push_back(from);
    if (to >= hay.size()) break;
    // Step over one whole character after an empty match.
    start = to + 1;
    while (start < hay.size() && (static_cast<unsigned char>(hay[start]) & 0xC0) == 0x80) start++;
  }
  CHECK(seen == (std::vector<size_t>{0, 1, 3, 7}));
}

void test_utf8() {
  static const Case cases[] = {
      {"é+", 0, "caféé!", 0, 3, 7},
      {"[^é]+", 0, "éaé", 0, 2, 3},
      {".", 0, "€", 0, 0, 3},
      {"..", 0, "😀a", 0, 0, 5},
      {"a.b", 0, "a😀b", 0, 0, 6},
      {R"(\w)", 0, "é", 0, NO, 0},
      {R"(\W)", 0, "é", 0, 0, 2},
      {"[à-ÿ]+", 0, "aéîb", 0, 1, 5},
      {"[^a]", 0, "é", 0, 0, 2},  // a class takes the whole character, never one of its bytes
      {R"(\x{a9})", 0, "é", 0, NO, 0},  // U+00A9 is C2 A9; é is C3 A9
      {"é", 0, "\xc3"sv, 0, NO, 0},
      {"é", 0, "e\xcc\x81"sv, 0, NO, 0},  // no normalisation: e + combining accent is not é
      {"€{2}", 0, "€€€", 0, 0, 6},
      {"[^€]*", 0, "ab€", 0, 0, 2},
      {"\U0010FFFF", 0, "a\U0010FFFF", 0, 1, 5},
      {R"(\x{10FFFF})", 0, "a\U0010FFFF", 0, 1, 5},
      {R"([\x{10000}-\x{10FFFF}]+)", 0, "a😀😁b", 0, 1, 9},
      {"(?s).", 0, "\xef\xbf\xbd"sv, 0, 0, 3},  // a real U+FFFD is an ordinary character
      {R"(\x{FFFD})", 0, "\xef\xbf\xbd"sv, 0, 0, 3},
  };
  run_table("utf8", cases);
}

void test_invalid_bytes() {
  static const Case cases[] = {
      // One invalid byte is one character, which only "." and negated classes match.
      {".", 0, "\xff"sv, 0, 0, 1},
      {"[^a]", 0, "\xff"sv, 0, 0, 1},
      {R"(\W)", 0, "\xff"sv, 0, 0, 1},
      {R"(\D)", 0, "\xff"sv, 0, 0, 1},
      {R"(\S)", 0, "\xff"sv, 0, 0, 1},
      {R"([\W])", 0, "\xff"sv, 0, 0, 1},
      {"[[:^alpha:]]", 0, "\xff"sv, 0, 0, 1},
      {R"(\w|\d|\s)", 0, "\xff"sv, 0, NO, 0},
      {R"([\x00-\x{10FFFF}])", 0, "\xff"sv, 0, NO, 0},  // every code point, and still not this
      {R"([^\x00-\x{10FFFF}])", 0, "a\xff"sv, 0, 1, 2},
      {R"([^\W])", 0, "\xff"sv, 0, NO, 0},
      {R"(\xff)", 0, "\xff"sv, 0, NO, 0},  // \xff is U+00FF, which is C3 BF
      {R"(\xff)", 0, "ÿ", 0, 0, 2},
      {R"(\x{FFFD})", 0, "\xff"sv, 0, NO, 0},  // not the replacement character either
      {"a.b", 0, "a\xff" "b"sv, 0, 0, 3},
      // A cut-off or malformed sequence is that many separate characters.
      {"a.b", 0, "a\xe2\x82" "b"sv, 0, NO, 0},
      {"a..b", 0, "a\xe2\x82" "b"sv, 0, 0, 4},
      {"a..b", 0, "a\xc0\x80" "b"sv, 0, 0, 4},            // overlong NUL
      {"a...b", 0, "a\xed\xa0\x80" "b"sv, 0, 0, 5},       // a UTF-16 surrogate
      {"a....b", 0, "a\xf4\x90\x80\x80" "b"sv, 0, 0, 6},  // above U+10FFFF
      {"[^\\n]*", 0, "\xf0\x9f\x98"sv, 0, 0, 3},
      {".", 0, "\xa9"sv, 0, 0, 1},        // a continuation byte on its own
      {"..", 0, "\xc3\xa9"sv, 0, NO, 0},  // but a valid pair is one character
      {"(?s).*", 0, "a\xff\nb\x80"sv, 0, 0, 5},
      {"é", 0, "\xff" "é"sv, 0, 1, 3},
      {"[^\\xff]+", 0, "ÿ\xff" "a"sv, 0, 2, 4},
      // Invalid bytes are not word characters.
      {R"(\b)", 0, "\xff"sv, 0, NO, 0},
      {R"(\ba\b)", 0, "\xff" "a\xff"sv, 0, 1, 2},
      // Case folding does not touch them.
      {"[^a]", I, "\xff"sv, 0, 0, 1},
  };
  run_table("invalid bytes", cases);
}

void test_case_folding() {
  static const Case cases[] = {
      {"(?i)[a-z]+", 0, "AbC1", 0, 0, 3},
      {"(?i)[^a-z]+", 0, "AbC1", 0, 3, 4},
      {"(?i)[^a]", 0, "Ab", 0, 1, 2},  // fold first, then negate
      {"(?i)é", 0, "É", 0, 0, 2},
      {"(?i)É", 0, "é", 0, 0, 2},
      {"(?i)[à-þ]+", 0, "ÀÉÞ1", 0, 0, 6},
      {"(?i)×", 0, "÷", 0, NO, 0},  // U+00D7 and U+00F7 are signs, not a case pair
      {"(?i)straße", 0, "STRAßE", 0, 0, 7},
      {"(?i)straße", 0, "STRASSE", 0, NO, 0},  // simple folding: ß is not ss
      // The characters outside Latin-1 that fold onto ASCII or Latin-1.
      {"(?i)k", 0, "\u212a", 0, 0, 3},  // KELVIN SIGN
      {R"((?i)\x{212A})", 0, "k", 0, 0, 1},
      {R"((?i)\x{212A})", 0, "K", 0, 0, 1},
      {"(?i)s", 0, "\u017f", 0, 0, 2},  // LONG S
      {"(?i)\u017f", 0, "S", 0, 0, 1},
      {"(?i)å", 0, "\u212b", 0, 0, 3},  // ANGSTROM SIGN
      {"(?i)ÿ", 0, "\u0178", 0, 0, 2},
      {"(?i)ß", 0, "\u1e9e", 0, 0, 3},
      {"(?i)µ", 0, "\u03bc", 0, 0, 2},  // MICRO SIGN and GREEK MU
      {"(?i)µ", 0, "\u039c", 0, 0, 2},
      {"(?i)\u03bc", 0, "µ", 0, 0, 2},
      {"(?i)[k]", 0, "\u212a", 0, 0, 3},
      {"(?i)[^k]", 0, "\u212a", 0, NO, 0},
      {"(?i)[j-l]", 0, "\u212a", 0, 0, 3},
      // Elsewhere there is no folding.
      {"(?i)λ", 0, "Λ", 0, NO, 0},
      {"(?i)я", 0, "Я", 0, NO, 0},
      {"(?i)i", 0, "\u0130", 0, NO, 0},  // no Turkic dotted I
      {"(?i)i", 0, "\u0131", 0, NO, 0},
      // \d \w \s stay ASCII whatever the case flag says; POSIX classes fold like ranges.
      {R"((?i)\w)", 0, "\u212a", 0, NO, 0},
      {R"((?i)[\w])", 0, "\u212a", 0, NO, 0},
      {R"((?i)\W)", 0, "\u212a", 0, 0, 3},
      {"(?i)[[:word:]]", 0, "\u212a", 0, 0, 3},
      {"(?i)[[:upper:]]+", 0, "aBc1", 0, 0, 3},
      {"(?i)[[:lower:]]+", 0, "aBc1", 0, 0, 3},
      {"k", I, "\u212a", 0, 0, 3},
      {"é", I | L, "É", 0, 0, 2},
  };
  run_table("case folding", cases);
}

// ---- errors and limits ------------------------------------------------------------------------

struct Bad {
  std::string_view pattern;
  rce_status status;
  size_t offset;
  const char* says;  // must appear in the message
};

void check_bad(const Bad& bad, uint32_t flags = 0) {
  rce_regex* regex = reinterpret_cast<rce_regex*>(uintptr_t{1});
  rce_buf err{};
  const rce_status status = rce_regex_new(bad.pattern.data(), bad.pattern.size(), flags, &regex, &err);
  const std::string message = err.ptr != nullptr ? std::string(reinterpret_cast<const char*>(err.ptr), err.len) : "";
  const std::string where = "at byte " + std::to_string(bad.offset) + ":";
  check_count++;
  const bool ok = status == bad.status && regex == nullptr && message.find(where) != std::string::npos &&
                  message.find(bad.says) != std::string::npos && message.find('\n') == std::string::npos;
  if (!ok) {
    check_failures++;
    std::fprintf(stderr, "FAIL /%s/: expected status %d with \"%s\" and \"%s\"; got status %d, \"%s\"\n",
                 show(bad.pattern.substr(0, 60)).c_str(), bad.status, where.c_str(), bad.says, status,
                 message.c_str());
  }
  if (regex != nullptr && status == RCE_OK) rce_regex_free(regex);
  rce_buf_free(&err);
}

void test_unsupported_constructs() {
  static const Bad cases[] = {
      {"(?=a)b", RCE_E_REGEX, 0, "look-ahead (?=...) is not supported"},
      {"a(?!b)", RCE_E_REGEX, 1, "negative look-ahead (?!...) is not supported"},
      {"(?<=a)b", RCE_E_REGEX, 0, "look-behind (?<=...) is not supported"},
      {"ab(?<!a)b", RCE_E_REGEX, 2, "negative look-behind (?<!...) is not supported"},
      {R"((a)\1)", RCE_E_REGEX, 3, R"(back-reference \1 is not supported)"},
      {R"(\9)", RCE_E_REGEX, 0, R"(back-reference \9)"},
      {R"((?P<n>a)\k<n>)", RCE_E_REGEX, 8, R"(named back-reference \k<name>)"},
      {"(?P<n>a)(?P=n)", RCE_E_REGEX, 8, "named back-reference (?P=name)"},
      {R"(\g1)", RCE_E_REGEX, 0, R"(back-reference \g)"},
      {"a*+", RCE_E_REGEX, 1, "possessive quantifier is not supported"},
      {"a++", RCE_E_REGEX, 1, "possessive quantifier"},
      {"a?+", RCE_E_REGEX, 1, "possessive quantifier"},
      {"ba{2,3}+", RCE_E_REGEX, 2, "possessive quantifier"},
      {"(?>a+)b", RCE_E_REGEX, 0, "atomic group (?>...) is not supported"},
      {R"(\p{L})", RCE_E_REGEX, 0, R"(Unicode property class \p{..} is not supported)"},
      {R"(a\pL)", RCE_E_REGEX, 1, "Unicode property class"},
      {R"(\P{Greek})", RCE_E_REGEX, 0, R"(Unicode property class \P{..})"},
      {R"([\p{L}])", RCE_E_REGEX, 1, "Unicode property class"},
      // Not in the documented syntax: refused by name rather than guessed at.
      {"(?#note)a", RCE_E_REGEX, 0, "inline comment (?#...)"},
      {"(?|a|b)", RCE_E_REGEX, 0, "branch reset group"},
      {"(?(1)a|b)", RCE_E_REGEX, 0, "conditional group"},
      {"(?'n'a)", RCE_E_REGEX, 0, "quoted group name"},
      {"(?&n)", RCE_E_REGEX, 0, "subroutine call"},
      {"(a)(?1)", RCE_E_REGEX, 3, "subroutine call"},
      {"(?P>n)", RCE_E_REGEX, 0, "subroutine call"},
      {"(?u)a", RCE_E_REGEX, 2, "flag u is not supported"},
      {"(?-u:a)", RCE_E_REGEX, 3, "flag u is not supported"},
      {"(?R)", RCE_E_REGEX, 2, "flag R is not supported"},
      {R"(\b{start}a)", RCE_E_REGEX, 0, R"(one-sided word boundary \b{...})"},
      {R"(a\Z)", RCE_E_REGEX, 1, R"(\Z (write \z for the end of the text) is not supported)"},
      {R"(\Gab)", RCE_E_REGEX, 0, R"(\G anchor)"},
      {R"(a\Kb)", RCE_E_REGEX, 1, R"(\K match reset)"},
      {R"(\Qa.b\E)", RCE_E_REGEX, 0, R"(\Q...\E quoting)"},
      {R"(\012)", RCE_E_REGEX, 0, "octal escape"},
      {"[a[b]]", RCE_E_REGEX, 2, "nested character class"},
      {"[a&&b]", RCE_E_REGEX, 2, "character class set operation &&"},
      {"[a--b]", RCE_E_REGEX, 2, "character class set operation --"},
      {"[a~~b]", RCE_E_REGEX, 2, "character class set operation ~~"},
  };
  for (const Bad& bad : cases) check_bad(bad);
}

void test_syntax_errors() {
  static const Bad cases[] = {
      {"(", RCE_E_REGEX, 0, "unclosed group"},
      {"a(b", RCE_E_REGEX, 1, "unclosed group"},
      {"(a(b)", RCE_E_REGEX, 0, "unclosed group"},
      {"(?:a", RCE_E_REGEX, 0, "unclosed group"},
      {"(?i", RCE_E_REGEX, 0, "unclosed group"},
      {"(?", RCE_E_REGEX, 0, "unclosed group"},
      {"a)", RCE_E_REGEX, 1, "unmatched )"},
      {"(a))", RCE_E_REGEX, 3, "unmatched )"},
      {"[a", RCE_E_REGEX, 0, "unclosed character class"},
      {"a[]", RCE_E_REGEX, 1, "unclosed character class"},
      {"[^]", RCE_E_REGEX, 0, "unclosed character class"},
      {"[a-", RCE_E_REGEX, 0, "unclosed character class"},
      {"*a", RCE_E_REGEX, 0, "repetition operator * has nothing to repeat"},
      {"a|+", RCE_E_REGEX, 2, "repetition operator + has nothing to repeat"},
      {"(?)a", RCE_E_REGEX, 0, "not followed by a flag"},
      {"(*a)", RCE_E_REGEX, 1, "nothing to repeat"},
      {"(?i)*", RCE_E_REGEX, 4, "nothing to repeat"},
      {"{2}", RCE_E_REGEX, 0, "{ starts a counted repetition"},
      {"a{", RCE_E_REGEX, 1, "malformed counted repetition"},
      {"a{x}", RCE_E_REGEX, 1, "malformed counted repetition"},
      {"a{,3}", RCE_E_REGEX, 1, "malformed counted repetition"},
      {"a{1,2,3}", RCE_E_REGEX, 1, "malformed counted repetition"},
      {"a{1", RCE_E_REGEX, 1, "malformed counted repetition"},
      {"a{ 1}", RCE_E_REGEX, 1, "malformed counted repetition"},  // spaces count for nothing only under (?x)
      {"ab{3,2}", RCE_E_REGEX, 2, "minimum greater than its maximum"},
      {"a\\", RCE_E_REGEX, 1, "lone backslash"},
      {R"(a\q)", RCE_E_REGEX, 1, R"(unrecognised escape sequence \q)"},
      {R"(\a)", RCE_E_REGEX, 0, R"(unrecognised escape sequence \a)"},
      {R"(\é)", RCE_E_REGEX, 0, "unrecognised escape sequence"},
      {R"(\x4)", RCE_E_REGEX, 0, "two hex digits"},
      {R"(\xZZ)", RCE_E_REGEX, 0, "two hex digits"},
      {R"(\x{})", RCE_E_REGEX, 0, "malformed hex escape"},
      {R"(\x{41)", RCE_E_REGEX, 0, "malformed hex escape"},
      {R"(\x{4G})", RCE_E_REGEX, 0, "malformed hex escape"},
      {R"(\x{123456789})", RCE_E_REGEX, 0, "too many digits"},
      {R"(\x{110000})", RCE_E_REGEX, 0, "not a Unicode scalar value"},
      {R"(a\x{D800})", RCE_E_REGEX, 1, "not a Unicode scalar value"},
      {"\\u0041", RCE_E_REGEX, 0, R"(\u must be followed by {hex digits})"},
      {"[z-a]", RCE_E_REGEX, 1, "range is out of order"},
      {R"([a-\d])", RCE_E_REGEX, 1, "cannot be an end of a range"},
      {R"([\d-z])", RCE_E_REGEX, 1, "cannot be an end of a range"},
      {R"([\b])", RCE_E_REGEX, 1, R"(\b is not allowed inside a character class)"},
      {R"([a\B])", RCE_E_REGEX, 2, R"(\B is not allowed inside a character class)"},
      {R"([\A\z])", RCE_E_REGEX, 1, R"(\A is not allowed inside a character class)"},
      {"[[:foo:]]", RCE_E_REGEX, 1, "unknown POSIX class [:foo:]"},
      {"[[:alpha]", RCE_E_REGEX, 1, "malformed POSIX class"},
      {"[[:alpha:", RCE_E_REGEX, 1, "malformed POSIX class"},
      {"(?z)", RCE_E_REGEX, 2, "unrecognised flag or group type z"},
      {"(?i-)", RCE_E_REGEX, 4, "must be followed by a flag"},
      {"(?-)", RCE_E_REGEX, 3, "must be followed by a flag"},
      {"(?ii)", RCE_E_REGEX, 3, "flag i is given twice"},
      {"(?i-i)", RCE_E_REGEX, 4, "flag i is given twice"},
      {"(?i--m)", RCE_E_REGEX, 4, "more than one -"},
      {"(?P<>a)", RCE_E_REGEX, 0, "empty group name"},
      {"(?<1a>a)", RCE_E_REGEX, 3, "invalid character in group name"},
      {"(?P<a-b>a)", RCE_E_REGEX, 5, "invalid character in group name"},
      {"(?P<a>x)(?<a>y)", RCE_E_REGEX, 11, "duplicate group name <a>"},
      {"(?P<a", RCE_E_REGEX, 0, "unclosed group name"},
      {"(?Px)", RCE_E_REGEX, 0, "(?P must be followed by <name>"},
      {"(?\n)", RCE_E_REGEX, 2, R"(unrecognised flag or group type \x0a)"},  // the message stays on one line
      {"a\xff" "b"sv, RCE_E_REGEX, 1, "pattern is not valid UTF-8"},
      {"\xc3"sv, RCE_E_REGEX, 0, "pattern is not valid UTF-8"},
      {"(?x)[a b", RCE_E_REGEX, 4, "unclosed character class"},
      {"(?x)a[ ]b", RCE_E_REGEX, 5, "unclosed character class"},  // under (?x) the space is not there
  };
  for (const Bad& bad : cases) check_bad(bad);

  // LITERAL patterns have no syntax to get wrong, but they must still be UTF-8.
  check_bad({"a\xff"sv, RCE_E_REGEX, 1, "pattern is not valid UTF-8"}, L);
  CHECK(must_compile("(*+?{[\\", L) != nullptr);
}

void test_limits() {
  // Pattern length.
  const std::string longest(32 * 1024, 'a');
  const std::string too_long = longest + "a";
  CHECK(must_compile(longest) != nullptr);
  check_bad({too_long, RCE_E_LIMIT, 32768, "pattern is longer than 32768 bytes"});
  check_bad({too_long, RCE_E_LIMIT, 32768, "pattern is longer than"}, L);

  // Program size: a counted repetition is written out, so it is the usual way to get there.
  static const Bad too_big[] = {
      {"a{65537}", RCE_E_LIMIT, 1, "repetition expands past the program size limit of 65536 instructions"},
      {"a{100000}", RCE_E_LIMIT, 1, "program size limit"},
      {"a{99999999999999999999}", RCE_E_LIMIT, 1, "program size limit"},
      {"(?:a{1000}){1000}", RCE_E_LIMIT, 11, "program size limit"},
      {"((a{50}){50}){50}", RCE_E_LIMIT, 13, "program size limit"},
      {R"(\w{1,40000})", RCE_E_LIMIT, 2, "program size limit"},
      {"a{0,70000}", RCE_E_LIMIT, 1, "program size limit"},
      {"a{70000,}", RCE_E_LIMIT, 1, "program size limit"},
  };
  for (const Bad& bad : too_big) check_bad(bad);
  // Without one, the longest pattern there can be still fits: 32768 bars are 32769 empty branches
  // at two instructions for each but the last, which is the limit exactly. Two more for the word
  // boundaries of RCE_RX_WORD and it is over.
  const std::string bars = repeat("|", 32768);
  size_t from = 0;
  size_t to = 0;
  const auto widest = must_compile(bars);
  CHECK(widest && widest->find("x", 0, &from, &to) && from == 0 && to == 0);
  check_bad({bars, RCE_E_LIMIT, 32768, "pattern compiles past the program size limit"}, W);

  // Just inside the limit: compiles, and still answers. (Anchored, so that the search is one
  // attempt and not one per character; unanchored it would cost the full haystack * program.)
  CHECK(must_compile("a{65536}") != nullptr);
  const auto big = must_compile("\\Aa{65535}");
  const std::string run(65535, 'a');
  CHECK(big && big->find(run, 0, &from, &to) && from == 0 && to == 65535);
  CHECK(big && !big->find(std::string_view(run).substr(1), 0, nullptr, nullptr));
  const auto wide = must_compile("[ab]{0,30000}c");
  CHECK(wide && wide->find("xabbac", 0, &from, &to) && from == 1 && to == 6);
  CHECK(must_compile("((a{10}){10}){10}") != nullptr);

  // Nesting. Plain groups cost nothing however deep they go; repetitions and alternations nest
  // up to 250 levels.
  const auto deep_groups = must_compile(repeat("(", 5000) + "a" + repeat(")", 5000));
  CHECK(deep_groups && deep_groups->find("xa", 0, &from, &to) && from == 1 && to == 2);
  CHECK(must_compile(repeat("(?:", 200) + "a" + repeat(")?", 200)) != nullptr);
  const std::string deep_repeat = repeat("(?:", 300) + "a" + repeat(")?", 300);
  check_bad({deep_repeat, RCE_E_LIMIT, 1400, "nested more than 250 levels deep"});
  const std::string deep_alt = repeat("(?:a|", 300) + "b" + repeat(")", 300);
  check_bad({deep_alt, RCE_E_LIMIT, 1751, "nested more than 250 levels deep"});
}

// ---- time and memory bounds -------------------------------------------------------------------

double cpu_seconds_since(std::clock_t begin) {
  return static_cast<double>(std::clock() - begin) / CLOCKS_PER_SEC;
}

// Patterns that make a backtracking matcher take exponential time, on 100 kB of input. Processor
// time is what is measured, so a busy machine does not fail the test.
void test_pathological() {
  const std::string as(100 * 1000, 'a');
  struct Slow {
    const char* pattern;
    std::string hay;
    int from;
    int to;
  };
  const Slow cases[] = {
      {"(a*)*b", as, NO, 0},  // settled by the literal "b" being absent
      {"(a*)*b", as + "b", 0, 100001},
      {"(a*)*[bc]", as, NO, 0},  // no literal to look for: the matcher has to run
      {"(a*)*$", as + "!", 100001, 100001},
      {"(a+)+$", as + "!", NO, 0},
      {"(a|aa)+$", as + "!", NO, 0},
      {"(a|a?)+[bc]", as, NO, 0},
      {"(x+x+)+[yz]", std::string(100 * 1000, 'x'), NO, 0},
      {"(((a*)*)*)*[cd]", as, NO, 0},
      {"(?:a*a*a*a*a*a*)*[bc]", as, NO, 0},
      {"(.*)*=(.*)*[;!]", as + "=" + as, NO, 0},
      {"^(a+)+$", as, 0, 100000},
      {"(?:a?){200}a{200}", std::string(200, 'a'), 0, 200},
      {"\\b(?:\\w+\\s*)+[.!]", repeat("word ", 20000), NO, 0},
      {"(?i)(?:a|b|c|d|e|f|g|h)+z", repeat("abcdefgh", 12500), NO, 0},
  };
  for (const Slow& c : cases) {
    const auto regex = must_compile(c.pattern);
    if (!regex) continue;
    size_t from = 0;
    size_t to = 0;
    const std::clock_t begin = std::clock();
    const bool found = regex->find(c.hay, 0, &from, &to);
    const double seconds = cpu_seconds_since(begin);
    check_count++;
    const bool right = found == (c.from != NO) &&
                       (!found || (from == static_cast<size_t>(c.from) && to == static_cast<size_t>(c.to)));
    if (!right || seconds >= 1.0) {
      check_failures++;
      std::fprintf(stderr, "FAIL /%s/ on %zu bytes: %s in %.3f s\n", c.pattern, c.hay.size(),
                   range_text(found, from, to).c_str(), seconds);
    }
  }
}

// The time for a fixed pattern grows with the haystack, not with its square: every match is found
// by one pass, including the hunt for where it starts.
void test_linear_in_haystack() {
  const auto regex = must_compile("(?s)a.*b[xy]");
  if (!regex) return;
  double seconds[2] = {0, 0};
  const size_t sizes[2] = {200 * 1000, 800 * 1000};
  for (int i = 0; i < 2; i++) {
    const std::string hay = repeat("ab", sizes[i] / 2);  // "a" starts a thread everywhere, none finishes
    const std::clock_t begin = std::clock();
    CHECK(!regex->find(hay, 0, nullptr, nullptr));
    seconds[i] = cpu_seconds_since(begin);
  }
  // Four times the input; allow ten times the time before calling it quadratic (which would be 16).
  CHECK(seconds[1] < seconds[0] * 10 + 0.05);
  CHECK(seconds[1] < 2.0);
}

// ---- the paths that skip ahead ----------------------------------------------------------------

// A long text with nothing interesting in it, the same on every run.
std::string filler(size_t bytes) {
  static const char* const words[] = {"lorem", "ipsum", "dolor", "sit", "amet", "consectetur", "adipiscing", "elit"};
  std::string out;
  uint32_t state = 12345;
  while (out.size() < bytes) {
    state = state * 1664525u + 1013904223u;
    out += words[(state >> 24) % 8];
    out += (state >> 16) % 11 == 0 ? "\n" : " ";
  }
  out.resize(bytes);
  return out;
}

void test_skipping() {
  static const Case cases[] = {
      // A literal prefix that occurs and fails before it occurs and matches.
      {"ab+c", 0, "ab ab abbc", 0, 6, 10},
      {R"(a\d+needle)", 0, "needle a1needle", 0, 7, 15},
      {"aab", 0, "aaaaaaaaab", 0, 7, 10},
      {"a{3}b", 0, "aaaaaaaaab", 0, 6, 10},
      {"needle", 0, "", 0, NO, 0},
      {"needle", 0, "needl", 0, NO, 0},
      {"needle", 0, "needle", 0, 0, 6},
      {"needle", 0, "xneedle", 1, 1, 7},
      {"needle", 0, "needle needle", 1, 7, 13},
      {"le+d", 0, "nedle leed", 0, 6, 10},
      // The first-byte table: skip to the next character that can begin a match.
      {"[xy]z+", 0, "aaaa x aaa yzz", 0, 11, 14},
      {R"(\d{3})", 0, "ab 12 cd 345", 0, 9, 12},
      {"(?i)needle", 0, "no NEEDLE here", 0, 3, 9},
      {"[é€]x", 0, "aé a€ €x", 0, 9, 13},
      // After a skip, the marks left at the old position must not hide threads at the new one.
      // (Removing the generation bump in Machine::run breaks exactly these two and little else.)
      {R"((?:\ba)*\bz)", 0, "ab z", 0, 3, 4},
      {R"((?:\ba|\bb\b)*\bz)", 0, "ab  ab z", 0, 7, 8},
      // The required literal: nothing can match before the line it is next seen on, unless a match
      // can cross lines.
      {R"(\w+Error)", 0, "a\nb Error\nfooError x\n", 0, 10, 18},
      {R"(\w+Error)", 0, "fooError", 1, 1, 8},
      {R"(\w+Error)", 0, "fooError", 3, NO, 0},
      {R"([a-z]+_handler\()", 0, "foo bar_handler(", 0, 4, 16},
      {R"([a-z]+_handler\()", 0, "x _handler(\nabc_handler(", 0, 12, 24},
      {R"([a-z]+_handler\()", 0, "ab\ncd _handler(\n", 0, NO, 0},
      {R"(a\s+needle)", 0, "a\n\n needle", 0, 0, 10},  // this one can cross lines
      {R"(a[^b]*needle)", 0, "xa\nc\nneedle", 0, 1, 11},
      {R"(\d+ items)", 0, "items\n12 items\n3 items", 6, 6, 14},
      {R"(\d+ items)", 0, "items\n12 items\n3 items", 7, 7, 14},
      {R"(\d+ items)", 0, "items\n12 items\n3 items", 9, 15, 22},
      // Anchored at the start: one attempt, wherever the search begins.
      {R"(\Afoo)", 0, "foo foo", 0, 0, 3},
      {R"(\Afoo)", 0, "xfoo", 0, NO, 0},
      {R"(\Afoo)", 0, "foo foo", 1, NO, 0},
      {"^foo|^bar", 0, "bar", 0, 0, 3},
      {"(?:^a)+", 0, "aa", 0, 0, 1},
      {"^a|b", 0, "cb", 0, 1, 2},  // not anchored: only one branch is
  };
  run_table("skipping", cases);

  std::string hay = filler(200 * 1000);
  hay += " needle42 NEEDLE xyz";
  const size_t at = 200 * 1000 + 1;
  static const Case in_long_text[] = {
      {"needle", 0, {}, 0, 0, 6},
      {R"(needle\d+)", 0, {}, 0, 0, 8},
      {R"(\bneedle\d\d\b)", 0, {}, 0, 0, 8},
      {R"(\d+)", 0, {}, 0, 6, 8},
      {"[0-9]{2}", 0, {}, 0, 6, 8},
      {"NEEDLE", 0, {}, 0, 9, 15},
      {"(?i)NEEDLE", 0, {}, 0, 0, 6},
      {"[xw]y+z", 0, {}, 0, 16, 19},
      {R"(\w+\d)", 0, {}, 0, 0, 8},
      {"needle43", 0, {}, 0, NO, 0},
      {R"(needle\d{3})", 0, {}, 0, NO, 0},
      {R"(\Aneedle)", 0, {}, 5, NO, 0},
  };
  for (Case c : in_long_text) {
    c.hay = hay;
    if (c.from != NO) {
      c.from += static_cast<int>(at);
      c.to += static_cast<int>(at);
    }
    run_case("skipping in a long text", c);
  }
  const auto greedy = must_compile("(?s)n.*z");
  size_t from = 0;
  size_t to = 0;
  CHECK(greedy && greedy->find(hay, 0, &from, &to) && from == hay.find('n') && to == hay.size());
}

// ---- prefilter facts --------------------------------------------------------------------------

void test_facts() {
  struct Fact {
    const char* pattern;
    uint32_t flags;
    const char* required;
    bool plain;
    bool newline;
  };
  static const Fact facts[] = {
      {"hello", 0, "hello", true, false},
      {"hel+o", 0, "hel", false, false},
      {"foo|foobar", 0, "foo", false, false},
      {"xab|yab", 0, "ab", false, false},
      {"ab|cd", 0, "", false, false},
      {"(?i)hello", 0, "", false, false},      // only reported for case-sensitive text
      {"(?i)abc123", 0, "123", false, false},  // digits have no case
      {"hello", I, "", false, false},
      {"123", I, "123", true, false},
      {"a.c", 0, "a", false, false},
      {R"(\bfoo\b)", 0, "foo", false, false},  // not plain: not every "foo" is a match
      {"^foo$", 0, "foo", false, false},
      {"(a)(?:b)c", 0, "abc", true, false},
      {"[a]b", 0, "ab", true, false},
      {"a{0}b", 0, "b", true, false},
      {"(?:ab){3}", 0, "ababab", true, false},
      {"(?:ab){2,}", 0, "abab", false, false},
      {"(?:ab){0,2}c", 0, "c", false, false},
      {"a+", 0, "a", false, false},
      {"a*", 0, "", false, false},
      {"a?bc", 0, "bc", false, false},
      {"", 0, "", false, false},
      {"é", 0, "é", true, false},
      {R"(\w+@\w+\.com)", 0, ".com", false, false},
      {"abc(?:d|e)fgh", 0, "abc", false, false},
      {R"(a\.c)", 0, "a.c", true, false},
      {"a.c", L, "a.c", true, false},
      {"a.c", L | W, "a.c", false, false},
      {"abc", L | I, "", false, false},
      {"foo", W, "foo", false, false},
      // Can a match contain a newline?
      {R"(foo\nbar)", 0, "foo\nbar", true, true},
      {"a\nb", L, "a\nb", true, true},
      {"a[^b]c", 0, "a", false, true},
      {"(?s)a.c", 0, "a", false, true},
      {"a.c", S, "a", false, true},
      {R"(a\sb)", 0, "a", false, true},
      {R"(\S+)", 0, "", false, false},
      {R"(\D)", 0, "", false, true},
      {R"(\W)", 0, "", false, true},
      {R"(\d\w)", 0, "", false, false},
      {R"([\x00-\x20])", 0, "", false, true},
      {"[[:space:]]", 0, "", false, true},
      {"[[:^space:]]", 0, "", false, false},
      {"(?m)^a$", 0, "a", false, false},  // looking at a newline is not containing one
  };
  for (const Fact& f : facts) {
    const auto regex = must_compile(f.pattern, f.flags);
    if (!regex) continue;
    check_count++;
    if (regex->required_literal() != f.required || regex->is_plain_literal() != f.plain ||
        regex->can_match_newline() != f.newline) {
      check_failures++;
      std::fprintf(stderr, "FAIL facts of /%s/ flags=%u: required \"%s\" plain=%d newline=%d\n", f.pattern, f.flags,
                   show(regex->required_literal()).c_str(), regex->is_plain_literal(), regex->can_match_newline());
    }
  }
}

// The facts are promises about every match. Check them against matches, for patterns chosen to
// tempt each rule into promising too much.
void test_facts_hold() {
  static const char* const patterns[] = {
      "ab|ac",          "a(?:b|c)d",  "(?:ab)+c",    "x?abc",             "(?:abc)?abd", "a{2,}b",
      "(?:ab|b)c",      "a(?:bc)*d",  "ab(?:cd)?ef", "(?:a|ab)(?:c|bcd)", "[ab]c|bc",    "a\\b ?b",
      "(?:xy){2}z|xyz", "a.b|a\\nb",  "(?i:a)bc",    "ab(?i)cd",          "(?:^|x)ab",   "ab(?:$|x)",
      "a(?:)b",         "(?:a|)b",    "a(?:b|)c",    "abc|abd|abe",       "(?:ab){1,3}", "(?:a\\b)+b?",
      "(?:ab|abab)+",   "a(?:ba)*b",  "(?:aba)+",    "ab(?:ab)*?c",       "a+b+",        "(?:a|b)+ab",
  };
  static const std::string_view hays[] = {
      "abc abd ac ad", "ababab c xabc", "aaab ab b", "bc abc",      "ad abcd abcbcd",  "abef abcdef", "abcd",
      "xyxyz xyz",     "a\nb a b axb",  "Abc abc ABCD abCD",        "xab ab",          "ab abx",
      "ab b ac abc abe", "a b ab",      "abab ababab abababc",      "aba ababa abab",  "aabb ab bab",
  };
  for (const char* pattern : patterns) {
    const auto regex = must_compile(pattern);
    if (!regex) continue;
    const std::string_view required = regex->required_literal();
    for (const std::string_view hay : hays) {
      size_t start = 0;
      size_t from = 0;
      size_t to = 0;
      while (start <= hay.size() && regex->find(hay, start, &from, &to)) {
        const std::string_view match = hay.substr(from, to - from);
        check_count++;
        const bool ok = match.find(required) != std::string_view::npos &&
                        (!regex->is_plain_literal() || match == required) &&
                        (regex->can_match_newline() || match.find('\n') == std::string_view::npos);
        if (!ok) {
          check_failures++;
          std::fprintf(stderr, "FAIL /%s/ matched \"%s\" but promises required=\"%s\" plain=%d newline=%d\n", pattern,
                       show(match).c_str(), show(required).c_str(), regex->is_plain_literal(),
                       regex->can_match_newline());
        }
        start = to > from ? to : to + 1;
      }
    }
  }
}

// ---- working memory, the C ABI, threads -------------------------------------------------------

void test_scratch_reuse() {
  const auto small = must_compile("a+b");
  const auto large = must_compile(R"((?:\w{1,40}[.-]){2,6}\w{2,10})");
  if (!small || !large) return;
  // One scratch, many haystacks.
  auto scratch = small->new_scratch();
  const std::string_view hays[] = {"aab", "", "b", "xxaaab", "ab ab", "aaaa"};
  for (int round = 0; round < 50; round++) {
    for (const std::string_view hay : hays) {
      size_t a = 0, b = 0, c = 0, d = 0;
      const bool reused = small->find(*scratch, hay, 0, &a, &b);
      const bool fresh = small->find(hay, 0, &c, &d);
      CHECK(reused == fresh && (!reused || (a == c && b == d)));
    }
  }
  // A scratch made for a small pattern grows when a larger one borrows it, and still serves both.
  size_t from = 0;
  size_t to = 0;
  CHECK(large->find(*scratch, "see www.example-site.co.uk now", 0, &from, &to) && from == 4 && to == 26);
  CHECK(small->find(*scratch, "caab", 0, &from, &to) && from == 1 && to == 4);
  // The output pointers are optional.
  CHECK(small->find(*scratch, "ab", 0, nullptr, nullptr));
  CHECK(!small->find(*scratch, "ab", 3, &from, &to));  // start past the end
  CHECK(!small->find(*scratch, std::string_view(), 0, &from, &to));
}

void test_c_abi() {
  rce_regex* regex = nullptr;
  rce_buf err{};
  size_t from = 99;
  size_t to = 99;
  const auto* abc = reinterpret_cast<const uint8_t*>("xabcx");

  // A NULL pattern of length 0 is the empty pattern.
  CHECK_EQ(rce_regex_new(nullptr, 0, 0, &regex, &err), RCE_OK);
  CHECK(regex != nullptr && err.ptr == nullptr);
  CHECK_EQ(rce_regex_find(regex, abc, 5, 0, &from, &to), 1);
  CHECK(from == 0 && to == 0);
  CHECK_EQ(rce_regex_find(regex, nullptr, 0, 0, &from, &to), 1);  // and a NULL haystack of length 0 is empty
  CHECK_EQ(rce_regex_find(regex, nullptr, 3, 0, &from, &to), RCE_E_INVAL);
  CHECK_EQ(rce_regex_find(regex, abc, 5, 6, &from, &to), RCE_E_INVAL);
  CHECK_EQ(rce_regex_find(regex, abc, 5, 5, nullptr, nullptr), 1);
  rce_regex_free(regex);
  rce_regex_free(nullptr);
  CHECK_EQ(rce_regex_find(nullptr, abc, 5, 0, &from, &to), RCE_E_INVAL);

  // Malformed arguments.
  CHECK_EQ(rce_regex_new("a", 1, 0, nullptr, &err), RCE_E_INVAL);
  CHECK(err.ptr != nullptr);
  regex = reinterpret_cast<rce_regex*>(uintptr_t{1});
  CHECK_EQ(rce_regex_new(nullptr, 3, 0, &regex, &err), RCE_E_INVAL);
  CHECK(regex == nullptr);
  regex = reinterpret_cast<rce_regex*>(uintptr_t{1});
  CHECK_EQ(rce_regex_new("a", 1, 1u << 9, &regex, &err), RCE_E_INVAL);
  CHECK(regex == nullptr);
  CHECK_STR(std::string(reinterpret_cast<const char*>(err.ptr), err.len), "unknown regex flag bits");

  // The message buffer is replaced, not leaked, when it is passed in again; it may be NULL.
  CHECK_EQ(rce_regex_new("(", 1, 0, &regex, &err), RCE_E_REGEX);
  CHECK_STR(std::string(reinterpret_cast<const char*>(err.ptr), err.len),
            "pattern error at byte 0: unclosed group: missing )");
  CHECK_EQ(err.ptr[err.len], 0);
  CHECK_EQ(rce_regex_new("a{99999}", 8, 0, &regex, nullptr), RCE_E_LIMIT);
  rce_buf_free(&err);

  // The pattern is (pointer, length): bytes after the length are not read.
  CHECK_EQ(rce_regex_new("abc)", 3, 0, &regex, &err), RCE_OK);
  CHECK_EQ(rce_regex_find(regex, abc, 5, 0, &from, &to), 1);
  CHECK(from == 1 && to == 4);
  CHECK_EQ(rce_regex_find(regex, abc, 5, 2, &from, &to), 0);
  CHECK(from == 1 && to == 4);  // untouched when nothing is found
  rce_regex_free(regex);
  rce_buf_free(&err);

  // The C++ entry point reports the same way.
  rce_status status = RCE_OK;
  std::string message;
  CHECK(rce::Regex::compile("a", 1u << 20, &status, &message) == nullptr);
  CHECK_EQ(status, RCE_E_INVAL);
  CHECK(rce::Regex::compile("[", 0, &status, &message) == nullptr);
  CHECK_EQ(status, RCE_E_REGEX);
  CHECK_STR(message, "pattern error at byte 0: unclosed character class: missing ]");
  CHECK(rce::Regex::compile("[", 0, nullptr, nullptr) == nullptr);  // both outputs are optional
  CHECK(rce::Regex::compile("a", 0, &status, &message) != nullptr);
  CHECK_EQ(status, RCE_OK);
  CHECK(message.empty());
}

// One compiled pattern, many threads at once: through the C handle, which lends each caller its
// own working memory, and through the C++ class with a scratch per thread.
void test_threads() {
  rce_regex* handle = nullptr;
  const std::string_view pattern = R"((?i)\b(?:[a-z]+\d|\d+[a-z])\w*\b)";
  CHECK_EQ(rce_regex_new(pattern.data(), pattern.size(), 0, &handle, nullptr), RCE_OK);
  const auto regex = must_compile(pattern);
  if (handle == nullptr || !regex) return;
  const std::string hay = filler(4000) + " abc123 " + filler(500) + " 9lives";
  const size_t first = 4001;
  std::vector<int> wrong(8, 0);
  std::vector<std::thread> threads;
  for (int t = 0; t < 8; t++) {
    threads.emplace_back([&, t] {
      const auto scratch = regex->new_scratch();
      const auto* bytes = reinterpret_cast<const uint8_t*>(hay.data());
      for (int i = 0; i < 300; i++) {
        const size_t start = static_cast<size_t>((i * 37 + t * 11) % 4000);
        size_t a = 0, b = 0, c = 0, d = 0;
        const bool by_class = regex->find(*scratch, hay, start, &a, &b);
        const int32_t by_handle = rce_regex_find(handle, bytes, hay.size(), start, &c, &d);
        if (!by_class || by_handle != 1 || a != first || b != first + 6 || c != a || d != b) wrong[t]++;
      }
    });
  }
  for (std::thread& thread : threads) thread.join();
  for (const int count : wrong) CHECK_EQ(count, 0);
  rce_regex_free(handle);
}

// ---- what the differential fuzzer turned up ---------------------------------------------------

// A sample of the generated cases on which the differential fuzzer found this engine and Rust's
// regex crate in agreement (the expected ranges are the crate's), kept so that a change which
// breaks one shows up here and not only in the next fuzzing run. Bytes outside printable ASCII
// are written in octal.
void test_oracle_sample() {
  static const Case cases[] = {
      {"!(\?-s)"sv, 0, "a\012!1!_ak!"sv, 0, 2, 3},
      {""sv, 0, "\012\316\274bss_s\316\273\305\2771\316\273"sv, 3, 3, 3},
      {"$<|b\\\\"sv, 0, "-<c<aa"sv, 0, NO, 0},
      {"($)"sv, 0, " .aA"sv, 3, 4, 4},
      {"(${1,2}\?|$+\?)\\b\?$"sv, 0, " Aza\012aaaAb\012 \012"sv, 8, 13, 13},
      {"((\?m:)*\\x2e|s())"sv, 0, "bka1ssSK1.K."sv, 0, 4, 5},
      {"()|.(||z)+\\b{8,}"sv, 0, "a "sv, 1, 1, 1},
      {"(.\\x21|[^S])$+*\?"sv, 0, "KSbb1SSSaaa!"sv, 6, 8, 9},
      {"([\\wA\\D[:lower:]]K)\\B"sv, 0, "axskb_\342\202\254bkK"sv, 0, NO, 0},
      {"([\\x41-Z]\?\?)0"sv, 0, "0aa1xAM1_AxaK"sv, 0, 0, 1},
      {"([^\\x0d]Sy)"sv, 0, "_\015\0151 SsaS\015Sx"sv, 5, NO, 0},
      {"(\?-i)"sv, 0, " s\316\274\316\233\303\251\316\273a\303\211b\316\274K _"sv, 0, 0, 0},
      {"(\?-s)."sv, 0, "\012b\303\205\316\233"sv, 1, 1, 2},
      {"(\?:(\?:))*\?"sv, 0, "\360\237\230\200\303\205"sv, 4, 4, 4},
      {"(\?<g1.x>(\?mU)[b\\]]*|s*\?.)"sv, 0, "\303\237\012\303\237"sv, 0, 0, 0},
      {"(\?<g1.x>\303\251)\\D\?\?A|\\b"sv, 0, "Aba"sv, 0, 0, 0},
      {"(\?U-x)A"sv, 0, "asKxxkbsbAAKA"sv, 0, 9, 10},
      {"(\?i)(\?m)"sv, 0, "Ai\012aa.1i"sv, 1, 1, 1},
      {"(\?i-mx)\\W\?"sv, 0, ""sv, 0, 0, 0},
      {"(\?s)"sv, 0, "a1KKsx\012"sv, 5, 5, 5},
      {"(\?x)|\012K\\S"sv, 0, "sb_1a"sv, 0, 0, 0},
      {"(\?x-i) # c\012. "sv, 0, "\302\265\303\251\303\205"sv, 0, 0, 2},
      {"(\\[|A)"sv, 0, "_baxas_KkasAk"sv, 0, 11, 12},
      {",\?\\wb"sv, 0, "w  Abbx\012a1\0121a"sv, 0, 3, 5},
      {",\\n1\\s&\?\?|^\\S"sv, 0, ",xx&S bb1S,"sv, 0, 0, 1},
      {",|[\\:]|~[\\x{30}-\\u{39}](\?-U)"sv, 0, ",bb:\012S\0120"sv, 0, 0, 1},
      {"-\?\\B*"sv, 0, "-xx\012sa\360\237\230\2001x_k"sv, 14, 14, 14},
      {"."sv, 0, "\012a\316\274 \316\274\316\273K\303\237\316\274\305\277\316\273\303\211"sv, 5, 5, 7},
      {".(\?:B{1,2}a)|"sv, 0, "Ba\341\272\236\303\251ska_\342\204\252\377k"sv, 5, 5, 5},
      {".*[[:^print:]\\d]|[^\\x42]+\?"sv, 0, "\303\251"sv, 0, 0, 2},
      {"..*\\b+"sv, 0, "A"sv, 0, 0, 1},
      {".[^a]"sv, 0, "\316\273aka\303\251s\305\277_axS1"sv, 0, 2, 4},
      {".\\D"sv, 0, "1_\365b\303\251K\303\211xab"sv, 0, 0, 2},
      {".\\b*\?.b*|\\x41^"sv, 0, "SKbaS KKbaaa_axbx Aa_ "sv, 0, 0, 3},
      {".{1}\320\257"sv, 0, "b\303\205\012a\320\257b\316\273a"sv, 0, 4, 7},
      {".{3,}\\u{61}+"sv, 0, "a a a\012"sv, 0, 0, 5},
      {".{5}\?\\u{41}*"sv, 0, "S b1kA"sv, 0, 0, 6},
      {".{8,11}\320\257"sv, 0, "kbxs\342\204\252\303\251\316\274K\320\257S\316\233"sv, 0, 0, 14},
      {".|[\\D\320\260-\321\217a-\\u{61}\320\257].*"sv, 0, "aka\342\202\254a"sv, 0, 0, 1},
      {".|\\x{28}\\B*\?"sv, 0, "a\012\360\237\230\200("sv, 0, 0, 1},
      {"1"sv, 0, ".x1cA\0121 1ba1"sv, 10, 11, 12},
      {"1:\\-\\B"sv, 0, "cax  a--aB\012"sv, 0, NO, 0},
      {"9*."sv, 0, "\316\274a\316\274\303\251\300\200\300\200\302\265\316\233a"sv, 5, 5, 7},
      {"9+\?|"sv, 0, "\316\273\305\277\303\211\303\251x\012\303\2059\342\204\253"sv, 0, 0, 0},
      {"A+|\\w*\?|.+"sv, 0, "kbsASaasbAsak"sv, 6, 6, 6},
      {"A\\S|[\\x53\\d\316\273]^|"sv, 0, " "sv, 1, 1, 1},
      {"B"sv, 0, "a\341\272\236aB"sv, 0, 5, 6},
      {"B\\SS[\\x78][\\&K+]"sv, 0, "x+ss&S+&S"sv, 1, NO, 0},
      {"S"sv, 0, "\303\211\377\305\277 \342\204\2531\303\251\316\233s\341\272\236S"sv, 18, 18, 19},
      {"S+"sv, 0, "SSaSS1S1_bxb1 akbaa   S"sv, 14, 22, 23},
      {"[$\\u{78}]\\x61*\?"sv, 0, "_kxabxS"sv, 0, 2, 3},
      {"[:[:lower:]]\\B\\[{2,2}\?+\?.b"sv, 0, "[_x a[Sak\012"sv, 0, NO, 0},
      {"[:alpha:]"sv, 0, "abAbl1b:\012lcxh"sv, 0, 0, 1},
      {"[Aa-\\x61-]\\{\\d\\~|B"sv, 0, "Aa-aa"sv, 0, NO, 0},
      {"[[:xdigit:]]"sv, 0, "kaka"sv, 0, 1, 2},
      {"[\\d]\\z|\\b[\\S1]"sv, 0, "\342\204\253b"sv, 0, 3, 4},
      {"[]c!-/\177]."sv, 0, "k\012/k(!!S!"sv, 0, 2, 4},
      {"[^-\177][^\\w][\000-\177]+\?"sv, 0, "\?-_k "sv, 0, 0, 3},
      {"[^-\\S\\x30-9]\\w\?{0,1}"sv, 0, "ksSa\0124000-"sv, 0, 4, 6},
      {"[^K\\\?\\x{62}_]"sv, 0, "\342\204\252KkxS\?\316\233_sK\342\204\253\316\233\012"sv, 6, 6, 7},
      {"[^\\s\\x62[:word:]\\s]\?(\\D*|).|"sv, 0, "s"sv, 0, 0, 1},
      {"[^\\xdf]\316\273"sv, 0, "\342\202\254\316\273\316\233\342\204\252"sv, 0, 0, 5},
      {"[^a]\?\\x61[^a]\\B+|b"sv, 0, "zA aab  "sv, 0, 5, 6},
      {"[a-z]\\b|\\x7a"sv, 0, "\012z  ab zzaa"sv, 2, 5, 6},
      {"[ab]*\?z"sv, 0, "zzbAa\012 Azaz\012"sv, 0, 0, 1},
      {"[b\\D\\x53]9"sv, 0, "SS\341\272\236bS1\3039\342\202\254\012K\303\237b"sv, 0, 8, 10},
      {"[yAk\000-\177]|"sv, 0, "\000"sv, 0, 0, 1},
      {"\013*\\S{1}c\?\\s\?\?"sv, 0, "a"sv, 0, 0, 1},
      {"\177\\x{212A}{0,1}"sv, 0, "\342\202\254\177s a\316\274a\360\237\230\200a"sv, 0, 3, 4},
      {"\320\257"sv, 0, "\316\233\277K\316\273\320\257\303\205 b\364\220\200\200"sv, 0, 6, 8},
      {"\342\204\252"sv, 0, "\342\202\254 \316\273\303\211SKs\342\204\252"sv, 0, 11, 14},
      {"\360\237\230\200"sv, 0, "\360\237\230\200\316\274\303\251\303\251b\012"sv, 0, 0, 4},
      {"\\&{3,4}\316\273\\A.*\?|'."sv, 0, "''\342\204\252sbsa\360\237\230\200\316\273\316\273 "sv, 0, 0, 2},
      {"\\*.+\\s\?||[\015]"sv, 0, "a k_kbbb1"sv, 8, 8, 8},
      {"\\-\\W|\\x2a+\\u{5f}\?"sv, 0, "a\303\2051\360\237\230\200b k\316\274-"sv, 1, NO, 0},
      {"\\A\?\\x62"sv, 0, "ksbb"sv, 0, 2, 3},
      {"\\A\\b*"sv, 0, "ka"sv, 0, 0, 0},
      {"\\B"sv, 0, "b  za\012azb\012  \012"sv, 13, 13, 13},
      {"\\B*\?a\\B"sv, 0, "\342\202\254\342\202\254 abba\360\237\230\2001"sv, 0, 7, 8},
      {"\\B{1,1}(\?-ix)"sv, 0, "sax"sv, 0, 1, 1},
      {"\\D"sv, 0, "_\303\211\342\204\252_1"sv, 0, 0, 1},
      {"\\D\?[\\x{39C}]|0|\\x{6B}+\\d\\d"sv, 0, "a\316\234sK\302\265"sv, 0, 0, 3},
      {"\\D\?\\b+"sv, 0, "k\302\265\342\204\253\012"sv, 0, 0, 1},
      {"\\D\\b+\?|[^.\\D]S{0}{0,1}"sv, 0, "_.SS SS"sv, 6, 6, 7},
      {"\\S\\A{0,}"sv, 0, " x.-a"sv, 0, 1, 2},
      {"\\S\\]|\\S"sv, 0, "Ab a S"sv, 0, 0, 1},
      {"\\S{1,3}"sv, 0, "s\012\342\204\253\341\272\236k"sv, 0, 0, 1},
      {"\\\?\\u{73}"sv, 0, "kSk\?s_\?"sv, 0, 3, 5},
      {"\\b"sv, 0, "sS 1S_ xb\012_"sv, 7, 7, 7},
      {"\\b*k\\W\?\?"sv, 0, "b11kbxK"sv, 0, 3, 4},
      {"\\b+[^a]*.+|"sv, 0, "za\012 a "sv, 0, 0, 2},
      {"\\b\316\273"sv, 0, "11\316\273\364\220\200\200\316\273\305\277\303\251b"sv, 0, 2, 4},
      {"\\b\\s{2}{0,},"sv, 0, "\012b.s1"sv, 0, NO, 0},
      {"\\b{2}."sv, 0, "zz A"sv, 0, 0, 1},
      {"\\d*.|\\s(\\b+\012\\D[a](\?U))\\D+"sv, 0, "ak"sv, 0, 0, 1},
      {"\\d\\d"sv, 0, "ax a\0121bcAbx "sv, 0, NO, 0},
      {"\\s"sv, 0, ".1c1bcc-."sv, 6, NO, 0},
      {"\\u{20}|z\\x{61}+\?+\?"sv, 0, "ab\012 a\012a\012"sv, 0, 3, 4},
      {"\\u{2a}S+|\\w|\\u{7e}"sv, 0, "~aKs*s_sS~"sv, 0, 0, 1},
      {"\\u{39}+\?"sv, 0, "  a9\012KaxkK_ba"sv, 0, 3, 4},
      {"\\u{39}\\x39\\(B{5,7}|[^-a]()"sv, 0, "\364\220\200\200\303\251bB"sv, 0, 0, 1},
      {"\\u{44f}{2,4}{0,}|"sv, 0, "\364\220\200\200k\377a\012\303\237b\305\277"sv, 10, 10, 10},
      {"\\u{61}"sv, 0, "aaaa aAAaA"sv, 0, 0, 1},
      {"\\u{61}\?{1,2}|\\b+\?${2,4}\\b"sv, 0, "za\012zaAa\012A\012\012"sv, 0, 0, 0},
      {"\\u{62}+\?{1,2}\?[^A-\\x{5A}]"sv, 0, "_1Zb_a_"sv, 0, 3, 5},
      {"\\u{62}[\321\217]|_"sv, 0, "\305\277\341\272\236b _\342\204\253_\321\217"sv, 0, 7, 8},
      {"\\u{79}{1,3}"sv, 0, "KkS\360\237\230\200b\342\204\252y"sv, 0, 11, 12},
      {"\\u{7b}\\u{3bc}"sv, 0, "\342\204\252"sv, 0, NO, 0},
      {"\\u{c}\?\?"sv, 0, "\316\233\303\205 abb\012\302\265\316\233\341\272\236\012S"sv, 11, 11, 11},
      {"\\u{f6}_\?"sv, 0, "_k\303\251\355\240\200\342\202"sv, 0, NO, 0},
      {"\\w+"sv, 0, " x\012\012 bxs"sv, 2, 5, 8},
      {"\\wS\\B|B"sv, 0, "K kBaSa1b s"sv, 0, 3, 4},
      {"\\wc*\?|\\(\\b\?"sv, 0, "1\012a(b _aabbx"sv, 0, 0, 1},
      {"\\x2a\?\?\\AS"sv, 0, "S1SbkS"sv, 0, 0, 1},
      {"\\x42[\\x61]{2,2}\\[(){0}\?a"sv, 0, "KS[\012\012skSB1 _s"sv, 0, NO, 0},
      {"\\x5b(\\x62)|\\S**|"sv, 0, "ka[[a"sv, 0, 0, 5},
      {"\\x5e.+\?|\\S+\?"sv, 0, "Kb^b"sv, 0, 0, 1},
      {"\\x5e\?\? "sv, 0, "S ^ K"sv, 3, 3, 4},
      {"\\x61\?\?[^a]\\x61"sv, 0, "zazaAbA bb aa a  bAa a"sv, 0, 0, 2},
      {"\\x6b{8}"sv, 0, "1\012__a_bb"sv, 0, NO, 0},
      {"\\x78c{0}"sv, 0, "KSxbacc1"sv, 0, 2, 3},
      {"\\x7aa+a{1}\?"sv, 0, "a\012  bbzAzaaa"sv, 0, 8, 12},
      {"\\x{1E9E}|A.+\?"sv, 0, "x\342\202\254AaA\341\272\236A1b\341\272\236A\303\237"sv, 0, 4, 6},
      {"\\x{3D}*\?[\\[]"sv, 0, "11b=_[ "sv, 0, 5, 6},
      {"\\x{5C}"sv, 0, "\012\\"sv, 1, 1, 2},
      {"\\x{61}A\?\?.{0,}"sv, 0, "Saaab"sv, 0, 1, 5},
      {"\\x{61}a|| +{2}\\A\\x{2B}{0}"sv, 0, "axa "sv, 0, 0, 0},
      {"\\x{62}|\\x{31}|c\\["sv, 0, "1[a"sv, 0, 0, 1},
      {"\\x{78}(\?P<n1>)"sv, 0, "bKbsxxxaSKax"sv, 0, 4, 5},
      {"\\x{78}{20}\\x{29}{5,8}|\\$."sv, 0, "1xxxb$s"sv, 0, 5, 7},
      {"\\x{79}(\?i:\\x{24}*\\b\?)"sv, 0, "1ab y\012KbSKy"sv, 0, 4, 5},
      {"\\x{7F}{2,3}{2}\?|\\~{20}\?|"sv, 0, "s1kKx "sv, 6, 6, 6},
      {"\\z+\\x{62}|\\\?"sv, 0, "1\012sabbka\?"sv, 8, 8, 9},
      {"\\z|(\\b)[ab]()\\b\\B{5,8}"sv, 0, "\012"sv, 0, 1, 1},
      {"^${3}[a-z]^*z+\?|"sv, 0, "\012bzAbz"sv, 6, 6, 6},
      {"^*[^\\x20]"sv, 0, "\012   "sv, 0, 0, 1},
      {"^*\?\\u{61}"sv, 0, " b zb\012Aa a"sv, 3, 7, 8},
      {"^\?\\A{8,}\\A+|\\x61[^a]*\?"sv, 0, "zaAzAbbz\012"sv, 0, 0, 0},
      {"^\\u{61}| [ab]+\?"sv, 0, "aabAAbab"sv, 0, 0, 1},
      {"^{5,}b\\ +\?{1,2}|[ab]z*\?\?"sv, 0, "zzb AA b  z"sv, 0, 2, 3},
      {"a(\?:\\0)"sv, 0, "x_S\000a\000"sv, 0, 4, 6},
      {"a{1,}\\x7a*"sv, 0, "ab"sv, 0, 0, 1},
      {"b\?"sv, 0, "\342\202\254sb\360\237\230\200_\302\265k"sv, 4, 4, 5},
      {"b\?\?\\b+\?"sv, 0, "bzabba b \012z A"sv, 7, 7, 7},
      {"b| {5}\\u{61}"sv, 0, "z \012zza \012 abaa"sv, 0, 10, 11},
      {"s(\?<g1.x>a{0}{1,2}S*\?).*\?"sv, 0, "a\342\204\253Sb11s\342\204\253aa\302\265\342\202s"sv, 0, 8, 9},
      {"y.\?\?\\x73"sv, 0, "b1sbssK1"sv, 2, NO, 0},
      {"y|"sv, 0, "\302\265"sv, 2, 2, 2},
      {"|.\?"sv, 0, "\342\204\253\303\205"sv, 3, 3, 3},
      {"|[\\w]"sv, 0, "S_bsKaK xx"sv, 0, 0, 0},
      {"|[^*]\\x63\?"sv, 0, "\316\233\341\272\236cb\316\273x"sv, 5, 5, 5},
      {"|\\u{78}{2}a[\\w-]"sv, 0, "\342\202\341\272\236\342\202\254\012\302\265\355\240\200"sv, 0, 0, 0},
      {"|a(\?<g1.x>1\\ )[^\\u{4b}-]"sv, 0, " a"sv, 2, 2, 2},
      {"||\\B"sv, 0, " xa1bsSb"sv, 5, 5, 5},
      {"~[:alpha:]{2}~a\\-"sv, 0, "-lb-\012a"sv, 0, NO, 0},
      {"([^-[:^graph:]-])"sv, 1, "Kb-\012s-"sv, 0, 0, 1},
      {"(\?-x)\\x{62}"sv, 1, "bA\012 \012ab"sv, 0, 0, 1},
      {"(\?:)\\x61\?|\\x{53}|(\?:)"sv, 1, "asbK\012K_bb"sv, 0, 0, 1},
      {"(\?x)#](\?U) ^\?\?"sv, 1, " ba 1c#"sv, 5, 5, 5},
      {".+|\""sv, 1, "\303\205\316\274\302\265b\305\277\303\211Kx\342\204\253K\303\205"sv, 0, 0, 19},
      {".\\]+\?\\x{7B}"sv, 1, "]1{1a{a\012{bk"sv, 10, NO, 0},
      {"[\303\240-\\u{f6}]|\\b9"sv, 1, "9xbb1\303\2661"sv, 0, 0, 1},
      {"[^a]^*"sv, 1, "aAzzbAAaAb"sv, 0, 2, 3},
      {"[a]|1\\x{61}*\?|\\B"sv, 1, " baxkb1SKsx_s"sv, 10, 10, 10},
      {"[ab]+\?[ab]{3,3}|"sv, 1, "\012b\012abaa\012b"sv, 9, 9, 9},
      {"\\DA+\?|[\303\267K-kb\\D](\?:)"sv, 1, "AAbK\316\233"sv, 0, 0, 2},
      {"\\D{1,4}\?\\W|.[[:print:]]"sv, 1, "s\303\211\316\274\342\204\252\303\237a"sv, 0, 0, 3},
      {"\\b\?\?\\u{61}*a(\?i)|a.+\?\\u{61}+"sv, 1, "z\012Az"sv, 0, 2, 3},
      {"\\t\?[^-\\x{5B}]c\?."sv, 1, "bca k"sv, 0, 0, 3},
      {"\\u{2a}"sv, 1, "*akKb\012**_"sv, 0, 0, 1},
      {"\\x7c\?[$]+"sv, 1, "\012$1kbk$ax$"sv, 4, 6, 7},
      {"\\x{73}.*"sv, 1, "a\316\274\303\211x\303\237\303\237s\316\274\316\233\316\233sS"sv, 0, 10, 19},
      {"\\z|(\?s)_|"sv, 1, "_s_\303\237\303\237x"sv, 0, 0, 1},
      {"a{0,0}\\W.*|[A-Z]{0,}\?\\x39"sv, 1, "1Z 9a"sv, 0, 2, 5},
      {"b([ab]*){1,3}{1,2}"sv, 1, "aaaab \012 "sv, 2, 4, 5},
      {"s{8,11}\\x78|.{2,}\?"sv, 1, "\012\303\251\342\204\253\360\237\230\200xS"sv, 0, 1, 6},
      {"y{1}\?\303\240|\\x{79}"sv, 1, "\316\233\316\233\377\360\237\230\200\303xySK"sv, 0, 11, 12},
      {"|\\x78."sv, 1, ""sv, 0, 0, 0},
      {"$|a"sv, 2, "  zzbAa ab bA"sv, 4, 6, 7},
      {"(\?:()\\z)|a\?\?.(\?-isx)"sv, 2, "\012zaa "sv, 0, 1, 2},
      {"(\?U)"sv, 2, "bzabAb"sv, 5, 5, 5},
      {"(\\W0)\320\257\?"sv, 2, "K1b\303\237\320\257"sv, 0, NO, 0},
      {"(\\{|(\?<g1.x>$^*)\\'1)"sv, 2, "S{1{x1k x"sv, 0, 1, 2},
      {".\?\\d+\?|\\D(\?i)"sv, 2, "axsaaak baKa"sv, 0, 0, 1},
      {".b"sv, 2, "aab bz\012z"sv, 0, 1, 3},
      {"9|(\?<g1.x>\303\245a)\\b{0,2}"sv, 2, "a\316\2749\303\205a\342\204\252S\303\245"sv, 3, 3, 4},
      {"A\?* |a0*"sv, 2, "\341\272\236\303\251A "sv, 0, 5, 7},
      {"[^\303\240-\303\266]\\B"sv, 2, "K\342\202\254x_K\012aka\342\202\254aa\355\240\200"sv, 0, 4, 5},
      {"\\B+\?\\D*"sv, 2, " bK1\012sa kab"sv, 0, 0, 3},
      {"\\B|\\D.|[^b\360\237\230\200]"sv, 2, "bx\360\237\230\200K_b1"sv, 0, 0, 2},
      {"\\S+*.+\?"sv, 2, " _bbSbb asbx1ax\012\012s"sv, 0, 0, 1},
      {"\\\?.+"sv, 2, "a\?\?\012"sv, 0, 1, 3},
      {"\\b\\D+"sv, 2, "k\012x  _K sSax"sv, 0, 0, 12},
      {"\\sS+\?|"sv, 2, "1s\303\237"sv, 0, 0, 0},
      {"\\u{3bc}{1,3}\\-|.|"sv, 2, "b\316\273b"sv, 0, 0, 1},
      {"\\u{53}0\?\?[^A-]*.\\s"sv, 2, "sSaA aaAS"sv, 0, 1, 5},
      {"\\u{62}z|\\b\\x62"sv, 2, "aba\012\012"sv, 0, NO, 0},
      {"\\u{73}\?\?k"sv, 2, "x\303\251\012 \342\204\253_b\303\251\303\251a"sv, 15, NO, 0},
      {"\\x27|(y\\~|[]\\u{5d}])"sv, 2, "x' ~]b~y] a"sv, 6, 8, 9},
      {"\\x41(\?i)\\B,(\?m)cca-c"sv, 2, "aaB,cxa-"sv, 0, NO, 0},
      {"a*\?(9s||[-\\S]s{1})*"sv, 2, "\316\274\342\204\253bab\316\2741"sv, 0, 0, 0},
      {"a,\\]{1,3}(\?m)=&"sv, 2, "-cb\012"sv, 0, NO, 0},
      {"\303\211."sv, 3, "\303\2511"sv, 0, 0, 3},
      {"\\x2c"sv, 3, "S,kska\012ab\012K"sv, 0, 1, 2},
      {"a"sv, 3, "a\303\211aK\303\211\341\272\236kKa\303\2371\316\273"sv, 0, 0, 1},
      {"a.{5,8}"sv, 3, "baaAaaa\012"sv, 0, 1, 7},
      {"${8}\?a(\?-s)|b{0,1}"sv, 4, "zaa"sv, 0, 0, 0},
      {"($\?[^\\W]{3})"sv, 4, "sak1bxb11k"sv, 0, 0, 3},
      {"(\?-i)\\w\\D\012*\\]"sv, 4, "wD1\012\012- iD-w-"sv, 0, NO, 0},
      {"(\?-i:|[\321\217\\w]{1,})"sv, 4, " axbb S_\316\274"sv, 2, 2, 2},
      {"(\?<g1.x>\\x{44F})."sv, 4, "\316\273\305\277\342\204\2531kabb\342\202\254"sv, 0, NO, 0},
      {".(\?-s)(\\x{63}*.)+\?a{0,0}"sv, 4, "c _kk_csS1S"sv, 0, 0, 2},
      {".y."sv, 4, "\316\233s\342\202\254\302\265\303\237y\342\202\254b\316\233 \303\251"sv, 2, 8, 14},
      {"A"sv, 4, "As"sv, 0, 0, 1},
      {"A(\?x)(\?-i)\\z~(\?U)>A"sv, 4, "aA1\012"sv, 0, NO, 0},
      {"[a]"sv, 4, "b\316\233a\316\274\316\233"sv, 0, 3, 4},
      {"\\,"sv, 4, "s\012 \303\251,K\305\277\305\277"sv, 0, 5, 6},
      {"\\S^*|B\\u{2f}"sv, 4, "K"sv, 0, 0, 1},
      {"\\^{2,5}x*|."sv, 4, "\342\202\254ab\316\233^a"sv, 0, 0, 3},
      {"\\s[[:digit:]A(]"sv, 4, " \303\251\316\273"sv, 0, NO, 0},
      {"\\x24|\\x62b\\B\\z*\?|a"sv, 4, "SkkksSSbaK\342\202\254$"sv, 0, 8, 9},
      {"\\x30[x-z\\u{31}]<"sv, 4, "\012x01y"sv, 0, NO, 0},
      {"\\x5d{1,2}\?"sv, 4, "aakS]S]sba"sv, 0, 4, 5},
      {"\\x{61}"sv, 4, "aA abAa aA"sv, 0, 0, 1},
      {"\\x{61}\\B*"sv, 4, "aa\012bAAbAza\012"sv, 0, 0, 1},
      {"\\x{6B}"sv, 4, "a1ak"sv, 0, 3, 4},
      {"ab\\B|"sv, 4, "a\012\012"sv, 2, 2, 2},
      {"c|[^\\u{61}-a\320\257]\316\273\\Wc\\S{8,9}"sv, 4, "aca\342\204\253\303\211_"sv, 0, 1, 2},
      {"$*s{0,0}\?.y*."sv, 5, "ks"sv, 0, 0, 2},
      {"[\\x{61}\\x{61}-]"sv, 5, "k1baaaxa\012ab"sv, 0, 3, 4},
      {"a|a\?|"sv, 5, "  aAazbAA"sv, 2, 2, 3},
      {"x[:alpha:]=\?"sv, 5, "-cxa\012ahp"sv, 1, 2, 4},
      {"/c\?\\D|[[:lower:][:space:]]y\?"sv, 6, "1cSycs"sv, 0, 1, 2},
      {"[^-\177[:print:]]*."sv, 6, "\360\237\230\200\303\211\316\274b-\316\2331\341\272\236"sv, 0, 0, 9},
      {"\\u{2b}[\303\240-]|x"sv, 6, "x\305\277\316\274\360\237\303\251x1\303\240"sv, 7, 9, 10},
      {"\\z*\\}"sv, 6, " aS}S1k} x _K"sv, 0, 3, 4},
      {"z|\\b\\u{61}{8,11}"sv, 6, "\012AzAzAaa"sv, 1, 2, 3},
      {"!"sv, 8, "K!a\303\251\303\211_\303\251"sv, 0, 1, 2},
      {"9c\303\245k"sv, 8, "\303\251\303\245b\303\2459k\303\245sb9_\303\245"sv, 0, NO, 0},
      {"@\303\277\305\277\014-"sv, 8, "\364\220\200\200\014"sv, 0, NO, 0},
      {"K\303\240Scb"sv, 8, "Sks_Kbsb\303\240KbS\305\277"sv, 0, NO, 0},
      {"K\344\270\255"sv, 8, "\303\303\251_ K\344\270\255Ka\200K"sv, 0, 5, 9},
      {"S\303\2450!"sv, 8, " aSS\303\251"sv, 0, NO, 0},
      {"k"sv, 8, "\342\204\252\342\204\252kK \342\204\252\303\211k"sv, 0, 6, 7},
      {"b"sv, 9, "\305\277\305\277b\342\202\365\342\204\252bas\200K\365"sv, 0, 4, 5},
      {"((\?P<n1>\\b{1,3}\?a\\B)a)"sv, 16, "aa AAz b\012b\012"sv, 0, 0, 2},
      {".*|\\b*"sv, 16, "1K\012\012 aS"sv, 6, 7, 7},
      {"[^-\\s]"sv, 16, "b-s\341\272\236K\316\273 aa1s\302\265\342\204\252"sv, 0, 0, 1},
      {"\\D*\""sv, 16, "ass\012\"S"sv, 0, 0, 5},
      {"\\b*z||b"sv, 16, "a\012AAzaAb"sv, 8, 8, 8},
      {"\\u{39}*.+\\b+"sv, 16, "\316\273\342\204\252xbbs\303\211"sv, 0, 5, 9},
      {"\\x79|\\b+."sv, 16, "y"sv, 0, 0, 1},
      {"\\x{42}\012{1}"sv, 16, "sabsbk\012"sv, 0, NO, 0},
      {"\\x{7A} ^*"sv, 16, "\012 b\012Abaaa\012\012\012Aaa"sv, 0, NO, 0},
      {"c\\z((\\u{30}\?ax))"sv, 16, "_SxsxaaxK0_SS"sv, 3, NO, 0},
      {"[)[:^lower:]]"sv, 18, "x1b)K"sv, 0, 3, 4},
      {"[\\S]*|1"sv, 18, "ak\355\240\200a"sv, 0, 0, 6},
      {"\\S"sv, 18, "_\305\277\303\205\200\342\204\252\302\265\316\233\012"sv, 0, 0, 1},
      {"c"sv, 24, "\342\204\252c"sv, 0, 3, 4},
      {"K\\"sv, 25, " \303\251K\\s  K \\s"sv, 0, 3, 5},
  };
  run_table("oracle sample", cases);
}

void test_found_by_fuzzer() {
  static const Case cases[] = {
      // A negated POSIX class folds before it negates, like a negated bracket. Folding afterwards
      // let the Kelvin sign and the long s pull k, K, s and S back into the class.
      {"(?i)x[[:^print:]]", 0, "xSkb", 0, NO, 0},
      {"(?i)[[:^alnum:]]+", 0, "µ-\u212ax", 0, 0, 3},
      {"(?i)[[:^upper:]]", 0, "a", 0, NO, 0},
      {"(?i)[[:^lower:]]+", 0, "aB1\u017f!", 0, 2, 3},
      {"(?i)[^[:^alpha:]]+", 0, "1aB\u212a2", 0, 1, 6},
      {"(?i)[[:^alnum:]ß]", 0, "S\u017f ß", 0, 3, 4},
      // Rust's regex crate rewrites PA|PB to P(?:A|B). When P can match in more than one way
      // that changes the answer: here Rust reports [0,2). Perl, Python and this engine keep the
      // branches in order: the first branch can match (with one z), so it does.
      {R"(z*?\B|z*?[a-z]a*)", 0, "za", 0, 0, 1},
      {R"(z*?(?:)\B|z*?\B{0,2}(?-m)[a-z]\x61*)", S, "zaA\nA", 0, 0, 1},
      {R"((?:z*?\B)|(?:z*?[a-z]a*))", 0, "za", 0, 0, 1},
      {R"(z*?(?:\B|[a-z]a*))", 0, "za", 0, 0, 2},  // written out, the factored form does say [0,2)
      // A branch that can never match must not change the answer. In Rust it can: with the dead
      // branch [^\d\D] it reports [0,12) here and without it [0,4). Perl and Python report [0,4)
      // both times, and so does this engine.
      {R"((?s)[0-9]:(?:(?:.<?|[^\d\D])*?)*\b)", 0, "1: <a]a0<9 x", 0, 0, 4},
      {R"((?s)[0-9]:(?:(?:.<?)*?)*\b)", 0, "1: <a]a0<9 x", 0, 0, 4},
      // Where Rust and Perl disagree with each other, this engine sides with Rust, whose program
      // shapes it shares. A greedy loop around a lazy body that can match nothing: Perl ends the
      // loop at the first empty pass and reports [0,5) for the first two.
      {"(?s)(?:.?\?)*a", 0, "1: <a]a0<9aS1a", 0, 0, 14},  // (\? only keeps "??)" from reading as a trigraph)
      {"(?s)(?:.{0,2}?)*a", 0, "1: <a]a0<9aS1a", 0, 0, 14},
      {"(?s)(?:.*?)*a", 0, "1: <a]a0<9aS1a", 0, 0, 5},
  };
  run_table("found by fuzzer", cases);
}

}  // namespace

int main() {
  RUN(test_literals_and_escapes);
  RUN(test_dot);
  RUN(test_classes);
  RUN(test_class_membership);
  RUN(test_word_boundaries);
  RUN(test_anchors);
  RUN(test_repetition);
  RUN(test_alternation);
  RUN(test_groups);
  RUN(test_inline_flags);
  RUN(test_flag_bits);
  RUN(test_empty_matches);
  RUN(test_utf8);
  RUN(test_invalid_bytes);
  RUN(test_case_folding);
  RUN(test_unsupported_constructs);
  RUN(test_syntax_errors);
  RUN(test_limits);
  RUN(test_pathological);
  RUN(test_linear_in_haystack);
  RUN(test_skipping);
  RUN(test_facts);
  RUN(test_facts_hold);
  RUN(test_scratch_reuse);
  RUN(test_c_abi);
  RUN(test_threads);
  RUN(test_oracle_sample);
  RUN(test_found_by_fuzzer);
  return check_done();
}
