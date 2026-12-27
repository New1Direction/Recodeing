#include "roster.hpp"

#include <fcntl.h>
#include <signal.h>
#include <spawn.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#include "found.hpp"
#include "json.hpp"

namespace solo {

static std::string roster() { return cat({data_home(), "/running"}); }

// --- records --------------------------------------------------------------------------------------

// Of a session they are in out/. Of a swarm they are in its folder, and in those of its members.
static std::vector<std::string> records_in(const std::string &folder) {
  std::vector<std::string> all;
  if (folder.empty()) return all;
  auto look = [&](const std::string &where) {
    for (const std::string &name : list_dir(where)) {
      if (name.ends_with(".pid")) all.push_back(cat({where, "/", name}));
    }
  };
  look(folder);
  look(cat({folder, "/out"}));
  for (const std::string &member : list_dir(cat({folder, "/sessions"}))) look(cat({folder, "/sessions/", member, "/out"}));
  return all;
}

Task<int> stop_leftovers_in(std::string folder, std::function<void()> on_kill) {
  int stopped = 0;
  const std::vector<std::string> records = records_in(folder);
  for (const std::string &record : records) {
    Leftover left = co_await stop_leftover(record, false, on_kill);
    stopped += left.stopped;
  }
  co_return stopped;
}

std::string still_running_in(const std::vector<std::string> &folders) {
  std::string all;
  for (const std::string &folder : folders) {
    for (const std::string &record : records_in(folder)) {
      if (std::string names = still_running(record); !names.empty()) all += cat({all.empty() ? "" : ", ", names});
    }
  }
  return all;
}

std::vector<std::string> told_of(int stopped, const std::string &names) {
  std::vector<std::string> out;
  // One that detached itself and closed its files as well goes unnoticed, so do not claim that all is stopped.
  if (stopped > 0)
    out.push_back(cat({"stopped ", num(stopped), stopped == 1 ? " command" : " commands", " that an earlier run had left behind",
                       names.empty() ? "; a program that had detached itself may still run" : ""}));
  if (!names.empty()) out.push_back(cat({"started by an earlier command and still running: ", names, "; solo does not stop it, and it may go on changing files here"}));
  return out;
}

// --- the roster -----------------------------------------------------------------------------------

struct Line {
  i64 pid = 0;
  std::string birth, folder, workspace;
  int stopped = 0;  // from the second line, which is there when its end was noted
  bool alive() const { return pid > 0 && !birth.empty() && process_birth(pid) == birth; }
};

static Line read_line(const std::string &path) {
  Line line;
  auto text = read_file(path, 1u << 16);
  sv rest = text ? sv(*text) : sv(), first, second;
  (void)next_line(rest, first);
  auto json = json_parse(first);
  if (!json) return line;
  if (next_line(rest, second)) {
    if (auto more = json_parse(second)) line.stopped = static_cast<int>((*more)["stopped"].integer());
  }
  line.pid = (*json)["pid"].integer();
  line.birth = (*json)["birth"].str();
  line.folder = (*json)["folder"].str();
  line.workspace = (*json)["workspace"].str();
  return line;
}

// False while somebody else has it, or when it was removed meanwhile and another may be in its place.
static bool lock(const Fd &file) {
  struct stat info{};
  return flock(file.get(), LOCK_EX | LOCK_NB) == 0 && fstat(file.get(), &info) == 0 && info.st_nlink != 0;
}

Task<Result<Presence>> Presence::sign_in(std::string id, std::string folder, std::string workspace) {
  if (Status made = make_dirs(roster(), 0700); !made) co_return made.error();
  Presence here;
  here.path_ = cat({roster(), "/", id});
  here.folder_ = std::move(folder);
  for (int i = 0;; i++) {
    here.lock_ = Fd(::open(here.path_.c_str(), O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0600));
    if (!here.lock_) co_return sys_error(cat({"cannot write ", here.path_}), errno);
    if (lock(here.lock_)) break;
    if (i == 250) co_return fail("session_busy", {"another program is still stopping what this session had left running"});
    (void)co_await loop().sleep(20);
  }
  struct stat before{};
  if (fstat(here.lock_.get(), &before) == 0 && before.st_size > 0) {
    here.last_seen_ = mtime_ns(before);
    here.stopped_ = read_line(here.path_).stopped;
  }
  Out line;
  line.obj().kv("pid", static_cast<i64>(getpid())).kv("birth", process_birth(getpid())).kv("folder", here.folder_).kv("workspace", workspace).end();
  if (ftruncate(here.lock_.get(), 0) != 0 || !write_all(here.lock_.get(), line.text())) co_return sys_error(cat({"cannot write ", here.path_}), errno);
  co_return here;
}

void Presence::note_the_end() {
  int ends[2];
  if (watcher_ != 0 || !lock_ || pipe(ends) != 0) return;
  Fd input(ends[0]);
  lifeline_ = Fd(ends[1]);
  for (int end : ends) fcntl(end, F_SETFD, FD_CLOEXEC);
  std::string self = self_path();
  char name[] = "recode-solo", what[] = "__watch";
  char *argv[] = {name, what, path_.data(), nullptr}, *no_environment[] = {nullptr};
  posix_spawn_file_actions_t files;
  posix_spawnattr_t how;
  posix_spawn_file_actions_init(&files);
  posix_spawnattr_init(&how);
  Fd held(fcntl(lock_.get(), F_DUPFD_CLOEXEC, 10));  // so that it is not 3 itself, which would then be closed
  posix_spawn_file_actions_adddup2(&files, input.get(), 0);
  posix_spawn_file_actions_addopen(&files, 1, "/dev/null", O_WRONLY, 0);
  posix_spawn_file_actions_addopen(&files, 2, "/dev/null", O_WRONLY, 0);
  posix_spawn_file_actions_adddup2(&files, held.get(), 3);
  posix_spawnattr_setflags(&how, POSIX_SPAWN_SETSID);  // what is typed at the terminal is not meant for it
  // Without it the next start stops what is left, and holds more to be somebody else's work.
  if (posix_spawn(&watcher_, self.c_str(), &files, &how, argv, no_environment) != 0) watcher_ = 0;
  posix_spawn_file_actions_destroy(&files);
  posix_spawnattr_destroy(&how);
}

int watch(const char *path) {
  constexpr int kFile = 3;
  char byte;
  for (ssize_t got; (got = ::read(0, &byte, 1)) > 0 || (got < 0 && errno == EINTR);) {
  }
  // The clock of the file system, which is not quite that of the system.
  auto stamp = [] { (void)futimens(kFile, nullptr); };
  stamp();
  int stopped = 0;
  auto stop = [](std::string folder, std::function<void()> on_kill, int &stopped) -> Task<Unit> {
    stopped = co_await stop_leftovers_in(std::move(folder), std::move(on_kill));
    loop().stop();
    co_return Unit{};
  };
  loop().spawn(stop(read_line(path).folder, stamp, stopped));
  loop().run();
  struct stat info{};
  if (stopped == 0 || fstat(kFile, &info) != 0) return 0;
#ifdef __APPLE__
  timespec times[2] = {info.st_atimespec, info.st_mtimespec};
#else
  timespec times[2] = {info.st_atim, info.st_mtim};
#endif
  bool noted = write_all(kFile, cat({"\n{\"stopped\":", num(stopped), "}\n"})) && futimens(kFile, times) == 0;
  return noted ? 0 : 1;
}

void Presence::sign_out() {
  if (watcher_ != 0) {
    kill(watcher_, SIGKILL);
    waitpid(watcher_, nullptr, 0);
    watcher_ = 0;
  }
  lifeline_ = Fd();
  if (lock_ && records_in(folder_).empty()) unlink(path_.c_str());
  lock_ = Fd();
}

static bool overlap(sv a, sv b) {
  if (a.size() > b.size()) std::swap(a, b);
  return !a.empty() && b.starts_with(a) && (a.size() == b.size() || a.ends_with('/') || b[a.size()] == '/');
}

Task<LeftBehind> stop_others(std::string workspace) {
  LeftBehind out;
  const std::vector<std::string> names = list_dir(roster());
  for (const std::string &name : names) {
    std::string path = cat({roster(), "/", name});
    Fd file;
    // Its program is gone, and yet the lock can be taken for a moment: by what waited for its end, by a command
    // that was just being started, or by another start that does the same as this one.
    for (int i = 0; i < 100 && !read_line(path).alive(); i++) {
      file = Fd(::open(path.c_str(), O_RDWR | O_NOFOLLOW | O_CLOEXEC));
      if (!file || lock(file)) break;
      file = Fd();
      (void)co_await loop().sleep(20);
    }
    if (!file) continue;
    Line line = read_line(path);
    struct stat info{};
    i64 last_seen = fstat(file.get(), &info) == 0 ? mtime_ns(info) : 0;
    if (!line.folder.empty() && !overlap(line.workspace, workspace)) continue;  // for a start in its project
    out.stopped += line.stopped + co_await stop_leftovers_in(line.folder);
    bool left = !records_in(line.folder).empty();
    if (left) out.folders.push_back(line.folder);
    // What the turn it was in has left, before this start does anything here.
    std::function<bool()> note = [folder = line.folder, last_seen] { return note_found(folder, last_seen); };
    if (co_await loop().offload(std::move(note)) && !left) unlink(path.c_str());
  }
  co_return out;
}

}  // namespace solo
