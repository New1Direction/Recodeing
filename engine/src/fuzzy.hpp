// Fuzzy ranking of paths against a query, used by rce_fuzzy_rank and rce_fuzzy_files.
#pragma once

#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

namespace rce {

// What a limit of 0 means, here and in the C API.
inline constexpr uint32_t kFuzzyDefaultLimit = 50;

struct FuzzyHit {
  uint32_t index;                   // position of the candidate in the input
  int32_t score;                    // higher is better
  std::vector<uint32_t> positions;  // byte offsets of the matched characters, ascending
};

// Rank `candidates` (paths) against `query` and return the best `limit` (0 = kFuzzyDefaultLimit),
// best first. Ties go to the shorter candidate, then to byte order, then to the lower index.
// Candidates the query does not match are left out. An empty query returns the first `limit`
// candidates with score 0 and no positions.
//
// Scoring is fzf's v2 algorithm with its path scheme: every query character must appear in order;
// a match scores 16, with a bonus when it starts a path component (9), follows other punctuation
// (8), starts a camelCase hump or a number (7) or continues a run (at least 4); a gap costs 3 to
// open and 1 per further character. On top of fzf, a match that lies wholly inside the last path
// component gets 16 more, so "loop" ranks src/agent/loop.rs above src/loop/agent.rs.
//
// Case: the match ignores case unless the query has an upper-case letter. Deterministic: the same
// input gives the same output.
//
// Limits: case folding and letter classes are exact for ASCII and approximate beyond it (Latin-1,
// Latin Extended-A, Greek and Cyrillic fold; other scripts count as letters without case). No
// letter folds to an ASCII one, so "i" in a query does not match "İ" (U+0130). A byte
// that is not valid UTF-8 is one character that only U+FFFD in the query matches. When candidate
// length times query length is above 102,400 the first in-order match is scored instead of the
// best one, as fzf does. Candidates longer than 4 GiB never match. More than 2^32 - 1 candidates
// throws std::length_error.
std::vector<FuzzyHit> fuzzy_rank(const std::vector<std::string_view>& candidates, std::string_view query,
                                 uint32_t limit);

// Score one text against a query: the plain fzf value, with no basename bonus. Returns false when
// the query does not match or is empty. `positions` may be null.
bool fuzzy_score(std::string_view text, std::string_view query, int32_t* score, std::vector<uint32_t>* positions);

// Append the result object of the C API to `out`:
//   {"results":[{"index":3,"path":"src/a.rs","score":142,"positions":[4,5,10]}]}
// "index" is left out when with_index is false. A path that is not valid UTF-8 is written with
// U+FFFD in place of the bad bytes and its record carries "lossy":true.
void fuzzy_json(std::string& out, const std::vector<std::string_view>& candidates, const std::vector<FuzzyHit>& hits,
                bool with_index);

}  // namespace rce
