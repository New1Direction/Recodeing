// The inside of the regex engine, shared by the regex_*.cpp files and nothing else.
//
//   pattern text --parse--> Ast --compile--> Program --search--> match
//                             \--analyse--> Facts (literal prefilter, anchoring, first bytes)
//
// The matcher is a Pike VM: it walks the haystack once, one character at a time, and keeps the
// set of program positions that are still alive. Nothing backtracks and nothing recurses on the
// haystack, so a search costs O(haystack * program) time and O(program) memory whatever the
// pattern looks like.
#pragma once

#include "rce_internal.hpp"
#include "regex.hpp"

#include <array>
#include <cstddef>
#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

namespace rce::rx {

// ---- limits ---------------------------------------------------------------------------------

// Longest pattern accepted, in bytes.
inline constexpr size_t kMaxPatternBytes = 32 * 1024;
// Largest program, in instructions. A search costs at most this much work per haystack character.
inline constexpr uint32_t kMaxProgramInsts = 65536;
// Deepest nesting of repetitions, alternations and concatenations. The compiler and the analysis
// recurse on the tree, so this bounds their stack use.
inline constexpr uint32_t kMaxNestDepth = 250;

inline constexpr uint32_t kUnbounded = UINT32_MAX;  // "no maximum" in x{n,}
inline constexpr char32_t kMaxCodePoint = 0x10FFFF;

// What the parser and compiler throw. Caught in Regex::compile; never leaves the engine.
struct PatternError {
  rce_status status;
  size_t offset;  // byte offset in the pattern
  std::string message;
};

// ---- character sets -------------------------------------------------------------------------

struct Range {
  char32_t lo;
  char32_t hi;  // inclusive
};

// A set of code points, plus whether it also accepts a byte that is not valid UTF-8. Such a byte
// is one character that no code point names, so only a negated set (or ".") can contain it.
struct CharSet {
  std::vector<Range> ranges;
  bool invalid = false;

  void add(char32_t lo, char32_t hi) { ranges.push_back({lo, hi}); }
  void add(const CharSet& other);
  void normalise();                   // sort and merge; required before the calls below
  void negate();
  bool contains(char32_t cp) const;
};

// The characters that match `cp` when case is ignored, `cp` included. Returns how many were
// written to `out` (2 or 3), or 0 when `cp` has no other case.
size_t fold_orbit(char32_t cp, char32_t out[3]);

// ---- syntax tree ----------------------------------------------------------------------------

enum class AssertKind : uint8_t { TextStart, TextEnd, LineStart, LineEnd, WordBoundary, NotWordBoundary };

enum class NodeKind : uint8_t { Empty, Char, Set, Assert, Concat, Alt, Repeat };

// One node. Groups leave no node behind: captures are not reported, so "(x)" is just x.
struct Node {
  NodeKind kind = NodeKind::Empty;
  AssertKind assertion = AssertKind::TextStart;  // Assert
  bool greedy = true;                            // Repeat
  bool nullable = true;                          // can match the empty string
  uint16_t height = 1;                           // 1 for a leaf
  // Char: the code point. Set: an index into Ast::sets. Concat and Alt: the first of their
  // entries in Ast::kids. Repeat: the node repeated.
  uint32_t a = 0;
  uint32_t b = 0;     // Concat and Alt: how many kids. Repeat: the minimum.
  uint32_t c = 0;     // Repeat: the maximum, or kUnbounded.
  uint32_t size = 0;  // instructions this node compiles to
};

struct Ast {
  std::vector<Node> nodes;
  std::vector<uint32_t> kids;
  std::vector<CharSet> sets;  // normalised
  uint32_t root = 0;
};

// Parse `pattern` under RCE_RX_* `flags`. Throws PatternError.
Ast parse(std::string_view pattern, uint32_t flags);

// ---- program --------------------------------------------------------------------------------

enum class Op : uint8_t {
  Char,    // consume the code point y, go to x
  Set,     // consume one character in sets[y], go to x
  Split,   // try x first, then y
  Assert,  // go to x if `assertion` holds here
  Match,
  Jump,    // go to x; only exists while compiling
};

struct Inst {
  Op op;
  uint8_t assertion;
  uint32_t x;
  uint32_t y;
};

// A CharSet laid out for the matcher: a bitmap for ASCII and a sorted slice of Program::ranges
// for everything above it.
struct ProgSet {
  uint64_t ascii[2];
  uint32_t begin;
  uint32_t end;
  bool invalid;
};

struct Program {
  std::vector<Inst> insts;
  std::vector<ProgSet> sets;
  std::vector<Range> ranges;
  uint32_t entry = 0;
  uint32_t leaves = 0;  // Char, Set and Match instructions: the most threads that can be alive
  uint32_t splits = 0;
  bool has_assertions = false;
};

// Turn the tree into a program. Throws PatternError (RCE_E_LIMIT) or std::logic_error.
Program compile(const Ast& ast);

// ---- prefilter facts ------------------------------------------------------------------------

// What can be said about every match without running the program. Each fact errs on the safe
// side: an empty literal or a `false` only costs speed.
struct Facts {
  std::string required;       // bytes every match contains; empty when none is known
  std::string prefix;         // bytes every match starts with; may be empty
  size_t required_rare = 0;   // index of the least common byte of `required`
  size_t prefix_rare = 0;
  bool plain = false;         // the pattern is exactly `required` and nothing else
  bool newline = true;        // a match may contain '\n'
  bool anchored = false;      // a match can only start at offset 0
  bool first_known = false;   // `first` lists every byte a match can start with
  std::array<bool, 256> first{};
};

Facts analyse(const Ast& ast);

// ---- search ---------------------------------------------------------------------------------

inline constexpr size_t kNotFound = static_cast<size_t>(-1);

// First occurrence of `needle` in hay[from..len), or kNotFound. `rare` is the index of the byte of
// `needle` to scan for. An empty needle is found at `from`.
size_t find_bytes(const uint8_t* hay, size_t len, size_t from, std::string_view needle, size_t rare) noexcept;

// Index of the byte of `text` that is least common in source code. 0 for an empty string.
size_t rarest_byte(std::string_view text) noexcept;

}  // namespace rce::rx

namespace rce {

struct Regex::Impl {
  rx::Program program;
  rx::Facts facts;
};

// Everything the matcher writes to while it runs. All of it is sized from the program when the
// scratch is made, so a search itself never allocates.
class Regex::Scratch {
 public:
  struct Thread {
    size_t start;  // where this thread's match began
    uint32_t pc;
  };

  explicit Scratch(const rx::Program& program) { fit(program); }

  // Grow to suit `program`. A no-op for the pattern the scratch was made for.
  void fit(const rx::Program& program);

  std::vector<Thread> lists[2];  // threads alive at this position and at the next, best first
  std::vector<uint64_t> mark;    // per instruction: the generation that last visited it
  std::vector<uint32_t> stack;   // pending branches while following empty transitions
  uint64_t generation = 0;
};

namespace rx {

enum class Quick { Found, Absent, Unknown };

// Answer a search from the literal facts alone when that is possible.
Quick quick_find(const Regex::Impl& regex, const uint8_t* hay, size_t len, size_t start, size_t* match_start,
                 size_t* match_end) noexcept;

// Run the program. `start` must not exceed `len`; `scratch` must have been fitted to the program.
bool vm_find(const Regex::Impl& regex, Regex::Scratch& scratch, const uint8_t* hay, size_t len, size_t start,
             size_t* match_start, size_t* match_end) noexcept;

}  // namespace rx
}  // namespace rce
