// One turn: ask the model, run what it calls, ask again, and account for all of it at the end.
#include "turn.hpp"

#include <algorithm>
#include <cstdlib>

namespace solo {

namespace {
constexpr size_t kMaxResult = 64u << 10;

std::string clip(sv text, size_t limit) {
  if (text.size() <= limit) return std::string(text);
  return cat({text.substr(0, utf8_floor(text, limit)), " [cut]"});
}
}  // namespace

Task<Unit> Agent::run() {
  auto self = shared_from_this();
  tasks_++;
  while (!inbox_.empty() && !held_ && !closing_) {
    if (std::all_of(inbox_.begin(), inbox_.end(), [](const Message &m) { return m.origin == "wake"; }) && !may_wake()) break;
    Message next = std::move(inbox_.front());
    inbox_.pop_front();
    (void)co_await run_turn(std::move(next));
  }
  running_ = false;
  tasks_--;
  if (!options_.swarm_member) release_memory();
  idle_.notify_all();
  tasks_done_.notify_all();
  emit("idle", Out());
  co_return Unit{};
}

// The snapshot of how things were, taken while the model is already being asked. The first call
// that could change anything waits for it.
Task<Unit> Agent::take_before(std::shared_ptr<TurnWork> turn) {
  auto self = shared_from_this();
  std::function<Result<Tree>()> work = [ws = *workspace_]() mutable { return ws.capture(); };
  auto tree = co_await loop().offload(std::move(work));
  if (tree) {
    turn->before = tree->id;
    Out out;
    out.obj().kv("t", "before").kv("id", tree->id).end();
    if (Status written = record(out); !written) notice(written.error().message);
  } else {
    notice(cat({"no snapshot of this turn: ", tree.error().message}));
  }
  turn->before_taken = true;
  turn->before_done.notify_all();
  co_return Unit{};
}

// The item names what it delivers: after a crash the journal then says that the agent was told.
Status Agent::add_message(const Message &message, sv text) {
  Out item;
  item.obj().kv("role", "user").kv("text", redact(text)).end();
  Out line;
  line.obj().kv("t", "item").kraw("item", item.text());
  if (!message.wake.empty()) line.kv("wake", message.wake);
  if (!message.id.empty()) line.kv("message", message.id);
  line.end();
  SOLO_CHECK(record(line));
  if (!message.wake.empty()) settle(message);  // for earlier versions, which look for this instead
  add_wire(item.text(), !state_.digest.empty());
  return ok();
}

// The person's hooks see what the person says before the agent does. One can stop it, or add to it.
Task<bool> Agent::admit(const Message &message, std::string &text) {
  if (message.origin != "user" || !hooks_.any("UserPromptSubmit")) co_return true;
  Out fields;
  fields.kv("prompt", text);
  HookResult result = co_await hooks_.run("UserPromptSubmit", "", fields.take(), hook_context(nullptr), turn_cancel_.get());
  if (turn_cancel_->fired()) {  // before the hook had let it through: not for the agent
    if (!closing_) settle(message);
    co_return false;
  }
  for (const std::string &failure : result.failures) notice(failure);
  if (result.blocked) {
    notice(cat({"a hook stopped this message: ", result.reason}));
    settle(message);
    co_return false;
  }
  if (!result.context.empty()) text += cat({"\n\n[From a hook]\n", result.context});
  co_return true;
}

// What came in while the last round ran, or before the first one. How many of them the agent now has.
Task<Result<size_t>> Agent::read_messages() {
  size_t read = 0;
  while (!inbox_.empty() && !turn_cancel_->fired()) {  // what comes after that is for the next turn
    Message steer = std::move(inbox_.front());
    inbox_.pop_front();
    std::string text = steer.text;
    if (!co_await admit(steer, text)) continue;
    if (Status written = add_message(steer, text); !written) {
      put_back(std::move(steer));
      co_return written.error();
    }
    read++;
    Out told;
    told.kv("origin", steer.origin).kv("text", clip(redact(steer.text), 4000));
    emit("steer", told);
  }
  co_return read;
}

// The message began no turn, so there is nothing to account for, and the turn before it is not its answer.
void Agent::no_turn(sv why) {
  last_status_ = why;
  last_receipt_.clear();
}

Task<Unit> Agent::run_turn(Message first) {
  auto turn = std::make_shared<TurnWork>();
  turn_cancel_ = std::make_unique<Cancel>(life_.get());
  submitted_.clear();
  last_text_.clear();
  interrupt_ = false;
  std::vector<std::string> problems = hooks_.problems();
  for (const std::string &problem : problems) notice(problem);

  std::string text = first.text;
  if (!co_await admit(first, text)) {
    no_turn(turn_cancel_->fired() ? "cancelled" : "blocked");
    co_return Unit{};
  }

  Out begin;
  begin.obj().kv("t", "turn").kv("n", state_.turns.size() + 1).kv("origin", first.origin).kv("at", iso_time(wall_ms())).end();
  if (Status begun = record(begin); !begun) {
    notice(cat({"no turn was begun: ", begun.error().message}));
    put_back(std::move(first));
    no_turn("error");
    co_return Unit{};
  }
  turn->n = state_.turns.size();
  turn->origin = first.origin;
  Status written = add_message(first, text);

  Out started;
  started.kv("turn", turn->n).kv("origin", turn->origin).kv("text", clip(redact(first.text), 4000));
  emit("turn.start", started);
  std::string status = "error";
  if (!written) {
    turn->error = written.error().message;
    turn->before_taken = true;
    put_back(std::move(first));
  } else {
    if (state_.settings.snapshots) {
      loop().spawn(held(shared_from_this(), take_before(turn)));
    } else {
      turn->before_taken = true;
    }
    status = co_await rounds(*turn);
  }
  (void)co_await finish_turn(*turn, std::move(status));
  co_return Unit{};
}

Task<std::string> Agent::rounds(TurnWork &turn) {
  bool stop_hook_ran = false;
  for (int round = 0;; round++) {
    if (turn_cancel_->fired()) co_return "cancelled";
    if (round >= state_.settings.max_rounds) {
      turn.error = cat({"the limit of ", num(state_.settings.max_rounds), " model requests in one turn is reached"});
      co_return "round_limit";
    }
    if (auto read = co_await read_messages(); !read) co_return turn.error = read.error().message, "error";
    // What would start another round must not wait in the queue then: it would start another turn.
    const bool is_last = round + 1 >= state_.settings.max_rounds;
    interrupt_ = false;
    step_cancel_ = std::make_unique<Cancel>(turn_cancel_.get());

    ModelOutcome outcome = co_await ask(turn);
    using Kind = ModelOutcome::Kind;
    if (outcome.kind == Kind::overflow && turn.compactions++ < 2 && co_await compact()) continue;
    if (outcome.kind == Kind::cancelled) {
      if (interrupt_ && !turn_cancel_->fired()) {
        emit("text.reset", Out());
        continue;
      }
      co_return "cancelled";
    }
    if (outcome.kind != Kind::ok) {
      turn.error = outcome.message;
      co_return outcome.code();
    }

    ModelReply &reply = outcome.reply;
    if (std::string shapes = shapes_in_calls(reply); !shapes.empty()) {
      emit("text.reset", Out());
      if (turn.withheld == kMostWithheld || is_last) {
        turn.error = cat({"the model wrote what looks like a credential into a call ", num(turn.withheld + 1), " times (", shapes, "); nothing of these replies was saved or run"});
        co_return "withheld";
      }
      notice(cat({"The reply held what looks like a credential (", shapes, "), so it was not saved or run. Asking for another one (",
                  num(++turn.withheld), " of ", num(kMostWithheld), ")."}));
      inbox_.push_front({ask_without(shapes), "guard"});
      continue;
    }
    take_secrets_out(reply);
    if (trim(reply.text).empty() && reply.calls.empty()) {
      if (reply.stop == Stop::refusal) co_return turn.error = "the model declined to answer", "refused";
      if (reply.stop == Stop::length) co_return turn.error = "the reply was cut off before it said anything", "length";
      co_return "done";  // nothing to keep: an empty message would be refused when sent back
    }
    Out item;
    item.obj().kv("role", "assistant").kv("text", reply.text).key("calls").arr();
    for (const Call &call : reply.calls) item.obj().kv("id", call.id).kv("name", call.name).kraw("args", call.args).end();
    item.end().kv("family", connection_->service->provider().family()).kraw("wire", cat({"[", reply.wire, "]"})).end();
    Out line;
    line.obj().kv("t", "item").kraw("item", item.text()).end();
    if (Status written = record(line); !written) co_return turn.error = written.error().message, "error";
    add_wire(item.text(), !state_.digest.empty());
    if (reply.usage.prompt() && reply.usage.output) {
      measured_tokens_ = plus(*reply.usage.prompt(), *reply.usage.output);
      measured_items_ = wire_.size();
    }
    if (!trim(reply.text).empty()) last_text_ = reply.text;

    if (reply.calls.empty()) {
      if (reply.stop == Stop::pause) continue;
      if (reply.stop == Stop::length) co_return turn.error = "the reply reached the output limit", "length";
      if (reply.stop == Stop::refusal) co_return turn.error = "the model declined to go on", "refused";
      if (!inbox_.empty()) {
        if (is_last) continue;  // they are for the next turn
        auto read = co_await read_messages();
        if (!read) co_return turn.error = read.error().message, "error";
        if (*read > 0 || turn_cancel_->fired()) continue;  // otherwise a hook stopped them all: nothing to ask
      }
      if (hooks_.any("Stop") && !stop_hook_ran) {
        stop_hook_ran = true;  // once: a hook that always objects must not keep the agent for ever
        Out fields;
        fields.kv("stop_hook_active", false).kv("last_assistant_message", clip(last_text_, 20000));
        HookResult result = co_await hooks_.run("Stop", "", fields.take(), hook_context(&turn), turn_cancel_.get());
        for (const std::string &failure : result.failures) notice(failure);
        if (turn_cancel_->fired()) co_return "cancelled";
        if (result.blocked && is_last) {
          turn.error = cat({"the limit of ", num(state_.settings.max_rounds), " model requests in one turn is reached, and a hook wants more before the agent stops: ", result.reason});
          co_return "round_limit";
        }
        if (result.blocked) {
          inbox_.push_front({cat({"[A hook wants more before you stop]\n", result.reason}), "hook"});
          continue;
        }
      }
      co_return "done";
    }

    if (reply.stop == Stop::length) {
      // The last call may be missing its end. None of them is run.
      for (const Call &call : reply.calls) {
        Out result;
        result.obj().kv("id", call.id).kv("name", call.name);
        result.kv("text", "Not run: your reply reached the output limit, so this call may be incomplete. Do it in smaller steps.").kv("error", true).end();
        state_.results[call.id] = result.take();
      }
      std::string results = state_.close_round();
      for (const auto &[id, result] : state_.results) {
        Out out;
        out.obj().kv("t", "result").kv("id", id).kraw("result", result).end();
        (void)journal_.append(out.text());
      }
      Out close;
      close.obj().kv("t", "round").end();
      if (Status written = record(close); !written) co_return turn.error = written.error().message, "error";
      add_wire(results, !state_.digest.empty());
      continue;
    }

    (void)co_await run_calls(turn, reply.calls);
    std::string results = state_.close_round();
    Out close;
    close.obj().kv("t", "round").end();
    if (Status written = record(close); !written) co_return turn.error = written.error().message, "error";
    add_wire(results, !state_.digest.empty());
    if (!submitted_.empty()) co_return "submitted";
    if (turn.repeats >= 5) {
      turn.error = "the same call gave the same result six times in a row";
      co_return "stuck";
    }
  }
}

// On disk before the request leaves: after a crash the journal then says that it may have been paid for.
Task<Status> Agent::note_send(Budget::Hold hold) {
  Out out;
  out.obj().kv("t", "send").kv("tokens", hold.tokens).kv("cost_micro_usd", hold.cost).end();
  if (Status written = record(out); !written) co_return written.error();
  co_return co_await journal_.sync();
}

void Agent::note_spent(const Spent &spent) {
  Out out;
  out.obj().kv("t", "used").kv("requests", 1).kv("tokens", spent.tokens).kv("cost_micro_usd", spent.cost);
  out.kv("exact", spent.exact).kv("bounded", spent.cost_bounded).end();
  if (Status written = record(out); !written) {
    notice(written.error().message);
    state_.fold(Json(out.text()));  // it was spent, whether or not that could be saved
  }
}

Task<ModelOutcome> Agent::ask(TurnWork &turn) {
  // Shorten the conversation before it fills the window rather than after a refusal.
  const ModelInfo *model = model_info(state_.settings.model);
  u64 window = model != nullptr ? model->context : state_.settings.context;
  auto later_bytes = [&] {
    u64 bytes = 0;
    for (size_t i = measured_items_; i < wire_.size(); i++) bytes += wire_[i]->size() + 16;
    return bytes;
  };
  u64 fixed = measured_items_ > 0 ? measured_tokens_ : head_->size() / 3;
  if (window != 0 && plus(plus(fixed, later_bytes() / 3), state_.settings.max_output) > window - window / 10) (void)co_await compact();

  ModelRequest request;
  request.connection = &*connection_;
  request.head = head_;
  request.tail = tail_;
  request.items = wire_;
  request.model = state_.settings.model;
  request.max_output = state_.settings.max_output;
  request.resend_unknown = state_.settings.resend_unknown;
  // No tokenizer makes more than one token of a byte, so bytes bound what was not counted yet.
  request.input_bound = plus(measured_items_ > 0 ? measured_tokens_ : head_->size() + 1000, later_bytes());
  request.before = [this](Budget::Hold hold) { return note_send(hold); };
  request.after = [this](const Spent &spent) { note_spent(spent); };
  bool shown = false;
  Redactor redactor(false, true);
  auto show = [this, &shown](std::string safe) {
    if (safe.empty()) return;
    shown = true;
    Out out;
    out.kv("text", to_utf8(safe));
    emit("text", out);
  };
  std::function<void(sv)> on_text = [&](sv text) {
    std::string safe;
    redactor.feed(text, safe);
    show(std::move(safe));
  };
  std::function<void(sv)> on_notice = [&](sv text) {
    if (shown) emit("text.reset", Out());
    shown = false;
    redactor = Redactor(false, true);
    notice(text);
  };
  ModelOutcome outcome = co_await ask_model(std::move(request), budget_, std::move(on_text), std::move(on_notice), step_cancel_.get());
  if (outcome.kind == ModelOutcome::Kind::ok) {
    std::string rest;
    redactor.finish(rest);
    show(std::move(rest));
  }

  turn.requests += outcome.attempts;
  turn.resent += outcome.resent;
  turn.model = state_.settings.model;
  // Counts from a reply that did not end are not the bill, so they are not shown as if they were.
  Usage usage;
  if (outcome.kind == ModelOutcome::Kind::ok) usage = outcome.reply.usage;
  turn.tokens_known &= outcome.exact;
  auto add = [&](u64 &total, std::optional<u64> count) {
    total = plus(total, count.value_or(0));
    turn.tokens_known &= total != ~u64{0};  // at the largest number it stands for more
  };
  add(turn.input, usage.input);
  add(turn.output, usage.output);
  add(turn.cache_read, usage.cache_read);
  add(turn.cache_write, usage.cache_write);
  std::optional<u64> cost = outcome.exact && outcome.cost_bounded ? std::optional<u64>(outcome.cost) : std::nullopt;
  turn.cost = plus(turn.cost, outcome.cost);
  turn.cost_known &= cost.has_value();
  if (!turn.first_text_ms && outcome.first_text_ms != 0) turn.first_text_ms = mono_ms() - turn.started - outcome.total_ms + outcome.first_text_ms;
  if (outcome.attempts > 0) {
    Out out;
    out.kv("input", usage.input).kv("output", usage.output).kv("cache_read", usage.cache_read).kv("cache_write", usage.cache_write);
    out.kv("cost_micro_usd", cost).kv("ms", outcome.total_ms);
    emit("usage", out);
  }
  co_return outcome;
}

// --- calls ----------------------------------------------------------------------------------------

Task<Unit> Agent::run_calls(TurnWork &turn, std::vector<Call> calls) {
  for (size_t at = 0; at < calls.size() && submitted_.empty();) {
    // Reads that stand next to each other run together; anything else runs alone and in order.
    size_t end = at;
    auto reads = [&](size_t i) {
      const Tool *tool = find_tool(calls[i].name);
      return tool != nullptr && tool->effect == Effect::read && calls[i].name != "submit_result";
    };
    while (end < calls.size() && end - at < 8 && reads(end)) end++;
    end = std::max(end, at + 1);
    Group group;
    for (size_t i = at; i < end; i++) {
      group.add();
      loop().spawn([](Agent *self, TurnWork &turn, Call call, Group &group) -> Task<Unit> {
        std::string id = call.id, name = call.name;
        u64 started = mono_ms();
        Out begin;
        begin.kv("id", id).kv("name", name).kraw("args", call.args.size() < 20000 ? call.args : "{}");
        self->emit("call.start", begin);
        std::string key = cat({name, call.args});
        ToolResult result = co_await self->run_call(turn, std::move(call));
        result.text = redact(to_utf8(clip(result.text, kMaxResult)));
        for (auto &[path, hash] : result.seen) {
          if (hash.empty()) {
            self->ledger_.erase(path);
          } else {
            self->ledger_[path] = hash;
          }
        }
        std::string print = sha256_hex(cat({key, "\n", result.text}));
        turn.repeats = print == turn.repeated ? turn.repeats + 1 : 0;
        turn.repeated = print;
        if (turn.repeats == 2) result.text += "\n[This exact call has now given this exact result three times. Try something else.]";
        Out json;
        json.obj().kv("id", id).kv("name", name).kv("text", result.text).kv("error", result.error).end();
        Out line;
        line.obj().kv("t", "result").kv("id", id).kraw("result", json.text()).end();
        if (Status written = self->record(line); !written) self->notice(written.error().message);
        Out done;
        done.kv("id", id).kv("name", name).kv("error", result.error).kv("ms", mono_ms() - started).kv("text", clip(result.text, 4000));
        self->emit("call.end", done);
        group.done();
        co_return Unit{};
      }(this, turn, calls[i], group));
    }
    (void)co_await group.wait();
    at = end;
  }
  co_return Unit{};
}

Task<Status> Agent::own_place() {
  if (options_.own_workspace && owns_place_) {
    owns_place_ = false;  // asked for once
    auto place = co_await options_.own_workspace();
    if (!place) co_return place.error();
    workspace_ = std::move(*place);
    state_.workspace = workspace_->root();
  }
  co_return ok();
}

Task<ToolResult> Agent::run_call(TurnWork &turn, Call call) {
  if (stopped()) co_return not_run();
  const Tool *tool = find_tool(call.name);
  if (tool != nullptr && (options_.swarm_member ? !tool->swarm : call.name == "submit_result")) tool = nullptr;
  if (tool == nullptr) co_return tool_error(cat({"There is no tool named ", call.name, "."}));
  auto parsed = json_parse(call.args);
  if (Json twice = parsed ? (*parsed)["repeated_name"] : Json())
    co_return tool_error(cat({"Not run (repeated_name): the arguments name `", twice.str(), "` more than once, upper and lower case being the same here. Send the call again with each name once."}));
  if (!parsed || !parsed->is_object() || (*parsed)["invalid_json"])
    co_return tool_error("The arguments were not a JSON object. Send the call again.");
  Json args = *parsed;
  Effect effect = tool->effect;
  // Everything the call names is judged, and the strictest answer counts.
  std::vector<std::string> subjects = call_subjects(call.name, args, workspace_->root());
  auto folder = inside(workspace_->root(), args["workdir"].str());
  std::string cwd = cat({workspace_->root(), "/", folder ? *folder : ""});
  Verdict verdict = gate_.check(call.name, effect, subjects[0], workspace_->root(), cwd);
  for (size_t i = 1; i < subjects.size() && verdict.kind != Verdict::Kind::reject; i++) {
    Verdict one = gate_.check(call.name, effect, subjects[i]);
    if (static_cast<int>(one.kind) > static_cast<int>(verdict.kind)) verdict = one;
  }
  if (verdict.kind == Verdict::Kind::reject) co_return tool_error(cat({"Not allowed", verdict.code.empty() ? "" : cat({" (", verdict.code, ")"}), ": ", verdict.reason, "."}));

  bool allowed = false;
  if (hooks_.any("PreToolUse")) {
    Out fields;
    fields.kv("tool_use_id", call.id).kraw("tool_input", args.raw());
    HookResult hook = co_await hooks_.run("PreToolUse", call.name, fields.take(), hook_context(&turn), step_cancel_.get());
    for (const std::string &failure : hook.failures) notice(failure);
    if (hook.blocked) co_return tool_error(cat({"Blocked by a hook: ", hook.reason}));
    if (hook.ask) verdict = {Verdict::Kind::ask, hook.reason};
    allowed = hook.allowed && !hook.ask && !hook.cancelled;
  }
  if (stopped()) co_return not_run();
  if (verdict.kind == Verdict::Kind::ask && !allowed) {
    bool yes = co_await approve(call, subjects, verdict.reason);
    if (stopped()) co_return not_run();
    if (!yes) co_return tool_error("The person did not allow this. Do not try to reach the same end another way; ask or go on without it.");
  }

  if (effect != Effect::read) {
    while (!turn.before_taken) (void)co_await loop().wait(turn.before_done);
    if (Status place = co_await own_place(); !place) co_return tool_error(place.error().message);
    if (stopped()) co_return not_run();
    // On disk before it happens: after a crash the journal then says that it may have.
    Out line;
    line.obj().kv("t", "call").kv("id", call.id).kv("name", call.name).end();
    Status written = record(line);
    if (written) written = co_await journal_.sync();
    if (!written) co_return tool_error(cat({"Not run: ", written.error().message}));
    if (stopped()) co_return not_run();
  }

  ToolResult result;
  if (call.name == "execute_command") {
    result = co_await command_tool(turn, args);
  } else if (call.name == "command_status" || call.name == "stop_command") {
    result = call.name == "stop_command" ? ToolResult{"", false, {}} : status_tool(args);
    if (call.name == "stop_command") {
      Status stopped = stop_command(args["id"].str());
      result = stopped ? ToolResult{"stopping; a message will say when it has ended", false, {}} : tool_error(stopped.error().message);
    }
  } else if (call.name == "wake_when") {
    result = wake_tool(args);
  } else if (call.name == "cancel_wake") {
    Status done = cancel_wake(args["id"].str());
    result = done ? ToolResult{"cancelled", false, {}} : tool_error(done.error().message);
  } else if (call.name == "submit_result") {
    submitted_ = std::string(args.raw());
    result.text = "submitted";
  } else {
    std::function<ToolResult()> work = [name = call.name, text = call.args, ws = *workspace_, ledger = ledger_, gate = gate_] {
      return run_file_tool(name, Json(text), ws, ledger, gate);
    };
    result = co_await loop().offload(std::move(work));
  }

  if (hooks_.any("PostToolUse")) {
    Out fields;
    fields.kv("tool_use_id", call.id).kraw("tool_input", args.raw()).key("tool_response").obj();
    fields.kv("output", redact(to_utf8(clip(result.text, 20000)))).kv("is_error", result.error).end();
    HookResult hook = co_await hooks_.run("PostToolUse", call.name, fields.take(), hook_context(&turn), step_cancel_.get());
    for (const std::string &failure : hook.failures) notice(failure);
    if (hook.blocked) result.text += cat({"\n[A hook objects: ", hook.reason, "]"});
    if (hook.cancelled) result.text += "\n[A hook was stopped before it had looked at this.]";
    if (!hook.context.empty()) result.text += cat({"\n[From a hook: ", hook.context, "]"});
  }
  co_return result;
}

Task<bool> Agent::approve(const Call &call, std::vector<std::string> subjects, std::string why) {
  if (!options_.interactive) {
    notice(cat({"nobody can be asked, so ", call.name, " was refused (", why, ")"}));
    co_return false;
  }
  auto approval = std::make_shared<Approval>();
  std::string id = make_id("ask");
  approvals_[id] = approval;
  std::string subject;
  for (const std::string &one : subjects) subject += cat({subject.empty() ? "" : ", ", one});
  Out out;
  out.kv("id", id).kv("name", call.name).kv("subject", clip(subject, 4000)).kv("why", why).kraw("args", call.args.size() < 20000 ? call.args : "{}");
  emit("approval", out);
  while (!approval->allow) {
    if (co_await loop().wait(approval->answered, 0, step_cancel_.get()) == Woke::cancelled) break;
  }
  approvals_.erase(id);
  bool allow = approval->allow.value_or(false);
  if (allow && approval->remember) {
    for (const std::string &one : subjects) gate_.remembered.push_back(cat({call.name, "\n", one}));
  }
  Out done;
  done.kv("id", id).kv("allow", allow);
  emit("approval.done", done);
  co_return allow;
}

// --- shortening -----------------------------------------------------------------------------------

// The first item that the model was not yet asked with, or the call that such a result belongs to: from there on
// nothing may be shortened. A turn that ended because it was all too long did ask, else the session would be stuck.
static size_t first_unread(const SessionState &state) {
  const std::vector<std::string> &items = state.items;
  size_t at = items.size();
  while (at > 0 && !Json(items[at - 1])["role"].is("assistant")) at--;
  if (at > 0 && at < items.size() && Json(items[at])["role"].is("tool")) at--;
  for (size_t i = 0; i < state.turns.size(); i++) {
    size_t end = i + 1 < state.turns.size() ? state.turns[i + 1].first_item : state.item_count;
    if (state.turns[i].status == "context_overflow" && end > state.keep) at = std::max(at, end - state.keep);
  }
  return at;
}

Task<bool> Agent::compact() {
  auto folded = fold_journal(journal_.path());
  if (!folded || folded->items.size() < 2) co_return false;
  const std::vector<std::string> &items = folded->items;
  const ModelInfo *model = model_info(state_.settings.model);
  u64 window = model != nullptr ? model->context : state_.settings.context;
  u64 total = 0;
  for (const std::string &item : items) total += item.size();
  // Keep the newest part whole: what fits in a quarter of the window, at three bytes a token.
  u64 budget = window != 0 ? std::min(window * 3 / 4, total / 2) : total / 2;
  size_t keep = items.size();
  u64 kept = 0;
  while (keep > 1 && kept + items[keep - 1].size() <= budget) kept += items[--keep].size();
  // A result must not be parted from its call.
  while (keep < items.size() && Json(items[keep])["role"].is("tool")) keep++;
  if (keep == 0 || keep >= items.size()) {
    keep = items.size() - 1;
    while (keep > 0 && Json(items[keep])["role"].is("tool")) keep--;
  }
  keep = std::min(keep, first_unread(*folded));
  if (keep == 0) co_return false;
  size_t limit = static_cast<size_t>(std::clamp<u64>(window != 0 ? window / 4 : total / 10, 8000, 120000));
  Out out;
  out.obj().kv("t", "compact").kv("keep", folded->keep + keep).kv("digest", make_digest(items, keep, folded->digest, limit)).end();
  if (Status written = journal_.append(out.text()); !written) co_return false;
  u64 before = wire_bytes_;
  // The open round and the wake-ups live in the journal too, so a fresh fold is the whole state.
  if (Status loaded = load(); !loaded) {
    notice(loaded.error().message);
    co_return false;
  }
  notice(cat({"shortened the conversation from ", unum(before / 1024), " KiB to ", unum(wire_bytes_ / 1024), " KiB"}));
  co_return true;
}

// --- the end --------------------------------------------------------------------------------------

bool runs_tests(sv command) {
  for (sv runner : {sv("cargo test"), sv("cargo nextest"), sv("pytest"), sv("go test"), sv("npm test"), sv("npm run test"), sv("npm t"),
                    sv("yarn test"), sv("pnpm test"), sv("bun test"), sv("deno test"), sv("node --test"), sv("make test"), sv("make check"),
                    sv("ctest"), sv("jest"), sv("vitest"), sv("mvn test"), sv("gradle test"), sv("gradlew test"), sv("swift test"),
                    sv("zig build test"), sv("rspec"), sv("rake test"), sv("phpunit"), sv("unittest"), sv("tox"), sv("dotnet test")}) {
    size_t at = command.find(runner);
    if (at == sv::npos) continue;
    char before = at == 0 ? ' ' : command[at - 1];
    size_t end = at + runner.size();
    char after = end >= command.size() ? ' ' : command[end];
    if (sv(" ;&|(/\n").find(before) != sv::npos && sv(" ;&|)\n:").find(after) != sv::npos) return true;
  }
  return false;
}

// "12 passed; 1 failed" in the many ways runners write it: a number, then the word.
void count_tests(sv output, Check &check) {
  auto sum = [&](std::initializer_list<sv> words) -> std::optional<u64> {
    std::optional<u64> total;
    for (sv word : words) {
      for (size_t at = output.find(word); at != sv::npos; at = output.find(word, at + 1)) {
        size_t begin = at;
        while (begin > 0 && output[begin - 1] >= '0' && output[begin - 1] <= '9') begin--;
        u64 count = 0;
        if (parse_u64(output.substr(begin, at - begin), count)) total = total.value_or(0) + count;
      }
    }
    return total;
  };
  check.tests_passed = sum({" passed", " passing"});
  check.tests_failed = sum({" failed", " failing"});
}

Task<bool> Agent::run_checks(TurnWork &turn) {
  const Settings &s = state_.settings;
  for (bool bench : {false, true}) {
    const std::string &line = bench ? s.bench : s.verify;
    if (line.empty()) continue;
    if (turn_cancel_->fired()) co_return false;
    if (bench && !turn.checks.empty() && !turn.checks.back().passed && !s.verify.empty()) break;
    Check check;
    check.command = line;
    HeadTail keep(4000, 12000);
    Redactor redactor;
    std::string safe;
    auto argv = booth_argv(line, {s.booth, s.network, workspace_->root()});
    Exit exit;
    if (argv) {
      Command command;
      command.argv = std::move(*argv);
      command.env = command_env();
      command.cwd = workspace_->root();
      command.timeout_ms = 1800000;
      std::string id = make_id("check");
      command.note = record_of(id);
      OnOutput on_output = [&](bool, sv bytes) {
        safe.clear();
        redactor.feed(bytes, safe);
        keep.feed(safe);
      };
      Out told;
      told.kv("command", line);
      emit("check.start", told);
      exit = co_await run_command(std::move(command), std::move(on_output), turn_cancel_.get());
      (void)told_of_leftovers(id);
    }
    safe.clear();
    redactor.finish(safe);
    keep.feed(safe);
    std::string output = argv ? keep.render("[...]") : argv.error().message;
    check.passed = argv && exit.good();
    check.ms = exit.wall_ms;
    if (bench) {
      // The last number printed is the measurement.
      size_t end = output.find_last_of("0123456789");
      if (check.passed && end != std::string::npos) {
        size_t begin = output.find_last_not_of("0123456789.eE+-", end) + 1;
        turn.bench = strtod(output.substr(begin, end + 1 - begin).c_str(), nullptr);
      }
      turn.bench_command = line;
      co_return !turn_cancel_->fired();
    }
    count_tests(output, check);
    turn.checks.push_back(check);
    if (turn_cancel_->fired()) co_return false;
    if (check.passed) continue;
    if (verify_left_-- > 0) {
      inbox_.push_back({cat({"[The check `", line, "` failed after your turn (", exit.describe(), ")]\n", output}), "verify"});
    } else {
      notice(cat({"the check still fails after ", num(s.verify_rounds), " more turns"}));
    }
    break;
  }
  co_return true;
}

Task<Unit> Agent::finish_turn(TurnWork &turn, std::string status) {
  const Settings &s = state_.settings;
  step_cancel_.reset();
  while (!turn.before_taken) (void)co_await loop().wait(turn.before_done);
  struct After {
    std::string id, error;
    std::vector<Change> changes;
  };
  After after;
  if (s.snapshots && !turn.before.empty()) {
    std::function<After()> work = [ws = *workspace_, before = turn.before]() mutable {
      After out;
      auto now = ws.capture();
      if (!now) return out.error = now.error().message, out;
      out.id = now->id;
      auto then = now->id == before ? Result<Tree>(Error{}) : ws.load(before);
      if (then) out.changes = ws.changes(*then, *now);
      return out;
    };
    after = co_await loop().offload(std::move(work));
    if (!after.error.empty()) notice(cat({"no snapshot after this turn: ", after.error}));
  }
  if (status == "done" && !after.changes.empty() && !co_await run_checks(turn)) status = "cancelled";

  Out receipt;
  receipt.obj().kv("v", "recode-receipt@v1").kv("session", state_.id).kv("turn", turn.n).kv("origin", turn.origin).kv("status", status);
  if (!turn.error.empty()) receipt.kv("error", redact(turn.error));
  receipt.kv("ended", iso_time(wall_ms())).kv("runtime_ms", mono_ms() - turn.started);
  receipt.kv("first_text_ms", turn.first_text_ms);
  receipt.kv("provider", s.service).kv("model", turn.model.empty() ? s.model : turn.model).kv("requests", turn.requests).kv("resent", turn.resent);
  receipt.key("tokens").obj().kv("known", turn.tokens_known).kv("input", turn.input).kv("output", turn.output);
  receipt.kv("cache_read", turn.cache_read).kv("cache_write", turn.cache_write).end();
  receipt.kv("cost_micro_usd", turn.cost_known ? std::optional<u64>(turn.cost) : std::nullopt);
  receipt.key("files").arr();
  for (const Change &change : after.changes) {
    auto known = [&](u64 lines) { return change.status == 'U' ? std::nullopt : std::optional<u64>(lines); };
    receipt.obj().kv("path", to_utf8(change.path)).kv("status", sv(&change.status, 1)).kv("added", known(change.added)).kv("removed", known(change.removed)).end();
  }
  receipt.end().key("commands").arr();
  for (const CommandReport &report : turn.commands) {
    receipt.obj().kv("id", report.id).kv("command", clip(redact(report.command), 500)).kv("background", report.background);
    if (!report.background) {
      receipt.kv("exit", report.exit.exited && !report.exit.timed_out && !report.exit.cancelled ? std::to_string(report.exit.code) : report.exit.describe());
      receipt.kv("ms", report.exit.wall_ms).kv("output_bytes", report.bytes);
    }
    receipt.end();
  }
  receipt.end().key("tests").arr();
  for (const Check &check : turn.checks) {
    receipt.obj().kv("command", clip(redact(check.command), 500)).kv("passed", check.passed).kv("tests_passed", check.tests_passed);
    receipt.kv("tests_failed", check.tests_failed).kv("ms", check.ms).end();
  }
  receipt.end().key("benchmark");
  if (turn.bench_command.empty()) {
    receipt.null();
  } else {
    char value[40];
    snprintf(value, sizeof value, "%.10g", turn.bench.value_or(0));
    receipt.obj().kv("command", turn.bench_command).kraw("value", turn.bench ? value : "null").end();
  }
  receipt.key("snapshots").obj().kv("before", turn.before).kv("after", after.id).end();
  // Of the process: with several agents in one, it is what they share.
  receipt.key("memory").obj().kv("rss_kib", rss_kib()).kv("peak_rss_kib", peak_rss_kib()).kv("commands_peak_kib", child_usage().peak_kib).end();
  if (!github_.empty()) receipt.kraw("github", github_);
  receipt.end();

  Out end;
  end.obj().kv("t", "end").kv("status", status).kv("after", after.id).kraw("receipt", receipt.text()).end();
  if (Status written = record(end); !written) notice(written.error().message);
  (void)co_await journal_.sync();
  last_status_ = status;
  last_receipt_ = receipt.text();
  Out out;
  out.kv("turn", turn.n).kv("status", status).kraw("receipt", receipt.text());
  emit("turn.end", out);
  if (s.github && !options_.swarm_member) {
    tasks_++;
    loop().spawn(held(shared_from_this(), github_status()));
  }
  turn_cancel_.reset();
  co_return Unit{};
}

}  // namespace solo
