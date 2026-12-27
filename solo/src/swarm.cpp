#include "swarm.hpp"

#include <algorithm>
#include <cmath>

#include "recode_engine.h"

namespace solo {

Result<SwarmSpec> SwarmSpec::read(Json json, const Settings &defaults) {
  SwarmSpec spec;
  spec.settings = defaults;
  spec.workspace = json["workspace"].str();
  std::string mode = json["mode"].str("race");
  if (mode != "race" && mode != "split") return fail("bad_swarm", {"`mode` must be race or split"});
  spec.split = mode == "split";
  auto list = [&](sv key, std::vector<std::string> &into) {
    json[key].each([&](Json value) {
      if (std::string text = value.str(); !trim(text).empty()) into.push_back(std::move(text));
    });
  };
  if (spec.split) {
    list("tasks", spec.tasks);
  } else if (std::string task = json["task"].str(); !trim(task).empty()) {
    spec.tasks.push_back(std::move(task));
  }
  if (spec.tasks.empty()) return fail("bad_swarm", {spec.split ? "`tasks` must list at least one task" : "`task` must say what to do"});
  spec.agents = static_cast<int>(std::clamp<i64>(json["agents"].integer(4), 1, 1024));
  if (spec.tasks.size() > 1024) return fail("bad_swarm", {"at most 1024 tasks"});
  list("approaches", spec.approaches);
  list("checks", spec.checks);
  list("protect", spec.protect);
  spec.knowledge = json["knowledge"].str();
  spec.research = json["research"].str();
  spec.bench = json["bench"].str();
  spec.bench_runs = static_cast<int>(std::clamp<i64>(json["bench_runs"].integer(3), 1, 25));
  std::string goal = json["bench_goal"].str("min");
  if (goal != "min" && goal != "max") return fail("bad_swarm", {"`bench_goal` must be min or max"});
  spec.bench_max = goal == "max";
  spec.concurrency = static_cast<int>(std::max<i64>(0, json["concurrency"].integer(0)));
  spec.keep = json["keep"].boolean();
  if (Json settings = json["settings"]; settings.is_object()) SOLO_CHECK(spec.settings.read(settings));
  Settings total;
  if (Json budget = json["budget"]; budget.is_object()) SOLO_CHECK(total.read(budget));
  spec.budget = total.budget;
  // Choosing without a check would be guessing.
  if (!spec.split && spec.agents > 1 && spec.checks.empty())
    return fail("no_checks", {"a race needs `checks`: commands that pass only when the task is done"});
  // Nobody watches each of many agents, so there is always some limit.
  size_t count = spec.split ? spec.tasks.size() : static_cast<size_t>(spec.agents);
  if (spec.settings.budget.requests == 0) spec.settings.budget.requests = 60;
  if (spec.budget.requests == 0) spec.budget.requests = count * spec.settings.budget.requests;
  // Members run commands without asking, which the sandbox and a copy of their own make bearable.
  // Without the sandbox that has to be said in so many words.
  if (!spec.settings.booth && spec.settings.gate != GateMode::free)
    return fail("no_sandbox", {"a swarm runs commands without asking; with the sandbox off, set `gate` to free as well to allow that"});
  spec.settings.snapshots = spec.settings.github = false;
  spec.settings.gate = GateMode::free;
  spec.settings.verify.clear();
  spec.settings.bench.clear();
  return spec;
}

// --- starting -------------------------------------------------------------------------------------

Task<Result<std::shared_ptr<Swarm>>> Swarm::start(SwarmSpec spec, Emit emit) {
  std::shared_ptr<Swarm> swarm(new Swarm(std::move(spec), std::move(emit)));
  SwarmSpec &s = swarm->spec_;
  swarm->id_ = make_id("swarm");
  swarm->folder_ = cat({data_home(), "/swarms/", swarm->id_});
  swarm->started_ = mono_ms();
  SOLO_CO_TRY(project, Workspace::open(s.workspace));
  swarm->project_ = project;
  // Before the project is looked at, as when a session is opened.
  LeftBehind others = co_await stop_others(project.root());
  for (const std::string &text : told_of(others.stopped, still_running_in(others.folders))) swarm->notice(text);
  std::function<Result<Tree>()> prepare = [project, folder = swarm->folder_, booth = s.settings.booth]() mutable -> Result<Tree> {
    SOLO_CHECK(project.recover());
    SOLO_CHECK(make_dirs(cat({folder, "/sessions"})));
    SOLO_CHECK(make_dirs(cat({folder, "/copies"})));
    SOLO_TRY(tree, project.capture());
    // Everybody reads one copy that stands still, whatever the person does meanwhile.
    SOLO_CHECK(project.clone(tree, cat({folder, "/base"}), booth));
    return std::move(tree);
  };
  auto tree = co_await loop().offload(std::move(prepare));
  if (!tree) co_return tree.error();
  swarm->tree_ = std::move(*tree);
  auto base = Workspace::open(cat({swarm->folder_, "/base"}), project.store());
  if (!base) co_return base.error();
  swarm->base_ = std::move(*base);
  SOLO_CO_TRY(here, co_await Presence::sign_in(swarm->id_, swarm->folder_, project.root()));
  swarm->presence_ = std::move(here);
  swarm->presence_.note_the_end();
  if (Status let_through = co_await swarm->ask_hooks(); !let_through) {
    swarm->presence_.sign_out();
    std::function<int()> clean = [folder = swarm->folder_] { return remove_tree(folder), 0; };
    (void)co_await loop().offload(std::move(clean));
    co_return let_through.error();
  }

  std::vector<std::string> tasks;
  if (s.split) {
    for (const std::string &task : s.tasks) {
      bool known = std::any_of(tasks.begin(), tasks.end(), [&](const std::string &t) { return trim(t) == trim(task); });
      if (!known) tasks.push_back(task);
    }
  } else {
    tasks.assign(static_cast<size_t>(s.agents), s.tasks[0]);
  }
  for (size_t i = 0; i < tasks.size(); i++) {
    Member member;
    member.n = static_cast<int>(i) + 1;
    member.task = tasks[i];
    swarm->members_.push_back(std::move(member));
  }
  swarm->budget_ = std::make_shared<Budget>(s.budget);
  swarm->slots_ = std::make_shared<Semaphore>(s.concurrency > 0 ? s.concurrency : static_cast<int>(tasks.size()));
  swarm->command_slots_ = std::make_shared<Semaphore>(std::max(2, cpu_count()));
  loop().spawn(held(swarm, swarm->run()));
  co_return swarm;
}

// The person's hooks see what the person wrote before any agent does, all of it at once. One can stop it, or
// add to it for everybody. The agents get it as the swarm's words, which are not asked about again.
Task<Status> Swarm::ask_hooks() {
  Hooks hooks;
  hooks.load(project_->root());
  std::vector<std::string> problems = hooks.problems(), more = config_problems();
  problems.insert(problems.end(), more.begin(), more.end());
  for (const std::string &problem : problems) notice(problem);
  size_t idle = 0;
  for (const Hook &hook : hooks.all()) idle += hook.from_project && hook.trusted && hook.event != "UserPromptSubmit" && hook.event != "SessionStart";
  if (idle > 0) notice(cat({"the agents of a swarm work without the hooks of the project (", unum(idle), " here); those in your configuration folder hold for them"}));
  if (!hooks.any("UserPromptSubmit")) co_return ok();
  std::string text;
  auto add = [&](const std::string &part) {
    if (!trim(part).empty()) text += cat({text.empty() ? "" : "\n\n", part});
  };
  std::for_each(spec_.tasks.begin(), spec_.tasks.end(), add);
  std::for_each(spec_.approaches.begin(), spec_.approaches.end(), add);
  add(spec_.knowledge);
  add(spec_.research);
  Out fields;
  fields.kv("prompt", text);
  HookContext context{id_, {}, project_->root(), {}, spec_.settings.model, "bypassPermissions", folder_};
  HookResult said = co_await hooks.run("UserPromptSubmit", "", fields.take(), std::move(context), &cancel_);
  for (const std::string &failure : said.failures) notice(failure);
  if (said.blocked) co_return fail("blocked", {"a hook stopped this: ", said.reason});
  if (said.cancelled) co_return fail("cancelled", {"cancelled"});
  if (!said.context.empty()) {
    std::string more = cat({"[From a hook]\n", said.context});
    spec_.knowledge += cat({spec_.knowledge.empty() ? "" : "\n\n", more});
    if (!spec_.research.empty()) spec_.research += cat({"\n\n", more});
  }
  co_return ok();
}

Task<Unit> Swarm::wait() {
  auto self = shared_from_this();
  while (!done_) (void)co_await loop().wait(done_list_);
  co_return Unit{};
}

void Swarm::finish(std::string status, std::string error) {
  status_ = std::move(status);
  error_ = std::move(error);
  ended_ = mono_ms();
  Out out;
  describe(out, true);
  if (Status saved = write_file_atomic(cat({folder_, "/result.json"}), out.text()); !saved && error_.empty()) error_ = saved.error().message;
  Out told;
  told.kraw("swarm", out.text());
  if (std::string names = still_running_in({folder_}); !names.empty())
    notice(cat({"the swarm is over, and something its commands started is still running: ", names, "; solo does not stop it"}));
  presence_.sign_out();
  if (emit_) emit_("swarm.end", told.text());
  done_ = true;
  release_memory();
  done_list_.notify_all();
}

void Swarm::notice(sv text) const {
  if (!emit_) return;
  Out out;
  out.kv("swarm", id_).kv("text", text);
  emit_("swarm.notice", out.text());
}

void Swarm::emit_member(const Member &member) {
  if (!emit_) return;
  Out out;
  out.kv("swarm", id_).kv("member", member.n).kv("status", member.status).kv("live", live_);
  if (!member.error.empty()) out.kv("error", member.error);
  emit_("swarm.member", out.text());
}

Task<Unit> Swarm::run() {
  auto self = shared_from_this();
  if (!spec_.checks.empty()) {
    // Known for the record: a check that already passes says less about a result.
    std::string failed;
    base_passes_ = bool(co_await check_place(base_->root(), &failed));
  }
  if (!spec_.research.empty() && !cancel_.fired()) (void)co_await do_research();

  std::string intro;
  if (!spec_.knowledge.empty()) intro += cat({"What is known already:\n", spec_.knowledge, "\n\n"});
  if (!spec_.checks.empty()) {
    intro += "The work is judged by these commands, run in a fresh copy of the project with your changes in it. All must pass:\n";
    for (const std::string &check : spec_.checks) intro += cat({"  ", check, "\n"});
  }
  if (!spec_.protect.empty()) {
    intro += "Files matching these are put back as they were before judging, so changing them achieves nothing:\n";
    for (const std::string &glob : spec_.protect) intro += cat({"  ", glob, "\n"});
  }
  if (!spec_.bench.empty()) intro += cat({"Among the results that pass, the ", spec_.bench_max ? "highest" : "lowest", " number printed by `", spec_.bench, "` wins.\n"});
  if (!intro.empty()) {
    auto connection = connect(spec_.settings.service.empty() ? default_service() : spec_.settings.service);
    if (connection) {
      Out item;
      item.obj().kv("role", "user").kv("text", redact(intro)).end();
      shared_.push_back(std::make_shared<const std::string>(connection->service->provider().render(Json(item.text()), true)));
    }
  }

  Group group;
  for (size_t i = 0; i < members_.size(); i++) {
    group.add();
    loop().spawn([](std::shared_ptr<Swarm> self, size_t at, Group &group) -> Task<Unit> {
      if (co_await self->slots_->acquire(&self->cancel_)) {
        self->peak_ = std::max(self->peak_, ++self->live_);
        (void)co_await self->run_member(at);
        self->live_--;
        self->slots_->release();
        (void)co_await self->check_member(at);
      } else {
        self->members_[at].status = "cancelled";
      }
      self->emit_member(self->members_[at]);
      group.done();
      co_return Unit{};
    }(self, i, group));
  }
  (void)co_await group.wait();
  if (!cancel_.fired()) {
    if (spec_.split) {
      (void)co_await join();
    } else {
      choose();
    }
  }
  if (!spec_.keep) {  // the conversations and the results stay; the copies are in the way
    std::function<int()> clean = [folder = folder_] {
      for (sv name : {sv("/base"), sv("/copies"), sv("/checks")}) remove_tree(cat({folder, name}));
      return 0;
    };
    (void)co_await loop().offload(std::move(clean));
  }
  if (cancel_.fired()) {
    finish("cancelled", "");
    co_return Unit{};
  }
  bool good = spec_.split ? !joined_.empty() : winner_ != 0;
  finish(good ? "done" : "no_result", good ? "" : "no agent produced a change that passes the checks");
  co_return Unit{};
}

Task<Unit> Swarm::do_research() {
  AgentOptions options;
  options.workspace = base_->root();
  options.settings = spec_.settings;
  options.settings.gate = GateMode::ask;  // with nobody to ask: it can only read
  options.session_home = cat({folder_, "/sessions"});
  options.store = project_->store();
  options.budget = budget_;
  options.swarm_member = true;
  options.interactive = false;
  options.instructions = "You only investigate; you cannot change anything. Your last message is given to the people who do the work, so put everything they need in it: files, line numbers, how things fit together, and what you are not sure of.";
  auto agent = co_await Agent::create(std::move(options), {});
  if (!agent) co_return Unit{};
  (void)(*agent)->send(spec_.research, false, "swarm");
  (void)co_await (*agent)->until_idle();
  if (const std::string &text = (*agent)->last_text(); !text.empty()) spec_.knowledge += cat({spec_.knowledge.empty() ? "" : "\n\n", "From an investigation of the project:\n", text});
  (void)co_await (*agent)->close();
  co_return Unit{};
}

// --- one member -----------------------------------------------------------------------------------

Task<Unit> Swarm::run_member(size_t at) {
  Member &me = members_[at];
  u64 began = mono_ms();
  std::string place = cat({folder_, "/copies/", num(me.n)});
  AgentOptions options;
  options.workspace = base_->root();
  options.settings = spec_.settings;
  options.session_home = cat({folder_, "/sessions"});
  options.store = project_->store();
  options.budget = budget_;
  options.shared_items = shared_;
  options.swarm_member = true;
  options.interactive = false;
  options.command_slots = command_slots_;
  options.instructions = "You are one of several who work without seeing each other. When the work is finished and checked, call submit_result.";
  // A copy of its own only for an agent that changes something: until then all read the same one.
  options.own_workspace = [this, place, &me]() -> Task<Result<Workspace>> {
    std::function<Result<Workspace>()> work = [base = *base_, tree = &tree_, place, booth = spec_.settings.booth]() -> Result<Workspace> {
      SOLO_CHECK(base.clone(*tree, place, booth));
      return Workspace::open(place, base.store());
    };
    auto made = co_await loop().offload(std::move(work));
    if (made) me.workspace = made->root();
    co_return made;
  };
  auto agent = co_await Agent::create(std::move(options), {});
  if (!agent) {
    me.status = "error";
    me.error = agent.error().message;
    co_return Unit{};
  }
  me.session = (*agent)->id();
  me.status = "working";
  emit_member(me);
  std::string task = me.task;
  if (!spec_.approaches.empty()) task += cat({"\n\nTake this approach: ", spec_.approaches[at % spec_.approaches.size()]});
  Status sent = (*agent)->send(std::move(task), false, "swarm");
  // Stop with the swarm.
  bool over = false;
  WaitList ended;
  loop().spawn([](std::shared_ptr<Agent> agent, bool &over, WaitList &ended) -> Task<Unit> {
    (void)co_await agent->until_idle();
    over = true;
    ended.notify_all();
    co_return Unit{};
  }(*agent, over, ended));
  while (!over) {
    if (co_await loop().wait(ended, 0, cancel_.fired() ? nullptr : &cancel_) == Woke::cancelled) (*agent)->cancel();
  }
  me.status = sent ? (*agent)->last_status() : "error";
  auto submitted = json_parse((*agent)->submitted());
  me.summary = submitted ? (*submitted)["summary"].str() : (*agent)->last_text();
  me.requests = (*agent)->budget().requests();
  me.tokens = (*agent)->budget().tokens();
  me.cost = (*agent)->budget().cost();
  me.ms = mono_ms() - began;
  (void)co_await (*agent)->close();
  if (me.workspace.empty()) co_return Unit{};

  struct Found {
    std::string tree, error;
    u64 files = 0, lines = 0;
  };
  std::function<Found()> look = [base = *base_, tree = &tree_, place = me.workspace]() -> Found {
    Found out;
    auto ws = Workspace::open(place, base.store());
    auto now = ws ? ws->capture() : Result<Tree>(ws.error());
    if (!now) return out.error = now.error().message, out;
    out.tree = now->id;
    for (const Change &change : base.changes(*tree, *now)) out.files++, out.lines += change.added + change.removed;
    return out;
  };
  Found found = co_await loop().offload(std::move(look));
  if (!found.error.empty()) me.error = found.error;
  me.tree = found.tree;
  me.files = found.files;
  me.lines = found.lines;
  me.changed = found.files > 0;
  co_return Unit{};
}

// --- judging --------------------------------------------------------------------------------------

// A new copy of the project with a result's changes in it, but not its changes to protected files.
Result<Workspace> Swarm::fresh_place(const Tree &result, const std::string &place) const {
  SOLO_CHECK(make_dirs(cat({folder_, "/checks"})));
  remove_tree(place);
  SOLO_CHECK(base_->clone(tree_, place, spec_.settings.booth));
  SOLO_TRY(ws, Workspace::open(place, project_->store()));
  Tree allowed = result;
  auto is_protected = [&](const std::string &path) {
    return std::any_of(spec_.protect.begin(), spec_.protect.end(), [&](const std::string &glob) {
      return rce_glob_match(glob.data(), glob.size(), path.data(), path.size(), 0) == 1;
    });
  };
  if (!spec_.protect.empty()) {
    std::erase_if(allowed.entries, [&](const Entry &entry) { return is_protected(entry.path); });
    for (const Entry &entry : tree_.entries) {
      if (is_protected(entry.path)) allowed.entries.push_back(entry);
    }
    std::sort(allowed.entries.begin(), allowed.entries.end(), [](const Entry &a, const Entry &b) { return a.path < b.path; });
  }
  SOLO_TRY(applied, ws.apply(tree_, allowed, true));
  if (!applied.conflicts.empty()) return fail("conflict", {"the change to ", applied.conflicts[0], " cannot be put into a fresh copy"});
  return ws;
}

Task<Exit> Swarm::run_check(const std::string &command, const std::string &place, std::string *output) {
  Exit exit;
  auto argv = booth_argv(command, {spec_.settings.booth, spec_.settings.network, place});
  if (!argv) {
    *output = argv.error().message;
    co_return exit;
  }
  HeadTail keep(1000, 3000);
  Redactor redactor;
  std::string safe;
  OnOutput on_output = [&](bool, sv bytes) {
    safe.clear();
    redactor.feed(bytes, safe);
    keep.feed(safe);
  };
  Command run;
  run.argv = std::move(*argv);
  run.env = command_env();
  run.cwd = place;
  run.timeout_ms = 1800000;
  run.note = cat({folder_, "/", make_id("check"), ".pid"});
  exit = co_await run_command(std::move(run), std::move(on_output), &cancel_);
  safe.clear();
  redactor.finish(safe);
  keep.feed(safe);
  *output = keep.render("[...]");
  co_return exit;
}

Task<Status> Swarm::check_place(const std::string &place, std::string *failed) {
  for (const std::string &check : spec_.checks) {
    if (!co_await command_slots_->acquire(&cancel_)) co_return fail("cancelled", {"cancelled"});
    std::string output;
    Exit exit = co_await run_check(check, place, &output);
    command_slots_->release();
    if (exit.good()) continue;
    *failed = cat({"`", check, "`: ", exit.describe(), "\n", output});
    co_return fail("check_failed", {check});
  }
  co_return ok();
}

// The median of several runs, taken one at a time so that they do not disturb each other.
Task<std::optional<double>> Swarm::measure(const std::string &place) {
  static Semaphore alone(1);
  std::vector<double> values;
  if (!co_await alone.acquire(&cancel_)) co_return std::nullopt;
  for (int i = 0; i < spec_.bench_runs; i++) {
    std::string output;
    Exit exit = co_await run_check(spec_.bench, place, &output);
    size_t end = output.find_last_of("0123456789");
    if (!exit.good() || end == std::string::npos) break;
    size_t begin = output.find_last_not_of("0123456789.eE+-", end) + 1;
    double value = strtod(output.substr(begin, end + 1 - begin).c_str(), nullptr);
    if (std::isfinite(value)) values.push_back(value);
  }
  alone.release();
  if (values.size() < static_cast<size_t>(spec_.bench_runs)) co_return std::nullopt;
  std::sort(values.begin(), values.end());
  size_t middle = values.size() / 2;
  co_return values.size() % 2 == 1 ? values[middle] : (values[middle - 1] + values[middle]) / 2;
}

Task<Unit> Swarm::check_member(size_t at) {
  Member &me = members_[at];
  if (!me.changed || cancel_.fired()) co_return Unit{};
  auto [first, fresh] = seen_.try_emplace(me.tree, me.n);
  if (!fresh) {  // somebody had exactly this; choose() copies what is found out about it
    me.same_as = first->second;
    co_return Unit{};
  }
  std::string place = cat({folder_, "/checks/c", num(me.n)});
  std::function<Status()> work = [this, id = me.tree, place]() -> Status {
    SOLO_TRY(result, project_->load(id));
    SOLO_CHECK(fresh_place(result, place));
    return ok();
  };
  Status ready = co_await loop().offload(std::move(work));
  if (!ready) {
    me.failed_check = ready.error().message;
    co_return Unit{};
  }
  Status passed = co_await check_place(place, &me.failed_check);
  me.checked = !spec_.checks.empty();
  me.passed = bool(passed);
  if (me.passed && !spec_.bench.empty()) me.bench = co_await measure(place);
  if (!spec_.keep) {
    std::function<int()> clean = [place, copy = me.workspace] { return remove_tree(place), remove_tree(copy), 0; };
    (void)co_await loop().offload(std::move(clean));
  }
  co_return Unit{};
}

void Swarm::choose() {
  for (Member &me : members_) {
    if (me.same_as == 0) continue;
    const Member &first = members_[static_cast<size_t>(me.same_as - 1)];
    me.checked = first.checked;
    me.passed = first.passed;
    me.bench = first.bench;
    me.failed_check = first.failed_check;
  }
  const Member *best = nullptr;
  auto better = [&](const Member &a, const Member &b) {
    if (!spec_.bench.empty() && a.bench != b.bench) {
      if (!a.bench || !b.bench) return a.bench.has_value();  // no measurement is worse than any
      return spec_.bench_max ? *a.bench > *b.bench : *a.bench < *b.bench;
    }
    if (a.lines != b.lines) return a.lines < b.lines;
    if (a.files != b.files) return a.files < b.files;
    return a.n < b.n;
  };
  for (const Member &me : members_) {
    if (me.changed && me.passed && (best == nullptr || better(me, *best))) best = &me;
  }
  winner_ = best != nullptr ? best->n : 0;
}

// Joins the results of a split one after the other, in the order of the tasks. One that touches
// what an earlier one changed, or with which the checks no longer pass, is left out and said so.
Task<Unit> Swarm::join() {
  std::string place = cat({folder_, "/checks/joined"});
  std::string now = tree_.id;
  bool any = false;
  for (Member &me : members_) {
    if (me.same_as != 0) {
      me.merge = "same_result";
      continue;
    }
    if (!me.changed || (me.checked && !me.passed && base_passes_)) {
      me.merge = me.changed ? "breaks_checks" : "unchanged";
      continue;
    }
    std::function<Result<std::string>()> work = [this, from = now, id = me.tree, place]() -> Result<std::string> {
      SOLO_TRY(so_far, project_->load(from));
      SOLO_CHECK(fresh_place(so_far, place));
      SOLO_TRY(ws, Workspace::open(place, project_->store()));
      SOLO_TRY(result, project_->load(id));
      SOLO_TRY(applied, ws.apply(tree_, result, true));
      if (!applied.conflicts.empty()) return std::string();
      SOLO_TRY(joined, ws.capture());
      return joined.id;
    };
    auto joined = co_await loop().offload(std::move(work));
    if (!joined || joined->empty()) {
      me.merge = joined ? "conflict" : "error";
      if (!joined) me.error = joined.error().message;
      continue;
    }
    // Two results that are each right can still be wrong together.
    std::string failed;
    bool holds = !base_passes_ || bool(co_await check_place(place, &failed));
    me.merge = holds ? "merged" : "breaks_checks";
    if (!holds) me.failed_check = failed;
    if (holds) now = *joined, any = true;
  }
  if (any && !base_passes_ && !spec_.checks.empty()) {
    // The checks could not say anything about the parts; now they judge the whole.
    std::string failed;
    std::function<Status()> work = [this, now, place]() -> Status {
      SOLO_TRY(tree, project_->load(now));
      SOLO_CHECK(fresh_place(tree, place));
      return ok();
    };
    Status ready = co_await loop().offload(std::move(work));
    if (!ready || !co_await check_place(place, &failed)) {
      error_ = cat({"the joined result does not pass: ", failed});
      any = false;
    }
  }
  if (any) joined_ = now;
  co_return Unit{};
}

Task<Result<std::string>> Swarm::apply(int member) {
  auto self = shared_from_this();
  if (!done_) co_return fail("busy", {"the swarm is still running"});
  std::string id = joined_;
  if (!spec_.split || member != 0) {
    int n = member != 0 ? member : winner_;
    if (n < 1 || n > static_cast<int>(members_.size())) co_return fail("no_result", {"there is no result to apply"});
    id = members_[static_cast<size_t>(n - 1)].tree;
  }
  if (id.empty()) co_return fail("no_result", {"there is no result to apply"});
  std::function<Result<Restored>()> work = [ws = *project_, base = &tree_, id]() mutable -> Result<Restored> {
    SOLO_TRY(result, ws.load(id));
    return ws.apply(*base, result, true);
  };
  auto applied = co_await loop().offload(std::move(work));
  if (!applied) co_return applied.error();
  Out out;
  out.obj().kv("applied", applied->conflicts.empty()).kv("safety", applied->safety);
  auto list = [&](sv key, const std::vector<std::string> &paths) {
    out.key(key).arr();
    for (const std::string &path : paths) out.val(to_utf8(path));
    out.end();
  };
  list("written", applied->written);
  list("deleted", applied->deleted);
  list("conflicts", applied->conflicts);
  out.end();
  co_return out.take();
}

void Swarm::describe(Out &out, bool members) const {
  int working = 0, passed = 0;
  for (const Member &me : members_) working += me.status == "working", passed += me.passed;
  out.obj().kv("id", id_).kv("mode", spec_.split ? "split" : "race").kv("status", status_);
  if (!error_.empty()) out.kv("error", error_);
  out.kv("workspace", project_ ? project_->root() : spec_.workspace).kv("base", tree_.id).kv("base_passes", base_passes_);
  out.kv("agents", members_.size()).kv("working", working).kv("passed", passed).kv("peak_live", peak_);
  out.kv("winner", winner_).kv("joined", joined_).kv("ms", (ended_ != 0 ? ended_ : mono_ms()) - started_);
  if (budget_) {
    out.key("budget");
    budget_->describe(out);
  }
  if (members) {
    out.key("members").arr();
    for (const Member &me : members_) {
      char value[40];
      snprintf(value, sizeof value, "%.10g", me.bench.value_or(0));
      out.obj().kv("n", me.n).kv("session", me.session).kv("status", me.status);
      if (spec_.split) out.kv("task", me.task.substr(0, utf8_floor(me.task, 200))).kv("merge", me.merge);
      out.kv("summary", me.summary.substr(0, utf8_floor(me.summary, 2000))).kv("tree", me.tree).kv("changed", me.changed);
      out.kv("checked", me.checked).kv("passed", me.passed).kraw("bench", me.bench ? value : "null");
      out.kv("files", me.files).kv("lines", me.lines).kv("requests", me.requests).kv("tokens", me.tokens);
      out.kv("cost_micro_usd", me.cost).kv("ms", me.ms);
      if (me.same_as != 0) out.kv("same_as", me.same_as);
      if (!me.failed_check.empty()) out.kv("failed_check", me.failed_check);
      if (!me.error.empty()) out.kv("error", me.error);
      out.end();
    }
    out.end();
  }
  out.end();
}

}  // namespace solo
