// The one file a session is. Each line is a JSON record; records are only ever added. Whatever a
// session is in memory can be rebuilt from its journal, so a crash loses at most the line that was
// being written, and that line is cut off when the file is opened again.
//
// Records of recode-solo-journal@v1, by their "t":
//   session  first line: id, created, workspace, provider, model, settings, parent
//   turn     a turn begins: n, origin, before (snapshot)
//   item     one conversation item in the neutral form of provider.hpp
//   call     an effect is about to happen; written and synced before it does
//   end      a turn ends, with its receipt
//   rewind   turns after `to` no longer count
//   compact  items before `keep` are sent shortened from now on
//   wake     something to wait for was set, fired or cancelled
//   set      a setting changed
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
