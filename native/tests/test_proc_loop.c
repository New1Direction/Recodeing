/* Tests for driving the process pump from a host's own event loop, and for how little the pump does
 * while it has nothing to do. The rest of the proc module is tested in test_proc.c. */
#include "check.h"
#include "recode_native.h"

#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <time.h>

extern char **environ;

static rcn_proc *start(const char *script) {
  const char *argv[] = {"/bin/sh", "-c", script, NULL};
  rcn_spawn_opts opts = {.struct_size = sizeof opts, .argv = argv, .envp = (const char *const *)environ};
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&opts, &p), RCN_OK);
  return p;
}

/* CPU time this thread has used, in milliseconds. */
static uint64_t thread_cpu_ms(void) {
  struct timespec used;
  if (clock_gettime(CLOCK_THREAD_CPUTIME_ID, &used) != 0) return 0;
  return (uint64_t)used.tv_sec * 1000u + (uint64_t)used.tv_nsec / 1000000u;
}

/* While it waits out the drain window the pump sleeps. It used to spin on Linux: the pidfd of a
 * reaped child stays readable, so every wait came straight back. */
static void test_drain_window_sleeps(void) {
  rcn_proc *p = start("sleep 300 & exit 0");
  if (p == NULL) return;
  uint64_t cpu = thread_cpu_ms();
  uint8_t buf[256];
  rcn_pump_event ev;
  do {
    CHECK_EQ_INT(rcn_proc_pump(p, -1, buf, sizeof buf, &ev), RCN_OK);
  } while (ev.kind != RCN_EV_EXIT);
  CHECK(thread_cpu_ms() - cpu < 100);
  rcn_proc_free(p);
}

/* A host with its own loop: sleep on the one descriptor, then pump without waiting. */
static void test_wait_fd_drives_a_host_loop(void) {
  rcn_proc *p = start("echo one; sleep 0.2; echo two >&2; sleep 0.2; exit 7");
  if (p == NULL) return;
  int32_t fd = -1, first = -1;
  int64_t wait_ms = -1;
  rcn_status st = rcn_proc_wait_fd(p, &first, &wait_ms);
  if (st == RCN_E_UNSUPPORTED) {
    rcn_proc_free(p);
    return;
  }
  CHECK_EQ_INT(st, RCN_OK);
  CHECK(first >= 0);
  int wakes = 0;
  bool done = false;
  uint64_t out_bytes = 0, err_bytes = 0;
  while (!done && wakes < 1000) {
    CHECK_EQ_INT(rcn_proc_wait_fd(p, &fd, &wait_ms), RCN_OK);
    CHECK_EQ_INT(fd, first);
    struct pollfd set = {.fd = fd, .events = POLLIN};
    CHECK(poll(&set, 1, wait_ms < 0 || wait_ms > 5000 ? 5000 : (int)wait_ms) >= 0);
    wakes++;
    uint8_t buf[256];
    rcn_pump_event ev;
    do {
      CHECK_EQ_INT(rcn_proc_pump(p, 0, buf, sizeof buf, &ev), RCN_OK);
      if (ev.kind == RCN_EV_STDOUT) out_bytes += ev.len;
      if (ev.kind == RCN_EV_STDERR) err_bytes += ev.len;
      done = ev.kind == RCN_EV_EXIT;
    } while (ev.kind != RCN_EV_NONE && !done);
  }
  CHECK(done);
  CHECK_EQ_INT((int)out_bytes, 4);
  CHECK_EQ_INT((int)err_bytes, 4);
  /* Two lines, two closed streams and an exit: a handful of wake-ups, not a poll loop. */
  CHECK(wakes < 20);
  rcn_exit_info info;
  CHECK_EQ_INT(rcn_proc_exit_info(p, &info), RCN_OK);
  CHECK_EQ_INT(info.exit_code, 7);
  CHECK_EQ_INT(rcn_proc_wait_fd(NULL, &fd, &wait_ms), RCN_E_INVAL);
  rcn_proc_free(p);
}

int main(void) {
  RUN(test_drain_window_sleeps);
  RUN(test_wait_fd_drives_a_host_loop);
  return check_done();
}
