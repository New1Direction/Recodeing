#include "tools.hpp"

#include <dirent.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

#include <algorithm>
#include <atomic>
#include <cerrno>
#include <mutex>
#include <thread>

#include "recode_engine.h"
#include "recode_native.h"
#include "redact.hpp"

namespace solo {

namespace {

constexpr size_t kMaxFile = 8u << 20;
constexpr size_t kMaxOutput = 48u << 10;

#define PATH_ "\"path\":{\"type\":\"string\",\"description\":\"Relative to the project.\"}"

const std::vector<Tool> &table() {
  static const auto *list = new std::vector<Tool>{
      {{"read_file",
        "Read a text file with line numbers. Long files come in pages: go on with `offset`. Read a file before "
        "changing it.",
        R"({"type":"object","properties":{)" PATH_
        R"(,"offset":{"type":"integer","description":"First line, from 1."},"limit":{"type":"integer","description":"Lines, at most 2000. Default 400."}},"required":["path"]})"},
       Effect::read, true},
      {{"list_files", "List one folder of the project. Folders end in /.",
        R"({"type":"object","properties":{)" PATH_ R"(}})"},
       Effect::read, true},
      {{"find_files",
        "Find project files by glob (`src/**/*.ts`), by fuzzy name (`query`), or both. Ignored files are left out.",
        R"({"type":"object","properties":{"glob":{"type":"string"},"query":{"type":"string"},"limit":{"type":"integer","description":"Default 100."},"offset":{"type":"integer"}}})"},
       Effect::read, true},
      {{"search_code",
        "Search file contents by regular expression, line by line. Ignored files are left out. The result says how "
        "many lines matched in all; see the rest with `offset`.",
        R"({"type":"object","properties":{"pattern":{"type":"string"},"glob":{"type":"string","description":"Only files matching this."},"path":{"type":"string","description":"Only below this folder."},"literal":{"type":"boolean"},"case_insensitive":{"type":"boolean"},"limit":{"type":"integer","description":"Lines, default 100, at most 500."},"offset":{"type":"integer"}},"required":["pattern"]})"},
       Effect::read, true},
      {{"write_file", "Create a file or replace the whole of one that was read before. Parent folders are made.",
        R"({"type":"object","properties":{)" PATH_ R"(,"content":{"type":"string"}},"required":["path","content"]})"},
       Effect::edit, true},
      {{"patch",
        "Change files by replacing text. Each edit is one of: `old_text` and `new_text` (old_text must occur exactly "
        "once unless `replace_all`), `content` to create a file, or `op`: `delete`. All edits of a call apply "
        "together or not at all.",
        R"({"type":"object","properties":{"edits":{"type":"array","items":{"type":"object","properties":{)" PATH_
        R"(,"op":{"type":"string","enum":["update","create","delete"]},"old_text":{"type":"string"},"new_text":{"type":"string"},"replace_all":{"type":"boolean"},"content":{"type":"string"}},"required":["path"]}}},"required":["edits"]})"},
       Effect::edit, true},
      {{"execute_command",
        "Run a shell command in the project and return its output and exit code. There is no terminal and, unless "
        "allowed, no network. For servers, watchers and anything that takes minutes set `background`: the call "
        "returns at once, and a message arrives by itself when the command ends, so do not poll; go on or end your "
        "turn.",
        R"({"type":"object","properties":{"command":{"type":"string"},"workdir":{"type":"string"},"timeout_ms":{"type":"integer","description":"Default 120000, at most 1800000. In the background: no limit unless given."},"background":{"type":"boolean"},"wake_on_output":{"type":"string","description":"Background only: also send a message when a line containing this text appears."}},"required":["command"]})"},
       Effect::command, true},
      {{"command_status",
        "Read the saved output of a command by the id its result gave: a background command, or one whose output was "
        "cut. Without an id, list the background commands.",
        R"({"type":"object","properties":{"id":{"type":"string"},"offset":{"type":"integer","description":"Byte to start from. Default: the last part."}}})"},
       Effect::read, true},
      {{"stop_command", "Stop a background command and everything it started.",
        R"({"type":"object","properties":{"id":{"type":"string"}},"required":["id"]})"},
       Effect::read, true},
      {{"wake_when",
        "Be woken by a message later, so that you can end your turn instead of waiting. `timer`: after `seconds`. "
        "`file`: when `path` changes, appears or goes. `ci`: when the checks of a GitHub pull request (`pr`) or "
        "workflow run (`run`) finish. `note` comes back to you with the message.",
        R"({"type":"object","properties":{"event":{"type":"string","enum":["timer","file","ci"]},"seconds":{"type":"integer"},"path":{"type":"string"},"pr":{"type":"integer"},"run":{"type":"integer"},"note":{"type":"string"}},"required":["event"]})"},
       Effect::read, false},
      {{"cancel_wake", "Cancel a wake-up set with wake_when, by its id.",
        R"({"type":"object","properties":{"id":{"type":"string"}},"required":["id"]})"},
       Effect::read, false},
      {{"submit_result",
        "Hand in your finished work and end. The files as they are now are what is judged, by running the task's "
        "checks; `summary` is for people and does not count.",
        R"({"type":"object","properties":{"summary":{"type":"string"},"notes":{"type":"string","description":"Anything the next person should know."}},"required":["summary"]})"},
       Effect::read, true},
  };
  return *list;
}

// --- reading --------------------------------------------------------------------------------------

struct Opened {
  std::string text;
  u32 mode = 0644;
};

// Opens a regular file under the project without following any link on the way.
Result<Opened> open_text(const std::string &root, const std::string &path) {
  if (is_guarded(path)) return fail("guarded", {path, " may hold credentials, so the tools do not open it"});
  int32_t dir = -1, fd = -1;
  if (rcn_open_directory(root.c_str(), &dir) != RCN_OK) return sys_error("cannot open the project", rcn_last_errno());
  rcn_status status = rcn_open_regular_beneath(dir, path.c_str(), &fd);
  int err = rcn_last_errno();
  ::close(dir);
  if (status != RCN_OK) {
    if (status == RCN_E_SYS && err == ENOENT) return fail("not_found", {path, " does not exist"});
    return fail("not_a_file", {path, " is not a plain file that can be opened without following links"});
  }
  Fd file(fd);
  struct stat info{};
  if (fstat(fd, &info) != 0) return sys_error(cat({"cannot read ", path}), errno);
  if (static_cast<u64>(info.st_size) > kMaxFile) return fail("too_large", {path, " is larger than 8 MiB"});
  Opened out;
  out.mode = info.st_mode & 0777;
  out.text.resize(static_cast<size_t>(info.st_size) + 1);
  size_t used = 0;
  for (ssize_t got; (got = ::read(fd, out.text.data() + used, out.text.size() - used)) != 0;) {
    if (got < 0 && errno == EINTR) continue;
    if (got < 0) return sys_error(cat({"cannot read ", path}), errno);
    used += static_cast<size_t>(got);
    if (used > kMaxFile) return fail("too_large", {path, " is larger than 8 MiB"});
    if (used == out.text.size()) out.text.resize(used * 2);
  }
  out.text.resize(used);
  if (out.text.find('\0') != std::string::npos) return fail("binary", {path, " is not a text file"});
  return out;
}

bool readable(const Gate &gate, const std::string &path) {
  return !is_guarded(path) && gate.check("read_file", Effect::read, path).kind == Verdict::Kind::allow;
}

ToolResult read_tool(Json args, const Workspace &ws) {
  auto path = inside(ws.root(), args["path"].str());
  if (!path) return tool_error(path.error().message);
  auto file = open_text(ws.root(), *path);
  if (!file) return tool_error(file.error().message);
  i64 offset = std::max<i64>(1, args["offset"].integer(1));
  i64 limit = std::clamp<i64>(args["limit"].integer(400), 1, 2000);
  ToolResult result;
  result.seen.emplace_back(*path, sha256_hex(file->text));
  // Before it is cut into pages: a page from the middle of a private key looks like any text.
  std::string shown = redact_lines(file->text);
  sv rest = shown, line;
  i64 number = 0, last = 0;
  bool full = false;
  while (next_line(rest, line)) {
    number++;
    if (number < offset || number >= offset + limit || full) continue;
    if (line.ends_with('\r')) line.remove_suffix(1);
    std::string prefix = num(number);
    if (result.text.size() + prefix.size() + std::min<size_t>(line.size(), 2000) + 2 > kMaxOutput) {
      full = true;
      continue;
    }
    result.text += cat({prefix, "\t"});
    if (line.size() > 2000) {
      result.text += cat({to_utf8(line.substr(0, utf8_floor(line, 2000))), " [", unum(line.size()), " bytes in this line]"});
    } else {
      result.text += to_utf8(line);
    }
    result.text += '\n';
    last = number;
  }
  if (number == 0) result.text = "[empty file]";
  if (number != 0 && last == 0) return tool_error(cat({*path, " has ", num(number), " lines"}));
  if (last < number) result.text += cat({"[lines ", num(offset), "-", num(last), " of ", num(number), "; go on with offset ", num(last + 1), "]\n"});
  return result;
}

ToolResult list_tool(Json args, const Workspace &ws) {
  std::string given = args["path"].str(".");
  auto path = given == "." || given.empty() ? Result<std::string>(std::string()) : inside(ws.root(), given);
  if (!path) return tool_error(path.error().message);
  // "x/." has its parent "x" opened, and no link is followed on the way there.
  Fd folder = open_parent(ws.root(), path->empty() ? std::string(".") : cat({*path, "/."}), false);
  if (!folder) return tool_error(cat({given, " is not a folder of the project"}));
  std::vector<std::string> names;
  if (DIR *dir = fdopendir(dup(folder.get()))) {
    while (dirent *entry = readdir(dir)) {
      sv name = entry->d_name;
      if (name != "." && name != "..") names.emplace_back(name);
    }
    closedir(dir);
  }
  std::sort(names.begin(), names.end());
  struct stat info{};
  ToolResult result;
  size_t shown = 0;
  for (const std::string &name : names) {
    if (result.text.size() > kMaxOutput / 2) break;
    bool known = fstatat(folder.get(), name.c_str(), &info, AT_SYMLINK_NOFOLLOW) == 0;
    result.text += cat({to_utf8(name), known && S_ISDIR(info.st_mode) ? "/" : known && S_ISLNK(info.st_mode) ? " (link)" : "", "\n"});
    shown++;
  }
  if (names.empty()) result.text = "[empty folder]";
  if (shown < names.size()) result.text += cat({"[", unum(shown), " of ", unum(names.size()), " entries]\n"});
  return result;
}

// --- finding --------------------------------------------------------------------------------------

// Whether a path is under `folder` and matches `glob`. Either may be empty.
struct Filter {
  std::string folder;
  rce_glob *glob = nullptr;
  std::string problem;
  Filter(const std::string &root, Json path, Json pattern) {
    if (std::string text = path.str(); !text.empty() && text != ".") {
      auto checked = inside(root, text);
      if (!checked) problem = checked.error().message;
      if (checked) folder = *checked;
    }
    std::string text = pattern.str();
    if (text.starts_with("./")) text.erase(0, 2);
    rce_buf error{};
    if (!text.empty() && rce_glob_new(text.data(), text.size(), 0, &glob, &error) != RCE_OK)
      problem = cat({"bad glob: ", sv(reinterpret_cast<char *>(error.ptr), error.len)});
    rce_buf_free(&error);
  }
  Filter(const Filter &) = delete;
  Filter &operator=(const Filter &) = delete;
  ~Filter() { rce_glob_free(glob); }
  bool operator()(const std::string &path) const {
    if (!folder.empty() && path != folder && !path.starts_with(folder + "/")) return false;
    return glob == nullptr || rce_glob_test(glob, path.data(), path.size()) == 1;
  }
};

ToolResult find_tool_run(Json args, const Workspace &ws, const Gate &gate) {
  Filter filter(ws.root(), Json(), args["glob"]);
  if (!filter.problem.empty()) return tool_error(filter.problem);
  auto files = ws.files();
  if (!files) return tool_error(files.error().message);
  std::erase_if(*files, [&](const std::string &path) {
    return !filter(path) || gate.check("find_files", Effect::read, path).kind != Verdict::Kind::allow;
  });
  std::string query = args["query"].str();
  size_t limit = static_cast<size_t>(std::clamp<i64>(args["limit"].integer(100), 1, 1000));
  size_t offset = static_cast<size_t>(std::max<i64>(0, args["offset"].integer(0)));
  if (!query.empty()) {
    std::string joined;
    for (const std::string &path : *files) joined += cat({path, "\n"});
    if (!joined.empty()) joined.pop_back();
    rce_buf out{};
    if (rce_fuzzy_rank(joined.data(), joined.size(), query.data(), query.size(), static_cast<u32>(limit + offset), &out) != RCE_OK)
      return tool_error("the query could not be ranked");
    std::vector<std::string> ranked;
    Json(sv(reinterpret_cast<char *>(out.ptr), out.len))["results"].each([&](Json hit) { ranked.push_back(hit["path"].str()); });
    rce_buf_free(&out);
    *files = std::move(ranked);
  }
  ToolResult result;
  size_t shown = 0;
  for (size_t i = offset; i < files->size() && shown < limit && result.text.size() < kMaxOutput; i++, shown++)
    result.text += cat({to_utf8((*files)[i]), "\n"});
  if (files->empty()) result.text = "[no file matches]";
  if (offset + shown < files->size())
    result.text += cat({"[", unum(offset + 1), "-", unum(offset + shown), " of ", unum(files->size()), "; go on with offset ", unum(offset + shown), "]\n"});
  return result;
}

struct Hit {
  size_t file;
  u64 line;
  std::string text;
};

ToolResult search_tool(Json args, const Workspace &ws, const Gate &gate) {
  Filter filter(ws.root(), args["path"], args["glob"]);
  if (!filter.problem.empty()) return tool_error(filter.problem);
  std::string pattern = args["pattern"].str();
  if (pattern.empty()) return tool_error("`pattern` must not be empty");
  u32 flags = RCE_RX_MULTILINE | (args["literal"].boolean() ? RCE_RX_LITERAL : 0) |
              (args["case_insensitive"].boolean() ? RCE_RX_ICASE : 0);
  rce_regex *regex = nullptr;
  rce_buf error{};
  if (rce_regex_new(pattern.data(), pattern.size(), flags, &regex, &error) != RCE_OK) {
    std::string why(reinterpret_cast<char *>(error.ptr), error.len);
    rce_buf_free(&error);
    return tool_error(cat({"bad pattern: ", why, ". Set `literal` to search for the text as it is."}));
  }
  auto files = ws.files();
  if (!files) return rce_regex_free(regex), tool_error(files.error().message);
  std::erase_if(*files, [&](const std::string &path) {
    return !filter(path) || !readable(gate, path) || gate.check("search_code", Effect::read, path).kind != Verdict::Kind::allow;
  });

  // Every match is counted, but only so many are kept, or one pattern in one generated file
  // could fill the memory.
  size_t limit = static_cast<size_t>(std::clamp<i64>(args["limit"].integer(100), 1, 500));
  size_t offset = static_cast<size_t>(std::max<i64>(0, args["offset"].integer(0)));
  size_t keep = limit + offset;
  std::vector<std::vector<Hit>> found(files->size());
  std::vector<u64> counts(files->size());
  std::atomic<size_t> next{0};
  std::atomic<u64> skipped{0};
  u64 deadline = mono_ms() + 20000;
  std::atomic<bool> late{false};
  auto work = [&] {
    for (size_t i; !late && (i = next.fetch_add(1)) < files->size();) {
      if (mono_ms() > deadline) late = true;
      std::string path = cat({ws.root(), "/", (*files)[i]});
      struct stat info{};
      if (lstat(path.c_str(), &info) != 0 || !S_ISREG(info.st_mode)) continue;
      auto data = read_file(path, kMaxFile);
      if (!data) {
        skipped++;
        continue;
      }
      if (sv(*data).substr(0, 8192).find('\0') != sv::npos) continue;
      // One line of a private key looks like any text, so those files are searched without it.
      if (data->find("PRIVATE KEY-----") != std::string::npos) *data = redact_lines(*data);
      sv text = *data;
      size_t at = 0, counted = 0;
      u64 line = 1;
      while (at < text.size()) {
        size_t from = 0, to = 0;
        if (rce_regex_find(regex, reinterpret_cast<const u8 *>(text.data()), text.size(), at, &from, &to) != 1) break;
        if (from >= text.size()) break;
        line += static_cast<u64>(std::count(text.begin() + static_cast<std::ptrdiff_t>(counted), text.begin() + static_cast<std::ptrdiff_t>(from), '\n'));
        counted = from;
        size_t begin = from == 0 ? 0 : text.rfind('\n', from - 1) + 1;
        size_t end = std::min(text.find('\n', from), text.size());
        counts[i]++;
        if (found[i].size() < keep) {
          sv whole = text.substr(begin, end - begin);
          if (whole.ends_with('\r')) whole.remove_suffix(1);
          std::string shown = to_utf8(whole.substr(0, utf8_floor(whole, 400)));
          if (whole.size() > 400) shown += " [cut]";
          found[i].push_back({i, line, std::move(shown)});
        }
        at = end + 1;  // one hit per line
      }
    }
  };
  std::vector<std::thread> threads;
  size_t workers = std::min<size_t>(static_cast<size_t>(std::min(cpu_count(), 8)), files->size() / 32 + 1);
  for (size_t i = 1; i < workers; i++) threads.emplace_back(work);
  work();
  for (std::thread &thread : threads) thread.join();
  rce_regex_free(regex);

  u64 total = 0, matched = 0;
  for (u64 count : counts) total += count, matched += count != 0;
  ToolResult result;
  size_t index = 0, shown = 0;
  for (size_t i = 0; i < found.size(); i++) {
    size_t kept = 0;
    for (const Hit &hit : found[i]) {
      kept++;
      if (index++ < offset || shown >= limit || result.text.size() > kMaxOutput) continue;
      result.text += cat({to_utf8((*files)[i]), ":", unum(hit.line), ": ", hit.text, "\n"});
      shown++;
    }
    index += counts[i] - kept;
  }
  if (total == 0) result.text = "[no matches]";
  if (offset + shown < total) {
    result.text += cat({"[", unum(offset + 1), "-", unum(offset + shown), " of ", unum(total), " matching lines in ", unum(matched), " files; go on with offset ", unum(offset + shown), "]\n"});
  } else if (total > 0) {
    result.text += cat({"[", unum(total), " matching lines in ", unum(matched), " files]\n"});
  }
  if (skipped > 0) result.text += cat({"[", unum(skipped), " files over 8 MiB or unreadable were not searched]\n"});
  if (late) result.text += "[stopped after 20 s; the count is not complete]\n";
  return result;
}

// --- changing -------------------------------------------------------------------------------------

struct Pending {
  std::string path;
  std::optional<std::string> before;  // null = did not exist
  std::optional<std::string> after;   // null = delete
  u32 mode = 0644;
};

// The conversation must have seen a file as it is now before it may replace it.
std::optional<std::string> stale(const Pending &file, const Ledger &ledger) {
  if (!file.before) return std::nullopt;
  auto seen = ledger.find(file.path);
  if (seen == ledger.end()) return cat({"read ", file.path, " before changing it"});
  if (seen->second != sha256_hex(*file.before)) return cat({file.path, " changed since it was read; read it again"});
  return std::nullopt;
}

bool uses_crlf(sv text) {
  size_t at = text.find('\n');
  if (at == sv::npos || at == 0 || text[at - 1] != '\r') return false;
  for (; at != sv::npos; at = text.find('\n', at + 1)) {
    if (text[at - 1] != '\r') return false;
  }
  return true;
}

// `before`: the character in the file in front of where the text goes.
std::string with_crlf(sv text, char before) {
  std::string out;
  for (size_t i = 0; i < text.size(); i++) {
    if (text[i] == '\n' && (i == 0 ? before : text[i - 1]) != '\r') out += '\r';
    out += text[i];
  }
  return out;
}

struct Replacement {
  size_t start, end;
  std::string text;
};

// Finds old_text and works out what goes there. Empty string on success, else what to tell the model.
std::string locate(const std::string &path, sv text, Json edit, std::vector<Replacement> &out) {
  std::string old_text = edit["old_text"].str(), new_text = edit["new_text"].str();
  if (old_text.empty()) return cat({path, ": `old_text` must not be empty"});
  if (old_text == new_text) return cat({path, ": `old_text` and `new_text` are the same"});
  bool crlf = uses_crlf(text), all = edit["replace_all"].boolean();
  rce_buf buf{};
  rce_status status = rce_locate(reinterpret_cast<const u8 *>(text.data()), text.size(), reinterpret_cast<const u8 *>(old_text.data()),
                                 old_text.size(), all ? RCE_LOCATE_EXACT : RCE_LOCATE_INDENT, &buf);
  std::string json(reinterpret_cast<char *>(buf.ptr), buf.len);
  rce_buf_free(&buf);
  if (status != RCE_OK) return cat({path, ": the text could not be searched"});
  Json found(json);
  size_t matches = 0;
  std::string lines;
  found["matches"].each([&](Json match) {
    if (matches++ < 8) lines += cat({matches > 1 ? ", " : "", num(match["line_start"].integer())});
  });
  if (matches == 0) {
    std::string message = cat({path, ": `old_text` was not found"});
    if (Json near = found["nearest"]; near.is_object()) {
      i64 first = near["line_start"].integer(), last = near["line_end"].integer(), number = 0;
      message += cat({". The closest is lines ", num(first), "-", num(last), ":\n"});
      sv rest = text, line;
      while (next_line(rest, line) && message.size() < 4000) {
        if (++number >= first && number <= last) message += cat({to_utf8(line), "\n"});
      }
    }
    return message;
  }
  if (matches > 1 && !all)
    return cat({path, ": `old_text` occurs ", unum(matches), " times (lines ", lines, "); add context or set replace_all"});
  i64 rung = found["rung"].integer();
  if (std::string indent = found["indent_delta"].str(); rung == RCE_LOCATE_INDENT && !indent.empty()) {
    std::string shifted;
    sv rest = new_text;
    while (!rest.empty()) {
      size_t end = std::min(rest.find('\n'), rest.size() - 1) + 1;
      sv line = rest.substr(0, end);
      if (!trim(line).empty()) shifted += indent;
      shifted += line;
      rest.remove_prefix(end);
    }
    new_text = std::move(shifted);
  }
  found["matches"].each([&](Json match) {
    size_t start = static_cast<size_t>(match["start"].integer()), end = static_cast<size_t>(match["end"].integer());
    std::string put = crlf ? with_crlf(new_text, start == 0 ? '\0' : text[start - 1]) : new_text;
    // Looser matches cover whole lines; keep the last line's end as it was unless the model's
    // text brings its own.
    if (rung > 0 && end > start && text[end - 1] == '\n' && !put.ends_with('\n') && !put.empty()) put += crlf ? "\r\n" : "\n";
    out.push_back({start, end, std::move(put)});
  });
  return {};
}

// The content of a file at this moment, or null when there is none.
Result<std::optional<std::string>> content_now(int folder, const std::string &name) {
  Fd fd(openat(folder, name.c_str(), O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC));
  if (!fd && errno == ENOENT) return std::optional<std::string>();
  struct stat info{};
  if (!fd || fstat(fd.get(), &info) != 0 || !S_ISREG(info.st_mode)) return fail("not_a_file", {name, " is no longer a plain file"});
  std::string text(static_cast<size_t>(info.st_size) + 1, 0);
  size_t used = 0;
  for (ssize_t got; (got = ::read(fd.get(), text.data() + used, text.size() - used)) != 0;) {
    if (got < 0 && errno == EINTR) continue;
    if (got < 0) return sys_error(cat({"cannot read ", name}), errno);
    used += static_cast<size_t>(got);
    if (used == text.size()) text.resize(used * 2);
  }
  text.resize(used);
  return std::optional<std::string>(std::move(text));
}

// Puts one file in its place in one step, in the folder that was opened without following a link.
// Just before that step the file is looked at again: a save somebody made in the meantime wins.
Status write_one(const std::string &root, const Pending &file) {
  Fd folder = open_parent(root, file.path, file.after.has_value());
  if (!folder) return sys_error(cat({"cannot open the folder of ", file.path}), errno);
  std::string name(base_name(file.path)), temp;
  auto drop_temp = [&] {
    if (!temp.empty()) unlinkat(folder.get(), temp.c_str(), 0);
  };
  if (file.after) {
    temp = cat({".", name.substr(0, 100), ".", make_id("tmp")});
    Fd out(openat(folder.get(), temp.c_str(), O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600));
    if (!out) return temp.clear(), sys_error(cat({"cannot write ", file.path}), errno);
    if (!write_all(out.get(), *file.after) || fchmod(out.get(), static_cast<mode_t>(file.mode)) != 0 || fsync(out.get()) != 0) {
      int err = errno;
      drop_temp();
      return sys_error(cat({"cannot write ", file.path}), err);
    }
  }
  auto now = content_now(folder.get(), name);
  if (!now || *now != file.before) {
    drop_temp();
    return fail("changed", {file.path, " changed at this very moment; read it again"});
  }
  int failed = 0;
  if (!file.after) {
    failed = unlinkat(folder.get(), name.c_str(), 0);
  } else if (file.before) {
    failed = renameat(folder.get(), temp.c_str(), folder.get(), name.c_str());
  } else {
    // A link fails when something has appeared there; a rename would replace it.
    failed = linkat(folder.get(), temp.c_str(), folder.get(), name.c_str(), 0);
    if (failed != 0 && errno != EEXIST) failed = renameat(folder.get(), temp.c_str(), folder.get(), name.c_str());
  }
  int err = errno;
  drop_temp();
  if (failed != 0) return sys_error(cat({"cannot change ", file.path}), err);
  fsync(folder.get());
  return ok();
}

size_t markers(sv text) {
  size_t count = 0;
  for (size_t at = text.find("[REDACTED:"); at != sv::npos; at = text.find("[REDACTED:", at + 1)) count++;
  return count;
}

ToolResult commit(std::vector<Pending> files, const Workspace &ws, const Ledger &ledger) {
  for (const Pending &file : files) {
    if (auto problem = stale(file, ledger)) return tool_error(*problem);
    if (file.after && file.after->size() > kMaxFile) return tool_error(cat({file.path, " would be larger than 8 MiB"}));
    // What the model was shown in place of a credential must not take the credential's place.
    if (file.after && markers(*file.after) > (file.before ? markers(*file.before) : 0))
      return tool_error(cat({file.path, ": the new text holds a [REDACTED:...] marker, which stands for a credential you were not shown. "
                                        "Writing it would destroy the real one. Change only the parts around it, with patch."}));
  }
  ToolResult result;
  for (size_t i = 0; i < files.size(); i++) {
    Status written = write_one(ws.root(), files[i]);
    if (written) continue;
    // All or nothing: put back what this call already changed.
    std::string left;
    for (size_t j = i; j-- > 0;) {
      Pending back{files[j].path, files[j].after, files[j].before, files[j].mode};
      if (!write_one(ws.root(), back)) left += cat({" ", files[j].path});
    }
    return tool_error(cat({written.error().message, left.empty() ? "; nothing was changed" : "; these files stayed changed:", left}));
  }
  for (const Pending &file : files) {
    result.seen.emplace_back(file.path, file.after ? sha256_hex(*file.after) : std::string());
    sv before = file.before ? sv(*file.before) : sv(), after = file.after ? sv(*file.after) : sv();
    rce_buf diff{};
    u32 added = 0, removed = 0;
    rce_diff_unified(reinterpret_cast<const u8 *>(before.data()), before.size(), reinterpret_cast<const u8 *>(after.data()), after.size(),
                     "a", "b", 2, &diff, &added, &removed);
    std::string hunks = to_utf8(sv(reinterpret_cast<char *>(diff.ptr), diff.len));
    rce_buf_free(&diff);
    result.text += cat({!file.before ? "created " : !file.after ? "deleted " : "changed ", file.path, " (+", unum(added), " -", unum(removed), ")\n"});
    // A new file is what the model just wrote; repeating it would only cost tokens.
    size_t body = hunks.find("@@");
    if (file.before && file.after && body != std::string::npos && result.text.size() + hunks.size() < 12000)
      result.text += hunks.substr(body);
  }
  return result;
}

Result<Pending> load_pending(const Workspace &ws, sv given) {
  SOLO_TRY(path, inside(ws.root(), given));
  if (is_guarded(path)) return fail("guarded", {path, " may hold credentials, so the tools do not write it"});
  Pending file;
  file.path = path;
  if (exists(cat({ws.root(), "/", path}))) {
    SOLO_TRY(opened, open_text(ws.root(), path));
    file.before = std::move(opened.text);
    file.mode = opened.mode;
  }
  return file;
}

ToolResult write_tool(Json args, const Workspace &ws, const Ledger &ledger) {
  if (!args["content"].is_string()) return tool_error("`content` must be a string");
  auto file = load_pending(ws, args["path"].str());
  if (!file) return tool_error(file.error().message);
  file->after = args["content"].str();
  std::vector<Pending> files;
  files.push_back(std::move(*file));
  return commit(std::move(files), ws, ledger);
}

ToolResult patch_tool(Json args, const Workspace &ws, const Ledger &ledger) {
  std::vector<std::string> order;
  std::map<std::string, std::pair<Pending, std::vector<Replacement>>> files;
  std::string problem;
  size_t count = 0;
  // One edit written straight into the arguments is what the model meant, too.
  std::string single = args["edits"].is_array() ? std::string() : cat({"[", args.raw(), "]"});
  Json edits = single.empty() ? args["edits"] : Json(single);
  edits.each([&](Json edit) {
    if (!problem.empty()) return;
    if (++count > 32) return void(problem = "at most 32 edits in one call");
    auto loaded = load_pending(ws, edit["path"].str());
    if (!loaded) return void(problem = loaded.error().message);
    std::string path = loaded->path, op = edit["op"].str(edit["content"].is_string() ? "create" : "update");
    auto [it, fresh] = files.try_emplace(path, std::move(*loaded), std::vector<Replacement>());
    auto &[file, replacements] = it->second;
    if (fresh) order.push_back(path);
    if (op == "update") {
      if (!file.before) return void(problem = cat({path, " does not exist"}));
      if (!fresh && replacements.empty()) return void(problem = cat({path, " has two different kinds of edit"}));
      problem = locate(path, *file.before, edit, replacements);
      return;
    }
    if (!fresh) return void(problem = cat({path, " has two different kinds of edit"}));
    if (op == "create") {
      if (file.before) return void(problem = cat({path, " already exists; change it with old_text and new_text"}));
      file.after = edit["content"].str();
    } else if (op == "delete") {
      if (!file.before) return void(problem = cat({path, " does not exist"}));
    } else {
      problem = cat({"there is no op ", op});
    }
  });
  if (count == 0) problem = "`edits` must be a list with at least one edit";
  if (files.size() > 8) problem = "at most 8 files in one call";
  if (!problem.empty()) return tool_error(cat({problem, count > 1 ? "\nNothing was changed." : ""}));
  std::vector<Pending> ready;
  for (const std::string &path : order) {
    auto &[file, replacements] = files.at(path);
    if (!replacements.empty()) {
      std::sort(replacements.begin(), replacements.end(), [](const Replacement &a, const Replacement &b) { return a.start < b.start; });
      std::string text;
      size_t at = 0;
      for (const Replacement &each : replacements) {
        if (each.start < at) return tool_error(cat({path, ": two edits overlap. Nothing was changed."}));
        text += cat({sv(*file.before).substr(at, each.start - at), each.text});
        at = each.end;
      }
      text += sv(*file.before).substr(at);
      if (text == *file.before) return tool_error(cat({path, ": the edits change nothing"}));
      file.after = std::move(text);
    }
    ready.push_back(std::move(file));
  }
  return commit(std::move(ready), ws, ledger);
}

}  // namespace

const std::vector<Tool> &tools() { return table(); }

const Tool *find_tool(sv name) {
  for (const Tool &tool : table()) {
    if (tool.spec.name == name) return &tool;
  }
  return nullptr;
}

Result<std::string> inside(const std::string &root, sv path) {
  if (path.empty()) return fail("bad_path", {"`path` must not be empty"});
  if (path.find('\0') != sv::npos) return fail("bad_path", {"a path cannot hold a NUL"});
  if (path.starts_with('/')) {
    if (!path.starts_with(root) || (path.size() > root.size() && path[root.size()] != '/'))
      return fail("outside", {path, " is outside the project"});
    path.remove_prefix(root.size());
  }
  std::vector<sv> parts;
  while (!path.empty()) {
    size_t end = std::min(path.find('/'), path.size());
    sv part = path.substr(0, end);
    path.remove_prefix(std::min(end + 1, path.size()));
    if (part.empty() || part == ".") continue;
    if (part == "..") {
      if (parts.empty()) return fail("outside", {"the path leaves the project"});
      parts.pop_back();
      continue;
    }
    parts.push_back(part);
  }
  if (parts.empty()) return fail("bad_path", {"the path names the project itself"});
  // At any depth, for repositories inside this one, and in any case: to macOS ".GIT" is ".git".
  for (sv part : parts) {
    if (ieq(part, ".git")) return fail("guarded", {"git's own files are not opened by the tools; use git"});
  }
  std::string out(parts[0]);
  for (size_t i = 1; i < parts.size(); i++) out += cat({"/", parts[i]});
  return out;
}

bool is_guarded(sv path) {
  std::string name = lower(base_name(path));
  if (name == ".env" || name.starts_with(".env.")) {
    return !name.ends_with(".example") && !name.ends_with(".sample") && !name.ends_with(".template");
  }
  for (sv whole : {sv(".netrc"), sv(".npmrc"), sv(".pypirc"), sv("credentials.json"), sv("secrets.json"), sv(".git-credentials"),
                   sv("id_rsa"), sv("id_ed25519"), sv("id_ecdsa"), sv("id_dsa")})
    if (name == whole) return true;
  for (sv end : {sv(".pem"), sv(".key"), sv(".p12"), sv(".pfx"), sv(".jks"), sv(".keystore")})
    if (name.ends_with(end)) return true;
  return false;
}

std::vector<std::string> call_subjects(sv name, Json args, const std::string &root) {
  if (name == "execute_command") return {args["command"].str()};
  std::vector<std::string> out;
  auto add = [&](Json path) {
    std::string given = path.str();
    auto straight = inside(root, given);
    out.push_back(straight ? *straight : given);
  };
  if (name == "patch" && args["edits"].is_array()) {
    args["edits"].each([&](Json edit) { add(edit["path"]); });
  } else {
    add(args["path"]);
  }
  if (out.empty()) out.emplace_back();
  return out;
}

ToolResult run_file_tool(sv name, Json args, const Workspace &ws, const Ledger &ledger, const Gate &gate) {
  if (name == "read_file") return read_tool(args, ws);
  if (name == "list_files") return list_tool(args, ws);
  if (name == "find_files") return find_tool_run(args, ws, gate);
  if (name == "search_code") return search_tool(args, ws, gate);
  if (name == "write_file") return write_tool(args, ws, ledger);
  if (name == "patch") return patch_tool(args, ws, ledger);
  return tool_error(cat({"there is no tool named ", name}));
}

}  // namespace solo
