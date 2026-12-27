#include "client.hpp"

#include <algorithm>
#include <cmath>
#include <map>

#include "http.hpp"
#include "redact.hpp"

namespace solo {

// --- budget ---------------------------------------------------------------------------------------

Status Budget::room(const Hold &hold) const {
  if (limits_.requests != 0 && requests_ >= limits_.requests)
    return fail("budget_requests", {"the limit of ", unum(limits_.requests), " model requests is reached"});
  if (limits_.wall_ms != 0 && mono_ms() - started_ >= limits_.wall_ms)
    return fail("budget_time", {"the time limit of ", unum(limits_.wall_ms / 1000), " s is reached"});
  if (limits_.tokens != 0 && plus(plus(tokens_, held_tokens_), hold.tokens) > limits_.tokens)
    return fail("budget_tokens", {"the next request could pass the limit of ", unum(limits_.tokens), " tokens (",
                                  unum(tokens_), " used)"});
  if (limits_.cost_micro_usd != 0) {
    if (!bounded_) return fail("budget_cost_unknown", {"part of the spend is unknown, so a spend ceiling cannot be kept"});
    if (!hold.cost) return fail("budget_cost_unknown", {"this model has no known price, so a spend ceiling cannot be kept"});
    u64 counted = plus(cost_, held_cost_);
    if (counted >= limits_.cost_micro_usd || plus(counted, *hold.cost) > limits_.cost_micro_usd)
      return fail("budget_cost", {"the next request could pass the spend ceiling of ",
                                  dollars(limits_.cost_micro_usd, Digits::exact)});
  }
  return parent_ != nullptr ? parent_->room(hold) : ok();
}

Status Budget::admit(const Hold &hold) {
  SOLO_CHECK(room(hold));
  for (Budget *b = this; b != nullptr; b = b->parent_.get()) {
    b->requests_++;
    b->held_tokens_ = plus(b->held_tokens_, hold.tokens);
    b->held_cost_ = plus(b->held_cost_, hold.cost.value_or(0));
  }
  return ok();
}

Spent Budget::Hold::spent(std::optional<u64> tokens_used, std::optional<u64> cost_used) const {
  return {tokens_used.value_or(tokens), cost_used.value_or(cost.value_or(0)), tokens_used.has_value(), cost_used || cost};
}

Spent Budget::settle(const Hold &hold, std::optional<u64> tokens, std::optional<u64> cost) {
  Spent spent = hold.spent(tokens, cost);
  for (Budget *b = this; b != nullptr; b = b->parent_.get()) {
    b->held_tokens_ -= std::min(b->held_tokens_, hold.tokens);
    b->held_cost_ -= std::min(b->held_cost_, hold.cost.value_or(0));
    b->tokens_ = plus(b->tokens_, spent.tokens);
    b->cost_ = plus(b->cost_, spent.cost);
    b->exact_ &= spent.exact && b->tokens_ != ~u64{0};  // at the largest number it stands for more
    b->bounded_ &= spent.cost_bounded;
  }
  return spent;
}

void Budget::restore(u64 requests, u64 tokens, u64 cost, bool exact, bool bounded) {
  requests_ += requests;
  tokens_ = plus(tokens_, tokens);
  cost_ = plus(cost_, cost);
  exact_ &= exact;
  bounded_ &= bounded;
}

void Budget::describe(Out &out) const {
  out.obj().kv("requests", requests_).kv("tokens", exact_ ? std::optional<u64>(tokens_) : std::nullopt).kv("cost_micro_usd", cost());
  if (!exact_) out.kv("tokens_at_most", tokens_).kv("cost_at_most_micro_usd", bounded_ ? std::optional<u64>(cost_) : std::nullopt);
  out.key("limits").obj().kv("requests", limits_.requests).kv("tokens", limits_.tokens);
  out.kv("cost_micro_usd", limits_.cost_micro_usd).kv("wall_ms", limits_.wall_ms).end().end();
}

// --- limiter --------------------------------------------------------------------------------------

static int max_in_flight = 64;
void set_max_in_flight(int most) { max_in_flight = std::max(1, most); }

Limiter &limiter(sv service) {
  static auto *all = new std::map<std::string, std::unique_ptr<Limiter>, std::less<>>;
  auto it = all->find(service);
  if (it == all->end()) it = all->emplace(std::string(service), std::make_unique<Limiter>(max_in_flight)).first;
  return *it->second;
}

static void note_success(Limiter &limits) {
  if (limits.limit < limits.most && ++limits.good >= limits.limit) {
    limits.good = 0;
    limits.limit++;
    limits.slots.resize(1);
  }
}
static void note_rate_limit(Limiter &limits, u64 wait_ms) {
  limits.rate_limited++;
  limits.good = 0;
  limits.blocked_until = std::max(limits.blocked_until, mono_ms() + wait_ms);
  int lower = std::max(1, limits.limit / 2);
  limits.slots.resize(lower - limits.limit);
  limits.limit = lower;
}

// --- one conversation, one reply ------------------------------------------------------------------

std::string ModelOutcome::code() const {
  switch (kind) {
    case Kind::ok: return "ok";
    case Kind::cancelled: return "cancelled";
    case Kind::over_budget: return "over_budget";
    case Kind::unreachable: return "unreachable";
    case Kind::rate_limited: return "rate_limited";
    case Kind::overflow: return "context_overflow";
    case Kind::refused: return "refused";
    case Kind::unrecorded: return "error";
    case Kind::unknown: break;
  }
  return "unknown_outcome";
}

namespace {

constexpr u64 kLongestWait = 120000;  // a provider that asks for more is not waited for

// `text` times `scale`, rounded up: digits, perhaps with a fraction. Nothing else is a number here,
// such as the date that retry-after may also hold.
std::optional<u64> scaled(sv text, double scale) {
  if (text.empty() || text.find_first_not_of("0123456789.") != sv::npos) return std::nullopt;
  std::string held(text);
  char *end = nullptr;
  double value = std::ceil(strtod(held.c_str(), &end) * scale);
  if (*end != '\0' || end == held.c_str()) return std::nullopt;
  return value < 1e18 ? static_cast<u64>(value) : ~u64{0};
}

// Milliseconds the provider asked for, or 0.
u64 retry_after_ms(const HttpReply &reply) {
  if (auto wait = scaled(trim(reply.header("retry-after-ms")), 1)) return *wait;
  return scaled(trim(reply.header("retry-after")), 1000).value_or(0);
}

std::string error_text(const HttpReply &reply) {
  if (auto body = json_parse(reply.body)) {
    Json error = (*body)["error"];
    std::string text = error["message"].str(error.str((*body)["message"].str((*body)["detail"].str())));
    if (!text.empty()) return redact(text);
  }
  return redact(to_utf8(sv(reply.body).substr(0, 300)));
}

bool is_overflow(int status, sv text) {
  if (status != 400 && status != 413 && status != 422) return false;
  std::string low = lower(text);
  for (sv sign : {sv("prompt is too long"), sv("context_length"), sv("context length"), sv("context window"),
                  sv("maximum context"), sv("input is too long"), sv("input context too long"), sv("exceeds the limit of"),
                  sv("too many tokens"), sv("exceeds the maximum number of tokens")}) {
    if (low.find(sign) != std::string::npos) return true;
  }
  return false;
}

// A balance or a spend limit that is used up does not come back in a minute. The codes say so; the
// words do not, because Gemini sends the same ones for a limit per minute.
bool is_exhausted(sv body) {
  return body.find("insufficient_quota") != sv::npos || body.find("enforced_spend_limit_reached") != sv::npos;
}

bool is_busy(int status) { return status == 429 || status >= 500; }

struct Attempt {
  HttpReply http;
  ModelReply reply;
  u64 first_text = 0;
};

Task<Attempt> attempt_once(const ModelRequest &request, const std::function<void(sv)> &on_text, Cancel *cancel) {
  Attempt out;
  const Provider &provider = request.connection->service->provider();
  HttpRequest http_request;
  http_request.url = request.connection->base_url + provider.path();
  // An official base URL may or may not repeat the version the path starts with.
  if (request.connection->base_url.ends_with("/v1") && provider.path().starts_with("/v1/"))
    http_request.url = request.connection->base_url + provider.path().substr(3);
  http_request.headers = provider.headers(request.connection->key);
  http_request.headers.emplace_back("Content-Type: application/json");
  http_request.headers.emplace_back("Accept: text/event-stream");
  http_request.body.push_back(*request.head);
  for (size_t i = 0; i < request.items.size(); i++) {
    if (i != 0) http_request.body.push_back(",");
    http_request.body.push_back(*request.items[i]);
  }
  http_request.body.push_back(request.tail);

  std::unique_ptr<Decoder> decoder = provider.decoder();
  std::function<void(sv)> show = [&](sv text) {
    if (out.first_text == 0) out.first_text = mono_ms();
    if (on_text) on_text(text);
  };
  SseParser events([&](sv data) { return read_event(data, *decoder, out.reply, show); });
  OnBody feed = [&events](sv bytes) { return events.feed(bytes); };
  out.http = co_await http(std::move(http_request), std::move(feed), cancel);
  if (out.http.good()) events.finish();
  co_return std::move(out);
}

}  // namespace

// Doubling from half a second to half a minute, with jitter so that agents spread out.
u64 backoff_ms(int attempt) {
  u64 base = std::min<u64>(500u << std::min(attempt, 6), 30000);
  return base / 2 + mono_ns() / 1000 % (base / 2 + 1);
}

Refusal read_refusal(const HttpReply &reply) {
  using Then = Refusal::Then;
  u64 wait = retry_after_ms(reply);
  if (is_overflow(reply.status, reply.body)) return {Then::too_long, wait};
  bool again = is_busy(reply.status) && lower(trim(reply.header("x-should-retry"))) != "false" && !is_exhausted(reply.body);
  return {again && wait <= kLongestWait ? Then::again : Then::stop, wait};
}

Task<ModelOutcome> ask_model(ModelRequest request, std::shared_ptr<Budget> budget, std::function<void(sv)> on_text,
                             std::function<void(sv)> on_notice, Cancel *cancel) {
  using Kind = ModelOutcome::Kind;
  ModelOutcome out;
  u64 started = mono_ms();
  const ModelInfo *model = model_info(request.model);
  Limiter &limits = limiter(request.connection->service->name);
  auto done = [&](Kind kind, std::string message) {
    out.kind = kind;
    out.message = std::move(message);
    out.total_ms = mono_ms() - started;
    return std::move(out);
  };
  Budget::Hold hold{plus(request.input_bound, request.max_output),
                    worst_cost_micro_usd(model, request.input_bound, request.max_output)};
  for (int retries = 0;;) {
    while (mono_ms() < limits.blocked_until) {
      if (co_await loop().sleep_until(limits.blocked_until, cancel) == Woke::cancelled)
        co_return done(Kind::cancelled, "cancelled");
    }
    if (!co_await limits.slots.acquire(cancel)) co_return done(Kind::cancelled, "cancelled");
    if (Status room = budget->admit(hold); !room) {
      limits.slots.release();
      co_return done(Kind::over_budget, room.error().message);
    }
    out.attempts++;
    Status recorded = co_await request.before(hold);
    Attempt attempt;
    attempt.http.cancelled = cancel != nullptr && cancel->fired();  // meanwhile, so it is not sent
    if (recorded && !attempt.http.cancelled) attempt = co_await attempt_once(request, on_text, cancel);
    limits.slots.release();
    HttpReply &http = attempt.http;
    ModelReply &reply = attempt.reply;
    int status = http.status;

    bool answered = status >= 200 && status < 300;
    // Certainly no work done: it never arrived whole, or it was turned away before a reply began.
    bool unbilled = !http.sent || (status != 0 && !answered);
    std::optional<u64> cost = cost_micro_usd(model, reply.usage), tokens;
    if (reply.usage.prompt() && reply.usage.output) tokens = plus(*reply.usage.prompt(), *reply.usage.output);
    if (!reply.complete) cost = tokens = std::nullopt;  // counts from half a reply are not the bill
    if (unbilled) cost = tokens = 0;
    Spent spent = budget->settle(hold, tokens, cost);
    request.after(spent);
    out.tokens = plus(out.tokens, spent.tokens);
    out.cost = plus(out.cost, spent.cost);
    out.exact &= spent.exact;
    out.cost_bounded &= spent.cost_bounded;
    if (!recorded) co_return done(Kind::unrecorded, cat({"not sent: ", recorded.error().message}));
    if (out.first_text_ms == 0 && attempt.first_text != 0) out.first_text_ms = attempt.first_text - started;

    if (answered && reply.complete && reply.error.empty()) {
      note_success(limits);
      out.reply = std::move(reply);
      co_return done(Kind::ok, "");
    }
    if (http.cancelled || (cancel != nullptr && cancel->fired())) {
      out.reply = std::move(reply);
      co_return done(Kind::cancelled, "cancelled");
    }

    if (unbilled) {
      std::string text = status == 0 ? http.error : cat({"HTTP ", num(status), ": ", error_text(http)});
      Refusal refusal = status == 0 ? Refusal{Refusal::Then::again, 0} : read_refusal(http);
      if (refusal.then == Refusal::Then::too_long) co_return done(Kind::overflow, text);
      if (refusal.then == Refusal::Then::stop || retries >= request.max_retries) {
        Kind kind = status == 0 ? Kind::unreachable : is_busy(status) ? Kind::rate_limited : Kind::refused;
        co_return done(kind, text);
      }
      u64 wait = std::max(refusal.wait_ms, backoff_ms(retries++));
      if (status == 429 || status == 529) note_rate_limit(limits, wait);
      if (on_notice) on_notice(cat({text, "; trying again in ", unum(wait), " ms"}));
      if (co_await loop().sleep(wait, cancel) == Woke::cancelled) co_return done(Kind::cancelled, "cancelled");
      continue;
    }

    std::string why = !reply.error.empty() ? redact(reply.error)
                      : !http.error.empty() ? http.error
                                            : std::string("the stream ended before the reply was complete");
    if (is_overflow(400, why)) co_return done(Kind::overflow, why);
    if (out.resent >= request.resend_unknown) {
      out.reply = std::move(reply);
      co_return done(Kind::unknown, why);
    }
    out.resent++;
    if (on_notice) on_notice(cat({why, "; asking again (the first try may still be billed)"}));
    if (co_await loop().sleep(backoff_ms(0), cancel) == Woke::cancelled) co_return done(Kind::cancelled, "cancelled");
  }
}

Task<Result<std::vector<std::string>>> list_models(const Connection &connection, Cancel *cancel) {
  const Provider &provider = connection.service->provider();
  HttpRequest request;
  request.method = "GET";
  request.url = connection.base_url + provider.models_path();
  if (connection.base_url.ends_with("/v1") && provider.models_path().starts_with("/v1/"))
    request.url = connection.base_url + provider.models_path().substr(3);
  request.headers = provider.headers(connection.key);
  request.idle_timeout_ms = 20000;
  request.max_body = 8u << 20;
  HttpReply reply = co_await http(std::move(request), {}, cancel);
  if (!reply.good())
    co_return fail("models_unavailable", {reply.error.empty() ? cat({"HTTP ", num(reply.status), ": ", error_text(reply)})
                                                              : reply.error});
  auto body = json_parse(reply.body);
  if (!body) co_return body.error();
  std::vector<std::string> ids;
  (*body)["data"].each([&](Json model) { ids.push_back(model["id"].str()); });
  std::sort(ids.begin(), ids.end());
  co_return ids;
}

}  // namespace solo
