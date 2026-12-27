// Which sessions and swarms are open, and in which project. While one is, a file DATA/running/ID says so.
// A start finds there what a crash left in its project, without a look at every session there ever was:
// the folder holds only what is open now, and what still has something running after its end.
#pragma once

#include <sys/types.h>

#include "leftover.hpp"

namespace solo {

// The file, and a lock on it for as long as the session is open. Commands may run only after sign_in, and
// `folder` is where their records are.
class Presence {
 public:
  // Waits for a start that is just stopping what this session had left.
  static Task<Result<Presence>> sign_in(std::string id, std::string folder, std::string workspace);
  // Removes the file. It stays when something that a command started goes on, so that later starts can say it.
  void sign_out();
  // From now on a small process waits for the end of this program, also of one that is killed. It then stops
  // what this program's commands have left running, sets the time of the file to when the last of it was
  // killed, writes into it how much that was, and is gone. It holds the lock too, so whoever gets the lock finds
  // all that done. What changes in the project later than that time was not done by a turn of the session.
  void note_the_end();
  // Of the one that had this session before: when it was last seen (ns; 0 = nothing says it), and how many of
  // its commands were stopped at its end.
  i64 last_seen() const { return last_seen_; }
  int stopped() const { return stopped_; }

 private:
  std::string path_, folder_;
  Fd lock_, lifeline_;
  pid_t watcher_ = 0;
  i64 last_seen_ = 0;
  int stopped_ = 0;
};
// That process: `SELF __watch PATH`, with the lifeline as its input and the file as descriptor 3.
int watch(const char *path);

// What sessions and swarms that are gone had left running in a project, in a folder in it or around it.
struct LeftBehind {
  int stopped = 0;                   // commands, now or at the end of what had started them
  std::vector<std::string> folders;  // where the records are of what goes on
};
Task<LeftBehind> stop_others(std::string workspace);
// Stops what the records in one folder name. Returns how many commands were still running.
Task<int> stop_leftovers_in(std::string folder, std::function<void()> on_kill = {});

// The names of what goes on under the records of these folders, for a person. Empty when nothing does.
std::string still_running_in(const std::vector<std::string> &folders);
// What to tell a person after that: empty, or up to two messages.
std::vector<std::string> told_of(int stopped, const std::string &names);

}  // namespace solo
