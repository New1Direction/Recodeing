// Sending a conversation to a model: what it may cost, when to try again, and when not to.
//
// The rule: a request is sent again without asking only when the provider certainly did no work -
// the connection was refused, or the answer was 429 or 5xx before any of the reply. A stream that
// broke off is an unknown outcome, and ends the turn (AGENTS.md, rule 7). A person can allow it to be
// asked for again, `resend_unknown` times: it changes nothing on disk, is counted as a request that
// was paid for, and the receipt says it happened.
#pragma once

#include "provider.hpp"

namespace solo {

struct HttpReply;

// What a run may use. Limits of 0 are "none". A budget under another needs room in both, so a
// swarm's agents share one ceiling however many there are.
struct BudgetLimits {
  u64 requests = 0;
  u64 tokens = 0;  // read and written together
  u64 cost_micro_usd = 0;
  u64 wall_ms = 0;
};
// What one request came to. With `exact` false it is the most it can have used; `cost_bounded` false
// means that even that is not known, because the model has no price.
struct Spent {
  u64 tokens = 0, cost = 0;
  bool exact = true, cost_bounded = true;
};
class Budget {
 public:
  using Limits = BudgetLimits;
  explicit Budget(Limits limits = {}, std::shared_ptr<Budget> parent = nullptr)
      : limits_(limits), parent_(std::move(parent)), started_(mono_ms()) {}

  struct Hold {
    u64 tokens = 0;
    std::optional<u64> cost;
    // What a request with this hold counts as: whatever was not reported counts as all of the hold.
    Spent spent(std::optional<u64> tokens_used, std::optional<u64> cost_used) const;
  };
  // Takes room for the most a request can use. The error says which limit has no room.
  Status admit(const Hold &hold);
  // Replaces the hold with what was used. When that is unknown the whole hold counts as spent: the
  // ceiling still holds, and the total is from then on "at most", no longer exact.
  Spent settle(const Hold &hold, std::optional<u64> tokens, std::optional<u64> cost);

  void set_limits(Limits limits) { limits_ = limits; }
  const Limits &limits() const { return limits_; }
  u64 requests() const { return requests_; }
  u64 tokens() const { return tokens_; }  // at most, when !exact()
  bool exact() const { return exact_; }
  std::optional<u64> cost() const { return exact_ && bounded_ ? std::optional<u64>(cost_) : std::nullopt; }
  void describe(Out &out) const;
  // Counts what an earlier process of the same session already used.
  void restore(u64 requests, u64 tokens, u64 cost, bool exact, bool bounded);

 private:
  Status room(const Hold &hold) const;
  Limits limits_;
  std::shared_ptr<Budget> parent_;
  u64 started_;
  u64 requests_ = 0, tokens_ = 0, cost_ = 0;
  u64 held_tokens_ = 0, held_cost_ = 0;
  bool exact_ = true;    // the totals are what was used, not the most that can have been
  bool bounded_ = true;  // cost_ is at least an upper bound
};

// What becomes of a request that was answered with an error before any of the reply.
struct Refusal {
  enum class Then : u8 {
    again,     // nothing was done and it may go through later
    too_long,  // the conversation has to become shorter first
    stop,
  };
  Then then;
  u64 wait_ms;  // the wait the answer names, or 0
};
Refusal read_refusal(const HttpReply &reply);
// The wait before try number `attempt` + 1, when the provider names none.
u64 backoff_ms(int attempt);

struct ModelRequest {
  const Connection *connection;
  std::shared_ptr<const std::string> head;
  std::string tail;
  std::vector<std::shared_ptr<const std::string>> items;  // wire text, joined with commas
  std::string model;
  u64 max_output = 0;
  u64 input_bound = 0;  // the most tokens the input can count as
  int max_retries = 5;
  int resend_unknown = 0;
  // Around every request, a repeated one included. `before` puts on record that it is going out and
  // the most it can use, so that a crash cannot hide it. If that fails, it is not sent.
  std::function<Task<Status>(Budget::Hold)> before;
  std::function<void(const Spent &)> after;
};

struct ModelOutcome {
  enum class Kind : u8 {
    ok,
    cancelled,
    over_budget,   // not sent
    unreachable,   // never got through
    rate_limited,  // still refused after the last retry
    overflow,      // the conversation is too long for the model
    refused,       // the provider rejected the request itself
    unknown,       // it broke off, and was not or no longer sent again
    unrecorded,    // not sent: `before` failed
  };
  Kind kind = Kind::unknown;
  ModelReply reply;
  std::string message;
  int attempts = 0;
  int resent = 0;  // times an unknown outcome was asked for again
  u64 first_text_ms = 0, total_ms = 0;
  // What all attempts used, for the budget and the journal. With `exact` false it is the most they
  // can have used; `cost_bounded` false means the model has no price.
  u64 tokens = 0, cost = 0;
  bool exact = true, cost_bounded = true;
  std::string code() const;
};

Task<ModelOutcome> ask_model(ModelRequest request, std::shared_ptr<Budget> budget, std::function<void(sv)> on_text,
                             std::function<void(sv)> on_notice, Cancel *cancel);

// The ids a provider lists now.
Task<Result<std::vector<std::string>>> list_models(const Connection &connection, Cancel *cancel);

// How many requests may be in flight per provider. A 429 halves it for everyone and success earns
// it back slowly, so a thousand agents do not hammer a provider that said no to one.
struct Limiter {
  explicit Limiter(int most) : slots(most), limit(most), most(most) {}
  Semaphore slots;
  int limit, most;
  int good = 0;
  u64 blocked_until = 0;
  u64 rate_limited = 0;
};
Limiter &limiter(sv service);
void set_max_in_flight(int most);  // for limiters made after this

}  // namespace solo
