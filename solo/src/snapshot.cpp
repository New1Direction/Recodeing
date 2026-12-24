#include "snapshot.hpp"

#include <dirent.h>
#include <fcntl.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>

#include <algorithm>
#include <atomic>
#include <cerrno>
#include <cstring>
#include <map>
#include <thread>

#include "json.hpp"
#include "loop.hpp"
#include "recode_engine.h"
#include "recode_native.h"
extern "C" {
#include "sha256.h"
}

extern char **environ;

namespace solo {

int Workspace::crash_at = 0;

namespace {

constexpr u64 kMaxFile = 64u << 20;     // larger files are unknown
constexpr size_t kMaxFiles = 200000;
constexpr sv kTemp = ".solo-restore-";    // names of files being put back
constexpr size_t kReadWhole = 1u << 20;  // up to here a file is hashed before it is stored

i64 stat_ns(const timespec &t) { return static_cast<i64>(t.tv_sec) * 1000000000 + t.tv_nsec; }
#ifdef __APPLE__
i64 mtime_ns(const struct stat &s) { return stat_ns(s.st_mtimespec); }
i64 ctime_ns(const struct stat &s) { return stat_ns(s.st_ctimespec); }
#else
i64 mtime_ns(const struct stat &s) { return stat_ns(s.st_mtim); }
i64 ctime_ns(const struct stat &s) { return stat_ns(s.st_ctim); }
#endif

Hash hash_of(sv data) {
  Hash hash;
  rcn_sha256(reinterpret_cast<const u8 *>(data.data()), data.size(), hash.data());
  return hash;
}

bool from_hex(sv text, Hash &hash) {
  if (text.size() != 64) return false;
  for (size_t i = 0; i < 32; i++) {
    int value = 0;
    for (char c : {text[2 * i], text[2 * i + 1]}) {
      int digit = c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 : -1;
      if (digit < 0) return false;
      value = value * 16 + digit;
    }
    hash[i] = static_cast<u8>(value);
  }
  return true;
}

// Runs git and returns its stdout. For the worker threads, so it blocks.
Result<std::string> git(const std::string &folder, std::vector<const char *> args) {
  args.insert(args.begin(), {"git", "-C", folder.c_str()});
  args.push_back(nullptr);
  // Set on top of the environment: never take a lock just to refresh the user's index, and never
  // look at a repository some variable names instead of this one.
  std::vector<std::string> env_text;
  for (char **entry = environ; *entry != nullptr; entry++) {
    if (!sv(*entry).starts_with("GIT_")) env_text.emplace_back(*entry);
  }
  env_text.emplace_back("GIT_OPTIONAL_LOCKS=0");
  std::vector<const char *> envp;
  for (const std::string &entry : env_text) envp.push_back(entry.c_str());
  envp.push_back(nullptr);
  rcn_spawn_opts opts{};
  opts.struct_size = sizeof opts;
  opts.argv = args.data();
  opts.envp = envp.data();
  opts.timeout_ms = 60000;
  opts.cap_head = opts.cap_tail = 1;
  rcn_proc *proc = nullptr;
  if (rcn_proc_spawn(&opts, &proc) != RCN_OK) return fail("no_git", {"git could not be started"});
  std::string out;
  std::vector<u8> buffer(65536);
  rcn_pump_event event{};
  while (rcn_proc_pump(proc, -1, buffer.data(), buffer.size(), &event) == RCN_OK && event.kind != RCN_EV_EXIT) {
    if (event.kind == RCN_EV_STDOUT) out.append(reinterpret_cast<char *>(buffer.data()), event.len);
  }
  rcn_exit_info info{};
  bool good = rcn_proc_exit_info(proc, &info) == RCN_OK && info.exited != 0 && info.exit_code == 0;
  rcn_proc_free(proc);
  if (!good) return fail("git_failed", {"git ", args[3], " failed"});
  return out;
}

void split_nul(sv text, std::vector<std::string> &out) {
  while (!text.empty()) {
    size_t end = text.find('\0');
    if (end != 0) out.emplace_back(text.substr(0, end));
    if (end == sv::npos) return;
    text.remove_prefix(end + 1);
  }
}

// Holds the store for one process at a time.
class Lock {
 public:
  explicit Lock(const std::string &store) : fd_(::open(cat({store, "/lock"}).c_str(), O_RDWR | O_CREAT | O_CLOEXEC, 0600)) {
    if (fd_) flock(fd_.get(), LOCK_EX);
  }

 private:
  Fd fd_;
};

void maybe_crash() {
  if (Workspace::crash_at != 0 && --Workspace::crash_at == 0) _exit(99);
}

// A name that nothing outside the project can be reached by.
bool safe_path(sv path) {
  if (path.empty() || path.front() == '/' || path.back() == '/') return false;
  for (size_t at = 0; at <= path.size();) {
    size_t end = std::min(path.find('/', at), path.size());
    sv part = path.substr(at, end - at);
    if (part.empty() || part == "." || part == ".." || part == ".git") return false;
    at = end + 1;
  }
  return path.find('\0') == sv::npos;
}

// Whether a folder on the way to `path` is a symlink: writing there would leave the project.
bool parent_is_link(const std::string &root, sv path) {
  for (size_t slash = path.find('/'); slash != sv::npos; slash = path.find('/', slash + 1)) {
    struct stat info{};
    if (lstat(cat({root, "/", path.substr(0, slash)}).c_str(), &info) != 0) return false;
    if (S_ISLNK(info.st_mode)) return true;
  }
  return false;
}

template <class Fn>
void in_parallel(size_t count, Fn fn) {
  size_t workers = std::min<size_t>(static_cast<size_t>(std::min(cpu_count(), 8)), count / 16 + 1);
  std::atomic<size_t> next{0};
  auto work = [&] {
    for (size_t i; (i = next.fetch_add(1)) < count;) fn(i);
  };
  std::vector<std::thread> threads;
  for (size_t i = 1; i < workers; i++) threads.emplace_back(work);
  work();
  for (std::thread &thread : threads) thread.join();
}

}  // namespace

std::string hash_hex(const Hash &hash) {
  char hex[65];
  rcn_hex(hash.data(), hash.size(), hex);
  return {hex, 64};
}

const Entry *Tree::find(sv path) const {
  auto at = std::lower_bound(entries.begin(), entries.end(), path, [](const Entry &e, sv p) { return e.path < p; });
  return at != entries.end() && at->path == path ? &*at : nullptr;
}

bool Tree::is_unknown(sv path) const {
  for (const std::string &skip : unknown) {
    if (path == skip || (skip.ends_with('/') && (path.starts_with(skip) || path == sv(skip).substr(0, skip.size() - 1))))
      return true;
  }
  return false;
}

// --- opening --------------------------------------------------------------------------------------

Result<Workspace> Workspace::open(const std::string &root, std::string store) {
  char *real = realpath(root.c_str(), nullptr);
  if (real == nullptr || !is_dir(real)) {
    free(real);
    return fail("no_workspace", {root, " is not a folder"});
  }
  Workspace out;
  out.root_ = real;
  free(real);
  std::string key = sha256_hex(out.root_).substr(0, 20);
  out.store_ = store.empty() ? cat({data_home(), "/snapshots/", key}) : std::move(store);
  if (sv(out.store_).starts_with(cat({out.root_, "/"})))
    return fail("bad_store", {"the snapshot store cannot be inside the project"});
  SOLO_CHECK(make_dirs(cat({out.store_, "/objects"})));
  SOLO_CHECK(make_dirs(cat({out.store_, "/trees"})));
  out.index_ = cat({out.store_, "/index-", key});
  out.journal_ = cat({out.store_, "/restore-", key, ".json"});
  return out;
}

std::string Workspace::object_path(const Hash &hash) const {
  std::string hex = hash_hex(hash);
  return cat({store_, "/objects/", sv(hex).substr(0, 2), "/", sv(hex).substr(2)});
}

// --- finding files --------------------------------------------------------------------------------

namespace {
// Without git there are no ignore rules, so only what is certainly not source is left out: version
// control, installed packages, and folders that call themselves caches.
bool skipped_folder(const std::string &folder, sv name) {
  if (name == ".git" || name == ".hg" || name == ".svn" || name == "node_modules" || name == ".venv" ||
      name == "__pycache__")
    return true;
  return exists(cat({folder, "/CACHEDIR.TAG"}));
}

bool walk(const std::string &root, const std::string &relative, int depth, std::vector<std::string> &paths,
          std::vector<std::string> &unknown) {
  std::string folder = relative.empty() ? root : cat({root, "/", relative});
  DIR *dir = opendir(folder.c_str());
  if (dir == nullptr || depth > 64) {
    if (dir != nullptr) closedir(dir);
    unknown.push_back(cat({relative, "/"}));
    return true;
  }
  std::vector<std::string> folders;
  while (dirent *entry = readdir(dir)) {
    sv name = entry->d_name;
    if (name == "." || name == "..") continue;
    std::string path = relative.empty() ? std::string(name) : cat({relative, "/", name});
    bool folder_entry = entry->d_type == DT_DIR;
    if (entry->d_type == DT_UNKNOWN) {
      struct stat info{};
      folder_entry = lstat(cat({root, "/", path}).c_str(), &info) == 0 && S_ISDIR(info.st_mode);
    }
    if (!folder_entry) {
      paths.push_back(std::move(path));
    } else if (skipped_folder(cat({root, "/", path}), name)) {
      if (name != ".git") unknown.push_back(cat({path, "/"}));
    } else {
      folders.push_back(std::move(path));
    }
  }
  closedir(dir);
  if (paths.size() > kMaxFiles) return false;
  for (const std::string &path : folders) {
    if (!walk(root, path, depth + 1, paths, unknown)) return false;
  }
  return true;
}
}  // namespace

Status Workspace::list_paths(std::vector<std::string> &paths, std::vector<std::string> &unknown) const {
  bool in_git = false;
  for (std::string at = root_;; at = dir_name(at)) {
    if (exists(cat({at, "/.git"}))) in_git = true;
    if (in_git || at == "/") break;
  }
  if (in_git) {
    // Two questions at once: which files count, and which are being ignored.
    Result<std::string> ignored = std::string();
    std::thread other([&] {
      ignored = git(root_, {"ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"});
    });
    Result<std::string> listed = git(root_, {"ls-files", "-z", "--cached", "--others", "--exclude-standard"});
    other.join();
    if (listed && ignored) {
      split_nul(*listed, paths);
      split_nul(*ignored, unknown);
      if (paths.size() > kMaxFiles) return fail("too_many_files", {"more than ", unum(kMaxFiles), " files"});
      return ok();
    }
    // A repository git cannot read (no git, not ours) is still a folder of files.
    paths.clear();
    unknown.clear();
  }
  if (!walk(root_, "", 0, paths, unknown))
    return fail("too_many_files", {"more than ", unum(kMaxFiles), " files; open a smaller folder"});
  return ok();
}

// --- the stat cache -------------------------------------------------------------------------------

// What a file looked like when it was hashed. While all of this is unchanged so is the content,
// except in the moment around the reading itself; see `racy` below.
struct Workspace::Cached {
  Entry entry;
  i64 mtime = 0, ctime = 0;
  u64 inode = 0;
};

namespace {
constexpr char kIndexMagic[8] = {'s', 'o', 'l', 'o', 'i', 'd', 'x', '1'};
struct IndexRow {
  i64 mtime, ctime;
  u64 inode, size;
  u32 mode, path_size;
  u8 hash[32];
  char kind;
  char pad[7];
};
}  // namespace

std::vector<Workspace::Cached> Workspace::load_index(u64 &written) const {
  std::vector<Cached> out;
  auto file = read_file(index_);
  written = 0;
  if (!file || file->size() < 16 || memcmp(file->data(), kIndexMagic, 8) != 0) return out;
  memcpy(&written, file->data() + 8, 8);
  sv rest = sv(*file).substr(16);
  while (rest.size() >= sizeof(IndexRow)) {
    IndexRow row;
    memcpy(&row, rest.data(), sizeof row);
    rest.remove_prefix(sizeof row);
    if (row.path_size > rest.size()) return {};
    Cached &cached = out.emplace_back();
    cached.entry.path = rest.substr(0, row.path_size);
    cached.entry.kind = row.kind;
    cached.entry.mode = row.mode;
    cached.entry.size = row.size;
    memcpy(cached.entry.hash.data(), row.hash, 32);
    cached.mtime = row.mtime;
    cached.ctime = row.ctime;
    cached.inode = row.inode;
    rest.remove_prefix(row.path_size);
  }
  return out;
}

void Workspace::save_index(const std::vector<Cached> &entries, u64 started) const {
  std::string text(kIndexMagic, 8);
  text.append(reinterpret_cast<const char *>(&started), 8);
  for (const Cached &cached : entries) {
    IndexRow row{};
    row.mtime = cached.mtime;
    row.ctime = cached.ctime;
    row.inode = cached.inode;
    row.size = cached.entry.size;
    row.mode = cached.entry.mode;
    row.path_size = static_cast<u32>(cached.entry.path.size());
    memcpy(row.hash, cached.entry.hash.data(), 32);
    row.kind = cached.entry.kind;
    text.append(reinterpret_cast<const char *>(&row), sizeof row);
    text.append(cached.entry.path);
  }
  // Only a cache: written without waiting for the disk, and checked when read.
  std::string temp = cat({index_, ".", make_id("t")});
  Fd fd(::open(temp.c_str(), O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600));
  bool good = fd && write_all(fd.get(), text);
  if (!good || rename(temp.c_str(), index_.c_str()) != 0) unlink(temp.c_str());
}

// --- taking a snapshot ----------------------------------------------------------------------------

// Reads an open file into the store. The hash is that of the bytes stored, so a file that is
// being written meanwhile gives some state of itself, never a wrong label.
Status Workspace::store_file(int fd, u64 size, Hash &hash) const {
  auto keep = [&](const std::string &temp) -> Status {
    std::string path = object_path(hash);
    mkdir(std::string(dir_name(path)).c_str(), 0700);
    if (exists(path) || rename(temp.c_str(), path.c_str()) == 0) return unlink(temp.c_str()), ok();
    int err = errno;
    unlink(temp.c_str());
    return sys_error("cannot store a snapshot", err);
  };
  std::string buffer;
  std::string temp = cat({store_, "/objects/", make_id("t")});
  if (size <= kReadWhole) {
    buffer.resize(static_cast<size_t>(size) + 1);
    size_t used = 0;
    for (ssize_t got; (got = ::read(fd, buffer.data() + used, buffer.size() - used)) != 0;) {
      if (got < 0 && errno == EINTR) continue;
      if (got < 0) return sys_error("cannot read a file", errno);
      used += static_cast<size_t>(got);
      if (used == buffer.size()) buffer.resize(used * 2);
    }
    sv data = sv(buffer).substr(0, used);
    hash = hash_of(data);
    if (exists(object_path(hash))) return ok();
    Fd out(::open(temp.c_str(), O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600));
    if (!out || !write_all(out.get(), data)) {
      int err = errno;
      unlink(temp.c_str());
      return sys_error("cannot store a snapshot", err);
    }
    return keep(temp);
  }
  buffer.resize(1u << 18);
  Fd out(::open(temp.c_str(), O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600));
  if (!out) return sys_error("cannot store a snapshot", errno);
  rcn_sha256_ctx sha;
  rcn_sha256_init(&sha);
  for (ssize_t got; (got = ::read(fd, buffer.data(), buffer.size())) != 0;) {
    if (got < 0 && errno == EINTR) continue;
    sv part(buffer.data(), got < 0 ? 0 : static_cast<size_t>(got));
    if (got < 0 || !write_all(out.get(), part)) {
      int err = errno;
      unlink(temp.c_str());
      return sys_error("cannot store a snapshot", err);
    }
    rcn_sha256_update(&sha, reinterpret_cast<const u8 *>(part.data()), part.size());
  }
  rcn_sha256_final(&sha, hash.data());
  return keep(temp);
}

Result<Tree> Workspace::capture() {
  Lock lock(store_);
  std::vector<std::string> paths, unknown;
  SOLO_CHECK(list_paths(paths, unknown));
  std::sort(paths.begin(), paths.end());
  paths.erase(std::unique(paths.begin(), paths.end()), paths.end());
  u64 written = 0, started = wall_ms();
  std::vector<Cached> old = load_index(written);

  std::vector<Cached> found(paths.size());
  std::vector<size_t> to_read;
  enum State : u8 { gone, known, skipped };
  std::vector<u8> state(paths.size(), gone);
  size_t old_at = 0;
  for (size_t i = 0; i < paths.size(); i++) {
    Cached &now = found[i];
    now.entry.path = std::move(paths[i]);
    const std::string &path = now.entry.path;
    struct stat info{};
    if (path.starts_with(kTemp)) continue;
    if (!safe_path(path) && !path.ends_with('/')) {
      state[i] = skipped;
      continue;
    }
    if (lstat(cat({root_, "/", path}).c_str(), &info) != 0) continue;
    bool file = S_ISREG(info.st_mode), link = S_ISLNK(info.st_mode);
    if ((!file && !link) || static_cast<u64>(info.st_size) > kMaxFile) {
      state[i] = skipped;
      if (S_ISDIR(info.st_mode) && !path.ends_with('/')) now.entry.path += '/';
      continue;
    }
    now.entry.kind = file ? 'f' : 'l';
    now.entry.mode = file ? info.st_mode & 0777 : 0777;
    now.entry.size = static_cast<u64>(info.st_size);
    now.mtime = mtime_ns(info);
    now.ctime = ctime_ns(info);
    now.inode = static_cast<u64>(info.st_ino);
    state[i] = known;
    while (old_at < old.size() && old[old_at].entry.path < path) old_at++;
    const Cached *before = old_at < old.size() && old[old_at].entry.path == path ? &old[old_at] : nullptr;
    // A file changed within a clock tick of being hashed can look untouched. Anything stamped
    // that close to the last snapshot, or later, is read again.
    bool racy = before != nullptr && static_cast<u64>(std::max(now.mtime, now.ctime) / 1000000) + 50 >= written;
    if (before != nullptr && !racy && before->mtime == now.mtime && before->ctime == now.ctime &&
        before->inode == now.inode && before->entry.size == now.entry.size && before->entry.kind == now.entry.kind) {
      now.entry.hash = before->entry.hash;
    } else {
      to_read.push_back(i);
    }
  }

  std::atomic<bool> failed{false};
  std::vector<Error> errors(1);
  in_parallel(to_read.size(), [&](size_t n) {
    size_t i = to_read[n];
    Entry &entry = found[i].entry;
    std::string path = cat({root_, "/", entry.path});
    if (entry.kind == 'l') {
      std::string target(4096, 0);
      ssize_t size = readlink(path.c_str(), target.data(), target.size());
      if (size < 0) return void(state[i] = gone);
      target.resize(static_cast<size_t>(size));
      entry.hash = hash_of(target);
      std::string object = object_path(entry.hash);
      mkdir(std::string(dir_name(object)).c_str(), 0700);
      if (!exists(object)) (void)write_file_atomic(object, target);
      return;
    }
    Fd fd(::open(path.c_str(), O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC));
    if (!fd) {
      state[i] = errno == ENOENT ? gone : skipped;  // unreadable is unknown, not absent
      return;
    }
    Status stored = store_file(fd.get(), entry.size, entry.hash);
    if (!stored && !failed.exchange(true)) errors[0] = stored.error();
  });
  if (failed) return errors[0];

  Tree tree;
  tree.unknown = std::move(unknown);
  std::vector<Cached> kept;
  kept.reserve(found.size());
  for (size_t i = 0; i < found.size(); i++) {
    if (state[i] == skipped) tree.unknown.push_back(found[i].entry.path);
    if (state[i] != known) continue;
    tree.entries.push_back(found[i].entry);
    kept.push_back(std::move(found[i]));
  }
  std::sort(tree.unknown.begin(), tree.unknown.end());
  tree.unknown.erase(std::unique(tree.unknown.begin(), tree.unknown.end()), tree.unknown.end());
  SOLO_CHECK(write_tree(tree));
  if (!to_read.empty() || kept.size() != old.size()) save_index(kept, started);
  return tree;
}

// A tree is text: one record per file, ended by a NUL because a path may hold anything else.
Status Workspace::write_tree(Tree &tree) const {
  std::string text = "solo-tree@v1";
  text += '\0';
  for (const Entry &e : tree.entries) {
    char mode[8];
    snprintf(mode, sizeof mode, "%03o", e.mode);
    text += cat({sv(&e.kind, 1), " ", mode, " ", hash_hex(e.hash), " ", unum(e.size), " ", e.path, sv("\0", 1)});
  }
  for (const std::string &path : tree.unknown) text += cat({"? ", path, sv("\0", 1)});
  tree.id = "s_" + sha256_hex(text).substr(0, 24);
  std::string path = cat({store_, "/trees/", tree.id});
  if (exists(path)) return utimensat(AT_FDCWD, path.c_str(), nullptr, 0), ok();
  std::string temp = cat({store_, "/trees/.", make_id("t")});
  Fd fd(::open(temp.c_str(), O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600));
  if (!fd || !write_all(fd.get(), text) || rename(temp.c_str(), path.c_str()) != 0) {
    int err = errno;
    unlink(temp.c_str());
    return sys_error("cannot store a snapshot", err);
  }
  return ok();
}

Result<Tree> Workspace::load(sv id) const {
  if (id.size() != 26 || !id.starts_with("s_") || id.find('/') != sv::npos)
    return fail("no_snapshot", {"there is no snapshot ", id});
  auto text = read_file(cat({store_, "/trees/", id}));
  if (!text) return fail("no_snapshot", {"there is no snapshot ", id});
  Error damaged = fail("bad_snapshot", {"snapshot ", id, " is damaged"});
  if (sha256_hex(*text).substr(0, 24) != id.substr(2)) return damaged;
  Tree tree;
  tree.id = id;
  std::vector<std::string> records;
  split_nul(*text, records);
  for (size_t i = 1; i < records.size(); i++) {
    sv record = records[i];
    if (record.starts_with("? ")) {
      tree.unknown.emplace_back(record.substr(2));
      continue;
    }
    if (record.size() < 74) return damaged;
    Entry &entry = tree.entries.emplace_back();
    entry.kind = record[0];
    entry.mode = static_cast<u32>((record[2] - '0') * 64 + (record[3] - '0') * 8 + (record[4] - '0'));
    size_t space = record.find(' ', 71);
    if (space == sv::npos || !from_hex(record.substr(6, 64), entry.hash) ||
        !parse_u64(record.substr(71, space - 71), entry.size))
      return damaged;
    entry.path = record.substr(space + 1);
    if (!safe_path(entry.path)) return damaged;
  }
  return tree;
}

Result<std::string> Workspace::content(const Entry &entry) const {
  auto data = read_file(object_path(entry.hash));
  if (!data || hash_of(*data) != entry.hash)
    return fail("bad_snapshot", {"the stored content of ", entry.path, " is missing or damaged"});
  return std::move(*data);
}

// --- comparing ------------------------------------------------------------------------------------

namespace {
template <class Fn>
void each_difference(const Tree &from, const Tree &to, Fn fn) {
  size_t a = 0, b = 0;
  while (a < from.entries.size() || b < to.entries.size()) {
    const Entry *x = a < from.entries.size() ? &from.entries[a] : nullptr;
    const Entry *y = b < to.entries.size() ? &to.entries[b] : nullptr;
    int order = x == nullptr ? 1 : y == nullptr ? -1 : x->path.compare(y->path);
    if (order < 0) y = nullptr;
    if (order > 0) x = nullptr;
    a += x != nullptr;
    b += y != nullptr;
    if (x != nullptr && y != nullptr && x->same(*y)) continue;
    fn(x, y);
  }
}
bool looks_binary(sv data) { return data.substr(0, 8192).find('\0') != sv::npos; }
}  // namespace

std::vector<Change> Workspace::changes(const Tree &from, const Tree &to) const {
  std::vector<Change> out;
  each_difference(from, to, [&](const Entry *x, const Entry *y) {
    const std::string &path = x != nullptr ? x->path : y->path;
    // Seen on one side and unknown on the other is not a change anybody made.
    if ((x == nullptr && from.is_unknown(path)) || (y == nullptr && to.is_unknown(path))) return;
    Change change{path, x == nullptr ? 'A' : y == nullptr ? 'D' : 'M'};
    auto old_text = x != nullptr ? content(*x) : Result<std::string>(std::string());
    auto new_text = y != nullptr ? content(*y) : Result<std::string>(std::string());
    if (old_text && new_text) {
      change.binary = looks_binary(*old_text) || looks_binary(*new_text);
      rce_buf diff{};
      if (!change.binary && old_text->size() + new_text->size() < (16u << 20))
        rce_diff_unified(reinterpret_cast<const u8 *>(old_text->data()), old_text->size(),
                         reinterpret_cast<const u8 *>(new_text->data()), new_text->size(), "a", "b", 1, &diff,
                         &change.added, &change.removed);
      rce_buf_free(&diff);
    }
    out.push_back(std::move(change));
  });
  return out;
}

std::string Workspace::diff(const Tree &from, const Tree &to, size_t limit, sv only_path) const {
  std::string out;
  each_difference(from, to, [&](const Entry *x, const Entry *y) {
    const std::string &path = x != nullptr ? x->path : y->path;
    if (out.size() > limit || (!only_path.empty() && path != only_path)) return;
    if ((x == nullptr && from.is_unknown(path)) || (y == nullptr && to.is_unknown(path))) return;
    auto old_text = x != nullptr ? content(*x) : Result<std::string>(std::string());
    auto new_text = y != nullptr ? content(*y) : Result<std::string>(std::string());
    std::string shown = to_utf8(path);
    if (!old_text || !new_text || looks_binary(*old_text) || looks_binary(*new_text) ||
        old_text->size() + new_text->size() > (16u << 20)) {
      out += cat({"Binary or large file ", shown, y == nullptr ? " deleted\n" : x == nullptr ? " added\n" : " changed\n"});
      return;
    }
    if (x != nullptr && y != nullptr && x->hash == y->hash) {
      out += cat({"Mode of ", shown, " changed\n"});
      return;
    }
    rce_buf diff{};
    std::string a = x != nullptr ? "a/" + shown : "/dev/null", b = y != nullptr ? "b/" + shown : "/dev/null";
    if (rce_diff_unified(reinterpret_cast<const u8 *>(old_text->data()), old_text->size(),
                         reinterpret_cast<const u8 *>(new_text->data()), new_text->size(), a.c_str(), b.c_str(), 3, &diff,
                         nullptr, nullptr) == RCE_OK)
      out += to_utf8(sv(reinterpret_cast<char *>(diff.ptr), diff.len));
    rce_buf_free(&diff);
  });
  if (out.size() > limit) {
    size_t cut = out.rfind('\n', limit);
    out.resize(cut == std::string::npos ? 0 : cut + 1);
    out += "[diff cut here; ask for one path to see the rest]\n";
  }
  return out;
}

Result<u64> Workspace::prune(size_t keep) {
  Lock lock(store_);
  std::vector<std::pair<i64, std::string>> trees;
  for (std::string &name : list_dir(cat({store_, "/trees"}))) {
    struct stat info{};
    if (lstat(cat({store_, "/trees/", name}).c_str(), &info) == 0) trees.emplace_back(mtime_ns(info), std::move(name));
  }
  std::sort(trees.rbegin(), trees.rend());
  std::vector<std::string> used;
  for (size_t i = 0; i < trees.size(); i++) {
    if (i >= keep) {
      unlink(cat({store_, "/trees/", trees[i].second}).c_str());
      continue;
    }
    auto tree = load(trees[i].second);
    if (!tree) continue;
    for (const Entry &entry : tree->entries) used.push_back(object_path(entry.hash));
  }
  std::sort(used.begin(), used.end());
  u64 freed = 0;
  i64 recent = static_cast<i64>(wall_ms() - 3600000) * 1000000;  // may belong to a tree not written yet
  for (const std::string &shard : list_dir(cat({store_, "/objects"}))) {
    for (const std::string &name : list_dir(cat({store_, "/objects/", shard}))) {
      std::string path = cat({store_, "/objects/", shard, "/", name});
      struct stat info{};
      if (std::binary_search(used.begin(), used.end(), path) || lstat(path.c_str(), &info) != 0) continue;
      if (ctime_ns(info) < recent && unlink(path.c_str()) == 0) freed += static_cast<u64>(info.st_size);
    }
  }
  return freed;
}

// --- putting files back ---------------------------------------------------------------------------

bool Workspace::is_now(const std::string &path, const std::optional<Entry> &expected) const {
  std::string full = cat({root_, "/", path});
  struct stat info{};
  if (lstat(full.c_str(), &info) != 0) return !expected && (errno == ENOENT || errno == ENOTDIR);
  if (!expected) return S_ISDIR(info.st_mode);  // a folder in its place: the file itself is absent
  if (expected->kind == 'l') {
    std::string target(4096, 0);
    ssize_t size = S_ISLNK(info.st_mode) ? readlink(full.c_str(), target.data(), target.size()) : -1;
    return size >= 0 && hash_of(sv(target).substr(0, static_cast<size_t>(size))) == expected->hash;
  }
  if (!S_ISREG(info.st_mode) || (info.st_mode & 0777) != expected->mode ||
      static_cast<u64>(info.st_size) != expected->size)
    return false;
  auto data = read_file(full, kMaxFile);
  return data && hash_of(*data) == expected->hash;
}

Status Workspace::stage(const Op &op, const std::string &temp) const {
  std::string object = object_path(op.to->hash);
  unlink(temp.c_str());
  if (op.to->kind == 'l') {
    SOLO_TRY(target, content(*op.to));
    if (symlink(target.c_str(), temp.c_str()) != 0) return sys_error(cat({"cannot restore ", op.path}), errno);
    return ok();
  }
  bool shared = false;
  if (!clone_file(object, temp, op.to->mode, &shared)) return sys_error(cat({"cannot restore ", op.path}), errno);
  Fd fd(::open(temp.c_str(), O_RDONLY | O_CLOEXEC));
  if (fd) fsync(fd.get());
  return ok();
}

namespace {
void entry_json(Out &out, sv key, const std::optional<Entry> &entry) {
  if (!entry) return void(out.key(key).null());
  out.key(key).obj().kv("kind", sv(&entry->kind, 1)).kv("mode", entry->mode).kv("size", entry->size);
  out.kv("hash", hash_hex(entry->hash)).end();
}
bool entry_from(Json json, const std::string &path, std::optional<Entry> &out) {
  if (json.is_null()) return true;
  Entry entry;
  entry.path = path;
  entry.kind = json["kind"].is("l") ? 'l' : 'f';
  entry.mode = static_cast<u32>(json["mode"].integer());
  entry.size = static_cast<u64>(json["size"].integer());
  if (!from_hex(json["hash"].str(), entry.hash)) return false;
  out = std::move(entry);
  return true;
}
// Paths may hold bytes that are not UTF-8, which JSON cannot carry; the plan keeps them in hex.
std::string to_hex(sv bytes) {
  std::string out(bytes.size() * 2 + 1, 0);
  rcn_hex(reinterpret_cast<const u8 *>(bytes.data()), bytes.size(), out.data());
  out.pop_back();
  return out;
}
std::string from_hex_text(sv text) {
  std::string out;
  for (size_t i = 0; i + 1 < text.size(); i += 2) {
    auto digit = [](char c) { return c <= '9' ? c - '0' : c - 'a' + 10; };
    out += static_cast<char>(digit(text[i]) * 16 + digit(text[i + 1]));
  }
  return out;
}
// In the project's top folder, not beside the target: that is the same file system, and the
// target's own folder may not exist until something in its place has been deleted.
std::string temp_name(const std::string &root, const std::string &path, sv id) {
  return cat({root, "/", kTemp, id, "-", sha256_hex(path).substr(0, 16)});
}
}  // namespace

Status Workspace::run(std::vector<Op> ops, const std::string &safety, Restored &result) {
  result.safety = safety;
  if (ops.empty()) return ok();
  // Everything that can go wrong with the contents goes wrong here, before anything is touched.
  // The state being left is made durable too: it is what a second thought goes back to.
  for (const Op &op : ops) {
    for (const std::optional<Entry> *side : {&op.from, &op.to}) {
      if (!*side) continue;
      SOLO_TRY(data, content(**side));
      (void)data;
      Fd fd(::open(object_path((*side)->hash).c_str(), O_RDONLY | O_CLOEXEC));
      if (fd) fsync(fd.get());
    }
  }
  std::string id = make_id("r");
  Out plan;
  plan.obj().kv("v", "solo-restore@v1").kv("id", id).kv("safety", safety).key("ops").arr();
  for (const Op &op : ops) {
    plan.obj().kv("path", to_hex(op.path));
    entry_json(plan, "from", op.from);
    entry_json(plan, "to", op.to);
    plan.end();
  }
  plan.end().end();
  maybe_crash();
  SOLO_CHECK(write_file_atomic(journal_, plan.text()));
  maybe_crash();
  for (const Op &op : ops) {
    if (!op.to) continue;
    if (Status staged = stage(op, temp_name(root_, op.path, id)); !staged) {
      // Nothing has been replaced yet, so stepping back is only tidying up.
      for (const Op &each : ops) unlink(temp_name(root_, each.path, id).c_str());
      unlink(journal_.c_str());
      return staged;
    }
    maybe_crash();
  }
  if (auto finished = finish_plan(); !finished) return finished.error();
  return ok();
}

Result<bool> Workspace::recover() {
  if (!exists(journal_)) return false;
  Lock lock(store_);
  return finish_plan();
}

// The second half of every restore, whether the first half ran a moment ago or before a crash.
// Doing any step twice is harmless, and a file that is neither as the plan found it nor as the
// plan wants it is newer work than ours: it is left alone.
Result<bool> Workspace::finish_plan() {
  if (!exists(journal_)) return false;
  auto text = read_file(journal_);
  if (!text) return text.error();
  auto plan = json_parse(*text);
  if (!plan || !(*plan)["v"].is("solo-restore@v1")) {
    // It is written in one step, so this is not our half-finished file. Keep it for a person.
    rename(journal_.c_str(), cat({journal_, ".unreadable"}).c_str());
    return fail("bad_restore_plan", {"an unfinished restore plan could not be read; it was set aside"});
  }
  std::string id = (*plan)["id"].str();
  std::vector<Op> ops;
  bool damaged = false;
  (*plan)["ops"].each([&](Json json) {
    Op &op = ops.emplace_back();
    op.path = from_hex_text(json["path"].str());
    damaged |= !safe_path(op.path) || !entry_from(json["from"], op.path, op.from) || !entry_from(json["to"], op.path, op.to);
  });
  if (damaged) return fail("bad_restore_plan", {"an unfinished restore plan is damaged"});

  std::vector<std::string> folders{root_};
  // Deletions come first, and folders they leave empty go with them, so that a file can take the
  // place of a folder and the other way round.
  for (const Op &op : ops) {
    if (op.to || parent_is_link(root_, op.path) || !is_now(op.path, op.from)) continue;
    std::string full = cat({root_, "/", op.path});
    if (unlink(full.c_str()) != 0 && errno != ENOENT) return sys_error(cat({"cannot delete ", op.path}), errno);
    folders.emplace_back(dir_name(full));
    maybe_crash();
  }
  for (const Op &op : ops) {
    if (op.to) continue;
    std::string folder(dir_name(cat({root_, "/", op.path})));
    while (folder.size() > root_.size() && rmdir(folder.c_str()) == 0) folder = dir_name(folder);
  }
  for (const Op &op : ops) {
    if (!op.to) continue;
    std::string full = cat({root_, "/", op.path}), temp = temp_name(root_, op.path, id);
    if (is_now(op.path, op.to) || parent_is_link(root_, op.path) || !is_now(op.path, op.from)) {
      unlink(temp.c_str());
      continue;
    }
    if (!exists(temp)) SOLO_CHECK(stage(op, temp));
    if (Status made = make_dirs(std::string(dir_name(full)), 0755);
        !made || rename(temp.c_str(), full.c_str()) != 0) {
      unlink(temp.c_str());  // something unknown is in the way; reported as a conflict
      continue;
    }
    folders.emplace_back(dir_name(full));
    maybe_crash();
  }
  std::sort(folders.begin(), folders.end());
  folders.erase(std::unique(folders.begin(), folders.end()), folders.end());
  for (const std::string &folder : folders) sync_dir(folder);
  maybe_crash();
  unlink(journal_.c_str());
  sync_dir(store_);
  return true;
}

// After run(): what really is there now decides what is reported.
static void report(const std::vector<Op> &ops, const std::function<bool(const Op &)> &reached, Restored &result) {
  for (const Op &op : ops) {
    if (std::find(result.conflicts.begin(), result.conflicts.end(), op.path) != result.conflicts.end()) continue;
    (!reached(op) ? result.conflicts : op.to ? result.written : result.deleted).push_back(op.path);
  }
}

Result<Restored> Workspace::restore(const Tree &target, const std::vector<std::string> *only) {
  SOLO_CHECK(recover());
  SOLO_TRY(now, capture());
  Restored result;
  std::vector<Op> ops;
  each_difference(now, target, [&](const Entry *x, const Entry *y) {
    const std::string &path = x != nullptr ? x->path : y->path;
    if (only != nullptr && std::find(only->begin(), only->end(), path) == only->end()) return;
    if (y == nullptr && target.is_unknown(path)) return;  // it may have been there all along
    if (x == nullptr && now.is_unknown(path) && exists(cat({root_, "/", path}))) {
      result.conflicts.push_back(path);
      return;
    }
    ops.push_back({path, x != nullptr ? std::optional(*x) : std::nullopt, y != nullptr ? std::optional(*y) : std::nullopt});
  });
  Lock lock(store_);
  SOLO_CHECK(run(ops, now.id, result));
  report(ops, [&](const Op &op) { return is_now(op.path, op.to); }, result);
  return result;
}

Result<Restored> Workspace::undo(const std::vector<TurnSpan> &turns) {
  SOLO_CHECK(recover());
  SOLO_TRY(now, capture());
  Restored result;
  struct State {
    std::optional<Entry> first, at;
    bool stuck = false;
  };
  std::map<std::string, State> files;
  auto same = [](const std::optional<Entry> &a, const Entry *b) {
    return a.has_value() == (b != nullptr) && (b == nullptr || a->same(*b));
  };
  for (size_t i = turns.size(); i-- > 0;) {
    if (turns[i].before == turns[i].after) continue;
    SOLO_TRY(before, load(turns[i].before));
    SOLO_TRY(after, load(turns[i].after));
    each_difference(before, after, [&](const Entry *x, const Entry *y) {
      const std::string &path = x != nullptr ? x->path : y->path;
      if ((x == nullptr && before.is_unknown(path)) || (y == nullptr && after.is_unknown(path))) return;
      auto [it, fresh] = files.try_emplace(path);
      State &state = it->second;
      if (fresh) {
        const Entry *current = now.find(path);
        if (current != nullptr) state.first = state.at = *current;
        if (current == nullptr && now.is_unknown(path)) state.stuck = true;
      }
      // Undo a change only while it is the top one. A newer edit of the person's stays, with
      // everything under it.
      if (state.stuck) return;
      if (!same(state.at, y)) return void(state.stuck = true);
      state.at = x != nullptr ? std::optional(*x) : std::nullopt;
    });
  }
  std::vector<Op> ops;
  for (auto &[path, state] : files) {
    if (state.stuck) result.conflicts.push_back(path);
    if (same(state.first, state.at ? &*state.at : nullptr)) continue;
    ops.push_back({path, state.first, state.at});
  }
  std::vector<std::string> stuck = result.conflicts;
  Lock lock(store_);
  result.conflicts.clear();
  SOLO_CHECK(run(ops, now.id, result));
  report(ops, [&](const Op &op) { return is_now(op.path, op.to); }, result);
  for (std::string &path : stuck) {
    if (std::find(result.conflicts.begin(), result.conflicts.end(), path) == result.conflicts.end())
      result.conflicts.push_back(std::move(path));
  }
  return result;
}

Result<Restored> Workspace::apply(const Tree &from, const Tree &to, bool all_or_nothing) {
  SOLO_CHECK(recover());
  SOLO_TRY(now, capture());
  Restored result;
  std::vector<Op> ops;
  each_difference(from, to, [&](const Entry *x, const Entry *y) {
    const std::string &path = x != nullptr ? x->path : y->path;
    if ((x == nullptr && from.is_unknown(path)) || (y == nullptr && to.is_unknown(path))) return;
    const Entry *current = now.find(path);
    if (current == nullptr ? y == nullptr : y != nullptr && current->same(*y)) return;  // already so
    bool expected = current == nullptr ? x == nullptr && !exists(cat({root_, "/", path}))
                                       : x != nullptr && current->same(*x);
    if (!expected) {
      result.conflicts.push_back(path);
      return;
    }
    ops.push_back({path, x != nullptr ? std::optional(*x) : std::nullopt, y != nullptr ? std::optional(*y) : std::nullopt});
  });
  if (all_or_nothing && !result.conflicts.empty()) {
    result.safety = now.id;
    return result;
  }
  Lock lock(store_);
  SOLO_CHECK(run(ops, now.id, result));
  report(ops, [&](const Op &op) { return is_now(op.path, op.to); }, result);
  return result;
}

}  // namespace solo
