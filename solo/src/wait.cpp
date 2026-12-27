// Commands and wake-ups: what an agent starts and is later told about.
#include <unistd.h>

#include <algorithm>

#include "leftover.hpp"
#include "turn.hpp"

namespace solo {

std::string Agent::record_of(const std::string &id) const { return cat({folder_, "/out/", id, ".pid"}); }

// Before anything looks at the project: puts the session on the list of open ones, and stops what a crash
// left running here, of this session and of others. It would go on changing files.
Task<Status> Agent::arrive(std::string workspace) {
  if (options_.swarm_member) co_return ok();  // its swarm did
  SOLO_CO_TRY(here, co_await Presence::sign_in(std::string(base_name(folder_)), folder_, workspace));
  presence_ = std::move(here);
  int stopped = presence_.stopped() + co_await stop_leftovers_in(folder_);
  LeftBehind others = co_await stop_others(std::move(workspace));
  others_ = std::move(others.folders);
  for (const std::string &text : told_of(stopped + others.stopped, still_running())) notice(text);
  co_return ok();
}

// What a command started and solo does not stop, for a person: of the command `id`, or of all here. The
// record of a command is there only while it runs or something of it does, so nothing has to be remembered.
std::string Agent::still_running(sv id) const {
  if (!id.empty()) return solo::still_running(record_of(std::string(id)));
  std::vector<std::string> folders = others_;
  folders.push_back(folder_);
  return still_running_in(folders);
}

// After a command: says what it left running, and returns the same for the model.
std::string Agent::told_of_leftovers(const std::string &id) {
  std::string names = still_running(id);
  if (names.empty()) return {};
  notice(cat({"the command has ended, and something it started is still running: ", names, "; solo does not stop it, and it may go on changing files here"}));
  return cat({"\n[Something it started is still running: ", names, ". It may go on changing files.]"});
}

Task<ToolResult> Agent::command_tool(TurnWork &turn, Json args) {
  std::string text = args["command"].str();
  if (trim(text).empty()) co_return tool_error("`command` must not be empty");
  if (text.find('\0') != std::string::npos) co_return tool_error("a command cannot hold a NUL");
  std::string cwd = workspace_->root();
  if (std::string dir = args["workdir"].str("."); dir != "." && dir != "" && dir != cwd) {
    auto path = inside(workspace_->root(), dir);
    if (!path || !is_dir(cat({cwd, "/", *path}))) co_return tool_error(cat({"`workdir` ", dir, " is not a folder in the project"}));
    cwd = cat({cwd, "/", *path});
  }
  bool in_background = args["background"].boolean();
  u64 timeout = std::min<u64>(args["timeout_ms"].count().value_or(in_background ? 0 : 120000), in_background ? UINT64_MAX : 1800000);
  const Settings &s = state_.settings;
  auto argv = booth_argv(text, {s.booth, s.network, workspace_->root()});
  if (!argv) co_return tool_error(argv.error().message);
  std::string id = make_id("cmd");
  std::string log = cat({folder_, "/out/", id, ".log"});

  if (in_background) {
    if (options_.swarm_member) co_return tool_error("background commands are not available here");
    if (commands_.size() >= 16) co_return tool_error("16 background commands are already running; stop one first");
    auto running = std::make_shared<RunningCommand>(life_.get());
    running->id = id;
    running->command = text;
    running->log = log;
    running->started = mono_ms();
    running->wake_text = args["wake_on_output"].str();
    commands_[id] = running;
    // In the journal first: if the agent dies, the next start can say that this was running.
    Out line;
    line.obj().kv("t", "wake").kv("id", id).kv("kind", "command").kv("subject", redact(text)).kv("detail", log).end();
    if (Status written = record(line); !written) {
      commands_.erase(id);
      co_return tool_error(written.error().message);
    }
    tasks_++;
    loop().spawn(held(shared_from_this(), background(running, std::move(*argv), cwd, timeout)));
    turn.commands.push_back({id, text, {}, true, 0});
    co_return ToolResult{cat({"started in the background as ", id, "\nA message will arrive when it ends. Read its output so far with command_status."}), false, {}};
  }

  // With many agents in one process, their commands take turns.
  if (options_.command_slots && !co_await options_.command_slots->acquire(step_cancel_.get())) co_return not_run();
  if (stopped()) {
    if (options_.command_slots) options_.command_slots->release();
    co_return not_run();
  }
  constexpr size_t kHead = 12000, kTail = 24000;
  HeadTail keep(kHead, kTail);
  LogFile file(log, kHead + kTail);  // written only when what is shown would not be all of it
  Redactor redactor;
  std::string safe;
  OnOutput on_output = [&](bool, sv bytes) {
    safe.clear();
    redactor.feed(bytes, safe);
    keep.feed(safe);
    file.feed(safe);
  };
  Command command;
  command.argv = std::move(*argv);
  command.env = command_env();
  command.cwd = cwd;
  command.timeout_ms = timeout;
  command.note = record_of(id);
  Exit exit = co_await run_command(std::move(command), std::move(on_output), step_cancel_.get());
  if (options_.command_slots) options_.command_slots->release();
  safe.clear();
  redactor.finish(safe);
  keep.feed(safe);
  file.feed(safe);
  turn.commands.push_back({id, text, exit, false, keep.total()});
  ToolResult result;
  result.text = keep.render(cat({"[", unum(keep.total()), " bytes of output in all; read the rest with command_status, id ", id, "]"}));
  if (runs_tests(text) && exit.exited) {
    Check check;
    check.command = text;
    check.passed = exit.good();
    check.ms = exit.wall_ms;
    count_tests(result.text, check);
    turn.checks.push_back(std::move(check));
  }
  if (!result.text.empty() && !result.text.ends_with('\n')) result.text += '\n';
  result.error = !exit.good();
  if (exit.cancelled) {
    result.text += "[stopped before it finished; what it had already done stays done]";
  } else {
    result.text += cat({"[", exit.describe(), "]"});
  }
  result.text += told_of_leftovers(id);
  // The usual signs that the sandbox, not the program, said no.
  if (result.error && s.booth) {
    for (sv sign : {sv("Permission denied"), sv("Operation not permitted"), sv("Read-only file system"), sv("Could not resolve host"),
                    sv("Temporary failure in name resolution"), sv("Network is unreachable")}) {
      if (result.text.find(sign) == std::string::npos) continue;
      result.text += "\n[This may be the sandbox: commands write only in the project and the temporary folder, and have no network unless it was allowed.]";
      break;
    }
  }
  co_return result;
}

Task<Unit> Agent::background(std::shared_ptr<RunningCommand> running, std::vector<std::string> argv, std::string cwd, u64 timeout_ms) {
  auto self = shared_from_this();
  HeadTail tail(0, 3000);
  LogFile file(running->log, 0);
  Redactor redactor;
  std::string safe, line;
  Command command;
  command.argv = std::move(argv);
  command.env = command_env();
  command.cwd = std::move(cwd);
  command.timeout_ms = timeout_ms;
  command.note = record_of(running->id);
  OnOutput on_output = [&](bool, sv bytes) {
    safe.clear();
    redactor.feed(bytes, safe);
    file.feed(safe);
    tail.feed(safe);
    if (running->wake_text.empty()) return;
    line += safe;
    size_t at = line.find(running->wake_text);
    if (at == std::string::npos) {
      if (size_t last = line.rfind('\n'); last != std::string::npos) line.erase(0, last + 1);
      return;
    }
    size_t begin = line.rfind('\n', at);
    begin = begin == std::string::npos ? 0 : begin + 1;
    std::string found = to_utf8(sv(line).substr(begin, line.find('\n', at) - begin));
    running->wake_text.clear();  // once
    line.clear();
    hand_over({cat({"<wake id=\"", running->id, "\" kind=\"output\">\nThe background command `", running->command,
                           "` printed the line you waited for; it goes on running:\n", found, "\n</wake>"}), "wake"});
  };
  Exit exit = co_await run_command(std::move(command), std::move(on_output), &running->cancel, [running](i64 pid) { running->pid = pid; });
  safe.clear();
  redactor.finish(safe);
  file.feed(safe);
  tail.feed(safe);
  commands_.erase(running->id);
  std::string left = told_of_leftovers(running->id);
  Out ended;
  ended.kv("id", running->id).kv("command", redact(running->command)).kv("exit", exit.describe()).kv("ms", exit.wall_ms);
  emit("command.end", ended);
  // When the whole session is closing the entry stays open, and the next start reports it.
  if (!closing_) {
    std::string how = running->stopped ? cat({"was stopped (", exit.describe(), ")"}) : cat({"ended with ", exit.describe()});
    deliver(running->id, cat({"The background command `", redact(running->command), "` ", how, " after ", unum(exit.wall_ms / 1000), " s. The end of its output:\n",
                              tail.total() == 0 ? std::string("[no output]") : tail.render(""), left}));
  }
  tasks_--;
  tasks_done_.notify_all();
  co_return Unit{};
}

ToolResult Agent::status_tool(Json args) {
  std::string id = args["id"].str();
  if (id.empty()) {
    ToolResult result;
    for (const auto &[key, command] : commands_)
      result.text += cat({key, "  running for ", unum((mono_ms() - command->started) / 1000), " s  ", command->command, "\n"});
    if (commands_.empty()) result.text = "[no background commands are running]";
    return result;
  }
  if (!id.starts_with("cmd_") || id.find('/') != std::string::npos) return tool_error(cat({"there is no command ", id}));
  auto log = read_file(cat({folder_, "/out/", id, ".log"}), 64u << 20);
  bool running = commands_.count(id) != 0;
  if (!log) return running ? ToolResult{"[running; no output yet]", false, {}} : tool_error(cat({"there is no saved output for ", id}));
  constexpr size_t kPage = 24000;
  size_t from = static_cast<size_t>(args["offset"].count().value_or(log->size() > kPage ? log->size() - kPage : 0));
  if (from > log->size()) return tool_error(cat({"the output has ", unum(log->size()), " bytes"}));
  while (from > 0 && from < log->size() && ((*log)[from] & 0xC0) == 0x80) from++;
  size_t end = from + utf8_floor(sv(*log).substr(from), kPage);
  return {cat({"[", running ? "running; " : "", "bytes ", unum(from), "-", unum(end), " of ", unum(log->size()), "]\n", to_utf8(sv(*log).substr(from, end - from))}), false, {}};
}

Status Agent::stop_command(sv id) {
  auto it = commands_.find(std::string(id));
  if (it == commands_.end()) return fail("no_command", {"no background command ", id, " is running"});
  it->second->stopped = true;
  it->second->cancel.fire();
  return ok();
}

// --- wake-ups -------------------------------------------------------------------------------------

// The message is in the journal before it is in the queue: the agent may be in the middle of a long turn,
// and reads it only at its next round.
void Agent::deliver(const std::string &wake_id, std::string text, bool before) {
  Wake wake;
  wake.id = wake_id;
  wake.kind = "command";
  for (const Wake &known : state_.wakes) {
    if (known.id == wake_id) wake = known;
  }
  wake.due = cat({"<wake id=\"", wake_id, "\" kind=\"", wake.kind, "\">\n", text, wake.note.empty() ? "" : "\nYour note: ", wake.note, "\n</wake>"});
  wake.due = to_utf8(redact(wake.due));
  if (Status written = record_wake(wake); !written) notice(written.error().message);
  watching_.erase(wake_id);
  Out out;
  out.kv("id", wake_id).kv("kind", wake.kind).kv("text", text);
  emit("wake", out);
  hand_over({wake.due, "wake", wake.id}, before);
}

// A session that keeps waking itself is a loop nobody is watching.
bool Agent::may_wake() {
  if (state_.wake_turns < state_.settings.max_wakes) return true;
  notice(cat({"woken ", num(state_.wake_turns), " times without a word from you; the message waits for your next one"}));
  held_ = true;
  return false;
}

void Agent::hand_over(Message message, bool before) {
  // Without `recover` no start begins work by itself. What wakes the session later does, but not while
  // something waits for the person: that would go along with it.
  if (!state_.settings.recover && !spoken_to_ && !running_ && (before || held_)) {
    sv text = message.text;  // without the line that says what kind of message it is
    text = text.substr(std::min(text.size(), text.find('\n') + 1));
    notice(cat({"what the session waited for has happened, and waits for your next message: ", text.substr(0, utf8_floor(text, 300)), text.size() > 300 ? " [cut]" : ""}));
    return hold(std::move(message));
  }
  if (!running_ && !may_wake()) return hold(std::move(message));
  queue(std::move(message));
}

void Agent::settle(const Message &message) {
  for (const auto &[type, id] : {std::pair<sv, sv>("wake", message.wake), std::pair<sv, sv>("message", message.id)}) {
    if (id.empty()) continue;
    Out line;
    line.obj().kv("t", type).kv("id", id).kv("done", true).end();
    if (Status written = record(line); !written) notice(written.error().message);
  }
}

Status Agent::record_wake(const Wake &wake) {
  Out line;
  line.obj().kv("t", "wake").kv("id", wake.id).kv("kind", wake.kind).kv("note", redact(wake.note)).kv("subject", wake.subject);
  line.kv("detail", wake.detail).kv("at", wake.at);
  if (!wake.due.empty()) line.kv("due", wake.due);
  line.end();
  return record(line);
}

ToolResult Agent::wake_tool(Json args) {
  Wake wake;
  wake.kind = args["event"].str();
  wake.note = args["note"].str();
  if (wake.kind == "timer") {
    std::optional<u64> seconds = args["seconds"].count();
    if (!seconds || *seconds == 0 || *seconds > 30 * 86400) return tool_error("`seconds` must be from 1 to 2592000");
    wake.at = wall_ms() + *seconds * 1000;
  } else if (wake.kind == "file") {
    auto path = inside(workspace_->root(), args["path"].str());
    if (!path) return tool_error(path.error().message);
    wake.subject = *path;
  } else if (wake.kind == "ci") {
    std::optional<u64> pr = args["pr"].count(), run = args["run"].count();
    if (!pr == !run) return tool_error("give either `pr` or `run`, a number");
    wake.subject = pr ? cat({"pr ", unum(*pr)}) : cat({"run ", unum(*run)});
  }
  Status added = add_wake(wake);
  if (!added) return tool_error(added.error().message);
  return {cat({"set as ", state_.wakes.back().id, "; end your turn when there is nothing else to do"}), false, {}};
}

Status Agent::add_wake(Wake wake) {
  if (wake.kind != "timer" && wake.kind != "file" && wake.kind != "ci") return fail("bad_wake", {"`event` must be timer, file or ci"});
  if (state_.wakes.size() >= 64) return fail("too_many", {"64 wake-ups are already set"});
  wake.id = make_id("wake");
  if (wake.kind == "file") wake.detail = file_state(cat({workspace_->root(), "/", wake.subject}));
  SOLO_CHECK(record_wake(wake));
  start_wake(wake);
  return ok();
}

Status Agent::cancel_wake(sv id) {
  auto it = watching_.find(std::string(id));
  if (it == watching_.end()) return fail("no_wake", {"there is no wake-up ", id});
  it->second->fire();
  watching_.erase(it);
  Out line;
  line.obj().kv("t", "wake").kv("id", id).kv("done", true).end();
  return record(line);
}

void Agent::start_wake(const Wake &wake, bool again) {
  auto cancel = std::make_shared<Cancel>(life_.get());
  watching_[wake.id] = cancel;
  tasks_++;
  loop().spawn(held(shared_from_this(), watch(wake, cancel, again)));
}

// After a restart: what was waited for is waited for again, and what cannot be is said.
void Agent::arm_wakes() {
  std::vector<Wake> wakes = state_.wakes;
  for (const Wake &wake : wakes) {
    if (!wake.due.empty()) {  // it had happened, and the agent was not told before the end
      hand_over({wake.due, "wake", wake.id}, true);
    } else if (wake.kind == "command") {
      std::string names = still_running(wake.id);
      deliver(wake.id, cat({"The background command `", wake.subject, "` was running when the agent program stopped and ",
                            names.empty() ? std::string("did not survive it") : cat({"has no one to follow it now, but something of it still runs: ", names, ", which may go on changing files"}),
                            ". How far it got is unknown. Its output up to then can be read with command_status."}), true);
    } else {
      start_wake(wake, true);
    }
  }
}

Task<Unit> Agent::watch(Wake wake, std::shared_ptr<Cancel> cancel, bool again) {
  auto self = shared_from_this();
  constexpr u64 kLook = 30;  // seconds between two looks of `gh`
  std::string text, look = unum(kLook);
  bool before = false;
  if (wake.kind == "timer") {
    before = again && wall_ms() >= wake.at;
    // By the wall clock, so that a machine that slept, or a restart, does not push it back.
    while (wall_ms() < wake.at) {
      u64 wait = std::min<u64>(wake.at - wall_ms(), 600000);
      if (co_await loop().sleep(wait, cancel.get()) == Woke::cancelled) break;
    }
    text = "The time you asked for has come.";
  } else if (wake.kind == "file") {
    before = again && file_state(cat({workspace_->root(), "/", wake.subject})) != wake.detail;
    bool changed = co_await file_changed(cat({workspace_->root(), "/", wake.subject}), wake.detail, cancel.get());
    if (changed) text = cat({wake.subject, exists(cat({workspace_->root(), "/", wake.subject})) ? " changed." : " is gone."});
  } else {
    // GitHub's own program waits for GitHub; it says when the checks are over.
    std::vector<std::string> argv = {"gh"};
    if (wake.subject.starts_with("pr ")) {
      for (sv word : {sv("pr"), sv("checks"), sv(wake.subject).substr(3), sv("--watch"), sv("--interval"), sv(look)}) argv.emplace_back(word);
    } else {
      for (sv word : {sv("run"), sv("watch"), sv(wake.subject).substr(4), sv("--exit-status"), sv("--interval"), sv(look)}) argv.emplace_back(word);
    }
    u64 began = mono_ms();
    Captured result = co_await capture(argv, workspace_->root(), cancel.get(), 0, 1u << 20);
    before = again && mono_ms() - began < kLook * 1000;  // its first look had the answer
    HeadTail tail(0, 3000);
    tail.feed(redact(result.out.empty() ? result.err : result.out));
    text = result.exit.spawn_errno != 0 ? std::string("CI cannot be watched: GitHub's program `gh` is not installed.")
           : result.exit.good()         ? cat({"CI for ", wake.subject, " passed.\n", tail.render("")})
                                        : cat({"CI for ", wake.subject, " did not pass (", result.exit.describe(), ").\n", tail.render("")});
  }
  if (!cancel->fired() && !closing_ && !text.empty()) deliver(wake.id, std::move(text), before);
  tasks_--;
  tasks_done_.notify_all();
  co_return Unit{};
}

// The state of the branch's pull request and its checks, if there is one.
Task<Unit> Agent::github_status() {
  auto self = shared_from_this();
  Captured result = co_await capture({"gh", "pr", "view", "--json", "number,url,state,isDraft,reviewDecision,statusCheckRollup"}, state_.workspace, life_.get(), 30000, 1u << 20);
  auto view = result.exit.good() ? json_parse(result.out) : Result<Json>(Error{});
  if (view) {
    int passed = 0, failed = 0, pending = 0;
    Out failing;
    failing.arr();
    (*view)["statusCheckRollup"].each([&](Json check) {
      std::string how = check["conclusion"].str(check["state"].str());
      if (how == "SUCCESS" || how == "NEUTRAL" || how == "SKIPPED") {
        passed++;
      } else if (how.empty() || how == "PENDING" || how == "EXPECTED") {
        pending++;
      } else {
        failed++;
        failing.val(check["name"].str(check["context"].str()));
      }
    });
    failing.end();
    Out out;
    out.obj().kv("pr", (*view)["number"].count()).kv("url", (*view)["url"].str()).kv("state", (*view)["state"].str());
    out.kv("draft", (*view)["isDraft"].boolean()).kv("review", (*view)["reviewDecision"].str());
    out.key("checks").obj().kv("passed", passed).kv("failed", failed).kv("pending", pending).kraw("failing", failing.text()).end().end();
    if (out.text() != github_) {
      github_ = out.text();
      Out told;
      told.kraw("github", github_);
      emit("github", told);
    }
  }
  tasks_--;
  tasks_done_.notify_all();
  co_return Unit{};
}

}  // namespace solo
