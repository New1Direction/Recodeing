// The one file a session is. Each line is a JSON record; records are only ever added. Whatever a
// session is in memory can be rebuilt from its journal, so a crash loses at most the line that was
// being written, and that line is cut off when the file is opened again.
//
// Records of recode-solo-journal@v1, by their "t":
//   session  first line: id, created, workspace, provider, model, settings, parent
//   turn     a turn begins: n, origin, before (snapshot)
//   item     one conversation item in the neutral form of provider.hpp
//   call     an effect is about to happen; written and synced before it does
//   send     a model request is about to go out, and the most it can use: tokens, cost_micro_usd (null
//            when the model has no price); written and synced before it does
//   used     what requests came to: requests, tokens, cost_micro_usd, exact, bounded. A `send` without
//            one before the next `send` or its turn's end was cut off, and counts as the most it said
//   found    a start found the turn cut off by a crash, and this is what it had left: `after`, a snapshot, and
//            `unsure`, a snapshot of only the files that others may have changed since. Its `end` comes when the
//            session is opened again
//   end      a turn ends, with its receipt
//   rewinding  the files of turn `to` and after it are about to be taken back; written and synced before that.
//            `now` is the snapshot just before when the folder is to be exactly as it was. The next start does
//            what is left of it, unless a `rewind`, a `turn` or one with `to` 0, which calls it off, comes after
//   rewind   turns from `to` on no longer count
//   compact  items before `keep` are sent shortened from now on
//   wake     something to wait for: id, kind, ... It has happened when it has `due`, the message for the
//            agent. It is over with `done`, or when an item names it as its `wake`: then the agent has read it
//   message  what the person sent, written before they are told that it arrived: id, text. It is over with
//            `done` (taken back, or stopped by a hook), or when an item names it as its `message`: then the
//            agent has read it
//   set      a setting changed
// A record may be added within v1. A program skips one it does not know.
#pragma once

#include "json.hpp"
#include "loop.hpp"

namespace solo {

class Journal {
 public:
  Journal() = default;
  Journal(Journal &&) = default;
  Journal &operator=(Journal &&) = default;

  static Result<Journal> create(const std::string &path, sv first_record);
  // Calls on_record for each line. Takes the file for this process alone; one that another process
  // has open is an error ("session_busy").
  static Result<Journal> open(const std::string &path, const std::function<void(Json)> &on_record);
  // Reads without taking it.
  static Status read(const std::string &path, const std::function<bool(Json)> &on_record);

  Status append(sv record);
  // Waits until everything appended so far is on disk. Runs on a worker, so other agents go on.
  Task<Status> sync();
  void set_durable(bool durable) { durable_ = durable; }
  const std::string &path() const { return path_; }
  u64 size() const { return size_; }
  explicit operator bool() const { return bool(fd_); }

 private:
  std::string path_;
  Fd fd_;
  u64 size_ = 0;
  bool durable_ = true;
  bool dirty_ = false;
};

}  // namespace solo
