#include "commands.hpp"

#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

#include <cerrno>

#ifdef __linux__
#include <sys/inotify.h>
#else
#include <mach-o/dyld.h>
#include <sys/event.h>
#endif

#include "recode_native.h"

namespace solo {

// This very program, which is also the sandbox's launcher. On Linux the link names the running
// image even after the file was replaced by an update.
static std::string self_path() {
#ifdef __APPLE__
  char buffer[4096];
  uint32_t size = sizeof buffer;
  return _NSGetExecutablePath(buffer, &size) == 0 ? buffer : "";
#else
  return "/proc/self/exe";
#endif
}

std::string booth_describe() {
  rcn_jail_caps caps{};
  if (rcn_jail_probe(&caps) != RCN_OK) return "no sandbox";
  return cat({caps.mechanism, ": ", caps.detail});
}

Result<std::vector<std::string>> booth_argv(const std::string &shell_command, const Booth &booth) {
  static const std::string shell = access("/bin/bash", X_OK) == 0 ? "/bin/bash" : "/bin/sh";
  std::vector<std::string> plain{shell, "-c", shell_command};
  if (!booth.on) return plain;
  std::vector<const char *> argv;
  for (const std::string &word : plain) argv.push_back(word.c_str());
  argv.push_back(nullptr);
  const char *writable[] = {booth.workspace.c_str(), nullptr};
  // Where the system can hide or protect single paths, git's hooks and settings stay as they are,
  // since a later git command outside the sandbox would run them, and key stores are unreadable.
  static const rcn_jail_caps caps = [] {
    rcn_jail_caps found{};
    rcn_jail_probe(&found);
    return found;
  }();
  std::vector<std::string> hidden;
  std::vector<const char *> unreadable;
  if (caps.hide_reads != 0) {
    for (sv name : {sv("/.ssh"), sv("/.aws"), sv("/.config/gh"), sv("/.gnupg"), sv("/.netrc"), sv("/.docker/config.json"),
                    sv("/.kube"), sv("/.config/gcloud")})
      hidden.push_back(cat({env("HOME"), name}));
    for (const std::string &path : hidden) unreadable.push_back(path.c_str());
    unreadable.push_back(nullptr);
  }
  rcn_jail_opts opts{};
  opts.struct_size = sizeof opts;
  opts.mode = RCN_JAIL_WORKSPACE_WRITE;
  opts.network = booth.network ? RCN_NET_ALLOW : RCN_NET_DENY;
  opts.writable_roots = writable;
  opts.unreadable_paths = unreadable.empty() ? nullptr : unreadable.data();
  opts.git_guard_root = caps.hide_reads != 0 ? booth.workspace.c_str() : nullptr;
  char **wrapped = nullptr;
  std::string self = self_path();
  rcn_status status = rcn_jail_wrap(self.c_str(), &opts, argv.data(), &wrapped);
  if (status != RCN_OK)
    return fail("booth_unavailable", {"the sandbox cannot be applied here (", rcn_status_str(status),
                                      "), so the command did not run. Turn the booth off to run without it."});
  std::vector<std::string> out;
  for (char **word = wrapped; *word != nullptr; word++) out.emplace_back(*word);
  rcn_argv_free(wrapped);
  return out;
}

void LogFile::feed(sv redacted) {
  if (redacted.empty() || full_) return;
  if (!fd_) {
    held_.append(redacted);
    if (held_.size() <= hold_) return;
    fd_ = Fd(::open(path_.c_str(), O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600));
    std::string held = std::move(held_);
    held_ = {};
    if (!fd_) return void(full_ = true);
    return feed(held);
  }
  sv part = redacted.substr(0, kMost - size_);
  full_ = !write_all(fd_.get(), part) || part.size() < redacted.size();
  size_ += part.size();
}

// --- watching files -------------------------------------------------------------------------------

std::string file_state(const std::string &path) {
  struct stat info{};
  if (stat(path.c_str(), &info) != 0) return "absent";
#ifdef __APPLE__
  timespec at = info.st_mtimespec;
#else
  timespec at = info.st_mtim;
#endif
  return cat({unum(static_cast<u64>(info.st_ino)), ".", num(info.st_size), ".", num(at.tv_sec), ".", num(at.tv_nsec)});
}

#ifdef __linux__
static std::string folder_identity(const std::string &folder) {
  struct stat info{};
  if (stat(folder.c_str(), &info) != 0) return {};
  return cat({unum(static_cast<u64>(info.st_dev)), ".", unum(static_cast<u64>(info.st_ino))});
}
#endif

Task<bool> file_changed(std::string path, std::string known_state, Cancel *cancel) {
  // The folder is watched as well as the file: editors replace a file rather than write to it.
  std::string folder(dir_name(path));
#ifdef __linux__
  LoopFd watch;
  std::string watched;
  // Anew when the folder itself was moved away or replaced: the old watch goes with the old folder.
  auto follow = [&] {
    std::string now = folder_identity(folder);
    if (now == watched) return;
    watch = LoopFd(inotify_init1(IN_CLOEXEC | IN_NONBLOCK));
    constexpr u32 events = IN_CLOSE_WRITE | IN_MOVED_TO | IN_MOVED_FROM | IN_CREATE | IN_DELETE | IN_ATTRIB | IN_MOVE_SELF | IN_DELETE_SELF;
    watched = watch && inotify_add_watch(watch.get(), folder.c_str(), events) >= 0 ? now : std::string();
  };
  follow();
#else
  LoopFd watch(kqueue());
  Fd folder_fd(::open(folder.c_str(), O_EVTONLY | O_CLOEXEC)), file_fd;
  auto follow = [&] {
    file_fd = Fd(::open(path.c_str(), O_EVTONLY | O_CLOEXEC));
    struct kevent changes[2];
    int count = 0;
    constexpr unsigned notes = NOTE_WRITE | NOTE_EXTEND | NOTE_DELETE | NOTE_RENAME | NOTE_ATTRIB;
    if (folder_fd) EV_SET(&changes[count++], folder_fd.get(), EVFILT_VNODE, EV_ADD | EV_CLEAR, notes, 0, nullptr);
    if (file_fd) EV_SET(&changes[count++], file_fd.get(), EVFILT_VNODE, EV_ADD | EV_CLEAR, notes, 0, nullptr);
    kevent(watch.get(), changes, count, nullptr, 0, nullptr);
  };
  follow();
#endif
  for (;;) {
    // Checked after the watch began, so a change in between is not missed.
    if (file_state(path) != known_state) {
      // Let a writer finish, so that one save is one message.
      if (co_await loop().sleep(100, cancel) == Woke::cancelled) co_return false;
      co_return true;
    }
    // Without a watch (too many of them, or the folder is not there yet) look now and then.
#ifdef __linux__
    bool watching = !watched.empty();
#else
    bool watching = watch && exists(folder);
#endif
    Woke woke = watching ? co_await loop().readable(watch.get(), 0, cancel) : co_await loop().sleep(5000, cancel);
    if (woke == Woke::cancelled) co_return false;
#ifdef __linux__
    char buffer[4096];
    while (watching && ::read(watch.get(), buffer, sizeof buffer) > 0) {
    }
    follow();
#else
    struct kevent events[4];
    timespec now{};
    while (watching && kevent(watch.get(), nullptr, 0, events, 4, &now) > 0) {
    }
    folder_fd = Fd(::open(folder.c_str(), O_EVTONLY | O_CLOEXEC));
    follow();
#endif
  }
}

}  // namespace solo
