// Experimental, serial tree walking and line search. See the deliberately narrow ABI contract.
#include "recode_engine.h"
#include "rce_internal.hpp"
#include "regex.hpp"
#include "glob.hpp"
#include "fuzzy.hpp"

#include <algorithm>
#include <chrono>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <limits>
#include <string>
#include <string_view>
#include <system_error>
#include <vector>

namespace {
namespace fs = std::filesystem;
using Clock = std::chrono::steady_clock;
constexpr size_t kMaxEntries = 100000;
constexpr size_t kMaxGlobs = 256;
constexpr uint64_t kMaxFile = 64ull * 1024 * 1024;
constexpr size_t kMaxResult = 16u * 1024 * 1024;

struct Item { fs::path path; std::string name; uint64_t size; int64_t mtime; };
struct Rule { rce::Glob glob; bool include; };

rce_status fail(rce_buf* err, rce_status code, const char* message) {
  rce::set_err(err, message);
  return code;
}

rce_status walk(const rce_walk_opts* opts, const rce_cancel* cancel, std::vector<Item>* items,
                rce_buf* err, const Clock::time_point* deadline = nullptr, bool* timed_out = nullptr) {
  if (!opts || opts->struct_size < sizeof(*opts) || !opts->root || !*opts->root)
    return fail(err, RCE_E_INVAL, "invalid walk options or root");
  if (opts->no_ignore != 1 || opts->follow_symlinks != 0)
    return fail(err, RCE_E_INVAL, "experimental walker requires no_ignore=1 and follow_symlinks=0");
  std::vector<Rule> rules;
  bool have_include = false;
  if (opts->globs) {
    for (size_t i = 0; i < kMaxGlobs + 1 && opts->globs[i]; ++i) {
      if (i == kMaxGlobs) return fail(err, RCE_E_LIMIT, "too many globs");
      std::string pattern(opts->globs[i]);
      if (pattern.empty() || pattern.size() > 4096) return fail(err, RCE_E_INVAL, "invalid glob");
      const bool include = pattern[0] != '!';
      if (!include) pattern.erase(0, 1);
      if (pattern.empty()) return fail(err, RCE_E_INVAL, "invalid exclusion glob");
      Rule rule;
      std::string message;
      if (!rce::Glob::compile(pattern, 0, &rule.glob, &message)) {
        rce::set_err(err, message);
        return RCE_E_INVAL;
      }
      rule.include = include;
      rules.push_back(std::move(rule));
      have_include |= include;
    }
  }
  auto accepts = [&](const std::string& name) {
    bool accepted = !have_include;
    for (const auto& rule : rules) if (rule.glob.matches(name)) accepted = rule.include;
    return accepted;
  };
  auto stopped = [&]() {
    if (deadline && Clock::now() >= *deadline) { if (timed_out) *timed_out = true; return true; }
    return false;
  };
  auto add = [&](const fs::path& path, const std::string& name) -> rce_status {
    if (!accepts(name)) return RCE_OK;
    std::error_code ec;
    auto size = fs::file_size(path, ec);
    if (ec) return fail(err, RCE_E_IO, "cannot inspect file size");
    auto stamp = fs::last_write_time(path, ec);
    if (ec) return fail(err, RCE_E_IO, "cannot inspect file modification time");
    auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(fs::file_time_type::clock::to_sys(stamp).time_since_epoch()).count();
    items->push_back({path, name, size, static_cast<int64_t>(ms)});
    return RCE_OK;
  };
  if (rce::is_cancelled(cancel)) return RCE_E_CANCELLED;
  if (stopped()) return RCE_OK;
  fs::path root(opts->root);
  std::error_code ec;
  auto type = fs::symlink_status(root, ec);
  if (ec || fs::is_symlink(type)) return fail(err, RCE_E_IO, "cannot read root, or root is a symlink");
  if (fs::is_regular_file(type)) return add(root, root.filename().generic_string());
  if (!fs::is_directory(type)) return fail(err, RCE_E_IO, "root is not a directory or regular file");
  fs::recursive_directory_iterator it(root, fs::directory_options::none, ec), end;
  if (ec) return fail(err, RCE_E_IO, "cannot read root directory");
  size_t count = 0;
  for (; it != end; it.increment(ec)) {
    if (ec) return fail(err, RCE_E_IO, "cannot read a directory");
    if (rce::is_cancelled(cancel)) return RCE_E_CANCELLED;
    if (stopped()) break;
    if (++count > kMaxEntries) return fail(err, RCE_E_LIMIT, "tree contains too many entries");
    const auto& entry = *it;
    auto name = entry.path().filename().string();
    auto st = entry.symlink_status(ec);
    if (ec) return fail(err, RCE_E_IO, "cannot inspect tree entry");
    const bool directory = fs::is_directory(st);
    if (directory && (name == ".git" || (opts->skip_hidden && !name.empty() && name[0] == '.') ||
        (opts->max_depth && static_cast<uint32_t>(it.depth() + 1) >= opts->max_depth))) {
      it.disable_recursion_pending();
    }
    if (directory && it.depth() >= 63 && !opts->max_depth)
      return fail(err, RCE_E_LIMIT, "tree depth exceeds 64");
    if (!fs::is_regular_file(st) || (opts->skip_hidden && !name.empty() && name[0] == '.')) continue;
    const std::string relative = entry.path().lexically_relative(root).generic_string();
    auto status = add(entry.path(), relative);
    if (status != RCE_OK) return status;
  }
  if (ec) return fail(err, RCE_E_IO, "cannot enumerate directory");
  std::sort(items->begin(), items->end(), [](const Item& a, const Item& b) { return a.name < b.name; });
  return RCE_OK;
}

void append_string(std::string& json, std::string_view value, bool* lossy) { rce::json_append_string(json, value, lossy); }
void append_lines(std::string& json, const std::vector<std::string_view>& lines, size_t begin, size_t end,
                  size_t max_line, bool* lossy) {
  json += '[';
  for (size_t i = begin; i < end; ++i) {
    if (i != begin) json += ',';
    append_string(json, lines[i].substr(0, max_line), lossy);
  }
  json += ']';
}
}  // namespace

extern "C" rce_status rce_files(const rce_walk_opts* opts, int32_t sort, uint32_t limit, uint32_t offset,
                                 const rce_cancel* cancel, rce_buf* out, rce_buf* err) {
  if (!out || (sort != RCE_SORT_PATH && sort != RCE_SORT_MTIME)) return RCE_E_INVAL;
  return rce::guard(err, [&]() -> rce_status {
    std::vector<Item> items;
    auto status = walk(opts, cancel, &items, err);
    if (status != RCE_OK) return status;
    if (sort == RCE_SORT_MTIME) std::sort(items.begin(), items.end(), [](const Item& a, const Item& b) {
      return a.mtime != b.mtime ? a.mtime > b.mtime : a.name < b.name;
    });
    size_t begin = std::min<size_t>(offset, items.size());
    size_t finish = std::min(items.size(), begin + static_cast<size_t>(limit ? limit : 1000));
    std::string json = "{\"files\":[";
    for (size_t i = begin; i < finish; ++i) {
      if (i != begin) json += ',';
      bool lossy = false;
      json += "{\"path\":";
      append_string(json, items[i].name, &lossy);
      json += ",\"size\":" + std::to_string(items[i].size) + ",\"mtime_ms\":" + std::to_string(items[i].mtime);
      if (lossy) json += ",\"lossy\":true";
      json += '}';
      if (json.size() > kMaxResult) return fail(err, RCE_E_LIMIT, "file list exceeds output limit");
    }
    json += "],\"total\":" + std::to_string(items.size()) + ",\"truncated\":" + (finish < items.size() ? "true}" : "false}");
    return rce::to_buf(json, out);
  });
}

extern "C" rce_status rce_fuzzy_files(const rce_walk_opts* opts, const char* query, size_t query_len,
                                       uint32_t limit, const rce_cancel* cancel, rce_buf* out, rce_buf* err) {
  if (!out || (!query && query_len)) return RCE_E_INVAL;
  return rce::guard(err, [&]() -> rce_status {
    std::vector<Item> items;
    auto status = walk(opts, cancel, &items, err);
    if (status != RCE_OK) return status;
    std::vector<std::string_view> paths;
    for (const auto& item : items) paths.push_back(item.name);
    auto hits = rce::fuzzy_rank(paths, std::string_view(query ? query : "", query_len), limit);
    std::string json;
    rce::fuzzy_json(json, paths, hits, false);
    if (json.size() > kMaxResult) return fail(err, RCE_E_LIMIT, "fuzzy output exceeds limit");
    return rce::to_buf(json, out);
  });
}

extern "C" rce_status rce_search(const rce_walk_opts* opts, const rce_search_opts* search,
                                  const rce_cancel* cancel, rce_buf* out, rce_buf* err) {
  if (!out || !search || search->struct_size < sizeof(*search) || !search->pattern)
    return RCE_E_INVAL;
  return rce::guard(err, [&]() -> rce_status {
    auto start = Clock::now();
    auto deadline = start + std::chrono::milliseconds(search->deadline_ms ? search->deadline_ms : 20000);
    rce_status status = RCE_OK;
    std::string message;
    auto regex = rce::Regex::compile(std::string_view(search->pattern ? search->pattern : "", search->pattern_len),
                                     search->regex_flags, &status, &message);
    if (!regex) { rce::set_err(err, message); return status; }
    if (regex->can_match_newline()) return fail(err, RCE_E_INVAL, "multi-line matching is not supported");
    if (opts && opts->max_file_bytes > kMaxFile) return fail(err, RCE_E_LIMIT, "max_file_bytes exceeds 64 MiB");
    std::vector<Item> items;
    bool timed_out = false, truncated = false;
    status = walk(opts, cancel, &items, err, &deadline, &timed_out);
    if (status != RCE_OK) return status;
    auto scratch = regex->new_scratch();
    size_t files_searched = 0, files_matched = 0, skipped_binary = 0, skipped_large = 0, seen = 0, emitted = 0;
    const size_t max_matches = search->max_matches ? search->max_matches : 250;
    const size_t per_file_limit = search->max_per_file ? search->max_per_file : 50;
    const size_t max_line = search->max_line_bytes ? search->max_line_bytes : 400;
    const uint64_t max_file = opts->max_file_bytes ? opts->max_file_bytes : 8ull * 1024 * 1024;
    std::string matches = "[", files = "[";
    for (const auto& item : items) {
      if (rce::is_cancelled(cancel)) return RCE_E_CANCELLED;
      if (Clock::now() >= deadline) { timed_out = true; break; }
      if (item.size > max_file) { ++skipped_large; continue; }
      std::ifstream input(item.path, std::ios::binary);
      if (!input) return fail(err, RCE_E_IO, "cannot read a file");
      std::string content;
      char chunk[16384];
      while (input && content.size() <= max_file) {
        auto remaining = max_file + 1 - content.size();
        auto amount = std::min<uint64_t>(sizeof(chunk), remaining);
        input.read(chunk, static_cast<std::streamsize>(amount));
        content.append(chunk, static_cast<size_t>(input.gcount()));
      }
      if (input.bad()) return fail(err, RCE_E_IO, "cannot read a file");
      if (content.size() > max_file) { ++skipped_large; continue; }
      if (content.substr(0, 8192).find('\0') != std::string::npos) { ++skipped_binary; continue; }
      ++files_searched;
      std::string_view view(content);
      if (view.starts_with("\xef\xbb\xbf")) view.remove_prefix(3);
      std::vector<std::string_view> lines;
      for (size_t at = 0; at < view.size();) {
        auto end = view.find('\n', at);
        if (end == std::string_view::npos) end = view.size();
        auto line = view.substr(at, end - at);
        if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
        lines.push_back(line);
        if (lines.size() > 500000) return fail(err, RCE_E_LIMIT, "file has too many lines");
        at = end == view.size() ? end : end + 1;
      }
      size_t file_count = 0;
      for (size_t i = 0; i < lines.size(); ++i) {
        if (rce::is_cancelled(cancel)) return RCE_E_CANCELLED;
        if (Clock::now() >= deadline) { timed_out = true; break; }
        size_t first = 0, last = 0;
        if (!regex->find(*scratch, lines[i], 0, &first, &last)) continue;
        ++file_count; ++seen;
        if (search->files_only) continue;
        if (file_count > per_file_limit || emitted >= max_matches) { truncated = true; continue; }
        if (emitted++) matches += ',';
        bool lossy = false;
        matches += "{\"path\":"; append_string(matches, item.name, &lossy);
        matches += ",\"line\":" + std::to_string(i + 1) + ",\"col\":" + std::to_string(first + 1) + ",\"text\":";
        append_string(matches, lines[i].substr(0, max_line), &lossy);
        matches += ",\"submatches\":[";
        size_t at = 0, submatches = 0;
        do {
          if (submatches++) matches += ',';
          matches += '[' + std::to_string(first) + ',' + std::to_string(last) + ']';
          if (last > at) at = last; else if (at < lines[i].size()) ++at; else break;
          if (submatches >= 10000) { truncated = true; break; }
        } while (regex->find(*scratch, lines[i], at, &first, &last));
        matches += "],\"before\":";
        append_lines(matches, lines, i > search->before ? i - search->before : 0, i, max_line, &lossy);
        matches += ",\"after\":";
        append_lines(matches, lines, i + 1, std::min(lines.size(), i + 1 + size_t(search->after)), max_line, &lossy);
        matches += std::string(",\"cut\":") + (lines[i].size() > max_line ? "true" : "false");
        if (lossy) matches += ",\"lossy\":true";
        matches += '}';
        if (matches.size() > kMaxResult) return fail(err, RCE_E_LIMIT, "search output exceeds limit");
      }
      if (file_count) {
        if (search->files_only) {
          if (files_matched) files += ',';
          bool lossy = false;
          files += "{\"path\":"; append_string(files, item.name, &lossy);
          files += ",\"count\":" + std::to_string(file_count);
          if (lossy) files += ",\"lossy\":true";
          files += '}';
          if (files.size() > kMaxResult) return fail(err, RCE_E_LIMIT, "search output exceeds limit");
        }
        ++files_matched;
      }
      if (timed_out) break;
    }
    matches += ']'; files += ']';
    if (!search->files_only) files = "[]";
    auto elapsed = std::chrono::duration_cast<std::chrono::milliseconds>(Clock::now() - start).count();
    std::string json = "{\"matches\":" + matches + ",\"files\":" + files + ",\"files_searched\":" + std::to_string(files_searched) +
      ",\"files_matched\":" + std::to_string(files_matched) + ",\"files_skipped_binary\":" + std::to_string(skipped_binary) +
      ",\"files_skipped_large\":" + std::to_string(skipped_large) + ",\"matches_seen\":" + std::to_string(seen) +
      ",\"truncated\":" + (truncated ? "true" : "false") + ",\"timed_out\":" + (timed_out ? "true" : "false") +
      ",\"elapsed_ms\":" + std::to_string(elapsed) + '}';
    if (json.size() > kMaxResult) return fail(err, RCE_E_LIMIT, "search output exceeds limit");
    return rce::to_buf(json, out);
  });
}
