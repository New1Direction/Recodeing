// Child processes as coroutines, on top of native/'s rcn_proc: its own process group, TERM then
// KILL, timeouts and a drain window come from there. Output is handed over as it arrives.
#pragma once

#include "loop.hpp"

struct rcn_proc;

namespace solo {

struct Command {
  std::vector<std::string> argv;
  std::vector<std::string> env;  // the whole environment, KEY=VALUE
  std::string cwd;
  u64 timeout_ms = 0;  // 0 = none
  std::string input;   // written to stdin, then closed; empty = /dev/null
};

struct Exit {
  int spawn_errno = 0;  // not zero: it never ran
  bool exited = false;  // ended by itself, and `code` says how
  int code = -1;
  int signal = 0;
  bool timed_out = false;
  bool cancelled = false;
  u64 wall_ms = 0;
  bool good() const { return exited && code == 0; }
  std::string describe() const;
};

using OnOutput = std::function<void(bool is_stderr, sv bytes)>;

// Runs a command to its end. Cancelling stops its whole group and still waits for the exit.
Task<Exit> run_command(Command command, OnOutput on_output, Cancel *cancel, std::function<void(i64 pid)> on_start = {});

// Runs a program of ours (git, gh) and returns its stdout, at most `limit` bytes of it.
struct Captured {
  Exit exit;
  std::string out;
  std::string err;
};
Task<Captured> capture(std::vector<std::string> argv, std::string cwd, Cancel *cancel, u64 timeout_ms = 30000,
                       size_t limit = 4u << 20);

// The environment for a model's command: only variables known to be harmless, and set up for a
// command nobody watches - no pager, no prompt, no colour. allow_env adds a name to the list.
std::vector<std::string> command_env();
void allow_env(std::string name);
// The same with credentials left in, for programs of ours that need them, such as gh.
std::vector<std::string> full_env();

// When a process began, as the system counts it; empty when there is none with that number. Together
// with the number it names one process for good, since numbers are used again.
std::string process_birth(i64 pid);
// Kills what a command of an earlier run of this program has left running: its whole group, if the
// process is still the one that was noted. Waits until it is gone. Returns whether there was one.
Task<bool> stop_leftover(i64 pid, std::string birth);

// Seconds of CPU used by finished children, and the largest resident size of any one, in KiB.
struct ChildUsage {
  u64 cpu_ms = 0;
  u64 peak_kib = 0;
};
ChildUsage child_usage();

}  // namespace solo
