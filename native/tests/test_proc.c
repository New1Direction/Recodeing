/* Tests for the proc module. Every child is a /bin/sh snippet or a standard tool; nothing here
 * touches the network, and temporary files live in a mkdtemp directory that is removed again. */
#include "check.h"
#include "proc_internal.h"
#include "recode_native.h"

#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <signal.h>
#include <stdbool.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#ifdef PR_KQUEUE
#include <libproc.h>
#endif

static const char *const BASE_ENV[] = {"PATH=/usr/bin:/bin", NULL};

/* argv[0] of this test binary: one test runs it a second time as a host process to be killed. */
static const char *self_path = NULL;

/* ------------------------------------------------------------------------------------------------
 * Helpers
 * ---------------------------------------------------------------------------------------------- */

typedef struct sh_cmd {
  const char *argv[4];
  rcn_spawn_opts opts;
} sh_cmd;

static void opts_init(rcn_spawn_opts *opts, const char *const *argv) {
  memset(opts, 0, sizeof *opts);
  opts->struct_size = sizeof *opts;
  opts->argv = argv;
  opts->envp = BASE_ENV;
}

static void sh_init(sh_cmd *cmd, const char *script) {
  cmd->argv[0] = "/bin/sh";
  cmd->argv[1] = "-c";
  cmd->argv[2] = script;
  cmd->argv[3] = NULL;
  opts_init(&cmd->opts, cmd->argv);
}

typedef struct result {
  rcn_buf out, err;           /* what the pump events delivered */
  rcn_buf kept_out, kept_err; /* rcn_proc_retained after the exit */
  rcn_exit_info info;
  int out_events, err_events;
  uint64_t elapsed_ms;
  bool exited; /* RCN_EV_EXIT was seen */
} result;

static void result_free(result *r) {
  rcn_buf_free(&r->out);
  rcn_buf_free(&r->err);
  rcn_buf_free(&r->kept_out);
  rcn_buf_free(&r->kept_err);
}

static const char *text(const rcn_buf *buf) { return buf->ptr != NULL ? (const char *)buf->ptr : ""; }

static int count_of(const char *haystack, const char *needle) {
  int count = 0;
  for (const char *at = strstr(haystack, needle); at != NULL; at = strstr(at + 1, needle)) count++;
  return count;
}

static void sleep_ms(long ms) {
  struct timespec ts = {ms / 1000, (ms % 1000) * 1000000L};
  while (nanosleep(&ts, &ts) != 0 && errno == EINTR) {
  }
}

/* One pump call with the event folded into r. Returns the event kind, or -1 on a pump error. */
static int pump_once(rcn_proc *p, result *r, int32_t wait_ms, size_t cap) {
  uint8_t buf[4096];
  rcn_pump_event ev;
  if (cap > sizeof buf) cap = sizeof buf;
  if (rcn_proc_pump(p, wait_ms, buf, cap, &ev) != RCN_OK) return -1;
  if (ev.kind == RCN_EV_STDOUT) {
    r->out_events++;
    CHECK(ev.len > 0 && ev.len <= cap);
    CHECK(rcn_buf_append(&r->out, buf, ev.len) == 0);
  } else if (ev.kind == RCN_EV_STDERR) {
    r->err_events++;
    CHECK(ev.len > 0 && ev.len <= cap);
    CHECK(rcn_buf_append(&r->err, buf, ev.len) == 0);
  } else if (ev.kind == RCN_EV_EXIT) {
    r->exited = true;
  }
  return ev.kind;
}

/* Pump until RCN_EV_EXIT. Gives up after 30 seconds so a bug shows as a failure, not a hang. */
static bool pump_to_exit(rcn_proc *p, result *r) {
  uint64_t give_up = rcn_now_ms() + 30000;
  while (rcn_now_ms() < give_up) {
    int kind = pump_once(p, r, 1000, 4096);
    if (kind < 0) return false;
    if (kind == RCN_EV_EXIT) return true;
  }
  return false;
}

/* Pump until `needle` has appeared on stdout. False when the child exits or 20 seconds pass first. */
static bool pump_until_seen(rcn_proc *p, result *r, const char *needle) {
  uint64_t give_up = rcn_now_ms() + 20000;
  while (strstr(text(&r->out), needle) == NULL) {
    if (rcn_now_ms() > give_up) return false;
    int kind = pump_once(p, r, 1000, 4096);
    if (kind < 0 || kind == RCN_EV_EXIT) return false;
  }
  return true;
}

static void collect(rcn_proc *p, result *r) {
  CHECK_EQ_INT(rcn_proc_exit_info(p, &r->info), RCN_OK);
  CHECK_EQ_INT(rcn_proc_retained(p, RCN_EV_STDOUT, &r->kept_out), RCN_OK);
  CHECK_EQ_INT(rcn_proc_retained(p, RCN_EV_STDERR, &r->kept_err), RCN_OK);
}

/* Spawn, pump to the end, collect everything, free. Returns the spawn status. */
static rcn_status run(const rcn_spawn_opts *opts, result *r) {
  memset(r, 0, sizeof *r);
  rcn_proc *p = NULL;
  uint64_t start = rcn_now_ms();
  rcn_status st = rcn_proc_spawn(opts, &p);
  if (st != RCN_OK) {
    CHECK(p == NULL);
    return st;
  }
  CHECK(pump_to_exit(p, r));
  r->elapsed_ms = rcn_now_ms() - start;
  collect(p, r);
  rcn_proc_free(p);
  return RCN_OK;
}

static rcn_status run_sh(const char *script, result *r) {
  sh_cmd cmd;
  sh_init(&cmd, script);
  return run(&cmd.opts, r);
}

/* True once no process has this pid any more. A killed grandchild is first inherited and reaped by
 * init, which takes a moment, so this waits up to five seconds. */
static bool gone_soon(pid_t pid) {
  for (int i = 0; i < 500; i++) {
    if (kill(pid, 0) != 0 && errno == ESRCH) return true;
    sleep_ms(10);
  }
  return false;
}

static int count_open_fds(void) {
  int count = 0;
  for (int fd = 0; fd < 4096; fd++) {
    if (fcntl(fd, F_GETFD) != -1) count++;
  }
  return count;
}

static bool make_tmpdir(char *path, size_t size) {
  const char *base = getenv("TMPDIR");
  if (base == NULL || base[0] == '\0') base = "/tmp";
  snprintf(path, size, "%s/rcn-proc-XXXXXX", base);
  return mkdtemp(path) != NULL;
}

static void write_file(const char *dir, const char *name, const char *content, mode_t mode) {
  char path[PATH_MAX];
  snprintf(path, sizeof path, "%s/%s", dir, name);
  FILE *f = fopen(path, "w");
  CHECK(f != NULL);
  if (f == NULL) return;
  fputs(content, f);
  fclose(f);
  CHECK(chmod(path, mode) == 0);
}

static void remove_file(const char *dir, const char *name) {
  char path[PATH_MAX];
  snprintf(path, sizeof path, "%s/%s", dir, name);
  CHECK(unlink(path) == 0);
}

/* The library reaps what it starts and never anything else. With every handle freed, this process
 * has no child left at all, neither running nor waiting to be collected. */
static void check_no_children_left(void) {
  int status;
  pid_t got = waitpid(-1, &status, WNOHANG);
  CHECK(got == -1 && errno == ECHILD);
}

static volatile sig_atomic_t sigpipe_seen = 0;
static void on_sigpipe(int signo) {
  (void)signo;
  sigpipe_seen = 1;
}

/* ------------------------------------------------------------------------------------------------
 * How a child ends
 * ---------------------------------------------------------------------------------------------- */

static void test_exit_codes(void) {
  result r;
  CHECK_EQ_INT(run_sh("exit 7", &r), RCN_OK);
  CHECK_EQ_INT(r.info.exited, 1);
  CHECK_EQ_INT(r.info.exit_code, 7);
  CHECK_EQ_INT(r.info.signaled, 0);
  CHECK_EQ_INT(r.info.timed_out, 0);
  CHECK_EQ_INT(r.info.cancelled, 0);
  CHECK_EQ_INT(r.info.spawn_errno, 0);
  CHECK_EQ_INT(r.info.stdout_bytes, 0);
  CHECK_EQ_STR(text(&r.kept_out), "");
  result_free(&r);

  CHECK_EQ_INT(run_sh("sleep 0.3; exit 0", &r), RCN_OK);
  CHECK_EQ_INT(r.info.exited, 1);
  CHECK_EQ_INT(r.info.exit_code, 0);
  CHECK(r.info.wall_ms >= 250 && r.info.wall_ms < 10000);
  result_free(&r);
}

static void test_death_by_signal(void) {
  result r;
  CHECK_EQ_INT(run_sh("kill -KILL $$", &r), RCN_OK);
  CHECK_EQ_INT(r.info.exited, 0);
  CHECK_EQ_INT(r.info.signaled, 1);
  CHECK_EQ_INT(r.info.term_signal, SIGKILL);
  result_free(&r);

  CHECK_EQ_INT(run_sh("echo before; kill -TERM $$; echo after", &r), RCN_OK);
  CHECK_EQ_INT(r.info.signaled, 1);
  CHECK_EQ_INT(r.info.term_signal, SIGTERM);
  CHECK_EQ_STR(text(&r.out), "before\n");
  result_free(&r);
}

/* A host that ignores SIGCHLD never gets to see a wait status. The exit must still be delivered,
 * and the outcome reported as unknown rather than as "exit code 0". */
static void test_host_ignores_sigchld(void) {
  struct sigaction ignore, before;
  memset(&ignore, 0, sizeof ignore);
  ignore.sa_handler = SIG_IGN;
  sigemptyset(&ignore.sa_mask);
  CHECK(sigaction(SIGCHLD, &ignore, &before) == 0);
  result r;
  CHECK_EQ_INT(run_sh("echo hi; exit 5", &r), RCN_OK);
  CHECK(r.exited);
  CHECK_EQ_STR(text(&r.out), "hi\n");
  CHECK_EQ_INT(r.info.exited, 0);
  CHECK_EQ_INT(r.info.signaled, 0);
  result_free(&r);
  CHECK(sigaction(SIGCHLD, &before, NULL) == 0);
}

/* ------------------------------------------------------------------------------------------------
 * Streams
 * ---------------------------------------------------------------------------------------------- */

static void test_streams_are_separate(void) {
  result r;
  CHECK_EQ_INT(run_sh("echo out; echo err 1>&2", &r), RCN_OK);
  CHECK_EQ_STR(text(&r.out), "out\n");
  CHECK_EQ_STR(text(&r.err), "err\n");
  CHECK_EQ_STR(text(&r.kept_out), "out\n");
  CHECK_EQ_STR(text(&r.kept_err), "err\n");
  CHECK(r.out_events >= 1 && r.err_events >= 1);
  CHECK_EQ_INT(r.info.stdout_bytes, 4);
  CHECK_EQ_INT(r.info.stderr_bytes, 4);
  CHECK_EQ_INT(r.info.stdout_dropped, 0);
  CHECK_EQ_INT(r.info.stderr_dropped, 0);
  result_free(&r);
}

static void test_merge_stderr_keeps_order(void) {
  sh_cmd cmd;
  sh_init(&cmd, "echo a; echo b 1>&2; echo c; echo d 1>&2; echo e");
  cmd.opts.merge_stderr = 1;
  result r;
  CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
  CHECK_EQ_STR(text(&r.out), "a\nb\nc\nd\ne\n");
  CHECK_EQ_STR(text(&r.kept_out), "a\nb\nc\nd\ne\n");
  CHECK_EQ_INT(r.err_events, 0);
  CHECK_EQ_INT(r.err.len, 0);
  CHECK_EQ_INT(r.kept_err.len, 0);
  CHECK_EQ_INT(r.info.stdout_bytes, 10);
  CHECK_EQ_INT(r.info.stderr_bytes, 0);
  result_free(&r);
}

/* ------------------------------------------------------------------------------------------------
 * Standard input
 * ---------------------------------------------------------------------------------------------- */

static void test_stdin_round_trip(void) {
  const char *argv[] = {"cat", NULL};
  rcn_spawn_opts opts;
  opts_init(&opts, argv);
  opts.stdin_mode = RCN_STDIN_PIPE;
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&opts, &p), RCN_OK);
  if (p == NULL) return;
  result r;
  memset(&r, 0, sizeof r);
  size_t written = 0;
  CHECK_EQ_INT(rcn_proc_write(p, (const uint8_t *)"hello\n", 6, &written), RCN_OK);
  CHECK_EQ_INT(written, 6);
  CHECK(pump_until_seen(p, &r, "hello\n"));
  CHECK_EQ_INT(rcn_proc_write(p, (const uint8_t *)"world\n", 6, &written), RCN_OK);
  CHECK(pump_until_seen(p, &r, "world\n"));
  CHECK_EQ_INT(rcn_proc_write(p, NULL, 0, &written), RCN_OK);
  CHECK_EQ_INT(written, 0);

  CHECK_EQ_INT(rcn_proc_close_stdin(p), RCN_OK);
  CHECK_EQ_INT(rcn_proc_close_stdin(p), RCN_OK);
  written = 99;
  CHECK_EQ_INT(rcn_proc_write(p, (const uint8_t *)"late\n", 5, &written), RCN_E_CLOSED);
  CHECK_EQ_INT(written, 0);
  CHECK(pump_to_exit(p, &r));
  collect(p, &r);
  CHECK_EQ_INT(r.info.exited, 1);
  CHECK_EQ_INT(r.info.exit_code, 0);
  CHECK_EQ_STR(text(&r.out), "hello\nworld\n");
  CHECK_EQ_INT(rcn_proc_write(p, (const uint8_t *)"x", 1, &written), RCN_E_CLOSED);
  CHECK_EQ_INT(rcn_proc_resize(p, 10, 10), RCN_E_STATE);
  rcn_proc_free(p);
  result_free(&r);
}

/* The child closes its end while it is still running: the write must say so, and the host must
 * not be sent SIGPIPE. */
static void test_write_after_child_closed_stdin(void) {
  struct sigaction watch, before;
  memset(&watch, 0, sizeof watch);
  watch.sa_handler = on_sigpipe;
  sigemptyset(&watch.sa_mask);
  CHECK(sigaction(SIGPIPE, &watch, &before) == 0);
  sigpipe_seen = 0;

  sh_cmd cmd;
  sh_init(&cmd, "exec 0<&-; echo ready; sleep 30");
  cmd.opts.stdin_mode = RCN_STDIN_PIPE;
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p != NULL) {
    result r;
    memset(&r, 0, sizeof r);
    CHECK(pump_until_seen(p, &r, "ready\n"));
    size_t written = 99;
    CHECK_EQ_INT(rcn_proc_write(p, (const uint8_t *)"x", 1, &written), RCN_E_CLOSED);
    CHECK_EQ_INT(written, 0);
    CHECK_EQ_INT(rcn_proc_write(p, (const uint8_t *)"y", 1, &written), RCN_E_CLOSED);
    CHECK_EQ_INT(sigpipe_seen, 0);
    rcn_proc_free(p);
    result_free(&r);
  }
  CHECK(sigaction(SIGPIPE, &before, NULL) == 0);
}

static void test_stdin_null(void) {
  const char *argv[] = {"cat", NULL};
  rcn_spawn_opts opts;
  opts_init(&opts, argv);
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&opts, &p), RCN_OK);
  if (p == NULL) return;
  size_t written = 99;
  CHECK_EQ_INT(rcn_proc_write(p, (const uint8_t *)"x", 1, &written), RCN_E_STATE);
  CHECK_EQ_INT(written, 0);
  CHECK_EQ_INT(rcn_proc_close_stdin(p), RCN_OK);
  result r;
  memset(&r, 0, sizeof r);
  /* cat sees end of file at once: it reads /dev/null, not whatever the test's own stdin is. */
  CHECK(pump_to_exit(p, &r));
  collect(p, &r);
  CHECK_EQ_INT(r.info.exited, 1);
  CHECK_EQ_INT(r.info.exit_code, 0);
  CHECK_EQ_INT(r.out.len, 0);
  rcn_proc_free(p);
  result_free(&r);
}

/* The child does not read for a while, so the pipe fills. A write then reports that it wrote less,
 * or nothing, instead of blocking; once the child reads, everything gets through. */
static void test_write_to_a_full_pipe(void) {
  enum { TOTAL = 300000 };
  uint8_t *data = (uint8_t *)malloc(TOTAL);
  CHECK(data != NULL);
  if (data == NULL) return;
  memset(data, 'x', TOTAL);
  sh_cmd cmd;
  sh_init(&cmd, "sleep 0.5; wc -c | tr -d ' '");
  cmd.opts.stdin_mode = RCN_STDIN_PIPE;
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p != NULL) {
    result r;
    memset(&r, 0, sizeof r);
    size_t done = 0;
    int short_writes = 0;
    uint64_t slowest = 0, give_up = rcn_now_ms() + 30000;
    while (done < TOTAL && rcn_now_ms() < give_up) {
      size_t written = 0;
      uint64_t before = rcn_now_ms();
      rcn_status st = rcn_proc_write(p, data + done, TOTAL - done, &written);
      uint64_t took = rcn_now_ms() - before;
      if (took > slowest) slowest = took;
      CHECK_EQ_INT(st, RCN_OK);
      if (st != RCN_OK) break;
      if (written < TOTAL - done) short_writes++;
      done += written;
    }
    CHECK_EQ_INT(done, TOTAL);
    CHECK(short_writes > 0);
    CHECK(slowest < 400); /* never the half second the child sat idle */
    CHECK_EQ_INT(rcn_proc_close_stdin(p), RCN_OK);
    CHECK(pump_to_exit(p, &r));
    CHECK_EQ_STR(text(&r.out), "300000\n");
    rcn_proc_free(p);
    result_free(&r);
  }
  free(data);
}

/* ------------------------------------------------------------------------------------------------
 * Where and as what the child runs
 * ---------------------------------------------------------------------------------------------- */

static void test_cwd(void) {
  char dir[PATH_MAX], real[PATH_MAX], expect[PATH_MAX + 2];
  CHECK(make_tmpdir(dir, sizeof dir));
  CHECK(realpath(dir, real) != NULL);
  snprintf(expect, sizeof expect, "%s\n", real);

  sh_cmd cmd;
  sh_init(&cmd, "pwd -P");
  cmd.opts.cwd = dir;
  result r;
  CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
  CHECK_EQ_STR(text(&r.out), expect);
  result_free(&r);

  /* A relative program name is resolved in the new directory, as the shell would. */
  write_file(dir, "tool", "#!/bin/sh\necho from-tool\n", 0755);
  const char *argv[] = {"./tool", NULL};
  rcn_spawn_opts opts;
  opts_init(&opts, argv);
  opts.cwd = dir;
  CHECK_EQ_INT(run(&opts, &r), RCN_OK);
  CHECK_EQ_STR(text(&r.out), "from-tool\n");
  result_free(&r);
  remove_file(dir, "tool");
  CHECK(rmdir(dir) == 0);

  /* The directory is gone now. That is an error from spawn, not an exit code. */
  rcn_proc *p = (rcn_proc *)&cmd;
  sh_init(&cmd, "pwd");
  cmd.opts.cwd = dir;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_E_SYS);
  CHECK_EQ_INT(rcn_last_errno(), ENOENT);
  CHECK(p == NULL);
}

static void test_environment_is_exactly_envp(void) {
  CHECK(setenv("RCN_TEST_MUST_NOT_LEAK", "1", 1) == 0);
  const char *argv[] = {"/usr/bin/env", NULL};
  const char *envp[] = {"ALPHA=1", "BETA=two words", NULL};
  rcn_spawn_opts opts;
  opts_init(&opts, argv);
  opts.envp = envp;
  result r;
  CHECK_EQ_INT(run(&opts, &r), RCN_OK);
  CHECK_EQ_STR(text(&r.out), "ALPHA=1\nBETA=two words\n");
  result_free(&r);

  const char *none[] = {NULL};
  opts.envp = none;
  CHECK_EQ_INT(run(&opts, &r), RCN_OK);
  CHECK_EQ_STR(text(&r.out), "");
  CHECK_EQ_INT(r.info.exit_code, 0);
  result_free(&r);
  CHECK(unsetenv("RCN_TEST_MUST_NOT_LEAK") == 0);
}

static void expect_spawn_error(const char *const *argv, const char *const *envp, int expected_errno) {
  rcn_spawn_opts opts;
  opts_init(&opts, argv);
  opts.envp = envp;
  rcn_proc *p = (rcn_proc *)&opts; /* must be overwritten with NULL */
  CHECK_EQ_INT(rcn_proc_spawn(&opts, &p), RCN_E_SYS);
  CHECK_EQ_INT(rcn_last_errno(), expected_errno);
  CHECK(p == NULL);
  if (p != NULL && p != (rcn_proc *)&opts) rcn_proc_free(p);
}

static void expect_output(const char *const *argv, const char *const *envp, const char *cwd, const char *expected) {
  rcn_spawn_opts opts;
  opts_init(&opts, argv);
  opts.envp = envp;
  opts.cwd = cwd;
  result r;
  CHECK_EQ_INT(run(&opts, &r), RCN_OK);
  CHECK_EQ_STR(text(&r.out), expected);
  result_free(&r);
}

static void test_path_lookup_uses_envp(void) {
  char dir[PATH_MAX], path_only[PATH_MAX + 8], path_after_missing[PATH_MAX + 32];
  CHECK(make_tmpdir(dir, sizeof dir));
  write_file(dir, "mytool", "#!/bin/sh\necho found-by-path\n", 0755);
  write_file(dir, "plain", "echo no-interpreter-line $1\n", 0755);
  write_file(dir, "noexec", "#!/bin/sh\necho never\n", 0644);
  snprintf(path_only, sizeof path_only, "PATH=%s", dir);
  snprintf(path_after_missing, sizeof path_after_missing, "PATH=/nonexistent-dir:%s", dir);

  const char *env_dir[] = {path_only, NULL};
  const char *env_missing_first[] = {path_after_missing, NULL};
  const char *env_nowhere[] = {"PATH=/nonexistent-dir", NULL};
  const char *env_empty_element[] = {"PATH=", NULL};
  const char *env_no_path[] = {"X=1", NULL};

  const char *mytool[] = {"mytool", NULL};
  expect_output(mytool, env_dir, NULL, "found-by-path\n");
  expect_output(mytool, env_missing_first, NULL, "found-by-path\n");
  /* An empty PATH element is the working directory, which here is the child's new one. */
  expect_output(mytool, env_empty_element, dir, "found-by-path\n");
  expect_spawn_error(mytool, env_nowhere, ENOENT);

  /* The host's own PATH has ls on it. The child's does not, and that is the one that counts. */
  const char *ls[] = {"ls", "/dev/null", NULL};
  expect_spawn_error(ls, env_nowhere, ENOENT);
  expect_spawn_error(ls, env_dir, ENOENT);
  /* No PATH at all: the system default, as execvp does. */
  expect_output(ls, env_no_path, NULL, "/dev/null\n");

  /* Executable text without an interpreter line runs under sh, as it does from a shell. */
  const char *plain[] = {"plain", "arg", NULL};
  expect_output(plain, env_dir, NULL, "no-interpreter-line arg\n");

  const char *noexec[] = {"noexec", NULL};
  expect_spawn_error(noexec, env_dir, EACCES);

  remove_file(dir, "mytool");
  remove_file(dir, "plain");
  remove_file(dir, "noexec");
  CHECK(rmdir(dir) == 0);
}

static void test_program_not_found(void) {
  const char *missing[] = {"/nonexistent/program", "arg", NULL};
  expect_spawn_error(missing, BASE_ENV, ENOENT);
  const char *unnamed[] = {"", NULL};
  expect_spawn_error(unnamed, BASE_ENV, ENOENT);
  const char *a_directory[] = {"/usr/bin", NULL};
  expect_spawn_error(a_directory, BASE_ENV, EACCES);

  /* Found and executable, but its interpreter does not exist: only exec itself can tell. */
  char dir[PATH_MAX], script[PATH_MAX + 16];
  CHECK(make_tmpdir(dir, sizeof dir));
  write_file(dir, "orphan", "#!/nonexistent/interpreter\n", 0755);
  snprintf(script, sizeof script, "%s/orphan", dir);
  const char *orphan[] = {script, NULL};
  expect_spawn_error(orphan, BASE_ENV, ENOENT);
  remove_file(dir, "orphan");
  CHECK(rmdir(dir) == 0);
}

static void test_session_and_signal_state(void) {
  /* The host ignores one signal and blocks another. Neither may reach the child that way. */
  struct sigaction ignore, old_usr1;
  memset(&ignore, 0, sizeof ignore);
  ignore.sa_handler = SIG_IGN;
  sigemptyset(&ignore.sa_mask);
  CHECK(sigaction(SIGUSR1, &ignore, &old_usr1) == 0);
  sigset_t block, old_mask, now_mask;
  sigemptyset(&block);
  sigaddset(&block, SIGUSR2);
  CHECK(pthread_sigmask(SIG_BLOCK, &block, &old_mask) == 0);

  result r;
  CHECK_EQ_INT(run_sh("kill -USR1 $$; echo survived", &r), RCN_OK);
  CHECK_EQ_INT(r.info.signaled, 1);
  CHECK_EQ_INT(r.info.term_signal, SIGUSR1);
  CHECK_EQ_STR(text(&r.out), "");
  result_free(&r);
  CHECK_EQ_INT(run_sh("kill -USR2 $$; echo survived", &r), RCN_OK);
  CHECK_EQ_INT(r.info.signaled, 1);
  CHECK_EQ_INT(r.info.term_signal, SIGUSR2);
  result_free(&r);

  /* Spawning must hand the host its own mask back. */
  CHECK(pthread_sigmask(SIG_SETMASK, NULL, &now_mask) == 0);
  CHECK_EQ_INT(sigismember(&now_mask, SIGUSR2), 1);
  CHECK_EQ_INT(sigismember(&now_mask, SIGTERM), 0);
  CHECK_EQ_INT(sigismember(&now_mask, SIGINT), 0);
  CHECK(pthread_sigmask(SIG_SETMASK, &old_mask, NULL) == 0);
  CHECK(sigaction(SIGUSR1, &old_usr1, NULL) == 0);

  /* Leader of its own group and session. */
  sh_cmd cmd;
  sh_init(&cmd, "sleep 30");
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p != NULL) {
    pid_t pid = (pid_t)rcn_proc_pid(p);
    CHECK(pid > 0);
    CHECK_EQ_INT(getpgid(pid), pid);
    CHECK(getpgid(pid) != getpgrp());
    pid_t sid = getsid(pid);
    CHECK(sid == pid || (sid < 0 && errno == EPERM)); /* some systems hide other sessions */
    rcn_proc_free(p);
  }

  /* No controlling terminal without a pty. */
  CHECK_EQ_INT(run_sh("if ( : </dev/tty ) 2>/dev/null; then echo has-tty; else echo no-tty; fi", &r), RCN_OK);
  CHECK_EQ_STR(text(&r.out), "no-tty\n");
  result_free(&r);
}

/* ------------------------------------------------------------------------------------------------
 * Stopping
 * ---------------------------------------------------------------------------------------------- */

static void test_timeout_then_term(void) {
  sh_cmd cmd;
  sh_init(&cmd, "sleep 30");
  cmd.opts.timeout_ms = 200;
  result r;
  CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
  CHECK_EQ_INT(r.info.timed_out, 1);
  CHECK_EQ_INT(r.info.cancelled, 0);
  CHECK_EQ_INT(r.info.signaled, 1);
  CHECK_EQ_INT(r.info.term_signal, SIGTERM);
  CHECK(r.info.wall_ms >= 190 && r.info.wall_ms < 1900); /* well before the 2 s default grace */
  result_free(&r);

  /* A child that finishes in time is not marked, however late the caller comes to look. */
  sh_init(&cmd, "exit 3");
  cmd.opts.timeout_ms = 100;
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p == NULL) return;
  sleep_ms(300);
  memset(&r, 0, sizeof r);
  CHECK(pump_to_exit(p, &r));
  collect(p, &r);
  CHECK_EQ_INT(r.info.timed_out, 0);
  CHECK_EQ_INT(r.info.exit_code, 3);
  rcn_proc_free(p);
  result_free(&r);
}

static void test_timeout_escalates_to_kill(void) {
  sh_cmd cmd;
  sh_init(&cmd, "trap '' TERM; echo armed; sleep 30");
  cmd.opts.timeout_ms = 200;
  cmd.opts.kill_grace_ms = 300;
  result r;
  CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
  CHECK_EQ_INT(r.info.timed_out, 1);
  CHECK_EQ_INT(r.info.cancelled, 0);
  CHECK_EQ_INT(r.info.signaled, 1);
  CHECK_EQ_INT(r.info.term_signal, SIGKILL);
  CHECK(r.info.wall_ms >= 490 && r.info.wall_ms < 10000); /* not before timeout + grace */
  CHECK_EQ_STR(text(&r.out), "armed\n");
  result_free(&r);
}

typedef struct terminator {
  rcn_proc *proc;
  long delay_ms;
  rcn_status first, second;
} terminator;

static void *terminate_later(void *arg) {
  terminator *t = (terminator *)arg;
  sleep_ms(t->delay_ms);
  t->first = rcn_proc_terminate(t->proc);
  t->second = rcn_proc_terminate(t->proc);
  return NULL;
}

/* One thread sits in the pump with no time limit while another asks for the stop. With a child
 * that ignores TERM the pump has no event to wake it: only the wake-up from terminate lets it arm
 * the KILL. */
static void terminate_from_thread(const char *script, int expected_signal) {
  sh_cmd cmd;
  sh_init(&cmd, script);
  cmd.opts.kill_grace_ms = 300;
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p == NULL) return;
  result r;
  memset(&r, 0, sizeof r);
  CHECK(pump_until_seen(p, &r, "armed\n"));
  terminator t = {.proc = p, .delay_ms = 150, .first = -100, .second = -100};
  pthread_t thread;
  CHECK(pthread_create(&thread, NULL, terminate_later, &t) == 0);
  uint64_t start = rcn_now_ms();
  while (!r.exited) {
    if (pump_once(p, &r, -1, 4096) < 0) break;
  }
  uint64_t took = rcn_now_ms() - start;
  CHECK(pthread_join(thread, NULL) == 0);
  CHECK(r.exited);
  CHECK_EQ_INT(t.first, RCN_OK);
  CHECK_EQ_INT(t.second, RCN_OK);
  collect(p, &r);
  CHECK_EQ_INT(r.info.cancelled, 1);
  CHECK_EQ_INT(r.info.timed_out, 0);
  CHECK_EQ_INT(r.info.signaled, 1);
  CHECK_EQ_INT(r.info.term_signal, expected_signal);
  CHECK(took >= 140 && took < 10000);
  if (expected_signal == SIGKILL) CHECK(took >= 440);
  /* After the exit: still harmless, and the record does not change. */
  CHECK_EQ_INT(rcn_proc_terminate(p), RCN_OK);
  CHECK_EQ_INT(rcn_proc_signal(p, SIGTERM), RCN_E_CLOSED);
  rcn_proc_free(p);
  result_free(&r);
}

static void test_terminate_from_second_thread(void) {
  terminate_from_thread("echo armed; sleep 30", SIGTERM);
  terminate_from_thread("trap '' TERM; echo armed; sleep 30", SIGKILL);
}

/* The grandchild's pid arrives on stdout; after the stop it must be gone as well. */
static void group_is_killed(bool by_timeout, const char *script, uint64_t grace_ms) {
  sh_cmd cmd;
  sh_init(&cmd, script);
  cmd.opts.kill_grace_ms = grace_ms;
  if (by_timeout) cmd.opts.timeout_ms = 400;
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p == NULL) return;
  result r;
  memset(&r, 0, sizeof r);
  CHECK(pump_until_seen(p, &r, "\n"));
  pid_t grandchild = (pid_t)strtol(text(&r.out), NULL, 10);
  CHECK(grandchild > 1);
  CHECK(grandchild != (pid_t)rcn_proc_pid(p));
  CHECK_EQ_INT(kill(grandchild, 0), 0);
  CHECK_EQ_INT(rcn_proc_signal(p, 0), RCN_OK);
  if (!by_timeout) CHECK_EQ_INT(rcn_proc_terminate(p), RCN_OK);
  CHECK(pump_to_exit(p, &r));
  collect(p, &r);
  CHECK_EQ_INT(r.info.timed_out, by_timeout ? 1 : 0);
  CHECK_EQ_INT(r.info.cancelled, by_timeout ? 0 : 1);
  if (grandchild > 1) CHECK(gone_soon(grandchild));
  CHECK_EQ_INT(rcn_proc_signal(p, SIGTERM), RCN_E_CLOSED);
  rcn_proc_free(p);
  result_free(&r);
}

static void test_whole_group_is_killed(void) {
  group_is_killed(false, "sleep 300 & echo $!; wait", 2000);
  group_is_killed(true, "sleep 300 & echo $!; wait", 2000);
  /* The leader dies of the TERM, the grandchild ignores it: the pump has to stay for the KILL even
   * though the child it was started for is already gone. */
  group_is_killed(false, "(trap '' TERM; sleep 300) & echo $!; wait", 300);
}

static void test_background_holder_does_not_hang(void) {
  sh_cmd cmd;
  sh_init(&cmd, "sleep 300 & echo $!");
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p == NULL) return;
  result r;
  memset(&r, 0, sizeof r);
  uint64_t start = rcn_now_ms();
  CHECK(pump_to_exit(p, &r));
  uint64_t took = rcn_now_ms() - start;
  collect(p, &r);
  /* The shell is gone at once, sleep holds both pipes for minutes: the pump leaves after its drain
   * window, not before it and nowhere near the sleep. */
  CHECK(took >= 200 && took < 5000);
  CHECK_EQ_INT(r.info.exited, 1);
  CHECK_EQ_INT(r.info.exit_code, 0);
  CHECK(r.info.wall_ms < 5000);
  pid_t holder = (pid_t)strtol(text(&r.out), NULL, 10);
  CHECK(holder > 1);
  /* It was left alone, as a command that starts a server expects... */
  CHECK_EQ_INT(kill(holder, 0), 0);
  CHECK_EQ_INT(rcn_proc_signal(p, 0), RCN_OK);
  /* ...until the handle is freed. */
  rcn_proc_free(p);
  if (holder > 1) CHECK(gone_soon(holder));
  result_free(&r);
}

/* The child wrote, exited, and left a holder on the pipe. A caller that reads slowly, past the
 * drain window, still gets every byte the child wrote. */
static void test_slow_reader_loses_nothing(void) {
  sh_cmd cmd;
  sh_init(&cmd, "sleep 300 & awk 'BEGIN { for (i = 0; i < 1000; i++) printf \"%07d\\n\", i }'");
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p == NULL) return;
  sleep_ms(500);
  result r;
  memset(&r, 0, sizeof r);
  uint64_t give_up = rcn_now_ms() + 30000;
  while (!r.exited && rcn_now_ms() < give_up) {
    if (pump_once(p, &r, 1000, 64) < 0) break;
    sleep_ms(3);
  }
  CHECK(r.exited);
  CHECK_EQ_INT(r.out.len, 8000);
  CHECK(r.out.len == 8000 && memcmp(r.out.ptr + 7992, "0000999\n", 8) == 0);
  rcn_proc_free(p);
  result_free(&r);
}

static void test_free_kills_a_running_child(void) {
  rcn_proc_free(NULL);
  for (int use_pty = 0; use_pty <= 1; use_pty++) {
    sh_cmd cmd;
    sh_init(&cmd, "trap '' TERM; sleep 300");
    cmd.opts.use_pty = use_pty;
    rcn_proc *p = NULL;
    CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
    if (p == NULL) continue;
    pid_t pid = (pid_t)rcn_proc_pid(p);
    CHECK_EQ_INT(kill(pid, 0), 0);
    rcn_proc_free(p);
    /* Killed and reaped before free returned: not even a zombie is left. */
    CHECK(kill(pid, 0) != 0 && errno == ESRCH);
  }
}

/* ------------------------------------------------------------------------------------------------
 * Output caps
 * ---------------------------------------------------------------------------------------------- */

#define BIG_LINES 150000
#define BIG_BYTES (BIG_LINES * 7) /* "%06d\n" */

static char *big_expected(void) {
  char *all = (char *)malloc(BIG_BYTES + 1);
  if (all == NULL) return NULL;
  for (int i = 0; i < BIG_LINES; i++) snprintf(all + (size_t)i * 7, 8, "%06d\n", i);
  return all;
}

static void check_kept(const rcn_buf *kept, const char *all, size_t head, size_t tail) {
  char line[64];
  int line_len = snprintf(line, sizeof line, "\n[... %zu bytes truncated ...]\n", (size_t)BIG_BYTES - head - tail);
  CHECK_EQ_INT(kept->len, head + (size_t)line_len + tail);
  if (kept->len != head + (size_t)line_len + tail) return;
  CHECK(memcmp(kept->ptr, all, head) == 0);
  CHECK(memcmp(kept->ptr + head, line, (size_t)line_len) == 0);
  CHECK(memcmp(kept->ptr + head + (size_t)line_len, all + BIG_BYTES - tail, tail) == 0);
  CHECK_EQ_INT(kept->ptr[kept->len], 0);
}

static void test_megabyte_with_small_caps(void) {
  char *all = big_expected();
  CHECK(all != NULL);
  if (all == NULL) return;
  sh_cmd cmd;
  sh_init(&cmd, "awk 'BEGIN { for (i = 0; i < 150000; i++) printf \"%06d\\n\", i }'");
  cmd.opts.cap_head = 100;
  cmd.opts.cap_tail = 50;
  result r;
  CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
  /* The caps limit what is kept, never what is streamed. */
  CHECK_EQ_INT(r.out.len, BIG_BYTES);
  CHECK(r.out.len == BIG_BYTES && memcmp(r.out.ptr, all, BIG_BYTES) == 0);
  CHECK_EQ_INT(r.info.stdout_bytes, BIG_BYTES);
  CHECK_EQ_INT(r.info.stdout_dropped, BIG_BYTES - 150);
  CHECK_EQ_INT(r.info.stderr_bytes, 0);
  CHECK_EQ_INT(r.info.exit_code, 0);
  check_kept(&r.kept_out, all, 100, 50);
  result_free(&r);
  free(all);
}

/* A megabyte on each stream at once, default caps. If the pump ever stopped reading one of them
 * the child would block on a full pipe and this would time out. */
static void test_both_streams_flood(void) {
  char *all = big_expected();
  CHECK(all != NULL);
  if (all == NULL) return;
  result r;
  CHECK_EQ_INT(run_sh("awk 'BEGIN { for (i = 0; i < 150000; i++) { printf \"%06d\\n\", i; "
                      "printf \"%06d\\n\", i > \"/dev/stderr\" } }'",
                      &r),
               RCN_OK);
  CHECK_EQ_INT(r.info.exit_code, 0);
  CHECK(r.out.len == BIG_BYTES && memcmp(r.out.ptr, all, BIG_BYTES) == 0);
  CHECK(r.err.len == BIG_BYTES && memcmp(r.err.ptr, all, BIG_BYTES) == 0);
  CHECK_EQ_INT(r.info.stdout_dropped, BIG_BYTES - 16384 - 49152);
  CHECK_EQ_INT(r.info.stderr_dropped, BIG_BYTES - 16384 - 49152);
  check_kept(&r.kept_out, all, 16384, 49152);
  check_kept(&r.kept_err, all, 16384, 49152);
  result_free(&r);
  free(all);
}

/* No buffer from the caller: nothing is streamed, the child still never blocks, and the retained
 * output is the same. A snapshot can be taken while the child is running. */
static void test_pump_without_a_buffer(void) {
  char *all = big_expected();
  CHECK(all != NULL);
  if (all == NULL) return;
  sh_cmd cmd;
  sh_init(&cmd, "awk 'BEGIN { for (i = 0; i < 150000; i++) printf \"%06d\\n\", i }'; sleep 0.2");
  cmd.opts.cap_head = 700;
  cmd.opts.cap_tail = 70;
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p != NULL) {
    rcn_pump_event ev = {.kind = -1, .len = 99};
    bool saw_output_event = false;
    uint64_t give_up = rcn_now_ms() + 30000;
    while (ev.kind != RCN_EV_EXIT && rcn_now_ms() < give_up) {
      if (rcn_proc_pump(p, 50, NULL, 0, &ev) != RCN_OK) break;
      if (ev.kind == RCN_EV_STDOUT || ev.kind == RCN_EV_STDERR) saw_output_event = true;
      if (ev.kind == RCN_EV_NONE) {
        rcn_buf snapshot;
        CHECK_EQ_INT(rcn_proc_retained(p, RCN_EV_STDOUT, &snapshot), RCN_OK);
        rcn_buf_free(&snapshot);
      }
    }
    CHECK_EQ_INT(ev.kind, RCN_EV_EXIT);
    CHECK(!saw_output_event);
    rcn_buf kept;
    CHECK_EQ_INT(rcn_proc_retained(p, RCN_EV_STDOUT, &kept), RCN_OK);
    check_kept(&kept, all, 700, 70);
    rcn_buf_free(&kept);
    rcn_proc_free(p);
  }
  free(all);
}

static void expect_kept(const char *script, uint64_t head, uint64_t tail, const char *expected, size_t expected_len,
                        uint64_t dropped) {
  sh_cmd cmd;
  sh_init(&cmd, script);
  cmd.opts.cap_head = head;
  cmd.opts.cap_tail = tail;
  result r;
  CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
  CHECK_EQ_INT(r.kept_out.len, expected_len);
  CHECK(r.kept_out.len == expected_len && memcmp(r.kept_out.ptr, expected, expected_len) == 0);
  CHECK_EQ_INT(r.info.stdout_dropped, dropped);
  result_free(&r);
}

static void test_cut_points_respect_utf8(void) {
  /* 22 bytes. The head would end after two of the three bytes of a euro sign, the tail would
   * start on the last byte of another. Both halves are left out of the rendering. */
  const char cut_euro[] = "abc\n[... 13 bytes truncated ...]\nxyz";
  expect_kept("printf 'abc\\342\\202\\254'; printf '0123456789'; printf '\\342\\202\\254xyz'", 5, 4, cut_euro,
              sizeof cut_euro - 1, 13);

  /* A four-byte character cut after three bytes, and its neighbour cut down to its last three. */
  const char cut_emoji[] = "ab\n[... 12 bytes truncated ...]\n!";
  expect_kept("printf 'ab\\360\\237\\230\\200'; printf '0123456789'; printf '\\360\\237\\230\\200!'", 5, 4, cut_emoji,
              sizeof cut_emoji - 1, 12);

  /* Bytes that are not UTF-8 at all: nothing to repair, nothing read out of bounds. An invalid
   * lead byte is kept; at most three stray continuation bytes are skipped at the tail. */
  const char not_utf8[] = "ab\377\376\200\n[... 10 bytes truncated ...]\n\200\200z";
  expect_kept("printf 'ab\\377\\376\\200'; printf '0123456789'; printf '\\200\\200\\200\\200\\200z'", 5, 6, not_utf8,
              sizeof not_utf8 - 1, 10);

  /* Nothing dropped means no cut: the bytes come back exactly, half a character included. */
  const char whole[] = "ab\342\202";
  expect_kept("printf 'ab\\342\\202'", 2, 2, whole, sizeof whole - 1, 0);
  expect_kept("printf 'ab\\342\\202'", 100, 100, whole, sizeof whole - 1, 0);

  /* A cut that happens to fall between characters changes nothing either. */
  const char clean[] = "ab\342\202\254\n[... 10 bytes truncated ...]\n\342\202\254z";
  expect_kept("printf 'ab\\342\\202\\254'; printf '0123456789'; printf '\\342\\202\\254z'", 5, 4, clean,
              sizeof clean - 1, 10);
}

/* The ring against a plain reference, with awkward chunk sizes, under the sanitizers. */
static void test_capture_ring(void) {
  enum { TOTAL = 5000, HEAD = 37, TAIL = 101 };
  uint8_t data[TOTAL];
  uint32_t seed = 12345;
  for (int i = 0; i < TOTAL; i++) {
    seed = seed * 1664525u + 1013904223u;
    data[i] = (uint8_t)('a' + (seed >> 24) % 26);
  }
  static const size_t chunks[] = {1, 2, 3, 7, 36, 37, 38, 100, 101, 102, 203, 999, 5000};
  for (size_t c = 0; c < sizeof chunks / sizeof chunks[0]; c++) {
    pr_capture cap;
    CHECK(pr_capture_init(&cap, HEAD, TAIL) == 0);
    size_t fed = 0;
    while (fed < TOTAL) {
      size_t n = chunks[c] < TOTAL - fed ? chunks[c] : TOTAL - fed;
      pr_capture_feed(&cap, data + fed, n);
      fed += n;
      /* At every step: head is the start, tail is the end, the count is exact. */
      size_t tail_len = fed > HEAD ? (fed - HEAD < TAIL ? fed - HEAD : TAIL) : 0;
      size_t head_len = fed < HEAD ? fed : HEAD;
      CHECK_EQ_INT(pr_capture_dropped(&cap), fed - head_len - tail_len);
    }
    rcn_buf out = {0};
    CHECK(pr_capture_render(&cap, &out) == 0);
    char line[64];
    int line_len = snprintf(line, sizeof line, "\n[... %d bytes truncated ...]\n", TOTAL - HEAD - TAIL);
    CHECK_EQ_INT(out.len, HEAD + (size_t)line_len + TAIL);
    if (out.len == HEAD + (size_t)line_len + TAIL) {
      CHECK(memcmp(out.ptr, data, HEAD) == 0);
      CHECK(memcmp(out.ptr + HEAD, line, (size_t)line_len) == 0);
      CHECK(memcmp(out.ptr + HEAD + line_len, data + TOTAL - TAIL, TAIL) == 0);
    }
    rcn_buf_free(&out);
    pr_capture_free(&cap);
  }
  pr_capture empty = {0};
  rcn_buf out = {0};
  CHECK(pr_capture_render(&empty, &out) == 0);
  CHECK_EQ_INT(out.len, 0);
  rcn_buf_free(&out);
}

/* ------------------------------------------------------------------------------------------------
 * Pseudo-terminal
 * ---------------------------------------------------------------------------------------------- */

/* A sandbox around the test run may forbid terminals altogether. That is the sandbox's doing, not
 * a failure of the code under test, so the pty tests are skipped with a note. */
static bool pty_available(void) {
  int master = posix_openpt(O_RDWR | O_NOCTTY);
  int err = errno;
  bool ok = false;
  if (master >= 0) {
    char name[128];
    if (grantpt(master) == 0 && unlockpt(master) == 0 && ptsname_r(master, name, sizeof name) == 0) {
      int slave = open(name, O_RDWR | O_NOCTTY);
      err = errno;
      ok = slave >= 0;
      if (slave >= 0) close(slave);
    } else {
      err = errno;
    }
    close(master);
  }
  if (!ok) fprintf(stderr, "skip: no pseudo-terminal can be opened here (errno %d: %s)\n", err, strerror(err));
  return ok;
}

static void test_pty_is_a_terminal(void) {
  if (!pty_available()) return;
  sh_cmd cmd;
  sh_init(&cmd, "test -t 1 && echo out-is-tty; test -t 2 && echo err-is-tty 1>&2; "
                "test -t 0 || echo in-is-not-tty; stty size </dev/tty");
  cmd.opts.use_pty = 1;
  cmd.opts.pty_rows = 30;
  cmd.opts.pty_cols = 100;
  result r;
  CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
  /* One stream, delivered as stdout; the terminal turns each newline into CR LF. The last line
   * also proves the pty is the controlling terminal: /dev/tty only opens if there is one. */
  CHECK_EQ_STR(text(&r.out), "out-is-tty\r\nerr-is-tty\r\nin-is-not-tty\r\n30 100\r\n");
  CHECK_EQ_STR(text(&r.kept_out), text(&r.out));
  CHECK_EQ_INT(r.err_events, 0);
  CHECK_EQ_INT(r.kept_err.len, 0);
  CHECK_EQ_INT(r.info.exit_code, 0);
  CHECK_EQ_INT(r.info.exited, 1);
  result_free(&r);

  /* Nothing is lost when a child writes a lot to the terminal and exits straight away. */
  sh_init(&cmd, "awk 'BEGIN { for (i = 0; i < 20000; i++) printf \"%06d\\n\", i }'");
  cmd.opts.use_pty = 1;
  CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
  CHECK_EQ_INT(r.out.len, 20000 * 8);
  CHECK(r.out.len == 160000 && memcmp(r.out.ptr + 160000 - 8, "019999\r\n", 8) == 0);
  result_free(&r);
}

static void test_pty_input_and_resize(void) {
  if (!pty_available()) return;
  sh_cmd cmd;
  sh_init(&cmd, "test -t 0 && echo in-is-tty; stty size; read line; echo \"got:$line\"; stty size; "
                "cat >/dev/null; echo done");
  cmd.opts.use_pty = 1;
  cmd.opts.stdin_mode = RCN_STDIN_PIPE;
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p == NULL) return;
  result r;
  memset(&r, 0, sizeof r);
  CHECK(pump_until_seen(p, &r, "in-is-tty\r\n24 80\r\n")); /* the default size */
  CHECK_EQ_INT(rcn_proc_resize(p, 0, 80), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_proc_resize(p, 40, 120), RCN_OK);
  size_t written = 0;
  CHECK_EQ_INT(rcn_proc_write(p, (const uint8_t *)"hello\n", 6, &written), RCN_OK);
  CHECK_EQ_INT(written, 6);
  CHECK(pump_until_seen(p, &r, "got:hello\r\n40 120\r\n"));
  /* On a terminal, closing stdin is the EOF character; cat ends and the script carries on. */
  CHECK_EQ_INT(rcn_proc_close_stdin(p), RCN_OK);
  CHECK_EQ_INT(rcn_proc_close_stdin(p), RCN_OK);
  CHECK_EQ_INT(rcn_proc_write(p, (const uint8_t *)"x", 1, &written), RCN_E_CLOSED);
  CHECK(pump_to_exit(p, &r));
  collect(p, &r);
  CHECK(strstr(text(&r.out), "done\r\n") != NULL);
  CHECK_EQ_INT(r.info.exit_code, 0);
  CHECK_EQ_INT(rcn_proc_resize(p, 10, 10), RCN_E_CLOSED);
  rcn_proc_free(p);
  result_free(&r);
}

/* ------------------------------------------------------------------------------------------------
 * Descriptors
 * ---------------------------------------------------------------------------------------------- */

static void test_child_inherits_only_stdio(void) {
  /* Descriptors a careless host left inheritable: low ones, a pipe, and one far up. */
  int stray[6];
  for (int i = 0; i < 4; i++) stray[i] = open("/dev/null", O_RDONLY);
  int pipe_fds[2];
  CHECK(pipe(pipe_fds) == 0);
  stray[4] = dup2(pipe_fds[0], 200);
  stray[5] = dup2(pipe_fds[1], 777);
  for (int i = 0; i < 6; i++) CHECK(stray[i] >= 0);

  /* The shell lists its own descriptors. While it reads the directory it holds that as 3, so
   * "0 1 2 3" is a child that was given its stdio and nothing else. */
  static const char list_fds[] = "for f in /dev/fd/*; do printf '%s ' \"${f##*/}\"; done";
  result r;
  CHECK_EQ_INT(run_sh(list_fds, &r), RCN_OK);
  CHECK_EQ_STR(text(&r.out), "0 1 2 3 ");
  result_free(&r);

  sh_cmd cmd;
  sh_init(&cmd, list_fds);
  cmd.opts.stdin_mode = RCN_STDIN_PIPE;
  cmd.opts.merge_stderr = 1;
  CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
  CHECK_EQ_STR(text(&r.out), "0 1 2 3 ");
  result_free(&r);

  if (pty_available()) {
    sh_init(&cmd, list_fds);
    cmd.opts.use_pty = 1;
    CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
    CHECK_EQ_STR(text(&r.out), "0 1 2 3 ");
    result_free(&r);
    cmd.opts.stdin_mode = RCN_STDIN_PIPE;
    CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
    CHECK_EQ_STR(text(&r.out), "0 1 2 3 ");
    result_free(&r);
  }

  for (int i = 0; i < 6; i++) close(stray[i]);
  close(pipe_fds[0]);
  close(pipe_fds[1]);
}

static void test_parent_leaks_no_descriptors(void) {
  bool pty = pty_available();
  int before = count_open_fds();
  for (int i = 0; i < 50; i++) {
    sh_cmd cmd;
    sh_init(&cmd, "echo x; echo y 1>&2");
    cmd.opts.stdin_mode = i % 2;
    cmd.opts.merge_stderr = (i / 2) % 2;
    cmd.opts.use_pty = pty && i % 5 == 4;
    result r;
    CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
    CHECK_EQ_INT(r.info.exit_code, 0);
    result_free(&r);
  }
  CHECK_EQ_INT(count_open_fds(), before);

  /* Failed spawns, and handles freed while the child is still running, give everything back too. */
  const char *missing[] = {"/nonexistent/program", NULL};
  for (int i = 0; i < 10; i++) {
    expect_spawn_error(missing, BASE_ENV, ENOENT);
    sh_cmd cmd;
    sh_init(&cmd, "sleep 300");
    cmd.opts.stdin_mode = RCN_STDIN_PIPE;
    cmd.opts.use_pty = pty && i % 2 == 1;
    rcn_proc *p = NULL;
    CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
    rcn_proc_free(p);
  }
  CHECK_EQ_INT(count_open_fds(), before);
}

/* ------------------------------------------------------------------------------------------------
 * The edges of the interface
 * ---------------------------------------------------------------------------------------------- */

static void test_arguments_and_states(void) {
  sh_cmd cmd;
  sh_init(&cmd, "sleep 30");
  rcn_proc *p = (rcn_proc *)&cmd;
  CHECK_EQ_INT(rcn_proc_spawn(NULL, &p), RCN_E_INVAL);
  CHECK(p == NULL);
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, NULL), RCN_E_INVAL);
  rcn_spawn_opts bad = cmd.opts;
  bad.argv = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&bad, &p), RCN_E_INVAL);
  bad = cmd.opts;
  bad.envp = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&bad, &p), RCN_E_INVAL);
  bad = cmd.opts;
  bad.stdin_mode = 7;
  CHECK_EQ_INT(rcn_proc_spawn(&bad, &p), RCN_E_INVAL);
  bad = cmd.opts;
  bad.struct_size = 2;
  CHECK_EQ_INT(rcn_proc_spawn(&bad, &p), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_proc_pid(NULL), -1);

  /* A caller built against a shorter struct: what lies past its struct_size is not looked at. */
  rcn_spawn_opts older = cmd.opts;
  older.cwd = "/nonexistent/would-fail-if-read";
  older.stdin_mode = 99;
  older.struct_size = (uint32_t)offsetof(rcn_spawn_opts, cwd);
  CHECK_EQ_INT(rcn_proc_spawn(&older, &p), RCN_OK);
  if (p == NULL) return;

  rcn_exit_info info;
  rcn_pump_event ev;
  uint8_t buf[16];
  rcn_buf kept;
  CHECK_EQ_INT(rcn_proc_exit_info(p, &info), RCN_E_STATE);
  CHECK_EQ_INT(rcn_proc_exit_info(p, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_proc_pump(p, 0, buf, sizeof buf, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_proc_pump(p, 0, NULL, 4, &ev), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_proc_pump(NULL, 0, buf, sizeof buf, &ev), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_proc_retained(p, 42, &kept), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_proc_retained(p, RCN_EV_STDOUT, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_proc_retained(p, RCN_EV_STDOUT, &kept), RCN_OK);
  CHECK(kept.ptr != NULL && kept.len == 0 && kept.ptr[0] == 0);
  rcn_buf_free(&kept);
  CHECK_EQ_INT(rcn_proc_signal(p, -1), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_proc_signal(p, 100000), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_proc_signal(p, 0), RCN_OK);
  CHECK_EQ_INT(rcn_proc_resize(p, 24, 80), RCN_E_STATE);
  CHECK_EQ_INT(rcn_proc_write(p, buf, 1, NULL), RCN_E_INVAL);

  /* A poll returns at once, a bounded wait returns when its time is up. */
  uint64_t start = rcn_now_ms();
  CHECK_EQ_INT(rcn_proc_pump(p, 0, buf, sizeof buf, &ev), RCN_OK);
  CHECK_EQ_INT(ev.kind, RCN_EV_NONE);
  CHECK(rcn_now_ms() - start < 150);
  start = rcn_now_ms();
  CHECK_EQ_INT(rcn_proc_pump(p, 150, buf, sizeof buf, &ev), RCN_OK);
  CHECK_EQ_INT(ev.kind, RCN_EV_NONE);
  CHECK(rcn_now_ms() - start >= 140 && rcn_now_ms() - start < 3000);

  /* A signal of the caller's choosing reaches the child; afterwards the group is gone. */
  CHECK_EQ_INT(rcn_proc_signal(p, SIGINT), RCN_OK);
  result r;
  memset(&r, 0, sizeof r);
  CHECK(pump_to_exit(p, &r));
  collect(p, &r);
  CHECK_EQ_INT(r.info.signaled, 1);
  CHECK_EQ_INT(r.info.term_signal, SIGINT);
  CHECK_EQ_INT(r.info.cancelled, 0);
  CHECK_EQ_INT(rcn_proc_signal(p, SIGINT), RCN_E_CLOSED);
  CHECK_EQ_INT(rcn_proc_signal(p, 0), RCN_E_CLOSED);
  /* After the exit the pump just says so again. */
  CHECK_EQ_INT(rcn_proc_pump(p, -1, buf, sizeof buf, &ev), RCN_OK);
  CHECK_EQ_INT(ev.kind, RCN_EV_EXIT);
  CHECK_EQ_INT(rcn_proc_exit_info(p, &info), RCN_OK);
  rcn_proc_free(p);
  result_free(&r);
}

/* ------------------------------------------------------------------------------------------------
 * Other threads while one pumps (this is what the thread sanitizer run is for)
 * ---------------------------------------------------------------------------------------------- */

#define CHATTER_LINES 300

typedef struct chatter {
  rcn_proc *proc;
  bool resize;
  bool failed;
} chatter;

static void *chatter_run(void *arg) {
  chatter *c = (chatter *)arg;
  for (int i = 0; i < CHATTER_LINES && !c->failed; i++) {
    char line[32];
    size_t len = (size_t)snprintf(line, sizeof line, "line %04d\n", i);
    size_t done = 0;
    while (done < len) {
      size_t written = 0;
      if (rcn_proc_write(c->proc, (const uint8_t *)line + done, len - done, &written) != RCN_OK) {
        c->failed = true;
        break;
      }
      done += written;
    }
    if (rcn_proc_signal(c->proc, 0) != RCN_OK) c->failed = true;
    if (c->resize && rcn_proc_resize(c->proc, (uint16_t)(20 + i % 10), 80) != RCN_OK) c->failed = true;
  }
  if (rcn_proc_close_stdin(c->proc) != RCN_OK) c->failed = true;
  return NULL;
}

static void chatter_while_pumping(bool use_pty) {
  const char *argv[] = {"cat", NULL};
  rcn_spawn_opts opts;
  opts_init(&opts, argv);
  opts.stdin_mode = RCN_STDIN_PIPE;
  opts.use_pty = use_pty;
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&opts, &p), RCN_OK);
  if (p == NULL) return;
  chatter c = {.proc = p, .resize = use_pty, .failed = false};
  pthread_t thread;
  CHECK(pthread_create(&thread, NULL, chatter_run, &c) == 0);
  result r;
  memset(&r, 0, sizeof r);
  while (!r.exited) {
    if (pump_once(p, &r, -1, 4096) < 0) break;
  }
  CHECK(pthread_join(thread, NULL) == 0);
  CHECK(r.exited);
  CHECK(!c.failed);
  collect(p, &r);
  CHECK_EQ_INT(r.info.exited, 1);
  CHECK_EQ_INT(r.info.exit_code, 0);
  if (!use_pty) {
    CHECK_EQ_INT(r.out.len, CHATTER_LINES * 10);
    CHECK(r.out.len >= 10 && memcmp(r.out.ptr + r.out.len - 10, "line 0299\n", 10) == 0);
  } else {
    /* The terminal echoes each line as it is typed and cat prints it again when it reads it. The two
     * are not in step, and on Linux they interleave at any byte: CI once read
     * "liline 0292\r\nne 0299", the echo of line 299 cut by cat's copy of line 292. So check what
     * arrived, not where: every byte of the lines, twice over. */
    size_t want[256] = {0}, got[256] = {0};
    size_t want_len = 0;
    for (int i = 0; i < CHATTER_LINES; i++) {
      char line[32];
      int len = snprintf(line, sizeof line, "line %04d\r\n", i);
      for (int k = 0; k < len; k++) want[(unsigned char)line[k]] += 2;
      want_len += 2 * (size_t)len;
    }
    /* The terminal may also echo the two end-of-file characters close_stdin sends: macOS shows
     * each as "^D" and two backspaces, Linux shows nothing. */
    static const char eof_echo[] = "^D\b\b";
    size_t eof_len = sizeof eof_echo - 1;
    size_t eofs = r.out.len > want_len ? (r.out.len - want_len) / eof_len : 0;
    CHECK(eofs <= 2 && r.out.len == want_len + eofs * eof_len);
    for (size_t e = 0; e < eofs; e++) {
      for (size_t k = 0; k < eof_len; k++) want[(unsigned char)eof_echo[k]]++;
    }
    for (size_t k = 0; k < r.out.len; k++) got[(unsigned char)r.out.ptr[k]]++;
    CHECK(memcmp(got, want, sizeof want) == 0);
  }
  rcn_proc_free(p);
  result_free(&r);
}

static void test_other_threads_while_pumping(void) {
  chatter_while_pumping(false);
  if (pty_available()) chatter_while_pumping(true);
}

/* Several threads spawn at once. Each child inherits, for a moment, the other threads' pipes;
 * nobody may end up waiting on somebody else's child or reading somebody else's output. */
#define SPAWNERS 4
#define SPAWNS_EACH 6

typedef struct spawner {
  int id;
  int failures;
  char script[SPAWNS_EACH][64];
  char expected[SPAWNS_EACH][32];
} spawner;

/* The scripts are formatted before the threads start, not in them. Under the thread sanitizer on
 * macOS a thread inside snprintf while another thread forks deadlocks in the sanitizer's own
 * runtime (its fork hook holds its locks and waits for libc's locale lock; the thread that holds
 * that lock waits for the sanitizer's). The first review run of this test hung there for the full
 * ten minutes. Nothing of the kind exists in a plain build, and none of it is the library's. */
static void spawner_prepare(spawner *me, int id) {
  me->id = id;
  me->failures = 0;
  for (int i = 0; i < SPAWNS_EACH; i++) {
    snprintf(me->script[i], sizeof me->script[i], "echo t%d-%d; exit %d", id, i, 10 + i);
    snprintf(me->expected[i], sizeof me->expected[i], "t%d-%d\n", id, i);
  }
}

static void *spawner_run(void *arg) {
  spawner *me = (spawner *)arg;
  for (int i = 0; i < SPAWNS_EACH; i++) {
    char got[64];
    const char *script = me->script[i], *expected = me->expected[i];
    const char *argv[] = {"/bin/sh", "-c", script, NULL};
    rcn_spawn_opts opts;
    opts_init(&opts, argv);
    opts.stdin_mode = i % 2;
    rcn_proc *p = NULL;
    if (rcn_proc_spawn(&opts, &p) != RCN_OK) {
      me->failures++;
      continue;
    }
    size_t len = 0;
    rcn_pump_event ev = {.kind = RCN_EV_NONE, .len = 0};
    while (ev.kind != RCN_EV_EXIT) {
      if (rcn_proc_pump(p, -1, (uint8_t *)got + len, sizeof got - 1 - len, &ev) != RCN_OK) break;
      if (ev.kind == RCN_EV_STDOUT) len += ev.len;
    }
    got[len] = '\0';
    rcn_exit_info info;
    if (ev.kind != RCN_EV_EXIT || rcn_proc_exit_info(p, &info) != RCN_OK || info.exit_code != 10 + i ||
        strcmp(got, expected) != 0) {
      me->failures++;
    }
    rcn_proc_free(p);
  }
  return NULL;
}

static void test_spawning_from_many_threads(void) {
  spawner spawners[SPAWNERS];
  pthread_t threads[SPAWNERS];
  for (int i = 0; i < SPAWNERS; i++) spawner_prepare(&spawners[i], i);
  for (int i = 0; i < SPAWNERS; i++) CHECK(pthread_create(&threads[i], NULL, spawner_run, &spawners[i]) == 0);
  for (int i = 0; i < SPAWNERS; i++) {
    CHECK(pthread_join(threads[i], NULL) == 0);
    CHECK_EQ_INT(spawners[i].failures, 0);
  }
}

/* ------------------------------------------------------------------------------------------------
 * Added in review: edges the first round of tests did not reach
 * ---------------------------------------------------------------------------------------------- */

/* Closing stdin on a terminal must end the input even when the last line was never finished. One
 * EOF character only hands the unfinished line to the reader, which then waits for more. */
static void test_pty_close_stdin_ends_a_partial_line(void) {
  if (!pty_available()) return;
  const char *argv[] = {"cat", NULL};
  rcn_spawn_opts opts;
  opts_init(&opts, argv);
  opts.stdin_mode = RCN_STDIN_PIPE;
  opts.use_pty = 1;
  opts.timeout_ms = 5000; /* a cat that never sees end of file is reported as timed out, not as a hang */
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&opts, &p), RCN_OK);
  if (p == NULL) return;
  result r;
  memset(&r, 0, sizeof r);
  size_t written = 0;
  CHECK_EQ_INT(rcn_proc_write(p, (const uint8_t *)"abc", 3, &written), RCN_OK);
  CHECK_EQ_INT(written, 3);
  CHECK(pump_until_seen(p, &r, "abc")); /* the terminal's echo: the bytes sit in its line buffer */
  CHECK_EQ_INT(rcn_proc_close_stdin(p), RCN_OK);
  CHECK(pump_to_exit(p, &r));
  collect(p, &r);
  CHECK_EQ_INT(r.info.timed_out, 0);
  CHECK_EQ_INT(r.info.exited, 1);
  CHECK_EQ_INT(r.info.exit_code, 0);
  CHECK_EQ_INT(count_of(text(&r.out), "abc"), 2); /* echoed once, written by cat once */
  rcn_proc_free(p);
  result_free(&r);
}

/* A deadline nobody will live to see is "no deadline", not an argument the kernel's wait rejects. */
static void test_far_away_deadlines(void) {
  static const uint64_t far[] = {UINT64_MAX, UINT64_MAX / 2, (uint64_t)INT64_MAX, (uint64_t)1 << 50, (uint64_t)1 << 40};
  for (size_t i = 0; i < sizeof far / sizeof far[0]; i++) {
    sh_cmd cmd;
    sh_init(&cmd, "sleep 0.2; echo ok");
    cmd.opts.timeout_ms = far[i];
    cmd.opts.kill_grace_ms = far[i];
    rcn_proc *p = NULL;
    CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
    if (p == NULL) continue;
    result r;
    memset(&r, 0, sizeof r);
    /* No limit from the caller either, so the far deadline is the only one the wait is given. */
    while (!r.exited) {
      if (pump_once(p, &r, -1, 4096) < 0) break;
    }
    CHECK(r.exited);
    if (r.exited) {
      collect(p, &r);
      CHECK_EQ_INT(r.info.timed_out, 0);
      CHECK_EQ_INT(r.info.exit_code, 0);
      CHECK_EQ_STR(text(&r.out), "ok\n");
    }
    rcn_proc_free(p);
    result_free(&r);
  }
}

static void test_cap_boundaries(void) {
  /* Exactly full is not truncated; one byte more is, by exactly one byte. */
  expect_kept("printf abcde", 5, 3, "abcde", 5, 0);
  expect_kept("printf abcdef", 5, 3, "abcdef", 6, 0);
  expect_kept("printf abcdefgh", 5, 3, "abcdefgh", 8, 0);
  const char one_over[] = "abcde\n[... 1 bytes truncated ...]\nghi";
  expect_kept("printf abcdefghi", 5, 3, one_over, sizeof one_over - 1, 1);
  /* The smallest caps there are. */
  expect_kept("printf ab", 1, 1, "ab", 2, 0);
  const char tiny[] = "a\n[... 1 bytes truncated ...]\nc";
  expect_kept("printf abc", 1, 1, tiny, sizeof tiny - 1, 1);
  /* One character cut in three: neither fragment may be shown, and nothing is read out of bounds. */
  const char no_fragments[] = "\n[... 1 bytes truncated ...]\n";
  expect_kept("printf '\\342\\202\\254'", 1, 1, no_fragments, sizeof no_fragments - 1, 1);
  /* Nothing at all. */
  expect_kept(":", 1, 1, "", 0, 0);
}

/* Caps no machine can hold are an error from spawn. Nothing is started and nothing is left open. */
static void test_absurd_caps_are_refused(void) {
  int before = count_open_fds();
  for (int which = 0; which < 2; which++) {
    sh_cmd cmd;
    sh_init(&cmd, "echo never");
    if (which == 0) cmd.opts.cap_head = UINT64_MAX;
    if (which == 1) cmd.opts.cap_tail = UINT64_MAX;
    rcn_proc *p = (rcn_proc *)&cmd;
    CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_E_NOMEM);
    CHECK(p == NULL);
  }
  CHECK_EQ_INT(count_open_fds(), before);
  check_no_children_left();
}

/* A caller built against a longer struct than this library knows: the extra bytes are not ours. */
static void test_newer_caller_struct(void) {
  struct {
    rcn_spawn_opts opts;
    uint8_t future[48];
  } big;
  static const char *const argv[] = {"/bin/sh", "-c", "echo newer", NULL};
  memset(&big, 0xA5, sizeof big);
  opts_init(&big.opts, argv);
  big.opts.struct_size = (uint32_t)sizeof big;
  result r;
  CHECK_EQ_INT(run(&big.opts, &r), RCN_OK);
  CHECK_EQ_STR(text(&r.out), "newer\n");
  result_free(&r);
}

/* One byte per call: both streams still arrive whole and unmixed, and neither starves the other. */
static void test_one_byte_buffer(void) {
  sh_cmd cmd;
  sh_init(&cmd, "printf abc; printf xyz 1>&2");
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p == NULL) return;
  result r;
  memset(&r, 0, sizeof r);
  uint64_t give_up = rcn_now_ms() + 20000;
  while (!r.exited && rcn_now_ms() < give_up) {
    if (pump_once(p, &r, 1000, 1) < 0) break;
  }
  CHECK(r.exited);
  CHECK_EQ_STR(text(&r.out), "abc");
  CHECK_EQ_STR(text(&r.err), "xyz");
  CHECK_EQ_INT(r.out_events, 3);
  CHECK_EQ_INT(r.err_events, 3);
  rcn_proc_free(p);
  result_free(&r);
}

/* A caller that never blocks: max_wait_ms 0 every time, sleeping on its own in between. */
static void test_polling_pump(void) {
  sh_cmd cmd;
  sh_init(&cmd, "echo hi; echo there 1>&2; sleep 0.2; exit 2");
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p == NULL) return;
  result r;
  memset(&r, 0, sizeof r);
  uint64_t give_up = rcn_now_ms() + 20000;
  int idle = 0;
  while (!r.exited && rcn_now_ms() < give_up) {
    uint64_t before = rcn_now_ms();
    int kind = pump_once(p, &r, 0, 4096);
    CHECK(rcn_now_ms() - before < 500);
    if (kind < 0) break;
    if (kind == RCN_EV_NONE) {
      idle++;
      sleep_ms(2);
    }
  }
  CHECK(r.exited);
  CHECK(idle > 10); /* it really did come back empty-handed while the child slept */
  collect(p, &r);
  CHECK_EQ_STR(text(&r.out), "hi\n");
  CHECK_EQ_STR(text(&r.err), "there\n");
  CHECK_EQ_INT(r.info.exit_code, 2);
  CHECK(r.info.wall_ms >= 150);
  rcn_proc_free(p);
  result_free(&r);
}

/* A group that is stopped and ignores TERM as well. The KILL after the grace period still ends it:
 * that one works on a stopped process. */
static void test_stopped_child_is_still_killed(void) {
  sh_cmd cmd;
  sh_init(&cmd, "trap '' TERM; echo armed; sleep 30");
  cmd.opts.kill_grace_ms = 300;
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p == NULL) return;
  result r;
  memset(&r, 0, sizeof r);
  CHECK(pump_until_seen(p, &r, "armed\n"));
  CHECK_EQ_INT(rcn_proc_signal(p, SIGSTOP), RCN_OK);
  sleep_ms(50);
  uint64_t start = rcn_now_ms();
  CHECK_EQ_INT(rcn_proc_terminate(p), RCN_OK);
  CHECK(pump_to_exit(p, &r));
  uint64_t took = rcn_now_ms() - start;
  collect(p, &r);
  CHECK_EQ_INT(r.info.cancelled, 1);
  CHECK_EQ_INT(r.info.signaled, 1);
  CHECK_EQ_INT(r.info.term_signal, SIGKILL);
  CHECK(took >= 290 && took < 10000);
  rcn_proc_free(p);
  result_free(&r);
  check_no_children_left();
}

/* The timeout fires, the child handles TERM and leaves with a status of its own choosing: both
 * facts are reported, and the KILL never has to come. */
static void test_timeout_with_a_graceful_child(void) {
  sh_cmd cmd;
  sh_init(&cmd, "trap 'echo bye; exit 9' TERM; echo armed; while :; do sleep 0.05; done");
  cmd.opts.timeout_ms = 300;
  cmd.opts.kill_grace_ms = 20000;
  result r;
  CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
  CHECK_EQ_INT(r.info.timed_out, 1);
  CHECK_EQ_INT(r.info.cancelled, 0);
  CHECK_EQ_INT(r.info.exited, 1);
  CHECK_EQ_INT(r.info.exit_code, 9);
  CHECK_EQ_INT(r.info.signaled, 0);
  CHECK_EQ_STR(text(&r.out), "armed\nbye\n");
  CHECK(r.elapsed_ms < 10000); /* nowhere near the grace period */
  result_free(&r);
}

/* The child closes both of its output streams and carries on. End of output is not end of child. */
static void test_child_that_closes_its_output(void) {
  result r;
  CHECK_EQ_INT(run_sh("exec 1>&- 2>&-; sleep 0.4; exit 4", &r), RCN_OK);
  CHECK_EQ_INT(r.info.exited, 1);
  CHECK_EQ_INT(r.info.exit_code, 4);
  CHECK(r.info.wall_ms >= 350);
  CHECK_EQ_INT(r.out.len, 0);
  CHECK_EQ_INT(r.err.len, 0);
  result_free(&r);
}

/* Freed without ever being pumped to the end: the leader is dead and uncollected, a descendant is
 * alive. Free has to collect the one and kill the other. */
static void test_free_with_a_dead_leader_and_a_live_stray(void) {
  sh_cmd cmd;
  sh_init(&cmd, "sleep 300 & echo $!");
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p == NULL) return;
  result r;
  memset(&r, 0, sizeof r);
  CHECK(pump_until_seen(p, &r, "\n"));
  pid_t leader = (pid_t)rcn_proc_pid(p);
  pid_t stray = (pid_t)strtol(text(&r.out), NULL, 10);
  CHECK(stray > 1 && stray != leader);
  sleep_ms(100); /* the shell has exited by now; nobody has collected it */
  CHECK_EQ_INT(kill(stray, 0), 0);
  rcn_proc_free(p);
  CHECK(kill(leader, 0) != 0 && errno == ESRCH);
  if (stray > 1) CHECK(gone_soon(stray));
  result_free(&r);
  check_no_children_left();
}

/* The same on a terminal: the session leader exits and leaves a job behind. */
static void test_pty_background_holder(void) {
  if (!pty_available()) return;
  sh_cmd cmd;
  sh_init(&cmd, "sleep 300 & echo $!");
  cmd.opts.use_pty = 1;
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p == NULL) return;
  result r;
  memset(&r, 0, sizeof r);
  uint64_t start = rcn_now_ms();
  CHECK(pump_to_exit(p, &r));
  CHECK(rcn_now_ms() - start < 5000);
  collect(p, &r);
  CHECK_EQ_INT(r.info.exited, 1);
  CHECK_EQ_INT(r.info.exit_code, 0);
  pid_t holder = (pid_t)strtol(text(&r.out), NULL, 10);
  CHECK(holder > 1);
  rcn_proc_free(p);
  if (holder > 1) CHECK(gone_soon(holder));
  result_free(&r);
}

/* On a terminal a child that has exited cannot be collected until its last output has been read.
 * A caller that comes to look after the deadline must still not see "timed out": the child was
 * done long before, it only could not be reaped yet. */
static void test_pty_child_that_finished_in_time(void) {
  if (!pty_available()) return;
#if defined(__APPLE__) && !defined(PR_KQUEUE)
  /* The poll flavour is for systems where an exited child can always be collected. Built on macOS
   * (which only tests do) it has no way to tell this child from one that is still running. */
  fprintf(stderr, "skip: without kqueue nothing announces the exit of a child whose terminal output is unread\n");
  return;
#endif
  sh_cmd cmd;
  sh_init(&cmd, "echo done-early; exit 3");
  cmd.opts.use_pty = 1;
  cmd.opts.timeout_ms = 200;
  cmd.opts.kill_grace_ms = 200;
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&cmd.opts, &p), RCN_OK);
  if (p == NULL) return;
  sleep_ms(600);
  result r;
  memset(&r, 0, sizeof r);
  CHECK(pump_to_exit(p, &r));
  collect(p, &r);
  CHECK_EQ_INT(r.info.timed_out, 0);
  CHECK_EQ_INT(r.info.exited, 1);
  CHECK_EQ_INT(r.info.exit_code, 3);
  CHECK_EQ_STR(text(&r.out), "done-early\r\n");
  rcn_proc_free(p);
  result_free(&r);
}

/* PATH lookup goes past an entry it cannot execute, as execvp does, and says "not allowed" rather
 * than "not found" when that is all it met. */
static void test_path_skips_what_it_cannot_run(void) {
  char dir_a[PATH_MAX], dir_b[PATH_MAX], sub[PATH_MAX + 16];
  char both[2 * PATH_MAX + 8], first_only[PATH_MAX + 8];
  CHECK(make_tmpdir(dir_a, sizeof dir_a));
  CHECK(make_tmpdir(dir_b, sizeof dir_b));
  snprintf(sub, sizeof sub, "%s/mytool", dir_a);
  CHECK(mkdir(sub, 0755) == 0); /* a directory with the program's name */
  write_file(dir_b, "mytool", "#!/bin/sh\necho second\n", 0755);
  snprintf(both, sizeof both, "PATH=%s:%s", dir_a, dir_b);
  snprintf(first_only, sizeof first_only, "PATH=%s", dir_a);
  const char *env_both[] = {both, NULL};
  const char *env_first[] = {first_only, NULL};
  const char *mytool[] = {"mytool", NULL};
  expect_output(mytool, env_both, NULL, "second\n");
  expect_spawn_error(mytool, env_first, EACCES);
  CHECK(rmdir(sub) == 0);
  remove_file(dir_b, "mytool");
  CHECK(rmdir(dir_a) == 0);
  CHECK(rmdir(dir_b) == 0);
  check_no_children_left();
}

/* More inherited descriptors than fit in one listing of the descriptor table. */
static void test_child_closes_hundreds_of_descriptors(void) {
  enum { EXTRA = 600 };
  struct rlimit before, raised;
  CHECK(getrlimit(RLIMIT_NOFILE, &before) == 0);
  raised = before;
  if (raised.rlim_cur < 1024) {
    raised.rlim_cur = raised.rlim_max < 1024 ? raised.rlim_max : 1024;
    if (setrlimit(RLIMIT_NOFILE, &raised) != 0) raised = before;
  }
  if (raised.rlim_cur < EXTRA + 64) {
    fprintf(stderr, "skip: the descriptor limit (%llu) cannot be raised far enough\n",
            (unsigned long long)raised.rlim_cur);
    return;
  }
  static int fds[EXTRA];
  int opened = 0;
  while (opened < EXTRA && (fds[opened] = open("/dev/null", O_RDONLY)) >= 0) opened++;
  CHECK_EQ_INT(opened, EXTRA);

  static const char list_fds[] = "for f in /dev/fd/*; do printf '%s ' \"${f##*/}\"; done";
  result r;
  CHECK_EQ_INT(run_sh(list_fds, &r), RCN_OK);
  CHECK_EQ_STR(text(&r.out), "0 1 2 3 ");
  result_free(&r);
  if (pty_available()) {
    sh_cmd cmd;
    sh_init(&cmd, list_fds);
    cmd.opts.use_pty = 1;
    cmd.opts.stdin_mode = RCN_STDIN_PIPE;
    CHECK_EQ_INT(run(&cmd.opts, &r), RCN_OK);
    CHECK_EQ_STR(text(&r.out), "0 1 2 3 ");
    result_free(&r);
  }

  for (int i = 0; i < opened; i++) close(fds[i]);
  CHECK(setrlimit(RLIMIT_NOFILE, &before) == 0);
}

/* ------------------------------------------------------------------------------------------------
 * A host that dies in the middle of a spawn
 * ---------------------------------------------------------------------------------------------- */

#define STORM_THREADS 8

static void *storm_thread(void *arg) {
  (void)arg;
  static const char *const argv[] = {"/bin/sh", "-c", ":", NULL};
  for (;;) {
    rcn_spawn_opts opts;
    opts_init(&opts, argv);
    rcn_proc *p = NULL;
    if (rcn_proc_spawn(&opts, &p) == RCN_OK) rcn_proc_free(p);
  }
  return NULL;
}

/* What this binary does when it is run as `test_proc storm-host`: spawn from several threads for
 * as long as it lives. It is always killed from outside; the alarm is for a test run that died
 * before it could do that. */
static int storm_host_main(void) {
  alarm(120);
  for (int i = 0; i < STORM_THREADS; i++) {
    pthread_t thread;
    if (pthread_create(&thread, NULL, storm_thread, NULL) != 0) return 2;
  }
  ssize_t sent;
  do {
    sent = write(STDOUT_FILENO, "r", 1);
  } while (sent < 0 && errno == EINTR);
  for (;;) pause();
}

#ifdef PR_KQUEUE
/* Living processes in the group other than its leader. A child of the host stays in the host's
 * group until it calls setsid, which it does right after it has been released. */
static int others_in_group(pid_t leader) {
  pid_t pids[256];
  int count = proc_listpgrppids(leader, pids, (int)sizeof pids);
  int others = 0;
  for (int i = 0; i < count && i < 256; i++) others += pids[i] > 0 && pids[i] != leader;
  return others;
}

/* Stop the host again and again until one of its children is caught between fork and release. */
static bool catch_child_before_release(pid_t host) {
  for (int attempt = 0; attempt < 500; attempt++) {
    sleep_ms(1 + attempt % 5);
    int status = 0;
    if (kill(host, SIGSTOP) != 0) return false;
    while (waitpid(host, &status, WUNTRACED) < 0 && errno == EINTR) {
    }
    if (!WIFSTOPPED(status)) return false;
    if (others_in_group(host) > 0) {
      /* One that was already released needs no parent to get as far as setsid. Whoever is still
       * here after this pause is waiting for a host that is not running. */
      sleep_ms(50);
      if (others_in_group(host) > 0) return true;
    }
    kill(host, SIGCONT);
  }
  return false;
}

/* On macOS a new child waits until its parent has a watch on it. If the host is killed during that
 * wait, the child must notice and exit. It used to wait for ever: it held, like every child being
 * started at that moment, a copy of the pipe end whose closing was meant to tell it. */
static void test_host_death_strands_no_child(void) {
  int ready[2];
  CHECK(pipe(ready) == 0);
  pid_t host = fork();
  if (host == 0) {
    setpgid(0, 0);
    dup2(ready[1], STDOUT_FILENO);
    close(ready[0]);
    close(ready[1]);
    execl(self_path, self_path, "storm-host", (char *)NULL);
    _exit(126);
  }
  CHECK(host > 0);
  close(ready[1]);
  if (host <= 0) {
    close(ready[0]);
    return;
  }
  setpgid(host, host); /* whichever of the two calls comes first wins; the other is harmless */
  char byte = 0;
  ssize_t got;
  do {
    got = read(ready[0], &byte, 1);
  } while (got < 0 && errno == EINTR);
  close(ready[0]);
  CHECK(got == 1 && byte == 'r');

  bool caught = got == 1 && catch_child_before_release(host);
  int status;
  kill(host, SIGKILL);
  while (waitpid(host, &status, 0) < 0 && errno == EINTR) {
  }
  bool empty = false;
  for (int i = 0; i < 500 && !empty; i++) {
    empty = others_in_group(host) == 0;
    if (!empty) sleep_ms(10);
  }
  CHECK(empty);
  if (!caught) fprintf(stderr, "note: no child was caught between fork and release, so nothing was proven\n");
  if (!empty) killpg(host, SIGKILL); /* do not leave the evidence running */
  check_no_children_left();
}
#else
/* Only the kqueue flavour makes a child wait for its parent; elsewhere there is nothing to strand. */
static void test_host_death_strands_no_child(void) {}
#endif

/* ------------------------------------------------------------------------------------------------
 * A host that was started without stdin, stdout and stderr
 * ---------------------------------------------------------------------------------------------- */

/* What this binary does when it is run as `test_proc closed-stdio <pty: 0|1>`. Descriptors 0, 1
 * and 2 are closed, so the library's own pipes land on exactly the numbers the child's stdio has
 * to be moved onto. Nothing may be printed here (2 may be one of those pipes); the exit code says
 * which step went wrong. */
static int closed_stdio_main(bool with_pty) {
  static const char *const argv[] = {"/bin/sh", "-c", "echo out; echo err 1>&2; cat", NULL};
  alarm(120);
  for (int use_pty = 0; use_pty <= (with_pty ? 1 : 0); use_pty++) {
    rcn_spawn_opts opts;
    opts_init(&opts, argv);
    opts.stdin_mode = RCN_STDIN_PIPE;
    opts.use_pty = use_pty;
    rcn_proc *p = NULL;
    if (rcn_proc_spawn(&opts, &p) != RCN_OK) return 10 + use_pty;
    size_t written = 0;
    if (rcn_proc_write(p, (const uint8_t *)"in\n", 3, &written) != RCN_OK || written != 3) return 20 + use_pty;
    if (rcn_proc_close_stdin(p) != RCN_OK) return 30 + use_pty;
    char out[256] = "", err[64] = "";
    size_t out_len = 0, err_len = 0;
    uint8_t buf[64];
    rcn_pump_event ev = {.kind = RCN_EV_NONE, .len = 0};
    while (ev.kind != RCN_EV_EXIT) {
      if (rcn_proc_pump(p, 30000, buf, sizeof buf, &ev) != RCN_OK || ev.kind == RCN_EV_NONE) return 40 + use_pty;
      if (ev.kind == RCN_EV_STDOUT && out_len + ev.len < sizeof out) {
        memcpy(out + out_len, buf, ev.len);
        out_len += ev.len;
        out[out_len] = '\0';
      } else if (ev.kind == RCN_EV_STDERR && err_len + ev.len < sizeof err) {
        memcpy(err + err_len, buf, ev.len);
        err_len += ev.len;
        err[err_len] = '\0';
      }
    }
    rcn_exit_info info;
    if (rcn_proc_exit_info(p, &info) != RCN_OK || info.exited != 1 || info.exit_code != 0) return 50 + use_pty;
    rcn_proc_free(p);
    if (!use_pty && (strcmp(out, "out\nin\n") != 0 || strcmp(err, "err\n") != 0)) return 60;
    /* On the terminal "in" comes back twice: once as the echo of what was typed, once from cat. */
    if (use_pty && (strstr(out, "out\r\n") == NULL || strstr(out, "err\r\n") == NULL || count_of(out, "in\r\n") != 2)) {
      return 61;
    }
  }
  return 0;
}

static void test_host_with_closed_stdio(void) {
  bool pty = pty_available();
  pid_t host = fork();
  if (host == 0) {
    close(STDIN_FILENO);
    close(STDOUT_FILENO);
    close(STDERR_FILENO);
    execl(self_path, self_path, "closed-stdio", pty ? "1" : "0", (char *)NULL);
    _exit(126);
  }
  CHECK(host > 0);
  if (host <= 0) return;
  int status = 0;
  while (waitpid(host, &status, 0) < 0 && errno == EINTR) {
  }
  CHECK(WIFEXITED(status));
  CHECK_EQ_INT(WEXITSTATUS(status), 0); /* a non-zero code names the failed step in closed_stdio_main */
}

int main(int argc, char **argv) {
  self_path = argv[0];
  if (argc > 1 && strcmp(argv[1], "storm-host") == 0) return storm_host_main();
  if (argc > 2 && strcmp(argv[1], "closed-stdio") == 0) return closed_stdio_main(argv[2][0] == '1');
  /* If a pump ever hangs, the run must end in a failure and not sit there. */
  alarm(600);
  RUN(test_capture_ring);
  RUN(test_exit_codes);
  RUN(test_death_by_signal);
  RUN(test_host_ignores_sigchld);
  RUN(test_streams_are_separate);
  RUN(test_merge_stderr_keeps_order);
  RUN(test_stdin_round_trip);
  RUN(test_write_after_child_closed_stdin);
  RUN(test_stdin_null);
  RUN(test_write_to_a_full_pipe);
  RUN(test_cwd);
  RUN(test_environment_is_exactly_envp);
  RUN(test_path_lookup_uses_envp);
  RUN(test_program_not_found);
  RUN(test_session_and_signal_state);
  RUN(test_timeout_then_term);
  RUN(test_timeout_escalates_to_kill);
  RUN(test_terminate_from_second_thread);
  RUN(test_whole_group_is_killed);
  RUN(test_background_holder_does_not_hang);
  RUN(test_slow_reader_loses_nothing);
  RUN(test_free_kills_a_running_child);
  RUN(test_megabyte_with_small_caps);
  RUN(test_both_streams_flood);
  RUN(test_pump_without_a_buffer);
  RUN(test_cut_points_respect_utf8);
  RUN(test_pty_is_a_terminal);
  RUN(test_pty_input_and_resize);
  RUN(test_child_inherits_only_stdio);
  RUN(test_parent_leaks_no_descriptors);
  RUN(test_arguments_and_states);
  RUN(test_other_threads_while_pumping);
  RUN(test_spawning_from_many_threads);
  RUN(test_pty_close_stdin_ends_a_partial_line);
  RUN(test_far_away_deadlines);
  RUN(test_cap_boundaries);
  RUN(test_absurd_caps_are_refused);
  RUN(test_newer_caller_struct);
  RUN(test_one_byte_buffer);
  RUN(test_polling_pump);
  RUN(test_stopped_child_is_still_killed);
  RUN(test_timeout_with_a_graceful_child);
  RUN(test_child_that_closes_its_output);
  RUN(test_free_with_a_dead_leader_and_a_live_stray);
  RUN(test_pty_background_holder);
  RUN(test_pty_child_that_finished_in_time);
  RUN(test_path_skips_what_it_cannot_run);
  RUN(test_child_closes_hundreds_of_descriptors);
  RUN(test_host_death_strands_no_child);
  RUN(test_host_with_closed_stdio);
  check_no_children_left();
  return check_done();
}
