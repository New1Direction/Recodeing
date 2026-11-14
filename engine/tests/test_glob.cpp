// Tests for globs: the public rce_glob_match and the rce::Glob class behind it.
//
// The table below was also checked against the Rust globset crate (literal_separator on) with
// 100,000+ generated glob/path pairs; rows marked "diff" are cases that run found or pinned.
#include "check.hpp"
#include "glob.hpp"
#include "recode_engine.h"

#include <atomic>
#include <chrono>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

namespace {

int32_t match(std::string_view glob, std::string_view path, uint32_t flags = 0) {
  return rce_glob_match(glob.data(), glob.size(), path.data(), path.size(), flags);
}

// Whole-path matching, whatever the glob contains. -1 when the glob does not compile.
int whole(std::string_view glob, std::string_view path, uint32_t flags = 0) {
  rce::Glob g;
  if (!rce::Glob::compile(glob, flags, &g, nullptr)) return -1;
  return g.matches_path(path) ? 1 : 0;
}

struct Case {
  const char* glob;
  const char* path;
  int32_t want;
};

void run_table(const char* name, const std::vector<Case>& cases, uint32_t flags = 0) {
  for (const Case& c : cases) {
    const int32_t got = match(c.glob, c.path, flags);
    check_count++;
    if (got != c.want) {
      check_failures++;
      std::fprintf(stderr, "FAIL %s: glob \"%s\" path \"%s\": got %d, want %d\n", name, c.glob, c.path, got, c.want);
    }
  }
}

void run_whole(const char* name, const std::vector<Case>& cases, uint32_t flags = 0) {
  for (const Case& c : cases) {
    const int got = whole(c.glob, c.path, flags);
    check_count++;
    if (got != c.want) {
      check_failures++;
      std::fprintf(stderr, "FAIL %s (whole path): glob \"%s\" path \"%s\": got %d, want %d\n", name, c.glob, c.path,
                   got, c.want);
    }
  }
}

void test_literals() {
  run_table("literal", {
      {"foo", "foo", 1},
      {"foo", "bar", 0},
      {"foo", "fo", 0},
      {"foo", "fooo", 0},
      {"foo", "dir/foo", 1},  // no "/" in the glob: the basename, at any depth
      {"foo", "a/b/c/foo", 1},
      {"foo", "foo/dir", 0},
      {"src/foo", "src/foo", 1},
      {"src/foo", "x/src/foo", 0},  // a "/" in the glob ties it to the whole path
      {"src/foo", "src/foo/x", 0},
      {"", "", 1},
      {"", "a", 0},
      {"a,b", "a,b", 1},  // a comma outside braces is text
      {"a}", "a}", 1},    // so is a "}" that closes nothing
      {"a b", "a b", 1},
  });
}

void test_star() {
  run_table("star", {
      {"*.rs", "main.rs", 1},
      {"*.rs", "src/main.rs", 1},
      {"*.rs", "main.rsx", 0},
      {"*.rs", ".rs", 1},  // "*" may be empty, and a leading dot is not special
      {"*.rs", "rs", 0},
      {"src/*.rs", "src/main.rs", 1},
      {"src/*.rs", "src/a/main.rs", 0},  // never across "/"
      {"src/*.rs", "main.rs", 0},
      {"*", "anything", 1},
      {"*", "", 1},
      {"*", "a/b", 1},
      {"*/*", "a/b", 1},
      {"*/*", "a/b/c", 0},
      {"*/*", "a", 0},
      {"a*b", "ab", 1},
      {"a*b", "axxb", 1},
      {"a*b", "axxbx", 0},
      {"a*b*c", "abc", 1},
      {"a*b*c", "aXbYc", 1},
      {"a*b*c", "abcbc", 1},
      {"a*b*c", "ac", 0},
      {"*a*", "banana", 1},
      {"*a*", "bnn", 0},
      {"*a", "aaa", 1},
      {"a*", "a", 1},
      {"*ab", "aab", 1},     // the star has to give a character back
      {"*aab", "aaab", 1},
      {"x*y*z", "xyzyz", 1},
      {"a/*/c", "a/b/c", 1},
      {"a/*/c", "a/c", 0},
      {"a/*/c", "a/b/b/c", 0},
  });
  // A run of stars glued to text, or longer than two, is one star.
  run_whole("star runs", {
      {"a**b", "axyb", 1},
      {"a**b", "ab", 1},
      {"a**b", "ax/yb", 0},
      {"**a", "xa", 1},
      {"**a", "x/a", 0},
      {"a**", "ab", 1},
      {"a**", "a/b", 0},
      {"***", "abc", 1},
      {"***", "a/b", 0},
      {"a/***/b", "a/x/b", 1},
      {"a/***/b", "a/x/y/b", 0},
      {"a/**b/c", "a/xb/c", 1},
      {"a/**b/c", "a/x/b/c", 0},
      {"a/b**/c", "a/bx/c", 1},
      {"a/b**/c", "a/b/x/c", 0},
  });
}

void test_question_mark() {
  run_table("question mark", {
      {"?", "a", 1},
      {"?", "", 0},
      {"?", "ab", 0},
      {"a?c", "abc", 1},
      {"a?c", "ac", 0},
      {"??", "ab", 1},
      {"?*", "a", 1},
      {"?*", "", 0},
      {"*?", "a", 1},
      {"*?*", "", 0},
  });
  run_whole("question mark", {
      {"a?c", "a/c", 0},  // never "/"
      {"?", "/", 0},
  });
}

void test_utf8() {
  run_table("utf-8", {
      {"?", "\xC3\xA9", 1},              // one two-byte character
      {"??", "\xC3\xA9", 0},
      {"?", "\xE2\x82\xAC", 1},          // one three-byte character
      {"??", "\xE2\x82\xAC", 0},
      {"*??", "\xE2\x82\xAC", 0},        // a star must not stop in the middle of a character
      {"*?", "\xE2\x82\xAC", 1},
      {"?*?", "\xE2\x82\xAC", 0},
      {"a?b", "a\xE2\x82\xAC" "b", 1},
      {"?", "\xF0\x9F\x98\x80", 1},      // four bytes
      {"??", "\xC3\xA9\xE2\x82\xAC", 1},
      {"?", "\xFF", 1},                  // an invalid byte is one character
      {"??", "\xFF\xFE", 1},
      {"?", "\xC3", 1},                  // so is a cut-off sequence
      {"[\xC3\xA9]", "\xC3\xA9", 1},
      {"[\xC3\xA9]", "e", 0},
      {"[\xC3\xA0-\xC3\xBC]", "\xC3\xA9", 1},  // a range of non-ASCII characters
      {"[\xC3\xA0-\xC3\xBC]", "z", 0},
      {"[!\xC3\xA9]", "e", 1},
      {"[!\xC3\xA9]", "\xC3\xA9", 0},
      {"[a-\xC3\xA9]", "z", 1},          // a range that starts in ASCII and ends outside it
      {"[a-\xC3\xA9]", "\xC3\xA8", 1},
      {"[a-\xC3\xA9]", "\xC3\xAA", 0},
      {"[!a]", "\xFF", 1},               // a negated class takes an invalid byte
      {"[a]", "\xFF", 0},
      {"[\xFF]", "\xFF", 1},             // and a class can name that exact byte
      {"[\xFF]", "\xFE", 0},
      {"caf\xC3\xA9*", "caf\xC3\xA9.txt", 1},
      {"*\xC3\xA9", "caf\xC3\xA9", 1},
      // Text after a star that begins with a continuation byte (so not UTF-8 by itself) must not
      // be found inside a character: the star would have to stop in the middle of "é". Review
      // found "*\xA9" answered by comparing ends, which said yes where the matcher says no.
      {"*\xA9", "\xC3\xA9", 0},
      {"x*\xA9", "x\xC3\xA9", 0},  // the same question, put to the general matcher
      {"*\xA9", "x\xA9", 1},       // a stray byte is a character of its own
      {"*\xA9", "\xC3\xA9\xA9", 1},
      {"*\xA9", "\xA9", 1},
      {"**/*\xA9", "a/\xC3\xA9", 0},
      {"**/*\xA9", "a/x\xA9", 1},
  });
  run_table("utf-8, icase", {
      {"*\xA9.TXT", "\xC3\xA9.txt", 0},
      {"*\xA9.TXT", "x\xA9.txt", 1},
      {"**/*\xA9", "A/\xC3\xA9", 0},
  }, RCE_GLOB_ICASE);
  // A NUL is a byte like any other: lengths are given, nothing is NUL-terminated.
  using namespace std::string_view_literals;
  CHECK_EQ(match("a\0b"sv, "a\0b"sv), 1);
  CHECK_EQ(match("a\0b"sv, "a"sv), 0);
  CHECK_EQ(match("a?b"sv, "a\0b"sv), 1);
  CHECK_EQ(match("*\0"sv, "x/y\0"sv), 1);
  CHECK_EQ(match("[\0]"sv, "\0"sv), 1);
  CHECK_EQ(match("a"sv, "a\0"sv), 0);
}

void test_classes() {
  run_table("class", {
      {"[abc]", "a", 1},
      {"[abc]", "c", 1},
      {"[abc]", "d", 0},
      {"[abc]", "", 0},
      {"[abc]", "ab", 0},
      {"[a-c]x", "bx", 1},
      {"[a-c]x", "dx", 0},
      {"[!a-c]", "d", 1},
      {"[!a-c]", "a", 0},
      {"[^a-c]", "d", 1},
      {"[^a-c]", "b", 0},
      {"[a-cx-z]", "y", 1},
      {"[a-cx-z]", "m", 0},
      {"[]]", "]", 1},  // "]" in first place is a member
      {"[]a]", "a", 1},
      {"[!]]", "]", 0},
      {"[!]]", "a", 1},
      {"[a-]", "-", 1},  // "-" in last place is a member
      {"[a-]", "a", 1},
      {"[a-]", "b", 0},
      {"[-a]", "-", 1},
      {"[a!]", "!", 1},  // "!" only negates in first place
      {"[a^]", "^", 1},
      {"[\\]]", "]", 1},
      {"[\\\\]", "\\", 1},
      {"[a\\-z]", "-", 1},
      {"[a\\-z]", "m", 0},
      {"[z-a]", "m", 0},  // a reversed range has no members
      {"[!z-a]", "m", 1},
      {"[[]", "[", 1},
      {"[*]", "*", 1},
      {"[*]", "a", 0},
      {"[?]", "?", 1},
      {"[?]", "a", 0},
      {"[{]", "{", 1},
      {"[}]", "}", 1},
      {"[0-9][0-9]", "42", 1},
      {"[0-9][0-9]", "4x", 0},
      {"*.[ch]", "main.c", 1},
      {"*.[ch]", "main.h", 1},
      {"*.[ch]", "main.o", 0},
      {"{[,],x}", ",", 1},  // braces leave a class alone
      {"{[,],x}", "x", 1},
      {"{[}],x}", "}", 1},
  });
  run_whole("class", {
      {"a[/]b", "a/b", 0},  // a class never takes "/"
      {"a[!x]b", "a/b", 0},
      {"a[--0]b", "a/b", 0},
      {"a[--0]b", "a.b", 1},
  });
}

void test_escapes() {
  run_table("escape", {
      {"\\*", "*", 1},
      {"\\*", "a", 0},
      {"\\?", "?", 1},
      {"\\?", "a", 0},
      {"\\[a]", "[a]", 1},
      {"\\[a]", "a", 0},
      {"\\{a,b\\}", "{a,b}", 1},
      {"\\{a,b\\}", "a", 0},
      {"{a\\,b,c}", "a,b", 1},
      {"{a\\,b,c}", "c", 1},
      {"{a\\,b,c}", "a", 0},
      {"{a\\},b}", "a}", 1},
      {"\\\\", "\\", 1},
      {"a\\", "a\\", 1},  // a final lone backslash stands for itself
      {"\\a", "a", 1},
      {"\\*\\*", "**", 1},
      {"x\\/y", "x/y", 1},
      {"x\\/y", "d/x/y", 0},  // an escaped "/" still ties the glob to the whole path
      {"a\\*b", "a*b", 1},
      {"a\\*b", "axb", 0},
  });
}

void test_double_star() {
  run_table("double star", {
      {"**", "", 1},
      {"**", "a", 1},
      {"**", "a/b/c", 1},
      {"**/foo", "foo", 1},  // at the start: any number of directories, including none
      {"**/foo", "a/foo", 1},
      {"**/foo", "a/b/foo", 1},
      {"**/foo", "foo/a", 0},
      {"**/foo", "afoo", 0},
      {"**/foo", "a/xfoo", 0},
      {"**/foo", "/foo", 1},
      {"**/*.rs", "main.rs", 1},
      {"**/*.rs", "src/main.rs", 1},
      {"**/*.rs", "a/b/c.rs", 1},
      {"**/*.rs", "a/b/c.rsx", 0},
      {"**/*.rs", "a.rs/b", 0},
      {"a/**", "a/b", 1},  // at the end: everything under a
      {"a/**", "a/b/c/d", 1},
      {"a/**", "a", 0},
      {"a/**", "a/", 1},
      {"a/**", "ab/c", 0},
      {"a/**", "b/a/c", 0},
      {"a/**/b", "a/b", 1},  // in the middle: zero or more directories
      {"a/**/b", "a/x/b", 1},
      {"a/**/b", "a/x/y/b", 1},
      {"a/**/b", "a/xb", 0},
      {"a/**/b", "ab", 0},
      {"a/**/b", "a/b/c", 0},
      {"a/**/b", "a//b", 1},
      {"**/a/**", "a/x", 1},
      {"**/a/**", "x/a/y/z", 1},
      {"**/a/**", "a", 0},
      {"**/a/**", "x/a", 0},
      {"**/**/a", "a", 1},
      {"**/**/a", "x/y/a", 1},
      {"**/**", "x/y", 1},
      {"a/**/**/b", "a/b", 1},
      {"a/**/**/b", "a/x/b", 1},
      {"a/**/**", "a/x", 1},
      {"a/**/**", "a", 0},
      {"**/x/*.rs", "x/a.rs", 1},
      {"**/x/*.rs", "q/x/a.rs", 1},
      {"**/x/*.rs", "q/x/y/a.rs", 0},
      {"**/a", "a/b/a", 1},  // the first "a" is a directory here
      {"**/a", "a/a/b", 0},
      {"a/**/b/**/c", "a/b/c", 1},
      {"a/**/b/**/c", "a/x/b/y/c", 1},
      {"a/**/b/**/c", "a/b/b/c/c", 1},
      {"a/**/b/**/c", "a/c/b", 0},
      {"**/*a*/b", "x/yay/b", 1},
      {"**/*a*/b", "x/yay/z/b", 0},
      {"**/a*b/c", "x/ab/a_b/c", 1},  // "**" moves on after a later segment fails
      {"**/a/b", "a/a/b", 1},
      {"**/a/b", "a/a/a/b", 1},
      {"**/a/b", "a/b/a", 0},
      {"a/**/", "a/", 1},
      {"a/**/", "a/b/", 1},
      {"a/**/", "a/b", 0},
      {"src/**/*.{ts,tsx}", "src/a.ts", 1},
      {"src/**/*.{ts,tsx}", "src/x/y/b.tsx", 1},
      {"src/**/*.{ts,tsx}", "src/a.js", 0},
      {"src/**/*.{ts,tsx}", "lib/a.ts", 0},
  });
}

void test_dot_slash() {
  run_table("leading ./", {
      {"./a", "a", 1},
      {"a", "./a", 1},
      {"./a", "./a", 1},
      {"././a", "a", 1},
      {"a", "././a", 1},
      {"./*.rs", "main.rs", 1},
      {"./*.rs", "src/main.rs", 0},  // "./" ties the glob to the top directory
      {"*.rs", "./src/main.rs", 1},
      {"./src/*.rs", "./src/main.rs", 1},
      {"{./a,b}", "a", 1},
      {"{./a,b}", "x/a", 0},
      {"{./a,b}", "x/b", 1},
      {"./**", "a/b", 1},
  });
}

void test_empty_segments() {
  run_table("empty segments", {
      {"a//b", "a//b", 1},
      {"a//b", "a/b", 0},
      {"a/b", "a//b", 0},
      {"a/*/b", "a//b", 1},
      {"a/?/b", "a//b", 0},
      {"/a", "/a", 1},
      {"/a", "a", 0},
      {"a/", "a/", 1},
      {"a/", "a", 0},
      {"/", "/", 1},
      {"*/", "a/", 1},
      {"/*", "/a", 1},
      {"**/a", "x//a", 1},
      {"a/**", "a//", 1},
  });
}

void test_braces() {
  run_table("braces", {
      {"{a,b}", "a", 1},
      {"{a,b}", "b", 1},
      {"{a,b}", "c", 0},
      {"{a,b}", "ab", 0},
      {"x{a,b}y", "xay", 1},
      {"x{a,b}y", "xby", 1},
      {"x{a,b}y", "xy", 0},
      {"{a,b}{c,d}", "ac", 1},
      {"{a,b}{c,d}", "ad", 1},
      {"{a,b}{c,d}", "bc", 1},
      {"{a,b}{c,d}", "bd", 1},
      {"{a,b}{c,d}", "ab", 0},
      {"{a,{b,c}d}", "a", 1},  // nesting
      {"{a,{b,c}d}", "bd", 1},
      {"{a,{b,c}d}", "cd", 1},
      {"{a,{b,c}d}", "b", 0},
      {"{a,{b,c}d}", "ad", 0},
      {"{{a,b},{c,{d,e}}}f", "ef", 1},
      {"{{a,b},{c,{d,e}}}f", "af", 1},
      {"{{a,b},{c,{d,e}}}f", "f", 0},
      {"{,a}b", "b", 1},  // an empty alternative is kept
      {"{,a}b", "ab", 1},
      {"{a,}", "", 1},
      {"{a}", "a", 1},
      {"{}", "", 1},
      {"x{}y", "xy", 1},
      {"*.{rs,toml}", "Cargo.toml", 1},
      {"*.{rs,toml}", "main.rs", 1},
      {"*.{rs,toml}", "main.c", 0},
      {"{src,lib}/**/*.rs", "src/a.rs", 1},
      {"{src,lib}/**/*.rs", "lib/x/b.rs", 1},
      {"{src,lib}/**/*.rs", "bin/a.rs", 0},
      {"{a/b,c}", "a/b", 1},
      {"{a/b,c}", "x/c", 1},    // each alternative follows its own rule: "c" has no "/"
      {"{a/b,c}", "x/a/b", 0},  // "a/b" has one
      {"*{a,b}", "xa", 1},
      {"*{a,b}", "xb", 1},
      {"*{a,b}", "xc", 0},
      {"{a,b}*", "ax", 1},
      {"{*.rs,*.md}", "x.md", 1},
      {"{?,??}", "ab", 1},
      {"{?,??}", "abc", 0},
      {"{[ab],c}d", "bd", 1},
      {"a{b,c}{d,e}f", "acef", 1},
      {"a{b,c}{d,e}f", "acf", 0},
      // What stands before a group goes in front of every alternative, at every depth.
      {"x{a,b{c,d}e}y{f,g}", "xayf", 1},
      {"x{a,b{c,d}e}y{f,g}", "xayg", 1},
      {"x{a,b{c,d}e}y{f,g}", "xbceyf", 1},
      {"x{a,b{c,d}e}y{f,g}", "xbdeyg", 1},
      {"x{a,b{c,d}e}y{f,g}", "xbeyf", 0},
      {"x{a,b{c,d}e}y{f,g}", "xaeyf", 0},
      {"x{a,b{c,d}e}y{f,g}", "ayf", 0},
      {"x{a,b{c,d}e}y{f,g}", "xbceyfg", 0},
      {"{a,{b,{c,{d,e}}}}z", "az", 1},
      {"{a,{b,{c,{d,e}}}}z", "cz", 1},
      {"{a,{b,{c,{d,e}}}}z", "ez", 1},
      {"{a,{b,{c,{d,e}}}}z", "z", 0},
      {"p{{a,b},c}q", "paq", 1},  // a group that starts an alternative
      {"p{{a,b},c}q", "pbq", 1},
      {"p{{a,b},c}q", "pcq", 1},
      {"p{{a,b},c}q", "pq", 0},
      // A group without a comma only groups: its braces go, its text stays.
      {"a{b}c", "abc", 1},
      {"a{b}c", "a{b}c", 0},
      {"{a{b}c,d}", "abc", 1},
      {"{a{b}c,d}", "d", 1},
      {"{a{b}c,d}", "ac", 0},
      {"{{a,b}}", "b", 1},
      {"{{a,b}}", "ab", 0},
      {"{{{a}},{b}}", "a", 1},
      {"{{{a}},{b}}", "b", 1},
      {"x{}{,}y", "xy", 1},
      {"{a,b}{}{c}", "bc", 1},
      {"{a,b}{}{c}", "b", 0},
  });
}

// Every string a glob of nested groups stands for, against a list worked out by hand: each one
// matches, and nothing next to them does.
void test_brace_products() {
  const std::string glob = "{a,b{c,d{e,f}g}h}-{i,{j,k}l}";
  const std::vector<std::string> left = {"a", "bch", "bdegh", "bdfgh"};
  const std::vector<std::string> right = {"i", "jl", "kl"};
  for (const std::string& l : left) {
    for (const std::string& r : right) CHECK_EQ(match(glob, l + "-" + r), 1);
  }
  for (const char* miss : {"a-", "-i", "bh-i", "bdgh-i", "bdeh-i", "bdefgh-i", "a-j", "a-l", "a-jkl", "ah-i", "a-il"}) {
    CHECK_EQ(match(glob, miss), 0);
  }
}

void test_malformed() {
  for (const char* glob : {"[", "[a", "[!", "[^", "[]", "[!]", "a[b", "x/[a-", "[a\\]", "{a,[b}"}) {
    CHECK_EQ(match(glob, "a"), RCE_E_INVAL);
  }
  for (const char* glob : {"{", "{a", "{a,b", "a{b{c}", "{a,{b,c}", "x/{a,b/y"}) {
    CHECK_EQ(match(glob, "a"), RCE_E_INVAL);
  }
  CHECK_EQ(match("\\[", "["), 1);  // escaped, so not an opening bracket
  CHECK_EQ(match("\\{", "{"), 1);
  CHECK_EQ(match("a", "a", 0x80), RCE_E_INVAL);  // unknown flag
  CHECK_EQ(rce_glob_match(nullptr, 3, "a", 1, 0), RCE_E_INVAL);
  CHECK_EQ(rce_glob_match("a", 1, nullptr, 3, 0), RCE_E_INVAL);
  CHECK_EQ(rce_glob_match(nullptr, 0, nullptr, 0, 0), 1);  // empty glob, empty path
  CHECK_EQ(rce_glob_match(nullptr, 0, "a", 1, 0), 0);

  rce::Glob g;
  std::string error;
  CHECK(!rce::Glob::compile("a[b", 0, &g, &error));
  CHECK(error.find("unclosed '['") != std::string::npos);
  error.clear();
  CHECK(!rce::Glob::compile("a{b", 0, &g, &error));
  CHECK(error.find("unclosed '{'") != std::string::npos);
  CHECK(!rce::Glob::compile("a{b", 0, &g, nullptr));  // a null error pointer is fine
  CHECK(!rce::Glob::compile("a", 0, nullptr, &error));
}

std::string repeat(std::string_view piece, size_t times) {
  std::string out;
  for (size_t i = 0; i < times; i++) out += piece;
  return out;
}

void test_expansion_limit() {
  const std::string two_to_8 = repeat("{a,b}", 8);  // 256 alternatives: allowed
  CHECK_EQ(match(two_to_8, "abababab"), 1);
  CHECK_EQ(match(two_to_8, "bbbbbbbb"), 1);
  CHECK_EQ(match(two_to_8, "abababa"), 0);
  CHECK_EQ(match(repeat("{a,b}", 9), "ababababa"), RCE_E_LIMIT);  // 512

  std::string flat = "{";
  for (int i = 0; i < 256; i++) flat += (i == 0 ? "" : ",") + std::string("n") + std::to_string(i);
  CHECK_EQ(match(flat + "}", "n255"), 1);  // 256 in one group
  CHECK_EQ(match(flat + "}", "n256"), 0);
  CHECK_EQ(match(flat + ",n256}", "n256"), RCE_E_LIMIT);  // 257

  // 16 * 16 = 256 is allowed; one more alternative in either group is not.
  const std::string sixteen = "{0,1,2,3,4,5,6,7,8,9,a,b,c,d,e,f}";
  CHECK_EQ(match(sixteen + sixteen, "f0"), 1);
  CHECK_EQ(match(sixteen + "{0,1,2,3,4,5,6,7,8,9,a,b,c,d,e,f,g}", "f0"), RCE_E_LIMIT);
  // Nested groups add up: 255 + 2 = 257.
  std::string nested = "{";
  for (int i = 0; i < 255; i++) nested += "n" + std::to_string(i) + ",";
  CHECK_EQ(match(nested + "{x,y}}", "x"), RCE_E_LIMIT);
  CHECK_EQ(match(nested + "x}", "x"), 1);

  rce::Glob g;
  std::string error;
  CHECK(!rce::Glob::compile(repeat("{a,b}", 9), 0, &g, &error));
  CHECK(error.find("256") != std::string::npos);
  // Sixty groups would be 2^60 globs; the limit has to stop that long before it is built.
  CHECK_EQ(match(repeat("{a,b}", 60), "a"), RCE_E_LIMIT);

  // What counts is the number of strings, not what they say or how the groups are arranged.
  CHECK_EQ(match(repeat("{,}", 8) + "a", "a"), 1);
  CHECK_EQ(match(repeat("{,}", 9) + "a", "a"), RCE_E_LIMIT);
  CHECK_EQ(match(two_to_8 + "{c}{}", "ababababc"), 1);  // a group of one multiplies by one
  CHECK_EQ(match("{" + sixteen + sixteen + "}", "f0"), 1);
  CHECK_EQ(match("{x," + sixteen + sixteen + "}", "f0"), RCE_E_LIMIT);  // 1 + 256
  CHECK_EQ(match("{" + sixteen + "," + sixteen + "}{0,1,2,3,4,5,6,7}", "f7"), 1);  // (16 + 16) * 8
  CHECK_EQ(match("{" + sixteen + "," + sixteen + ",x}{0,1,2,3,4,5,6,7}", "f7"), RCE_E_LIMIT);
  // The first thing wrong, reading from the left, is what gets reported.
  CHECK_EQ(match(repeat("{a,b}", 9) + "[", "a"), RCE_E_LIMIT);
  CHECK_EQ(match("[" + repeat("{a,b}", 9), "a"), RCE_E_INVAL);
}

void test_icase() {
  CHECK_EQ(match("*.RS", "main.rs"), 0);
  run_table("icase", {
      {"*.RS", "main.rs", 1},
      {"*.rs", "MAIN.RS", 1},
      {"README", "readme", 1},
      {"readme.MD", "ReadMe.md", 1},
      {"[a-c]", "B", 1},
      {"[A-C]", "b", 1},
      {"[!a-c]", "B", 0},
      {"[!a-c]", "D", 1},
      {"SRC/**/Foo", "src/x/foo", 1},
      {"**/*.RS", "a/b.rs", 1},
      {"Dir/**", "dir/x", 1},
      {"**/NAME", "x/name", 1},
      {"a?C", "AbC", 1},
      {"{Foo,BAR}", "bar", 1},
      {"\xC3\x89", "\xC3\xA9", 0},  // only ASCII is folded
      {"\xC3\x89", "\xC3\x89", 1},
      {"[\xC3\x89]", "\xC3\xA9", 0},
      {"x_y", "X_Y", 1},
      {"[_]", "_", 1},
      {"[@-Z]", "`", 0},  // folding must not drag in the characters between the two cases
      {"[@-Z]", "{", 0},
      {"[@-Z]", "q", 1},
  }, RCE_GLOB_ICASE);
}

void test_glob_class() {
  const auto has_separator = [](std::string_view pattern) {
    rce::Glob g;
    CHECK(rce::Glob::compile(pattern, 0, &g, nullptr));
    return g.has_separator();
  };
  CHECK(!has_separator("*.rs"));
  CHECK(has_separator("src/*.rs"));
  CHECK(has_separator("{a,b/c}"));
  CHECK(!has_separator("{a,b}"));
  CHECK(!has_separator("**"));
  CHECK(has_separator("**/a"));
  CHECK(has_separator("./a"));
  CHECK(has_separator("a\\/b"));
  CHECK(!has_separator("[/]"));

  rce::Glob empty;
  CHECK(!empty.matches("a"));
  CHECK(!empty.matches_path("a"));
  CHECK(!empty.matches_name("a"));
  CHECK(!empty.has_separator());

  rce::Glob g;
  CHECK(rce::Glob::compile("*.rs", 0, &g, nullptr));
  CHECK(g.matches("src/main.rs"));
  CHECK(!g.matches_path("src/main.rs"));  // the whole path, and "*" stops at "/"
  CHECK(g.matches_path("main.rs"));
  CHECK(g.matches_path("./main.rs"));
  CHECK(g.matches_name("main.rs"));
  CHECK(!g.matches_name("main.c"));

  rce::Glob moved(std::move(g));
  CHECK(moved.matches("a.rs"));
  rce::Glob assigned;
  assigned = std::move(moved);
  CHECK(assigned.matches("a.rs"));

  // A failed compile leaves the target as it was.
  CHECK(!rce::Glob::compile("[", 0, &assigned, nullptr));
  CHECK(assigned.matches("a.rs"));

  rce::Glob deep;
  CHECK(rce::Glob::compile("src/*.rs", 0, &deep, nullptr));
  CHECK(!deep.matches_name("main.rs"));
  CHECK(rce::Glob::compile("**/main.rs", 0, &deep, nullptr));
  CHECK(deep.matches_name("main.rs"));
  CHECK(deep.matches_path("a/b/main.rs"));
}

// The quick answers for common shapes must agree with the general matcher. A one-member class
// keeps a glob out of the quick paths without changing what it means.
void test_shapes_agree() {
  const std::vector<std::pair<const char*, const char*>> twins = {
      {"*.rs", "*[.]rs"},       {"**/*.rs", "**/*[.]rs"}, {"dir/**", "[d]ir/**"},
      {"**/name", "**/[n]ame"}, {"name", "[n]ame"},       {"**/a/name", "**/a/[n]ame"},
      {"a/b/**", "a/[b]/**"},   {"*.tar.gz", "*.tar[.]gz"},
  };
  const std::vector<const char*> paths = {
      "",          "name",       "a/name",  "a/b/name", "xname",   "a/xname", "name/x",  "x.rs",      "a/x.rs",
      "a/b/x.rs",  ".rs",        "a/.rs",   "x.rsx",    "x.rs/y",  "dir",     "dir/",    "dir/x",     "dir/x/y",
      "xdir/y",    "a/dir/y",    "a/b",     "a/b/",     "a/b/c",   "a/b/c/d", "/",       "/name",     "a//name",
      "NAME",      "X.RS",       "DIR/x",   "rs",       "a/name/", "n",       "a/a/name", "x/a/name", "a",
  };
  for (const auto& [quick, slow] : twins) {
    for (uint32_t flags : {0u, RCE_GLOB_ICASE}) {
      for (const char* path : paths) {
        const int a = whole(quick, path, flags);
        const int b = whole(slow, path, flags);
        check_count++;
        if (a != b || a < 0) {
          check_failures++;
          std::fprintf(stderr, "FAIL shapes: \"%s\" gives %d, \"%s\" gives %d on \"%s\" (flags %u)\n", quick, a, slow,
                       b, path, flags);
        }
      }
    }
  }
}

// Bytes above ASCII as \xHH, so that a failure can be read.
std::string shown(std::string_view bytes) {
  std::string out;
  char hex[8];
  for (const unsigned char c : bytes) {
    if (c < 0x80) {
      out.push_back(static_cast<char>(c));
    } else {
      std::snprintf(hex, sizeof hex, "\\x%02X", static_cast<unsigned>(c));
      out += hex;
    }
  }
  return out;
}

// The quick answers against the general matcher again, this time on generated globs and on paths
// that are not always UTF-8 (the table above is all ASCII, and so were the globset and Python
// comparisons; that is how a quick answer that looked inside a character went unseen). Writing
// one literal "x" as "[x]" means the same and keeps a glob out of the quick shapes.
void test_shapes_agree_on_any_bytes() {
  const std::vector<std::string> atoms = {"*", "*", "**/", "/**", "**", "?",    "a",            "B",   "/",
                                          "\xC3\xA9", "\xA9", "\xFF", ".", "x", "x", "\xE2\x82\xAC", "\x82"};
  const std::vector<std::string> bits = {"a", "b", "A", "/", "x", "X", ".", "\xC3\xA9", "\xA9", "\xFF",
                                         "\xE2\x82\xAC", "\x82", "\xC3"};
  uint64_t state = 0x9E3779B97F4A7C15ull;
  const auto next = [&state] {
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    return state * 0x2545F4914F6CDD1Dull;
  };
  const auto pick = [&next](const std::vector<std::string>& from) -> const std::string& {
    return from[next() % from.size()];
  };
  int compared = 0, matched = 0;
  for (int round = 0; round < 40000; round++) {
    std::vector<std::string> used;
    std::string glob;
    for (size_t left = 1 + next() % 5; left > 0; left--) {
      used.push_back(pick(atoms));
      glob += used.back();
    }
    const size_t at = glob.find('x');
    if (at == std::string::npos) continue;
    const std::string twin = glob.substr(0, at) + "[x]" + glob.substr(at + 1);
    const uint32_t flags = next() % 3 == 0 ? RCE_GLOB_ICASE : 0;
    rce::Glob quick, slow;
    if (!rce::Glob::compile(glob, flags, &quick, nullptr) || !rce::Glob::compile(twin, flags, &slow, nullptr)) {
      CHECK(false);
      continue;
    }
    for (int k = 0; k < 4; k++) {
      // A path grown from the glob, so that about half of them match.
      std::string path;
      for (const std::string& atom : used) {
        const size_t fill = next() % 3;
        if (atom == "*" || atom == "**") {
          for (size_t j = 0; j < fill; j++) path += pick(bits);
        } else if (atom == "**/") {
          for (size_t j = 0; j < fill; j++) path += pick(bits) + "/";
        } else if (atom == "/**") {
          path += "/";
          for (size_t j = 0; j < fill; j++) path += pick(bits);
        } else if (atom == "?") {
          path += pick(bits);
        } else if (next() % 16 != 0) {
          path += atom;
        }
      }
      compared++;
      matched += quick.matches_path(path);
      const bool same = quick.matches_path(path) == slow.matches_path(path) &&
                        quick.matches(path) == slow.matches(path) &&
                        quick.matches_name(path) == slow.matches_name(path);
      check_count++;
      if (!same) {
        check_failures++;
        std::fprintf(stderr, "FAIL shapes: \"%s\" and \"%s\" differ on \"%s\" (flags %u)\n", shown(glob).c_str(),
                     shown(twin).c_str(), shown(path).c_str(), flags);
      }
    }
  }
  CHECK(compared > 30000);  // about three globs in ten have an "x" to rewrite
  CHECK(matched > compared / 4);
}

long elapsed_ms(std::chrono::steady_clock::time_point since) {
  return static_cast<long>(
      std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - since).count());
}

// Globs that send a backtracking matcher into exponential time. Each has to fail, and fast; the
// limit is far above what the matcher needs so that a busy machine does not trip it.
void test_no_blowup() {
  const auto start = std::chrono::steady_clock::now();
  CHECK_EQ(match(repeat("a*", 24) + "b", repeat("a", 4000)), 0);
  CHECK_EQ(match(repeat("*a", 24) + "*", repeat("a", 4000)), 1);
  CHECK_EQ(match(repeat("?*", 30) + "x", repeat("a", 4000)), 0);
  const std::string deep_path = repeat("a/", 1500) + "a";
  CHECK_EQ(match(repeat("**/a/", 12) + "b", deep_path), 0);
  CHECK_EQ(match(repeat("**/a/", 12) + "a", deep_path), 1);
  CHECK_EQ(match(repeat("**/*a*/", 8) + "b", deep_path), 0);
  CHECK_EQ(match("**/" + repeat("a/", 20) + "b", deep_path), 0);
  CHECK(elapsed_ms(start) < 5000);
}

bool sanitized() {
#if defined(__SANITIZE_ADDRESS__) || defined(__SANITIZE_THREAD__)
  return true;
#elif defined(__has_feature)
  return __has_feature(address_sanitizer) || __has_feature(thread_sanitizer) ||
         __has_feature(undefined_behavior_sanitizer);
#else
  return false;
#endif
}

// Brace expansion once built its strings while it counted them, and every "}" copied all of them:
// time quadratic in the number of groups. The first two globs below, 90 kilobytes each, took
// three and four seconds to compile, and at 300 kilobytes most of a minute. Counting first makes
// it a matter of milliseconds, and the answers stay the same.
void test_expansion_cost() {
  const std::string wide = repeat("{a,b}", 8);  // 256 alternatives
  const size_t n = 30000;
  const auto start = std::chrono::steady_clock::now();

  // Groups of one after the 256: nothing is multiplied, so the limit is not reached.
  rce::Glob flat;
  CHECK(rce::Glob::compile(wide + repeat("{c}", n), 0, &flat, nullptr));
  CHECK(flat.matches_path("abababab" + repeat("c", n)));
  CHECK(flat.matches_path("bbbbbbbb" + repeat("c", n)));
  CHECK(!flat.matches_path("abababab" + repeat("c", n - 1)));
  CHECK(!flat.matches_path("abababa" + repeat("c", n)));

  // The same 256 at the bottom of deep nesting, with text in front of every level.
  rce::Glob nested;
  CHECK(rce::Glob::compile(repeat("x{", n) + wide + repeat("}", n), 0, &nested, nullptr));
  CHECK(nested.matches_path(repeat("x", n) + "babababa"));
  CHECK(!nested.matches_path(repeat("x", n - 1) + "babababa"));
  CHECK(!nested.matches_path(repeat("x", n) + "bababab"));

  // A comma at the bottom of the nesting: every level above carries both strings.
  rce::Glob forked;
  CHECK(rce::Glob::compile(repeat("x{", n) + "a,b}" + repeat("y}", n - 1), 0, &forked, nullptr));
  CHECK(forked.matches_path(repeat("x", n) + "a" + repeat("y", n - 1)));
  CHECK(forked.matches_path(repeat("x", n) + "b" + repeat("y", n - 1)));
  CHECK(!forked.matches_path(repeat("x", n) + "ab" + repeat("y", n - 1)));
  CHECK(!forked.matches_path(repeat("x", n) + "a" + repeat("y", n)));

  const long ms = elapsed_ms(start);
  std::fprintf(stderr, "     three globs of %zu groups each expanded and matched in %ld ms\n", n, ms);
  CHECK(ms < (sanitized() ? 60000 : 2000));
}

void test_big_inputs() {
  // Nesting depth comes from the caller; it must not become stack depth.
  const size_t depth = 50000;
  const std::string nested = repeat("{", depth) + "a" + repeat("}", depth);
  CHECK_EQ(match(nested, "a"), 1);
  CHECK_EQ(match(nested, "b"), 0);
  CHECK_EQ(match(repeat("{", depth) + "a", "a"), RCE_E_INVAL);

  const std::string name = repeat("x", 100000);
  CHECK_EQ(match(name, name), 1);
  CHECK_EQ(match(name + "?", name), 0);
  CHECK_EQ(match("*" + name, "y" + name), 1);
}

// One compiled glob, many threads: a Glob is immutable once built.
void test_threads() {
  rce::Glob g;
  CHECK(rce::Glob::compile("src/**/*.{rs,toml}", 0, &g, nullptr));
  const std::vector<std::pair<const char*, bool>> paths = {
      {"src/main.rs", true}, {"src/a/b/Cargo.toml", true}, {"src/a/b/c.txt", false}, {"lib/main.rs", false}};
  std::vector<int> wrong(4, 0);
  std::vector<std::thread> threads;
  for (size_t t = 0; t < wrong.size(); t++) {
    threads.emplace_back([&g, &paths, &wrong, t] {
      for (int round = 0; round < 2000; round++) {
        for (const auto& [path, want] : paths) {
          if (g.matches(path) != want) wrong[t]++;
          const int32_t fresh = rce_glob_match("**/*.rs", 7, path, std::strlen(path), 0);
          if (fresh != (std::string_view(path).ends_with(".rs") ? 1 : 0)) wrong[t]++;
        }
      }
    });
  }
  for (auto& thread : threads) thread.join();
  for (const int count : wrong) CHECK_EQ(count, 0);
}

// Arbitrary bytes as glob and as path: any answer is fine as long as it is 1, 0 or an error, the
// same on a second call, and reached without reading out of bounds (the sanitizer runs check that).
void test_random_bytes() {
  const char alphabet[] = "ab/*?[]{},\\!^-.\xC3\xA9\xFF\x80\xE2\x82";
  uint64_t state = 0x9E3779B97F4A7C15ull;
  const auto next = [&state] {
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    return state * 0x2545F4914F6CDD1Dull;
  };
  const auto random_bytes = [&](size_t max) {
    std::string out;
    const size_t len = next() % (max + 1);
    for (size_t i = 0; i < len; i++) out.push_back(alphabet[next() % (sizeof alphabet - 1)]);
    return out;
  };
  int compiled = 0, matched = 0;
  for (int i = 0; i < 20000; i++) {
    const std::string glob = random_bytes(12), path = random_bytes(10);
    const uint32_t flags = next() % 4 == 0 ? RCE_GLOB_ICASE : 0;
    const int32_t got = match(glob, path, flags);
    CHECK(got == 1 || got == 0 || got == RCE_E_INVAL || got == RCE_E_LIMIT);
    CHECK_EQ(match(glob, path, flags), got);
    compiled += got >= 0;
    matched += got == 1;
  }
  CHECK(compiled > 5000);  // the alphabet is not so hostile that nothing compiles
  CHECK(matched > 100);
}

// Cases that the differential run against globset turned up or pinned down.
void test_differential_cases() {
  run_whole("diff", {
      {"**/**", "", 1},
      {"**/**", "a/b", 1},
      {"*/**", "a/", 1},
      {"*/**", "a", 0},
      {"**/*", "a/b/", 1},
      {"**/?", "a/b/", 0},
      {"a/**/*", "a/", 1},
      {"a/**/*", "a", 0},
      {"**/a/**/a", "a/a", 1},
      {"**/a/**/a", "a/b/a", 1},
      {"**/a/**/a", "a", 0},
      {"*a/**/b*", "xa/y/bz", 1},
      {"*a/**/b*", "xa/y/z", 0},
      {"**/[ab]*/?c", "x/b/dc", 1},
      {"**/[ab]*/?c", "x/c/dc", 0},
  });
  // Where globset and this matcher part ways on purpose. The generator kept these out; they are
  // pinned here so the difference stays a decision.
  run_whole("diff, ours", {
      // Inside a group globset takes "**" after an escaped "{" or "," for the start of an
      // alternative. Here an escaped character is plain text wherever it stands.
      {"{\\{**/a,b}", "{x/a", 1},
      {"{\\{**/a,b}", "{x/y/a", 0},
      {"{\\,**/a,b}", ",x/a", 1},
      // globset lets a negated class take "/".
      {"a[!b]c", "a/c", 0},
      // globset reads "**/" alone as everything; here it is nothing, or anything ending in "/".
      {"**/", "a/", 1},
      {"**/", "a", 0},
      {"**/", "", 1},
      // globset drops an empty alternative unless asked to keep it.
      {"a{,b}", "a", 1},
      // globset decides what "**" means before it looks at braces; here braces go first.
      {"a/{**,b}", "a/x/y", 1},
      {"{a/,b}**", "a/x/y", 1},
      {"{a/,b}**", "bxy", 1},
      {"{a/,b}**", "b/x", 0},
      {"*{*,x}", "a/b", 1},
      // globset rejects these; here a reversed range is empty and a stray "}" is text.
      {"[z-a]", "m", 0},
      {"a}b", "a}b", 1},
      // globset has no escapes inside a class.
      {"[\\]]", "]", 1},
      {"[\\]]", "\\", 0},
  });
}

void test_compiled_glob_abi() {
  rce_glob* glob = nullptr;
  rce_buf err{};
  CHECK_EQ(rce_glob_new("**/*.rs", 7, 0, &glob, &err), RCE_OK);
  CHECK(glob != nullptr);
  CHECK_EQ(rce_glob_test(glob, "src/main.rs", 11), 1);
  CHECK_EQ(rce_glob_test(glob, "main.rs", 7), 1);
  CHECK_EQ(rce_glob_test(glob, "src/main.c", 10), 0);
  CHECK_EQ(rce_glob_test(glob, nullptr, 1), RCE_E_INVAL);
  std::atomic<int> failures{0};
  std::vector<std::thread> threads;
  for (int i = 0; i < 4; i++) {
    threads.emplace_back([&] {
      for (int j = 0; j < 1000; j++) {
        if (rce_glob_test(glob, "src/main.rs", 11) != 1 || rce_glob_test(glob, "src/main.c", 10) != 0) failures++;
      }
    });
  }
  for (std::thread& thread : threads) thread.join();
  CHECK_EQ(failures.load(), 0);
  rce_glob_free(glob);
  rce_glob_free(nullptr);
  rce_buf_free(&err);

  glob = nullptr;
  CHECK_EQ(rce_glob_new("[", 1, 0, &glob, &err), RCE_E_INVAL);
  CHECK(glob == nullptr);
  CHECK(err.len > 0);
  rce_buf_free(&err);
  CHECK_EQ(rce_glob_new("*.rs", 4, 0, nullptr, nullptr), RCE_E_INVAL);
  CHECK_EQ(rce_glob_test(nullptr, "x", 1), RCE_E_INVAL);
}

}  // namespace

int main() {
  RUN(test_literals);
  RUN(test_star);
  RUN(test_question_mark);
  RUN(test_utf8);
  RUN(test_classes);
  RUN(test_escapes);
  RUN(test_double_star);
  RUN(test_dot_slash);
  RUN(test_empty_segments);
  RUN(test_braces);
  RUN(test_brace_products);
  RUN(test_malformed);
  RUN(test_expansion_limit);
  RUN(test_icase);
  RUN(test_glob_class);
  RUN(test_compiled_glob_abi);
  RUN(test_shapes_agree);
  RUN(test_shapes_agree_on_any_bytes);
  RUN(test_no_blowup);
  RUN(test_expansion_cost);
  RUN(test_big_inputs);
  RUN(test_threads);
  RUN(test_random_bytes);
  RUN(test_differential_cases);
  return check_done();
}
