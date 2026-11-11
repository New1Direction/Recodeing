// The regex engine's C++ interface, used by the searcher. The C ABI in recode_engine.h wraps it.
#pragma once

#include "recode_engine.h"

#include <cstddef>
#include <memory>
#include <string>
#include <string_view>

namespace rce {

// A compiled pattern. Immutable after compile; safe to use from many threads at once.
class Regex {
 public:
  // Per-thread working memory. Reusing one across calls avoids allocation in hot loops.
  class Scratch;
  struct ScratchDeleter {
    void operator()(Scratch* scratch) const noexcept;
  };
  using ScratchPtr = std::unique_ptr<Scratch, ScratchDeleter>;

  // Compile `pattern` with RCE_RX_* flags. On failure returns null, sets *status to RCE_E_REGEX
  // or RCE_E_LIMIT, and writes a one-line message (with the byte offset) to *error.
  static std::unique_ptr<Regex> compile(std::string_view pattern, uint32_t flags, rce_status* status,
                                        std::string* error);
  ~Regex();
  Regex(const Regex&) = delete;
  Regex& operator=(const Regex&) = delete;

  // Working memory sized for this pattern.
  ScratchPtr new_scratch() const;

  // Leftmost-first match in hay[start..). The match is the half-open range [*match_start, *match_end).
  // Anchors and word boundaries see the whole of `hay`, not just the part after `start`.
  bool find(Scratch& scratch, std::string_view hay, size_t start, size_t* match_start, size_t* match_end) const;

  // Convenience: allocates its own scratch.
  bool find(std::string_view hay, size_t start, size_t* match_start, size_t* match_end) const;

  // Facts the searcher uses to skip work.
  //
  // A byte string that every match must contain, or empty when none is known. Only reported for
  // case-sensitive patterns. The searcher looks for it with memmem before running the pattern.
  std::string_view required_literal() const noexcept;
  // The whole pattern is exactly required_literal(): each occurrence of it is a match.
  bool is_plain_literal() const noexcept;
  // A match may contain '\n'. When false the searcher may run the pattern one line at a time.
  bool can_match_newline() const noexcept;

  struct Impl;

 private:
  explicit Regex(std::unique_ptr<Impl> impl);
  std::unique_ptr<Impl> impl_;
};

}  // namespace rce
