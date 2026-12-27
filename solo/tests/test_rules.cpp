// What a request costs, when it is sent again and when a run may send no more, checked against the
// cases that Rust's copy of these rules is checked against too (crates/recode-llm/tests/it/shared_rules.rs,
// crates/recode-kernel/tests/shared_budget.rs). What a hook answers is here too
// (crates/recode-gate/tests/shared_hooks.rs). The tests run in solo/. Nothing here is sent.
#include <cerrno>
#include <cstdlib>
#include <unistd.h>

#include "check.hpp"
#include "client.hpp"
#include "gate.hpp"
#include "http.hpp"

using namespace solo;

static std::string shared(sv name) {
  auto text = read_file(cat({"../crates/recode-tape/tests/recode-", name, "-v1.json"}));
  CHECK(bool(text));
  return text ? *text : "{}";
}
static std::string shown(std::optional<u64> count) { return count ? unum(*count) : "null"; }

static Price price(Json one) {
  return {one["input"].count().value_or(0), one["output"].count().value_or(0), one["cache_read"].count().value_or(0),
          one["cache_write"].count().value_or(0)};
}

static void test_prices_agree_with_recode() {
  std::string text = shared("prices");
  auto doc = json_parse(text);
  int seen = 0;
  (*doc)["cases"].each([&](Json one) {
    Json given = (*doc)["models"][one["model"].str()], used = one["usage"];
    ModelInfo model{"made-up", 0, 0, price(given["price"]), given["long_from"].count().value_or(0), price(given["long_price"]),
                    given["changes_at"].count().value_or(0), price(given["new_price"])};
    Usage usage{used["input"].count(), used["output"].count(), used["cache_read"].count(), used["cache_write"].count()};
    std::optional<u64> cost = cost_micro_usd(&model, usage, *one["at"].count());
    CHECK_EQ(cat({one["name"].str(), ": ", shown(cost)}), cat({one["name"].str(), ": ", shown(one["solo"].count())}));
    seen++;
  });
  CHECK(seen >= 19);
}

// Solo writes a cost with four decimals and a ceiling exactly. It has no place for the two other ways.
static void test_dollars_are_written_as_in_recode() {
  std::string text = shared("dollars");
  auto doc = json_parse(text);
  int seen = 0;
  (*doc)["cases"].each([&](Json one) {
    u64 amount = *one["micro_usd"].count();
    CHECK_EQ(dollars(amount, Digits::four), one["four"].str());
    CHECK_EQ(dollars(amount, Digits::exact), one["exact"].str());
    seen++;
  });
  CHECK(seen >= 24);
  CHECK_EQ(dollars(~u64{0}, Digits::exact), std::string("$18,446,744,073,709.551615"));
  // 2.01 is a little less in binary, and a ceiling of 0 would be none at all.
  CHECK_EQ(micro_usd(2.01), u64{2010000});
  CHECK_EQ(micro_usd(0.0000001), u64{1});
  Budget budget({.cost_micro_usd = 2005000});
  Status room = budget.admit({0, 3000000});
  CHECK(!room && room.error().message.find("the spend ceiling of $2.005") != std::string::npos);
}

static void test_an_error_is_read_as_in_recode() {
  std::string text = shared("retries");
  auto doc = json_parse(text);
  int seen = 0;
  (*doc)["cases"].each([&](Json one) {
    one["answers"].each([&](Json answer) {
      HttpReply reply;
      reply.sent = true;
      reply.status = static_cast<int>(answer["status"].integer());
      reply.body = answer["body"].str();
      answer["headers"].members([&](std::string name, Json value) { reply.headers.emplace_back(std::move(name), value.str()); });
      Refusal refusal = read_refusal(reply);
      sv then = refusal.then == Refusal::Then::again ? "again" : refusal.then == Refusal::Then::too_long ? "too_long" : "stop";
      std::string wait = unum(answer["wait_ms"].count().value_or(0));
      CHECK_EQ(cat({answer.raw(), ": ", then, " ", unum(refusal.wait_ms)}), cat({answer.raw(), ": ", one["solo"].str(), " ", wait}));
      seen++;
    });
  });
  CHECK(seen >= 70);

  CHECK_EQ(ModelRequest{}.max_retries, (*doc)["times"]["solo"].integer());
  u64 most = *(*doc)["first_wait_ms"].count(), longest = *(*doc)["longest_wait_ms"].count();
  for (int attempt = 0; attempt < 40; attempt++, most = std::min(most * 2, longest)) {
    u64 wait = backoff_ms(attempt);
    CHECK(wait >= most / 2 && wait <= most);
  }
}

static void test_a_reply_is_counted_as_in_recode() {
  std::string text = shared("reply-counts");
  auto doc = json_parse(text);
  int seen = 0;
  (*doc)["cases"].each([&](Json one) {
    Json format = one["format"], want = one["solo"];
    const Provider &provider = format.is("anthropic") ? anthropic_messages() : format.is("openai-chat") ? openai_chat() : openai_responses();
    auto decoder = provider.decoder();
    ModelReply reply;
    std::string shown_text;
    one["events"].each([&](Json event) {
      (void)read_event(event.is_string() ? event.str() : std::string(event.raw()), *decoder, reply, [&](sv piece) { shown_text += piece; });
    });
    auto line = [&](sv said, auto input, auto output, auto read, auto write) {
      return cat({one["name"].str(), ": ", said, " ", shown(input), " ", shown(output), " ", shown(read), " ", shown(write)});
    };
    CHECK_EQ(line(reply.text, reply.usage.input, reply.usage.output, reply.usage.cache_read, reply.usage.cache_write),
             line(want["text"].str(), want["input"].count(), want["output"].count(), want["cache_read"].count(), want["cache_write"].count()));
    CHECK(reply.complete && reply.error.empty());
    CHECK_EQ(shown_text, reply.text);
    seen++;
  });
  CHECK(seen >= 12);
}

static void test_a_hook_is_understood_as_in_recode() {
  std::string text = shared("hooks");
  auto doc = json_parse(text);
  CHECK_EQ(*(*doc)["kept_bytes"].count(), u64{kHookOutput});
  int seen = 0;
  (*doc)["cases"].each([&](Json one) {
    Json how = one["exit"], want = one["solo"];
    HookOutput said;
    said.out = one["out"].str();
    said.err = one["err"].str();
    said.cut = one["cut"].boolean();
    said.timeout_ms = 1000;
    said.exit.exited = how.is_number();
    if (how.is_number()) said.exit.code = static_cast<int>(how.integer());
    if (how.is("signal")) said.exit.signal = 9;
    if (how.is("timeout")) said.exit.timed_out = true;
    if (how.is("spawn")) said.exit.spawn_errno = ENOENT;
    HookResult got = read_hook(one["event"].str(), said);
    std::string name = cat({one["name"].str(), ": "});
    auto line = [&](std::string block, std::string context, bool allow, std::string ask) {
      return cat({name, "block=", block, " context=", context, " allow=", allow ? "yes" : "no", " ask=", ask});
    };
    CHECK_EQ(line(got.blocked ? got.reason : "", got.context, got.allowed, got.ask ? got.reason : ""),
             line(want["block"].str(), want["context"].str(), want["allow"].boolean(), want["ask"].str()));
    CHECK(got.blocked == !want["block"].is_null() && got.ask == !want["ask"].is_null());
    std::string warning = got.failures.empty() ? "" : got.failures[0], part = want["warning"].str();
    CHECK_EQ(name + (warning.find(part) == std::string::npos || part.empty() ? warning : part), name + part);
    CHECK(got.failures.size() == (part.empty() ? 0 : 1));
    seen++;
  });
  CHECK(seen >= 42);

  // Long text is cut between characters, and that is said where the model would miss it.
  size_t most = *(*doc)["kept_characters"].count();
  std::string wide;
  for (size_t i = 0; i < most + 50; i++) wide += "\xC3\xA9";
  Out answer;
  answer.obj().kv("additionalContext", wide).end();
  auto ended = [](int code, std::string out, std::string err) {
    HookOutput said;
    said.exit.exited = true;
    said.exit.code = code;
    said.out = std::move(out);
    said.err = std::move(err);
    return said;
  };
  HookResult got = read_hook("PostToolUse", ended(0, answer.take(), ""));
  CHECK_EQ(got.context.size(), most * 2 + 3);
  CHECK(is_utf8(got.context) && got.failures.size() == 1 && got.failures[0].find("cut short") != std::string::npos);
  CHECK_EQ(read_hook("Stop", ended(2, "", wide)).reason.size(), most * 2 + 3);
  // Nothing can stop a session from beginning, and a hook that tries is told so.
  got = read_hook("SessionStart", ended(2, "", "no"));
  CHECK(!got.blocked && got.failures.size() == 1 && got.failures[0].find("no") != std::string::npos);
}

// Written for recode's settings and for hooks.json; the form of the latter is tested in e2e_hooks.py.
static void test_a_hook_is_read_as_in_recode() {
  TempDir home;
  setenv("RECODE_HOME", home.path.c_str(), 1);
  CHECK(bool(make_dirs(config_home())));
  std::string text = shared("hooks");
  auto doc = json_parse(text);
  int seen = 0;
  (*doc)["written"].each([&](Json one) {
    Json want = one["solo"], limit = one["limit_s"];
    Out file;
    file.obj().key("hooks").obj().key(one["event"].str()).arr().obj();
    if (one["matcher"]) file.kv("matcher", one["matcher"].str());
    file.key("hooks").arr().obj().kv("type", "command").kv("command", one["command"].str());
    if (limit) file.kraw("timeout", limit.raw());
    file.end().end().end().end().end().end();
    CHECK(bool(write_file_atomic(cat({config_home(), "/hooks.json"}), file.text(), 0600)));
    Hooks hooks;
    hooks.load(home.path);
    sv event = one["event"].plain();
    std::string name = one["name"].str(), part = want["told"].str();
    CHECK_EQ(cat({name, hooks.any(event, event.ends_with("ToolUse") ? "write_file" : "") ? " runs" : ""}), cat({name, want["runs"].boolean() ? " runs" : ""}));
    std::vector<std::string> told = hooks.problems();
    CHECK(told.size() == (part.empty() ? 0 : 1));
    CHECK(told.empty() || told[0].find(part) != std::string::npos);
    for (const Hook &hook : hooks.all()) CHECK_EQ(hook.timeout_ms, 60000);
    CHECK(one["rust"].raw() == want.raw() || !one["why"].str().empty());
    seen++;
  });
  CHECK(seen >= 14);
}

static void test_the_budget_agrees_with_recode() {
  std::string text = shared("run-budget");
  auto doc = json_parse(text);
  int seen = 0;
  (*doc)["cases"].each([&](Json one) {
    BudgetLimits limits;
    limits.requests = one["requests"].count().value_or(0);
    limits.cost_micro_usd = one["ceiling"].count().value_or(0);
    Budget budget(limits);
    one["steps"].each([&](Json step) {
      seen++;
      if (Json ceiling = step["ceiling"]) {
        limits.cost_micro_usd = *ceiling.count();
        return budget.set_limits(limits);
      }
      if (step["done"]) return void(budget.settle({0, step["held"].count()}, std::nullopt, step["done"].count()));
      Status room = budget.admit({0, step["ask"].count()});
      std::string code = room ? "ok" : room.error().code;
      if (code == "budget_requests") code = "requests";
      if (code == "budget_cost") code = "spend";
      if (code == "budget_cost_unknown") code = step["ask"].is_null() ? "unpriced" : "unknown";
      CHECK_EQ(cat({one["name"].str(), ": ", step.raw(), " ", code}), cat({one["name"].str(), ": ", step.raw(), " ", step["solo"].str()}));
    });
  });
  CHECK(seen >= 57);
}

int main() {
  RUN(test_prices_agree_with_recode);
  RUN(test_dollars_are_written_as_in_recode);
  RUN(test_an_error_is_read_as_in_recode);
  RUN(test_a_reply_is_counted_as_in_recode);
  RUN(test_a_hook_is_understood_as_in_recode);
  RUN(test_a_hook_is_read_as_in_recode);
  RUN(test_the_budget_agrees_with_recode);
  return check_done("rules");
}
