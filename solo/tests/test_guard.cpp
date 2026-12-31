// What no mode allows, checked against the cases that Rust's copy of these rules is checked against
// too (crates/recode-gate/tests/shared_safety.rs): guarded files, key stores that commands may not
// read, and what becomes of a command line in each mode. Nothing here runs a command.
#include <sys/stat.h>
#include <unistd.h>

#include <algorithm>
#include <map>

#include "check.hpp"
#include "gate.hpp"
#include "guard.hpp"
#include "tools.hpp"

using namespace solo;

static std::string home, project;

static std::string replaced(std::string text, sv from, sv to) {
  for (size_t at = 0; (at = text.find(from, at)) != std::string::npos; at += to.size()) text.replace(at, from.size(), to);
  return text;
}
static std::string filled(std::string text) {
  text = replaced(std::move(text), "{config}", home + "/.config/recode");
  text = replaced(std::move(text), "{data}", home + "/.local/share/recode");
  return replaced(replaced(std::move(text), "{home}", home), "{project}", project);
}
// The path a case means: `~/x` is in the home folder, `x` in the project.
static std::string placed(const std::string &given) {
  std::string path = filled(given);
  if (path.starts_with('~')) return home + path.substr(1);
  return path.starts_with('/') ? path : cat({project, "/", path});
}
static std::string make_file(const std::string &path) {
  CHECK(bool(make_dirs(std::string(dir_name(path)))));
  CHECK(bool(write_file_atomic(path, "x")));
  return path;
}

static int each_case(sv file, sv list, const std::function<void(Json, const std::string &)> &body, sv cases = "cases") {
  auto text = read_file(cat({"../crates/recode-tape/tests/", file}));
  std::string held = text ? *text : "";
  auto doc = json_parse(held);
  CHECK(bool(doc));
  int seen = 0;
  if (doc) (*doc)[cases].each([&](Json one) {
    one[list].each([&](Json item) {
      body(one, item.str());
      seen++;
    });
  });
  return seen;
}

static void test_files_are_guarded_as_in_recode() {
  auto check = [](Json one, const std::string &given) {
    std::string path = placed(given), root = project;
    // The tools stay in the project, so what is elsewhere is reached only from a project there.
    if (path.starts_with(home + "/")) root = home;
    if (path.starts_with("/etc/")) root = "/etc";
    auto relative = inside(root, path);
    Guard guard = relative ? guard_of(root, *relative) : Guard::none;
    bool refused = relative ? guard != Guard::none : relative.error().code == "guarded";
    CHECK_EQ(cat({given, ": ", refused ? "refuse" : "allow"}), cat({given, ": ", one["solo"].str()}));
  };
  CHECK(each_case("recode-guarded-files-v1.json", "paths", check) > 120);
  CHECK(each_case("recode-guarded-files-v1.json", "paths", check, "home_cases") > 25);
}

// A command that names one of these is asked about, not refused: it is outside every other project.
static void test_the_longer_list_is_for_the_tools_in_a_home_folder() {
  std::string agent = home + "/Library/LaunchAgents/me.plist";
  CHECK(guard_of(home, "Library/LaunchAgents/me.plist") == Guard::runs);
  CHECK(guard_of(std::string(dir_name(home)), "home/Library/LaunchAgents/me.plist") == Guard::runs);
  CHECK(guard_at(home, agent) == Guard::none);
  CHECK(guard_of(home + "/Library", "LaunchAgents/me.plist") == Guard::none);
  CHECK(kept_at_home(project).empty() && kept_at_home(home + "/code").empty());
  auto kept = kept_at_home(home);
  CHECK(std::find(kept.begin(), kept.end(), home + "/Library") != kept.end());
}

static void test_its_own_copies_of_a_project_are_not_guarded() {
  std::string data = home + "/.local/share/recode/solo";
  for (sv copy : {sv("/swarms/swarm_1/copies/2"), sv("/workspaces/solo_1")}) {
    CHECK(guard_of(data + std::string(copy), "src/main.rs") == Guard::none);
    CHECK(guard_of(data + std::string(copy), ".env") == Guard::keys);
    CHECK(guard_of(data + std::string(copy), ".recode/settings.json") == Guard::runs);
  }
  CHECK(guard_of(data, "swarms/swarm_1/copies/2/src/main.rs") == Guard::keys);
  CHECK(guard_of(data + "/sessions", "solo_1/journal.jsonl") == Guard::keys);
}

static void test_key_stores_are_hidden_as_in_recode() {
  sv file = "recode-key-stores-v1.json";
  each_case(file, "paths", [](Json, const std::string &given) { make_file(placed(given)); });
  auto text = read_file(cat({"../crates/recode-tape/tests/", file}));
  Json(*text)["links"].members([](std::string link, Json target) {
    std::string path = placed(link);
    CHECK(bool(make_dirs(std::string(dir_name(path)))));
    CHECK(symlink(placed(target.str()).c_str(), path.c_str()) == 0);
  });
  std::vector<std::string> hidden = key_stores(project);
  int seen = each_case(file, "paths", [&](Json one, const std::string &given) {
    std::string path = placed(given);
    bool found = false;
    for (const std::string &store : hidden) found |= path == store || path.starts_with(store + "/");
    CHECK_EQ(cat({given, ": ", found ? "hidden" : "readable"}), cat({given, ": ", one["solo"].str()}));
  });
  CHECK(seen > 30);
}

static void test_commands_are_answered_as_in_recode() {
  // The strongest yes there is: a rule that allows everything must not lift what is refused.
  Gate rules;
  rules.rules = {{"*", "", "allow"}};
  std::map<std::string, sv> codes{{"destroys", "catastrophic_command"}, {"guarded", "guarded"}, {"publishes", "publishes"}};
  int seen = each_case("recode-command-guard-v1.json", "commands", [&](Json one, const std::string &given) {
    std::string command = filled(given), shown;
    json_quote(shown, given);
    std::vector<std::string> want;
    one["solo"].each([&](Json answer) { want.push_back(answer.str()); });
    if (want.empty()) want.assign(3, one["solo"].str());
    for (int mode = 0; mode < 3; mode++) {
      Gate gate;
      gate.mode = static_cast<GateMode>(mode);
      Verdict verdict = gate.check("execute_command", Effect::command, command, project);
      sv answer = verdict.kind == Verdict::Kind::allow ? "run" : verdict.kind == Verdict::Kind::ask ? "ask" : "refuse";
      CHECK_EQ(cat({gate_name(gate.mode), " ", shown, ": ", answer}), cat({gate_name(gate.mode), " ", shown, ": ", want[static_cast<size_t>(mode)]}));
      if (answer == "refuse") CHECK_EQ(verdict.code, std::string(codes[one["rule"].str()]));
      bool lifted = rules.check("execute_command", Effect::command, command, project).kind == Verdict::Kind::allow;
      CHECK(lifted == (want[2] != "refuse"));
    }
  });
  CHECK(seen > 350);
}

static std::string many(int times, sv text) {
  std::string out;
  while (times-- > 0) out += text;
  return out;
}

// Each of these would take minutes or all memory if the work on one line had no limit. What is too
// tangled to follow is refused, not let through.
static void test_a_hostile_line_is_refused_soon() {
  for (const std::string &line : {many(200000, "${"), many(200000, "cd a;"), many(100000, "rm a;"), cat({"a=xxxxxxxxxxxxxxxx;", many(200, "a=$a$a;")}),
                                  cat({"a=xxxxxxxxxxxxxxxx;", many(200, "a=$(echo $a $a);")})}) {
    auto harm = harm_of(line, project, project);
    CHECK(harm && harm->code == "catastrophic_command");
  }
  CHECK(bool(harm_of(cat({many(5000, "("), "rm -rf ~", many(5000, ")")}), project, project)));
  // A long word that is written out is only a long word.
  CHECK(!harm_of(cat({"echo ", many(100000, "x"), "$HOME"}), project, project));
  CHECK(!harm_of(cat({"touch", many(2000, " src/file.txt")}), project, project));
}

int main() {
  TempDir base;
  char *real = realpath(base.path.c_str(), nullptr);
  home = cat({real, "/home"});
  project = cat({real, "/project"});
  free(real);
  CHECK(bool(make_dirs(home)) && bool(make_dirs(project)));
  setenv("HOME", home.c_str(), 1);
  for (const char *name : {"RECODE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"}) unsetenv(name);
  RUN(test_files_are_guarded_as_in_recode);
  RUN(test_the_longer_list_is_for_the_tools_in_a_home_folder);
  RUN(test_its_own_copies_of_a_project_are_not_guarded);
  RUN(test_key_stores_are_hidden_as_in_recode);
  RUN(test_commands_are_answered_as_in_recode);
  RUN(test_a_hostile_line_is_refused_soon);
  return check_done("guard");
}
