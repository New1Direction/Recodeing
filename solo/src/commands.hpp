// Commands that outlive the call that started them, and everything else a session can wait for.
// Nothing here polls: a command's end, a file's change and a timer each arrive as an event of the
// loop, so a waiting session costs no CPU at all.
#pragma once

#include "proc.hpp"
#include "redact.hpp"
#include "session.hpp"

namespace solo {

struct Booth {
  bool on = true;
  bool network = false;
  std::string workspace;  // the one place that may be written, beside the temporary folder
};
// The argv that runs a shell command, inside the sandbox when it is on. No silent fallback: when
// the sandbox cannot be had, that is an error and the command does not run.
Result<std::vector<std::string>> booth_argv(const std::string &shell_command, const Booth &booth);
// One line about what this machine can enforce.
std::string booth_describe();

struct RunningCommand {
  std::string id, command, log;
  i64 pid = 0;
  u64 started = 0;  // mono_ms
  Cancel cancel;
  std::string wake_text;  // send a message when this appears
  bool stopped = false;   // on request
  explicit RunningCommand(Cancel *parent) : cancel(parent) {}
};

struct CommandReport {
  std::string id, command;
  Exit exit;
  bool background = false;
  u64 bytes = 0;
};

// Writes a command's output to a file, credentials taken out, up to a limit. The first `hold`
// bytes stay in memory, so a command that says little leaves no file.
class LogFile {
 public:
  LogFile(std::string path, size_t hold) : path_(std::move(path)), hold_(hold) {}
  void feed(sv redacted);

 private:
  static constexpr u64 kMost = 32u << 20;
  std::string path_, held_;
  size_t hold_;
  Fd fd_;
  u64 size_ = 0;
  bool full_ = false;
};

// Waits for a path to change, appear or go. Returns false when cancelled.
Task<bool> file_changed(std::string path, std::string known_state, Cancel *cancel);
// What a path looks like now, to notice a change that happened while nobody watched.
std::string file_state(const std::string &path);

}  // namespace solo
