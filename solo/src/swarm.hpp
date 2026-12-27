// Many agents on one job. In a race they all try the same task and one result is chosen; in a
// split each has a task of its own and the results are joined.
//
// Which result is better is never asked of a model. A result counts only if the job's checks pass
// on a fresh copy of the project with that result put in and the protected files (the tests) as
// they were. Among those, the benchmark decides, then the smaller change, then the lower number.
//
// What keeps it in bounds: one budget over all agents, admitted before each request; no agent can
// start another; equal tasks run once and equal results are checked once; each agent writes only
// in its own copy, and nothing reaches the project until apply().
#pragma once

#include "agent.hpp"
#include "roster.hpp"

namespace solo {

struct SwarmSpec {
  std::string workspace;
  bool split = false;
  std::vector<std::string> tasks;  // a race has one
  int agents = 1;                  // of a race
  std::vector<std::string> approaches;  // hints handed out in turn, so that racers differ
  std::string knowledge;  // told to every agent
  std::string research;   // a question one read-only agent answers first, for all of them
  std::vector<std::string> checks, protect;
  std::string bench;
  int bench_runs = 3;
  bool bench_max = false;  // higher is better
  int concurrency = 0;     // agents alive at once; 0 = all
  bool keep = false;       // keep the copies afterwards
  Settings settings;       // of each agent; its budget is per agent
  BudgetLimits budget;     // of the whole swarm

  static Result<SwarmSpec> read(Json json, const Settings &defaults);
};

struct Member {
  int n = 0;
  std::string task;
  std::string session, status = "waiting", error, summary;
  std::string tree;           // the snapshot of its result
  std::string workspace;
  int same_as = 0;            // another member with the very same result
  bool changed = false, checked = false, passed = false;
  std::string failed_check;   // with the end of its output
  std::optional<double> bench;
  u64 files = 0, lines = 0;   // size of the change
  u64 requests = 0, tokens = 0, ms = 0;
  std::optional<u64> cost;
  std::string merge;          // split: merged, conflict, breaks_checks, unchanged
};

class Swarm : public std::enable_shared_from_this<Swarm> {
 public:
  using Emit = std::function<void(sv type, sv members)>;
  static Task<Result<std::shared_ptr<Swarm>>> start(SwarmSpec spec, Emit emit);

  void cancel() { cancel_.fire(); }
  Task<Unit> wait();
  bool done() const { return done_; }
  const std::string &id() const { return id_; }
  // Puts the chosen result into the project. Refuses, changing nothing, when a file it would
  // change is no longer as it was when the swarm began.
  Task<Result<std::string>> apply(int member);  // 0 = the winner
  void describe(Out &out, bool members) const;

 private:
  Swarm(SwarmSpec spec, Emit emit) : spec_(std::move(spec)), emit_(std::move(emit)) {}
  Task<Status> ask_hooks();
  Task<Unit> run();
  Task<Unit> run_member(size_t at);
  Task<Unit> check_member(size_t at);
  Task<Status> check_place(const std::string &place, std::string *failed);
  Task<std::optional<double>> measure(const std::string &place);
  Task<Exit> run_check(const std::string &command, const std::string &place, std::string *output);
  Task<Unit> join();
  Task<Unit> do_research();
  void choose();
  void emit_member(const Member &member);
  Result<Workspace> fresh_place(const Tree &result, const std::string &place) const;
  void finish(std::string status, std::string error);
  void notice(sv text) const;

  SwarmSpec spec_;
  Emit emit_;
  std::string id_, folder_, status_ = "running", error_;
  Presence presence_;
  std::optional<Workspace> project_, base_;
  Tree tree_;  // what everybody starts from
  std::vector<Member> members_;
  std::shared_ptr<Budget> budget_;
  std::shared_ptr<Semaphore> slots_, command_slots_;
  std::vector<std::shared_ptr<const std::string>> shared_;
  std::map<std::string, int> seen_;  // result -> the member that had it first
  Cancel cancel_;
  WaitList done_list_;
  bool done_ = false;
  bool base_passes_ = false;
  int winner_ = 0;
  std::string joined_;  // split: the tree with everything that could be joined
  int live_ = 0, peak_ = 0;
  u64 started_ = 0, ended_ = 0;
};

}  // namespace solo
