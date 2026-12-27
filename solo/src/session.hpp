// What a session is, as a function of its journal: fold every record and you have it. Resuming,
// rewinding, compacting and changing the provider are therefore the same step - add a record, fold
// again - and there is no second copy of the truth in memory to disagree with the file.
#pragma once

#include <map>

#include "client.hpp"
#include "gate.hpp"

namespace solo {

struct Settings {
  std::string service, model, effort;
  GateMode gate = GateMode::workspace;
  bool booth = true;     // commands run in the OS sandbox
  bool network = false;  // and may use the network
  bool snapshots = true;
  bool github = false;   // look up the pull request after each turn
  bool recover = true;   // go on by itself after a crash
  BudgetLimits budget;
  u64 max_output = 32000;
  u64 context = 0;       // the model's window when it is not in the table; 0 = unknown
  int max_rounds = 100;  // model requests in one turn
  int max_wakes = 50;    // turns the session may start by itself
  int resend_unknown = 0;
  std::string verify;    // run after a turn that changed files; its failure starts another turn
  int verify_rounds = 3;
  std::string bench;     // run after verify; the last number it prints is the result

  void write(Out &out) const;  // members only
  // Takes over the members present; an unknown or bad one is an error and changes nothing.
  Status read(Json json);
};

struct Turn {
  u64 n = 0;
  std::string origin;  // user, wake, verify, recovery, swarm
  std::string before, after;
  std::string unsure;  // of a turn that a crash cut off: see found.hpp
  std::string status;  // empty while it runs
  size_t first_item = 0;
  std::string text;     // how it began, shortened
  std::string receipt;  // JSON
  bool effects = false;  // something that could change files was begun
};

struct Wake {
  std::string id;
  std::string kind;  // command, timer, file, ci
  std::string note;
  std::string subject;  // the command, path, or what is watched on GitHub
  std::string detail;   // file: its state when the wait began; command: its log
  u64 at = 0;           // timer: wall_ms
  std::string due;      // it has happened, and this is what the agent has still to be told
};

// A message of the person's that is in no item yet: the agent has not read it.
struct Unread {
  std::string id;
  std::string text;
};

// Going back to before a turn, begun and not done.
struct GoingBack {
  u64 to = 0;       // 0 = there is none
  std::string now;  // the snapshot just before, when the folder is to be exactly as it was
};

// Everything the journal says, after its last record.
struct SessionState {
  std::string id, workspace, store, created, parent;
  Settings settings;
  std::vector<std::string> items;  // neutral form, from `keep` on
  std::string digest;              // stands for the items before
  size_t item_count = 0;           // all items, the ones before `keep` included
  size_t keep = 0;
  std::vector<Turn> turns;
  std::vector<Wake> wakes;         // still waited for
  std::vector<Unread> unread;
  std::map<std::string, std::string> started;  // calls begun without a result: id -> name
  std::vector<Call> open_calls;    // of the last assistant item, until their round is closed
  std::map<std::string, std::string> results;  // of the open round: id -> JSON
  u64 requests = 0, tokens = 0, cost = 0;
  bool spend_exact = true, cost_bounded = true;  // see Budget
  std::optional<Budget::Hold> sent;  // a request that went out, until its outcome is on record
  int wake_turns = 0;
  GoingBack going_back;
  bool cut_off = false;  // the last turn was, by a crash, and nothing has been done about it yet
  bool store_items = true;   // off while an agent runs: it keeps the wire form instead
  bool folded_past = false;  // a rewind went back behind a compaction; see fold_journal

  void fold(Json record);
  // A tool item for the open calls: what is known of them, and what is not said plainly.
  std::string close_round() const;
};

// Folds a whole journal file. A rewind to before a compaction makes that compaction void, so the
// file is then folded again without it. A session has the name of its folder.
Result<SessionState> fold_journal(const std::string &path);

struct SessionFile {
  std::string id, path, folder;
};
std::string sessions_home();
Result<SessionFile> find_session(sv id);

struct SessionInfo {
  std::string id, workspace, created, model, first_text;
  u64 turns = 0;
  i64 modified_ns = 0;
};
// The last written first.
std::vector<SessionInfo> list_sessions(size_t limit);
// Where the session works, from the first line of its journal.
std::string workspace_of(sv id);
// The id of the one that was written last in this folder; empty when there is none.
std::string last_session_in(sv workspace);

// A short deterministic account of items that will no longer be sent whole.
std::string make_digest(const std::vector<std::string> &items, size_t count, sv earlier, size_t limit);

}  // namespace solo
