#include "leftover.hpp"

#include <fcntl.h>
#include <signal.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>

#include <algorithm>
#include <cerrno>

#ifdef __APPLE__
#include <libproc.h>
#include <mach-o/dyld.h>
#include <sys/sysctl.h>
#endif

namespace solo {

// Above what scripts and `make` use for themselves. The launcher has nothing else open there.
static constexpr int kLockFd = 100;
// In the environment of the command, and so of everything it starts: "PID-BIRTH" of its first process.
static constexpr const char *kMark = "RECODE_SOLO_RUN";

std::string self_path() {
#ifdef __APPLE__
  char buffer[4096];
  uint32_t size = sizeof buffer;
  return _NSGetExecutablePath(buffer, &size) == 0 ? buffer : "";
#else
  return "/proc/self/exe";  // names the running image even after an update has replaced the file
#endif
}

static bool is_withdrawn(const struct stat &record) { return (record.st_mode & S_IWUSR) == 0; }

int put_on_record(const std::string &path, std::vector<std::string> &argv) {
  Fd file(::open(path.c_str(), O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600));
  if (!file) return errno;
  argv.insert(argv.begin(), {self_path(), "__noted", path});
  return 0;
}

Fd open_record(const char *path) {
  Fd file(::open(path, O_WRONLY | O_NOFOLLOW | O_CLOEXEC));
  // For reading only, and left open: the command inherits it with the lock and can do nothing else with it.
  int lock = ::open(path, O_RDONLY | O_NOFOLLOW);
  if (!file || lock < 0) return Fd();
  if (int high = fcntl(lock, F_DUPFD, kLockFd); high >= 0) {
    close(lock);
    lock = high;
  }
  flock(lock, LOCK_SH | LOCK_NB);
  return file;
}

// --- which process it is ---------------------------------------------------------------------------

// Process numbers and times of birth begin anew when the machine is started again. Empty = not known.
static std::string this_boot() {
#ifdef __APPLE__
  char id[64];
  size_t size = sizeof id;
  return sysctlbyname("kern.bootsessionuuid", id, &size, nullptr, 0) == 0 ? std::string(id, strnlen(id, size)) : "";
#else
  auto id = read_file("/proc/sys/kernel/random/boot_id", 64);
  return id ? std::string(trim(*id)) : "";
#endif
}

// macOS gives every process a number that is never used again, and remembers that of the one that started
// it, also when that is gone. 0 = not known, as on Linux.
struct Lasting {
  u64 self = 0, parent = 0;
};
static Lasting lasting_ids(pid_t pid) {
#ifdef __APPLE__
  constexpr int kUniqueIds = 17;  // PROC_PIDUNIQIDENTIFIERINFO, which the public headers leave out
  struct {
    u8 image[16];
    u64 self, parent, reserved[3];
  } info{};
  if (proc_pidinfo(pid, kUniqueIds, 1, &info, sizeof info) == static_cast<int>(sizeof info)) return {info.self, info.parent};
#else
  (void)pid;
#endif
  return {};
}

static std::string which_file(const struct stat &info) { return cat({unum(static_cast<u64>(info.st_dev)), ":", unum(info.st_ino)}); }

bool sign_record(const Fd &record) {
  pid_t me = getpid();
  std::string birth = process_birth(me);
  struct stat info{};
  if (fstat(record.get(), &info) != 0) return false;
  std::string text = cat({num(me), " ", birth, "\n", which_file(info), "\n", this_boot(), "\n", unum(lasting_ids(me).self), "\n"});
  if (!write_all(record.get(), text) || setenv(kMark, cat({num(me), "-", birth}).c_str(), 1) != 0) return false;
  return fstat(record.get(), &info) == 0 && info.st_nlink != 0 && !is_withdrawn(info);
}

// The environment a program was started with, one variable after the other with a NUL between them. Empty
// when it cannot be read: macOS does not show that of its own programs, such as /bin/sh.
static std::string environment_of(pid_t pid) {
#ifdef __APPLE__
  int name[3] = {CTL_KERN, KERN_PROCARGS2, pid};
  size_t size = 0;
  if (sysctl(name, 3, nullptr, &size, nullptr, 0) != 0) return {};
  std::string all(size, 0);
  if (sysctl(name, 3, all.data(), &size, nullptr, 0) != 0) return {};
  all.resize(std::min(size, all.size()));  // its arguments come first, and do no harm here
  return all;
#else
  auto all = read_file(cat({"/proc/", num(pid), "/environ"}), 4u << 20);
  return all ? std::move(*all) : std::string();
#endif
}

static std::vector<pid_t> all_processes() {
  std::vector<pid_t> all;
#ifdef __APPLE__
  int count = proc_listallpids(nullptr, 0);
  all.resize(static_cast<size_t>(std::max(count, 0)) + 64);  // some may be new by then
  count = proc_listallpids(all.data(), static_cast<int>(all.size() * sizeof(pid_t)));
  all.resize(std::min(all.size(), static_cast<size_t>(std::max(count, 0))));
#else
  for (const std::string &name : list_dir("/proc")) {
    if (u64 pid = 0; parse_u64(name, pid)) all.push_back(static_cast<pid_t>(pid));
  }
#endif
  return all;
}

static std::vector<pid_t> session_members(i64 session) {
  std::vector<pid_t> all = all_processes();
  std::erase_if(all, [&](pid_t pid) { return pid <= 1 || getsid(pid) != session || process_birth(pid).empty(); });
  return all;
}

// Whether the process was started under the record: it has it open, where the launcher put it.
static bool holds(pid_t pid, const struct stat &record) {
#ifdef __APPLE__
  vnode_fdinfo info{};
  return proc_pidfdinfo(pid, kLockFd, PROC_PIDFDVNODEINFO, &info, sizeof info) == static_cast<int>(sizeof info) &&
         info.pvi.vi_stat.vst_dev == static_cast<u32>(record.st_dev) && info.pvi.vi_stat.vst_ino == record.st_ino;
#else
  struct stat info{};
  return stat(cat({"/proc/", num(pid), "/fd/", num(kLockFd)}).c_str(), &info) == 0 && info.st_dev == record.st_dev && info.st_ino == record.st_ino;
#endif
}

static bool is_held(const Fd &lock) {
  if (!lock) return false;
  if (flock(lock.get(), LOCK_EX | LOCK_NB) != 0) return errno == EWOULDBLOCK;
  flock(lock.get(), LOCK_UN);
  return false;
}

static std::string name_of(pid_t pid) {
#ifdef __APPLE__
  char name[64];
  int size = proc_name(pid, name, sizeof name);
  return to_utf8(sv(name, static_cast<size_t>(std::max(size, 0))));
#else
  auto name = read_file(cat({"/proc/", num(pid), "/comm"}), 256);
  return name ? to_utf8(trim(*name)) : std::string();
#endif
}

// The first process, and not another one that was given its number.
bool Leftover::is_itself() const {
  std::string now = process_birth(pid);
  return !now.empty() && now == birth;
}

// Whether a process of the session shows that it came from the command. A process can let go of the files
// it was given and be started with another environment, but no single thing shows it on every system.
bool Leftover::started(pid_t one) const {
  struct stat record{};
  if (lock && fstat(lock.get(), &record) == 0 && holds(one, record)) return true;
  if (lasting != 0 && lasting_ids(one).parent == lasting) return true;
  const std::string end(1, '\0');
  return cat({end, environment_of(one), end}).find(cat({end, kMark, "=", num(pid), "-", birth, end})) != std::string::npos;
}

Leftover::Session Leftover::session(bool just_ended) const {
  Session now;
  if (pid == 0 || is_over) return now;
  // A process that has the number and is another one: the session is its own, and was given the number when
  // nothing was left of the command's.
  if (!is_itself() && !process_birth(pid).empty()) return now;
  now.members = session_members(pid);
  now.ours = !is_copy && (just_ended || is_itself() || std::any_of(now.members.begin(), now.members.end(), [&](pid_t one) { return started(one); }));
  // Of a record that says no more than 1.31.0 wrote, nothing can be proven, and it is not worth a word.
  if (!now.ours && !is_copy && is_old) now.members.clear();
  return now;
}

bool Leftover::goes_on() const { return pid != 0 && (is_held(lock) || !session().members.empty()); }

std::string Leftover::names() const {
  constexpr size_t kShown = 3;
  struct stat record{};
  bool open = lock && fstat(lock.get(), &record) == 0;
  Session now = session();
  std::string out;
  size_t found = 0;
  for (pid_t one : all_processes()) {
    bool sure = open && holds(one, record), member = std::find(now.members.begin(), now.members.end(), one) != now.members.end();
    if (one <= 1 || (!sure && !member) || process_birth(one).empty()) continue;
    if (++found <= kShown) out += cat({out.empty() ? "" : ", ", name_of(one), " (pid ", num(one), sure || now.ours ? ")" : ", perhaps not this command's)"});
  }
  if (found > kShown) out += cat({" and ", unum(found - kShown), " more"});
  return found == 0 ? "a program that could not be identified" : out;
}

static Fd open_to_read(const std::string &path) { return Fd(::open(path.c_str(), O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)); }

static Leftover read_record(Fd file) {
  Leftover left;
  left.lock = std::move(file);
  struct stat info{};
  char text[256];
  ssize_t got = left.lock && fstat(left.lock.get(), &info) == 0 ? ::read(left.lock.get(), text, sizeof text) : 0;
  sv rest(text, static_cast<size_t>(std::max<ssize_t>(got, 0))), first, file_line, boot_line, lasting_line;
  (void)next_line(rest, first);
  size_t space = first.find(' ');
  u64 pid = 0;
  if (space == sv::npos || !parse_u64(first.substr(0, space), pid) || pid <= 1) return left;
  left.pid = static_cast<i64>(pid);
  left.birth = std::string(first.substr(space + 1));
  left.is_old = !next_line(rest, file_line) || !next_line(rest, boot_line) || !next_line(rest, lasting_line);
  if (left.is_old) return left;
  left.is_copy = file_line != which_file(info);
  std::string boot = this_boot();
  left.is_over = !boot.empty() && !boot_line.empty() && boot_line != boot;
  (void)parse_u64(lasting_line, left.lasting);
  return left;
}

Task<Leftover> stop_leftover(std::string path, bool just_ended, std::function<void()> on_kill) {
  Fd file = open_to_read(path);
  // Before it is read; see above. Where that cannot be done, taking its name away makes it void too.
  if (file && fchmod(file.get(), S_IRUSR) != 0) unlink(path.c_str());
  Leftover left = read_record(std::move(file));
  struct stat record{};
  if (left.pid == 0 || fstat(left.lock.get(), &record) != 0) {
    unlink(path.c_str());
    co_return left;
  }

  // Once one of them has shown whose the session is, so it is until it is empty. What nothing shows is not
  // killed on a guess.
  bool ours = false;
  std::vector<pid_t> killed;
  for (int i = 0; i < 400; i++) {
    Leftover::Session now = left.session(just_ended);
    ours |= now.ours;
    if (!ours || now.members.empty()) break;
    left.stopped = true;
    for (pid_t member : now.members) kill(member, SIGKILL);
    bool again = std::all_of(now.members.begin(), now.members.end(), [&](pid_t one) { return std::find(killed.begin(), killed.end(), one) != killed.end(); });
    if (!again && on_kill) on_kill();
    killed = std::move(now.members);
    (void)co_await loop().sleep(5);
  }
  // One that was just killed lets go of its files a moment after it left the list. One that left the
  // session does not, so there is nothing to wait for.
  auto has_left = [&] {
    std::vector<pid_t> all = all_processes();
    return std::any_of(all.begin(), all.end(), [&](pid_t one) { return holds(one, record) && getsid(one) != left.pid; });
  };
  bool goes_on = left.goes_on();
  for (int i = 0; i < 40 && goes_on && !has_left() && left.session().members.empty(); i++) {
    (void)co_await loop().sleep(5);
    goes_on = left.goes_on();
  }
  if (!goes_on) unlink(path.c_str());
  co_return left;
}

std::string still_running(const std::string &path) {
  Fd file = open_to_read(path);
  struct stat info{};
  if (!file || fstat(file.get(), &info) != 0 || !is_withdrawn(info)) return {};
  Leftover left = read_record(std::move(file));
  if (left.goes_on()) return left.names();
  unlink(path.c_str());
  return {};
}

}  // namespace solo
