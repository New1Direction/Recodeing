// A command does not end with the program that started it when that is killed. It would go on changing
// files after the next start has looked at them, and going back would then leave what it made.
//
// So each command is on record before it runs. The record is a file, NAME.pid, made before the command
// is started. The new process writes into it which process it is, looks whether the record still stands,
// and only then becomes the command. The next start withdraws the record first, by making it read-only,
// and reads it after. Whatever the order in which the two meet, either the process is known, or it finds
// the record withdrawn and never becomes the command.
//
// The file is removed last, when nothing of the command runs any more. So a start that is itself cut off
// while it stops things leaves the record to the one after it.
//
// The process also holds a lock on the file, and so does everything it starts. That shows whether anything
// is left when the process itself is gone, also what left its session to run on its own, and which it is.
//
// What stays in the session but lets go of the files, as a program does that Python starts, is known by its
// session, and only once it is certain that it still is the command's: the number of a session is given out
// again when the last process in it has ended. Its environment, which names the first process of the command,
// is one proof of that, and the file another. On macOS, which hides the environment of its own programs, the
// lasting number of the process that started it is a third. What proves nothing is named and not killed.
//
// The record is of four lines: "PID BIRTH", which file it is, which start of the machine it is from, and the
// lasting number of the process or 0. A copy of the record is another file. What it names is the original's.
// 1.31.0 wrote only the first line.
#pragma once

#include <sys/types.h>

#include <functional>

#include "proc.hpp"

namespace solo {

// This very program, which is also the launcher of its commands. On Linux it is a link that means whoever
// follows it, so a shell that is given it starts itself.
std::string self_path();

// Makes the record and changes `argv` so that it runs under it. Returns errno, or 0.
int put_on_record(const std::string &path, std::vector<std::string> &argv);
// The launcher's two steps, in the new process: `SELF __noted PATH ARGV...`. If either fails, the command
// must not be run.
Fd open_record(const char *path);
bool sign_record(const Fd &record);

// What is left of a command that has ended, or whose Solo has.
struct Leftover {
  i64 pid = 0;  // also the number of its session; 0 = it never became the command
  std::string birth;
  u64 lasting = 0;
  bool is_copy = false;  // of another record
  bool is_over = false;  // the machine has been started again since
  bool is_old = false;   // 1.31.0 wrote it
  Fd lock;
  bool stopped = false;  // there was something, and it was killed

  // The processes in the session, and whether they are known to be the command's.
  struct Session {
    std::vector<pid_t> members;
    bool ours = false;
  };
  // `just_ended`: its first process was there a moment ago, so its number cannot be somebody else's yet.
  Session session(bool just_ended = false) const;
  // Whether anything of it still runs, or may. Not noticed: a program that left the session and also closed
  // the files it was given.
  bool goes_on() const;
  // Which programs those are, for a person: "node (pid 4711)".
  std::string names() const;

 private:
  bool is_itself() const;           // the first process, and it lives
  bool started(pid_t one) const;  // there is proof that the command did
};
// Withdraws the record and kills what it names: every process of the session, whichever group it is in
// and whether or not the first one still lives. Waits until they are gone, and removes the record unless
// something goes on: what left the session, or what may be somebody else's. `on_kill` is called each time
// something was killed that had not been before: none of that does anything after it.
Task<Leftover> stop_leftover(std::string path, bool just_ended = false, std::function<void()> on_kill = {});
// What goes on under a record that stop_leftover left; empty when nothing does, or the command still runs.
std::string still_running(const std::string &path);

}  // namespace solo
