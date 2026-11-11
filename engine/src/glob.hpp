// Glob matching, used by the public rce_glob_match and by the tree walker.
#pragma once

#include "recode_engine.h"

#include <memory>
#include <string>
#include <string_view>

namespace rce {

// A compiled glob. Immutable; safe to use from many threads at once.
//
// Syntax: "*" (any run of characters except "/"), "?" (one character except "/"), "[abc]",
// "[a-z]", "[!x]" / "[^x]", "**" as a whole path segment (zero or more directories; "a/**" also
// matches everything under a), "{a,b}" alternation (nesting allowed, at most 256 expansions),
// and backslash to escape. "?" and classes consume one whole UTF-8 character.
class Glob {
 public:
  Glob();
  ~Glob();
  Glob(Glob&&) noexcept;
  Glob& operator=(Glob&&) noexcept;

  // Compile `pattern` with RCE_GLOB_* flags. Returns false and writes a message to *error (if
  // non-null) when the glob is malformed (unclosed "[" or "{", or too many expansions).
  static bool compile(std::string_view pattern, uint32_t flags, Glob* out, std::string* error);

  // The user-facing rule: a glob without "/" is tested against the basename of `path`; a glob
  // with "/" is tested against the whole relative path. A leading "./" on either is ignored.
  bool matches(std::string_view path) const;

  // Test the whole of `path` against the glob, whatever it contains.
  bool matches_path(std::string_view path) const;

  // Test `name` (one path component) against the glob.
  bool matches_name(std::string_view name) const;

  // Does the pattern contain a "/" (after brace expansion, in any alternative)?
  bool has_separator() const noexcept;

  struct Impl;

 private:
  std::unique_ptr<Impl> impl_;
};

}  // namespace rce
