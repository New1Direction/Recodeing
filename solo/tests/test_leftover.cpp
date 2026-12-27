// Solo killed at each point between starting a command and its end, one after the other, and the next
// start after it. Nothing here depends on how fast anything is: this program is also the launcher, takes
// Solo's own steps in it, and stands still between two of them until the test lets it go on.
#include "leftover.hpp"

#include <fcntl.h>
#include <signal.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#include <cstdlib>
#include <cstring>

#include "check.hpp"

using namespace solo;

static bool until(const std::function<bool()> &what) {
  for (int i = 0; i < 4000 && !what(); i++) usleep(5000);
  return what();
}
static std::string text_of(const std::string &path) {
  auto text = read_file(path);
  return text ? *text : std::string();
}
static bool lives(i64 pid) { return !process_birth(pid).empty(); }

// --- the launcher ---------------------------------------------------------------------------------

// Says who it is, then waits for somebody to open the pipe `go`.
static void stand_still(sv point) {
  const char *where = getenv("STAND_STILL");
  if (where == nullptr || point != where) return;
  (void)write_file_atomic("here", num(getpid()), 0600);
  Fd go(::open("go", O_RDONLY | O_CLOEXEC));
}

static int launch(char **argv) {
  stand_still("started");
  Fd record = open_record(argv[2]);
  if (!record) return 127;
  stand_still("opened");
  if (!sign_record(record)) return 127;
  stand_still("signed");
  execv(argv[3], argv + 3);
  return 127;
}

// --- a solo that is killed ------------------------------------------------------------------------

struct Killed {
  TempDir dir;
  std::string record = dir.path + "/cmd.pid";
  i64 pid = 0;  // the command, or what would have become it

  // Runs `script` as Solo does, waits until it has come to `point`, and kills the one that runs it.
  explicit Killed(const std::string &point, const std::string &script) {
    CHECK(mkfifo((dir.path + "/go").c_str(), 0600) == 0);
    pid_t host = fork();
    if (host == 0) {
      std::string self = self_path();
      execl(self.c_str(), self.c_str(), "host", dir.path.c_str(), point.c_str(), script.c_str(), nullptr);
      _exit(127);
    }
    CHECK(until([&] { return exists(dir.path + "/here"); }));
    kill(host, SIGKILL);
    waitpid(host, nullptr, 0);
    pid = atoll(text_of(dir.path + "/here").c_str());
    CHECK(pid > 1 && lives(pid));
  }
  // Lets it go on, if it still can, and says whether it did what it was there for.
  bool did_it() {
    until([&] { return Fd(::open((dir.path + "/go").c_str(), O_WRONLY | O_NONBLOCK | O_CLOEXEC)) || !lives(pid); });
    CHECK(until([&] { return !lives(pid); }));
    return exists(dir.path + "/done");
  }
};

// A program that leaves the command's session, as a daemon does.
static int detach() {
  if (fork() != 0) return 0;
  setsid();
  stand_still("running");
  return 0;
}

// One that stays in the session and lets go of the files it was given, as a program started by Python does.
static int worker() {
  if (fork() != 0) return 0;
  for (int fd = 3; fd < 256; fd++) close(fd);
  stand_still("running");
  (void)write_file_atomic("done", "x\n", 0600);
  return 0;
}

static int host(char **argv) {
  // By its name in the file system: on Linux self_path() is a link that means whoever follows it, here the shell.
  char *real = realpath(self_path().c_str(), nullptr);
  std::string self = real != nullptr ? real : "";
  free(real);
  if (chdir(argv[2]) != 0) return 1;
  run_loop([&]() -> Task<Unit> {
    Command command;
    command.argv = {"/bin/sh", "-c", argv[4]};
    command.env = {"PATH=/usr/bin:/bin", cat({"STAND_STILL=", argv[3]}), cat({"SELF=", self})};
    command.note = cat({argv[2], "/cmd.pid"});
    (void)co_await run_command(std::move(command), {}, nullptr);
    co_return Unit{};
  });
  return 0;
}

static Leftover stop(const std::string &record) {
  Leftover left;
  run_loop([&]() -> Task<Unit> {
    left = co_await stop_leftover(record);
    co_return Unit{};
  });
  return left;
}

// --- the tests ------------------------------------------------------------------------------------

static const char *const kPoints[] = {"started", "opened", "signed", "running"};
static const char *const kScript = "[ $STAND_STILL = running ] && echo $$ > here.new && mv here.new here && read x < go; echo x > done";

static void test_a_command_does_nothing_once_the_next_start_has_looked() {
  for (sv point : kPoints) {
    Killed solo{std::string(point), kScript};
    Leftover left = stop(solo.record);
    CHECK_EQ(cat({point, left.stopped ? " stopped" : " not there"}), cat({point, point == "signed" || point == "running" ? " stopped" : " not there"}));
    CHECK(!left.goes_on());
    CHECK(!solo.did_it());
    CHECK(!exists(solo.record));
  }
}

// Without the next start they all go on: so the points are the ones that matter, and the test can fail.
static void test_without_the_next_start_it_goes_on() {
  for (sv point : kPoints) CHECK(Killed{std::string(point), kScript}.did_it());
}

static void test_a_start_that_is_cut_off_leaves_the_record_for_the_next_one() {
  Killed solo{"running", kScript};
  bool there = false;
  run_loop([&]() -> Task<Unit> {
    // It is killed by now and not yet gone. A start that ends here has to be followed by one that knows of it.
    loop().spawn([](const std::string &record, bool &there) -> Task<Unit> {
      there = exists(record);
      co_return Unit{};
    }(solo.record, there));
    (void)co_await stop_leftover(solo.record);
    co_return Unit{};
  });
  CHECK(there);
  CHECK(!exists(solo.record));

  // The same, cut off after it had withdrawn the record and before it had killed anything.
  Killed other{"running", kScript};
  CHECK(chmod(other.record.c_str(), 0400) == 0);
  CHECK(stop(other.record).stopped);
  CHECK(!other.did_it());
}

static void test_what_left_the_session_stays_on_record_as_long_as_it_runs() {
  Killed solo{"running", "\"$SELF\" detach; sleep 30"};
  Leftover left = stop(solo.record);
  CHECK(left.stopped);  // the shell that started it
  CHECK(left.goes_on() && lives(solo.pid));
  CHECK(exists(solo.record));  // so that later starts can say it too
  (void)solo.did_it();
  CHECK(!stop(solo.record).goes_on());
  CHECK(!exists(solo.record));
}

// A process number is used again. When the first process is gone, the number in the record may be that of
// a stranger's session, also while something else still holds the record.
static void test_a_session_that_only_has_the_same_number_is_left_alone() {
  TempDir dir;
  std::string record = dir.path + "/cmd.pid", note = dir.path + "/stranger";
  pid_t leader = fork();
  if (leader == 0) {
    setsid();
    if (pid_t member = fork(); member != 0) {
      (void)write_file_atomic(note, num(member), 0600);
      _exit(0);
    }
    sleep(60);
    _exit(0);
  }
  waitpid(leader, nullptr, 0);
  pid_t member = static_cast<pid_t>(atoi(text_of(note).c_str()));
  CHECK(member > 1 && getsid(member) == leader);
  CHECK(bool(write_file_atomic(record, cat({num(leader), " 1.1"}), 0600)));
  Fd holder(::open(record.c_str(), O_RDONLY | O_CLOEXEC));
  CHECK(flock(holder.get(), LOCK_SH) == 0);
  Leftover left = stop(record);
  CHECK(!left.stopped && lives(member));
  CHECK(left.goes_on());  // the holder does, and it alone
  CHECK(left.names().find(cat({"(pid ", num(getpid()), ")"})) != std::string::npos || left.names().find("not be identified") != std::string::npos);
  CHECK(left.names().find(cat({"(pid ", num(member), ")"})) == std::string::npos);
  holder = Fd();
  CHECK(!left.goes_on());
  if (member > 1) kill(member, SIGKILL);
}

// --- what the first process leaves in its session when it is gone ---------------------------------

// "here" is written by the child. Its parent can still hold the record, especially while
// the sanitizer runs at exit. Only the shell knows when it has reaped that parent.
static const char *const kWorker = "\"$SELF\" worker && : > reaped && exec sleep 30";
static const std::string kUnmarkedWorker = cat({"env -i PATH=\"$PATH\" STAND_STILL=running ", kWorker});

// The first process is killed too, so that nothing is left of the command but its worker.
static void end_the_first(const Killed &solo) {
  CHECK(until([&] { return exists(solo.dir.path + "/reaped"); }));
  i64 first = atoll(text_of(solo.record).c_str());
  CHECK(first > 1 && first != solo.pid && getsid(static_cast<pid_t>(solo.pid)) == first);
  if (first > 1) kill(static_cast<pid_t>(first), SIGKILL);
  CHECK(until([&] { return !lives(first); }));
}
static bool names_it(const std::string &names, i64 pid) { return names.find(cat({"(pid ", num(pid)})) != std::string::npos; }

static void test_a_worker_that_holds_nothing_is_stopped() {
  Killed solo{"running", kWorker};
  end_the_first(solo);
  Leftover left = stop(solo.record);
  CHECK(left.stopped && !left.goes_on());
  CHECK(!solo.did_it());
  CHECK(!exists(solo.record));
}

// Its session has the number in the record, and that is all there is to go by: numbers are given out again.
static void test_what_cannot_be_proven_is_named_and_not_stopped() {
  Killed solo{"running", kUnmarkedWorker};
  end_the_first(solo);
  Leftover left = stop(solo.record);
  CHECK(!left.stopped && left.goes_on() && lives(solo.pid));
  CHECK(names_it(left.names(), solo.pid));
  CHECK(exists(solo.record));
  CHECK(names_it(still_running(solo.record), solo.pid));
  CHECK(solo.did_it());
  CHECK(still_running(solo.record).empty() && !exists(solo.record));
}

// A folder can be copied while its session is open. What runs is then the original's.
static void test_a_copy_of_a_record_stops_nothing() {
  Killed solo{"running", kScript};
  std::string copy = solo.dir.path + "/copy.pid";
  CHECK(bool(write_file_atomic(copy, text_of(solo.record), 0600)));
  Leftover left = stop(copy);
  CHECK(!left.stopped && lives(solo.pid));
  CHECK(names_it(left.names(), solo.pid));
  CHECK(exists(copy));
  CHECK(stop(solo.record).stopped && !solo.did_it());
  CHECK(still_running(copy).empty() && !exists(copy));
}

// After a restart of the machine all numbers begin anew, and nothing of the command is left.
static void test_a_record_from_before_the_machine_was_started_again_names_nobody() {
  Killed solo{"running", kUnmarkedWorker};
  end_the_first(solo);
  std::string text = text_of(solo.record);
  size_t boot = text.find('\n', text.find('\n') + 1) + 1;
  text[boot] = text[boot] == '0' ? '1' : '0';
  Fd file(::open(solo.record.c_str(), O_WRONLY | O_TRUNC | O_CLOEXEC));  // the same file
  CHECK(write_all(file.get(), text));
  Leftover left = stop(solo.record);
  CHECK(!left.stopped && !left.goes_on() && !exists(solo.record));
  CHECK(solo.did_it());
}

int main(int argc, char **argv) {
  if (argc > 3 && strcmp(argv[1], "__noted") == 0) return launch(argv);
  if (argc > 4 && strcmp(argv[1], "host") == 0) return host(argv);
  if (argc > 1 && strcmp(argv[1], "detach") == 0) return detach();
  if (argc > 1 && strcmp(argv[1], "worker") == 0) return worker();
  RUN(test_a_command_does_nothing_once_the_next_start_has_looked);
  RUN(test_without_the_next_start_it_goes_on);
  RUN(test_a_start_that_is_cut_off_leaves_the_record_for_the_next_one);
  RUN(test_what_left_the_session_stays_on_record_as_long_as_it_runs);
  RUN(test_a_session_that_only_has_the_same_number_is_left_alone);
  RUN(test_a_worker_that_holds_nothing_is_stopped);
  RUN(test_what_cannot_be_proven_is_named_and_not_stopped);
  RUN(test_a_copy_of_a_record_stops_nothing);
  RUN(test_a_record_from_before_the_machine_was_started_again_names_nobody);
  return check_done("leftover");
}
