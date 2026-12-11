/* Helpers for test_proc.c: building a command, running or pumping a child to its end, and small
 * file and process utilities. Definitions are static, as in check.h; only test_proc.c includes
 * this. */
#ifndef RCN_PROC_HELPERS_H
#define RCN_PROC_HELPERS_H

#include "check.h"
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

static const char *const BASE_ENV[] = {"PATH=/usr/bin:/bin", NULL};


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

#endif
