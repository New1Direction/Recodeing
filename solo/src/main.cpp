// recode-solo: the command line.
#include <signal.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#include <cerrno>
#include <cstdio>
#include <cstring>

#ifdef __GLIBC__
#include <malloc.h>
#endif

#include "engine.hpp"
#include "leftover.hpp"
#include "roster.hpp"
#include "recode_native.h"
#include "tui.hpp"

namespace solo {
namespace {

constexpr char kHelp[] =
    R"(recode-solo: Recodeing's native coding agent

  recode-solo [OPTIONS] [MESSAGE]        talk to it in the terminal
  recode-solo -x MESSAGE [OPTIONS]       one task, no questions; prints the answer
  recode-solo swarm SPEC.json [--apply]  many agents on one job; "-" reads stdin
  recode-solo serve --stdio              the protocol recode-solo@v1 on stdin and stdout
  recode-solo serve --socket PATH        the same on a Unix socket, for any number of clients
  recode-solo attach PATH                this terminal on a server's engine
  recode-solo call METHOD [JSON]         one request of the protocol; prints the result
  recode-solo doctor                     what works on this machine

Options
  -C DIR                 the project (default: here)
  --continue             go on with the last session in this folder
  --resume ID            go on with that session
  --provider NAME        anthropic, openai, gemini, openrouter, deepseek, local
  --model ID  --effort LEVEL
  --gate MODE            ask, workspace (edits run, commands ask), free (all run, in the sandbox)
  --network              commands may use the network
  --booth off            commands run without the sandbox
  --max-usd N  --max-requests N
  --verify COMMAND       run after each change; its failure goes back to the model
  --set NAME=VALUE       any other setting
  --json                 with -x: every event as a line of JSON
  --version  --help

Keys: ANTHROPIC_API_KEY, OPENAI_API_KEY, GEMINI_API_KEY, OPENROUTER_API_KEY, DEEPSEEK_API_KEY, or a
local server at RECODE_LOCAL_CHAT_URL. Settings, rules and hooks: solo.json and hooks.json in the
configuration folder. The guide is docs/SOLO.md.
)";

struct Options {
  std::string mode = "terminal", text, workspace = ".", resume, path, method;
  bool go_on = false, json = false, apply = false, stdio = false;
  Out settings;
};

int usage(sv problem) {
  fprintf(stderr, "recode-solo: %.*s (see --help)\n", static_cast<int>(problem.size()), problem.data());
  return 2;
}

// Returns -1 to go on.
int read_options(int argc, char **argv, Options &o) {
  o.settings.obj();
  auto value = [&](int &i) -> const char * { return i + 1 < argc ? argv[++i] : nullptr; };
  bool first = true;
  for (int i = 1; i < argc; i++, first = false) {
    sv arg = argv[i];
    auto setting = [&](sv key) {
      const char *text = value(i);
      if (text == nullptr) return false;
      u64 number = 0;
      parse_u64(text, number) ? o.settings.kv(key, number) : o.settings.kv(key, sv(text));
      return true;
    };
    bool good = true;
    if (arg == "--help" || arg == "-h") return fputs(kHelp, stdout), 0;
    if (arg == "--version" || arg == "-V") return puts("recode-solo " SOLO_VERSION), 0;
    if (first && (arg == "serve" || arg == "attach" || arg == "swarm" || arg == "doctor" || arg == "call")) {
      o.mode = arg;
      if (arg == "attach" || arg == "swarm" || arg == "call") {
        const char *text = value(i);
        if (text == nullptr) return usage(cat({arg, " needs an argument"}));
        (arg == "call" ? o.method : o.path) = text;
      }
    } else if (arg == "-x" || arg == "--exec") {
      o.mode = "exec";
      if (i + 1 < argc && (argv[i + 1][0] != '-' || argv[i + 1][1] == 0)) o.text = argv[++i];
    } else if (arg == "-C") {
      const char *dir = value(i);
      good = dir != nullptr;
      if (good) o.workspace = dir;
    } else if (arg == "--continue") {
      o.go_on = true;
    } else if (arg == "--resume") {
      const char *id = value(i);
      good = id != nullptr;
      if (good) o.resume = id;
    } else if (arg == "--json") {
      o.json = true;
    } else if (arg == "--apply") {
      o.apply = true;
    } else if (arg == "--stdio") {
      o.stdio = true;
    } else if (arg == "--socket") {
      const char *path = value(i);
      good = path != nullptr;
      if (good) o.path = path;
    } else if (arg == "--provider" || arg == "--model" || arg == "--effort" || arg == "--gate" || arg == "--verify") {
      const char *text = value(i);
      good = text != nullptr;
      if (good) o.settings.kv(arg.substr(2), sv(text));
    } else if (arg == "--full-auto") {
      o.settings.kv("gate", "free");
    } else if (arg == "--max-requests") {
      good = setting("max_requests");
    } else if (arg == "--max-usd") {
      const char *text = value(i);
      double usd = text != nullptr ? strtod(text, nullptr) : 0;
      good = usd > 0 && usd < 1e6;
      if (good) o.settings.kv("max_cost_micro_usd", micro_usd(usd));
    } else if (arg == "--network") {
      o.settings.kv("network", true);
    } else if (arg == "--booth") {
      const char *text = value(i);
      good = text != nullptr && (sv(text) == "on" || sv(text) == "off");
      if (good) o.settings.kv("booth", sv(text) == "on");
    } else if (arg == "--set") {
      const char *text = value(i);
      size_t equals = text != nullptr ? sv(text).find('=') : sv::npos;
      good = equals != sv::npos;
      if (good) {
        sv key = sv(text).substr(0, equals), what = sv(text).substr(equals + 1);
        u64 number = 0;
        if (what == "true" || what == "false") {
          o.settings.kv(key, what == "true");
        } else if (parse_u64(what, number)) {
          o.settings.kv(key, number);
        } else {
          o.settings.kv(key, what);
        }
      }
    } else if (arg.starts_with("-") && arg != "-") {
      return usage(cat({"there is no option ", arg}));
    } else {
      o.text += cat({o.text.empty() ? "" : " ", arg});
    }
    if (!good) return usage(cat({arg, " needs a value"}));
  }
  o.settings.end();
  return -1;
}

std::string open_params(const Options &o) {
  Out out;
  out.obj();
  if (!o.resume.empty()) out.kv("resume", o.resume);
  if (o.go_on) out.kv("continue", true);
  out.kv("workspace", o.workspace).kraw("settings", o.settings.text()).end();
  return out.take();
}

std::string read_stdin() {
  std::string text;
  char buffer[65536];
  for (ssize_t got; (got = ::read(0, buffer, sizeof buffer)) > 0;) text.append(buffer, static_cast<size_t>(got));
  return text;
}

int failed(const Error &error) {
  fprintf(stderr, "recode-solo: %s [%s]\n", error.message.c_str(), error.code.c_str());
  return 1;
}

Task<int> run_exec(Engine &engine, Options &o) {
  if (o.text.empty() || o.text == "-") o.text = read_stdin();
  engine.listen([json = o.json](const std::shared_ptr<const std::string> &line) {
    if (json) return void(write_all(1, *line + "\n"));
    Json event(*line);
    if (event["event"].is("notice")) fprintf(stderr, "- %s\n", event["text"].str().c_str());
    if (event["event"].is("call.start")) fprintf(stderr, "* %s\n", event["name"].str().c_str());
  });
  auto opened = co_await engine.call("session.open", open_params(o));
  if (!opened) co_return failed(opened.error());
  std::shared_ptr<Agent> agent = engine.agents.begin()->second;
  int interrupts = 0;
  loop().on_signal = [&](int signo) {
    if (signo == SIGWINCH) return;
    if (interrupts++ > 0) _exit(130);
    agent->cancel();
  };
  if (Status sent = agent->send(o.text); !sent) co_return failed(sent.error());
  // Until nothing runs and nothing is waited for: a background command or a timer may still wake it.
  for (;;) {
    (void)co_await agent->until_idle();
    Out waiting;
    agent->describe_waiting(waiting);
    if (waiting.text() == "[]" || interrupts > 0) break;
    (void)co_await loop().sleep(100);
  }
  std::string status = agent->last_status();
  if (!o.json) {
    if (!agent->last_text().empty()) printf("%s\n", agent->last_text().c_str());
    const std::string receipt = agent->last_receipt();  // which `error` is a view into
    Json error = Json(receipt)["error"];
    if (error) fprintf(stderr, "recode-solo: %s\n", error.str().c_str());
    fprintf(stderr, "[%s; to go on: recode-solo --resume %s]\n", status.c_str(), agent->id().c_str());
  }
  fflush(stdout);
  (void)co_await engine.close();
  loop().on_signal = {};
  co_return status == "done" ? 0 : status == "cancelled" ? 130 : 1;
}

Task<int> run_swarm(Engine &engine, Options &o) {
  std::string spec = o.path == "-" ? read_stdin() : std::string();
  if (o.path != "-") {
    auto file = read_file(o.path, 1u << 20);
    if (!file) co_return failed(file.error());
    spec = *file;
  }
  engine.listen([json = o.json](const std::shared_ptr<const std::string> &line) {
    if (json) write_all(1, *line + "\n");
    Json event(*line);
    if (!json && event["event"].is("swarm.notice")) fprintf(stderr, "- %s\n", event["text"].str().c_str());
  });
  auto started = co_await engine.call("swarm.start", spec);
  if (!started) co_return failed(started.error());
  loop().on_signal = [&](int signo) {
    if (signo == SIGWINCH) return;
    for (auto &[id, swarm] : engine.swarms) swarm->cancel();
  };
  auto result = co_await engine.call("swarm.status", "{\"wait\":true}");
  if (!result) co_return failed(result.error());
  if (!o.json) printf("%s\n", result->c_str());
  bool good = Json(*result)["status"].is("done");
  if (good && o.apply) {
    auto applied = co_await engine.call("swarm.apply", "{}");
    if (!applied) co_return failed(applied.error());
    printf("%s\n", applied->c_str());
    good = Json(*applied)["applied"].boolean();
  }
  fflush(stdout);
  loop().on_signal = {};
  co_return good ? 0 : 1;
}

Task<int> run_call(Engine &engine, Options &o) {
  auto result = co_await engine.call(o.method, o.text);
  if (!result) co_return failed(result.error());
  printf("%s\n", result->c_str());
  (void)co_await engine.close();
  co_return 0;
}

Task<int> run_local_terminal(Engine &engine, Options &o) {
  Port port;
  port.send = [&engine, &port](std::string line) {
    loop().spawn([](Engine &engine, Port &port, std::string line) -> Task<Unit> {
      std::string answer = co_await engine.handle(std::move(line));
      if (port.on_line) port.on_line(answer);
      co_return Unit{};
    }(engine, port, std::move(line)));
  };
  engine.listen([&port](const std::shared_ptr<const std::string> &line) {
    if (port.on_line) port.on_line(*line);
  });
  int code = co_await run_terminal(port, open_params(o), o.text);
  (void)co_await engine.close();
  co_return code;
}

// The terminal on somebody else's engine: lines out, lines in.
Task<int> run_attached(Options &o) {
  sockaddr_un address{};
  address.sun_family = AF_UNIX;
  if (o.path.size() >= sizeof address.sun_path) co_return usage("the socket path is too long");
  memcpy(address.sun_path, o.path.c_str(), o.path.size());
  LoopFd fd(socket(AF_UNIX, SOCK_STREAM, 0));
  if (connect(fd.get(), reinterpret_cast<const sockaddr *>(&address), sizeof address) != 0)
    co_return failed(sys_error(cat({"cannot reach ", o.path}), errno));
  auto port = std::make_shared<Port>();
  auto queue = std::make_shared<std::string>();
  auto writing = std::make_shared<bool>(false);
  int raw = fd.get();
  port->send = [raw, queue, writing](std::string line) {
    *queue += line + "\n";
    if (*writing) return;
    *writing = true;
    loop().spawn([](int raw, std::shared_ptr<std::string> queue, std::shared_ptr<bool> writing) -> Task<Unit> {
      while (!queue->empty()) {
        ssize_t n = ::write(raw, queue->data(), queue->size());
        if (n > 0) queue->erase(0, static_cast<size_t>(n));
        if (n < 0 && errno == EAGAIN) (void)co_await loop().writable(raw);
        if (n < 0 && errno != EAGAIN && errno != EINTR) break;
      }
      *writing = false;
      co_return Unit{};
    }(raw, queue, writing));
  };
  Cancel cancel;
  Group reader;
  reader.add();
  loop().spawn([](int raw, std::shared_ptr<Port> port, Cancel &cancel, Group &reader) -> Task<Unit> {
    std::string buffer;
    std::vector<char> chunk(65536);
    for (;;) {
      ssize_t n = ::read(raw, chunk.data(), chunk.size());
      if (n < 0 && errno == EINTR) continue;
      if (n < 0 && errno == EAGAIN) {
        if (co_await loop().readable(raw, 0, &cancel) == Woke::cancelled) break;
        continue;
      }
      if (n <= 0) break;
      buffer.append(chunk.data(), static_cast<size_t>(n));
      size_t from = 0;
      for (size_t end; (end = buffer.find('\n', from)) != std::string::npos; from = end + 1) {
        if (port->on_line) port->on_line(sv(buffer).substr(from, end - from));
      }
      buffer.erase(0, from);
    }
    port->closed = true;
    port->closed_list.notify_all();
    reader.done();
    co_return Unit{};
  }(raw, port, cancel, reader));
  int code = co_await run_terminal(*port, open_params(o), o.text);
  cancel.fire();
  (void)co_await reader.wait();
  co_return code;
}

int doctor() {
  printf("recode-solo %s\n", SOLO_VERSION);
  printf("sandbox    %s\n", booth_describe().c_str());
  for (const Service &service : services()) {
    auto connection = connect(service.name);
    printf("%-10s %s\n", service.name, connection ? cat({"ready, ", connection->base_url}).c_str() : connection.error().message.c_str());
  }
  printf("data       %s\nsettings   %s\n", data_home().c_str(), config_home().c_str());
  return 0;
}

Task<Unit> run(Options &o, int *code) {
  auto engine = std::make_unique<Engine>(o.mode == "terminal" || o.mode == "serve");
  if (o.mode == "exec") {
    *code = co_await run_exec(*engine, o);
  } else if (o.mode == "swarm") {
    *code = co_await run_swarm(*engine, o);
  } else if (o.mode == "call") {
    *code = co_await run_call(*engine, o);
  } else if (o.mode == "attach") {
    *code = co_await run_attached(o);
  } else if (o.mode == "serve") {
    loop().on_signal = [&engine](int signo) {
      if (signo == SIGWINCH || signo == SIGHUP) return;
      engine->quitting = true;
      engine->quit.notify_all();
    };
    *code = o.stdio ? co_await serve_stdio(*engine) : co_await serve_socket(*engine, o.path);
  } else {
    *code = co_await run_local_terminal(*engine, o);
  }
  loop().stop();
  co_return Unit{};
}

}  // namespace
}  // namespace solo

int main(int argc, char **argv) {
  // The launcher of commands, before anything else has happened in this process.
  if (argc > 3 && strcmp(argv[1], "__noted") == 0) {
    solo::Fd record = solo::open_record(argv[2]);
    if (!record || !solo::sign_record(record)) {
      fprintf(stderr, "recode-solo: the command was not run: it could not be put on record\n");
      return 127;
    }
    bool sandboxed = strcmp(argv[0], argv[3]) == 0;  // this program again, so no second start is needed
    argc -= 3, argv += 3;
    if (!sandboxed) {
      execv(argv[0], argv);
      fprintf(stderr, "recode-solo: cannot run %s: %s\n", argv[0], strerror(errno));
      return 127;
    }
  }
  if (argc > 1 && strcmp(argv[1], "__jail") == 0) return rcn_jail_main(argc, argv);
  if (argc > 2 && strcmp(argv[1], "__watch") == 0) return solo::watch(argv[2]);
  using namespace solo;
  Options options;
  if (int code = read_options(argc, argv, options); code >= 0) return code;
  if (options.mode == "doctor") return doctor();
  if (options.mode == "serve" && options.stdio == !options.path.empty()) return usage("serve needs either --stdio or --socket PATH");
  if (env("RECODE_AGENT") == "recode-solo" && options.mode != "attach") {
    // A command of an agent starting agents is how a runaway begins.
    fprintf(stderr, "recode-solo: an agent's command may not start another agent\n");
    return 2;
  }
#ifdef __GLIBC__
  // One heap for the worker threads, and memory given back when it is no longer used.
  mallopt(M_ARENA_MAX, 1);
  mallopt(M_MMAP_THRESHOLD, 256 << 10);
  mallopt(M_TRIM_THRESHOLD, 256 << 10);
#endif
  rlimit files{};
  if (getrlimit(RLIMIT_NOFILE, &files) == 0 && files.rlim_cur < 16384) {
    files.rlim_cur = files.rlim_max == RLIM_INFINITY ? 16384 : std::min<rlim_t>(files.rlim_max, 16384);
    setrlimit(RLIMIT_NOFILE, &files);
  }
  int code = 1;
  loop().watch_signals();
  loop().spawn(run(options, &code));
  loop().run();
  // Workers may still be idling; there is nothing left to tidy that the system will not.
  fflush(nullptr);
  _exit(code);
}
