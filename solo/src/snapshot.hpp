// Snapshots of a folder that can be taken often, compared, cloned and put back.
//
// A tree lists every file a snapshot holds, by content. The contents live once each in an object
// store outside the project, so ten snapshots of the same file cost one copy, and where the file
// system can share blocks (APFS, btrfs, XFS) not even that. Taking a snapshot never touches git's
// index, stash, branches or refs, and works without git.
//
// Two rules keep people's work safe:
//   1. What a snapshot did not record - ignored files, very large ones, nested repositories - is
//      listed as unknown. Unknown is never deleted and never overwritten: a file that was unknown
//      before a turn and visible after it is not "created by the turn".
//   2. Putting files back is a transaction. The present state is saved first; every new content is
//      checked and written beside its target; the plan is on disk before the first rename. After a
//      crash at any point, recover() finishes the plan. A file that is not what the plan expected
//      is somebody's newer work and is left alone.
//
// These functions block. The agent calls them through Loop::offload().
#pragma once

#include <array>

#include "base.hpp"

namespace solo {

using Hash = std::array<u8, 32>;
std::string hash_hex(const Hash &hash);

struct Entry {
  std::string path;  // relative, "/" between names
  char kind = 'f';   // f file, l symlink
  u32 mode = 0644;   // permission bits
  u64 size = 0;
  Hash hash{};       // of the content, or of the link's target
  bool same(const Entry &other) const { return kind == other.kind && mode == other.mode && hash == other.hash; }
};

struct Tree {
  std::string id;                    // the same content always has the same id
  std::vector<Entry> entries;        // by path
  std::vector<std::string> unknown;  // paths not recorded; one ending in "/" covers all below it
  const Entry *find(sv path) const;
  bool is_unknown(sv path) const;
};

struct Change {
  std::string path;
  char status = 'M';  // A, M, D
  u32 added = 0, removed = 0;
  bool binary = false;
};

// One file of a restore: what is there now and what should be.
struct Op {
  std::string path;
  std::optional<Entry> from, to;
};

struct Restored {
  std::string safety;                  // the snapshot of how things were just before
  std::vector<std::string> written;    // put back
  std::vector<std::string> deleted;
  std::vector<std::string> conflicts;  // left as they are, because someone else changed them
};

// How an agent's turn changed the folder.
struct TurnSpan {
  std::string before, after;
};

struct CloneStats {
  u64 files = 0, bytes = 0;
  u64 shared = 0;  // files whose blocks are shared with the original
  u64 linked = 0;  // folders of installed packages that are links to the original's
};

class Workspace {
 public:
  // `root` must be a folder. `store` is where objects and trees go; empty = under data_home().
  // Several workspaces can share one store: each has a stat cache of its own.
  static Result<Workspace> open(const std::string &root, std::string store = {});

  const std::string &root() const { return root_; }
  const std::string &store() const { return store_; }

  Result<Tree> capture();
  // The files a snapshot would look at, sorted; ignored ones are left out.
  Result<std::vector<std::string>> files() const;
  Result<Tree> load(sv id) const;
  Result<std::string> content(const Entry &entry) const;

  std::vector<Change> changes(const Tree &from, const Tree &to) const;
  // Unified diff, at most `limit` bytes of it.
  std::string diff(const Tree &from, const Tree &to, size_t limit, sv only_path = {}) const;

  // Makes the folder equal to `target`, except what is unknown. `only`: just these paths.
  Result<Restored> restore(const Tree &target, const std::vector<std::string> *only = nullptr);
  // Takes back what happened during the turns, newest first. Where a file is not as the turn left
  // it, somebody changed it since: it stays, and is reported. An edit made while a turn ran cannot
  // be told from the turn's own.
  Result<Restored> undo(const std::vector<TurnSpan> &turns);
  // Brings the changes between two trees into this folder; a file that is not as `from` has it
  // is a conflict. With `all_or_nothing` a conflict stops everything before it starts.
  Result<Restored> apply(const Tree &from, const Tree &to, bool all_or_nothing);

  // Finishes a restore that was cut short. Returns whether there was one.
  Result<bool> recover();

  // Creates `dest` with the files of `tree`, as a folder of its own: blocks are shared where the
  // file system can, contents copied where not, and never a hard link, since writing through one
  // would change every copy. In a git repository `dest` gets a repository of its own that
  // borrows the original's objects and leaves the original untouched. Folders that are unknown to
  // the tree are cloned too when that is free. Otherwise, with `link_dependencies`, installed
  // packages (node_modules, .venv, vendor) are linked. Only ask for that when commands run in the
  // sandbox: it is what keeps them from writing through the link into the original.
  Result<CloneStats> clone(const Tree &tree, const std::string &dest, bool link_dependencies) const;

  // Drops all but the newest `keep` trees and the objects only they used. Returns bytes freed.
  Result<u64> prune(size_t keep);

  // A test hook: the process ends at the n-th step of a restore. 0 = never.
  static int crash_at;

 private:
  struct Cached;
  std::string object_path(const Hash &hash) const;
  Status list_paths(std::vector<std::string> &paths, std::vector<std::string> &unknown) const;
  Status store_file(int fd, u64 size, Hash &hash) const;
  std::vector<Cached> load_index(u64 &written, std::string &last) const;
  void save_index(const std::vector<Cached> &entries, u64 started, sv note) const;
  Status write_tree(Tree &tree) const;
  Status run(std::vector<Op> ops, const std::string &safety, Restored &result);
  // With the lock held. `fresh`: the files put beside the targets were made by this very call.
  Result<bool> finish_plan(bool fresh);
  Status stage(const Op &op, const std::string &temp) const;
  // What is at a path at this moment.
  struct Now {
    bool absent = false;
    std::optional<Entry> entry;  // neither: something that is not a file or cannot be read
    bool is(const std::optional<Entry> &expected) const;
  };
  Now look(const std::string &path) const;
  void give_git(const std::string &dest) const;

  std::string root_, store_, index_, journal_;
};

// Copies one regular file to a path that must not exist, sharing blocks when possible. Sets
// `shared` accordingly.
bool clone_file(const std::string &from, const std::string &to, u32 mode, bool *shared);
// Whether two paths are on a file system that can share blocks between them.
bool can_share_blocks(const std::string &from, const std::string &to_folder);

}  // namespace solo
