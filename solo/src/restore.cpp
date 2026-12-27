// Putting files back: the transaction, its repair after a crash, and the three ways to ask for it.
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

#include <algorithm>
#include <cerrno>
#include <functional>
#include <map>

#include "json.hpp"
#include "snapshot_internal.hpp"

extern "C" {
#include "sha256.h"
}

namespace solo {

int Workspace::crash_at = 0;

namespace {
void maybe_crash() {
  if (Workspace::crash_at != 0 && --Workspace::crash_at == 0) _exit(99);
}
}  // namespace

// The hash of an open file, read in pieces.
static bool hash_file(int fd, Hash &hash) {
  std::vector<char> buffer(65536);
  rcn_sha256_ctx sha;
  rcn_sha256_init(&sha);
  for (ssize_t got; (got = ::read(fd, buffer.data(), buffer.size())) != 0;) {
    if (got < 0 && errno == EINTR) continue;
    if (got < 0) return false;
    rcn_sha256_update(&sha, reinterpret_cast<const u8 *>(buffer.data()), static_cast<size_t>(got));
  }
  rcn_sha256_final(&sha, hash.data());
  return true;
}

Workspace::Now Workspace::look(const std::string &path) const {
  Now now;
  Fd folder = open_parent(root_, path, false);
  if (!folder) {
    // Nothing of ours is behind a link or below a file, but only "not there" means free to create.
    now.absent = errno == ENOENT || (errno == ENOTDIR && !parent_is_link(root_, path));
    return now;
  }
  std::string name(base_name(path));
  struct stat info{};
  if (fstatat(folder.get(), name.c_str(), &info, AT_SYMLINK_NOFOLLOW) != 0) {
    now.absent = errno == ENOENT;
    return now;
  }
  if (name_on_disk(path) != path) {
    now.misnamed = true;
    return now;
  }
  now.absent = S_ISDIR(info.st_mode);  // a folder in its place: the file itself is absent
  Entry entry;
  if (S_ISLNK(info.st_mode)) {
    std::string target(4096, 0);
    ssize_t size = readlinkat(folder.get(), name.c_str(), target.data(), target.size());
    if (size < 0) return now;
    entry.kind = 'l';
    entry.mode = 0777;
    entry.hash = hash_of(sv(target).substr(0, static_cast<size_t>(size)));
  } else if (S_ISREG(info.st_mode) && static_cast<u64>(info.st_size) <= kMaxFile) {
    Fd fd(openat(folder.get(), name.c_str(), O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC));
    if (!fd || !hash_file(fd.get(), entry.hash)) return now;
    entry.mode = info.st_mode & 0777;
  } else {
    return now;
  }
  now.entry = std::move(entry);
  return now;
}

bool Workspace::Now::is(const std::optional<Entry> &expected) const {
  return expected ? entry && entry->same(*expected) : absent || misnamed;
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
  return ok();
}

// When a folder was made (ns); 0 = there is no telling.
static i64 born_at(const std::string &folder) {
#ifdef __APPLE__
  struct stat info{};
  if (lstat(folder.c_str(), &info) == 0) return info.st_birthtimespec.tv_sec * 1000000000LL + info.st_birthtimespec.tv_nsec;
#else
  struct statx info{};
  if (statx(AT_FDCWD, folder.c_str(), AT_SYMLINK_NOFOLLOW, STATX_BTIME, &info) == 0 && (info.stx_mask & STATX_BTIME) != 0)
    return info.stx_btime.tv_sec * 1000000000LL + info.stx_btime.tv_nsec;
#endif
  return 0;
}

// Whether one of the files to be put back needs this folder gone: it takes the folder's place or that of one
// around it, or lies in a folder with the same name in another case.
static bool is_in_the_way(const std::string &folder, const std::vector<Op> &ops) {
  return std::any_of(ops.begin(), ops.end(), [&](const Op &op) {
    if (!op.to) return false;
    if (folder == op.path || folder.starts_with(op.path + "/")) return true;
    sv start = sv(op.path).substr(0, folder.size());
    return op.path.size() > folder.size() && op.path[folder.size()] == '/' && start != folder && same_but_case(start, folder);
  });
}

namespace {
// Waits until these files are on disk. For many of them one request for the whole file system is
// far cheaper than one each, and says the same.
void make_durable(const std::vector<std::string> &files) {
#ifdef __linux__
  if (files.size() > 32) {
    Fd fd(::open(files[0].c_str(), O_RDONLY | O_NOFOLLOW | O_CLOEXEC));
    if (!fd) fd = Fd(::open(std::string(dir_name(files[0])).c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC));
    if (fd && syncfs(fd.get()) == 0) return;
  }
#endif
  in_parallel(files.size(), [&](size_t i) {
    Fd fd(::open(files[i].c_str(), O_RDONLY | O_NOFOLLOW | O_CLOEXEC));
    if (fd) fsync(fd.get());
  });
}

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
  std::vector<const Entry *> needed;
  for (const Op &op : ops) {
    for (const std::optional<Entry> *side : {&op.from, &op.to}) {
      if (*side) needed.push_back(&**side);
    }
  }
  std::atomic<const Entry *> damaged{nullptr};
  std::vector<std::string> objects(needed.size());
  in_parallel(needed.size(), [&](size_t i) {
    objects[i] = object_path(needed[i]->hash);
    if (!content(*needed[i])) damaged = needed[i];
  });
  if (damaged != nullptr) return content(*damaged).error();
  if (!objects.empty()) make_durable(objects);
  std::string id = make_id("r");
  Out plan;
  plan.obj().kv("v", "solo-restore@v1").kv("id", id).kv("safety", safety).key("ops").arr();
  for (const Op &op : ops) {
    plan.obj().kv("path", to_hex(op.path));
    entry_json(plan, "from", op.from);
    entry_json(plan, "to", op.to);
    if (op.since != 0) plan.kv("since", op.since);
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
  std::vector<std::string> temps;
  for (const Op &op : ops) {
    if (op.to && op.to->kind == 'f') temps.push_back(temp_name(root_, op.path, id));
  }
  if (!temps.empty()) make_durable(temps);
  if (auto finished = finish_plan(true); !finished) return finished.error();
  return ok();
}

Result<bool> Workspace::recover() {
  if (!exists(journal_)) return false;
  Lock lock(store_);
  return finish_plan(false);
}

// The second half of every restore, whether the first half ran a moment ago or before a crash.
// Doing any step twice is harmless, and a file that is neither as the plan found it nor as the
// plan wants it is newer work than ours: it is left alone.
Result<bool> Workspace::finish_plan(bool fresh) {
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
    op.since = json["since"].integer();
    damaged |= !safe_path(op.path) || !entry_from(json["from"], op.path, op.from) || !entry_from(json["to"], op.path, op.to);
  });
  if (damaged) return fail("bad_restore_plan", {"an unfinished restore plan is damaged"});

  std::vector<std::string> folders{root_};
  Error full;  // the disk, that is: the one trouble that waiting can cure
  // Deletions come first, and folders they leave empty go with them, so that a file can take the
  // place of a folder and the other way round. What cannot be deleted or replaced - a read-only
  // folder, another owner - is left and reported as a conflict: a plan that waited for it would
  // hold up everything after it, and act long after anybody expects it to.
  for (const Op &op : ops) {
    if (op.to || !look(op.path).is(op.from)) continue;
    Fd folder = open_parent(root_, op.path, false);
    if (!folder || unlinkat(folder.get(), std::string(base_name(op.path)).c_str(), 0) != 0) continue;
    folders.emplace_back(dir_name(cat({root_, "/", op.path})));
    maybe_crash();
  }
  for (const Op &op : ops) {
    if (op.to || parent_is_link(root_, op.path)) continue;
    // One that was there before is kept, although it is empty again.
    for (std::string folder(dir_name(op.path)); folder != "."; folder = dir_name(folder)) {
      std::string place = cat({root_, "/", folder});
      if (!is_dir(place)) continue;  // an earlier run came this far
      if (op.since != 0 && born_at(place) <= op.since && !is_in_the_way(folder, ops)) break;
      if (rmdir(place.c_str()) != 0) break;
      maybe_crash();
    }
  }
  for (const Op &op : ops) {
    if (!op.to) continue;
    std::string temp = temp_name(root_, op.path, id);
    Now now = look(op.path);
    if (now.is(op.to) || !now.is(op.from) || now.misnamed) {
      unlink(temp.c_str());
      continue;
    }
    // A crash can have stopped the copying itself, so what an earlier run left is not trusted.
    if (!fresh) {
      if (Status staged = stage(op, temp); !staged) {
        unlink(temp.c_str());
        if (staged.error().code == "disk_full") full = staged.error();
        continue;
      }
    }
    Fd folder = open_parent(root_, op.path, true);
    if (!folder || renameat(AT_FDCWD, temp.c_str(), folder.get(), std::string(base_name(op.path)).c_str()) != 0) {
      unlink(temp.c_str());
      continue;
    }
    folders.emplace_back(dir_name(cat({root_, "/", op.path})));
    maybe_crash();
  }
  if (!full.code.empty()) return full;  // the plan stays, and is tried again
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
  i64 since = seen_at(target.id);
  each_difference(now, target, [&](const Entry *x, const Entry *y) {
    const std::string &path = x != nullptr ? x->path : y->path;
    if (only != nullptr && std::find(only->begin(), only->end(), path) == only->end()) return;
    if (y == nullptr && target.is_unknown(path)) return;  // it may have been there all along
    if (x == nullptr && now.is_unknown(path)) {
      Now there = look(path);
      if (there.is(*y)) return;
      if (!there.absent) return result.conflicts.push_back(path);  // there would be no copy of it
    }
    ops.push_back({path, x != nullptr ? std::optional(*x) : std::nullopt, y != nullptr ? std::optional(*y) : std::nullopt, since});
  });
  Lock lock(store_);
  SOLO_CHECK(run(ops, now.id, result));
  report(ops, [&](const Op &op) { return look(op.path).is(op.to); }, result);
  return result;
}

Result<Restored> Workspace::undo(const std::vector<TurnSpan> &turns) {
  SOLO_CHECK(recover());
  SOLO_TRY(now, capture());
  Restored result;
  struct State {
    std::optional<Entry> first, at;  // as it is, and with the turns so far taken back
    std::optional<Entry> oldest;     // before all of them
    i64 since = 0;
    bool stuck = false;
    bool has_no_copy = false;  // what is there is unknown to the snapshot just taken, so it is not written over
    bool is_dark = false;      // and cannot be read
  };
  std::map<std::string, State> files;
  auto same = [](const std::optional<Entry> &a, const std::optional<Entry> &b) { return a.has_value() == b.has_value() && (!a || a->same(*b)); };
  for (size_t i = turns.size(); i-- > 0;) {
    if (turns[i].before == turns[i].after) continue;
    SOLO_TRY(before, load(turns[i].before));
    SOLO_TRY(after, load(turns[i].after));
    auto unsure = turns[i].unsure.empty() ? Result<Tree>(Tree{}) : load(turns[i].unsure);
    if (!unsure) return unsure.error();
    i64 since = seen_at(before.id);
    each_difference(before, after, [&](const Entry *was, const Entry *became) {
      const std::string &path = was != nullptr ? was->path : became->path;
      if (was == nullptr && before.is_unknown(path)) return;
      auto [it, fresh] = files.try_emplace(path);
      State &state = it->second;
      if (fresh) {
        if (const Entry *current = now.find(path)) {
          state.first = *current;
        } else if (now.is_unknown(path)) {
          Now there = look(path);
          state.first = there.entry;
          state.has_no_copy = !there.absent && !there.misnamed;
          state.stuck = state.is_dark = state.has_no_copy && !there.entry;
        }
        state.at = state.first;
      }
      std::optional<Entry> x, y;
      if (was != nullptr) x = *was;
      if (became != nullptr) y = *became;
      state.oldest = x;
      state.since = since;
      if (unsure->find(path) != nullptr) state.stuck = true;
      // Undo a change only while it is the top one. A newer edit of the person's stays, with
      // everything under it. Where nobody knows what the turn left, only nothing can be written over.
      if (state.stuck || same(state.at, x)) return;
      bool ours = y || !after.is_unknown(path) ? same(state.at, y) : !state.at;
      if (ours) state.at = x;
      state.stuck = !ours;
    });
  }
  std::vector<Op> ops;
  for (auto &[path, state] : files) {
    if (!state.is_dark && same(state.first, state.oldest)) continue;  // as it is wanted already
    bool changes = !same(state.first, state.at);
    if (state.stuck || (state.has_no_copy && changes)) result.conflicts.push_back(path);
    if (changes && !state.has_no_copy) ops.push_back({path, state.first, state.at, state.since});
  }
  std::vector<std::string> stuck = result.conflicts;
  Lock lock(store_);
  result.conflicts.clear();
  SOLO_CHECK(run(ops, now.id, result));
  report(ops, [&](const Op &op) { return look(op.path).is(op.to); }, result);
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
  // Whether what has this path is there only until this change: a folder with nothing in it but what is
  // deleted by it, or a file that gets this name for one in another case.
  auto goes_away = [&](const std::string &path) {
    if (std::string other = name_on_disk(path); other != path) {
      const Entry *before = from.find(other), *current = now.find(other);
      return before != nullptr && current != nullptr && before->same(*current) && to.find(other) == nullptr;
    }
    if (!is_dir(cat({root_, "/", path}))) return false;
    std::string inside = path + "/";
    for (const std::string &unknown : now.unknown) {
      if (unknown.starts_with(inside)) return false;
    }
    for (const Entry &entry : now.entries) {
      if (!entry.path.starts_with(inside)) continue;
      const Entry *before = from.find(entry.path);
      if (before == nullptr || !before->same(entry) || to.find(entry.path) != nullptr) return false;
    }
    return true;
  };
  each_difference(from, to, [&](const Entry *x, const Entry *y) {
    const std::string &path = x != nullptr ? x->path : y->path;
    if ((x == nullptr && from.is_unknown(path)) || (y == nullptr && to.is_unknown(path))) return;
    const Entry *current = now.find(path);
    if (current == nullptr ? y == nullptr : y != nullptr && current->same(*y)) return;  // already so
    bool expected = current == nullptr ? x == nullptr && (!exists(cat({root_, "/", path})) || goes_away(path))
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
  report(ops, [&](const Op &op) { return look(op.path).is(op.to); }, result);
  return result;
}

}  // namespace solo
