#include "gate.hpp"

#include <algorithm>
#include <cstring>

#include "guard.hpp"
#include "line.hpp"
#include "proc.hpp"
#include "recode_engine.h"
#include "tools.hpp"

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
      if (line::one_of(name, "git gh hub") && line::publishes(words, i)) return true;
    }
  }
  return false;
}

Verdict Gate::check(sv tool, Effect effect, sv subject, const std::string &root, const std::string &cwd) const {
  using Kind = Verdict::Kind;
  auto harm = effect == Effect::command ? harm_of(subject, root, cwd) : std::nullopt;
  if (harm && harm->code != "publishes")
    return {Kind::reject, cat({harm->message, ", which is refused in every mode. If you mean something smaller, name its exact path; if not, leave it to the person"}), harm->code};
  if (harm || (effect == Effect::command && pushes(subject)))
    return {Kind::reject, "publishing is the person's to do: git push is blocked in every mode", "publishes"};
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

// At most 20,000 characters go to the model or the person.
static std::string clip_text(sv text, bool *cut = nullptr) {
  constexpr size_t kMost = 20000;
  size_t end = 0;
  for (size_t seen = 0; end < text.size() && seen < kMost; seen++) {
    do end++;
    while (end < text.size() && (static_cast<u8>(text[end]) & 0xC0) == 0x80);
  }
  if (cut != nullptr) *cut = end < text.size();
  return end == text.size() ? std::string(text) : cat({text.substr(0, end), "\xE2\x80\xA6"});
}

// Whether the hook is about this tool; nullopt when its matcher is no regular expression.
static std::optional<bool> fits(const std::string &matcher, sv tool) {
  if (tool.empty() || matcher.empty() || matcher == "*") return true;
  std::string whole = cat({"^(?:", matcher, ")$"});
  rce_regex *regex = nullptr;
  if (rce_regex_new(whole.data(), whole.size(), 0, &regex, nullptr) != RCE_OK) return std::nullopt;
  std::vector<sv> names = tool_aliases(tool);
  names.push_back(tool);
  bool hit = std::any_of(names.begin(), names.end(), [&](sv name) {
    size_t from = 0, to = 0;
    return rce_regex_find(regex, reinterpret_cast<const u8 *>(name.data()), name.size(), 0, &from, &to) == 1;
  });
  rce_regex_free(regex);
  return hit;
}

// Somebody wrote each hook to guard something. So whatever keeps one from running is said, all of it in one line.
void Hooks::load_file(const std::string &path, bool from_project) {
  constexpr sv kEvents = "SessionStart UserPromptSubmit PreToolUse PostToolUse Stop";
  constexpr u64 kSeconds = 60, kMostSeconds = 7 * 24 * 3600;
  if (!exists(path)) return;
  auto text = read_file(path, 1u << 20);
  auto file = text ? json_parse(*text) : Result<Json>(text.error());
  if (!file) return problems_.push_back(cat({"no hook of ", path, " runs: ", file.error().message}));
  std::vector<std::string> wrong;
  auto tell = [&](std::initializer_list<sv> parts) {
    std::string one = cat(parts);
    if (std::find(wrong.begin(), wrong.end(), one) == wrong.end()) wrong.push_back(std::move(one));
  };

  auto read_one = [&](const std::string &event, const std::string &matcher, Json json) {
    if (!json.is_object()) return tell({"a hook of `", event, "` is not an object"});
    Json type = json["type"];
    if (!type.is_null() && lower(type.str()) != "command")
      return tell({"a hook of `", event, "` has the type `", type.str(type.raw()), "`, and solo runs only `command`"});
    Hook hook;
    hook.event = event;
    hook.matcher = matcher;
    hook.command = json["command"].str();
    hook.file = path;
    if (trim(hook.command).empty()) return tell({"a hook of `", event, "` has no `command`"});
    Json limit = json["timeout"];
    double seconds = limit.is_null() ? kSeconds : limit.number();
    if (!(seconds > 0)) {
      tell({"the `timeout` of `", hook.command, "` is not a number of seconds above 0, so it gets ", unum(kSeconds)});
      seconds = kSeconds;
    }
    hook.timeout_ms = std::max<u64>(1, static_cast<u64>(std::min<double>(seconds, kMostSeconds) * 1000));
    hook.from_project = from_project;
    hook.id = id_of(hook);
    hook.trusted = !from_project || std::find(trusted_.begin(), trusted_.end(), hook.id) != trusted_.end();
    hooks_.push_back(std::move(hook));
  };
  auto read_group = [&](const std::string &event, Json group) {
    Json list = group["hooks"], matcher = group["matcher"];
    if (!group.is_object() || !list) return tell({"an entry of `", event, "` has no list of `hooks`"});
    if (!list.is_array()) return tell({"in an entry of `", event, "`, `hooks` is not a list"});
    if (!matcher.is_null() && !matcher.is_string()) tell({"a `matcher` of `", event, "` is not text, so its hooks run for every tool"});
    std::string names(trim(matcher.str()));
    auto none = [&](const Tool &tool) { return !fits(names, tool.spec.name).value_or(true); };
    if (event.ends_with("ToolUse") && std::all_of(tools().begin(), tools().end(), none))
      tell({"the matcher `", names, "` fits no tool of solo's, so its hooks never run"});
    list.each([&](Json json) { read_one(event, names, json); });
  };

  Json events = (*file)["hooks"];
  if (!file->is_object()) {
    tell({"it is not an object"});
  } else if (!events) {
    if (file->raw().find('"') != sv::npos) tell({"it has no `hooks`"});  // an empty one is no mistake
  } else if (!events.is_object()) {
    tell({"`hooks` is not an object"});
  }
  events.members([&](std::string event, Json groups) {
    if (event.empty() || !line::one_of(event, kEvents)) return tell({"solo has no event `", event, "`, only ", kEvents});
    if (!groups.is_array()) return tell({"`", event, "` is not a list"});
    groups.each([&](Json group) { read_group(event, group); });
  });
  if (auto twice = json_repeated(*file)) tell({"it names `", *twice, "` twice, of which solo and other programs may take different ones"});

  if (wrong.empty()) return;
  constexpr size_t kShown = 8;
  std::string all;
  for (size_t i = 0; i < std::min(wrong.size(), kShown); i++) all += cat({i == 0 ? "" : "; ", clip_text(to_utf8(wrong[i]))});
  if (wrong.size() > kShown) all += cat({"; and ", unum(wrong.size() - kShown), " more"});
  problems_.push_back(cat({"in ", path, ": ", all}));
}

void Hooks::load(const std::string &workspace) {
  hooks_.clear();
  trusted_.clear();
  problems_.clear();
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

// A matcher is a regular expression that must match a whole name. One that is none holds for every tool: a
// hook that may say no is rather asked too often than never.
static bool matches(const Hook &hook, sv tool, std::vector<std::string> *problems = nullptr) {
  std::optional<bool> fit = fits(hook.matcher, tool);
  if (!fit && problems != nullptr) problems->push_back(cat({"the matcher `", hook.matcher, "` of the hook `", hook.command, "` is not a regular expression, so it was run for every tool"}));
  return fit.value_or(true);
}

bool Hooks::any(sv event, sv tool) const {
  return std::any_of(hooks_.begin(), hooks_.end(), [&](const Hook &h) { return h.trusted && h.event == event && matches(h, tool); });
}

HookResult read_hook(sv event, const HookOutput &said) {
  HookResult result;
  const Exit &exit = said.exit;
  auto warn = [&](std::string text) { result.failures.push_back(std::move(text)); };
  auto block = [&](std::string reason) {
    if (event == "SessionStart") return warn(cat({"said no, which nothing can at this point: ", reason}));
    result.blocked = true;
    result.reason = std::move(reason);
  };
  std::string out = to_utf8(said.out), err = to_utf8(said.err);
  sv why = trim(err), answer = trim(out);
  if (exit.exited && exit.code == 2) {
    block(why.empty() ? "the hook exited with status 2 and gave no reason" : clip_text(why));
    return result;
  }
  if (exit.cancelled) return result.cancelled = true, result;
  if (exit.spawn_errno != 0) return warn(cat({"could not be started (", strerror(exit.spawn_errno), "); it did not block"})), result;
  if (exit.timed_out) return warn(cat({"did not finish within ", unum(said.timeout_ms), " ms and was stopped; it did not block"})), result;
  if (!exit.exited) return warn("was ended by a signal; it did not block"), result;
  if (exit.code != 0) {
    std::string first = clip_text(why.substr(0, std::min<size_t>(utf8_floor(why, 300), why.find('\n'))));
    warn(cat({"exited with status ", num(exit.code), first.empty() ? "" : ": ", first, "; only status 2 blocks, so it did not block"}));
    return result;
  }
  if (said.cut) return block(cat({"the hook printed more than the ", unum(kHookOutput), " bytes that are kept, so its answer cannot be read"})), result;
  if (answer.empty()) return result;

  auto take_context = [&](sv text) {
    if (trim(text).empty()) return;
    bool cut = false;
    result.context = clip_text(text, &cut);
    if (cut) warn("sent more context than fits; it was cut short");
  };
  auto parsed = json_parse(answer);
  if (auto twice = parsed ? json_repeated(*parsed) : std::nullopt)
    return block(cat({"the hook's answer names `", clip_text(*twice), "` twice, so it cannot be read"})), result;
  if (!parsed && answer[0] == '{') return block("the hook's answer begins like JSON and is not valid JSON, so it cannot be read"), result;
  if (!parsed || !parsed->is_object()) {
    // Plain text is context where the format says so.
    if (event == "UserPromptSubmit" || event == "SessionStart") return take_context(answer), result;
    warn("printed output that is not a JSON object; the output was ignored and it did not block");
    return result;
  }
  Json top = *parsed, nested = top["hookSpecificOutput"];
  bool go_on = top["continue"].boolean(true);
  if (!go_on && event == "Stop") return result;  // the agent was about to stop, and is to
  // Both forms count, and the strictest answer in them. A reason belongs to what stands beside it.
  struct Voice {
    bool no = false, ask = false, yes = false;
    std::string reason;
  } voices[2];
  std::string other;
  for (size_t i = 0; i < 2; i++) {
    Json from = i == 0 ? top : nested;
    for (sv key : {sv("decision"), sv("permissionDecision")}) {
      std::string word = lower(trim(from[key].str()));
      if (word == "block" || word == "deny") {
        voices[i].no = true;
      } else if (word == "ask" && event == "PreToolUse") {
        voices[i].ask = true;
      } else if (word == "allow" || word == "approve") {
        voices[i].yes = true;
      } else if (!word.empty()) {
        other = word.substr(0, utf8_floor(word, 100));
      }
    }
    voices[i].reason = clip_text(trim(from["reason"].str(from["permissionDecisionReason"].str())));
  }
  auto reason_of = [&](bool Voice::*said_so) {
    for (const Voice &voice : voices) {
      if (voice.*said_so && !voice.reason.empty()) return voice.reason;
    }
    for (const Voice &voice : voices) {
      if (!voice.no && !voice.ask && !voice.yes && !voice.reason.empty()) return voice.reason;
    }
    return std::string();
  };
  if (!go_on || voices[0].no || voices[1].no) {
    std::string reason = reason_of(&Voice::no);
    if (reason.empty()) reason = clip_text(trim(top["stopReason"].str()));
    return block(reason.empty() ? "the hook blocked and gave no reason" : reason), result;
  }
  if (voices[0].ask || voices[1].ask) {
    result.ask = true;
    result.reason = reason_of(&Voice::ask);
    if (result.reason.empty()) result.reason = "a hook wants you to decide";
  } else {
    result.allowed = voices[0].yes || voices[1].yes;
  }
  if (!other.empty()) warn(cat({"answered `", other, "`, which is no decision here; it did not block"}));
  Json context = top["additionalContext"] ? top["additionalContext"] : nested["additionalContext"];
  if (context.is_string()) {
    take_context(context.str());
  } else if (!context.is_null()) {
    warn("sent `additionalContext` that is not a string; it was ignored");
  }
  return result;
}

Task<HookResult> Hooks::run(sv event, sv tool, std::string fields, HookContext context, Cancel *cancel) {
  HookResult result;
  std::vector<Hook> chosen;  // a copy: the list may be reloaded while they run
  for (const Hook &hook : hooks_) {
    if (hook.trusted && hook.event == event && matches(hook, tool, &result.failures)) chosen.push_back(hook);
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
    command.note = cat({context.records, "/", make_id("hook"), ".pid"});
    HookOutput said;
    said.timeout_ms = hook.timeout_ms;
    OnOutput keep = [&](bool is_err, sv bytes) {
      std::string &into = is_err ? said.err : said.out;
      size_t room = kHookOutput - into.size();
      into.append(bytes.substr(0, room));
      if (!is_err && bytes.size() > room) said.cut = true;
    };
    said.exit = co_await run_command(std::move(command), std::move(keep), cancel);
    HookResult one = read_hook(event, said);
    for (const std::string &failure : one.failures) result.failures.push_back(cat({event, " hook `", hook.command, "` ", failure}));
    if (!one.context.empty()) result.context += one.context + "\n";
    result.allowed |= one.allowed;
    if (one.ask && !result.ask) result.ask = true, result.reason = one.reason;
    result.cancelled = one.cancelled;
    if (one.blocked) result.blocked = true, result.reason = one.reason;
    if (one.blocked || one.cancelled) break;
  }
  co_return result;
}

}  // namespace solo
