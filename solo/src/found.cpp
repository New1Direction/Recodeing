#include "found.hpp"

#include <sys/stat.h>

#include "journal.hpp"
#include "session.hpp"

namespace solo {

Result<Found> find_what_is_left(Workspace &ws, const std::string &before, i64 last_seen) {
  SOLO_TRY(then, ws.load(before));
  SOLO_TRY(now, ws.capture());
  SOLO_TRY(unsure, ws.changed_since(then, now, last_seen));
  return Found{now.id, unsure.id};
}

bool note_found(const std::string &folder, i64 last_seen) {
  std::string path = cat({folder, "/journal.jsonl"});
  struct stat info{};
  if (stat(path.c_str(), &info) != 0) return true;  // that of a swarm, or there is no such session any more
  auto is_open = [](const SessionState &state) {
    return !state.turns.empty() && state.turns.back().status.empty() && state.turns.back().after.empty() && !state.turns.back().before.empty();
  };
  auto state = fold_journal(path);
  if (!state || !is_open(*state)) return true;
  auto ws = Workspace::open(state->workspace, state->store);
  if (!ws) return !is_dir(state->workspace);  // without the project there is nothing to go back to
  auto found = find_what_is_left(*ws, state->turns.back().before, std::max(last_seen, mtime_ns(info)));
  if (!found) return false;
  // Whoever has it open does this by itself, and nobody can have ended the turn meanwhile without the lock that
  // the caller holds.
  auto journal = Journal::open(path, [](Json) {});
  if (!journal) return false;
  Out line;
  line.obj().kv("t", "found").kv("after", found->after).kv("unsure", found->unsure).end();
  return bool(journal->append(line.text()));
}

}  // namespace solo
