#include "gate.hpp"

#include <algorithm>

#include "proc.hpp"
#include "recode_engine.h"

namespace solo {

std::optional<GateMode> gate_mode(sv name) {
  if (name == "ask") return GateMode::ask;
  if (name == "workspace") return GateMode::workspace;
  if (name == "free" || name == "full-auto") return GateMode::free;
  return std::nullopt;
}
sv gate_name(GateMode mode) {
  return mode == GateMode::ask ? "ask" : mode == GateMode::workspace ? "workspace" : "free";
}

namespace {
bool space(char c) { return c == ' ' || c == '\t' || c == '\n'; }

// The commands of a shell line, roughly: split where the shell starts a new one, quotes gone.
std::vector<std::vector<std::string>> simple_commands(sv line) {
  std::vector<std::vector<std::string>> out(1);
  std::string word;
  bool in_word = false;
  char quote = 0;
  auto end_word = [&] {
    if (in_word) out.back().push_back(std::move(word));
    word.clear();
    in_word = false;
  };
  for (size_t i = 0; i < line.size(); i++) {
    char c = line[i];
    if (quote != 0) {
      if (c == quote) {
        quote = 0;
      } else if (c == '\\' && quote == '"' && i + 1 < line.size()) {
        word += line[++i];
      } else {
        word += c;
      }
    } else if (c == '\'' || c == '"') {
      quote = c;
      in_word = true;
    } else if (c == '\\' && i + 1 < line.size()) {
      if (line[++i] == '\n') continue;  // the line goes on
      word += line[i];
      in_word = true;
    } else if (sv(";&|()\n`{}").find(c) != sv::npos) {
      end_word();
      if (!out.back().empty()) out.emplace_back();
    } else if (space(c)) {
      end_word();
    } else {
      word += c;
      in_word = true;
    }
  }
  end_word();
  return out;
}
}  // namespace

bool pushes(sv command) {
  for (const std::vector<std::string> &words : simple_commands(command)) {
    for (size_t i = 0; i < words.size(); i++) {
      sv name = base_name(words[i]);
      // `sh -c "git push"` is one word with another command line in it.
      if (words[i].find_first_of(" \t\n") != std::string::npos && words[i].size() < command.size() && pushes(words[i])) return true;
      if (name != "git" && name != "gh" && name != "hub") continue;
      size_t at = i + 1;
      while (at < words.size() && words[at].starts_with('-')) {
        bool has_value = words[at] == "-C" || words[at] == "-c" || words[at] == "--git-dir" || words[at] == "--work-tree";
        at += has_value ? 2 : 1;
      }
      if (at >= words.size()) continue;
      sv verb = words[at], next = at + 1 < words.size() ? sv(words[at + 1]) : sv();
      if (name != "gh" && (verb == "push" || verb == "send-pack" || verb == "send-email" || (verb == "subtree" && next == "push"))) return true;
      if (name == "gh" && ((verb == "pr" && (next == "merge" || next == "create")) || (verb == "release" && next == "create"))) return true;
    }
  }
  return false;
}

Verdict Gate::check(sv tool, Effect effect, sv subject) const {
  using Kind = Verdict::Kind;
  if (effect == Effect::command && pushes(subject))
    return {Kind::reject, "publishing is the person's to do: git push is blocked in every mode"};
  for (const Rule &rule : rules) {
    if (rule.tool != "*" && rule.tool != tool) continue;
    if (!rule.match.empty()) {
      // In a command "*" also crosses "/", so the glob is matched with slashes hidden.
      std::string glob = rule.match, text(subject);
      if (effect == Effect::command) {
        std::replace(glob.begin(), glob.end(), '/', '\x01');
        std::replace(text.begin(), text.end(), '/', '\x01');
      }
      if (rce_glob_match(glob.data(), glob.size(), text.data(), text.size(), 0) != 1) continue;
    }
    if (rule.action == "allow") return {};
    std::string why = cat({"a rule for ", rule.tool, rule.match.empty() ? "" : " ", rule.match});
    return {rule.action == "ask" ? Kind::ask : Kind::reject, std::move(why)};
  }
  if (effect == Effect::read || mode == GateMode::free) return {};
  if (effect == Effect::edit && mode == GateMode::workspace) return {};
  std::string key = cat({tool, "\n", subject});
  if (std::find(remembered.begin(), remembered.end(), key) != remembered.end()) return {};
  return {Kind::ask, cat({"mode ", gate_name(mode)})};
}

// --- hooks ----------------------------------------------------------------------------------------

std::vector<sv> tool_aliases(sv tool) {
  if (tool == "execute_command") return {"Bash", "shell"};
  if (tool == "read_file") return {"Read"};
  if (tool == "write_file") return {"Write"};
  if (tool == "patch") return {"Edit", "MultiEdit", "apply_patch"};
  if (tool == "search_code") return {"Grep"};
  if (tool == "find_files") return {"Glob"};
  return {};
}

static std::string trust_file() { return cat({data_home(), "/hook-trust"}); }

std::string Hooks::id_of(const Hook &hook) const {
  std::string content = cat({hook.file, "\n", hook.event, "\n", hook.matcher, "\n", hook.command});
  if (hook.from_project) {
    for (const std::vector<std::string> &words : simple_commands(hook.command)) {
      for (const std::string &word : words) {
        std::string path = word.starts_with('/') ? word : cat({workspace_, "/", word});
        if (auto file = read_file(path, 4u << 20)) content += cat({"\n", word, "=", sha256_hex(*file)});
      }
    }
  }
  return sha256_hex(content).substr(0, 12);
}

void Hooks::load_file(const std::string &path, bool from_project) {
  auto text = read_file(path, 1u << 20);
  if (!text) return;
  auto file = json_parse(*text);
  if (!file) return;
  (*file)["hooks"].members([&](std::string event, Json groups) {
    groups.each([&](Json group) {
      group["hooks"].each([&](Json json) {
        if (!json["type"].is("command")) return;
        Hook hook;
        hook.event = event;
        hook.matcher = group["matcher"].str();
        hook.command = json["command"].str();
        hook.file = path;
        hook.timeout_ms = json["timeout"].count().value_or(60) * 1000;
        hook.from_project = from_project;
        hook.id = id_of(hook);
        hook.trusted = !from_project || std::find(trusted_.begin(), trusted_.end(), hook.id) != trusted_.end();
        hooks_.push_back(std::move(hook));
      });
    });
  });
}

void Hooks::load(const std::string &workspace) {
  hooks_.clear();
  trusted_.clear();
  workspace_ = workspace;
  if (auto text = read_file(trust_file())) {
    sv rest = *text, line;
    while (next_line(rest, line)) trusted_.emplace_back(trim(line));
  }
  load_file(cat({config_home(), "/hooks.json"}), false);
  for (sv folder : {sv("/.recode"), sv("/.codex")}) load_file(cat({workspace, folder, "/hooks.json"}), true);
}

Status Hooks::trust(sv id, bool trusted) {
  bool known = false;
  for (Hook &hook : hooks_) {
    if (hook.id != id) continue;
    known = true;
    hook.trusted = trusted || !hook.from_project;
  }
  if (!known) return fail("no_hook", {"there is no hook ", id});
  std::erase(trusted_, std::string(id));
  if (trusted) trusted_.emplace_back(id);
  std::string text;
  for (const std::string &one : trusted_) text += cat({one, "\n"});
  SOLO_CHECK(make_dirs(data_home()));
  return write_file_atomic(trust_file(), text);
}

bool Hooks::any(sv event) const {
  return std::any_of(hooks_.begin(), hooks_.end(), [&](const Hook &h) { return h.trusted && h.event == event; });
}

// A matcher is a regular expression that must match a whole name.
static bool matches(const Hook &hook, sv tool) {
  if (tool.empty() || hook.matcher.empty() || hook.matcher == "*") return true;
  std::string whole = cat({"^(?:", hook.matcher, ")$"});
  rce_regex *regex = nullptr;
  if (rce_regex_new(whole.data(), whole.size(), 0, &regex, nullptr) != RCE_OK) return false;
  std::vector<sv> names = tool_aliases(tool);
  names.push_back(tool);
  bool hit = std::any_of(names.begin(), names.end(), [&](sv name) {
    size_t from = 0, to = 0;
    return rce_regex_find(regex, reinterpret_cast<const u8 *>(name.data()), name.size(), 0, &from, &to) == 1;
  });
  rce_regex_free(regex);
  return hit;
}

Task<HookResult> Hooks::run(sv event, sv tool, std::string fields, HookContext context, Cancel *cancel) {
  HookResult result;
  std::vector<Hook> chosen;  // a copy: the list may be reloaded while they run
  for (const Hook &hook : hooks_) {
    if (hook.trusted && hook.event == event && matches(hook, tool)) chosen.push_back(hook);
  }
  for (const Hook &hook : chosen) {
    if (id_of(hook) != hook.id) {
      result.failures.push_back(cat({"the hook `", hook.command, "` was not run: a file it names has changed since you trusted it; see /hooks"}));
      continue;
    }
    Out input;
    input.obj().kv("hook_event_name", event).kv("session_id", context.session).kv("turn_id", context.turn);
    input.kv("cwd", context.workspace).kv("transcript_path", context.transcript).kv("model", context.model);
    input.kv("permission_mode", context.permission_mode);
    if (!tool.empty()) {
      std::vector<sv> names = tool_aliases(tool);
      input.kv("tool_name", names.empty() ? tool : names[0]).kv("recode_tool", tool);
    }
    std::string text = input.take();
    if (!fields.empty()) text += cat({",", fields});
    text += "}\n";
    Command command;
    command.argv = {"/bin/sh", "-c", hook.command};
    command.env = full_env();
    command.cwd = context.workspace;
    command.timeout_ms = hook.timeout_ms;
    command.input = std::move(text);
    std::string out, err;
    OnOutput keep = [&](bool is_err, sv bytes) {
      std::string &into = is_err ? err : out;
      into.append(bytes.substr(0, 65536 - std::min<size_t>(65536, into.size())));
    };
    Exit exit = co_await run_command(std::move(command), std::move(keep), cancel);
    if (exit.exited && exit.code == 2) {
      result.blocked = true;
      result.reason = to_utf8(trim(err));
      if (result.reason.empty()) result.reason = "a hook blocked this";
      break;
    }
    if (!exit.good()) {
      result.failures.push_back(cat({hook.event, " hook `", hook.command, "` failed: ", exit.describe()}));
      continue;
    }
    sv shown = trim(out);
    if (shown.empty()) continue;
    auto answer = json_parse(shown);
    if (!answer || !answer->is_object()) {
      // Plain text is context where the format says so, and noise elsewhere.
      if (event == "UserPromptSubmit" || event == "SessionStart") result.context += cat({to_utf8(shown), "\n"});
      continue;
    }
    Json specific = (*answer)["hookSpecificOutput"], decision = specific["permissionDecision"];
    if (std::string extra = specific["additionalContext"].str(); !extra.empty()) result.context += extra + "\n";
    bool stop = (*answer)["continue"] && !(*answer)["continue"].boolean(true);
    if ((*answer)["decision"].is("block") || decision.is("deny") || stop) {
      result.blocked = true;
      result.reason = specific["permissionDecisionReason"].str((*answer)["reason"].str((*answer)["stopReason"].str()));
      if (result.reason.empty()) result.reason = "a hook blocked this";
      break;
    }
    if (decision.is("allow") || (*answer)["decision"].is("approve")) result.allowed = true;
  }
  co_return result;
}

}  // namespace solo
