// Tests for fuzzy ranking: the scores fzf's rules give, the ordering built on them, and the C entry.
#include "check.hpp"
#include "fuzzy.hpp"
#include "recode_engine.h"

#include <algorithm>
#include <chrono>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

namespace {

using Views = std::vector<std::string_view>;
using Positions = std::vector<uint32_t>;

// fzf's numbers in the path scheme, to keep the expectations below readable.
constexpr int kMatch = 16, kGapStart = -3, kGapMore = -1;
constexpr int kBoundary = 8, kNonWord = 8, kCamel = 7, kRun = 4, kAfterSlash = 9, kAfterSpace = 8;
constexpr int kBasename = 16;

// The plain fzf score of `query` in `text`, or -1 when it does not match.
int32_t raw(std::string_view text, std::string_view query) {
  int32_t score = 0;
  return rce::fuzzy_score(text, query, &score, nullptr) ? score : -1;
}

Positions where(std::string_view text, std::string_view query) {
  Positions positions;
  int32_t score = 0;
  if (!rce::fuzzy_score(text, query, &score, &positions)) positions.clear();
  return positions;
}

std::string rank_json(std::string_view candidates, std::string_view query, uint32_t limit) {
  rce_buf out{};
  const rce_status status =
      rce_fuzzy_rank(candidates.data(), candidates.size(), query.data(), query.size(), limit, &out);
  std::string json = status == RCE_OK ? std::string(reinterpret_cast<const char*>(out.ptr), out.len)
                                      : "status " + std::to_string(status);
  rce_buf_free(&out);
  return json;
}

char lower(char c) { return c >= 'A' && c <= 'Z' ? static_cast<char>(c + 32) : c; }

// Do the positions name the query's characters, in order, in an ASCII candidate?
bool positions_spell(std::string_view candidate, std::string_view query, const Positions& positions) {
  if (positions.size() != query.size()) return false;
  for (size_t i = 0; i < positions.size(); i++) {
    if (i > 0 && positions[i] <= positions[i - 1]) return false;
    if (positions[i] >= candidate.size() || lower(candidate[positions[i]]) != lower(query[i])) return false;
  }
  return true;
}

// Scores worked out by hand from fzf's rules. The texts are the ones fzf's own tests use; the
// values differ from fzf's defaults only where the path scheme does (a text starts as if after
// "/", and a space is worth no more than other punctuation).
void test_fzf_scores() {
  CHECK_EQ(raw("fooBarbaz1", "obz"), kMatch * 3 + kCamel + kGapStart + kGapMore * 3);
  CHECK(where("fooBarbaz1", "obz") == Positions({2, 3, 8}));

  CHECK_EQ(raw("foo bar baz", "fbb"), kMatch * 3 + kAfterSlash * 2 + kAfterSpace * 2 + kGapStart * 2 + kGapMore * 4);
  CHECK(where("foo bar baz", "fbb") == Positions({0, 4, 8}));

  CHECK_EQ(raw("/AutomatorDocument.icns", "rdoc"), kMatch * 4 + kCamel + kRun * 2);
  CHECK(where("/AutomatorDocument.icns", "rdoc") == Positions({9, 10, 11, 12}));

  // A run keeps the bonus of the character it started on.
  CHECK_EQ(raw("/man1/zshcompctl.1", "zshc"), kMatch * 4 + kAfterSlash * 2 + kAfterSlash * 3);
  CHECK(where("/man1/zshcompctl.1", "zshc") == Positions({6, 7, 8, 9}));

  // Leaving the run for the "c" after the slash beats staying in "zsh" and taking a later "c".
  CHECK_EQ(raw("/.oh-my-zsh/cache", "zshc"), kMatch * 4 + kBoundary * 2 + kBoundary * 2 + kGapStart + kAfterSlash);
  CHECK(where("/.oh-my-zsh/cache", "zshc") == Positions({8, 9, 10, 12}));

  CHECK_EQ(raw("ab0123 456", "12356"), kMatch * 5 + kRun * 3 + kGapStart + kGapMore);
  CHECK(where("ab0123 456", "12356") == Positions({3, 4, 5, 8, 9}));

  // A digit after a letter starts a word, like a camelCase hump.
  CHECK_EQ(raw("abc123 456", "12356"), kMatch * 5 + kCamel * 2 + kCamel * 2 + kRun + kGapStart + kGapMore);

  CHECK_EQ(raw("foo/bar/baz", "fbb"), kMatch * 3 + kAfterSlash * 2 + kAfterSlash * 2 + kGapStart * 2 + kGapMore * 4);
  CHECK(where("foo/bar/baz", "fbb") == Positions({0, 4, 8}));

  CHECK_EQ(raw("fooBarBaz", "fbb"), kMatch * 3 + kAfterSlash * 2 + kCamel * 2 + kGapStart * 2 + kGapMore * 2);
  CHECK(where("fooBarBaz", "fbb") == Positions({0, 3, 6}));

  CHECK_EQ(raw("foo barbaz", "fbb"), kMatch * 3 + kAfterSlash * 2 + kAfterSpace + kGapStart * 2 + kGapMore * 3);
  CHECK(where("foo barbaz", "fbb") == Positions({0, 4, 7}));

  CHECK_EQ(raw("fooBar Baz", "foob"), kMatch * 4 + kAfterSlash * 2 + kAfterSlash * 3);
  CHECK(where("fooBar Baz", "foob") == Positions({0, 1, 2, 3}));

  // The "-" starts a new run because its own bonus beats the one the run began with.
  CHECK_EQ(raw("xFoo-Bar Baz", "foo-b"), kMatch * 5 + kCamel * 2 + kCamel * 2 + kNonWord + kBoundary);
  CHECK(where("xFoo-Bar Baz", "foo-b") == Positions({1, 2, 3, 4, 5}));
}

void test_bonuses() {
  // Where the second character sits decides the score: after "/", after punctuation, on a
  // camelCase hump, or in the middle of a word.
  CHECK_EQ(raw("foo/bar", "fb"), kMatch * 2 + kAfterSlash * 2 + kGapStart + kGapMore * 2 + kAfterSlash);
  CHECK_EQ(raw("foo_bar", "fb"), kMatch * 2 + kAfterSlash * 2 + kGapStart + kGapMore * 2 + kBoundary);
  CHECK_EQ(raw("fooBar", "fb"), kMatch * 2 + kAfterSlash * 2 + kGapStart + kGapMore + kCamel);
  CHECK_EQ(raw("foobar", "fb"), kMatch * 2 + kAfterSlash * 2 + kGapStart + kGapMore);
  CHECK(raw("foo/bar", "fb") > raw("foo_bar", "fb"));
  CHECK(raw("foo_bar", "fb") == raw("fooBar", "fb"));  // one more gap character, one more bonus point
  CHECK(raw("fooBar", "fb") > raw("foobar", "fb"));
  CHECK_EQ(raw("foo.bar", "fb"), raw("foo-bar", "fb"));
  CHECK_EQ(raw("foo2", "f2"), kMatch * 2 + kAfterSlash * 2 + kGapStart + kGapMore + kCamel);

  // A one-character query takes the best place, not the first.
  CHECK_EQ(raw("x.a/a", "a"), kMatch + kAfterSlash * 2);
  CHECK(where("x.a/a", "a") == Positions({4}));
  CHECK(where("a/a", "a") == Positions({0}));  // equal scores: the earlier place

  // A gap costs 3 to open and 1 for each further character.
  CHECK_EQ(raw("a-b", "ab") - raw("a--b", "ab"), 1);
  CHECK_EQ(raw("a---b", "ab"), kMatch * 2 + kAfterSlash * 2 + kGapStart + kGapMore * 2 + kBoundary);
  // Consecutive characters beat the same characters spread out.
  CHECK(raw("xabcx", "abc") > raw("xaxbxcx", "abc"));
}

void test_smart_case() {
  CHECK_EQ(raw("fooBarbaz", "oBz"), kMatch * 3 + kCamel + kGapStart + kGapMore * 3);
  CHECK_EQ(raw("fooBarbaz", "oBZ"), -1);  // a capital in the query makes every character exact
  CHECK_EQ(raw("foobarbaz", "oBz"), -1);
  CHECK(raw("FooBarBaz", "fbb") > 0);  // no capital: case is ignored
  CHECK(raw("FOO.RS", "foo") > 0);
  CHECK(raw("Foo Bar Baz", "FBB") > 0);
  CHECK_EQ(raw("foo bar baz", "FBB"), -1);
  CHECK(where("xAbc", "abc") == Positions({1, 2, 3}));

  const Views files = {"src/readme.md", "README.md", "docs/Readme.txt"};
  CHECK_EQ(rce::fuzzy_rank(files, "readme", 0).size(), size_t{3});
  const auto exact = rce::fuzzy_rank(files, "README", 0);
  CHECK_EQ(exact.size(), size_t{1});
  CHECK_EQ(exact[0].index, 1u);
  const auto mixed = rce::fuzzy_rank(files, "Readme", 0);
  CHECK_EQ(mixed.size(), size_t{1});
  CHECK_EQ(mixed[0].index, 2u);
}

void test_folded_byte_search() {
  // The second search starts just after 'x'. Vary its alignment, the number of
  // full blocks and the tail. No terminator or padding belongs to the view.
  for (uint32_t start = 1; start <= 16; start++) {
    for (uint32_t len = 0; len <= 48; len++) {
      std::vector<char> bytes(start + len, '.');
      bytes[start - 1] = 'x';
      const std::string_view path(bytes.data(), bytes.size());
      CHECK_EQ(raw(path, "xm"), -1);
      for (uint32_t i = 0; i < len; i++) {
        bytes[start + i] = (i + start) % 2 ? 'M' : 'm';
        CHECK(where(path, "xm") == Positions({start - 1, start + i}));
        bytes[start + i] = '.';
      }
    }
  }

  // The first hit must win even when both cases occur in the same block.
  CHECK(where("..............Mm...............", "mm") == Positions({14, 15}));
  CHECK(where("...............mM..............", "mm") == Positions({15, 16}));
  CHECK(where("..............éM", "m") == Positions({16}));
  CHECK_EQ(raw("X...............M", "Xm"), -1);
  CHECK_EQ(raw("................@", "`"), -1);
  CHECK_EQ(raw("................[", "{"), -1);
}

void test_no_match() {
  CHECK_EQ(raw("abc", "abcd"), -1);
  CHECK_EQ(raw("abc", "cb"), -1);  // order matters
  CHECK_EQ(raw("", "a"), -1);
  CHECK_EQ(raw("abc", ""), -1);  // fuzzy_score has nothing to score for an empty query
  CHECK_EQ(raw("abc", "\xC3\xA9"), -1);

  const Views files = {"alpha", "beta", "gamma"};
  CHECK(rce::fuzzy_rank(files, "zz", 0).empty());
  const auto hits = rce::fuzzy_rank(files, "al", 0);
  CHECK_EQ(hits.size(), size_t{1});
  CHECK_EQ(hits[0].index, 0u);
  CHECK(rce::fuzzy_rank({}, "a", 0).empty());
}

void test_exact_beats_scattered() {
  const Views files = {"docs/manual/intro_notes.md", "src/main.rs", "src/domain/mapping.rs"};
  const auto hits = rce::fuzzy_rank(files, "main", 0);
  CHECK_EQ(hits.size(), size_t{3});
  CHECK_EQ(hits[0].index, 1u);
  CHECK_EQ(hits[0].score, kMatch * 4 + kAfterSlash * 2 + kAfterSlash * 3 + kBasename);
  CHECK(hits[0].positions == Positions({4, 5, 6, 7}));
  CHECK(hits[0].score > hits[1].score);
  for (const auto& hit : hits) CHECK(positions_spell(files[hit.index], "main", hit.positions));
}

void test_basename_beats_directory() {
  const Views files = {"src/loop/agent.rs", "src/agent/loop.rs"};
  const auto hits = rce::fuzzy_rank(files, "loop", 0);
  CHECK_EQ(hits.size(), size_t{2});
  CHECK_EQ(hits[0].index, 1u);
  CHECK_EQ(hits[1].index, 0u);
  // The same four characters after a "/": only the basename bonus tells them apart.
  CHECK_EQ(hits[1].score, kMatch * 4 + kAfterSlash * 2 + kAfterSlash * 3);
  CHECK_EQ(hits[0].score, hits[1].score + kBasename);
  CHECK(hits[0].positions == Positions({10, 11, 12, 13}));
  CHECK(hits[1].positions == Positions({4, 5, 6, 7}));

  // A file at the top level is all basename.
  const auto top = rce::fuzzy_rank({"main.rs"}, "main", 0);
  CHECK_EQ(top[0].score, kMatch * 4 + kAfterSlash * 5 + kBasename);

  // The best match overall starts in the directory; the one inside the name wins with its bonus.
  const auto name = rce::fuzzy_rank({"ab/a_b"}, "ab", 0);
  CHECK_EQ(name[0].score, kMatch * 2 + kAfterSlash * 2 + kGapStart + kBoundary + kBasename);
  CHECK(name[0].positions == Positions({3, 5}));

  // But a much better match in a directory is not thrown away for a poor one in the name.
  const auto dir = rce::fuzzy_rank({"test/xtxexsxt.rs"}, "test", 0);
  CHECK_EQ(dir[0].score, kMatch * 4 + kAfterSlash * 5);
  CHECK(dir[0].positions == Positions({0, 1, 2, 3}));

  // A match that spans components gets no bonus; neither does one in a path that ends in "/".
  const auto span = rce::fuzzy_rank({"ab/cd"}, "abcd", 0);
  CHECK_EQ(span[0].score, raw("ab/cd", "abcd"));
  const auto slash = rce::fuzzy_rank({"src/agent/"}, "agent", 0);
  CHECK_EQ(slash[0].score, kMatch * 5 + kAfterSlash * 6);
}

void test_camel_and_delimiters_rank() {
  const Views camel = {"foobar.rs", "fooBar.rs"};
  const auto humps = rce::fuzzy_rank(camel, "fb", 0);
  CHECK_EQ(humps.size(), size_t{2});
  CHECK_EQ(humps[0].index, 1u);
  CHECK_EQ(humps[0].score - humps[1].score, kCamel);

  const Views words = {"foobar", "foo_bar", "foo-bar"};
  const auto hits = rce::fuzzy_rank(words, "fb", 0);
  CHECK_EQ(hits.size(), size_t{3});
  CHECK_EQ(hits[0].index, 2u);  // "-" sorts before "_" when the scores are equal
  CHECK_EQ(hits[1].index, 1u);
  CHECK_EQ(hits[2].index, 0u);
  CHECK_EQ(hits[0].score, hits[1].score);
  CHECK(hits[1].score > hits[2].score);

  const Views dirs = {"lib/xbar/foo.rs", "lib/bar/foo.rs"};
  const auto by_dir = rce::fuzzy_rank(dirs, "bar", 0);
  CHECK_EQ(by_dir[0].index, 1u);
  CHECK_EQ(by_dir[0].score, kMatch * 3 + kAfterSlash * 2 + kAfterSlash * 2);
  CHECK_EQ(by_dir[1].score, kMatch * 3 + kRun * 2);
}

void test_limit_and_ties() {
  const Views files = {"b/x.rs", "aa/x.rs", "a/x.rs", "a/x.rs", "c/y.rs"};
  const auto all = rce::fuzzy_rank(files, "x", 0);
  CHECK_EQ(all.size(), size_t{4});
  // Equal scores: shorter first, then byte order, then the earlier candidate.
  CHECK_EQ(all[0].index, 2u);
  CHECK_EQ(all[1].index, 3u);
  CHECK_EQ(all[2].index, 0u);
  CHECK_EQ(all[3].index, 1u);
  CHECK_EQ(all[0].score, all[3].score);

  const auto two = rce::fuzzy_rank(files, "x", 2);
  CHECK_EQ(two.size(), size_t{2});
  CHECK_EQ(two[0].index, 2u);
  CHECK_EQ(two[1].index, 3u);
  CHECK_EQ(rce::fuzzy_rank(files, "x", 1000).size(), size_t{4});

  // Byte order, not signed-char order: a high byte sorts after ASCII.
  const Views bytes = {"\xC3\xA9x", "zzx"};
  const auto ordered = rce::fuzzy_rank(bytes, "x", 0);
  CHECK_EQ(ordered[0].index, 1u);

  std::vector<std::string> names;
  for (int i = 0; i < 60; i++) names.push_back("dir/file" + std::to_string(100 + i) + ".rs");
  const Views many(names.begin(), names.end());
  const auto capped = rce::fuzzy_rank(many, "file", 0);  // 0 means 50
  CHECK_EQ(capped.size(), size_t{rce::kFuzzyDefaultLimit});
  for (size_t i = 0; i < capped.size(); i++) CHECK_EQ(capped[i].index, static_cast<uint32_t>(i));
  CHECK_EQ(rce::fuzzy_rank(many, "file", 60).size(), size_t{60});
}

void test_empty_query() {
  const Views files = {"b.rs", "", "a.rs", "c.rs"};
  const auto hits = rce::fuzzy_rank(files, "", 3);
  CHECK_EQ(hits.size(), size_t{3});
  for (size_t i = 0; i < hits.size(); i++) {
    CHECK_EQ(hits[i].index, static_cast<uint32_t>(i));  // input order, nothing sorted
    CHECK_EQ(hits[i].score, 0);
    CHECK(hits[i].positions.empty());
  }
  CHECK_EQ(rce::fuzzy_rank(files, "", 0).size(), size_t{4});
  CHECK(rce::fuzzy_rank({}, "", 0).empty());
}

void test_non_ascii() {
  // "src/naïve/über.rs": positions are byte offsets, and ï and ü take two bytes each.
  const std::string path = "src/na\xC3\xAFve/\xC3\xBC" "ber.rs";
  CHECK(where(path, "\xC3\xBC" "ber") == Positions({11, 13, 14, 15}));
  CHECK(where(path, "ber") == Positions({13, 14, 15}));
  const auto hits = rce::fuzzy_rank({path}, "\xC3\xBC" "ber", 0);
  CHECK_EQ(hits.size(), size_t{1});
  CHECK(hits[0].positions == Positions({11, 13, 14, 15}));
  CHECK_EQ(hits[0].score, kMatch * 4 + kAfterSlash * 5 + kBasename);

  // Case folds for Latin-1, Latin Extended-A, Greek and Cyrillic.
  CHECK(raw("\xC3\x9C" "BER.rs", "\xC3\xBC" "ber") > 0);            // ÜBER
  CHECK_EQ(raw("\xC3\xBC" "ber.rs", "\xC3\x9C" "ber"), -1);         // a capital Ü in the query is exact
  CHECK(raw("\xC3\x9C" "ber.rs", "\xC3\x9C" "ber") > 0);
  CHECK(raw("\xC5\x81\xC3\xB3" "d\xC5\xBA", "\xC5\x82\xC3\xB3" "d\xC5\xBA") > 0);  // Łódź, łódź
  CHECK(raw("\xCE\x91\xCE\xBB\xCF\x86\xCE\xB1", "\xCE\xB1\xCE\xBB\xCF\x86\xCE\xB1") > 0);  // Αλφα, αλφα
  CHECK(raw("\xD0\x9F\xD1\x80\xD0\xB8", "\xD0\xBF\xD1\x80\xD0\xB8") > 0);                  // При, при
  // A capital after a small letter is a camelCase hump outside ASCII too.
  CHECK_EQ(raw("xa\xC3\x89", "x\xC3\xA9"), kMatch * 2 + kAfterSlash * 2 + kGapStart + kCamel);
  CHECK_EQ(raw("x\xC3\xA9\xC3\x89y", "\xC3\xA9y"), kMatch * 2 + kCamel * 2 + kCamel);  // xéÉy: the É, then y
  CHECK_EQ(raw("x\xC3\xA9\xC3\xA9y", "\xC3\xA9y"), kMatch * 2 + kRun);                 // xééy: no hump
  // CJK has no case and counts as letters.
  CHECK(where("docs/\xE6\x97\xA5\xE6\x9C\xAC\xE8\xAA\x9E.md", "\xE6\x9C\xAC") == Positions({8}));
  // An ASCII-only candidate cannot hold a non-ASCII query, and the other way round is fine.
  CHECK_EQ(raw("uber.rs", "\xC3\xBC"), -1);
  CHECK(raw("\xC3\xBC" "ber.rs", "rs") > 0);

  // İ (U+0130) is the one letter here that Unicode folds to an ASCII one, and it does not fold.
  // The check a candidate has to pass first looks at bytes: it turned "İ" away for the query "i",
  // while the scorer took the İ of "İi" for that same "i". Review made the two agree.
  CHECK_EQ(raw("\xC4\xB0", "i"), -1);
  CHECK(where("\xC4\xB0i", "i") == Positions({2}));
  CHECK(where("x\xC4\xB0", "\xC4\xB0") == Positions({1}));
  CHECK_EQ(raw("a\xC4\xB0", "\xC4\xB0"), kMatch + kCamel * 2);  // still a capital after a small letter
  // As a query capital, İ also makes every other character case-sensitive.
  CHECK(where("x\xC4\xB0" "foo", "\xC4\xB0" "f") == Positions({1, 3}));
  CHECK_EQ(raw("x\xC4\xB0" "Foo", "\xC4\xB0" "f"), -1);
  const Views dotted = {"\xC4\xB0" "foo", "\xC4\xB0" "Foo"};
  const auto dotted_hits = rce::fuzzy_rank(dotted, "\xC4\xB0" "f", 0);
  CHECK_EQ(dotted_hits.size(), size_t{1});
  if (!dotted_hits.empty()) CHECK_EQ(dotted_hits[0].index, 0u);
  const std::string dotted_json = rank_json("\xC4\xB0" "foo\n\xC4\xB0" "Foo", "\xC4\xB0" "f", 0);
  CHECK(dotted_json.find("\xC4\xB0" "foo") != std::string::npos);
  CHECK(dotted_json.find("\xC4\xB0" "Foo") == std::string::npos);
}

void test_invalid_utf8() {
  const Views files = {"a\xFFz.rs", "\xC3", "\xE2\x82", "ok\x80\x80", "\xF0\x9F\x98", "\xFF\xFE\xFD", "az"};
  for (const char* query : {"az", "a", "\xFF", "\xC3", "o\x80", "\xEF\xBF\xBD", "z\xE2\x82"}) {
    const auto hits = rce::fuzzy_rank(files, query, 0);
    for (const auto& hit : hits) {
      CHECK(hit.index < files.size());
      for (const uint32_t at : hit.positions) CHECK(at < files[hit.index].size());
    }
  }
  // An invalid byte is one character, between the "a" and the "z".
  CHECK(where("a\xFFz.rs", "az") == Positions({0, 2}));
  CHECK_EQ(raw("a\xFFz.rs", "az"), kMatch * 2 + kAfterSlash * 2 + kGapStart + kBoundary);
  // U+FFFD in the query matches it; so does an invalid byte in the query, which reads as U+FFFD.
  CHECK(where("a\xFFz", "\xEF\xBF\xBD") == Positions({1}));
  CHECK(where("a\xFFz", "\xFE") == Positions({1}));

  const std::string json = rank_json("a\xFFz.rs\nplain.rs", "az", 0);
  CHECK_STR(json, "{\"results\":[{\"index\":0,\"path\":\"a\xEF\xBF\xBDz.rs\",\"score\":" +
                      std::to_string(kMatch * 2 + kAfterSlash * 2 + kGapStart + kBoundary + kBasename) +
                      ",\"positions\":[0,2],\"lossy\":true}]}");
}

void test_c_entry() {
  CHECK_STR(rank_json("src/loop/agent.rs\nsrc/agent/loop.rs\nREADME.md\n", "loop", 0),
            "{\"results\":[{\"index\":1,\"path\":\"src/agent/loop.rs\",\"score\":125,\"positions\":[10,11,12,13]},"
            "{\"index\":0,\"path\":\"src/loop/agent.rs\",\"score\":109,\"positions\":[4,5,6,7]}]}");
  CHECK_STR(rank_json("src/loop/agent.rs\nsrc/agent/loop.rs", "loop", 1),
            "{\"results\":[{\"index\":1,\"path\":\"src/agent/loop.rs\",\"score\":125,\"positions\":[10,11,12,13]}]}");
  CHECK_STR(rank_json("a\nb\nc", "", 2),
            "{\"results\":[{\"index\":0,\"path\":\"a\",\"score\":0,\"positions\":[]},"
            "{\"index\":1,\"path\":\"b\",\"score\":0,\"positions\":[]}]}");
  // The largest limit there is: everything comes back, and nothing is sized by the limit itself.
  CHECK_STR(rank_json("a\nb", "", UINT32_MAX),
            "{\"results\":[{\"index\":0,\"path\":\"a\",\"score\":0,\"positions\":[]},"
            "{\"index\":1,\"path\":\"b\",\"score\":0,\"positions\":[]}]}");
  const std::string at_start = std::to_string(kMatch + kAfterSlash * 2 + kBasename);
  const std::string inside = std::to_string(kMatch + kBasename);
  CHECK_STR(rank_json("ab\nb", "b", UINT32_MAX),
            "{\"results\":[{\"index\":1,\"path\":\"b\",\"score\":" + at_start + ",\"positions\":[0]},"
            "{\"index\":0,\"path\":\"ab\",\"score\":" + inside + ",\"positions\":[1]}]}");
  CHECK_STR(rank_json("a\nb", "zz", 0), "{\"results\":[]}");
  CHECK_STR(rank_json("", "a", 0), "{\"results\":[]}");
  // An empty line is still a candidate, so the indices after it do not shift; a final newline
  // adds none.
  CHECK_STR(rank_json("x\n\nab\n", "ab", 0),
            "{\"results\":[{\"index\":2,\"path\":\"ab\",\"score\":" +
                std::to_string(kMatch * 2 + kAfterSlash * 3 + kBasename) + ",\"positions\":[0,1]}]}");
  CHECK_STR(rank_json("a\n\n", "", 0),
            "{\"results\":[{\"index\":0,\"path\":\"a\",\"score\":0,\"positions\":[]},"
            "{\"index\":1,\"path\":\"\",\"score\":0,\"positions\":[]}]}");
  // Paths are JSON-escaped.
  CHECK(rank_json("a\"b\\c\td", "abcd", 0).starts_with("{\"results\":[{\"index\":0,\"path\":\"a\\\"b\\\\c\\td\","));

  rce_buf out{};
  CHECK_EQ(rce_fuzzy_rank("a", 1, "a", 1, 0, nullptr), RCE_E_INVAL);
  CHECK_EQ(rce_fuzzy_rank(nullptr, 1, "a", 1, 0, &out), RCE_E_INVAL);
  CHECK_EQ(rce_fuzzy_rank("a", 1, nullptr, 1, 0, &out), RCE_E_INVAL);
  CHECK(out.ptr == nullptr);
  CHECK_EQ(rce_fuzzy_rank(nullptr, 0, nullptr, 0, 0, &out), RCE_OK);  // no candidates, empty query
  CHECK_STR(std::string(reinterpret_cast<const char*>(out.ptr), out.len), "{\"results\":[]}");
  CHECK_EQ(out.ptr[out.len], 0);
  rce_buf_free(&out);

  // The same input gives the same bytes.
  const std::string input = "src/b.rs\nsrc/a.rs\nlib/ab.rs\nab\n";
  CHECK_STR(rank_json(input, "ab", 0), rank_json(input, "ab", 0));
}

void test_json_without_index() {
  const Views files = {"a.rs", "b.rs"};
  const auto hits = rce::fuzzy_rank(files, "b", 0);
  std::string json = "x";
  rce::fuzzy_json(json, files, hits, false);  // appends, and leaves "index" out
  const std::string score = std::to_string(kMatch + kAfterSlash * 2 + kBasename);
  CHECK_STR(json, "x{\"results\":[{\"path\":\"b.rs\",\"score\":" + score + ",\"positions\":[0]}]}");
}

std::string repeat(std::string_view piece, size_t times) {
  std::string out;
  for (size_t i = 0; i < times; i++) out += piece;
  return out;
}

// Past 102,400 matrix cells the first in-order match is scored instead of the best one.
void test_large_inputs() {
  const std::string text = repeat("ab", 600);
  const std::string small = repeat("ab", 42);  // 1200 * 84 cells: the optimal scorer
  const std::string large = repeat("ab", 50);  // 1200 * 100 cells: the greedy one
  CHECK_EQ(raw(text, small), kMatch * 84 + kAfterSlash * 2 + kAfterSlash * 83);
  CHECK_EQ(raw(text, large), kMatch * 100 + kAfterSlash * 2 + kAfterSlash * 99);
  const Positions found = where(text, large);
  CHECK_EQ(found.size(), size_t{100});
  for (size_t i = 0; i < found.size(); i++) CHECK_EQ(found[i], static_cast<uint32_t>(i));
  CHECK_EQ(raw(text, repeat("ab", 601)), -1);
  CHECK_EQ(raw(text, large + "c"), -1);

  // The greedy scorer pulls the start of the match as far right as it can.
  const std::string padded = "a" + repeat("-", 60000) + "ab";
  CHECK(where(padded, "ab") == Positions({60001, 60002}));
  CHECK_EQ(raw(padded, "ab"), kMatch * 2 + kBoundary * 2 + kBoundary);
  // It can go below zero when the only match is spread thin; the candidate still matches.
  const std::string thin = "a" + repeat("-", 60000) + "b";
  CHECK(where(thin, "ab") == Positions({0, 60001}));
  CHECK_EQ(raw(thin, "ab"), kMatch * 2 + kAfterSlash * 2 + kGapStart + kGapMore * 59999 + kBoundary);

  // The largest query the optimal scorer takes: 320 characters in a 320-character text.
  const std::string square = repeat("a", 320);
  CHECK_EQ(raw(square, square), kMatch * 320 + kAfterSlash * 2 + kAfterSlash * 319);
}

// Arbitrary bytes as candidates and query. Whatever comes back has to be well formed: one
// ascending, in-range position per query character, and best first.
void test_random_bytes() {
  const char alphabet[] = "abAB/_.1 \xC3\xA9\xC3\x89\xFF\x80\xE2\x82\xAC";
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
  size_t total_hits = 0;
  for (int round = 0; round < 400; round++) {
    std::vector<std::string> names;
    for (int i = 0; i < 40; i++) names.push_back(random_bytes(24));
    const Views files(names.begin(), names.end());
    const std::string query = random_bytes(4);
    const auto hits = rce::fuzzy_rank(files, query, 0);
    total_hits += hits.size();
    if (query.empty()) continue;
    for (size_t i = 0; i < hits.size(); i++) {
      const auto& hit = hits[i];
      CHECK(hit.index < files.size());
      CHECK(!hit.positions.empty() && hit.positions.size() <= query.size());
      for (size_t k = 0; k < hit.positions.size(); k++) {
        CHECK(hit.positions[k] < files[hit.index].size());
        if (k > 0) CHECK(hit.positions[k] > hit.positions[k - 1]);
      }
      if (i > 0) CHECK(hits[i - 1].score >= hit.score);
    }
    CHECK(rce::fuzzy_rank(files, query, 0).size() == hits.size());
  }
  CHECK(total_hits > 1000);
}

bool has_capital(std::string_view query) {
  for (const char c : query) {
    if (c >= 'A' && c <= 'Z') return true;
  }
  return false;
}

// Does the ASCII `query` occur in `text` in order, the way smart case reads it?
bool holds_in_order(std::string_view text, std::string_view query) {
  const bool exact = has_capital(query);
  size_t k = 0;
  for (size_t i = 0; i < text.size() && k < query.size(); i++) {
    if (exact ? text[i] == query[k] : lower(text[i]) == query[k]) k++;
  }
  return k == query.size();
}

// The documented order: the higher score, then the shorter candidate, then byte order, then the
// earlier candidate.
bool ranked_before(const Views& files, const rce::FuzzyHit& a, const rce::FuzzyHit& b) {
  if (a.score != b.score) return a.score > b.score;
  const std::string_view x = files[a.index], y = files[b.index];
  if (x.size() != y.size()) return x.size() < y.size();
  if (x != y) return x < y;
  return a.index < b.index;
}

// The whole result, on generated ASCII input, against what the header promises: every candidate
// that holds the query in order comes back and no other does (so the cheap first check turns
// nothing away that the scorer would take); each score is the better of the path's plain score
// and its file name's plus the bonus; the positions spell the query; the order is the documented
// one; and a smaller limit returns the head of the same list.
void test_complete_and_ordered() {
  const char alphabet[] = "abcABC/_.1";
  uint64_t state = 0xD1B54A32D192ED03ull;
  const auto next = [&state] {
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    return state * 0x2545F4914F6CDD1Dull;
  };
  const auto random_text = [&](size_t max) {
    std::string out;
    const size_t len = next() % (max + 1);
    for (size_t i = 0; i < len; i++) out.push_back(alphabet[next() % (sizeof alphabet - 1)]);
    return out;
  };
  size_t returned = 0, dropped = 0, exact_queries = 0;
  for (int round = 0; round < 400; round++) {
    std::vector<std::string> names;
    for (int i = 0; i < 30; i++) names.push_back(random_text(20));
    const Views files(names.begin(), names.end());
    std::string query = random_text(3);
    if (query.empty()) query = "b";
    const bool exact = has_capital(query);
    exact_queries += exact;

    const auto hits = rce::fuzzy_rank(files, query, 1000);
    std::vector<int> times_returned(files.size(), 0);
    for (size_t i = 0; i < hits.size(); i++) {
      const auto& hit = hits[i];
      CHECK(hit.index < files.size());
      if (hit.index >= files.size()) continue;
      const std::string_view path = files[hit.index];
      times_returned[hit.index]++;
      CHECK(positions_spell(path, query, hit.positions));
      for (size_t k = 0; exact && k < hit.positions.size() && k < query.size(); k++) {
        CHECK(hit.positions[k] < path.size() && path[hit.positions[k]] == query[k]);
      }
      const std::string_view name = path.substr(path.rfind('/') + 1);
      const int32_t whole = raw(path, query), in_name = raw(name, query);
      const int32_t expected = in_name < 0 || whole > in_name + kBasename ? whole : in_name + kBasename;
      CHECK_EQ(hit.score, expected);
      if (i > 0) CHECK(ranked_before(files, hits[i - 1], hit));
    }
    for (size_t i = 0; i < files.size(); i++) CHECK_EQ(times_returned[i], holds_in_order(files[i], query) ? 1 : 0);

    // An ASCII candidate is scored inside the window the first check cuts for it; one with a
    // non-ASCII character is scored whole. A character the query cannot use, added at the end,
    // must therefore change nothing.
    for (const std::string& name : names) {
      CHECK_EQ(raw(name, query), raw(name + "\xC3\xA9", query));
      CHECK(where(name, query) == where(name + "\xC3\xA9", query));
    }

    const auto head = rce::fuzzy_rank(files, query, 3);
    const size_t head_size = std::min<size_t>(3, hits.size());
    CHECK_EQ(head.size(), head_size);
    for (size_t i = 0; i < head.size() && i < hits.size(); i++) {
      CHECK_EQ(head[i].index, hits[i].index);
      CHECK_EQ(head[i].score, hits[i].score);
      CHECK(head[i].positions == hits[i].positions);
    }
    returned += hits.size();
    dropped += files.size() - hits.size();
  }
  CHECK(returned > 1000);  // the generator makes plenty of both kinds
  CHECK(dropped > 1000);
  CHECK(exact_queries > 50);
}

// Ranking shares nothing between calls, so threads can rank at once and must agree.
void test_threads() {
  std::string input;
  for (int i = 0; i < 300; i++) input += "src/dir" + std::to_string(i % 17) + "/file_" + std::to_string(i) + ".rs\n";
  const std::string expected = rank_json(input, "sdfile1", 20);
  std::vector<std::string> got(4);
  std::vector<std::thread> threads;
  for (size_t t = 0; t < got.size(); t++) {
    threads.emplace_back([&input, &got, t] {
      for (int round = 0; round < 20; round++) got[t] = rank_json(input, "sdfile1", 20);
    });
  }
  for (auto& thread : threads) thread.join();
  for (const std::string& json : got) CHECK_STR(json, expected);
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

void test_speed() {
  std::vector<std::string> names;
  const char* crates[] = {"core", "agent", "tools", "store", "gate", "tape", "llm"};
  for (int i = 0; i < 50000; i++) {
    names.push_back("crates/recode-" + std::string(crates[i % 7]) + "/src/module_" + std::to_string(i % 613) +
                    "/handler_" + std::to_string(i) + ".rs");
  }
  const Views files(names.begin(), names.end());
  // Every candidate matches this query, so none is settled by the cheap first check.
  long best_ms = -1;
  size_t count = 0;
  for (int round = 0; round < 3; round++) {
    const auto start = std::chrono::steady_clock::now();
    const auto hits = rce::fuzzy_rank(files, "modhand", 100);
    const long ms = static_cast<long>(
        std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - start).count());
    if (best_ms < 0 || ms < best_ms) best_ms = ms;
    count = hits.size();
    CHECK(positions_spell(files[hits[0].index], "modhand", hits[0].positions));
  }
  std::fprintf(stderr, "     50,000 candidates ranked in %ld ms (best of 3)\n", best_ms);
  CHECK_EQ(count, size_t{100});
  CHECK(best_ms < (sanitized() ? 20000 : 1000));

  // Time the first check separately from the scorer. No candidate contains 'z'.
  long best_us = -1;
  for (int round = 0; round < 3; round++) {
    const auto start = std::chrono::steady_clock::now();
    const auto hits = rce::fuzzy_rank(files, "modz", 100);
    const long us = static_cast<long>(
        std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - start).count());
    if (best_us < 0 || us < best_us) best_us = us;
    CHECK(hits.empty());
  }
  std::fprintf(stderr, "     50,000 candidates rejected in %ld us (best of 3)\n", best_us);

  const auto few = rce::fuzzy_rank(files, "handler_4999.rs", 0);
  CHECK(!few.empty());
  CHECK_STR(std::string(files[few[0].index]), "crates/recode-agent/src/module_95/handler_4999.rs");
}

// The check a candidate has to pass first finds each query character with a byte search. When
// the query repeats a letter that the candidate has only as a capital, or only far away, each
// repeat searched the rest of the candidate for the small letter again: time in proportion to
// candidate length times query length, where everything after that check is linear at this size.
void test_long_candidate_long_query() {
  const size_t n = 1000000, m = 500000;
  const std::string query = repeat("a", m);
  const auto expected = static_cast<int32_t>(kMatch * m + kAfterSlash * 2 + kAfterSlash * (m - 1));
  const auto start = std::chrono::steady_clock::now();
  CHECK_EQ(raw(repeat("A", n), query), expected);        // capitals only
  CHECK_EQ(raw(repeat("A", n) + "a", query), expected);  // one small letter, at the far end
  CHECK_EQ(raw(repeat("A", m - 1), query), -1);
  CHECK_EQ(raw(repeat("A", m - 1) + "b", query), -1);
  const long ms = static_cast<long>(
      std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - start).count());
  std::fprintf(stderr, "     a megabyte of capitals against %zu small letters in %ld ms\n", m, ms);
  CHECK(ms < (sanitized() ? 30000 : 2000));
}

}  // namespace

int main() {
  RUN(test_fzf_scores);
  RUN(test_bonuses);
  RUN(test_smart_case);
  RUN(test_folded_byte_search);
  RUN(test_no_match);
  RUN(test_exact_beats_scattered);
  RUN(test_basename_beats_directory);
  RUN(test_camel_and_delimiters_rank);
  RUN(test_limit_and_ties);
  RUN(test_empty_query);
  RUN(test_non_ascii);
  RUN(test_invalid_utf8);
  RUN(test_c_entry);
  RUN(test_json_without_index);
  RUN(test_large_inputs);
  RUN(test_random_bytes);
  RUN(test_complete_and_ordered);
  RUN(test_threads);
  RUN(test_speed);
  RUN(test_long_candidate_long_query);
  return check_done();
}
