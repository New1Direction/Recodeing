// Copies of files and folders that share their blocks with the original where the file system can:
// clonefile on APFS, FICLONE on btrfs, XFS and bcachefs. Elsewhere the kernel copies.
#include <dirent.h>
#include <fcntl.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <unistd.h>

#include <atomic>
#include <cerrno>
#include <thread>

#include "loop.hpp"
#include "snapshot.hpp"

#ifdef __APPLE__
#include <copyfile.h>
#include <sys/clonefile.h>
#else
#include <linux/fs.h>
#endif

namespace solo {

bool clone_file(const std::string &from, const std::string &to, u32 mode, bool *shared) {
  *shared = false;
#ifdef __APPLE__
  if (clonefile(from.c_str(), to.c_str(), CLONE_NOFOLLOW) == 0) {
    *shared = true;
    return chmod(to.c_str(), static_cast<mode_t>(mode)) == 0;
  }
  if (errno == EEXIST || errno == ENOENT) return false;
#endif
  Fd in(::open(from.c_str(), O_RDONLY | O_NOFOLLOW | O_CLOEXEC));
  struct stat info{};
  if (!in || fstat(in.get(), &info) != 0) return false;
  Fd out(::open(to.c_str(), O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600));
  if (!out) return false;
  bool good = false;
#ifdef __APPLE__
  good = fcopyfile(in.get(), out.get(), nullptr, COPYFILE_DATA) == 0;
#else
  if (ioctl(out.get(), FICLONE, in.get()) == 0) {
    *shared = good = true;
  } else {
    off_t left = info.st_size;
    while (left > 0) {
      ssize_t sent = copy_file_range(in.get(), nullptr, out.get(), nullptr, static_cast<size_t>(left), 0);
      if (sent <= 0) break;
      left -= sent;
    }
    good = left == 0;
  }
#endif
  if (!good) {  // a file system that supports neither
    char buffer[65536];
    good = lseek(in.get(), 0, SEEK_SET) == 0 && lseek(out.get(), 0, SEEK_SET) == 0 && ftruncate(out.get(), 0) == 0;
    for (ssize_t got; good && (got = ::read(in.get(), buffer, sizeof buffer)) != 0;)
      good = got > 0 && write_all(out.get(), sv(buffer, static_cast<size_t>(got)));
  }
  good = good && fchmod(out.get(), static_cast<mode_t>(mode)) == 0;
  if (!good) {
    int err = errno;
    unlink(to.c_str());
    errno = err;
  }
  return good;
}

bool can_share_blocks(const std::string &from, const std::string &to_folder) {
  std::string source = cat({from, "/.solo-probe-", make_id("p")}), copy = cat({to_folder, "/.solo-probe-", make_id("q")});
  bool shared = false;
  // One whole block: some file systems keep tiny files in the inode, where there is nothing to share.
  if (write_file_atomic(source, std::string(65536, 'x'))) (void)clone_file(source, copy, 0600, &shared);
  unlink(source.c_str());
  unlink(copy.c_str());
  return shared;
}

namespace {

// Clones a folder that no snapshot describes, such as installed dependencies.
void clone_folder(const std::string &from, const std::string &to, CloneStats &stats) {
#ifdef __APPLE__
  if (clonefile(from.c_str(), to.c_str(), CLONE_NOFOLLOW) == 0) {
    stats.shared++;
    return;
  }
#endif
  struct stat info{};
  if (lstat(from.c_str(), &info) != 0 || mkdir(to.c_str(), info.st_mode & 0777) != 0) return;
  DIR *dir = opendir(from.c_str());
  if (dir == nullptr) return;
  while (dirent *entry = readdir(dir)) {
    sv name = entry->d_name;
    if (name == "." || name == "..") continue;
    std::string a = cat({from, "/", name}), b = cat({to, "/", name});
    if (lstat(a.c_str(), &info) != 0) continue;
    if (S_ISDIR(info.st_mode)) {
      clone_folder(a, b, stats);
    } else if (S_ISLNK(info.st_mode)) {
      std::string target(4096, 0);
      ssize_t size = readlink(a.c_str(), target.data(), target.size());
      if (size > 0) stats.files += symlink(target.substr(0, static_cast<size_t>(size)).c_str(), b.c_str()) == 0;
    } else if (S_ISREG(info.st_mode)) {
      bool shared = false;
      if (clone_file(a, b, info.st_mode & 0777, &shared)) stats.files++, stats.shared += shared;
    }
  }
  closedir(dir);
}

bool is_dependencies(sv name) { return name == "node_modules" || name == ".venv" || name == "venv" || name == "vendor"; }

std::string read_line(const std::string &path) {
  auto text = read_file(path, 4096);
  return text ? std::string(trim(*text)) : std::string();
}

}  // namespace

// A repository made by hand from a handful of small files: its objects are the original's, read
// through "alternates", its one branch starts at the same commit, and its index is a copy, so
// what the person had staged is staged here too. Nothing is written to the original.
void Workspace::give_git(const std::string &dest) const {
  std::string dot = cat({root_, "/.git"}), git_dir = dot;
  if (!is_dir(dot)) {  // a worktree or submodule keeps a pointer here instead
    std::string pointer = read_line(dot);
    if (!pointer.starts_with("gitdir: ")) return;
    git_dir = pointer.substr(8);
    if (!git_dir.starts_with('/')) git_dir = cat({root_, "/", git_dir});
  }
  std::string common = git_dir;
  if (std::string other = read_line(cat({git_dir, "/commondir"})); !other.empty())
    common = other.starts_with('/') ? other : cat({git_dir, "/", other});
  auto config = read_file(cat({common, "/config"}), 1u << 20);
  // An unusual storage format is not something to imitate by hand.
  if (!config || lower(*config).find("[extensions]") != std::string::npos) return;
  std::string commit = read_line(cat({git_dir, "/HEAD"}));
  if (commit.starts_with("ref: ")) {
    std::string ref = commit.substr(5);
    commit = read_line(cat({common, "/", ref}));
    if (commit.empty()) {
      auto packed = read_file(cat({common, "/packed-refs"}));
      sv rest = packed ? sv(*packed) : sv(), line;
      while (next_line(rest, line)) {
        if (line.size() > 41 && line.substr(41) == ref) commit = line.substr(0, 40);
      }
    }
  }
  if (commit.size() != 40) return;
  std::string git = cat({dest, "/.git"});
  for (sv folder : {sv("/objects/info"), sv("/refs/heads")}) {
    if (!make_dirs(cat({git, folder}), 0755)) return;
  }
  auto put = [&](sv name, const std::string &text) {
    Fd fd(::open(cat({git, name}).c_str(), O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0644));
    return fd && write_all(fd.get(), text);
  };
  std::string alternates = cat({common, "/objects\n"});
  if (auto more = read_file(cat({common, "/objects/info/alternates"}), 1u << 16)) {
    sv rest = *more, line;
    while (next_line(rest, line)) {
      if (line.starts_with('/')) alternates += cat({line, "\n"});
    }
  }
  bool shared = false;
  (void)clone_file(cat({git_dir, "/index"}), cat({git, "/index"}), 0644, &shared);
  put("/objects/info/alternates", alternates);
  put("/refs/heads/solo", commit + "\n");
  put("/config", "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tfilemode = true\n");
  put("/HEAD", "ref: refs/heads/solo\n");  // last: before it exists git sees no repository
}

Result<CloneStats> Workspace::clone(const Tree &tree, const std::string &dest, bool link_dependencies) const {
  if (exists(dest)) return fail("exists", {dest, " already exists"});
  SOLO_CHECK(make_dirs(dest));
  std::string last;
  for (const Entry &entry : tree.entries) {
    std::string folder(dir_name(entry.path));
    if (folder == last || folder == ".") continue;
    SOLO_CHECK(make_dirs(cat({dest, "/", folder}), 0755));
    last = std::move(folder);
  }
  std::atomic<u64> bytes{0}, shared{0};
  std::atomic<size_t> next{0};
  std::atomic<int> failed{0};
  auto work = [&] {
    for (size_t i; failed == 0 && (i = next.fetch_add(1)) < tree.entries.size();) {
      const Entry &entry = tree.entries[i];
      std::string to = cat({dest, "/", entry.path});
      if (entry.kind == 'l') {
        auto target = content(entry);
        if (!target || symlink(target->c_str(), to.c_str()) != 0) failed = target ? errno : EIO;
        continue;
      }
      bool one = false;
      if (!clone_file(object_path(entry.hash), to, entry.mode, &one)) failed = errno != 0 ? errno : EIO;
      bytes += entry.size;
      shared += one;
    }
  };
  std::vector<std::thread> threads;
  size_t workers = std::min<size_t>(static_cast<size_t>(std::min(cpu_count(), 4)), tree.entries.size() / 64 + 1);
  for (size_t i = 1; i < workers; i++) threads.emplace_back(work);
  work();
  for (std::thread &thread : threads) thread.join();
  if (failed != 0) {
    remove_tree(dest);
    return sys_error("cannot copy the project", failed);
  }
  CloneStats stats{tree.entries.size(), bytes, shared, 0};
  bool cheap = !tree.unknown.empty() && can_share_blocks(store_, dest);
  for (const std::string &path : tree.unknown) {
    if (!path.ends_with('/')) continue;
    std::string bare = path.substr(0, path.size() - 1);
    std::string from = cat({root_, "/", bare}), to = cat({dest, "/", bare});
    if (exists(cat({from, "/.git"})) || !is_dir(from)) continue;  // a repository of its own
    if (!cheap && (!link_dependencies || !is_dependencies(base_name(bare)))) continue;
    SOLO_CHECK(make_dirs(std::string(dir_name(to)), 0755));
    if (cheap) {
      clone_folder(from, to, stats);
    } else {
      stats.linked += symlink(from.c_str(), to.c_str()) == 0;
    }
  }
  if (exists(cat({root_, "/.git"}))) give_git(dest);
  return stats;
}

}  // namespace solo
