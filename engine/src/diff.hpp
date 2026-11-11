// Shared pieces of the diff module: line splitting, the line-level diff core, and the
// nearest-window search that both the patch applier and the edit locator report with.
// Not part of the public ABI.
#pragma once

#include "rce_internal.hpp"

#include <cstddef>
#include <cstdint>
#include <span>
#include <string_view>
#include <vector>

namespace rce::diff {

// The header's limit for rce_diff_unified: both inputs together.
inline constexpr size_t kMaxDiffBytes = size_t{64} << 20;

inline std::string_view as_view(const uint8_t* ptr, size_t len) noexcept {
  return len == 0 ? std::string_view{} : std::string_view{reinterpret_cast<const char*>(ptr), len};
}

inline bool is_blank(char c) noexcept { return c == ' ' || c == '\t'; }

// Split into lines. Each line keeps its own terminator, so the pieces concatenate back to `text`;
// only the last line can lack one. An empty text has no lines.
std::vector<std::string_view> split_lines(std::string_view text);

inline bool has_newline(std::string_view line) noexcept { return !line.empty() && line.back() == '\n'; }

// The line without its terminator: "\n" is dropped, then one "\r", so CRLF and LF lines compare
// alike.
inline std::string_view chomp(std::string_view line) noexcept {
  if (!line.empty() && line.back() == '\n') line.remove_suffix(1);
  if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
  return line;
}

// chomp, then drop spaces, tabs and stray CRs at the end of the line.
inline std::string_view rstrip(std::string_view line) noexcept {
  line = chomp(line);
  while (!line.empty() && (is_blank(line.back()) || line.back() == '\r')) line.remove_suffix(1);
  return line;
}

// rstrip, then drop leading spaces and tabs.
inline std::string_view strip(std::string_view line) noexcept {
  line = rstrip(line);
  while (!line.empty() && is_blank(line.front())) line.remove_prefix(1);
  return line;
}

// One run of differing lines: a[a_begin, a_end) is replaced by b[b_begin, b_end). Either range may
// be empty, never both.
struct Change {
  uint32_t a_begin;
  uint32_t a_end;
  uint32_t b_begin;
  uint32_t b_end;
};

// Diff two sequences of interned line ids (every id < id_count). The changes come back in order
// and never touch; everything between them is equal, pairwise. Always terminates in bounded work:
// when the sequences are too different to align within the ceiling, the unaligned stretch is
// reported as one replacement, which is still a correct diff.
std::vector<Change> diff_ids(std::span<const uint32_t> a, std::span<const uint32_t> b, uint32_t id_count);

// The window of `hay` lines most similar to `needle`, with the same number of lines.
struct Nearest {
  bool found = false;      // false only when hay has no lines
  size_t first_line = 0;   // 0-based index into hay
  size_t line_count = 0;   // min(needle lines, hay lines)
  uint32_t similarity = 0; // percent, 0..100, comparing lines with surrounding whitespace removed
};
Nearest nearest_window(std::span<const std::string_view> hay, std::span<const std::string_view> needle);

}  // namespace rce::diff
