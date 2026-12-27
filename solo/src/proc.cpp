#include "proc.hpp"

#include <fcntl.h>
#include <sys/resource.h>
#include <unistd.h>

#include <cerrno>
#include <cstring>

#ifdef __APPLE__
#include <libproc.h>
#endif

#include "leftover.hpp"
#include "recode_native.h"

extern char **environ;

namespace solo {

std::string Exit::describe() const {
  if (spawn_errno != 0) return cat({"could not start: ", strerror(spawn_errno)});
  if (cancelled) return "cancelled";
  if (timed_out) return cat({"timed out after ", unum(wall_ms), " ms"});
  if (exited) return cat({"exit code ", num(code)});
  if (signal != 0) return cat({"killed by signal ", num(signal)});
  return "ended with an unknown status";
}

static std::vector<const char *> pointers(const std::vector<std::string> &strings) {
  std::vector<const char *> out;
  out.reserve(strings.size() + 1);
  for (const std::string &s : strings) out.push_back(s.c_str());
  out.push_back(nullptr);
  return out;
}

Task<Exit> run_command(Command command, OnOutput on_output, Cancel *cancel, std::function<void(i64)> on_start) {
  Exit result;
  if (cancel != nullptr && cancel->fired()) {
    result.cancelled = true;
    co_return result;
  }
  if (!command.note.empty()) result.spawn_errno = put_on_record(command.note, command.argv);
  if (result.spawn_errno != 0) co_return result;
  auto argv = pointers(command.argv);
  auto envp = pointers(command.env);
  rcn_spawn_opts opts{};
  opts.struct_size = sizeof opts;
  opts.argv = argv.data();
  opts.envp = envp.data();
  opts.cwd = command.cwd.empty() ? nullptr : command.cwd.c_str();
  opts.stdin_mode = command.input.empty() ? RCN_STDIN_NULL : RCN_STDIN_PIPE;
  opts.timeout_ms = command.timeout_ms;
  opts.cap_head = opts.cap_tail = 1;  // what to keep is decided here, after redaction
  rcn_proc *proc = nullptr;
  if (rcn_status status = rcn_proc_spawn(&opts, &proc); status != RCN_OK) {
    result.spawn_errno = status == RCN_E_SYS ? rcn_last_errno() : EINVAL;
    if (!command.note.empty()) unlink(command.note.c_str());
    co_return result;
  }
  if (on_start) on_start(rcn_proc_pid(proc));

  sv input = command.input;
  bool stopping = false, done = false;
  std::vector<u8> buffer(16384);
  while (!done) {
    if (!input.empty()) {
      size_t sent = 0;
      rcn_status status = rcn_proc_write(proc, reinterpret_cast<const u8 *>(input.data()), input.size(), &sent);
      input.remove_prefix(sent);
      if (status != RCN_OK) input = {};
      if (input.empty()) rcn_proc_close_stdin(proc);
    }
    rcn_pump_event event{};
    // A burst is read in bounded turns, so one chatty command cannot hold up every other agent.
    for (int turn = 0; turn < 32 && !done; turn++) {
      if (rcn_proc_pump(proc, 0, buffer.data(), buffer.size(), &event) != RCN_OK) done = true;
      if (event.kind == RCN_EV_EXIT) done = true;
      if (event.kind == RCN_EV_NONE) break;
      if (event.kind == RCN_EV_STDOUT || event.kind == RCN_EV_STDERR)
        if (on_output) on_output(event.kind == RCN_EV_STDERR, sv(reinterpret_cast<char *>(buffer.data()), event.len));
    }
    if (done) break;
    if (event.kind != RCN_EV_NONE) {
      (void)co_await loop().yield();
      continue;
    }
    int32_t fd = -1;
    i64 wait_ms = 0;
    if (rcn_proc_wait_fd(proc, &fd, &wait_ms) != RCN_OK) wait_ms = 20;
    if (!input.empty()) wait_ms = wait_ms < 0 ? 20 : std::min<i64>(wait_ms, 20);
    u64 deadline = wait_ms < 0 ? 0 : mono_ms() + static_cast<u64>(wait_ms);
    Cancel *scope = stopping ? nullptr : cancel;
    Woke woke = fd >= 0 ? co_await loop().readable(fd, deadline, scope) : co_await loop().sleep_until(deadline, scope);
    if (woke == Woke::cancelled) {
      stopping = true;
      rcn_proc_terminate(proc);
    }
  }
  rcn_exit_info info{};
  if (rcn_proc_exit_info(proc, &info) == RCN_OK) {
    result.spawn_errno = info.spawn_errno;
    result.exited = info.exited != 0;
    result.code = info.exited != 0 ? info.exit_code : -1;
    result.signal = info.signaled != 0 ? info.term_signal : 0;
    result.timed_out = info.timed_out != 0;
    result.cancelled = info.cancelled != 0;
    result.wall_ms = info.wall_ms;
  }
  int32_t fd = -1;
  i64 ignored = 0;
  if (rcn_proc_wait_fd(proc, &fd, &ignored) == RCN_OK) loop().forget(fd);
  rcn_proc_free(proc);
  // That ended its group. What it started in groups of their own ends here, and then the record goes.
  if (!command.note.empty()) (void)co_await stop_leftover(command.note, true);
  co_return result;
}

Task<Captured> capture(std::vector<std::string> argv, std::string cwd, Cancel *cancel, u64 timeout_ms, size_t limit) {
  Captured result;
  Command command;
  command.argv = std::move(argv);
  command.env = full_env();
  // These run outside the sandbox in a folder whose .git/config a command could have changed.
  for (const char *fixed : {"GIT_CONFIG_COUNT=1", "GIT_CONFIG_KEY_0=core.fsmonitor", "GIT_CONFIG_VALUE_0=false"}) command.env.emplace_back(fixed);
  command.cwd = std::move(cwd);
  command.timeout_ms = timeout_ms;
  OnOutput keep = [&result, limit](bool is_stderr, sv bytes) {
    std::string &into = is_stderr ? result.err : result.out;
    into.append(bytes.substr(0, limit - std::min(limit, into.size())));
  };
  result.exit = co_await run_command(std::move(command), std::move(keep), cancel);
  co_return result;
}

static std::vector<std::string> &extra_env() {
  static auto *names = new std::vector<std::string>;
  return *names;
}
void allow_env(std::string name) { extra_env().push_back(std::move(name)); }

// A list of what may pass, not of what may not: DATABASE_URL holds a password too, and no list of
// suspicious names would have it.
static bool may_pass(sv name) {
  for (sv known : {sv("PATH"), sv("HOME"), sv("USER"), sv("LOGNAME"), sv("SHELL"), sv("LANG"), sv("TZ"), sv("TMPDIR"),
                   sv("http_proxy"), sv("https_proxy"), sv("no_proxy"), sv("HTTP_PROXY"), sv("HTTPS_PROXY"), sv("NO_PROXY"),
                   sv("CARGO_HOME"), sv("RUSTUP_HOME"), sv("GOPATH"), sv("GOROOT"), sv("GOCACHE"), sv("JAVA_HOME"),
                   sv("VIRTUAL_ENV"), sv("NVM_DIR"), sv("SDKROOT"), sv("DEVELOPER_DIR"), sv("CC"), sv("CXX")})
    if (name == known) return true;
  for (const std::string &extra : extra_env())
    if (name == extra) return true;
  return name.starts_with("LC_") || name.starts_with("XDG_");
}

static std::vector<std::string> build_env(bool whole) {
  std::vector<std::string> out;
  for (char **entry = environ; *entry != nullptr; entry++) {
    sv name = sv(*entry).substr(0, sv(*entry).find('='));
    if (!whole && !may_pass(name)) continue;
    if (name == "PAGER" || name == "GIT_PAGER" || name == "NO_COLOR" || name == "TERM" || name == "GIT_TERMINAL_PROMPT" ||
        name == "EDITOR" || name == "GIT_EDITOR")
      continue;
    out.emplace_back(*entry);
  }
  for (const char *fixed : {"PAGER=cat", "GIT_PAGER=cat", "NO_COLOR=1", "TERM=dumb", "GIT_TERMINAL_PROMPT=0", "EDITOR=true",
                            "GIT_EDITOR=true", "RECODE_AGENT=recode-solo"})
    out.emplace_back(fixed);
  return out;
}
std::vector<std::string> command_env() { return build_env(false); }
std::vector<std::string> full_env() { return build_env(true); }

std::string process_birth(i64 pid) {
#ifdef __APPLE__
  proc_bsdinfo info{};
  if (proc_pidinfo(static_cast<int>(pid), PROC_PIDTBSDINFO, 0, &info, sizeof info) != static_cast<int>(sizeof info)) return {};
  return cat({unum(info.pbi_start_tvsec), ".", unum(info.pbi_start_tvusec)});
#else
  Fd fd(::open(cat({"/proc/", num(pid), "/stat"}).c_str(), O_RDONLY | O_CLOEXEC));
  char buffer[1024];
  ssize_t got = fd ? ::read(fd.get(), buffer, sizeof buffer) : 0;
  if (got <= 0) return {};
  // The name in parentheses may hold anything, so count from its end: state is field 3, the start 22.
  sv rest(buffer, static_cast<size_t>(got));
  rest.remove_prefix(std::min(rest.rfind(')') + 2, rest.size()));
  if (rest.starts_with("Z")) return {};  // ended, only not collected yet
  for (int field = 3; field < 22; field++) rest.remove_prefix(std::min(rest.find(' ') + 1, rest.size()));
  return std::string(rest.substr(0, rest.find(' ')));
#endif
}

ChildUsage child_usage() {
  rusage usage{};
  if (getrusage(RUSAGE_CHILDREN, &usage) != 0) return {};
  auto ms = [](timeval t) { return static_cast<u64>(t.tv_sec) * 1000 + static_cast<u64>(t.tv_usec) / 1000; };
  u64 peak = static_cast<u64>(usage.ru_maxrss);
#ifdef __APPLE__
  peak /= 1024;
#endif
  return {ms(usage.ru_utime) + ms(usage.ru_stime), peak};
}

}  // namespace solo
