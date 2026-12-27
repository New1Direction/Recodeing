// The parts everything stands on: JSON, events, HTTP framing, redaction, the loop, processes.
#include <sys/socket.h>
#include <unistd.h>

#include <memory>

#include "check.hpp"
#include "client.hpp"
#include "http.hpp"
#include "proc.hpp"
#include "redact.hpp"
#include "withheld.hpp"

using namespace solo;

static void test_json_accepts_and_refuses() {
  for (sv good : {sv("{}"), sv(" [1, -2.5e+3, true, null, \"a\\u00e9\\n\"] "), sv("{\"a\":{\"b\":[]}}"), sv("0"),
                  sv("\"\\\"\"")})
    CHECK(bool(json_parse(good)));
  for (sv bad : {sv(""), sv("{"), sv("[1,]"), sv("{\"a\"}"), sv("{a:1}"), sv("01"), sv("1."), sv("nul"), sv("\"\n\""),
                 sv("\"\\x\""), sv("\"\\u12g4\""), sv("[1] 2"), sv("{\"a\":1,}"), sv("-"), sv("\"abc"), sv("[\"\\\"]")})
    CHECK(!json_parse(bad));
  std::string deep(200, '[');
  deep.append(200, ']');
  CHECK(!json_parse(deep));
}

static void test_json_knows_what_is_named_twice() {
  auto of = [](sv text, bool any_case = false) { return json_repeated(*json_parse(text), any_case).value_or("-"); };
  CHECK_EQ(of(R"({"a":1,"b":{"a":2},"c":[{"a":1},{"a":1}],"A":3})"), "-");
  CHECK_EQ(of(R"({"a":1,"b":2,"a":3})"), "a");
  CHECK_EQ(of(R"({"a":1,"\u0061":3})"), "a");
  CHECK_EQ(of(R"({"":1,"":3})"), "");
  CHECK_EQ(of(R"({"a":1,"A":3})"), "-");
  CHECK_EQ(of(R"({"Ab":1,"aB":3})", true), "ab");
  CHECK_EQ(of(R"([1,[{"x":[{"y":"\"y\":1","z":0,"y":2}]}]])"), "y");
  CHECK_EQ(of(R"("a")"), "-");
}

static void test_json_reads() {
  auto doc = json_parse(R"({"a":"x\"y\\z\u00e9\ud83d\ude00","n":-12,"o":{"k":[1,{"t":true}]},"e":"","a":"second","b\"c":7})");
  CHECK(bool(doc));
  Json json = *doc;
  CHECK_EQ(json["a"].str(), std::string("x\"y\\z\xC3\xA9\xF0\x9F\x98\x80"));
  CHECK_EQ(json["n"].integer(), -12);
  CHECK(!json["n"].count());
  CHECK(json["o"]["k"].is_array());
  int seen = 0;
  json["o"]["k"].each([&](Json value) { seen += value.is_object() ? value["t"].boolean() * 10 : int(value.integer()); });
  CHECK_EQ(seen, 11);
  CHECK_EQ(json["b\"c"].integer(), 7);
  CHECK(!json["missing"]);
  CHECK(json["missing"]["deeper"].is_null());
  CHECK(json["e"].is(""));
  CHECK(json["e"].is_string());
  CHECK_EQ(Json("\"\\ud800x\"").str(), std::string("\xEF\xBF\xBDx"));
}

static void test_json_writes_what_it_reads() {
  std::string odd;
  for (int c = 1; c < 256; c++) odd += static_cast<char>(c < 128 ? c : 'A' + c % 26);
  odd += "\xC3\xA9 end";
  Out out;
  out.obj().kv("s", odd).kv("i", i64{-5}).kv("u", std::optional<u64>()).key("a").arr().val(1).val("x").obj().end().end().end();
  auto back = json_parse(out.text());
  CHECK(bool(back));
  CHECK_EQ((*back)["s"].str(), odd);
  CHECK((*back)["u"].is_null());
  CHECK_EQ(sv((*back)["a"].raw()), sv("[1,\"x\",{}]"));
}

static void test_what_is_no_character_is_mended() {
  for (sv fine : {sv(""), sv("plain text of more than eight bytes"), sv("seven..\xC3\xA9"), sv("\xF0\x9F\x98\x80")}) CHECK(is_utf8(fine));
  for (sv bad : {sv("\xE9"), sv("eight...\xE9"), sv("\xC3"), sv("\xED\xA0\xBD"), sv("\xC0\xAF"), sv("\xF0\x9F\x98")}) CHECK(!is_utf8(bad));
  Out out;
  out.arr().val("caf\xE9 \xC3\xA9").end();
  CHECK_EQ(out.text(), std::string("[\"caf\xEF\xBF\xBD \xC3\xA9\"]"));

  for (sv fine : {sv(R"(["\u00e9 \ud83d\ude00 \\ud83d \\\\ud83d \n"])"), sv("[\"\xC3\xA9\"]")}) {
    std::string json(fine);
    CHECK(!json_mend(json));
    CHECK_EQ(json, std::string(fine));
  }
  for (auto [bad, mended] : {std::pair<sv, sv>(R"(["\ud83d"])", R"(["\ufffd"])"), {R"(["\uDE00\ud83d\ude00\uD83Dx"])", R"(["\ufffd\ud83d\ude00\ufffdx"])"},
                             {R"(["\\\ud83d\ud83d\ude00"])", R"(["\\\ufffd\ud83d\ude00"])"}, {"[\"\xE9\"]", "[\"\xEF\xBF\xBD\"]"}}) {
    std::string json(bad);
    CHECK(json_mend(json));
    CHECK_EQ(json, std::string(mended));
    CHECK(!json_mend(json));
  }
}

static void test_simd_scan_matches_the_plain_one() {
  std::string text(200, 'a');
  for (size_t at = 0; at < text.size(); at++) {
    for (char special : {'"', '\\', '\x1f', '\0', '\n'}) {
      std::string probe = text;
      probe[at] = special;
      for (size_t from : {size_t{0}, size_t{1}, size_t{7}}) {
        const char *p = probe.data() + from, *end = probe.data() + probe.size();
        CHECK(json_special(p, end) == json_special_scalar(p, end));
      }
    }
  }
  std::string high(64, '\xFF');  // bytes above 0x7F are ordinary
  CHECK(json_special(high.data(), high.data() + 64) == high.data() + 64);
}

static void test_events_in_any_pieces() {
  sv stream = ": hello\r\ndata: one\r\n\r\nevent: x\ndata: two\ndata:three\n\ndata: {\"a\":1}\n\ndatax: no\n\nid: 4\n\ndata: last";
  for (size_t size = 1; size <= stream.size(); size++) {
    std::string got;
    SseParser parser([&](sv data) {
      got += cat({"<", data, ">"});
      return true;
    });
    for (size_t at = 0; at < stream.size(); at += size) {
      std::string piece(stream.substr(at, size));  // its own memory, gone after the call
      CHECK(parser.feed(piece));
    }
    CHECK(parser.finish());
    CHECK_EQ(got, std::string("<one><two\nthree><{\"a\":1}><last>"));
  }
}

static void test_replies_in_any_pieces() {
  struct Case {
    sv wire;
    int status;
    sv body;
    bool keep_alive;
    bool good;
  };
  for (const Case &c : {
           Case{"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello", 200, "hello", true, true},
           Case{"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4;x=1\r\nwiki\r\n5\r\npedia\r\n0\r\nT: 1\r\n\r\n",
                200, "wikipedia", true, true},
           Case{"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nto the end", 200, "to the end", false, true},
           Case{"HTTP/1.1 204 No\r\n\r\n", 204, "", true, true},
           Case{"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\ncut", 200, "cut", false, false},
           Case{"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n", 200, "", false, false},
           Case{"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\nabcd", 200, "", false, false},
           Case{"SSH-2.0-x\r\n", 0, "", false, false},
       }) {
    for (size_t size = 1; size <= c.wire.size(); size++) {
      HttpReply reply;
      std::string body;
      OnBody on_body = [&](sv bytes) { return body += bytes, true; };
      ReplyParser parser(reply, on_body, 1000);
      bool more = true;
      for (size_t at = 0; at < c.wire.size() && more; at += size) more = parser.feed(c.wire.substr(at, size));
      if (more) parser.end_of_stream();
      CHECK_EQ(reply.status, c.status);
      CHECK_EQ(body, std::string(c.body));
      CHECK_EQ(parser.complete() && reply.error.empty(), c.good);
      CHECK_EQ(parser.keep_alive(), c.keep_alive && c.good);
    }
  }
}

static void test_redaction() {
  std::string key = "sk-" + std::string(24, 'a'), gh = "ghp_" + std::string(36, 'B');
  auto gone = [](sv text, sv secret, sv rule) {
    std::string out = redact(text);
    CHECK(out.find(secret) == std::string::npos);
    CHECK(out.find(cat({"[REDACTED:", rule, "]"})) != std::string::npos);
  };
  gone("use " + key + " now", key, "provider_api_key");
  gone("token=" + gh, gh, "github_token");
  gone("AWS AKIAABCDEFGHIJKLMNOP.", "AKIAABCDEFGHIJKLMNOP", "aws_access_key_id");
  gone("MY_SECRET = 'hush hush'", "hush", "env_assignment");
  gone("export DB_PASSWORD=pw123", "pw123", "env_assignment");
  gone(R"({"access_token" : "abc\"def", "x":1})", "def", "json_secret_field");
  gone("Authorization: Bearer abcdefghijklmnop==", "abcdefghijklmnop", "bearer_token");
  gone("git clone https://me:pass@host/x", "pass", "url_credentials");
  gone("eyJhbGciOiJI.eyJzdWIiOiIx.SflKxwRJSMeK", "SflKxwRJSMeK", "jwt");
  for (sv plain : {sv("ask-me-anything-about-the-long-task-name"), sv("task sk-short"), sv("https://host:8080/a@b"),
                   sv("KEY=value"), sv("tokens: 12"), sv("\"token\": 5"), sv("x := y")})
    CHECK_EQ(redact(plain), std::string(plain));
  std::string pem = "a\n-----BEGIN RSA PRIVATE KEY-----\nMIIabc\nxyz\n-----END RSA PRIVATE KEY-----\nb\n";
  CHECK_EQ(redact(pem), std::string("a\n[REDACTED:private_key_block]\nb\n"));
  CHECK_EQ(redact("-----BEGIN CERTIFICATE-----\nok\n"), std::string("-----BEGIN CERTIFICATE-----\nok\n"));
  // In a stream a secret may arrive in halves, and a key may never end.
  for (size_t size = 1; size < 40; size++) {
    std::string text = "first " + key + "\n" + pem + "last " + gh, out;
    Redactor redactor;
    for (size_t at = 0; at < text.size(); at += size) redactor.feed(sv(text).substr(at, size), out);
    redactor.finish(out);
    CHECK_EQ(out, std::string("first [REDACTED:provider_api_key]\na\n[REDACTED:private_key_block]\nb\nlast [REDACTED:github_token]"));
  }
}

// The cases Rust's copy of these rules is checked against. The tests run in solo/.
static void test_redaction_agrees_with_recode() {
  auto file = read_file("../crates/recode-tape/tests/recode-redact-v1.json");
  std::string text = file ? *file : "";
  auto doc = json_parse(text);
  CHECK(bool(doc));
  int seen = 0;
  if (doc) (*doc)["cases"].each([&](Json one) {
    std::string input = one["input"].str();
    CHECK_EQ(redact(input), one["output"].is_null() ? input : one["output"].str());
    seen++;
  });
  CHECK(seen > 40);
}

// Text that is shown while it is written comes out as the same text, however it is cut. Returns the
// most bytes that waited after a piece.
static size_t check_at_once(sv text, size_t size) {
  Redactor redactor(false, true);
  std::string out, whole = redact(text);
  size_t most = 0;
  for (size_t at = 0; at < text.size(); at += size) {
    redactor.feed(text.substr(at, size), out);
    if (!sv(whole).starts_with(out)) break;  // said below
    most = std::max(most, whole.size() - std::min(whole.size(), out.size() + (text.size() - std::min(text.size(), at + size))));
  }
  redactor.finish(out);
  if (out != whole) CHECK_EQ(cat({"in pieces of ", unum(size), ": ", out}), cat({"at once: ", whole}));
  return most;
}

static void test_redaction_while_it_is_written() {
  auto file = read_file("../crates/recode-tape/tests/recode-redact-v1.json");
  std::string text = file ? *file : "";
  auto doc = json_parse(text);
  if (doc) (*doc)["cases"].each([&](Json one) {
    for (size_t size = 1; size < 30; size++) check_at_once(cat({"so ", one["input"].str(), " and\nmore"}), size);
    for (size_t size = 1; size < 30; size++) check_at_once(one["input"].str(), size);
  });
  // Made of what the rules look for, in any order: most of it is nearly a secret.
  const sv parts[] = {"sk-", "a", "B7", "abcdefghijklmnopqrst", "ABCDEFGHIJKLMNOP", "0123456789", "g", "gh", "ghp_", "github_pat_", "xox", "xoxb-", "AKIA", "AIza",
                      "eyJ", ".", "eyJhbGciOiJI", ".eyJ", ".eyJzdWIiOiIx", ".SflKxwRJSMeK", "DB_PASSWORD", "API_TOKEN", "TOKEN", "KEY", "=", ":", " ", " ", "\t", "\"", "\"", "'", "\"password\"", "\"token", "\\",
                      "Bearer ", "bearer", "://", "/", "@", "me", "${", "${NAME}", "}", "process.env.X", "os.environ[\"X\"]", ".trim()", ",", ";", "=", "-", "-----",
                      "-----BEGIN ", "RSA ", "PRIVATE KEY", "-----", "-----END", "PRIVATE KEY-----", "\n", "\r\n", "é", "_", "12"};
  u64 state = 20261226;
  auto pick = [&state](size_t below) {  // the same every time
    state = state * 6364136223846793005u + 1442695040888963407u;
    return static_cast<size_t>(state >> 33) % below;
  };
  for (int i = 0; i < 60000; i++) {
    std::string made;
    for (size_t left = 2 + pick(12); left > 0; left--) made += parts[pick(std::size(parts))];
    check_at_once(made, 1 + pick(9));
  }
  // Ordinary text hardly waits: at most the word that is being written.
  sv prose = "The gateway starts with `run.sh --port 8080` and reads \"config\" first; see https://host/a/b.\n"
             "- **HTTP** on GET and POST: a request can fail, so begin again after e.g. 30 s.\n"
             "  if (x > 0) { return \"token\"; }  // go on\n| a | b |\n|---|---|\n";
  CHECK(check_at_once(prose, 1) <= 12);
}

static void test_secrets_that_cannot_be_taken_out() {
  std::string key = "sk-" + std::string(24, 'a');
  auto rules = [](const std::string &json) {
    CHECK(bool(json_parse(json)));
    std::string out;
    for (sv rule : secrets_in(Json(json))) out += cat({rule, " "});
    return out;
  };
  CHECK_EQ(rules(R"({"path":"a","content":"x )" + key + R"(","more":[{"b":"MY_TOKEN=abc"}]})"), std::string("provider_api_key env_assignment "));
  CHECK_EQ(rules(R"({"token":"abc"})"), std::string("json_secret_field "));
  CHECK_EQ(rules(R"([{"type":"function_call","arguments":"{\"token\":\"abc\"}"}])"), std::string("json_secret_field "));
  CHECK_EQ(rules(R"({")" + key + R"(":1})"), std::string("provider_api_key "));
  // How a string is written in JSON does not count, and neither does what was taken out before.
  for (const char *clean : {R"({"content":"DB_PASSWORD = os.environ[\"DB_PASSWORD\"]\n"})", R"({"arguments":"{\"content\":\"A_TOKEN = os.environ[\\\"A_TOKEN\\\"]\"}"})",
                            R"({"old":"DB_PASSWORD=[REDACTED:env_assignment]","token":"[REDACTED:json_secret_field]"})", R"({"token":5,"a":null})", "[]"})
    CHECK_EQ(rules(clean), std::string());
}

static void test_what_is_said_about_a_credential_is_none_itself() {
  std::string many(24, 'a');
  std::vector<std::string> seen;
  for (const std::string &text : {"sk-" + many, "MY_TOKEN=" + many, "Bearer " + many, "https://me:" + many + "@host", std::string("eyJhbGciOiJI.eyJzdWIiOiIx.SflKxwRJSMeK"),
                                  std::string("{\"password\":\"pw\"}"), std::string("-----BEGIN PRIVATE KEY-----\nx\n")}) {
    ModelReply reply;
    Out args;
    args.obj().kv("content", text).end();
    reply.calls.push_back({"id", "write_file", args.take()});
    std::string shapes = shapes_in_calls(reply), message = ask_without(shapes);
    CHECK(!shapes.empty() && std::find(seen.begin(), seen.end(), shapes) == seen.end());
    CHECK_EQ(redact(message), message);
    CHECK(message.find(text) == std::string::npos);
    seen.push_back(shapes);
  }
}

static void test_head_and_tail() {
  HeadTail keep(10, 20);
  std::string all;
  for (int i = 0; i < 500; i++) {
    std::string line = cat({"line ", num(i), "\n"});
    all += line;
    keep.feed(line);
  }
  CHECK_EQ(keep.total(), all.size());
  CHECK(keep.cut());
  std::string shown = keep.render("[cut]");
  CHECK(shown.starts_with("line 0\nlin\n[cut]\n"));
  CHECK(shown.ends_with("line 498\nline 499\n"));
  HeadTail small(10, 20);
  small.feed("abcdefghijklmno");
  CHECK_EQ(small.render("[cut]"), std::string("abcdefghijklmno"));
}

static Task<Unit> count_after(int ms, int *count, Cancel *cancel, Group *group) {
  if (co_await loop().sleep(static_cast<u64>(ms), cancel) == Woke::timeout) ++*count;
  group->done();
  co_return Unit{};
}

static void test_loop_timers_and_cancel() {
  run_loop([]() -> Task<Unit> {
    int fired = 0;
    Group group;
    Cancel parent, child(&parent);
    for (int i = 0; i < 1000; i++) {
      group.add();
      loop().spawn(count_after(i % 2 == 0 ? 5 : 60000, &fired, &child, &group));
    }
    u64 start = mono_ms();
    (void)co_await loop().sleep(40);
    CHECK_EQ(fired, 500);
    parent.fire();
    (void)co_await group.wait();
    CHECK_EQ(fired, 500);
    CHECK(mono_ms() - start < 5000);
    CHECK(child.fired());
    // A scope that has fired stops the next wait at once.
    CHECK(co_await loop().sleep(60000, &child) == Woke::cancelled);
    co_return Unit{};
  });
}

static void test_loop_pipes_and_offload() {
  run_loop([]() -> Task<Unit> {
    int ends[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, ends) == 0);
    LoopFd a(ends[0]), b(ends[1]);
    CHECK(co_await loop().readable(a.get(), mono_ms() + 10) == Woke::timeout);
    CHECK(write(b.get(), "x", 1) == 1);
    CHECK(co_await loop().readable(a.get(), mono_ms() + 1000) == Woke::ready);
    char c;
    CHECK(read(a.get(), &c, 1) == 1);
    CHECK(co_await loop().writable(a.get(), mono_ms() + 1000) == Woke::ready);
    // The number of a closed descriptor is used again; the loop must not mistake the new one.
    int old = a.get();
    a.reset();
    b.reset();
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, ends) == 0);
    LoopFd d(ends[0]), e(ends[1]);
    CHECK_EQ(d.get(), old);
    CHECK(write(e.get(), "y", 1) == 1);
    CHECK(co_await loop().readable(d.get(), mono_ms() + 1000) == Woke::ready);
    std::vector<Task<int>> work;
    int sum = 0;
    for (int i = 0; i < 50; i++) {
      std::function<int()> square = [i] { return i * i; };
      sum += co_await loop().offload(std::move(square));
    }
    CHECK_EQ(sum, 40425);
    co_return Unit{};
  });
}

static void test_semaphore() {
  run_loop([]() -> Task<Unit> {
    auto gate = std::make_shared<Semaphore>(3);
    auto peak = std::make_shared<int>(0);
    auto now = std::make_shared<int>(0);
    Group group;
    for (int i = 0; i < 20; i++) {
      group.add();
      loop().spawn([](std::shared_ptr<Semaphore> gate, std::shared_ptr<int> peak, std::shared_ptr<int> now,
                      Group *group) -> Task<Unit> {
        CHECK(co_await gate->acquire(nullptr));
        *peak = std::max(*peak, ++*now);
        (void)co_await loop().sleep(2);
        --*now;
        gate->release();
        group->done();
        co_return Unit{};
      }(gate, peak, now, &group));
    }
    (void)co_await group.wait();
    CHECK_EQ(*peak, 3);
    CHECK_EQ(gate->free(), 3);
    gate->resize(-3);
    Cancel stop;
    loop().spawn([](Cancel *stop) -> Task<Unit> {
      (void)co_await loop().sleep(5);
      stop->fire();
      co_return Unit{};
    }(&stop));
    CHECK(!co_await gate->acquire(&stop));
    co_return Unit{};
  });
}

static Command shell(sv script) {
  Command command;
  command.argv = {"/bin/sh", "-c", std::string(script)};
  command.env = command_env();
  return command;
}

static void test_processes() {
  run_loop([]() -> Task<Unit> {
    std::string out, err;
    OnOutput keep = [&](bool is_err, sv bytes) { (is_err ? err : out) += bytes; };
    Command command = shell("read line; echo \"got $line\"; echo oops >&2; exit 3");
    command.input = "hello\n";
    Exit exit = co_await run_command(command, keep, nullptr);
    CHECK_EQ(out, std::string("got hello\n"));
    CHECK_EQ(err, std::string("oops\n"));
    CHECK_EQ(exit.code, 3);
    CHECK(!exit.good());

    out.clear();
    exit = co_await run_command(shell("head -c 3000000 /dev/zero | tr '\\0' x"), keep, nullptr);
    CHECK_EQ(out.size(), size_t{3000000});
    CHECK(exit.good());

    Command slow = shell("trap '' TERM; sleep 30");
    slow.timeout_ms = 50;
    u64 start = mono_ms();
    exit = co_await run_command(slow, {}, nullptr);
    CHECK(exit.timed_out);
    CHECK(mono_ms() - start < 6000);

    Cancel cancel;
    loop().spawn([](Cancel *cancel) -> Task<Unit> {
      (void)co_await loop().sleep(30);
      cancel->fire();
      co_return Unit{};
    }(&cancel));
    start = mono_ms();
    exit = co_await run_command(shell("sleep 30"), {}, &cancel);
    CHECK(exit.cancelled);
    CHECK(mono_ms() - start < 3000);

    Command missing;
    missing.argv = {"/no/such/program"};
    exit = co_await run_command(missing, {}, nullptr);
    CHECK(exit.spawn_errno != 0);
    co_return Unit{};
  });
}

static void test_command_env_holds_no_keys() {
  setenv("MY_API_KEY", "k", 1);
  setenv("GITHUB_TOKEN", "t", 1);
  setenv("DATABASE_URL", "postgres://me:pw@db/x", 1);
  setenv("PLAIN_SETTING", "v", 1);
  allow_env("PLAIN_SETTING");
  bool plain = false;
  for (const std::string &entry : command_env()) {
    CHECK(!entry.starts_with("MY_API_KEY=") && !entry.starts_with("GITHUB_TOKEN="));
    CHECK(!entry.starts_with("DATABASE_URL="));
    plain |= entry == "PLAIN_SETTING=v";
  }
  CHECK(plain);
}

static void test_budget() {
  auto top = std::make_shared<Budget>(BudgetLimits{0, 0, 1000, 0});
  Budget one({}, top), two({}, top);
  CHECK(bool(one.admit({100, 600})));
  Status refused = two.admit({100, 600});  // what is in flight elsewhere counts
  CHECK(!refused && refused.error().code == "budget_cost");
  one.settle({100, 600}, 50, 100);
  CHECK(bool(two.admit({100, 600})));
  CHECK_EQ(top->requests(), 2);
  two.settle({100, 600}, std::nullopt, std::nullopt);  // unknown use counts as all of the hold
  CHECK(!top->cost());  // so the total is no longer known,
  Status full = one.admit({1, 301});
  CHECK(!full && full.error().code == "budget_cost");  // but the ceiling still counts the most it can be: 700
  CHECK(bool(one.admit({1, 300})));
  CHECK(!one.admit({100, std::nullopt}));  // no price, no ceiling
  Budget few(BudgetLimits{1, 0, 0, 0});
  CHECK(bool(few.admit({})));
  CHECK_EQ(few.admit({}).error().code, std::string("budget_requests"));
}

static void test_a_request_that_is_not_on_record_is_not_sent() {
  run_loop([]() -> Task<Unit> {
    setenv("RECODE_LOCAL_CHAT_URL", "http://127.0.0.1:1", 1);  // where nobody listens: sending would be "unreachable"
    auto connection = connect("local");
    CHECK(bool(connection));
    Cancel cancel;
    for (bool full_disk : {true, false}) {
      auto budget = std::make_shared<Budget>();
      ModelRequest request;
      request.connection = &*connection;
      request.head = std::make_shared<const std::string>("{");
      request.tail = "}";
      request.model = "claude-haiku-5-5";
      request.max_output = request.input_bound = 1000;
      request.max_retries = 0;
      u64 most = 0;
      std::optional<Spent> spent;
      request.before = [&](Budget::Hold hold) -> Task<Status> {
        most = hold.cost.value_or(0);
        if (!full_disk) cancel.fire();
        co_return full_disk ? Status(fail("no_space", {"the disk is full"})) : ok();
      };
      request.after = [&](const Spent &one) { spent = one; };
      ModelOutcome outcome = co_await ask_model(std::move(request), budget, {}, {}, &cancel);
      CHECK_EQ(outcome.code(), std::string(full_disk ? "error" : "cancelled"));
      CHECK(!full_disk || outcome.message == "not sent: the disk is full");
      CHECK(most > 0 && spent && spent->exact && spent->tokens == 0 && spent->cost == 0);  // known to be nothing
      CHECK(budget->cost() == std::optional<u64>(0));
    }
    co_return Unit{};
  });
}

static void test_prices() {
  const ModelInfo *haiku = model_info("claude-haiku-5-5");
  CHECK(haiku != nullptr);
  CHECK(model_info("claude-haiku-5-5-latest") == nullptr);
  CHECK_EQ(*cost_micro_usd(haiku, {1000000 / 20, 1000, std::nullopt, std::nullopt}), 5000 + 500);
  CHECK_EQ(*cost_micro_usd(haiku, {200000, 0, std::nullopt, std::nullopt}), 100000);  // a long prompt costs more
  CHECK(!cost_micro_usd(haiku, {std::nullopt, 5, std::nullopt, std::nullopt}));
  CHECK(!cost_micro_usd(nullptr, {1, 1, std::nullopt, std::nullopt}));
}

int main() {
  RUN(test_json_accepts_and_refuses);
  RUN(test_json_knows_what_is_named_twice);
  RUN(test_json_reads);
  RUN(test_json_writes_what_it_reads);
  RUN(test_what_is_no_character_is_mended);
  RUN(test_simd_scan_matches_the_plain_one);
  RUN(test_events_in_any_pieces);
  RUN(test_replies_in_any_pieces);
  RUN(test_redaction);
  RUN(test_redaction_agrees_with_recode);
  RUN(test_redaction_while_it_is_written);
  RUN(test_secrets_that_cannot_be_taken_out);
  RUN(test_what_is_said_about_a_credential_is_none_itself);
  RUN(test_head_and_tail);
  RUN(test_loop_timers_and_cancel);
  RUN(test_loop_pipes_and_offload);
  RUN(test_semaphore);
  RUN(test_processes);
  RUN(test_command_env_holds_no_keys);
  RUN(test_budget);
  RUN(test_a_request_that_is_not_on_record_is_not_sent);
  RUN(test_prices);
  return check_done("runtime");
}
