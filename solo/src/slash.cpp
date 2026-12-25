// From what a person types after "/" to a request of the protocol.
#include "tui.hpp"

namespace solo {

namespace {
struct Words {
  std::vector<std::string> list;
  sv rest;  // everything after the command
  sv operator[](size_t at) const { return at < list.size() ? sv(list[at]) : sv(); }
};
Words split(sv line) {
  Words out;
  size_t space = line.find(' ');
  out.rest = space == sv::npos ? sv() : trim(line.substr(space));
  while (!(line = trim(line)).empty()) {
    size_t end = std::min(line.find(' '), line.size());
    out.list.emplace_back(line.substr(0, end));
    line.remove_prefix(end);
  }
  return out;
}
bool has(const Words &words, sv flag) {
  for (const std::string &word : words.list) {
    if (word == flag) return true;
  }
  return false;
}
// A value typed by hand: a number, true or false, or else text.
void put_value(Out &out, sv key, sv text) {
  u64 number = 0;
  if (parse_u64(text, number)) {
    out.kv(key, number);
  } else if (text == "true" || text == "on" || text == "yes") {
    out.kv(key, true);
  } else if (text == "false" || text == "off" || text == "no") {
    out.kv(key, false);
  } else {
    out.kv(key, text);
  }
}
}  // namespace

SlashRequest parse_slash(sv line, sv session, sv approval) {
  Words w = split(line);
  sv name = w[0];
  Out out;
  out.obj();
  auto done = [&](sv method) -> SlashRequest {
    out.end();
    return {std::string(method), out.take(), {}};
  };
  auto usage = [](sv text) -> SlashRequest { return {{}, {}, cat({"usage: ", text})}; };
  // Commands that need no session.
  if (name == "/about") return done("hello");
  if (name == "/help") return done("methods");
  if (name == "/stats") return done("stats");
  if (name == "/quit" || name == "/exit") return done("shutdown");
  if (name == "/sessions") return done("session.list");
  if (name == "/new") return out.kv("workspace", w[1].empty() ? sv(".") : w[1]), done("session.open");
  if (name == "/resume") return w[1].empty() ? usage("/resume ID (/sessions lists them)") : (out.kv("resume", w[1]), done("session.open"));
  if (name == "/events") return put_value(out, "since", w[1].empty() ? sv("0") : w[1]), done("events");
  if (name == "/call") {  // any method at all, by hand
    size_t space = w.rest.find(' ');
    std::string params(space == sv::npos ? sv("{}") : trim(w.rest.substr(space)));
    if (w[1].empty() || !json_parse(params)) return usage("/call METHOD {\"json\":\"params\"}");
    return {std::string(w[1]), params, {}};
  }
  if (name == "/swarm") {
    if (w[1] == "status") return out.kv("swarm", w[2]), done("swarm.status");
    if (w[1] == "cancel") return out.kv("swarm", w[2]), done("swarm.cancel");
    if (w[1] == "apply") {
      put_value(out, "member", w[2].empty() ? sv("0") : w[2]);
      return done("swarm.apply");
    }
    auto file = w[1].empty() ? Result<std::string>(Error{}) : read_file(std::string(w[1]), 1u << 20);
    if (!file || !json_parse(*file)) return usage("/swarm SPEC.json | status | apply [MEMBER] | cancel");
    return {"swarm.start", *file, {}};
  }
  out.kv("session", session);
  if (name == "/models") return w[1].empty() ? done("models") : (out.kv("provider", w[1]), done("models"));
  if (name == "/status") return done("session.info");
  if (name == "/close") return done("session.close");
  if (name == "/stop") return done("turn.cancel");
  if (name == "/wait") return done("turn.wait");
  if (name == "/turns") return done("turn.list");
  if (name == "/ps") return done("waiting");
  if (name == "/snapshot") return done("snapshot");
  if (name == "/now") return w.rest.empty() ? usage("/now MESSAGE") : (out.kv("text", w.rest).kv("now", true), done("turn.send"));
  if (name == "/yes" || name == "/no" || name == "/always") {
    if (approval.empty()) return {{}, {}, "nothing is waiting for an answer"};
    out.kv("id", approval).kv("allow", name != "/no").kv("remember", name == "/always");
    return done("approval.answer");
  }
  if (name == "/rewind") {
    u64 turn = 0;
    if (!parse_u64(w[1], turn)) return usage("/rewind TURN [chat | exact] (/turns lists them)");
    out.kv("turn", turn).kv("files", !has(w, "chat")).kv("exact", has(w, "exact"));
    return done("rewind");
  }
  if (name == "/fork") {
    u64 turn = 0;
    if (!w[1].empty() && !parse_u64(w[1], turn)) return usage("/fork [TURN] [FOLDER]");
    out.kv("turn", turn).kv("folder", w[2]);
    return done("fork");
  }
  if (name == "/diff") {
    // Snapshot ids begin with s_; anything else is a path.
    size_t at = 1;
    if (w[at].starts_with("s_")) out.kv("from", w[at++]);
    if (w[at].starts_with("s_")) out.kv("to", w[at++]);
    if (!w[at].empty()) out.kv("path", w[at]);
    return done("diff");
  }
  if (name == "/restore") {
    if (!w[1].starts_with("s_")) return usage("/restore SNAPSHOT [PATH ...]");
    out.kv("snapshot", w[1]).key("paths").arr();
    for (size_t i = 2; i < w.list.size(); i++) out.val(w.list[i]);
    out.end();
    return done("restore");
  }
  if (name == "/prune") return put_value(out, "keep", w[1].empty() ? sv("200") : w[1]), done("snapshot.prune");
  if (name == "/kill") return w[1].empty() ? usage("/kill ID (/ps lists them)") : (out.kv("id", w[1]), done("waiting.stop"));
  if (name == "/wake") {
    if (w[1] == "file") {
      out.kv("event", "file").kv("path", w[2]);
    } else if (w[1] == "pr" || w[1] == "run") {
      out.kv("event", "ci");
      put_value(out, w[1], w[2]);
    } else if (u64 seconds = 0; parse_u64(w[1], seconds)) {
      out.kv("event", "timer").kv("seconds", seconds);
      if (w.rest.find(' ') != sv::npos) out.kv("note", trim(w.rest.substr(w.rest.find(' '))));
    } else {
      return usage("/wake SECONDS [NOTE] | file PATH | pr NUMBER | run ID");
    }
    return done("waiting.add");
  }
  if (name == "/receipt") return put_value(out, "last", w[1].empty() ? sv("1") : w[1]), done("receipts");
  if (name == "/hooks") {
    if (!w[1].empty() && w[2].empty()) return usage("/hooks [trust | distrust ID]");
    if (!w[1].empty()) out.kv("id", w[2]).kv("trust", w[1] == "trust");
    return done("hooks");
  }
  Out setting;
  setting.obj().kv("session", session).key("settings").obj();
  auto change = [&](sv key, sv value, sv how) -> SlashRequest {
    if (value.empty()) return usage(how);
    put_value(setting, key, value);
    setting.end().end();
    return {"session.set", setting.take(), {}};
  };
  if (name == "/model") {
    size_t slash = w[1].find(':');  // provider:model
    if (slash != sv::npos) setting.kv("provider", w[1].substr(0, slash));
    return change("model", slash == sv::npos ? w[1] : w[1].substr(slash + 1), "/model [PROVIDER:]MODEL");
  }
  if (name == "/effort") return change("effort", w[1], "/effort low | medium | high | xhigh | max");
  if (name == "/gate") return change("gate", w[1], "/gate ask | workspace | free");
  if (name == "/budget") {
    // Dollars as people write them; the protocol counts in millionths.
    std::string text(w[1].starts_with('$') ? w[1].substr(1) : w[1]);
    if (text.empty()) return usage("/budget DOLLARS");
    double dollars = strtod(text.c_str(), nullptr);
    if (!(dollars > 0) || dollars > 1e6) return usage("/budget DOLLARS");
    return change("max_cost_micro_usd", unum(static_cast<u64>(dollars * 1e6)), "/budget DOLLARS");
  }
  if (name == "/set") return change(w[1], trim(w.rest.substr(std::min(w.rest.size(), w[1].size()))), "/set NAME VALUE (/status shows the names)");
  return {{}, {}, cat({"there is no command ", name, "; /help lists them"})};
}

}  // namespace solo
