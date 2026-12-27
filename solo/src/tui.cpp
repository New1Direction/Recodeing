// The terminal itself: a line editor at the bottom, everything else scrolling away above it. No
// alternate screen, so the terminal's own scrollback, search and copy work on the conversation.
#include "tui.hpp"

#include <signal.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <unistd.h>

#include <cerrno>
#include <cstring>
#include <map>

#include "provider.hpp"

namespace solo {

namespace {

u32 next_char(sv text, size_t &at) {
  u8 a = static_cast<u8>(text[at++]);
  int more = a >= 0xF0 ? 3 : a >= 0xE0 ? 2 : a >= 0xC0 ? 1 : 0;
  u32 c = more == 3 ? a & 7u : more == 2 ? a & 15u : more == 1 ? a & 31u : a;
  while (more-- > 0 && at < text.size()) c = c << 6 | (static_cast<u8>(text[at++]) & 63u);
  return c;
}
size_t width_of(u32 c) {
  if (c < 0x20 || (c >= 0x300 && c < 0x370) || c == 0x200D || (c >= 0xFE00 && c < 0xFE10)) return 0;
  bool wide = (c >= 0x1100 && c < 0x1160) || (c >= 0x2E80 && c < 0xA4D0) || (c >= 0xAC00 && c < 0xD7A4) || (c >= 0xF900 && c < 0xFB00) ||
              (c >= 0xFE30 && c < 0xFE70) || (c >= 0xFF00 && c < 0xFF61) || (c >= 0x1F300 && c < 0x1F650) || (c >= 0x1F900 && c < 0x1FA00) || (c >= 0x20000 && c < 0x3FFFE);
  return wide ? 2 : 1;
}

// Text from a model or a command must not drive the terminal: only colours of our own get out.
std::string plain(sv text) {
  std::string out;
  for (size_t i = 0; i < text.size();) {
    size_t from = i;
    u32 c = next_char(text, i);
    if (c == '\t') {
      out += "    ";
    } else if (c == '\n' || (c >= 0x20 && c != 0x7F && (c < 0x80 || c >= 0xA0) && !(c >= 0x202A && c <= 0x202E) && !(c >= 0x2066 && c <= 0x2069))) {
      out.append(text.substr(from, i - from));
    }
  }
  return out;
}

constexpr sv kReset = "\x1b[0m", kDim = "\x1b[2m", kBold = "\x1b[1m", kRed = "\x1b[31m", kGreen = "\x1b[32m", kYellow = "\x1b[33m", kCyan = "\x1b[36m";

struct Terminal {
  Port &port;
  std::string session, approval, model, status_text;
  bool raw_mode = false, busy = false, leaving = false;
  termios before{};
  int columns = 80;
  std::string live;  // the line of the reply that is still growing
  size_t area = 0;   // rows drawn below the scrolled text, the cursor on the last
  std::string input;
  size_t cursor = 0;
  std::vector<std::string> history;
  size_t history_at = 0;
  bool pasting = false;
  std::string keys;
  u64 next_id = 1;
  std::map<u64, std::string> asked;  // request id -> method
  std::string first_text;
  WaitList over;
  u64 last_interrupt = 0;
  int exit_code = 0;

  explicit Terminal(Port &port) : port(port) {}

  void put(sv text) { write_all(1, text); }
  void measure() {
    winsize size{};
    if (ioctl(1, TIOCGWINSZ, &size) == 0 && size.ws_col > 0) columns = size.ws_col;
  }

  // --- drawing ---
  size_t rows(sv text) const { return std::max<size_t>(1, (display_width(text) + static_cast<size_t>(columns) - 1) / static_cast<size_t>(columns)); }
  void erase() {
    if (!raw_mode || area == 0) return;
    put(area > 1 ? cat({"\r\x1b[", unum(area - 1), "A\x1b[J"}) : std::string("\r\x1b[J"));
    area = 0;
  }
  void draw() {
    if (!raw_mode) return;
    std::string out;
    area = 0;
    if (!live.empty()) {
      out += cat({live, "\r\n"});
      area += rows(live);
    }
    std::string bar = cat({busy ? "working" : "ready", model.empty() ? "" : " · ", model, status_text});
    bar = bar.substr(0, utf8_floor(bar, static_cast<size_t>(columns) - 1));
    out += cat({kDim, bar, kReset, "\r\n"});
    area += 1;
    // The input on one row, scrolled sideways around the cursor.
    std::string shown;
    for (char c : input) shown += c == '\n' ? "\xE2\x8F\x8E" : std::string(1, c);
    size_t extra = 0;
    for (size_t i = 0; i < cursor; i++) extra += input[i] == '\n' ? 2 : 0;
    size_t at = cursor + extra, room = static_cast<size_t>(std::max(columns - 4, 8)), from = 0;
    while (display_width(sv(shown).substr(from, at - from)) > room) {
      from++;
      while (from < shown.size() && (static_cast<u8>(shown[from]) & 0xC0) == 0x80) from++;
    }
    size_t end = from;
    while (end < shown.size() && display_width(sv(shown).substr(from, end - from)) < room) {
      size_t next = end;
      next_char(shown, next);
      end = next;
    }
    out += cat({approval.empty() ? kCyan : kYellow, approval.empty() ? "> " : "? ", kReset, sv(shown).substr(from, end - from)});
    size_t back = display_width(sv(shown).substr(at, end > at ? end - at : 0));
    if (back > 0) out += cat({"\x1b[", unum(back), "D"});
    area += 1;
    put(out);
  }
  void print(sv text) {  // whole lines, above the input
    erase();
    std::string out;
    sv rest = text, line;
    while (next_line(rest, line)) out += cat({line, raw_mode ? "\r\n" : "\n"});
    put(out);
    draw();
  }
  void flush_live() {
    if (live.empty()) return;
    std::string line = std::move(live);
    live.clear();
    print(line);
  }
  void stream(sv text) {
    live += plain(text);
    size_t end = live.rfind('\n');
    if (end == std::string::npos) {
      erase();
      return draw();
    }
    std::string ready = live.substr(0, end + 1);
    live.erase(0, end + 1);
    print(ready);
  }

  // --- requests ---
  void request(sv method, sv params) {
    u64 id = next_id++;
    asked[id] = method;
    Out out;
    out.obj().kv("id", id).kv("method", method).kraw("params", params).end();
    port.send(out.take());
  }
  void submit(std::string text) {
    if (trim(text).empty()) return;
    if (history.empty() || history.back() != text) history.push_back(text);
    history_at = history.size();
    // A path or a comment may begin with a slash as well; a command is one lower-case word.
    size_t word = text.find_first_not_of("abcdefghijklmnopqrstuvwxyz", 1);
    if (text[0] == '/' && text.size() > 1 && word != 1 && (word == std::string::npos || text[word] == ' ')) {
      SlashRequest slash = parse_slash(trim(text), session, approval);
      if (!slash.error.empty()) return print(cat({kRed, slash.error, kReset}));
      if (slash.method == "shutdown") return leave(0);
      return request(slash.method, slash.params);
    }
    Out out;
    out.obj().kv("session", session).kv("text", text).end();
    request("turn.send", out.text());
  }
  void leave(int code) {
    leaving = true;
    exit_code = code;
    over.notify_all();
  }

  // --- what comes back ---
  void on_line(sv line) {
    auto parsed = json_parse(line);
    if (!parsed) return;
    if ((*parsed)["event"]) return on_event(*parsed);
    u64 id = (*parsed)["id"].count().value_or(0);
    std::string method = asked[id];
    asked.erase(id);
    if (Json error = (*parsed)["error"]; error) {
      print(cat({kRed, plain(error["message"].str()), kReset}));
      if (method == "session.open" && session.empty()) leave(1);
      return;
    }
    on_result(method, (*parsed)["result"]);
  }

  void set_model(Json info) {
    if (Json settings = info["settings"]; settings) {
      model = cat({settings["model"].str(), settings["effort"].is("") ? "" : " ", settings["effort"].str(), " · ", settings["gate"].str(),
                   settings["booth"].boolean() ? "" : " · no sandbox", settings["network"].boolean() ? " · network" : ""});
    }
  }

  void on_result(const std::string &method, Json result) {
    if (method == "session.open") {
      session = result["session"].str();
      set_model(result);
      approval.clear();
      print(cat({kDim, "session ", session, " in ", plain(result["workspace"].str()), kReset}));
      if (!first_text.empty()) submit(std::exchange(first_text, {}));
    } else if (method == "session.set" || method == "session.info") {
      set_model(result);
      if (method == "session.info") print(pretty(result));
    } else if (method == "turn.send" || method == "turn.cancel" || method == "approval.answer" || method == "waiting.stop" || method == "swarm.cancel") {
      draw_again();
    } else if (method == "turn.list") {
      std::string out;
      result.each([&](Json turn) {
        out += cat({kBold, unum(turn["turn"].count().value_or(0)), kReset, "  ", turn["status"].str(), "  ", kDim, turn["before"].str(), kReset, "  ",
                    plain(one_line(turn["text"].str(), 60)), "\n"});
      });
      print(out.empty() ? "no turns yet" : out);
    } else if (method == "session.list") {
      std::string out;
      result.each([&](Json one) {
        out += cat({one["id"].str(), "  ", one["modified"].str().substr(0, 16), "  ", kDim, plain(one["workspace"].str()), kReset, "  ", plain(one_line(one["text"].str(), 50)), "\n"});
      });
      print(out.empty() ? "no sessions yet" : out);
    } else if (method == "diff") {
      std::string out;
      sv rest;
      std::string text = result["diff"].str();
      rest = text;
      sv line;
      while (next_line(rest, line)) {
        sv colour = line.starts_with("+") ? kGreen : line.starts_with("-") ? kRed : line.starts_with("@@") ? kCyan : sv();
        out += cat({colour, plain(line), colour.empty() ? sv() : kReset, "\n"});
      }
      print(out.empty() ? "no changes" : out);
    } else if (method == "rewind" || method == "restore" || method == "swarm.apply") {
      std::string out;
      for (sv key : {sv("written"), sv("deleted"), sv("conflicts")}) {
        result[key].each([&](Json path) { out += cat({key == "conflicts" ? kYellow : kDim, key == "conflicts" ? "left as it is, changed by someone else: " : cat({key, " "}), plain(path.str()), kReset, "\n"}); });
      }
      if (std::string safety = result["safety"].str(); !safety.empty()) out += cat({kDim, "/restore ", safety, " takes this back", kReset, "\n"});
      print(out.empty() ? "done; no files changed" : out);
      if (std::string dropped = result["dropped"].str(); !dropped.empty() && input.empty()) {
        input = dropped;  // to change and send again
        cursor = input.size();
        draw_again();
      }
    } else if (method == "fork") {
      print(cat({"forked as ", result["id"].str(), " in ", plain(result["workspace"].str()), "\nyou are now in the fork; /resume ", session, " goes back"}));
      session = result["id"].str();
    } else if (method == "methods") {
      std::string out;
      result.each([&](Json one) {
        std::string slash = one["slash"].str();
        out += cat({kCyan, slash, kReset, std::string(slash.size() < 34 ? 34 - slash.size() : 1, ' '), one["about"].str(), "\n"});
      });
      print(out + "/call METHOD JSON                  any method of the protocol by hand\n");
    } else {
      print(pretty(result));
    }
  }
  void draw_again() {
    erase();
    draw();
  }
  static std::string one_line(std::string text, size_t most) {
    for (char &c : text) c = c == '\n' ? ' ' : c;
    return text.size() > most ? text.substr(0, utf8_floor(text, most)) + "..." : text;
  }
  // JSON for reading: one member to a line, two levels deep.
  static std::string pretty(Json value) {
    std::string out;
    if (value.is_array()) {
      value.each([&](Json one) { out += plain(one.is_object() ? pretty(one) + "\n" : cat({one.is_string() ? one.str() : std::string(one.raw()), "\n"})); });
      return out.empty() ? "nothing\n" : out;
    }
    value.members([&](std::string key, Json member) { out += cat({key, ": ", plain(member.is_string() ? member.str() : std::string(member.raw())), "\n"}); });
    return out;
  }

  void on_event(Json event) {
    std::string type = event["event"].str();
    if (std::string from = event["session"].str(); !from.empty() && !session.empty() && from != session) return;
    if (type == "text") return stream(event["text"].str());
    if (type == "text.reset") {
      live.clear();
      return print(cat({kDim, "(starting this reply again)", kReset}));
    }
    if (type == "turn.start") {
      busy = true;
      std::string who = event["origin"].str();
      print(cat({"\n", kBold, who == "user" ? "you" : who, kReset, " ", plain(one_line(event["text"].str(), 2000))}));
    } else if (type == "steer") {
      flush_live();
      std::string who = event["origin"].str();
      print(cat({kBold, who == "user" ? "you" : who, kReset, kDim, " (read now) ", kReset, plain(one_line(event["text"].str(), 500))}));
    } else if (type == "call.start") {
      flush_live();
      Json args = event["args"];
      std::string subject = args["command"].str(args["path"].str(args["pattern"].str(args["glob"].str(args["query"].str(args["event"].str())))));
      if (subject.empty()) args["edits"].each([&](Json edit) { subject += edit["path"].str() + " "; });
      print(cat({kCyan, "* ", kReset, event["name"].str(), " ", kDim, plain(one_line(subject, 200)), kReset}));
    } else if (type == "call.end") {
      std::string text = event["text"].str(), out;
      bool failed = event["error"].boolean(), diff = event["name"].is("patch") || event["name"].is("write_file");
      sv rest = text, line;
      int shown = 0;
      while ((failed || diff || event["name"].is("execute_command")) && next_line(rest, line) && shown < (diff ? 40 : 8)) {
        sv colour = failed ? kRed : diff && line.starts_with("+") ? kGreen : diff && line.starts_with("-") ? kRed : kDim;
        out += cat({"  ", colour, plain(line), kReset, "\n"});
        shown++;
      }
      if (!rest.empty() && shown > 0) out += cat({"  ", kDim, "...", kReset, "\n"});
      if (!out.empty()) print(out);
    } else if (type == "approval") {
      approval = event["id"].str();
      print(cat({kYellow, "allow ", event["name"].str(), "? ", kReset, plain(event["subject"].str()), "\n", kDim, "y yes   n no   a always in this session", kReset}));
    } else if (type == "approval.done") {
      approval.clear();
      draw_again();
    } else if (type == "notice" || type == "swarm.notice") {
      flush_live();
      print(cat({kDim, "- ", plain(event["text"].str()), kReset}));
    } else if (type == "check.start") {
      print(cat({kDim, "checking: ", plain(event["command"].str()), kReset}));
    } else if (type == "wake" || type == "command.end") {
      if (type == "command.end") print(cat({kDim, "background command ended: ", plain(one_line(event["command"].str(), 100)), " (", event["exit"].str(), ")", kReset}));
    } else if (type == "turn.end") {
      flush_live();
      print(receipt_line(event["receipt"]));
      if (Json error = event["receipt"]["error"]; error) print(cat({kRed, plain(error.str()), kReset}));
    } else if (type == "idle") {
      busy = false;
      draw_again();
    } else if (type == "usage") {
      draw_again();
    } else if (type == "swarm.member") {
      status_text = cat({" · swarm: agent ", num(event["member"].integer()), " ", event["status"].str(), ", ", num(event["live"].integer()), " live"});
      draw_again();
    } else if (type == "swarm.end") {
      status_text.clear();
      Json swarm = event["swarm"];
      print(cat({kBold, "swarm ", swarm["status"].str(), kReset, "  ", num(swarm["passed"].integer()), " of ", num(swarm["agents"].integer()), " passed",
                 swarm["winner"].integer() != 0 ? cat({", winner ", num(swarm["winner"].integer()), "; /swarm apply puts it into the project"}) : std::string(),
                 swarm["joined"].is("") ? "" : "; /swarm apply puts the joined result into the project"}));
    } else if (type == "github") {
      Json checks = event["github"]["checks"];
      print(cat({kDim, "PR ", num(event["github"]["pr"].integer()), ": ", num(checks["passed"].integer()), " passed, ", num(checks["failed"].integer()), " failed, ",
                 num(checks["pending"].integer()), " pending", kReset}));
    } else if (type == "lagged") {
      print(cat({kYellow, "some output was skipped", kReset}));
    }
  }

  static std::string receipt_line(Json r) {
    int files = 0;
    i64 added = 0, removed = 0;
    r["files"].each([&](Json file) { files++, added += file["added"].integer(), removed += file["removed"].integer(); });
    int failed = 0, commands = 0, tests = 0, passed = 0;
    r["commands"].each([&](Json c) { commands++, failed += c["exit"] && !c["exit"].is("0"); });
    r["tests"].each([&](Json t) { tests++, passed += t["passed"].boolean(); });
    std::string out = cat({kDim, r["status"].str()});
    if (files > 0) out += cat({" · ", num(files), files == 1 ? " file +" : " files +", num(added), " -", num(removed)});
    if (commands > 0) out += cat({" · ", num(commands), commands == 1 ? " command" : " commands", failed > 0 ? cat({", ", num(failed), " failed"}) : std::string()});
    if (tests > 0) out += cat({" · tests ", num(passed), "/", num(tests)});
    u64 tokens = 0;
    for (sv part : {sv("input"), sv("output"), sv("cache_read"), sv("cache_write")}) tokens = plus(tokens, r["tokens"][part].count().value_or(0));
    out += cat({" · ", r["tokens"]["known"].boolean() && tokens != ~u64{0} ? "" : "at least ", unum(tokens), " tokens"});
    if (std::optional<u64> cost = r["cost_micro_usd"].count()) {
      out += cat({" · ", dollars(*cost, Digits::four)});
    } else {
      out += " · cost unknown";
    }
    char seconds[32];
    snprintf(seconds, sizeof seconds, " · %.1f s", static_cast<double>(r["runtime_ms"].integer()) / 1000);
    return cat({out, seconds, kReset});
  }

  // --- keys ---
  void interrupt() {
    if (!input.empty()) {
      input.clear();
      cursor = 0;
      return draw_again();
    }
    if (busy) {
      Out out;
      out.obj().kv("session", session).end();
      return request("turn.cancel", out.text());
    }
    if (mono_ms() - last_interrupt < 2000) return leave(0);
    last_interrupt = mono_ms();
    print(cat({kDim, "Ctrl-C again to leave", kReset}));
  }
  size_t left_of(size_t at) const {
    if (at == 0) return 0;
    at--;
    while (at > 0 && (static_cast<u8>(input[at]) & 0xC0) == 0x80) at--;
    return at;
  }
  size_t right_of(size_t at) const {
    if (at >= input.size()) return input.size();
    at++;
    while (at < input.size() && (static_cast<u8>(input[at]) & 0xC0) == 0x80) at++;
    return at;
  }
  void recall(int step) {
    size_t to = history_at + static_cast<size_t>(step);
    if (to > history.size()) return;
    history_at = to;
    input = to < history.size() ? history[to] : std::string();
    cursor = input.size();
  }
  void insert(sv text) {
    input.insert(cursor, text);
    cursor += text.size();
  }
  // Handles what is complete in `keys`; the start of an escape sequence stays for the next read.
  void on_keys() {
    size_t at = 0;
    while (at < keys.size() && !leaving) {
      sv rest = sv(keys).substr(at);
      if (pasting) {
        size_t end = rest.find("\x1b[201~");
        if (end == sv::npos) {
          size_t keep = std::min<size_t>(rest.size(), 5);  // the end mark may be cut in two
          insert(rest.substr(0, rest.size() - keep));
          at = keys.size() - keep;
          break;
        }
        insert(rest.substr(0, end));
        pasting = false;
        at += end + 6;
        continue;
      }
      char c = rest[0];
      if (c == '\x1b') {
        if (rest.size() == 1) break;
        if (rest[1] == '\r' || rest[1] == '\n') {
          insert("\n");
          at += 2;
          continue;
        }
        if (rest[1] != '[' && rest[1] != 'O') {
          at += 2;
          continue;
        }
        size_t end = 2;
        while (end < rest.size() && (rest[end] < '@' || rest[end] > '~')) end++;
        if (end >= rest.size()) break;
        sv code = rest.substr(2, end - 1);
        if (code == "200~") pasting = true;
        if (code == "D") cursor = left_of(cursor);
        if (code == "C") cursor = right_of(cursor);
        if (code == "A") recall(-1);
        if (code == "B") recall(1);
        if (code == "H" || code == "1~") cursor = 0;
        if (code == "F" || code == "4~") cursor = input.size();
        if (code == "3~") input.erase(cursor, right_of(cursor) - cursor);
        at += end + 1;
        continue;
      }
      at++;
      if (!approval.empty() && input.empty() && (c == 'y' || c == 'n' || c == 'a')) {
        SlashRequest answer = parse_slash(c == 'y' ? "/yes" : c == 'n' ? "/no" : "/always", session, approval);
        request(answer.method, answer.params);
        continue;
      }
      if (c == '\r') {
        std::string text = std::move(input);
        input.clear();
        cursor = 0;
        submit(std::move(text));
      } else if (c == '\n') {
        insert("\n");
      } else if (c == 3) {
        interrupt();
      } else if (c == 4) {
        if (input.empty() && !busy) return leave(0);
      } else if (c == 1) {
        cursor = 0;
      } else if (c == 5) {
        cursor = input.size();
      } else if (c == 11) {
        input.erase(cursor);
      } else if (c == 21) {
        input.erase(0, cursor);
        cursor = 0;
      } else if (c == 23) {
        size_t from = cursor;
        while (from > 0 && input[from - 1] == ' ') from--;
        while (from > 0 && input[from - 1] != ' ') from--;
        input.erase(from, cursor - from);
        cursor = from;
      } else if (c == 12) {
        put("\x1b[2J\x1b[H");
        area = 0;
      } else if (c == 127 || c == 8) {
        size_t from = left_of(cursor);
        input.erase(from, cursor - from);
        cursor = from;
      } else if (static_cast<u8>(c) >= 0x20 || c == '\t') {
        insert(sv(&c, 1));
      }
    }
    keys.erase(0, at);
    draw_again();
  }
};

Task<Unit> read_keys(Terminal &terminal, Cancel &cancel) {
  char buffer[4096];
  std::string line;
  while (!terminal.leaving) {
    if (co_await loop().readable(0, 0, &cancel) == Woke::cancelled) break;
    ssize_t got = ::read(0, buffer, sizeof buffer);  // the loop said there is something
    if (got < 0 && (errno == EINTR || errno == EAGAIN)) continue;
    if (got <= 0) {
      if (terminal.raw_mode) terminal.leave(0);
      break;
    }
    if (terminal.raw_mode) {
      terminal.keys.append(buffer, static_cast<size_t>(got));
      terminal.on_keys();
      continue;
    }
    line.append(buffer, static_cast<size_t>(got));
    for (size_t end; (end = line.find('\n')) != std::string::npos; line.erase(0, end + 1)) terminal.submit(line.substr(0, end));
  }
  co_return Unit{};
}

}  // namespace

size_t display_width(sv text) {
  size_t width = 0;
  for (size_t i = 0; i < text.size();) {
    if (text[i] == '\x1b' && i + 1 < text.size() && text[i + 1] == '[') {  // a colour of ours
      i += 2;
      while (i < text.size() && (text[i] < '@' || text[i] > '~')) i++;
      i++;
      continue;
    }
    width += width_of(next_char(text, i));
  }
  return width;
}

Task<int> run_terminal(Port &port, std::string open, std::string first_text) {
  Terminal terminal(port);
  terminal.first_text = std::move(first_text);
  terminal.measure();
  if (isatty(0) && isatty(1) && tcgetattr(0, &terminal.before) == 0) {
    termios raw = terminal.before;
    raw.c_iflag &= ~static_cast<tcflag_t>(IXON | ICRNL | INLCR | IGNCR);
    raw.c_lflag &= ~static_cast<tcflag_t>(ECHO | ICANON | ISIG | IEXTEN);
    raw.c_cc[VMIN] = 1;
    raw.c_cc[VTIME] = 0;
    terminal.raw_mode = tcsetattr(0, TCSADRAIN, &raw) == 0;
    if (terminal.raw_mode) terminal.put("\x1b[?2004h");  // pastes arrive marked
  }
  port.on_line = [&terminal](sv line) { terminal.on_line(line); };
  loop().on_signal = [&terminal](int signo) {
    if (signo == SIGWINCH) {
      terminal.measure();
      terminal.draw_again();
    } else if (signo == SIGINT) {
      terminal.interrupt();
    } else {
      terminal.leave(0);
    }
  };
  Cancel cancel;
  Group reader;
  reader.add();
  loop().spawn([](Terminal &terminal, Cancel &cancel, Group &reader) -> Task<Unit> {
    (void)co_await read_keys(terminal, cancel);
    reader.done();
    co_return Unit{};
  }(terminal, cancel, reader));
  loop().spawn([](Terminal &terminal, Port &port, Cancel &cancel) -> Task<Unit> {
    while (!port.closed) {
      if (co_await loop().wait(port.closed_list, 0, &cancel) == Woke::cancelled) co_return Unit{};
    }
    terminal.leave(1);
    co_return Unit{};
  }(terminal, port, cancel));
  terminal.request("session.open", open);
  while (!terminal.leaving) (void)co_await loop().wait(terminal.over);
  cancel.fire();
  (void)co_await reader.wait();
  port.on_line = {};
  loop().on_signal = {};
  terminal.erase();
  if (terminal.raw_mode) {
    terminal.put("\x1b[?2004l");
    tcsetattr(0, TCSANOW, &terminal.before);  // not after a drain, which waits for a terminal that is gone
  }
  if (!terminal.session.empty()) printf("to go on: recode-solo --resume %s\n", terminal.session.c_str());
  fflush(stdout);
  co_return terminal.exit_code;
}

}  // namespace solo
