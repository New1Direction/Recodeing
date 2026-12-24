// The table of methods is what every client gets. These tests hold the terminal to it: whatever
// the protocol can do has a command, and every command makes a request the protocol knows.
#include <map>
#include <set>

#include "check.hpp"
#include "engine.hpp"
#include "tui.hpp"

using namespace solo;

static void test_every_method_has_a_command() {
  std::set<std::string> reached;
  // One line for each command as a person would type it.
  for (sv line : {sv("/about"), sv("/help"), sv("/stats"), sv("/quit"), sv("/sessions"), sv("/new"), sv("/new /tmp"), sv("/resume solo_1"), sv("/events 5"),
                  sv("/swarm status"), sv("/swarm cancel"), sv("/swarm apply 3"), sv("/models"), sv("/models openai"), sv("/status"), sv("/close"), sv("/stop"),
                  sv("/wait"), sv("/turns"), sv("/ps"), sv("/snapshot"), sv("/now do it"), sv("/yes"), sv("/no"), sv("/always"), sv("/rewind 2"),
                  sv("/rewind 2 chat"), sv("/rewind 2 exact"), sv("/fork"), sv("/fork 2 /tmp/x"), sv("/diff"), sv("/diff s_a s_b src/x"), sv("/restore s_a one two"),
                  sv("/prune 5"), sv("/kill cmd_1"), sv("/wake 60 tea is ready"), sv("/wake file a.txt"), sv("/wake pr 12"), sv("/wake run 34"), sv("/receipt"),
                  sv("/receipt 3"), sv("/hooks"), sv("/hooks trust abc"), sv("/model openai:gpt-6-sol"), sv("/model x"), sv("/effort high"), sv("/gate ask"),
                  sv("/budget $2.50"), sv("/set verify cargo test --all"), sv("/set network on")}) {
    SlashRequest request = parse_slash(line, "solo_x", "ask_1");
    CHECK_EQ(request.error, std::string());
    auto params = json_parse(request.params);
    CHECK(params && params->is_object());
    bool known = false;
    for (const Method &method : methods()) known |= method.name == request.method;
    CHECK(known);
    if (!known) printf("  %s -> %s\n", std::string(line).c_str(), request.method.c_str());
    reached.insert(request.method);
    if (params && (*params)["settings"]) {
      Settings settings;
      Status read = settings.read((*params)["settings"]);
      CHECK(bool(read));
    }
  }
  reached.insert("turn.send");    // plain text
  reached.insert("swarm.start");  // reads a file; see below
  for (const Method &method : methods()) {
    CHECK(!method.slash.empty());
    CHECK(reached.count(std::string(method.name)) == 1);
    if (reached.count(std::string(method.name)) == 0) printf("  no command reaches %s\n", std::string(method.name).c_str());
  }
}

static void test_commands_carry_what_was_typed() {
  auto params = [](sv line) { return parse_slash(line, "S", "A").params; };
  CHECK_EQ(params("/rewind 3 chat"), std::string(R"({"session":"S","turn":3,"files":false,"exact":false})"));
  CHECK_EQ(params("/diff s_a src/x"), std::string(R"({"session":"S","from":"s_a","path":"src/x"})"));
  CHECK_EQ(params("/budget 2.5"), std::string(R"({"session":"S","settings":{"max_cost_micro_usd":2500000}})"));
  CHECK_EQ(params("/set verify cargo test --all"), std::string(R"({"session":"S","settings":{"verify":"cargo test --all"}})"));
  CHECK_EQ(params("/model openai:gpt-6-sol"), std::string(R"({"session":"S","settings":{"provider":"openai","model":"gpt-6-sol"}})"));
  CHECK_EQ(params("/wake 60 tea is ready"), std::string(R"({"session":"S","event":"timer","seconds":60,"note":"tea is ready"})"));
  CHECK_EQ(params("/call stats"), std::string("{}"));
  TempDir temp;
  CHECK(bool(write_file_atomic(temp / "spec.json", R"({"task":"t"})")));
  SlashRequest swarm = parse_slash("/swarm " + (temp / "spec.json"), "S", "");
  CHECK_EQ(swarm.method, std::string("swarm.start"));
  for (sv bad : {sv("/rewind"), sv("/rewind x"), sv("/budget free"), sv("/restore x"), sv("/nope"), sv("/kill"), sv("/swarm nofile"), sv("/set"), sv("/call x {bad")})
    CHECK(!parse_slash(bad, "S", "").error.empty());
  CHECK(!parse_slash("/yes", "S", "").error.empty());  // nothing was asked
}

static void test_settings_round_trip() {
  Settings settings;
  auto changes = json_parse(R"({"provider":"openai","model":"m","gate":"free","booth":false,"max_seconds":90,"verify":"x","max_cost_micro_usd":5})");
  CHECK(bool(settings.read(*changes)));
  Out out;
  out.obj();
  settings.write(out);
  out.end();
  Settings back;
  CHECK(bool(back.read(Json(out.text()))));
  Out again;
  again.obj();
  back.write(again);
  again.end();
  CHECK_EQ(out.text(), again.text());
  CHECK_EQ(back.budget.wall_ms, 90000);
  for (sv bad : {sv(R"({"gate":"maybe"})"), sv(R"({"booth":"yes"})"), sv(R"({"max_requests":-1})"), sv(R"({"typo":1})"), sv(R"({"provider":"nobody"})")}) {
    Status read = back.read(*json_parse(bad));
    CHECK(!read && read.error().code == "bad_setting");
  }
}

static void test_the_gate() {
  Gate gate;
  using Kind = Verdict::Kind;
  auto kind = [&](sv tool, Effect effect, sv subject) { return gate.check(tool, effect, subject).kind; };
  gate.mode = GateMode::workspace;
  CHECK(kind("read_file", Effect::read, "a") == Kind::allow);
  CHECK(kind("patch", Effect::edit, "a") == Kind::allow);
  CHECK(kind("execute_command", Effect::command, "ls") == Kind::ask);
  gate.mode = GateMode::ask;
  CHECK(kind("patch", Effect::edit, "a") == Kind::ask);
  gate.mode = GateMode::free;
  CHECK(kind("execute_command", Effect::command, "ls") == Kind::allow);
  gate.rules = {{"execute_command", "npm publish*", "reject"}, {"patch", "migrations/**", "ask"}, {"execute_command", "ls *", "allow"}};
  CHECK(kind("execute_command", Effect::command, "npm publish --tag a/b") == Kind::reject);
  CHECK(kind("patch", Effect::edit, "migrations/1.sql") == Kind::ask);
  for (sv line : {sv("git push"), sv("git -C x push"), sv("cd a && git push origin main"), sv("true; /usr/bin/git push"), sv("sh -c 'git push -f'"),
                  sv("echo $(git push)"), sv("git -c a=b push"), sv("g\\it push"), sv("\"git\" push"), sv("gh pr merge 3"), sv("env X=1 git push"), sv("git \\\npush"),
                  sv("sh -c \"git\tpush\""), sv("git subtree push --prefix a b c"), sv("gh pr create --fill")})
    CHECK(pushes(line));
  for (sv line : {sv("git stash"), sv("echo git push-notes"), sv("git log --grep=push"), sv("git commit -m push"), sv("npm run push")}) CHECK(!pushes(line));
}

static void test_display_width() {
  CHECK_EQ(display_width("abc"), 3);
  CHECK_EQ(display_width("\x1b[31mab\x1b[0m"), 2);
  CHECK_EQ(display_width("\xE6\x97\xA5\xE6\x9C\xAC"), 4);
  CHECK_EQ(display_width("e\xCC\x81"), 1);
}

int main() {
  RUN(test_every_method_has_a_command);
  RUN(test_commands_carry_what_was_typed);
  RUN(test_settings_round_trip);
  RUN(test_the_gate);
  RUN(test_display_width);
  return check_done("protocol");
}
