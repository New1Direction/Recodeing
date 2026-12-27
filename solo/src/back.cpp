// Going back to before a turn. Two things have to happen, the files and the conversation, and a crash can come
// between any two steps of it. So what is meant is on record first, and the next start does the rest: the
// workspace finishes the file it was at, and taking a change back a second time is harmless.
#include "found.hpp"
#include "turn.hpp"

namespace solo {

static std::string shown(const std::vector<std::string> &paths) {
  constexpr size_t kShown = 5;
  std::string out;
  for (size_t i = 0; i < std::min(paths.size(), kShown); i++) out += cat({i == 0 ? "" : ", ", to_utf8(paths[i])});
  if (paths.size() > kShown) out += cat({" and ", unum(paths.size() - kShown), " more"});
  return out;
}

// Undoes what the turns from `n` on did to files. With `now`, everything that was different from before turn
// `n` when that snapshot was taken, whoever did it.
Task<Result<Restored>> Agent::undo_from(u64 n, std::string now) {
  std::vector<TurnSpan> spans;
  std::string missing;
  if (!now.empty()) {
    spans.push_back({state_.turns[n - 1].before, now, {}});
    if (spans[0].before.empty()) missing = unum(n);
  } else {
    for (size_t i = n - 1; i < state_.turns.size(); i++) {
      const Turn &turn = state_.turns[i];
      if (!turn.before.empty() && !turn.after.empty()) {
        spans.push_back({turn.before, turn.after, turn.unsure});
      } else if (turn.effects) {
        missing = unum(turn.n);  // it did something, and there is no telling what
      }
    }
  }
  if (!missing.empty()) co_return fail("no_snapshot", {"turn ", missing, " has no snapshot, so its files cannot be taken back; `chat` goes back without them"});
  std::function<Result<Restored>()> work = [ws = *workspace_, spans]() mutable { return ws.undo(spans); };
  co_return co_await loop().offload(std::move(work));
}

Task<Result<Restored>> Agent::take_back(u64 n, bool exact) {
  GoingBack back{n, {}};
  if (exact) {
    std::function<Result<Tree>()> work = [ws = *workspace_]() mutable { return ws.capture(); };
    auto tree = co_await loop().offload(std::move(work));
    if (!tree) co_return tree.error();
    back.now = tree->id;
  }
  Out line;
  line.obj().kv("t", "rewinding").kv("to", n).kv("now", back.now).end();
  if (Status written = record(line); !written) co_return written.error();
  if (Status synced = co_await journal_.sync(); !synced) co_return synced.error();
  auto done = co_await undo_from(n, back.now);
  // A full disk leaves a plan that is tried again, and then this is too.
  if (!done && done.error().code != "disk_full") {
    Out off;
    off.obj().kv("t", "rewinding").kv("to", 0).end();
    if (Status written = record(off); !written) notice(written.error().message);
  }
  co_return done;
}

Task<Status> Agent::forget_turns(u64 n, std::string safety) {
  Out line;
  line.obj().kv("t", "rewind").kv("to", n).kv("safety", safety).end();
  Status written = journal_.append(line.text());
  if (written) written = co_await journal_.sync();
  if (written) written = load();
  ledger_.clear();
  co_return written;
}

// At the start, before anything else is done in the session.
Task<Unit> Agent::finish_rewind() {
  u64 n = state_.going_back.to;
  std::string begun = cat({"solo was stopped while it went back to before turn ", unum(n), ". "});
  auto done = co_await undo_from(n, state_.going_back.now);
  Status written = done ? co_await forget_turns(n, done->safety) : Status(done.error());
  if (!written) {
    notice(cat({begun, "That could not be finished: ", written.error().message}));
    co_return Unit{};
  }
  notice(cat({begun, "That is done now", done->conflicts.empty() ? "" : "; left as they are, because they were changed since: ", shown(done->conflicts)}));
  co_return Unit{};
}

// Of a turn that a crash cut off, unless another start has noted that already.
Task<Unit> Agent::note_what_is_left() {
  if (state_.turns.empty()) co_return Unit{};
  const Turn &turn = state_.turns.back();
  if (!turn.status.empty() || turn.before.empty() || !turn.after.empty()) co_return Unit{};
  std::function<Result<Found>()> work = [ws = *workspace_, before = turn.before, last_seen = std::max(last_seen_, presence_.last_seen())]() mutable {
    return find_what_is_left(ws, before, last_seen);
  };
  auto found = co_await loop().offload(std::move(work));
  if (!found) {
    notice(cat({"no snapshot of what the last turn left: ", found.error().message}));
    co_return Unit{};
  }
  Out line;
  line.obj().kv("t", "found").kv("after", found->after).kv("unsure", found->unsure).end();
  if (Status written = record(line); !written) notice(written.error().message);
  co_return Unit{};
}

}  // namespace solo
