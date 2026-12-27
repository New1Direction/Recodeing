#include "snapshot_internal.hpp"

#include <dirent.h>
#include <fcntl.h>
#include <sys/stat.h>
#ifdef __APPLE__
#include <sys/attr.h>
#endif
#include <unistd.h>

#include <algorithm>
#include <atomic>
#include <cerrno>
#include <cstring>
#include <map>
#include <thread>

#include "json.hpp"
#include "loop.hpp"
#include "proc.hpp"
#include "recode_engine.h"
#include "recode_native.h"
extern "C" {
#include "sha256.h"
}


namespace solo {

namespace {

constexpr size_t kMaxFiles = 200000;
constexpr size_t kReadWhole = 1u << 20;  // up to here a file is hashed before it is stored

// Runs git and returns its stdout. For the worker threads, so it blocks.
Result<std::string> git(const std::string &folder, std::vector<const char *> args, std::vector<std::string> *closed) {
  // This git runs outside the sandbox, and a command in the sandbox can write .git/config. The one
  // setting there that makes listing files run a program is overruled, and there is nothing in the
  // environment worth taking either.
  args.insert(args.begin(), {"git", "-c", "core.fsmonitor=false", "-C", folder.c_str()});
  args.push_back(nullptr);
  std::vector<std::string> env_text = command_env();
  // Never take a lock just to refresh the person's index. Messages in English, to be read below.
  env_text.emplace_back("GIT_OPTIONAL_LOCKS=0");
  std::erase_if(env_text, [](const std::string &entry) { return entry.starts_with("LC_ALL=") || entry.starts_with("LANG="); });
  env_text.emplace_back("LC_ALL=C");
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
  std::string warnings;
  while (rcn_proc_pump(proc, -1, buffer.data(), buffer.size(), &event) == RCN_OK && event.kind != RCN_EV_EXIT) {
    sv bytes(reinterpret_cast<char *>(buffer.data()), event.len);
    if (event.kind == RCN_EV_STDOUT) out += bytes;
    if (event.kind == RCN_EV_STDERR && warnings.size() < (1u << 20)) warnings += bytes;
  }
  // A folder git may not read is left out of its list with only a warning. It is not empty for that.
  sv rest = warnings, line;
  while (next_line(rest, line)) {
    constexpr sv kClosed = "could not open directory '";
    size_t from = line.find(kClosed);
    size_t to = line.rfind('\'');
    if (from == sv::npos || to <= from + kClosed.size()) continue;
    std::string path(line.substr(from + kClosed.size(), to - from - kClosed.size()));
    if (!path.ends_with('/')) path += '/';
    if (closed != nullptr) closed->push_back(std::move(path));
  }
  rcn_exit_info info{};
  bool good = rcn_proc_exit_info(proc, &info) == RCN_OK && info.exited != 0 && info.exit_code == 0;
  rcn_proc_free(proc);
  if (!good) return fail("git_failed", {"git ", args[5], " failed"});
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
      ignored = git(root_, {"ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"}, nullptr);
    });
    std::vector<std::string> closed;
    Result<std::string> listed = git(root_, {"ls-files", "-z", "--cached", "--others", "--exclude-standard"}, &closed);
    other.join();
    if (listed && ignored) {
      split_nul(*listed, paths);
      split_nul(*ignored, unknown);
      unknown.insert(unknown.end(), closed.begin(), closed.end());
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

std::string Workspace::name_on_disk(const std::string &path) const {
#ifdef __APPLE__
  attrlist want{};
  want.bitmapcount = ATTR_BIT_MAP_COUNT;
  want.commonattr = ATTR_CMN_FULLPATH;
  struct {
    u32 size;
    attrreference_t at;
    char text[4096];
  } got;
  if (getattrlist(cat({root_, "/", path}).c_str(), &want, &got, sizeof got, FSOPT_NOFOLLOW) != 0 || got.at.attr_length == 0) return path;
  sv whole = reinterpret_cast<char *>(&got.at) + got.at.attr_dataoffset;
  if (whole.size() != root_.size() + 1 + path.size()) return path;
  sv name = whole.substr(root_.size() + 1);
  if (same_but_case(name, path)) return std::string(name);
#endif
  return path;
}

Result<std::vector<std::string>> Workspace::files() const {
  std::vector<std::string> paths, unknown;
  SOLO_CHECK(list_paths(paths, unknown));
  std::sort(paths.begin(), paths.end());
  paths.erase(std::unique(paths.begin(), paths.end()), paths.end());
  std::string folder = "/";
  bool linked = false;
  std::erase_if(paths, [&](const std::string &path) {
    if (sv parent = dir_name(path); parent != folder) {
      folder = parent;
      linked = parent_is_link(root_, path);
    }
    return linked || path.ends_with('/') || path.starts_with(kTemp);
  });
  return paths;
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
constexpr char kIndexMagic[8] = {'s', 'o', 'l', 'o', 'i', 'd', 'x', '2'};
// The tree these files made, and a hash of what was unknown then. In the same file as the rest, so
// that a crash cannot leave the one without the other.
constexpr size_t kTreeNote = 26 + 64;
struct IndexRow {
  i64 mtime, ctime;
  u64 inode, size;
  u32 mode, path_size;
  u8 hash[32];
  char kind;
  char pad[7];
};
}  // namespace

std::vector<Workspace::Cached> Workspace::load_index(u64 &written, std::string &last) const {
  std::vector<Cached> out;
  auto file = read_file(index_);
  written = 0;
  constexpr size_t kHeader = 16 + kTreeNote;
  if (!file || file->size() < kHeader || memcmp(file->data(), kIndexMagic, 8) != 0) return out;
  memcpy(&written, file->data() + 8, 8);
  last = file->substr(16, kTreeNote);
  sv rest = sv(*file).substr(kHeader);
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

void Workspace::save_index(const std::vector<Cached> &entries, u64 started, sv note) const {
  std::string text(kIndexMagic, 8);
  text.append(reinterpret_cast<const char *>(&started), 8);
  text.append(note);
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

// Whether a file is there with this size. An object cut short by a power failure is not, and is
// then written again.
static bool has_size(const std::string &path, u64 size) {
  struct stat info{};
  return lstat(path.c_str(), &info) == 0 && S_ISREG(info.st_mode) && static_cast<u64>(info.st_size) == size;
}

// --- taking a snapshot ----------------------------------------------------------------------------

// Reads an open file into the store. The hash is that of the bytes stored, so a file that is
// being written meanwhile gives some state of itself, never a wrong label.
Status Workspace::store_file(int fd, u64 size, Hash &hash) const {
  auto keep = [&](const std::string &temp) -> Status {
    std::string path = object_path(hash);
    if (rename(temp.c_str(), path.c_str()) == 0) return ok();
    if (errno == ENOENT) mkdir(std::string(dir_name(path)).c_str(), 0700);
    if (rename(temp.c_str(), path.c_str()) == 0) return ok();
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
    if (has_size(object_path(hash), used)) return ok();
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

// Only the folders, each looked up once. A file that got a new name has a new time too, so it is read
// again, and its name with it.
void Workspace::use_names_on_disk(std::vector<std::string> &paths) const {
#ifdef __APPLE__
  if (pathconf(root_.c_str(), _PC_CASE_SENSITIVE) != 0) return;
  std::string folder = ".", name = folder;
  for (std::string &path : paths) {
    if (path.ends_with('/')) continue;
    if (sv parent = dir_name(path); parent != folder) {
      folder = parent;
      name = folder == "." ? folder : name_on_disk(folder);
    }
    if (name != folder) path = cat({name, sv(path).substr(folder.size())});
  }
#else
  (void)paths;
#endif
}

Result<Tree> Workspace::capture() {
  Lock lock(store_);
  std::vector<std::string> paths, unknown;
  SOLO_CHECK(list_paths(paths, unknown));
  use_names_on_disk(paths);
  std::sort(paths.begin(), paths.end());
  paths.erase(std::unique(paths.begin(), paths.end()), paths.end());
  u64 written = 0, started = wall_ms();
  std::string last;
  std::vector<Cached> old = load_index(written, last);

  std::vector<Cached> found(paths.size());
  std::vector<size_t> to_read;
  enum State : u8 { gone, known, skipped };
  std::vector<u8> state(paths.size(), gone);
  std::vector<struct stat> infos(paths.size());
  std::vector<u8> there(paths.size());
  enum There : u8 { absent, present, closed };
  constexpr size_t kBatch = 256;
  in_parallel(paths.size() / kBatch + 1, [&](size_t batch) {
    // Neighbours mostly share a folder, so each folder is looked at about once.
    std::string folder = "/";
    bool linked = false;
    for (size_t i = batch * kBatch; i < std::min(paths.size(), (batch + 1) * kBatch); i++) {
      sv parent = dir_name(paths[i]);
      if (parent != folder) {
        folder = parent;
        linked = parent_is_link(root_, paths[i]);
      }
      // Behind a link there may be a file of that name, but it is not this project's.
      if (linked) continue;
      if (lstat(cat({root_, "/", paths[i]}).c_str(), &infos[i]) == 0) {
        there[i] = present;
      } else if (errno != ENOENT && errno != ENOTDIR) {
        there[i] = closed;  // it may well be there
      }
    }
  });
  size_t old_at = 0;
  for (size_t i = 0; i < paths.size(); i++) {
    Cached &now = found[i];
    now.entry.path = std::move(paths[i]);
    const std::string &path = now.entry.path;
    const struct stat &info = infos[i];
    if (path.starts_with(kTemp)) continue;
    if (!safe_path(path) && !path.ends_with('/')) {
      state[i] = skipped;
      continue;
    }
    if (there[i] == absent) continue;
    if (there[i] == closed) {
      state[i] = skipped;
      continue;
    }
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

  std::atomic<bool> failed{false}, renamed{false};
  std::vector<Error> errors(1);
  in_parallel(to_read.size(), [&](size_t n) {
    size_t i = to_read[n];
    Entry &entry = found[i].entry;
    std::string path = cat({root_, "/", entry.path});
    if (std::string name = name_on_disk(entry.path); name != entry.path) {
      entry.path = std::move(name);
      renamed = true;
    }
    if (entry.kind == 'l') {
      std::string target(4096, 0);
      ssize_t size = readlink(path.c_str(), target.data(), target.size());
      if (size < 0) return void(state[i] = gone);
      target.resize(static_cast<size_t>(size));
      entry.hash = hash_of(target);
      std::string object = object_path(entry.hash);
      mkdir(std::string(dir_name(object)).c_str(), 0700);
      if (!has_size(object, target.size())) (void)write_file_atomic(object, target);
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
  if (renamed) {  // which can also have made one name of two
    auto in_order = [](auto &list, auto path_of) {
      std::sort(list.begin(), list.end(), [&](const auto &a, const auto &b) { return path_of(a) < path_of(b); });
      list.erase(std::unique(list.begin(), list.end(), [&](const auto &a, const auto &b) { return path_of(a) == path_of(b); }), list.end());
    };
    in_order(tree.entries, [](const Entry &e) -> const std::string & { return e.path; });
    in_order(kept, [](const Cached &c) -> const std::string & { return c.entry.path; });
  }
  std::sort(tree.unknown.begin(), tree.unknown.end());
  tree.unknown.erase(std::unique(tree.unknown.begin(), tree.unknown.end()), tree.unknown.end());
  // When nothing was read again and nothing came or went, the tree is the one of last time. Its
  // name then only depends on what is unknown.
  std::string unknown_hash;
  {
    std::string joined;
    for (const std::string &path : tree.unknown) joined += cat({path, sv("\0", 1)});
    unknown_hash = sha256_hex(joined);
  }
  bool same = to_read.empty() && kept.size() == old.size();
  if (same && last.size() == kTreeNote && sv(last).substr(26) == unknown_hash && exists(cat({store_, "/trees/", sv(last).substr(0, 26)}))) {
    tree.id = last.substr(0, 26);
    utimensat(AT_FDCWD, cat({store_, "/trees/", tree.id}).c_str(), nullptr, 0);  // still in use, for prune()
    return tree;
  }
  SOLO_CHECK(write_tree(tree));
  save_index(kept, same ? written : started, cat({tree.id, unknown_hash}));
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
  if (has_size(path, text.size())) return utimensat(AT_FDCWD, path.c_str(), nullptr, 0), ok();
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

i64 Workspace::seen_at(const std::string &tree) const {
  struct stat info{};
  return lstat(cat({store_, "/trees/", tree}).c_str(), &info) == 0 ? mtime_ns(info) : 0;
}

Result<std::string> Workspace::content(const Entry &entry) const {
  auto data = read_file(object_path(entry.hash));
  if (!data || hash_of(*data) != entry.hash)
    return fail("bad_snapshot", {"the stored content of ", entry.path, " is missing or damaged"});
  return std::move(*data);
}

// --- comparing ------------------------------------------------------------------------------------

namespace {
bool looks_binary(sv data) { return data.substr(0, 8192).find('\0') != sv::npos; }
}  // namespace

std::vector<Change> Workspace::changes(const Tree &from, const Tree &to) const {
  std::vector<Change> out;
  each_difference(from, to, [&](const Entry *x, const Entry *y) {
    const std::string &path = x != nullptr ? x->path : y->path;
    // What was unknown and is seen now is not a change anybody made. The other way round it can be one.
    if (x == nullptr && from.is_unknown(path)) return;
    if (y == nullptr && to.is_unknown(path)) return out.push_back({path, 'U'});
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

Result<Tree> Workspace::changed_since(const Tree &from, const Tree &now, i64 time) const {
  Tree late;
  auto look_up = [&](const std::string &path, struct stat &info) { return lstat(cat({root_, "/", path}).c_str(), &info) == 0; };
  // A folder that is moved keeps the times of what is in it. It gets a new one itself, and so does the folder
  // it is moved into.
  std::map<std::string, bool> moved;
  auto has_moved = [&](const std::string &folder) {
    auto [it, fresh] = moved.try_emplace(folder, false);
    struct stat self{}, around{};
    if (fresh) it->second = !look_up(folder, self) || !look_up(std::string(dir_name(folder)), around) || (ctime_ns(self) > time && mtime_ns(around) > time);
    return it->second;
  };
  each_difference(from, now, [&](const Entry *, const Entry *y) {
    if (y == nullptr) return;  // putting back what is gone takes nothing from anybody
    struct stat info{};
    bool is_late = !look_up(y->path, info) || ctime_ns(info) > time;
    for (std::string folder(dir_name(y->path)); !is_late && folder != "."; folder = dir_name(folder)) is_late = has_moved(folder);
    if (is_late) late.entries.push_back(*y);
  });
  if (!late.entries.empty()) SOLO_CHECK(write_tree(late));
  return late;
}

std::string Workspace::diff(const Tree &from, const Tree &to, size_t limit, sv only_path) const {
  std::string out;
  each_difference(from, to, [&](const Entry *x, const Entry *y) {
    const std::string &path = x != nullptr ? x->path : y->path;
    if (out.size() > limit || (!only_path.empty() && path != only_path)) return;
    if (x == nullptr && from.is_unknown(path)) return;
    std::string shown = to_utf8(path);
    if (y == nullptr && to.is_unknown(path)) {
      out += cat({shown, " is no longer recorded: it is ignored now, too large, or cannot be read\n"});
      return;
    }
    auto old_text = x != nullptr ? content(*x) : Result<std::string>(std::string());
    auto new_text = y != nullptr ? content(*y) : Result<std::string>(std::string());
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

}  // namespace solo
