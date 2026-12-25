#include "session.hpp"

#include <sys/stat.h>

#include <algorithm>

namespace solo {

void Settings::write(Out &out) const {
  out.kv("provider", service).kv("model", model).kv("effort", effort).kv("gate", gate_name(gate));
  out.kv("booth", booth).kv("network", network).kv("snapshots", snapshots).kv("github", github).kv("recover", recover);
  out.kv("max_requests", budget.requests).kv("max_tokens", budget.tokens).kv("max_cost_micro_usd", budget.cost_micro_usd);
  out.kv("max_seconds", budget.wall_ms / 1000).kv("max_output", max_output).kv("context", context);
  out.kv("max_rounds", max_rounds).kv("max_wakes", max_wakes).kv("resend_unknown", resend_unknown);
  out.kv("verify", verify).kv("verify_rounds", verify_rounds).kv("bench", bench);
}

Status Settings::read(Json json) {
  Settings next = *this;
  std::string bad;
  json.members([&](std::string key, Json value) {
    auto text = [&](std::string &into) { value.is_string() ? void(into = value.str()) : void(bad = key); };
    auto flag = [&](bool &into) { value.is_bool() ? void(into = value.boolean()) : void(bad = key); };
    auto count = [&](auto &into, u64 scale = 1) {
      std::optional<u64> number = value.count();
      if (!number || *number > (u64{1} << 50)) return void(bad = key);
      into = static_cast<std::remove_reference_t<decltype(into)>>(*number * scale);
    };
    if (key == "provider") return find_service(value.str()) != nullptr ? text(next.service) : void(bad = key);
    if (key == "model") return text(next.model);
    if (key == "effort") return text(next.effort);
    if (key == "gate") {
      auto mode = gate_mode(value.str());
      return mode ? void(next.gate = *mode) : void(bad = key);
    }
    if (key == "booth") return flag(next.booth);
    if (key == "network") return flag(next.network);
    if (key == "snapshots") return flag(next.snapshots);
    if (key == "github") return flag(next.github);
    if (key == "recover") return flag(next.recover);
    if (key == "max_requests") return count(next.budget.requests);
    if (key == "max_tokens") return count(next.budget.tokens);
    if (key == "max_cost_micro_usd") return count(next.budget.cost_micro_usd);
    if (key == "max_seconds") return count(next.budget.wall_ms, 1000);
    if (key == "max_output") return count(next.max_output);
    if (key == "context") return count(next.context);
    if (key == "max_rounds") return count(next.max_rounds);
    if (key == "max_wakes") return count(next.max_wakes);
    if (key == "resend_unknown") return count(next.resend_unknown);
    if (key == "verify") return text(next.verify);
    if (key == "verify_rounds") return count(next.verify_rounds);
    if (key == "bench") return text(next.bench);
    bad = key;
  });
  if (!bad.empty()) return fail("bad_setting", {"the setting `", bad, "` is unknown or has a value it cannot take"});
  *this = std::move(next);
  return ok();
}

// --- folding --------------------------------------------------------------------------------------

std::string SessionState::close_round() const {
  Out out;
  out.obj().kv("role", "tool").key("results").arr();
  for (const Call &call : open_calls) {
    if (auto known = results.find(call.id); known != results.end()) {
      out.raw(known->second);
      continue;
    }
    bool begun = started.count(call.id) != 0;
    out.obj().kv("id", call.id).kv("name", call.name);
    out.kv("text", begun ? "The agent stopped while this ran, so whether and how far it took effect is unknown. "
                           "Check before doing it again."
                         : "This was not run: the turn ended first.");
    out.kv("error", true).end();
  }
  out.end().end();
  return out.take();
}

void SessionState::fold(Json record) {
  Json type = record["t"];
  auto add_item = [&](std::string item) {
    if (store_items) items.push_back(std::move(item));
    item_count++;
  };
  if (type.is("session")) {
    id = record["id"].str();
    workspace = record["workspace"].str();
    store = record["store"].str();
    created = record["created"].str();
    parent = record["parent"].str();
    (void)settings.read(record["settings"]);
  } else if (type.is("set")) {
    (void)settings.read(record["settings"]);
  } else if (type.is("turn")) {
    Turn turn;
    turn.n = turns.size() + 1;
    turn.origin = record["origin"].str();
    turn.first_item = item_count;
    if (turn.origin == "wake") wake_turns++;
    if (turn.origin == "user") wake_turns = 0;
    turns.push_back(std::move(turn));
  } else if (type.is("before")) {
    if (!turns.empty()) turns.back().before = record["id"].str();
  } else if (type.is("item")) {
    Json item = record["item"];
    if (item["role"].is("user") && !turns.empty() && turns.back().text.empty()) {
      std::string text = item["text"].str();
      turns.back().text = text.substr(0, utf8_floor(text, 200));
    }
    if (item["role"].is("assistant")) {
      open_calls.clear();
      started.clear();
      results.clear();
      item["calls"].each([&](Json call) { open_calls.push_back({call["id"].str(), call["name"].str(), {}}); });
    }
    add_item(std::string(item.raw()));
  } else if (type.is("call")) {
    started[record["id"].str()] = record["name"].str();
    if (!turns.empty()) turns.back().effects = true;
  } else if (type.is("result")) {
    results[record["id"].str()] = record["result"].raw();
  } else if (type.is("round")) {
    add_item(close_round());
    open_calls.clear();
    started.clear();
    results.clear();
  } else if (type.is("used")) {
    requests += record["requests"].count().value_or(0);
    tokens += record["tokens"].count().value_or(0);
    cost += record["cost_micro_usd"].count().value_or(0);
    spend_exact &= record["exact"].boolean(true);
    cost_bounded &= record["bounded"].boolean(true);
  } else if (type.is("end")) {
    if (turns.empty()) return;
    Turn &turn = turns.back();
    turn.status = record["status"].str();
    turn.after = record["after"].str();
    turn.inexact = record["inexact"].boolean();
    turn.receipt = record["receipt"].raw();
  } else if (type.is("rewind")) {
    // Turns from `to` on no longer count. What they cost still does, and so does the journal.
    u64 to = record["to"].count().value_or(0);
    if (to == 0 || to > turns.size()) return;
    size_t first = turns[to - 1].first_item;
    turns.resize(to - 1);
    open_calls.clear();
    started.clear();
    results.clear();
    if (first >= keep) {
      if (store_items) items.resize(first - keep);
    } else {
      folded_past = true;
    }
    item_count = first;
  } else if (type.is("compact")) {
    size_t from = static_cast<size_t>(record["keep"].count().value_or(0));
    if (from < keep || from > item_count) return;
    if (store_items) items.erase(items.begin(), items.begin() + static_cast<std::ptrdiff_t>(from - keep));
    keep = from;
    digest = record["digest"].str();
  } else if (type.is("wake")) {
    std::string wake_id = record["id"].str();
    std::erase_if(wakes, [&](const Wake &wake) { return wake.id == wake_id; });
    if (record["done"].boolean()) return;
    Wake wake;
    wake.id = wake_id;
    wake.kind = record["kind"].str();
    wake.note = record["note"].str();
    wake.subject = record["subject"].str();
    wake.detail = record["detail"].str();
    wake.at = record["at"].count().value_or(0);
    wakes.push_back(std::move(wake));
  }
}

Result<SessionState> fold_journal(const std::string &path) {
  std::vector<size_t> skip;
  for (;;) {
    SessionState state;
    std::vector<size_t> applied;  // the compact records in effect
    size_t at = 0;
    SOLO_CHECK(Journal::read(path, [&](Json record) {
      if (record["t"].is("compact")) {
        size_t me = at++;
        if (std::find(skip.begin(), skip.end(), me) != skip.end()) return true;
        applied.push_back(me);
      }
      state.fold(record);
      if (!state.folded_past) return true;
      skip.insert(skip.end(), applied.begin(), applied.end());
      return false;
    }));
    if (!state.folded_past) return state;
  }
}

// --- finding sessions -----------------------------------------------------------------------------

std::string sessions_home() { return cat({data_home(), "/sessions"}); }

Result<SessionFile> find_session(sv id) {
  if (id.empty() || id.find('/') != sv::npos || id.starts_with('.')) return fail("no_session", {"there is no session ", id});
  // Any unmistakable beginning of an id will do.
  std::string found;
  for (const std::string &name : list_dir(sessions_home())) {
    if (!name.starts_with(id)) continue;
    if (name == id) {
      found = name;
      break;
    }
    if (!found.empty()) return fail("ambiguous", {"more than one session begins with ", id});
    found = name;
  }
  if (found.empty()) return fail("no_session", {"there is no session ", id});
  std::string folder = cat({sessions_home(), "/", found});
  return SessionFile{found, cat({folder, "/journal.jsonl"}), folder};
}

std::vector<SessionInfo> list_sessions(size_t limit) {
  std::vector<SessionInfo> all;
  for (std::string &name : list_dir(sessions_home())) {
    struct stat info{};
    if (stat(cat({sessions_home(), "/", name, "/journal.jsonl"}).c_str(), &info) != 0) continue;
#ifdef __APPLE__
    u64 modified = static_cast<u64>(info.st_mtimespec.tv_sec) * 1000;
#else
    u64 modified = static_cast<u64>(info.st_mtim.tv_sec) * 1000;
#endif
    SessionInfo one;
    one.id = std::move(name);
    one.modified = modified;
    all.push_back(std::move(one));
  }
  std::sort(all.begin(), all.end(), [](const SessionInfo &a, const SessionInfo &b) { return a.modified > b.modified; });
  if (all.size() > limit) all.resize(limit);
  for (SessionInfo &one : all) {
    (void)Journal::read(cat({sessions_home(), "/", one.id, "/journal.jsonl"}), [&](Json record) {
      if (record["t"].is("session")) {
        one.workspace = record["workspace"].str();
        one.created = record["created"].str();
        one.model = record["settings"]["model"].str();
      } else if (record["t"].is("turn")) {
        one.turns++;
      } else if (one.first_text.empty() && record["t"].is("item")) {
        std::string text = record["item"]["text"].str();
        one.first_text = text.substr(0, utf8_floor(text, 120));
      }
      return true;
    });
  }
  return all;
}

// --- compaction -----------------------------------------------------------------------------------

std::string make_digest(const std::vector<std::string> &items, size_t count, sv earlier, size_t limit) {
  std::vector<std::string> lines;
  auto clip = [](std::string text, size_t most) {
    for (char &c : text) c = c == '\n' ? ' ' : c;
    if (text.size() <= most) return text;
    return cat({sv(text).substr(0, utf8_floor(text, most)), " [cut]"});
  };
  for (size_t i = 0; i < count && i < items.size(); i++) {
    Json item(items[i]);
    if (item["role"].is("user")) {
      lines.push_back(cat({"- message: ", clip(item["text"].str(), 1500)}));
    } else if (item["role"].is("assistant")) {
      if (std::string text = item["text"].str(); !trim(text).empty()) lines.push_back(cat({"- you said: ", clip(text, 500)}));
      item["calls"].each([&](Json call) {
        Json args = call["args"];
        std::string subject = args["command"].str(args["path"].str(args["pattern"].str()));
        if (subject.empty()) args["edits"].each([&](Json edit) { subject += edit["path"].str() + " "; });
        lines.push_back(cat({"- you called ", call["name"].str(), ": ", clip(subject, 160)}));
      });
    } else {
      item["results"].each([&](Json result) {
        if (result["error"].boolean()) lines.push_back(cat({"  it failed: ", clip(result["text"].str(), 200)}));
      });
    }
  }
  // The beginning says what the work is and the end where it stands, so the middle goes first.
  size_t total = earlier.size();
  for (const std::string &line : lines) total += line.size() + 1;
  size_t head = std::min<size_t>(lines.size(), 4), left_out = 0;
  std::string out;
  if (!earlier.empty()) out = cat({clip(std::string(earlier), limit / 3), "\n"});
  for (size_t i = 0; i < lines.size(); i++) {
    if (i >= head && total > limit) {
      total -= lines[i].size() + 1;
      left_out++;
      continue;
    }
    if (left_out > 0) out += cat({"- [", unum(left_out), " steps left out]\n"});
    left_out = 0;
    out += cat({lines[i], "\n"});
  }
  return out;
}

}  // namespace solo
