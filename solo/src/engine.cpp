#include "engine.hpp"

#include <algorithm>

namespace solo {

Engine::Engine(bool interactive) : interactive_(interactive) {
  auto text = read_file(cat({config_home(), "/solo.json"}), 1u << 20);
  auto config = text ? json_parse(*text) : Result<Json>(Error{});
  if (config) set_max_in_flight(static_cast<int>(std::min<u64>((*config)["max_in_flight"].count().value_or(64), 4096)));
}

// --- events ---------------------------------------------------------------------------------------

void Engine::emit(sv type, sv members) {
  u64 seq = ++seq_;
  std::string line = cat({"{\"event\":\"", type, "\",\"seq\":", unum(seq), ",\"at\":", unum(wall_ms()), members.empty() ? "" : ",", members, "}"});
  json_one_line(line);
  auto shared = std::make_shared<const std::string>(std::move(line));
  // What a line really takes: most are short, and the allocations around one are not free.
  constexpr size_t kOverhead = 96;
  recent_bytes_ += shared->size() + kOverhead;
  recent_.emplace_back(seq, shared);
  // Enough for a client to reconnect and miss nothing; not a second journal.
  while (recent_.size() > 1 && recent_bytes_ > (512u << 10)) {
    recent_bytes_ -= recent_.front().second->size() + kOverhead;
    recent_.pop_front();
  }
  for (auto &[token, listener] : listeners_) listener(shared);
}

int Engine::listen(Listener listener) {
  listeners_[next_listener_] = std::move(listener);
  return next_listener_++;
}
void Engine::unlisten(int token) { listeners_.erase(token); }

std::vector<std::shared_ptr<const std::string>> Engine::since(u64 seq, bool *gap) const {
  std::vector<std::shared_ptr<const std::string>> out;
  *gap = !recent_.empty() && recent_.front().first > seq + 1;
  for (const auto &[number, line] : recent_) {
    if (number > seq) out.push_back(line);
  }
  return out;
}

// --- requests -------------------------------------------------------------------------------------

Settings Engine::defaults() const {
  Settings settings;
  auto text = read_file(cat({config_home(), "/solo.json"}), 1u << 20);
  auto config = text ? json_parse(*text) : Result<Json>(Error{});
  if (config && (*config)["settings"].is_object()) (void)settings.read((*config)["settings"]);
  return settings;
}

Agent::Emit Engine::agent_emit(std::shared_ptr<std::string> id) {
  return [this, id](sv type, sv members) {
    emit(type, cat({"\"session\":\"", *id, "\"", members.empty() ? "" : ",", members}));
  };
}

Result<std::shared_ptr<Agent>> Engine::agent(Json params) {
  std::string id = params["session"].str();
  if (id.empty()) {
    if (agents.size() == 1) return agents.begin()->second;
    return fail("no_session", {agents.empty() ? "no session is open" : "say which `session`"});
  }
  for (auto &[key, agent] : agents) {
    if (key.starts_with(id)) return agent;
  }
  return fail("no_session", {"the session ", id, " is not open"});
}

Task<Result<std::string>> Engine::call(sv method, std::string params) {
  auto parsed = json_parse(params.empty() ? sv("{}") : sv(params));
  if (!parsed || !parsed->is_object()) co_return fail("bad_params", {"`params` must be an object"});
  if (auto twice = json_repeated(*parsed)) co_return fail("repeated_name", {"`params` names `", *twice, "` twice"});
  for (const Method &known : methods()) {
    if (known.name == method) co_return co_await known.run(*this, *parsed);
  }
  co_return fail("no_method", {"there is no method ", method, "; `methods` lists them"});
}

Task<std::string> Engine::handle(std::string line) {
  auto request = json_parse(line);
  Out out;
  out.obj();
  if (!request || !request->is_object()) {
    out.key("id").null().key("error").obj().kv("code", "bad_json").kv("message", "a request is one JSON object on one line").end().end();
    co_return out.take();
  }
  std::vector<std::string> names;
  request->members([&](std::string name, Json) { names.push_back(std::move(name)); });
  std::sort(names.begin(), names.end());
  auto twice = std::adjacent_find(names.begin(), names.end());
  Json id = twice == names.end() || *twice != "id" ? (*request)["id"] : Json();
  out.kraw("id", id && is_utf8(id.raw()) ? id.raw() : sv("null"));
  if (!is_utf8(line)) {  // mended, it would ask for something else
    out.key("error").obj().kv("code", "bad_json").kv("message", "a request is UTF-8, and this one holds a byte that is not").end().end();
    co_return out.take();
  }
  if (twice != names.end()) {
    out.key("error").obj().kv("code", "repeated_name").kv("message", cat({"a request names `", *twice, "` twice"})).end().end();
    co_return out.take();
  }
  Json params = (*request)["params"];
  auto result = co_await call((*request)["method"].str(), std::string(params ? params.raw() : sv("{}")));
  if (result) {
    out.kraw("result", *result);
  } else {
    out.key("error").obj().kv("code", result.error().code).kv("message", result.error().message).end();
  }
  out.end();
  std::string line_out = out.take();
  json_one_line(line_out);
  co_return line_out;
}

Task<Unit> Engine::close() {
  for (auto &[id, swarm] : swarms) swarm->cancel();
  for (auto &[id, swarm] : swarms) (void)co_await swarm->wait();
  auto open = std::move(agents);
  agents.clear();
  for (auto &[id, agent] : open) (void)co_await agent->close();
  co_return Unit{};
}

// --- methods --------------------------------------------------------------------------------------

namespace {

using Answer = Result<std::string>;

std::string okay() { return "{\"ok\":true}"; }

Answer said(const Status &status) { return status ? Answer(okay()) : Answer(status.error()); }

std::vector<std::string> strings(Json list) {
  std::vector<std::string> out;
  list.each([&](Json value) { out.push_back(value.str()); });
  return out;
}

Task<Answer> do_hello(Engine &engine, Json) {
  Out out;
  out.obj().kv("protocol", "recode-solo@v1").kv("version", SOLO_VERSION).kv("seq", engine.seq()).kv("booth", booth_describe());
  out.key("providers").arr();
  for (const Service &service : services()) {
    out.obj().kv("name", service.name).kv("ready", bool(connect(service.name))).kv("model", service.model != nullptr ? service.model : "").end();
  }
  out.end().end();
  co_return out.take();
}

Task<Answer> do_methods(Engine &, Json) {
  Out out;
  out.arr();
  for (const Method &method : methods()) out.obj().kv("name", method.name).kv("params", method.params).kv("about", method.about).kv("slash", method.slash).end();
  out.end();
  co_return out.take();
}

Task<Answer> do_session_open(Engine &engine, Json params) {
  auto id = std::make_shared<std::string>();
  std::string resume = params["resume"].str();
  Json settings = params["settings"];
  if (params["continue"].boolean()) {
    std::string here = params["workspace"].str();
    char *real = realpath(here.empty() ? "." : here.c_str(), nullptr);
    if (real != nullptr && resume.empty()) resume = last_session_in(real);
    free(real);
    if (resume.empty()) co_return fail("no_session", {"there is no earlier session in this folder"});
  }
  Result<std::shared_ptr<Agent>> agent = Error{};
  if (!resume.empty()) {
    SOLO_CO_TRY(file, find_session(resume));
    if (auto open = engine.agents.find(file.id); open != engine.agents.end()) {
      Out out;
      open->second->describe(out);
      co_return out.take();
    }
    *id = file.id;
    agent = co_await Agent::resume(file.id, engine.agent_emit(id), settings.is_object() ? std::string(settings.raw()) : std::string(), engine.interactive());
  } else {
    AgentOptions options;
    options.workspace = params["workspace"].str(".");
    options.settings = engine.defaults();
    options.instructions = params["instructions"].str();
    options.interactive = engine.interactive();
    if (settings.is_object()) {
      if (Status read = options.settings.read(settings); !read) co_return read.error();
    }
    options.id = *id = make_id("solo");  // events come before the session is there
    agent = co_await Agent::create(std::move(options), engine.agent_emit(id));
  }
  if (!agent) co_return agent.error();
  *id = (*agent)->id();
  engine.agents[*id] = *agent;
  Out out;
  (*agent)->describe(out);
  co_return out.take();
}

Task<Answer> do_session_list(Engine &engine, Json params) {
  std::function<std::vector<SessionInfo>()> work = [limit = static_cast<size_t>(std::clamp<i64>(params["limit"].integer(20), 1, 1000))] { return list_sessions(limit); };
  auto sessions = co_await loop().offload(std::move(work));
  Out out;
  out.arr();
  for (const SessionInfo &one : sessions) {
    out.obj().kv("id", one.id).kv("workspace", one.workspace).kv("created", one.created).kv("modified", iso_time(static_cast<u64>(one.modified_ns / 1000000)));
    out.kv("model", one.model).kv("turns", one.turns).kv("text", one.first_text).kv("open", engine.agents.count(one.id) != 0).end();
  }
  out.end();
  co_return out.take();
}

Task<Answer> do_session_info(Engine &engine, Json params) {
  SOLO_CO_TRY(agent, engine.agent(params));
  Out out;
  agent->describe(out);
  co_return out.take();
}

Task<Answer> do_session_close(Engine &engine, Json params) {
  auto found = engine.agent(params);
  if (!found) co_return found.error();
  std::shared_ptr<Agent> agent = *found;
  engine.agents.erase(agent->id());
  (void)co_await agent->close();
  co_return okay();
}

Task<Answer> do_session_set(Engine &engine, Json params) {
  SOLO_CO_TRY(agent, engine.agent(params));
  if (!params["settings"].is_object()) co_return fail("bad_params", {"`settings` must be an object"});
  if (Status set = agent->set(params["settings"]); !set) co_return set.error();
  Out out;
  agent->describe(out);
  co_return out.take();
}

Task<Answer> do_turn_send(Engine &engine, Json params) {
  SOLO_CO_TRY(agent, engine.agent(params));
  bool was_busy = agent->busy();
  if (Status sent = agent->send(params["text"].str(), params["now"].boolean()); !sent) co_return sent.error();
  co_return cat({"{\"ok\":true,\"steering\":", was_busy ? "true" : "false", "}"});
}

Task<Answer> do_turn_cancel(Engine &engine, Json params) {
  SOLO_CO_TRY(agent, engine.agent(params));
  agent->cancel();
  co_return okay();
}

Task<Answer> do_turn_wait(Engine &engine, Json params) {
  auto found = engine.agent(params);
  if (!found) co_return found.error();
  std::shared_ptr<Agent> agent = *found;
  (void)co_await agent->until_idle();
  Out out;
  out.obj().kv("status", agent->last_status()).kv("text", agent->last_text()).kraw("receipt", agent->last_receipt()).end();
  co_return out.take();
}

Task<Answer> do_turn_list(Engine &engine, Json params) {
  SOLO_CO_TRY(agent, engine.agent(params));
  Out out;
  agent->describe_turns(out);
  co_return out.take();
}

Task<Answer> do_approval(Engine &engine, Json params) {
  SOLO_CO_TRY(agent, engine.agent(params));
  co_return said(agent->answer(params["id"].str(), params["allow"].boolean(), params["remember"].boolean()));
}

Task<Answer> do_rewind(Engine &engine, Json params) {
  auto found = engine.agent(params);
  if (!found) co_return found.error();
  std::shared_ptr<Agent> agent = *found;
  co_return co_await agent->rewind(params["turn"].count().value_or(0), params["files"].boolean(true), params["exact"].boolean());
}

Task<Answer> do_fork(Engine &engine, Json params) {
  auto found = engine.agent(params);
  if (!found) co_return found.error();
  std::shared_ptr<Agent> agent = *found;
  auto forked = co_await agent->fork(params["turn"].count().value_or(0), params["folder"].str());
  if (!forked) co_return forked.error();
  if (params["open"].boolean(true)) {
    auto id = std::make_shared<std::string>(Json(*forked)["id"].str());
    auto opened = co_await Agent::resume(*id, engine.agent_emit(id), "", engine.interactive());
    if (!opened) co_return opened.error();
    engine.agents[*id] = *opened;
  }
  co_return *forked;
}

Task<Answer> do_diff(Engine &engine, Json params) {
  auto found = engine.agent(params);
  if (!found) co_return found.error();
  std::shared_ptr<Agent> agent = *found;
  co_return co_await agent->diff(params["from"].str(), params["to"].str(), params["path"].str());
}

Task<Answer> do_restore(Engine &engine, Json params) {
  auto found = engine.agent(params);
  if (!found) co_return found.error();
  std::shared_ptr<Agent> agent = *found;
  co_return co_await agent->restore(params["snapshot"].str(), strings(params["paths"]));
}

Task<Answer> do_snapshot(Engine &engine, Json params) {
  auto found = engine.agent(params);
  if (!found) co_return found.error();
  std::shared_ptr<Agent> agent = *found;
  co_return co_await agent->snapshot();
}

Task<Answer> do_prune(Engine &engine, Json params) {
  auto found = engine.agent(params);
  if (!found) co_return found.error();
  std::shared_ptr<Agent> agent = *found;
  std::function<Result<u64>()> work = [ws = agent->workspace(), keep = static_cast<size_t>(params["keep"].count().value_or(200))]() mutable { return ws.prune(std::max<size_t>(keep, 1)); };
  auto freed = co_await loop().offload(std::move(work));
  if (!freed) co_return freed.error();
  co_return cat({"{\"freed_bytes\":", unum(*freed), "}"});
}

Task<Answer> do_waiting(Engine &engine, Json params) {
  SOLO_CO_TRY(agent, engine.agent(params));
  Out out;
  agent->describe_waiting(out);
  co_return out.take();
}

Task<Answer> do_stop(Engine &engine, Json params) {
  SOLO_CO_TRY(agent, engine.agent(params));
  std::string id = params["id"].str();
  co_return said(id.starts_with("wake_") ? agent->cancel_wake(id) : agent->stop_command(id));
}

Task<Answer> do_wake(Engine &engine, Json params) {
  SOLO_CO_TRY(agent, engine.agent(params));
  Wake wake;
  wake.kind = params["event"].str();
  wake.note = params["note"].str();
  if (wake.kind == "timer") wake.at = wall_ms() + params["seconds"].count().value_or(0) * 1000;
  if (wake.kind == "file") {
    SOLO_CO_TRY(path, inside(agent->workspace().root(), params["path"].str()));
    wake.subject = path;
  }
  if (wake.kind == "ci") {
    std::optional<u64> pr = params["pr"].count(), run = params["run"].count();
    if (!pr && !run) co_return fail("bad_params", {"`pr` or `run` must be a number"});
    wake.subject = pr ? cat({"pr ", unum(*pr)}) : cat({"run ", unum(*run)});
  }
  co_return said(agent->add_wake(wake));
}

Task<Answer> do_receipts(Engine &engine, Json params) {
  SOLO_CO_TRY(agent, engine.agent(params));
  std::vector<std::string> receipts = agent->receipts();
  size_t last = static_cast<size_t>(params["last"].count().value_or(receipts.size()));
  Out out;
  out.arr();
  for (size_t i = receipts.size() - std::min(last, receipts.size()); i < receipts.size(); i++) out.raw(receipts[i]);
  out.end();
  co_return out.take();
}

Task<Answer> do_models(Engine &engine, Json params) {
  std::string service = params["provider"].str();
  if (service.empty()) {
    auto agent = engine.agent(params);
    service = agent ? (*agent)->settings().service : default_service();
  }
  auto connection = connect(service);
  if (!connection) co_return connection.error();
  Cancel cancel;
  auto ids = co_await list_models(*connection, &cancel);
  if (!ids) co_return ids.error();
  Out out;
  out.obj().kv("provider", service).key("models").arr();
  for (const std::string &id : *ids) {
    const ModelInfo *info = model_info(id);
    out.obj().kv("id", id).kv("context", info != nullptr ? std::optional<u64>(info->context) : std::nullopt);
    out.kv("priced", info != nullptr).end();
  }
  out.end().end();
  co_return out.take();
}

Task<Answer> do_hooks(Engine &engine, Json params) {
  SOLO_CO_TRY(agent, engine.agent(params));
  agent->hooks().load(agent->workspace().root());  // as the files are now
  if (std::string id = params["id"].str(); !id.empty()) {
    if (Status trusted = agent->hooks().trust(id, params["trust"].boolean(true)); !trusted) co_return trusted.error();
  }
  Out out;
  out.arr();
  for (const Hook &hook : agent->hooks().all()) {
    out.obj().kv("id", hook.id).kv("event", hook.event).kv("matcher", hook.matcher).kv("command", hook.command);
    out.kv("file", hook.file).kv("trusted", hook.trusted).end();
  }
  out.end();
  co_return out.take();
}

Task<Answer> do_swarm_start(Engine &engine, Json params) {
  auto spec = SwarmSpec::read(params, engine.defaults());
  if (!spec) co_return spec.error();
  if (spec->workspace.empty()) {
    auto agent = engine.agent(params);
    spec->workspace = agent ? (*agent)->workspace().root() : ".";
  }
  auto swarm = co_await Swarm::start(std::move(*spec), [&engine](sv type, sv members) { engine.emit(type, members); });
  if (!swarm) co_return swarm.error();
  engine.swarms[(*swarm)->id()] = *swarm;
  Out out;
  (*swarm)->describe(out, false);
  co_return out.take();
}

Result<std::shared_ptr<Swarm>> swarm_of(Engine &engine, Json params) {
  std::string id = params["swarm"].str();
  if (id.empty() && !engine.swarms.empty()) return engine.swarms.rbegin()->second;
  for (auto &[key, swarm] : engine.swarms) {
    if (key == id) return swarm;
  }
  return fail("no_swarm", {"there is no swarm ", id});
}

Task<Answer> do_swarm_status(Engine &engine, Json params) {
  auto found = swarm_of(engine, params);
  if (!found) co_return found.error();
  std::shared_ptr<Swarm> swarm = *found;
  if (params["wait"].boolean()) (void)co_await swarm->wait();
  Out out;
  swarm->describe(out, params["members"].boolean(true));
  co_return out.take();
}

Task<Answer> do_swarm_apply(Engine &engine, Json params) {
  auto found = swarm_of(engine, params);
  if (!found) co_return found.error();
  std::shared_ptr<Swarm> swarm = *found;
  co_return co_await swarm->apply(static_cast<int>(params["member"].integer(0)));
}

Task<Answer> do_swarm_cancel(Engine &engine, Json params) {
  SOLO_CO_TRY(swarm, swarm_of(engine, params));
  swarm->cancel();
  co_return okay();
}

Task<Answer> do_stats(Engine &engine, Json) {
  Out out;
  u64 history = 0;
  int busy = 0;
  for (const auto &[id, agent] : engine.agents) history += agent->history_bytes(), busy += agent->busy();
  out.obj().kv("uptime_ms", mono_ms() - engine.started).kv("rss_kib", rss_kib()).kv("peak_rss_kib", peak_rss_kib());
  out.kv("loop_wakeups", loop().wakeups()).kv("sessions", engine.agents.size()).kv("busy", busy).kv("history_bytes", history);
  out.kv("swarms", engine.swarms.size()).kv("events", engine.seq()).key("providers").arr();
  for (const Service &service : services()) {
    Limiter &limits = limiter(service.name);
    if (limits.limit == limits.most && limits.rate_limited == 0 && limits.slots.free() == limits.most) continue;
    out.obj().kv("name", service.name).kv("limit", limits.limit).kv("in_flight", limits.limit - limits.slots.free()).kv("rate_limited", limits.rate_limited).end();
  }
  out.end().end();
  co_return out.take();
}

Task<Answer> do_events(Engine &engine, Json params) {
  bool gap = false;
  auto lines = engine.since(params["since"].count().value_or(0), &gap);
  Out out;
  out.obj().kv("gap", gap).key("events").arr();
  for (const auto &line : lines) out.raw(*line);
  out.end().end();
  co_return out.take();
}

Task<Answer> do_shutdown(Engine &engine, Json) {
  engine.quitting = true;
  engine.quit.notify_all();
  co_return okay();
}

}  // namespace

const std::vector<Method> &methods() {
  static const auto *table = new std::vector<Method>{
      {"hello", "", "version, sandbox and which providers have a key", "/about", do_hello},
      {"methods", "", "this list", "/help", do_methods},
      {"session.open", "workspace, settings, instructions | resume | continue", "start or go on with a session", "/new, /resume", do_session_open},
      {"session.list", "limit", "saved sessions, newest first", "/sessions", do_session_list},
      {"session.info", "session", "settings, budget and context use", "/status", do_session_info},
      {"session.set", "session, settings", "change settings: model, provider, effort, gate, network, budget, verify ...", "/set, /model, /effort, /gate, /budget", do_session_set},
      {"session.close", "session", "stop its work and close it", "/close", do_session_close},
      {"turn.send", "session, text, now", "send a message; while a turn runs it steers it, with `now` at once", "text, /now", do_turn_send},
      {"turn.cancel", "session", "stop the running turn", "/stop", do_turn_cancel},
      {"turn.wait", "session", "answer when nothing runs any more", "/wait", do_turn_wait},
      {"turn.list", "session", "the turns, with their snapshots", "/turns", do_turn_list},
      {"approval.answer", "session, id, allow, remember", "answer an `approval` event", "/yes, /no, /always", do_approval},
      {"rewind", "session, turn, files, exact", "forget a turn and all after it, and take back what they did to files", "/rewind", do_rewind},
      {"fork", "session, turn, folder, open", "a new session from that point, in a copy of the project", "/fork", do_fork},
      {"diff", "session, from, to, path", "what changed between two snapshots, or since the last turn began", "/diff", do_diff},
      {"restore", "session, snapshot, paths", "put the files of a snapshot back", "/restore", do_restore},
      {"snapshot", "session", "take a snapshot now", "/snapshot", do_snapshot},
      {"snapshot.prune", "session, keep", "delete all but the newest snapshots", "/prune", do_prune},
      {"waiting", "session", "background commands and wake-ups", "/ps", do_waiting},
      {"waiting.stop", "session, id", "stop a command or cancel a wake-up", "/kill", do_stop},
      {"waiting.add", "session, event, seconds | path | pr | run, note", "wake the session later", "/wake", do_wake},
      {"receipts", "session, last", "what each turn did, as recode-receipt@v1", "/receipt", do_receipts},
      {"models", "provider", "the models the provider lists now", "/models", do_models},
      {"hooks", "session, id, trust", "the hooks, and trusting one", "/hooks", do_hooks},
      {"swarm.start", "workspace, mode, task | tasks, agents, approaches, checks, protect, bench, bench_goal, budget, settings ...", "many agents on one job", "/swarm", do_swarm_start},
      {"swarm.status", "swarm, wait, members", "how it stands", "/swarm status", do_swarm_status},
      {"swarm.apply", "swarm, member", "put the chosen result into the project", "/swarm apply", do_swarm_apply},
      {"swarm.cancel", "swarm", "stop it", "/swarm cancel", do_swarm_cancel},
      {"stats", "", "memory, wake-ups and rate limits of this process", "/stats", do_stats},
      {"events", "since", "recent events again, after a lost connection", "/events", do_events},
      {"shutdown", "", "close all sessions and end", "/quit", do_shutdown},
  };
  return *table;
}

}  // namespace solo
