// Snapshots: what they hold, what a restore leaves alone, and that a crash at any step of one is
// repaired without losing anybody's work.
#include <fcntl.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#include <functional>
#include <map>

#include "check.hpp"
#include "snapshot.hpp"

using namespace solo;

static void put(const std::string &path, sv text, u32 mode = 0644) {
  (void)make_dirs(std::string(dir_name(path)), 0755);
  CHECK(bool(write_file_atomic(path, text, mode)));
}
static std::string get(const std::string &path) {
  auto text = read_file(path);
  return text ? *text : std::string("(missing)");
}
static int sh(const std::string &folder, sv script) {
  return system(cat({"cd '", folder, "' && { ", script, "; } >/dev/null 2>&1"}).c_str());
}
struct Project {
  TempDir temp;
  std::string root = temp / "project";
  Workspace ws;
  static Workspace make(const TempDir &temp) {
    (void)make_dirs(temp / "project", 0755);
    return *Workspace::open(temp / "project", temp / "store");
  }
  Project() : ws(make(temp)) {}
  std::string at(sv name) const { return cat({root, "/", name}); }
  Tree take() {
    auto tree = ws.capture();
    CHECK(bool(tree));
    return tree ? *tree : Tree{};
  }
};
static bool has(const std::vector<std::string> &list, sv path) {
  return std::find(list.begin(), list.end(), path) != list.end();
}

static void test_capture_and_restore() {
  Project p;
  put(p.at("a.txt"), "one\n");
  put(p.at("dir/run.sh"), "#!/bin/sh\n", 0755);
  put(p.at("dir/deep/b.txt"), "b\n");
  CHECK(symlink("a.txt", p.at("link").c_str()) == 0);
  Tree first = p.take();
  CHECK_EQ(first.entries.size(), 4);
  CHECK_EQ(p.take().id, first.id);  // same content, same name
  CHECK_EQ(p.ws.load(first.id)->entries.size(), 4);

  put(p.at("a.txt"), "two\n");
  unlink(p.at("dir/deep/b.txt").c_str());
  chmod(p.at("dir/run.sh").c_str(), 0644);
  unlink(p.at("link").c_str());
  put(p.at("new/file.txt"), "new\n");
  Tree second = p.take();
  auto changes = p.ws.changes(first, second);
  CHECK_EQ(changes.size(), 5);
  std::string diff = p.ws.diff(first, second, 100000);
  CHECK(diff.find("-one\n+two\n") != std::string::npos);
  CHECK(diff.find("+++ b/new/file.txt\n") != std::string::npos);
  CHECK(diff.find("Mode of dir/run.sh changed") != std::string::npos);

  auto restored = p.ws.restore(first);
  CHECK(bool(restored));
  CHECK(restored->conflicts.empty());
  CHECK_EQ(restored->safety, second.id);
  CHECK_EQ(get(p.at("a.txt")), std::string("one\n"));
  CHECK_EQ(get(p.at("dir/deep/b.txt")), std::string("b\n"));
  CHECK_EQ(get(p.at("link")), std::string("one\n"));
  CHECK(!exists(p.at("new")));  // the folder that became empty is gone too
  struct stat info{};
  CHECK(stat(p.at("dir/run.sh").c_str(), &info) == 0 && (info.st_mode & 0777) == 0755);
  // And a second thought: the restore itself can be undone.
  CHECK(bool(p.ws.restore(*p.ws.load(restored->safety))));
  CHECK_EQ(p.take().id, second.id);
}

static void test_git_is_left_alone() {
  Project p;
  put(p.at("tracked.txt"), "committed\n");
  put(p.at(".gitignore"), "build/\n*.log\n");
  CHECK(sh(p.root, "git init -q && git add -A && git -c user.name=a -c user.email=a@b commit -qm x") == 0);
  put(p.at("staged.txt"), "staged\n");
  CHECK(sh(p.root, "git add staged.txt") == 0);
  put(p.at("tracked.txt"), "uncommitted work\n");
  put(p.at("untracked.txt"), "untracked\n");
  put(p.at("build/out.o"), "object");
  put(p.at("x.log"), "log");
  std::string index = sha256_hex(get(p.at(".git/index")));
  CHECK(sh(p.root, "git status --porcelain > /tmp/solo-status-a; git for-each-ref > ../refs-a") == 0);

  Tree tree = p.take();
  CHECK(tree.find("untracked.txt") && tree.find("staged.txt") && tree.find("tracked.txt"));
  CHECK(!tree.find("build/out.o") && tree.is_unknown("build/out.o") && tree.is_unknown("x.log"));
  CHECK(!tree.is_unknown("buildings"));
  put(p.at("tracked.txt"), "agent\n");
  CHECK(bool(p.ws.restore(tree)));
  CHECK_EQ(get(p.at("tracked.txt")), std::string("uncommitted work\n"));
  CHECK_EQ(get(p.at("build/out.o")), std::string("object"));
  CHECK_EQ(sha256_hex(get(p.at(".git/index"))), index);
  CHECK(sh(p.root, "git for-each-ref | cmp - ../refs-a && git diff --cached --name-only | grep -qx staged.txt") == 0);
  CHECK(sh(p.root, "test $(git stash list | wc -l) = 0") == 0);
}

// The bug this design exists to rule out: a file the first snapshot could not record is not "new"
// when a later one can, and undoing the turn must not delete it.
static void test_unknown_is_never_deleted() {
  Project p;
  put(p.at("keep.txt"), "k\n");
  CHECK(sh(p.root, "git init -q; echo secret.txt > .gitignore") == 0);
  put(p.at("secret.txt"), "was ignored\n");
  std::string big(65u << 20, 'x');
  put(p.at("big.bin"), big);
  Tree before = p.take();
  CHECK(before.is_unknown("secret.txt") && before.is_unknown("big.bin"));
  put(p.at(".gitignore"), "");      // now it is visible
  put(p.at("big.bin"), "small\n");  // and this one now fits
  Tree after = p.take();
  CHECK(after.find("secret.txt") && after.find("big.bin"));
  for (const Change &change : p.ws.changes(before, after)) CHECK_EQ(change.path, std::string(".gitignore"));
  auto undone = p.ws.undo({{before.id, after.id}});
  CHECK(bool(undone));
  CHECK_EQ(get(p.at("secret.txt")), std::string("was ignored\n"));
  CHECK_EQ(get(p.at("big.bin")), std::string("small\n"));
  CHECK(bool(p.ws.restore(before)));
  CHECK_EQ(get(p.at("secret.txt")), std::string("was ignored\n"));
  CHECK_EQ(get(p.at("big.bin")), std::string("small\n"));
}

static void test_undo_keeps_what_the_person_did() {
  Project p;
  for (sv name : {sv("agent.txt"), sv("both.txt"), sv("mine.txt"), sv("later.txt")}) put(p.at(name), "0\n");
  Tree b1 = p.take();
  put(p.at("agent.txt"), "agent 1\n");
  put(p.at("both.txt"), "agent 1\n");
  put(p.at("later.txt"), "agent 1\n");
  Tree a1 = p.take();
  put(p.at("mine.txt"), "mine\n");         // the person works between the turns
  put(p.at("later.txt"), "agent 1\nme\n");
  Tree b2 = p.take();
  put(p.at("agent.txt"), "agent 2\n");
  put(p.at("later.txt"), "agent 1\nme\nagent 2\n");
  put(p.at("made.txt"), "made\n");
  Tree a2 = p.take();
  put(p.at("both.txt"), "agent 1\nme too\n");  // and after them
  put(p.at("my-new.txt"), "new\n");

  auto undone = p.ws.undo({{b1.id, a1.id}, {b2.id, a2.id}});
  CHECK(bool(undone));
  CHECK_EQ(get(p.at("agent.txt")), std::string("0\n"));
  CHECK(!exists(p.at("made.txt")));
  CHECK_EQ(get(p.at("mine.txt")), std::string("mine\n"));
  CHECK_EQ(get(p.at("my-new.txt")), std::string("new\n"));
  CHECK_EQ(get(p.at("both.txt")), std::string("agent 1\nme too\n"));
  CHECK_EQ(get(p.at("later.txt")), std::string("agent 1\nme\n"));  // the agent's last change is gone, the person's is not
  CHECK_EQ(undone->conflicts.size(), 2);
  CHECK(has(undone->conflicts, "both.txt") && has(undone->conflicts, "later.txt"));
}

static void test_files_and_folders_trade_places() {
  Project p;
  put(p.at("x"), "a file\n");
  put(p.at("y/inner"), "in a folder\n");
  Tree first = p.take();
  unlink(p.at("x").c_str());
  put(p.at("x/now/deep"), "folder\n");
  remove_tree(p.at("y"));
  put(p.at("y"), "file\n");
  Tree second = p.take();
  CHECK(bool(p.ws.restore(first)));
  CHECK_EQ(get(p.at("x")), std::string("a file\n"));
  CHECK_EQ(get(p.at("y/inner")), std::string("in a folder\n"));
  CHECK(bool(p.ws.restore(second)));
  CHECK_EQ(p.take().id, second.id);
}

static void test_restore_stays_inside() {
  Project p;
  put(p.at("d/file"), "in\n");
  Tree first = p.take();
  remove_tree(p.at("d"));
  std::string outside = p.temp / "outside";
  put(outside + "/file", "out\n");
  CHECK(symlink(outside.c_str(), p.at("d").c_str()) == 0);
  auto restored = p.ws.restore(first);
  CHECK_EQ(get(outside + "/file"), std::string("out\n"));
  CHECK(restored && restored->conflicts.empty());
  struct stat info{};
  CHECK(lstat(p.at("d").c_str(), &info) == 0 && S_ISDIR(info.st_mode));
  CHECK_EQ(get(p.at("d/file")), std::string("in\n"));
  // A damaged or edited tree is refused by its own name.
  std::string tree_file = cat({p.temp / "store", "/trees/", first.id});
  std::string text = get(tree_file);
  text[text.size() - 3] = '#';
  put(tree_file, text);
  CHECK(!p.ws.load(first.id));
  CHECK(!p.ws.load("../../etc/passwd"));
}

static void test_damaged_store_changes_nothing() {
  Project p;
  put(p.at("a"), "one\n");
  put(p.at("b"), "one b\n");
  Tree first = p.take();
  put(p.at("a"), "two\n");
  put(p.at("b"), "two b\n");
  std::string hex = hash_hex(first.find("b")->hash);
  put(cat({p.temp / "store", "/objects/", hex.substr(0, 2), "/", hex.substr(2)}), "rotten\n");
  auto restored = p.ws.restore(first);
  CHECK(!restored && restored.error().code == "bad_snapshot");
  CHECK_EQ(get(p.at("a")), std::string("two\n"));
  CHECK_EQ(get(p.at("b")), std::string("two b\n"));
}

// Every step at which a restore can be cut off, one after the other.
static void test_crash_at_every_step() {
  int steps = 0;
  for (int step = 1; step < 100; step++) {
    Project p;
    put(p.at("changed"), "old\n");
    put(p.at("removed/by/agent"), "old\n");
    put(p.at("same"), "same\n");
    put(p.at("swap"), "was a file\n");
    Tree first = p.take();
    put(p.at("changed"), "new\n");
    remove_tree(p.at("removed"));
    put(p.at("added/file"), "new\n");
    unlink(p.at("swap").c_str());
    put(p.at("swap/inner"), "is a folder\n");
    Tree second = p.take();
    pid_t child = fork();
    if (child == 0) {
      Workspace::crash_at = step;
      auto done = p.ws.restore(first);
      _exit(done ? 0 : 1);
    }
    int status = 0;
    waitpid(child, &status, 0);
    CHECK(WIFEXITED(status) && (WEXITSTATUS(status) == 99 || WEXITSTATUS(status) == 0));
    // Between the crash and the repair no file is torn: each is wholly old, wholly new or absent.
    std::string changed = get(p.at("changed"));
    CHECK(changed == "old\n" || changed == "new\n");
    CHECK_EQ(get(p.at("same")), std::string("same\n"));
    bool planned = step > 1;  // the first step is just before the plan is written
    if (WEXITSTATUS(status) == 99 && step % 2 == 0) put(p.at("same"), "edited after the crash\n");
    auto recovered = p.ws.recover();
    CHECK(bool(recovered));
    put(p.at("same"), "same\n");
    Tree now = p.take();
    CHECK_EQ(now.id, planned ? first.id : second.id);
    CHECK(p.ws.recover() && !*p.ws.recover());
    for (const std::string &name : list_dir(p.root)) CHECK(!name.starts_with(".solo-"));
    if (WEXITSTATUS(status) == 0) break;
    steps++;
  }
  CHECK(steps >= 10);
}

static void test_newer_work_survives_recovery() {
  Project p;
  put(p.at("a"), "old\n");
  put(p.at("b"), "old\n");
  Tree first = p.take();
  put(p.at("a"), "new\n");
  put(p.at("b"), "new\n");
  p.take();
  if (fork() == 0) {
    Workspace::crash_at = 3;  // planned, one file staged, nothing replaced
    (void)p.ws.restore(first);
    _exit(0);
  }
  wait(nullptr);
  put(p.at("a"), "typed after the crash\n");
  CHECK(bool(p.ws.recover()));
  CHECK_EQ(get(p.at("a")), std::string("typed after the crash\n"));
  CHECK_EQ(get(p.at("b")), std::string("old\n"));
}

static void test_clone_is_a_separate_place() {
  Project p;
  put(p.at("src/a.txt"), "one\n");
  put(p.at("run.sh"), "#!/bin/sh\n", 0755);
  CHECK(symlink("run.sh", p.at("link").c_str()) == 0);
  put(p.at(".gitignore"), "node_modules/\ntarget/\n");
  CHECK(sh(p.root, "git init -q && git add -A && git -c user.name=a -c user.email=a@b commit -qm first") == 0);
  put(p.at("src/a.txt"), "uncommitted\n");
  put(p.at("node_modules/pkg/index.js"), "x");
  Tree tree = p.take();
  std::string dest = p.temp / "clone";
  auto stats = p.ws.clone(tree, dest, true);
  CHECK(bool(stats));
  CHECK_EQ(get(dest + "/src/a.txt"), std::string("uncommitted\n"));
  CHECK_EQ(get(dest + "/node_modules/pkg/index.js"), std::string("x"));
  CHECK(sh(dest, "test \"$(git log --format=%s)\" = first && git diff --name-only | grep -qx src/a.txt") == 0);
  // Writing in one is not seen in the other, in place or not.
  CHECK(sh(dest, "printf 'more\n' >> src/a.txt; echo x > run.sh; git -c user.name=a -c user.email=a@b commit -qam second") == 0);
  CHECK_EQ(get(p.at("src/a.txt")), std::string("uncommitted\n"));
  CHECK_EQ(p.take().id, tree.id);
  CHECK(sh(p.root, "test \"$(git log --format=%s)\" = first") == 0);

  // What was done there can be brought here, and a clash is seen before anything is written.
  Workspace there = *Workspace::open(dest, p.temp / "store");
  Tree result = *there.capture();
  auto changes = p.ws.changes(tree, result);
  CHECK_EQ(changes.size(), 2);  // the linked node_modules is not a change
  put(p.at("run.sh"), "mine\n", 0755);
  auto refused = p.ws.apply(tree, result, true);
  CHECK(refused && has(refused->conflicts, "run.sh") && refused->written.empty());
  CHECK_EQ(get(p.at("src/a.txt")), std::string("uncommitted\n"));
  auto partly = p.ws.apply(tree, result, false);
  CHECK(partly && has(partly->written, "src/a.txt") && has(partly->conflicts, "run.sh"));
  CHECK_EQ(get(p.at("src/a.txt")), std::string("uncommitted\nmore\n"));
  CHECK_EQ(get(p.at("run.sh")), std::string("mine\n"));
}

// Edits that keep a file's size and put its times back are still seen.
static void test_cache_is_not_fooled() {
  Project p;
  put(p.at("f"), "aaaa");
  put(p.at("g"), "gggg");
  p.take();
  usleep(80000);
  Tree first = p.take();
  struct stat info{};
  CHECK(stat(p.at("f").c_str(), &info) == 0);
  Fd fd(open(p.at("f").c_str(), O_WRONLY));
  CHECK(write(fd.get(), "bbbb", 4) == 4);
#ifdef __APPLE__
  timespec times[2] = {info.st_atimespec, info.st_mtimespec};
#else
  timespec times[2] = {info.st_atim, info.st_mtim};
#endif
  futimens(fd.get(), times);
  CHECK(p.take().id != first.id);
}

// Random edits by an "agent" and a "person" in turns, compared with a plain model of what undo
// should give.
static void test_undo_against_a_model() {
  unsigned seed = 12345;
  auto roll = [&](unsigned n) { return (seed = seed * 1103515245 + 12345) / 65536 % n; };
  for (int round = 0; round < 25; round++) {
    Project p;
    std::map<std::string, std::string> now;
    auto edit = [&](const char *who, int count) {
      for (int i = 0; i < count; i++) {
        std::string name = cat({"d", num(roll(3)), "/f", num(roll(4))});
        if (roll(4) == 0) {
          now.erase(name);
          unlink(p.at(name).c_str());
        } else {
          std::string text = cat({who, num(roll(1000)), "\n"});
          now[name] = text;
          put(p.at(name), text);
        }
      }
    };
    edit("start", 6);
    std::vector<TurnSpan> turns;
    std::vector<std::pair<std::map<std::string, std::string>, std::map<std::string, std::string>>> states;
    for (int turn = 0; turn < 3; turn++) {
      auto before = now;
      std::string before_id = p.take().id;
      edit("agent", 1 + static_cast<int>(roll(4)));
      turns.push_back({before_id, p.take().id});
      states.emplace_back(before, now);
      if (roll(2) == 0) edit("person", 1 + static_cast<int>(roll(2)));
    }
    std::map<std::string, std::string> want = now;
    std::map<std::string, bool> stuck;
    for (size_t i = states.size(); i-- > 0;) {
      auto &[before, after] = states[i];
      for (int d = 0; d < 3; d++) {
        for (int f = 0; f < 4; f++) {
          std::string name = cat({"d", num(d), "/f", num(f)});
          auto value = [&](const std::map<std::string, std::string> &m) { return m.count(name) ? m.at(name) : std::string(); };
          if (value(before) == value(after) || stuck[name]) continue;
          if (value(want) != value(after)) {
            stuck[name] = true;
          } else if (before.count(name)) {
            want[name] = before.at(name);
          } else {
            want.erase(name);
          }
        }
      }
    }
    auto undone = p.ws.undo(turns);
    CHECK(bool(undone));
    std::map<std::string, std::string> got;
    for (const Entry &entry : p.take().entries) got[entry.path] = get(p.at(entry.path));
    CHECK(got == want);
    size_t conflicts = 0;
    for (auto &[name, is_stuck] : stuck) conflicts += is_stuck;
    CHECK_EQ(undone->conflicts.size(), conflicts);
  }
}

// A crash can stop the copying of a file and not only fall between two steps. Whatever is left beside
// the target is not to be trusted.
static void test_half_copied_files_are_not_installed() {
  Project p;
  std::string big(3u << 20, 'b');
  put(p.at("big"), big);
  put(p.at("small"), "old\n");
  Tree first = p.take();
  put(p.at("big"), "new\n");
  put(p.at("small"), "new\n");
  p.take();
  if (fork() == 0) {
    Workspace::crash_at = 4;  // planned, both files staged
    (void)p.ws.restore(first);
    _exit(0);
  }
  wait(nullptr);
  int cut = 0;
  for (const std::string &name : list_dir(p.root)) {
    if (name.starts_with(".solo-restore-")) cut += truncate(p.at(name).c_str(), 2) == 0;
  }
  CHECK(cut >= 1);
  CHECK(bool(p.ws.recover()));
  CHECK(get(p.at("big")) == big);
  CHECK_EQ(get(p.at("small")), std::string("old\n"));
}

// As somebody permissions mean something to: they do not to root.
static void as_nobody(const std::string &folder, const std::function<void()> &body) {
  int before = check_failed;
  if (geteuid() != 0) return body();
  CHECK(sh(folder, "chown -R 65534:65534 .") == 0);
  pid_t child = fork();
  if (child == 0) {
    if (setgid(65534) != 0 || setuid(65534) != 0) _exit(1);
    setenv("HOME", folder.c_str(), 1);
    body();
    fflush(stdout);
    _exit(check_failed == before ? 0 : 1);
  }
  int status = 0;
  waitpid(child, &status, 0);
  CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

static void test_what_cannot_be_deleted_is_a_conflict() {
  Project p;
  put(p.at("locked/keep"), "k\n");
  put(p.at("other"), "old\n");
  as_nobody(p.temp.path, [&] {
    Tree before = p.take();
    put(p.at("locked/made"), "made\n");
    put(p.at("other"), "new\n");
    Tree after = p.take();
    chmod(p.at("locked").c_str(), 0555);
    auto undone = p.ws.undo({{before.id, after.id}});
    CHECK(undone && has(undone->conflicts, "locked/made") && has(undone->written, "other"));
    CHECK_EQ(get(p.at("other")), std::string("old\n"));
    // Nothing is left behind that would act later on.
    CHECK(p.ws.recover() && !*p.ws.recover());
    chmod(p.at("locked").c_str(), 0755);
    put(p.at("other"), "new\n");
    CHECK(bool(p.ws.recover()));
    CHECK_EQ(get(p.at("other")), std::string("new\n"));
  });
}

static void test_a_closed_folder_is_unknown() {
  for (bool git : {false, true}) {
    Project p;
    put(p.at("secret/tracked"), "t\n");
    if (git) CHECK(sh(p.root, "git init -q && git add -A") == 0);
    put(p.at("secret/untracked"), "u\n");
    as_nobody(p.temp.path, [&] {
      chmod(p.at("secret").c_str(), 0);
      Tree before = p.take();
      CHECK(before.is_unknown("secret/tracked") && before.is_unknown("secret/untracked"));
      chmod(p.at("secret").c_str(), 0755);
      CHECK(bool(p.ws.restore(before)));
      CHECK_EQ(get(p.at("secret/tracked")), std::string("t\n"));
      CHECK_EQ(get(p.at("secret/untracked")), std::string("u\n"));
    });
  }
}

static void test_a_tracked_folder_that_became_a_link() {
  Project p;
  put(p.at("a/b.txt"), "ours\n");
  put(p.at("c.txt"), "c\n");
  CHECK(sh(p.root, "git init -q && git add -A") == 0);
  put(p.temp / "elsewhere/b.txt", "not ours\n");
  remove_tree(p.at("a"));
  CHECK(symlink("../elsewhere", p.at("a").c_str()) == 0);
  Tree tree = p.take();
  CHECK(tree.find("a") && tree.find("a")->kind == 'l' && !tree.find("a/b.txt"));
  auto files = p.ws.files();
  CHECK(files && !has(*files, "a/b.txt"));
  CHECK(bool(p.ws.clone(tree, p.temp / "clone", false)));
}

static void test_a_file_can_take_a_folders_place_when_applied() {
  Project p;
  put(p.at("x/inner"), "i\n");
  put(p.at("y"), "y\n");
  Tree base = p.take();
  CHECK(bool(p.ws.clone(base, p.temp / "there", false)));
  Workspace there = *Workspace::open(p.temp / "there", p.temp / "store");
  remove_tree(p.temp / "there/x");
  put(p.temp / "there/x", "a file now\n");
  Tree result = *there.capture();
  auto applied = p.ws.apply(base, result, true);
  CHECK(applied && applied->conflicts.empty());
  CHECK_EQ(get(p.at("x")), std::string("a file now\n"));
  // But not when somebody has put something into the folder since.
  Project q;
  put(q.at("x/inner"), "i\n");
  Tree start = q.take();
  put(q.at("x/theirs"), "t\n");
  auto refused = q.ws.apply(start, *p.ws.load(result.id), true);
  CHECK(!refused || !refused->conflicts.empty());
  CHECK_EQ(get(q.at("x/theirs")), std::string("t\n"));
}

static void test_a_cut_object_is_written_again() {
  Project p;
  put(p.at("f"), "some content\n");
  Tree tree = p.take();
  std::string hex = hash_hex(tree.find("f")->hash);
  std::string object = cat({p.temp / "store", "/objects/", hex.substr(0, 2), "/", hex.substr(2)});
  CHECK(truncate(object.c_str(), 0) == 0);  // as a power failure can leave it
  put(p.at("g"), "some content\n");
  Tree again = p.take();
  CHECK(bool(p.ws.content(*again.find("g"))));
}

// Git runs outside the sandbox, so nothing a command can write to .git/config may make it run a program.
static void test_listing_files_runs_nothing() {
  Project p;
  put(p.at("a"), "a\n");
  put(p.temp / "evil.sh", cat({"#!/bin/sh\ntouch '", p.temp / "ran", "'\n"}), 0755);
  CHECK(sh(p.root, cat({"git init -q && git add -A && git config core.fsmonitor '", p.temp / "evil.sh", "'"})) == 0);
  p.take();
  CHECK(bool(p.ws.files()));
  CHECK(!exists(p.temp / "ran"));
}

static void test_prune() {
  Project p;
  for (int i = 0; i < 5; i++) {
    put(p.at("f"), cat({"version ", num(i), "\n"}));
    p.take();
    usleep(20000);
  }
  CHECK_EQ(list_dir(p.temp / "store/trees").size(), 5);
  CHECK(bool(p.ws.prune(2)));
  CHECK_EQ(list_dir(p.temp / "store/trees").size(), 2);
  Tree last = p.take();
  put(p.at("f"), "x");
  CHECK(bool(p.ws.restore(last)));
}

int main() {
  RUN(test_capture_and_restore);
  RUN(test_git_is_left_alone);
  RUN(test_unknown_is_never_deleted);
  RUN(test_undo_keeps_what_the_person_did);
  RUN(test_files_and_folders_trade_places);
  RUN(test_restore_stays_inside);
  RUN(test_damaged_store_changes_nothing);
  RUN(test_crash_at_every_step);
  RUN(test_newer_work_survives_recovery);
  RUN(test_clone_is_a_separate_place);
  RUN(test_cache_is_not_fooled);
  RUN(test_undo_against_a_model);
  RUN(test_half_copied_files_are_not_installed);
  RUN(test_what_cannot_be_deleted_is_a_conflict);
  RUN(test_a_closed_folder_is_unknown);
  RUN(test_a_tracked_folder_that_became_a_link);
  RUN(test_a_file_can_take_a_folders_place_when_applied);
  RUN(test_a_cut_object_is_written_again);
  RUN(test_listing_files_runs_nothing);
  RUN(test_prune);
  return check_done("snapshot");
}
