// One agent: a session, its workspace, and the loop that lets a model work in it.
//
// An agent runs one turn at a time. A turn starts from a message - the person's, a wake-up's, a
// failed check's - and goes round: ask the model, run the tools it calls, ask again, until it
// answers without a call. Messages that arrive meanwhile are read between rounds. Everything it
// does is said through `emit`, which is how the terminal, the server and a swarm all see it.
#pragma once

#include <deque>
#include <memory>

#include "commands.hpp"
#include "session.hpp"
#include "roster.hpp"
#include "snapshot.hpp"
#include "tools.hpp"

namespace solo {

struct Message {
  std::string text;
  std::string origin;  // user, wake, verify, recovery, swarm, hook, guard
  std::string wake = {};  // the id of what brought it, which is waited for until the message is on record
  std::string id = {};    // from the person: of its record in the journal
};

constexpr size_t kMaxMessage = 4u << 20;  // what the person can say at once

struct AgentOptions {
  std::string workspace;
  std::string id;  // of the new session, for whoever needs it before there is one; empty = made up here
  Settings settings;
  // Everything below is for swarms and forks.
  std::string session_home;  // default: sessions_home()
  std::string store;         // snapshot store to share; default: the workspace's own
  std::shared_ptr<Budget> budget;
  std::vector<std::shared_ptr<const std::string>> shared_items;  // wire text in front of the conversation, one copy for all
  std::string instructions;  // added to the system prompt
  bool swarm_member = false;  // fewer tools, no sync to disk, ends with submit_result
  // Gives the agent a folder of its own the first time it wants to change something. Until then it
  // reads the shared one.
  std::function<Task<Result<Workspace>>()> own_workspace;
  bool interactive = true;  // somebody can answer an approval; without, asking means no
  std::shared_ptr<Semaphore> command_slots;  // limits commands running at once across agents
};

// What in solo.json does not hold, for the person.
std::vector<std::string> config_problems();

class Agent : public std::enable_shared_from_this<Agent> {
 public:
  // type and members of a JSON object, for example ("text", "\"text\":\"hi\"").
  using Emit = std::function<void(sv type, sv members)>;

  static Task<Result<std::shared_ptr<Agent>>> create(AgentOptions options, Emit emit);
  // `changes`: settings that differ from what the session had; an object or empty.
  static Task<Result<std::shared_ptr<Agent>>> resume(std::string id, Emit emit, std::string changes, bool interactive);
  ~Agent();

  // Starts a turn, or reaches the running one at its next round. With `now` the running request
  // or command is cut short so that the message is read at once. Once this says ok, a message of the
  // person's is on record, and the next start hands it over if this one does not come to it.
  Status send(std::string text, bool now = false, std::string origin = "user");
  void cancel();             // ends the turn
  Task<Unit> close();        // ends everything and waits for it
  Task<Unit> until_idle();
  bool busy() const { return running_; }
  Status answer(sv approval, bool allow, bool remember);

  // Going back. All refuse while a turn runs.
  // Forgets turn `n` and later ones; with `files` also takes back what they did to files, and
  // with `exact` makes the folder just as it was before turn n, whoever changed it.
  Task<Result<std::string>> rewind(u64 n, bool files, bool exact);
  // A new session that goes on from before turn `n` (0 = from now), in a folder of its own.
  Task<Result<std::string>> fork(u64 n, std::string folder);
  Task<Result<std::string>> restore(std::string snapshot, std::vector<std::string> paths);
  // From one snapshot to another; empty `to` = the folder now, empty `from` = the last turn's start.
  Task<Result<std::string>> diff(std::string from, std::string to, std::string path);
  Task<Result<std::string>> snapshot();

  Status set(Json changes);
  Status stop_command(sv id);
  Status add_wake(Wake wake);
  Status cancel_wake(sv id);

  void describe(Out &out) const;       // the session as one object
  void describe_turns(Out &out) const;  // an array
  void describe_waiting(Out &out) const;  // background commands and wakes, an array
  std::string last_receipt() const;  // of what was sent last; null when that began no turn
  std::vector<std::string> receipts() const;

  const std::string &id() const { return state_.id; }
  const Workspace &workspace() const { return *workspace_; }
  const Settings &settings() const { return state_.settings; }
  Hooks &hooks() { return hooks_; }
  Budget &budget() { return *budget_; }
  const std::string &submitted() const { return submitted_; }
  const std::string &last_text() const { return last_text_; }
  const std::string &last_status() const { return last_status_; }
  size_t history_bytes() const;

 private:
  struct TurnWork;
  explicit Agent(AgentOptions options, Emit emit);
  Status connect_model();
  Status load();  // folds the journal and renders it for the provider
  void add_wire(sv item, bool plain);
  Status open_workspace();
  Task<Unit> begin();  // after create or resume: hooks, wakes, recovery
  Status record(const Out &out);  // journal, then the same fold a restart would do
  void emit(sv type, const Out &members);
  void notice(sv text);

  Task<Unit> run();
  Task<Unit> run_turn(Message first);
  void no_turn(sv why);
  Task<std::string> rounds(TurnWork &turn);  // the status the turn ended with
  Task<ModelOutcome> ask(TurnWork &turn);
  Task<Status> note_send(Budget::Hold hold);
  void note_spent(const Spent &spent);
  Task<Unit> run_calls(TurnWork &turn, std::vector<Call> calls);
  Task<ToolResult> run_call(TurnWork &turn, Call call);
  Task<bool> approve(const Call &call, std::vector<std::string> subjects, std::string why);
  Task<ToolResult> command_tool(TurnWork &turn, Json args);
  ToolResult status_tool(Json args);
  ToolResult wake_tool(Json args);
  Task<Status> own_place();
  Task<Unit> background(std::shared_ptr<RunningCommand> running, std::vector<std::string> argv, std::string cwd, u64 timeout_ms);
  Task<Unit> watch(Wake wake, std::shared_ptr<Cancel> cancel, bool again);
  Task<Unit> take_before(std::shared_ptr<TurnWork> turn);
  Task<Unit> finish_turn(TurnWork &turn, std::string status);
  Task<bool> run_checks(TurnWork &turn);  // false when they were cut short
  Task<Unit> github_status();
  Task<bool> compact();
  void arm_wakes();
  std::string record_of(const std::string &id) const;  // of a running command, see leftover.hpp
  Task<Status> arrive(std::string workspace);
  std::string still_running(sv id = {}) const;
  std::string told_of_leftovers(const std::string &id);
  void warn_of_leftovers();
  // Going back, in back.cpp.
  Task<Result<Restored>> take_back(u64 n, bool exact);
  Task<Result<Restored>> undo_from(u64 n, std::string now);
  Task<Status> forget_turns(u64 n, std::string safety);
  Task<Unit> finish_rewind();
  Task<Unit> note_what_is_left();
  void start_wake(const Wake &wake, bool again = false);  // `again`: after a restart
  // A wake-up fired. `before`: it had already happened when solo started.
  void deliver(const std::string &wake_id, std::string text, bool before = false);
  Status record_wake(const Wake &wake);
  void hand_over(Message message, bool before = false);  // of a wake-up
  bool may_wake();                         // or it has woken itself often enough
  void queue(Message message, bool now = false);
  void hold(Message message);              // for the person's next message
  void put_back(Message message);          // it could not be saved, so the agent has not read it
  void start();
  void return_unread();
  Task<bool> admit(const Message &message, std::string &text);
  Task<Result<size_t>> read_messages();
  Status add_message(const Message &message, sv text);  // to the conversation
  void settle(const Message &message);     // there is nothing left to tell of it
  std::string system_prompt() const;
  HookContext hook_context(const TurnWork *turn) const;
  Status not_busy() const;
  // Whether the running call is still wanted. Asked again after every wait on the way to it: a hook or a
  // person that was cut short has not said yes.
  bool stopped() const { return turn_cancel_->fired() || step_cancel_->fired(); }
  void release();

  AgentOptions options_;
  Emit emit_;
  SessionState state_;
  Journal journal_;
  std::string folder_;  // of the session: journal, command output
  Presence presence_;
  i64 last_seen_ = 0;  // when a solo last wrote to the journal before this one opened it (ns)
  std::vector<std::string> others_;  // folders of sessions and swarms that left something running here
  std::optional<Workspace> workspace_;
  bool owns_place_ = true;
  std::optional<Connection> connection_;
  Shape shape_;
  std::shared_ptr<const std::string> head_;  // shared by all agents whose fixed part is the same
  std::string tail_;
  std::string hook_text_;  // what a SessionStart hook had to say
  std::vector<std::shared_ptr<const std::string>> wire_;
  u64 wire_bytes_ = 0;
  u64 measured_tokens_ = 0;  // what the provider counted for the first measured_items_ items
  size_t measured_items_ = 0;
  Gate gate_;
  Hooks hooks_;
  std::shared_ptr<Budget> budget_;
  Ledger ledger_;

  std::deque<Message> inbox_;
  bool held_ = false;  // what is in the inbox starts nothing; it goes along with what comes next
  bool spoken_to_ = false;  // by the person, since solo started
  bool running_ = false, closing_ = false, interrupt_ = false;
  std::unique_ptr<Cancel> life_, turn_cancel_, step_cancel_;
  WaitList idle_;
  std::map<std::string, std::shared_ptr<RunningCommand>> commands_;
  std::map<std::string, std::shared_ptr<Cancel>> watching_;
  int tasks_ = 0;  // coroutines that still hold this
  WaitList tasks_done_;
  struct Approval {
    WaitList answered;
    std::optional<bool> allow;
    bool remember = false;
  };
  std::map<std::string, std::shared_ptr<Approval>> approvals_;
  std::string submitted_, last_text_, last_status_, last_receipt_, github_;
  int verify_left_ = 0;
};

}  // namespace solo
