// Taking a turn back where that is not plain: files a snapshot no longer records, folders that were empty,
// names that differ only in their case, and a rewind that is done a second time.
#include <fcntl.h>

#include "json.hpp"
#include "project.hpp"

static const Change *change_of(const std::vector<Change> &changes, sv path) {
  auto at = std::find_if(changes.begin(), changes.end(), [&](const Change &c) { return c.path == path; });
  return at != changes.end() ? &*at : nullptr;
}

// --- known before, unknown after ------------------------------------------------------------------

// `turn` makes the snapshot after it lose sight of `file`. Nothing on disk is lost by going back, and it is said.
static void loses_sight_of(sv file, sv turn, bool exact) {
  Project p;
  put(p.at("notes.txt"), "mine\n");
  put(p.at("other.txt"), "other\n");
  CHECK(sh(p.root, "git init -q") == 0);
  as_nobody(p.temp.path, [&] {
    Tree before = p.take();
    CHECK(before.find(file) != nullptr && sh(p.root, turn) == 0);
    Tree after = p.take();
    CHECK(after.find(file) == nullptr && after.is_unknown(file));
    auto changes = p.ws.changes(before, after);
    const Change *change = change_of(changes, file);
    CHECK(change != nullptr && change->status == 'U');
    CHECK(p.ws.diff(before, after, 1 << 20).find(file) != std::string::npos);
    std::string left = get(p.at(file));
    auto undone = exact ? p.ws.restore(before) : p.ws.undo({{before.id, after.id}});
    CHECK(undone && has(undone->conflicts, file) && !has(undone->written, file) && !has(undone->deleted, file));
    CHECK(get(p.at(file)) == left);
  });
}
static void test_what_a_turn_took_out_of_sight_is_named() {
  for (bool exact : {false, true}) {
    loses_sight_of("notes.txt", "echo notes.txt > .gitignore; echo garbage > notes.txt", exact);
    loses_sight_of("notes.txt", "dd if=/dev/zero of=notes.txt bs=1048576 seek=64 count=1", exact);
    loses_sight_of("notes.txt", "echo bad > notes.txt; chmod 000 notes.txt", exact);
  }
}
static void test_what_is_out_of_sight_and_as_it_was_is_no_conflict() {
  Project p;
  put(p.at("same.txt"), "same\n");
  put(p.at("gone.txt"), "gone\n");
  CHECK(sh(p.root, "git init -q") == 0);
  Tree before = p.take();
  CHECK(sh(p.root, "echo '*.txt' > .gitignore; rm gone.txt; echo x > new.txt") == 0);
  Tree after = p.take();
  for (bool exact : {false, true}) {
    auto undone = exact ? p.ws.restore(before) : p.ws.undo({{before.id, after.id}});
    CHECK(undone && undone->conflicts.empty());
    CHECK_EQ(get(p.at("same.txt")), std::string("same\n"));
    CHECK_EQ(get(p.at("gone.txt")), std::string("gone\n"));  // where nothing is, nothing can be lost
    CHECK(sh(p.root, "echo '*.txt' > .gitignore; rm gone.txt; echo x > new.txt") == 0);
  }
}

// --- folders --------------------------------------------------------------------------------------

static void test_a_folder_that_was_empty_stays() {
  for (bool exact : {false, true}) {
    for (int step = 0; step < 100; step++) {
      Project p;
      put(p.at("keep.txt"), "k\n");
      CHECK(mkdir(p.at("logs").c_str(), 0755) == 0);
      Tree before = p.take();
      usleep(20000);
      put(p.at("logs/run.log"), "log\n");
      put(p.at("logs/deep/more.log"), "log\n");
      put(p.at("made/more/a.txt"), "made\n");
      Tree after = p.take();
      pid_t child = fork();
      if (child == 0) {
        Workspace::crash_at = step;
        auto back = exact ? p.ws.restore(before) : p.ws.undo({{before.id, after.id}});
        _exit(back ? 0 : 1);
      }
      int status = 0;
      waitpid(child, &status, 0);
      CHECK(bool(p.ws.recover()));
      if (WIFEXITED(status) && (WEXITSTATUS(status) == 0 || step > 1)) {
        CHECK(is_dir(p.at("logs")) && list_dir(p.at("logs")).empty());
        CHECK(!exists(p.at("made")));
      }
      if (step > 0 && WIFEXITED(status) && WEXITSTATUS(status) == 0) break;
    }
  }
}
// Made by the person after the first turn. Going back behind both takes only what the second put into it.
static void test_a_folder_the_person_made_between_two_turns_stays() {
  Project p;
  put(p.at("a.txt"), "0\n");
  Tree b1 = p.take();
  put(p.at("a.txt"), "1\n");
  Tree a1 = p.take();
  CHECK(mkdir(p.at("mine").c_str(), 0755) == 0);
  usleep(20000);
  Tree b2 = p.take();
  usleep(20000);
  put(p.at("mine/x"), "x\n");
  Tree a2 = p.take();
  auto undone = p.ws.undo({{b1.id, a1.id}, {b2.id, a2.id}});
  CHECK(undone && undone->conflicts.empty() && is_dir(p.at("mine")) && list_dir(p.at("mine")).empty());
}

// --- names ----------------------------------------------------------------------------------------

static void test_a_name_that_changes_only_its_case_is_seen_and_taken_back() {
  for (bool git : {false, true}) {
    for (bool exact : {false, true}) {
      Project p;
      put(p.at("notes.txt"), "mine\n");
      put(p.at("src/deep/x.c"), "x\n");
      put(p.at("src/y.c"), "y\n");
      if (git) CHECK(sh(p.root, "git init -q && git add -A && git -c user.name=a -c user.email=a@b commit -qm x") == 0);
      Tree before = p.take();
      CHECK(rename(p.at("notes.txt").c_str(), p.at("NOTES.txt").c_str()) == 0);
      CHECK(rename(p.at("src/deep").c_str(), p.at("src/Deep").c_str()) == 0);
      Tree after = p.take();
      auto changes = p.ws.changes(before, after);
      for (sv gone : {sv("notes.txt"), sv("src/deep/x.c")}) CHECK(change_of(changes, gone) && change_of(changes, gone)->status == 'D');
      for (sv made : {sv("NOTES.txt"), sv("src/Deep/x.c")}) CHECK(change_of(changes, made) && change_of(changes, made)->status == 'A');
      CHECK(p.take().id == after.id && p.ws.load(after.id));
      auto back = exact ? p.ws.restore(before) : p.ws.undo({{before.id, after.id}});
      CHECK(back && back->conflicts.empty());
      CHECK(has(list_dir(p.root), "notes.txt") && has(list_dir(p.at("src")), "deep"));
      CHECK_EQ(get(p.at("notes.txt")), std::string("mine\n"));
      CHECK_EQ(get(p.at("src/deep/x.c")), std::string("x\n"));
      CHECK(p.take().id == before.id);
    }
  }
}

// What the person has done with it since is not lost, whatever it is called now.
static void test_a_renamed_file_that_was_edited_since_is_left() {
  Project p;
  put(p.at("notes.txt"), "mine\n");
  CHECK(sh(p.root, "git init -q && git add -A") == 0);
  Tree before = p.take();
  CHECK(rename(p.at("notes.txt").c_str(), p.at("NOTES.txt").c_str()) == 0);
  Tree after = p.take();
  put(p.at("NOTES.txt"), "typed since\n");
  auto undone = p.ws.undo({{before.id, after.id}});
  CHECK(undone && has(undone->conflicts, "NOTES.txt") && undone->deleted.empty());
  CHECK_EQ(get(p.at("NOTES.txt")), std::string("typed since\n"));
}
static void test_a_name_in_another_case_is_applied() {
  Project p;
  put(p.at("notes.txt"), "mine\n");
  Tree base = p.take();
  CHECK(bool(p.ws.clone(base, p.temp / "there", false)));
  Workspace there = *Workspace::open(p.temp / "there", p.temp / "store");
  CHECK(rename((p.temp / "there/notes.txt").c_str(), (p.temp / "there/NOTES.txt").c_str()) == 0);
  auto applied = p.ws.apply(base, *there.capture(), true);
  CHECK(applied && applied->conflicts.empty() && has(list_dir(p.root), "NOTES.txt"));
}

// --- a second time --------------------------------------------------------------------------------

static void test_what_already_is_as_wanted_is_no_conflict() {
  for (int half : {0, 1, 2}) {
    Project p;
    for (sv name : {sv("a"), sv("b"), sv("c")}) put(p.at(name), "0\n");
    Tree b1 = p.take();
    for (sv name : {sv("a"), sv("b"), sv("new")}) put(p.at(name), "1\n");
    Tree a1 = p.take();
    for (sv name : {sv("a"), sv("c")}) put(p.at(name), "2\n");
    Tree a2 = p.take();
    std::vector<TurnSpan> turns{{b1.id, a1.id}, {a1.id, a2.id}};
    if (half > 0) CHECK(bool(p.ws.undo(turns)));
    if (half > 1) put(p.at("b"), "1\n"), put(p.at("a"), "typed since\n");
    auto again = p.ws.undo(turns);
    CHECK(again && again->conflicts.size() == (half > 1) && again->written.size() == (half == 0 ? 3u : half == 1 ? 0u : 1u));
    CHECK_EQ(get(p.at("a")), std::string(half > 1 ? "typed since\n" : "0\n"));
    for (sv name : {sv("b"), sv("c")}) CHECK_EQ(get(p.at(name)), std::string("0\n"));
    CHECK(!exists(p.at("new")));
  }
}

// --- the cases that recode is checked against too (crates/recode-ext/tests/shared_undo.rs) ----------

using Listing = std::map<std::string, std::string>;
// Everything in the project but git's own folder. `/` ends the name of an empty folder, `*` one of a file that can be
// run, and the text of a link is where it leads.
static void list_into(Listing &found, const std::string &root, const std::string &below) {
  auto names = list_dir(below.empty() ? root : cat({root, "/", below}));
  if (names.empty() && !below.empty()) found[below + "/"] = "";
  for (const std::string &name : names) {
    if (name == ".git") continue;
    std::string path = below.empty() ? name : cat({below, "/", name}), full = cat({root, "/", path});
    struct stat st{};
    CHECK(lstat(full.c_str(), &st) == 0);
    if (S_ISDIR(st.st_mode)) {
      list_into(found, root, path);
    } else if (S_ISLNK(st.st_mode)) {
      char to[1024];
      ssize_t size = readlink(full.c_str(), to, sizeof to);
      found[path] = cat({"-> ", sv(to, size > 0 ? static_cast<size_t>(size) : 0)});
    } else {
      found[path + (st.st_mode & 0100 ? "*" : "")] = get(full);
    }
  }
}
static Listing listing(const Project &p) {
  Listing found;
  list_into(found, p.root, "");
  return found;
}
static std::string shown(const Listing &files) {
  std::string text;
  for (const auto &[name, content] : files) text += cat({"\n    ", name, ": ", content});
  return text;
}
static std::vector<std::string> texts(Json list) {
  std::vector<std::string> found;
  list.each([&](Json one) { found.push_back(one.str()); });
  return found;
}
static void test_files_go_back_as_in_recode() {
  auto text = read_file("../crates/recode-tape/tests/recode-going-back-v1.json");
  CHECK(bool(text));
  auto doc = json_parse(*text);
  int seen = 0;
  (*doc)["cases"].each([&](Json one) {
    Project p;
    CHECK(sh(p.root, one["start"].str()) == 0);
    Listing wanted = listing(p);
    std::vector<TurnSpan> turns;
    one["steps"].each([&](Json step) {
      auto parts = texts(step);
      bool is_turn = parts[0] == "turn";
      CHECK(is_turn || parts[0] == "person");
      std::string before = is_turn ? p.take().id : "";
      CHECK(sh(p.root, parts[1]) == 0);
      if (is_turn) turns.push_back({before, p.take().id});
    });
    turns.erase(turns.begin(), turns.end() - static_cast<long>(*one["back"].count()));
    auto back = p.ws.undo(turns);
    CHECK(bool(back));
    Json want = one["solo"];
    if (want["files"].str() != "as at the start") {
      wanted.clear();
      want["files"].members([&](std::string name, Json content) { wanted[std::move(name)] = content.str(); });
    }
    CHECK_EQ(cat({one["name"].str(), shown(listing(p))}), cat({one["name"].str(), shown(wanted)}));
    CHECK(back && back->conflicts == texts(want["left"]));
    seen++;
  });
  CHECK(seen >= 24);
}

int main() {
  RUN(test_files_go_back_as_in_recode);
  RUN(test_what_a_turn_took_out_of_sight_is_named);
  RUN(test_what_is_out_of_sight_and_as_it_was_is_no_conflict);
  RUN(test_a_folder_that_was_empty_stays);
  RUN(test_a_folder_the_person_made_between_two_turns_stays);
  RUN(test_a_name_that_changes_only_its_case_is_seen_and_taken_back);
  RUN(test_a_renamed_file_that_was_edited_since_is_left);
  RUN(test_a_name_in_another_case_is_applied);
  RUN(test_what_already_is_as_wanted_is_no_conflict);
  return check_done("undo");
}
