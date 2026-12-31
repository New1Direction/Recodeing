/* Tests for the booth, continued: which programs are in one, and ending them. A command can leave a
 * program running in a session of its own, which nothing but its jail ties to the command.
 *
 * Programs of the system run in jails as well, and one that is taken for ours would be ended. So
 * nothing here is signalled before a list had exactly the programs that this test started. */
#include "jail_runner.h"

#include <signal.h>

/* How many programs are in the jail of `root`, after `signo` was sent to each. */
static int inside(const char *root, int32_t signo) {
  uint32_t found = 4711;
  rcn_status status = rcn_jail_signal(root, signo, &found);
  if (status != RCN_OK) fprintf(stderr, "     %s: %s\n", root, rcn_status_str(status));
  return status == RCN_OK ? (int)found : -1;
}

/* The same once nobody is there any more, or after five seconds. */
static int left_inside(const char *root) {
  int found = inside(root, 0);
  for (int i = 0; i < 500 && found > 0; i++) {
    usleep(10000);
    found = inside(root, 0);
  }
  return found;
}

/* Send `signo` to all in the jail of `root`, provided that they are `expected` many, and see them
 * gone. Returns 1 when they are. */
static int end_all(const char *root, int32_t signo, int expected) {
  int found = inside(root, 0);
  CHECK_EQ_INT(found, expected);
  if (found != expected) return 0;
  int signalled = inside(root, signo);
  CHECK_EQ_INT(signalled, expected);
  if (signalled != expected) return 0;
  int left = left_inside(root);
  CHECK_EQ_INT(left, 0);
  return left == 0;
}

/* Start a command that leaves a program behind and ends. Returns the program's id, or 0. */
static pid_t leave_one_in(const char *const *roots) {
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots, NULL);
  CHECK_EQ_INT(in_jail(HELPER("leave")), WORKED);
  long left = strtol(g_out.text, NULL, 10);
  CHECK(left > 1);
  return left > 1 ? (pid_t)left : 0;
}

/* End by its id what a test that failed would leave to the next one. */
static void put_away(const char *root, pid_t left) {
  if (left <= 1) return;
  kill(left, SIGKILL);
  left_inside(root);
}

static void test_what_cannot_be_asked(void) {
  uint32_t found = 1;
  CHECK_EQ_INT(rcn_jail_signal(NULL, 0, &found), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_jail_signal(g_root, 0, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_jail_signal(g_root, -1, &found), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_jail_signal(at("nowhere"), 0, &found), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_jail_signal("", 0, &found), RCN_E_INVAL);
  CHECK_EQ_INT(found, 0);
}

/* What the system runs may be allowed to write here, and is still not ours. */
static void test_nobody_is_in_a_jail_that_was_never_made(void) {
  CHECK_EQ_INT(inside(g_root, 0), 0);
  CHECK_EQ_INT(inside(g_base, 0), 0);
  CHECK_EQ_INT(inside(at("outside"), 0), 0);
  CHECK_EQ_INT(inside(at("tmp"), 0), 0);
}

static void test_what_a_command_left_is_found_and_ended(void) {
  pid_t left = leave_one_in(roots_plain());
  CHECK_EQ_INT(inside(g_root, 0), 1);
  /* A link to the folder is as good as the folder. */
  CHECK_EQ_INT(inside(at("link"), 0), 1);
  /* It is in no other jail, also not in one for a folder around its own or in it. */
  CHECK_EQ_INT(inside(g_base, 0), 0);
  CHECK_EQ_INT(inside(at("outside"), 0), 0);
  CHECK_EQ_INT(inside(at("root/.git"), 0), 0);
  /* Asking does it no harm. */
  CHECK_EQ_INT(kill(left, 0), 0);
  if (!end_all(g_root, SIGKILL, 1)) put_away(g_root, left);
}

/* Every jail may write in the temp folder, so the project of another can lie where it may write. */
static void test_a_jail_that_may_write_here_too_is_another(void) {
  char outside[PATH_MAX], temp[PATH_MAX];
  const char *const roots[] = {pin(outside, "outside"), NULL};
  snprintf(temp, sizeof temp, "%s", getenv("TMPDIR"));
  setenv("TMPDIR", g_base, 1);
  pid_t left = leave_one_in(roots);
  setenv("TMPDIR", temp, 1);
  CHECK_EQ_INT(inside(g_root, 0), 0);
  if (!end_all(outside, SIGKILL, 1)) put_away(outside, left);
}

static void test_all_of_one_project_are_found(void) {
  pid_t one = leave_one_in(roots_plain()), other = leave_one_in(roots_plain());
  if (!end_all(g_root, SIGTERM, 2)) {
    put_away(g_root, one);
    put_away(g_root, other);
  }
}

/* A program without a jail that works in the folder is nobody's business. */
static void test_who_has_no_jail_is_not_found(void) {
  pid_t pid = fork();
  if (pid == 0) {
    if (chdir(g_root) == 0) execl("/bin/sleep", "sleep", "20", (char *)NULL);
    _exit(1);
  }
  usleep(100000);
  end_all(g_root, SIGKILL, 0);
  CHECK_EQ_INT(waitpid(pid, NULL, WNOHANG), 0);
  kill(pid, SIGKILL);
  waitpid(pid, NULL, 0);
}

/* One that has ended and was not collected yet is not running. */
static void test_one_that_has_ended_is_not_found(void) {
  rcn_jail_opts opts = {.struct_size = sizeof opts, .mode = RCN_JAIL_WORKSPACE_WRITE, .network = g_net, .writable_roots = roots_plain()};
  char **argv = NULL;
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, HELPER("cwd"), &argv), RCN_OK);
  if (argv == NULL) return;
  pid_t pid = fork();
  if (pid == 0) {
    close(1);
    execv(argv[0], argv);
    _exit(1);
  }
  siginfo_t ended;
  CHECK_EQ_INT(waitid(P_PID, (id_t)pid, &ended, WEXITED | WNOWAIT), 0);
  CHECK_EQ_INT(inside(g_root, 0), 0);
  waitpid(pid, NULL, 0);
  rcn_argv_free(argv);
}

int main(int argc, char **argv) {
  int code = start_program(argc, argv);
  if (code >= 0) return code;
  RUN(test_what_cannot_be_asked);
  if (!g_caps.fs_confine) {
    fprintf(stderr, "SKIP the tests that run a jail: %s\n", g_caps.detail);
  } else {
    RUN(test_nobody_is_in_a_jail_that_was_never_made);
    /* Whoever was found there is not ours, and would be signalled below. */
    if (check_failures == 0) {
      RUN(test_what_a_command_left_is_found_and_ended);
      RUN(test_a_jail_that_may_write_here_too_is_another);
      RUN(test_all_of_one_project_are_found);
      RUN(test_who_has_no_jail_is_not_found);
      RUN(test_one_that_has_ended_is_not_found);
    }
  }
  remove_tree();
  return check_done();
}
