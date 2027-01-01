// Recover external actions without holding the database lock during a tool call.
// The application supplies timestamps, executes tools and checks their receipts.
#pragma once

#include <sys/random.h>
#include <unistd.h>
#include "local.h"

namespace fastdb::execution {

// A logical step is unique within a named store, scope and run. A fresh execution
// of the same input needs a different logical step ID.
struct StepKey {
  std::string scope, run, id;
  bool valid() const { return !scope.empty() && !run.empty() && !id.empty(); }
};

enum class Policy : uint8_t {
  Manual,      // stop for review on an ambiguous outcome
  Lookup,      // ask the tool for an authoritative receipt
  Idempotent,  // the tool deduplicates the operation key until retry_until
};

struct Request {
  std::string_view tool, input;
  Policy policy = Policy::Manual;
  uint64_t retry_until = 0;  // exclusive, required only for Idempotent
};

enum class State : uint8_t { Intent, Claimed, Executing, Unknown, Completed, Failed };
enum class Next : uint8_t { Claim, Wait, Retry, Lookup, Review, Done };
enum class Outcome : uint8_t { Success, Failure };  // both are definitive

struct Result {
  Outcome outcome;
  std::string_view value;
};

// Tickets and calls own their bytes and can cross transaction boundaries.
// The operation key stays fixed for the step. Each new claim fences old workers.
struct Ticket {
  StepKey key;
  std::string operation;
  uint64_t attempt = 0;
};

struct Call {
  std::string tool, input, operation;
  uint64_t send_before = 0;  // exclusive, check again immediately before sending
};

// Views returned by get(), request() and pending() borrow their transaction.
struct Step {
  std::string_view scope, run, id, operation;
  Policy policy;
  uint64_t retry_until;
  State state = State::Intent;
  bool pending = true;
  bool outstanding = false;  // a previous dispatch may still have taken effect
  uint64_t attempt = 0, lease_until = 0;
  uint64_t created_at = 0, updated_at = 0, sequence = 0;
  std::string_view result{};

  Ticket ticket() const {
    return {{std::string(scope), std::string(run), std::string(id)}, std::string(operation), attempt};
  }

  Next next(uint64_t now) const {
    if (!pending) return Next::Done;
    if (now < updated_at || now < lease_until) return Next::Wait;
    if (!outstanding) return Next::Claim;
    if (policy == Policy::Idempotent && now < retry_until) return Next::Retry;
    return policy == Policy::Lookup ? Next::Lookup : Next::Review;
  }
};

class Journal {
  using Text = std::string_view;
  // Store large inputs once. State changes only rewrite the small step row.
  struct Input { Text operation, scope, run, id, tool, bytes; };
  using Inputs = TypedTable<Input, Primary<&Input::operation>>;
  using Steps = TypedTable<Step, Primary<&Step::scope, &Step::run, &Step::id>,
                           Index<&Step::scope, &Step::pending, &Step::operation>>;
  struct NoChanges {
    Status operator()(WriteTxn&, uint64_t) const { return Status::Ok; }
  };

 public:
  // Open once, before sharing between workers. Use the matching local store
  // for app state, memories, and the trace containing each step transition.
  Status open(Db& db, Text name = "local", std::string* why = nullptr) {
    if (why) why->clear();
    if (db.sync_mode() != Sync::Full) {
      if (why) *why = "durable execution requires Sync::Full before dispatch";
      return Status::Invalid;
    }
    Journal staged;
    auto w = db.write();
    Status s = staged.store_.open(db, w, name, why);
    if (s == Status::Ok) s = staged.steps_.open(w, std::string(name) + ".steps", why);
    if (s == Status::Ok) s = staged.inputs_.open(w, std::string(name) + ".inputs", why);
    if (s != Status::Ok) return s;
    if (staged.steps_.count(w) != staged.inputs_.count(w)) return Status::Corrupt;
    if ((s = w.commit()) != Status::Ok) return s;
    staged.db_ = &db;
    *this = staged;
    return Status::Ok;
  }

  // Open an existing journal for read-only inspection (including read-only
  // checkpoint snapshots) without creating or mutating any tables.
  Status open_readonly(Db& db, Text name = "local", std::string* why = nullptr) {
    if (why) why->clear();
    auto r = db.read();
    Journal staged;
    Status s = staged.store_.open_readonly(db, r, name, why);
    if (s == Status::Ok) s = staged.steps_.open_readonly(r, std::string(name) + ".steps", why);
    if (s == Status::Ok) s = staged.inputs_.open_readonly(r, std::string(name) + ".inputs", why);
    if (s != Status::Ok) return s;
    if (staged.steps_.count(r) != staged.inputs_.count(r)) return Status::Corrupt;
    staged.db_ = &db;
    *this = staged;
    return Status::Ok;
  }

  const local::Store& store() const { return store_; }

  template <class Txn>
  std::optional<Step> get(const Txn& x, const StepKey& key) const {
    if (!db_ || !db_->owns(x) || !key.valid()) return {};
    return steps_.get(x, {key.scope, key.run, key.id});
  }

  template <class Txn>
  std::optional<Request> request(const Txn& x, const StepKey& key) const {
    auto step = get(x, key);
    if (!step) return {};
    auto in = inputs_.get(x, step->operation);
    if (!in || !matches(*in, *step)) return {};
    return Request{in->tool, in->bytes, step->policy, step->retry_until};
  }

  // Discover unfinished steps across runs. Use the last operation key as
  // an exclusive cursor. Reuse one snapshot for a consistent pass.
  template <class Txn>
  std::vector<Step> pending(const Txn& x, Text scope, size_t limit, Text after = {}) const {
    std::vector<Step> page;
    if (!db_ || !db_->owns(x) || !limit || scope.empty()) return page;
    auto rows = steps_.where<&Step::scope, &Step::pending>(x, scope, true);
    for (const auto& row : rows.after(after).limit(limit)) page.push_back(row);
    return page;
  }

  // Scan steps across all scopes for operator inspection and review triage.
  template <class Txn>
  std::vector<Step> scan(const Txn& x, size_t limit, bool pending_only = true) const {
    std::vector<Step> out;
    if (!db_ || !db_->owns(x) || !limit) return out;
    for (const auto& row : steps_.all(x)) {
      if (pending_only && !row.pending) continue;
      out.push_back(row);
      if (out.size() == limit) break;
    }
    return out;
  }

  // Stream steps across all scopes without buffering. Stop early when fn returns false.
  template <class Txn, class Fn>
  void for_each_step(const Txn& x, bool pending_only, Fn&& fn) const {
    if (!db_ || !db_->owns(x)) return;
    for (const auto& row : steps_.all(x)) {
      if (pending_only && !row.pending) continue;
      if (!fn(row)) break;
    }
  }

  // An exact duplicate never changes the identity, deadline, result or trace.
  Status prepare(const StepKey& key, Request request, uint64_t now) const {
    if (!db_) return Status::Invalid;
    auto w = db_->write();
    Status s = prepare(w, key, request, now);
    return s == Status::Ok ? w.commit() : s;
  }

  Status prepare(WriteTxn& w, const StepKey& key, Request request, uint64_t now) const {
    if (!db_ || !db_->owns(w) || !key.valid() || request.tool.empty() ||
        !valid_policy(request.policy, request.retry_until)) return fail(w, Status::Invalid);
    if (auto existing = get(w, key)) {
      if (!valid_step(*existing)) return fail(w, Status::Corrupt);
      auto in = inputs_.get(w, existing->operation);
      if (!in || !matches(*in, *existing)) return fail(w, Status::Corrupt);
      if (in->tool != request.tool || in->bytes != request.input ||
          existing->policy != request.policy || existing->retry_until != request.retry_until)
        return fail(w, Status::Conflict);
      return Status::Ok;
    }
    if (request.retry_until && request.retry_until <= now) return fail(w, Status::Invalid);
    std::string operation;
    if (!new_operation(operation)) return fail(w, Status::Io);
    // A random collision must fail closed, never attach to an existing input.
    Status s = inputs_.insert(w, {operation, key.scope, key.run, key.id, request.tool, request.input});
    if (s != Status::Ok) return fail(w, s);
    Step step{key.scope, key.run, key.id, operation, request.policy, request.retry_until};
    step.created_at = now;
    return save(w, step, now);
  }

  // Only one worker can win. A lost claim is safe to replace once its lease
  // expires, unless it was itself a retry of an unresolved external action.
  Status claim(const StepKey& key, uint64_t now, uint64_t lease_until, Ticket* out) const {
    if (!db_ || !key.valid() || !out || lease_until <= now) return Status::Invalid;
    auto w = db_->write();
    auto row = get(w, key);
    if (!row) return Status::NotFound;
    if (!valid_step(*row)) return Status::Corrupt;
    Next next = row->next(now);
    if (next != Next::Claim && next != Next::Retry) return Status::Conflict;
    if (row->attempt == UINT64_MAX) return Status::Full;
    row->attempt++;
    row->state = State::Claimed;
    row->lease_until = next == Next::Retry ? std::min(lease_until, row->retry_until) : lease_until;
    Ticket ticket = row->ticket();
    Status s = save(w, *row, now);
    if (s == Status::Ok) s = w.commit();
    if (s == Status::Ok) *out = std::move(ticket);
    return s;
  }

  // This is the only call that authorizes a send. A retry of start() with
  // the same ticket returns Conflict. No database lock survives this call.
  Status start(const Ticket& ticket, uint64_t now, Call* out) const {
    if (!out) return Status::Invalid;
    *out = {};
    if (!db_) return Status::Invalid;
    auto w = db_->write();
    Step row{};
    Status s = current(w, ticket, now, row);
    if (s != Status::Ok) return s;
    if (row.state != State::Claimed || now >= row.lease_until) return Status::Conflict;
    auto in = inputs_.get(w, row.operation);
    if (!in || !matches(*in, row)) return Status::Corrupt;
    Call call{std::string(in->tool), std::string(in->bytes), ticket.operation, row.lease_until};
    row.state = State::Executing;
    row.outstanding = true;
    s = save(w, row, now);
    if (s == Status::Ok) s = w.commit();
    if (s == Status::Ok) *out = std::move(call);
    return s;
  }

  // A timeout is ambiguous. Relinquish the lease without declaring failure.
  Status uncertain(const Ticket& ticket, uint64_t now) const {
    if (!db_) return Status::Invalid;
    auto w = db_->write();
    Step row{};
    Status s = current(w, ticket, now, row);
    if (s != Status::Ok) return s;
    if (row.state == State::Unknown) return w.commit();
    if (row.state != State::Executing) return Status::Conflict;
    row.state = State::Unknown;
    row.lease_until = 0;
    s = save(w, row, now);
    return s == Status::Ok ? w.commit() : s;
  }

  // Extend an active call while a slow tool is still working. This does not
  // renew the provider's deduplication window or grant another send.
  Status renew(const Ticket& ticket, uint64_t now, uint64_t lease_until) const {
    if (!db_ || lease_until <= now) return Status::Invalid;
    auto w = db_->write();
    Step row{};
    Status s = current(w, ticket, now, row);
    if (s != Status::Ok) return s;
    if (row.state != State::Executing || now >= row.lease_until || lease_until < row.lease_until)
      return Status::Conflict;
    if (row.lease_until == lease_until) return w.commit();
    row.lease_until = lease_until;
    s = save(w, row, now, true);
    return s == Status::Ok ? w.commit() : s;
  }

  // Apply runs inside the same write transaction as the first result. It
  // receives (WriteTxn&, result_event_sequence) and must return Status.
  // No external work in Apply. A failed commit can require running it again.
  template <class Apply = NoChanges>
  Status finish(const Ticket& ticket, uint64_t now, Result result, Apply apply = {}) const {
    return conclude(ticket, now, result, false, apply);
  }

  // A receipt or an operator established a definitive outcome. An expired
  // worker must reconcile instead of writing through its old lease.
  template <class Apply = NoChanges>
  Status reconcile(const Ticket& ticket, uint64_t now, Result result, Apply apply = {}) const {
    return conclude(ticket, now, result, true, apply);
  }

  // Only use with proof that no effect occurred AND that no in-flight or
  // delayed request can still take effect. A missing lookup alone may not suffice.
  Status confirm_absent(const Ticket& ticket, uint64_t now) const {
    if (!db_) return Status::Invalid;
    auto w = db_->write();
    Step row{};
    Status s = current(w, ticket, now, row);
    if (s != Status::Ok) return s;
    if (row.state == State::Intent) return w.commit();
    if (!can_reconcile(row, now)) return Status::Conflict;
    row.state = State::Intent;
    row.lease_until = 0;
    row.outstanding = false;
    s = save(w, row, now);
    return s == Status::Ok ? w.commit() : s;
  }

  template <class Txn>
  Status verify(const Txn& x) const {
    if (!db_ || !db_->owns(x)) return Status::Invalid;
    if (store_.verify(x) != Status::Ok || steps_.verify(x) != Status::Ok ||
        inputs_.verify(x) != Status::Ok || inputs_.count(x) != steps_.count(x)) return Status::Corrupt;
    for (const auto& row : steps_.all(x)) {
      if (!valid_step(row)) return Status::Corrupt;
      auto in = inputs_.get(x, row.operation);
      if (!in || !matches(*in, row)) return Status::Corrupt;
      auto run = store_.run(x, row.scope, row.run);
      if (!run || row.sequence > run->last) return Status::Corrupt;
      if (row.sequence > run->pruned) {
        auto e = store_.event(x, row.scope, row.run, row.sequence);
        if (!e || e->payload != row.id || e->time != row.updated_at ||
            (e->kind != kind(row) && !(row.state == State::Executing && e->kind == "step.renewed")))
          return Status::Corrupt;
      }
    }
    return Status::Ok;
  }

 private:
  static bool new_operation(std::string& out) {
    unsigned char bytes[16];
    if (getentropy(bytes, sizeof bytes) != 0) return false;
    constexpr char hex[] = "0123456789abcdef";
    out.reserve(32);
    for (unsigned char b : bytes) {
      out.push_back(hex[b >> 4]);
      out.push_back(hex[b & 15]);
    }
    return true;
  }

  static bool valid_policy(Policy policy, uint64_t until) {
    if (policy == Policy::Idempotent) return until != 0;
    return !until && (policy == Policy::Manual || policy == Policy::Lookup);
  }

  static bool matches(const Input& in, const Step& row) {
    return in.scope == row.scope && in.run == row.run && in.id == row.id &&
           in.operation == row.operation && !in.tool.empty();
  }

  static bool valid_step(const Step& row) {
    if (row.scope.empty() || row.run.empty() || row.id.empty() || row.operation.size() != 32 ||
        row.operation.find_first_not_of("0123456789abcdef") != Text::npos ||
        !valid_policy(row.policy, row.retry_until) || row.created_at > row.updated_at ||
        (row.retry_until && row.retry_until <= row.created_at) || !row.sequence ||
        (row.state != State::Intent && !row.attempt)) return false;
    const bool terminal = row.state == State::Completed || row.state == State::Failed;
    if (row.pending == terminal || (row.pending && !row.result.empty())) return false;
    const bool leased = row.state == State::Claimed || row.state == State::Executing;
    if (leased ? row.lease_until <= row.updated_at : row.lease_until != 0) return false;
    switch (row.state) {
      case State::Intent:
      case State::Completed:
      case State::Failed: return !row.outstanding;
      case State::Executing:
      case State::Unknown: return row.outstanding;
      case State::Claimed:
        return !row.outstanding ||
               (row.policy == Policy::Idempotent && row.lease_until <= row.retry_until);
    }
    return false;
  }

  static Text kind(const Step& row) {
    switch (row.state) {
      case State::Intent: return row.attempt ? "step.absent" : "step.intent";
      case State::Claimed: return "step.claimed";
      case State::Executing: return "step.executing";
      case State::Unknown: return "step.unknown";
      case State::Completed: return "step.completed";
      case State::Failed: return "step.failed";
    }
    return {};
  }

  static Status fail(WriteTxn& w, Status s) {
    w.fail(s);
    return s;
  }

  static bool can_reconcile(const Step& row, uint64_t now) {
    return row.outstanding && row.next(now) != Next::Wait;
  }

  Status current(WriteTxn& w, const Ticket& ticket, uint64_t now, Step& out) const {
    if (!ticket.key.valid() || !ticket.attempt || ticket.operation.empty()) return Status::Invalid;
    auto row = get(w, ticket.key);
    if (!row) return Status::NotFound;
    if (!valid_step(*row)) return Status::Corrupt;
    if (row->operation != ticket.operation || row->attempt != ticket.attempt ||
        (row->pending && now < row->updated_at)) return Status::Conflict;
    out = *row;
    return Status::Ok;
  }

  // The ledger and its event share the transaction. Trace payloads are step
  // IDs. Input and result bytes remain available after trace pruning.
  Status save(WriteTxn& w, Step& row, uint64_t now, bool renewed = false) const {
    auto run = store_.run(w, row.scope, row.run);
    uint64_t last = run ? run->last : 0;
    if (last < row.sequence) return fail(w, Status::Corrupt);
    if (last == UINT64_MAX) return fail(w, Status::Full);
    row.updated_at = now;
    row.sequence = last + 1;
    if (!valid_step(row)) return fail(w, Status::Corrupt);
    // Writing the row can invalidate its views. Preserve the short trace keys.
    const std::string scope(row.scope), run_id(row.run), id(row.id);
    Status s = steps_.put(w, row);
    if (s != Status::Ok) return fail(w, s);
    return store_.append(w, {scope, run_id, row.sequence, now, renewed ? "step.renewed" : kind(row), id});
  }

  template <class Apply>
  Status conclude(const Ticket& ticket, uint64_t now, Result result, bool receipt, Apply& apply) const {
    if (!db_ || (result.outcome != Outcome::Success && result.outcome != Outcome::Failure))
      return Status::Invalid;
    auto w = db_->write();
    Step row{};
    Status s = current(w, ticket, now, row);
    if (s != Status::Ok) return s;
    State terminal = result.outcome == Outcome::Success ? State::Completed : State::Failed;
    if (!row.pending) {
      if (row.state != terminal || row.result != result.value) return Status::Conflict;
      return w.commit();  // also waits for an identical result still syncing
    }
    if (receipt ? !can_reconcile(row, now) : (row.state != State::Executing || now >= row.lease_until))
      return Status::Conflict;
    row.state = terminal;
    row.pending = row.outstanding = false;
    row.lease_until = 0;
    row.result = result.value;
    s = save(w, row, now);
    if (s == Status::Ok) s = apply(w, row.sequence);
    return s == Status::Ok ? w.commit() : s;
  }

  Db* db_ = nullptr;
  local::Store store_;
  Steps steps_;
  Inputs inputs_;
};

}  // namespace fastdb::execution
