/* Tests for what a command is said to have used: its processor time and the most memory it had. The system says it
 * once, when the command is collected. Most commands here are this program itself, run with a word that says what to
 * do. */
#include "check.h"
#include "recode_native.h"

#include <errno.h>
#include <signal.h>
#include <stdbool.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define MIB ((uint64_t)1024 * 1024)
#define BURN_MS 200
#define BURN "200"

extern char **environ;
static const char *self_path = NULL;

/* ------------------------------------------------------------------------------------------------
 * The system's answer, which a test can spoil
 * ---------------------------------------------------------------------------------------------- */

static int interruptions = 0;       /* how many more calls end with EINTR */
static bool numbers_refused = false; /* a call that asks for the numbers ends with ENOMEM and collects nobody */
static int blocking_waits = 0;

/* Stands in for the C library's function in this program. Unless a test asked for something it is the system call. */
pid_t wait4(pid_t pid, int *status, int options, struct rusage *used) {
  if (!(options & WNOHANG)) blocking_waits++;
  if (interruptions > 0) {
    interruptions--;
    errno = EINTR;
    return -1;
  }
  if (numbers_refused && used != NULL) {
    errno = ENOMEM;
    return -1;
  }
  return (pid_t)syscall(SYS_wait4, pid, status, options, used);
}

/* ------------------------------------------------------------------------------------------------
 * As a command
 * ---------------------------------------------------------------------------------------------- */

static long own_cpu_ms(void) {
  struct timespec used;
  if (clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &used) != 0) _exit(3);
  return (long)used.tv_sec * 1000 + used.tv_nsec / 1000000;
}

static void burn(long ms) {
  while (own_cpu_ms() < ms) {
  }
}

static void touch(size_t bytes) {
  volatile char *held = malloc(bytes);
  if (held == NULL) _exit(3);
  for (size_t at = 0; at < bytes; at += 1024) held[at] = 1;
  free((void *)held); /* the peak stays */
}

static rcn_exit_info run_self(const char *what, const char *amount);

static int as_a_command(const char *what, const char *amount) {
  if (strcmp(what, "burn") == 0) {
    burn(atol(amount));
  } else if (strcmp(what, "touch") == 0) {
    touch((size_t)atol(amount) * MIB);
  } else if (strcmp(what, "burn-on") == 0) {
    burn(atol(amount));
    if (write(STDOUT_FILENO, "burned", 6) != 6) return 3;
    for (;;) pause();
  } else if (strcmp(what, "host") == 0) {
    rcn_exit_info info = run_self("touch", amount);
    return info.has_peak && info.peak_bytes >= (uint64_t)atol(amount) * MIB ? 0 : 1;
  } else {
    return 64;
  }
  return 0;
}

/* ------------------------------------------------------------------------------------------------
 * Running one
 * ---------------------------------------------------------------------------------------------- */

static rcn_proc *start(const char *const *argv) {
  rcn_spawn_opts opts = {.struct_size = sizeof opts, .argv = argv, .envp = (const char *const *)environ};
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&opts, &p), RCN_OK);
  return p;
}

/* Pump until the event `kind`, for at most 30 seconds. */
static bool pump_until(rcn_proc *p, int32_t kind) {
  uint8_t buf[4096];
  for (int turn = 0; turn < 300; turn++) {
    rcn_pump_event ev;
    if (rcn_proc_pump(p, 100, buf, sizeof buf, &ev) != RCN_OK) return false;
    if (ev.kind == kind) return true;
    if (ev.kind == RCN_EV_EXIT) return false;
  }
  return false;
}

static rcn_exit_info run(const char *const *argv) {
  rcn_exit_info info;
  memset(&info, 0, sizeof info);
  rcn_proc *p = start(argv);
  if (p == NULL) return info;
  CHECK(pump_until(p, RCN_EV_EXIT));
  CHECK_EQ_INT(rcn_proc_exit_info(p, &info), RCN_OK);
  rcn_proc_free(p);
  return info;
}

static rcn_exit_info run_self(const char *what, const char *amount) {
  const char *const argv[] = {self_path, what, amount, NULL};
  return run(argv);
}

/* The script finds this program in $0. */
static rcn_exit_info run_sh(const char *script) {
  const char *const argv[] = {"/bin/sh", "-c", script, self_path, NULL};
  return run(argv);
}

static void check_nobody_is_left(void) {
  int status;
  CHECK(waitpid(-1, &status, WNOHANG) == -1 && errno == ECHILD);
}

/* ------------------------------------------------------------------------------------------------
 * Tests
 * ---------------------------------------------------------------------------------------------- */

static void test_processor_time_is_what_was_burned(void) {
  rcn_exit_info info = run_self("burn", BURN);
  CHECK_EQ_INT(info.exit_code, 0);
  CHECK_EQ_INT(info.has_usage, 1);
  CHECK(info.cpu_us >= BURN_MS * 1000);
  /* One thread cannot use more than the time that passed. The spare second is for its start, which comes before the
   * clock of wall_ms. */
  CHECK(info.cpu_us <= (info.wall_ms + 1000) * 1000);
}

static void test_an_idle_command_uses_little(void) {
  const char *const argv[] = {"/bin/sleep", "0.5", NULL};
  rcn_exit_info info = run(argv);
  CHECK_EQ_INT(info.has_usage, 1);
  CHECK(info.wall_ms >= 450);
  CHECK(info.cpu_us < 200000);
}

static void test_touched_memory_is_in_the_peak(void) {
  rcn_exit_info info = run_self("touch", "64");
  CHECK_EQ_INT(info.exit_code, 0);
  CHECK_EQ_INT(info.has_usage, 1);
  CHECK_EQ_INT(info.has_peak, 1);
  CHECK(info.peak_bytes >= 64 * MIB);
  CHECK(info.peak_bytes < 1024 * MIB); /* bytes, whatever unit the system counts in */
}

static void test_what_a_shell_waited_for_is_included(void) {
  rcn_exit_info info = run_sh("\"$0\" burn " BURN "; \"$0\" burn " BURN "; \"$0\" touch 64; exit 0");
  CHECK_EQ_INT(info.exit_code, 0);
  CHECK(info.cpu_us >= 2 * BURN_MS * 1000);
  CHECK_EQ_INT(info.has_peak, 1);
  CHECK(info.peak_bytes >= 64 * MIB);

  /* The peak is that of the largest process and not the sum of them. */
  info = run_sh("\"$0\" touch 64 & \"$0\" touch 64 & \"$0\" touch 64 & \"$0\" touch 64 & wait");
  CHECK_EQ_INT(info.has_peak, 1);
  CHECK(info.peak_bytes >= 64 * MIB && info.peak_bytes < 4 * 64 * MIB);
}

static void test_what_nobody_waited_for_is_not_included(void) {
  rcn_exit_info info = run_sh("\"$0\" burn 1000 > /dev/null 2>&1 & exit 0");
  CHECK_EQ_INT(info.exit_code, 0);
  CHECK_EQ_INT(info.has_usage, 1);
  CHECK(info.cpu_us < 500000);
}

static void test_a_killed_command_still_says_what_it_used(void) {
  const char *const argv[] = {self_path, "burn-on", BURN, NULL};
  rcn_proc *p = start(argv);
  if (p == NULL) return;
  CHECK(pump_until(p, RCN_EV_STDOUT));
  CHECK_EQ_INT(rcn_proc_signal(p, SIGKILL), RCN_OK);
  CHECK(pump_until(p, RCN_EV_EXIT));
  rcn_exit_info info;
  CHECK_EQ_INT(rcn_proc_exit_info(p, &info), RCN_OK);
  CHECK_EQ_INT(info.term_signal, SIGKILL);
  CHECK_EQ_INT(info.has_usage, 1);
  CHECK(info.cpu_us >= BURN_MS * 1000);
  rcn_proc_free(p);
}

/* With SIGCHLD ignored the system throws the status away, and what was used with it. */
static void test_what_was_not_observed_is_not_zero(void) {
  struct sigaction ignore, before;
  memset(&ignore, 0, sizeof ignore);
  ignore.sa_handler = SIG_IGN;
  CHECK(sigaction(SIGCHLD, &ignore, &before) == 0);
  rcn_exit_info info = run_self("burn", BURN);
  CHECK(sigaction(SIGCHLD, &before, NULL) == 0);
  CHECK_EQ_INT(info.exited, 0);
  CHECK_EQ_INT(info.has_usage, 0);
  CHECK_EQ_INT(info.has_peak, 0);
  CHECK_EQ_INT(info.cpu_us, 0);
  CHECK_EQ_INT(info.peak_bytes, 0);
}

static void test_what_cannot_be_started_has_no_numbers(void) {
  const char *const argv[] = {"/nonexistent/program", NULL};
  rcn_spawn_opts opts = {.struct_size = sizeof opts, .argv = argv, .envp = (const char *const *)environ};
  rcn_proc *p = NULL;
  CHECK_EQ_INT(rcn_proc_spawn(&opts, &p), RCN_E_SYS);
  CHECK(p == NULL);
  check_nobody_is_left();
}

/* Asking for the numbers must not change who is collected, or when. */
static void test_the_numbers_do_not_decide_who_is_collected(void) {
  blocking_waits = 0;
  interruptions = 3;
  rcn_exit_info info = run_sh("exit 7");
  CHECK_EQ_INT(interruptions, 0);
  CHECK_EQ_INT(info.exited, 1);
  CHECK_EQ_INT(info.exit_code, 7);
  CHECK_EQ_INT(info.has_usage, 1);

  numbers_refused = true;
  info = run_sh("exit 7");
  numbers_refused = false;
  CHECK_EQ_INT(info.exited, 1);
  CHECK_EQ_INT(info.exit_code, 7);
  CHECK_EQ_INT(info.has_usage, 0);
  check_nobody_is_left();
  CHECK_EQ_INT(blocking_waits, 0); /* the pump never waits for one that has not ended */

  /* Freed while it runs: killed, and waited for until it is gone, whatever interrupts that. */
  const char *const argv[] = {"/bin/sleep", "30", NULL};
  rcn_proc *p = start(argv);
  interruptions = 3;
  rcn_proc_free(p);
  CHECK_EQ_INT(interruptions, 0);
  check_nobody_is_left();
}

/* Linux lets a program begin with the peak of the memory it was started from, which is this one's. That is not what the
 * command used, so nothing is said unless it got above that. Last, because this process stays that big. */
static void test_the_memory_of_the_host_is_not_the_commands(void) {
  touch(96 * MIB);
  const char *const argv[] = {"/bin/sleep", "0", NULL};
  rcn_exit_info info = run(argv);
  CHECK_EQ_INT(info.has_usage, 1);
#ifdef __APPLE__
  CHECK_EQ_INT(info.has_peak, 1);
#endif
  CHECK(info.has_peak ? info.peak_bytes > 0 && info.peak_bytes < 64 * MIB : info.peak_bytes == 0);

  info = run_self("touch", "160");
  CHECK_EQ_INT(info.has_peak, 1);
  CHECK(info.peak_bytes >= 160 * MIB);

  /* A host is handed the peak of who started it, too. Its commands are not, so it does not hide what they used. */
  info = run_self("host", "64");
  CHECK_EQ_INT(info.exit_code, 0);
}

int main(int argc, char **argv) {
  self_path = argv[0];
  if (argc > 2) return as_a_command(argv[1], argv[2]);
  alarm(300);
  RUN(test_processor_time_is_what_was_burned);
  RUN(test_an_idle_command_uses_little);
  RUN(test_touched_memory_is_in_the_peak);
  RUN(test_what_a_shell_waited_for_is_included);
  RUN(test_what_nobody_waited_for_is_not_included);
  RUN(test_a_killed_command_still_says_what_it_used);
  RUN(test_what_was_not_observed_is_not_zero);
  RUN(test_what_cannot_be_started_has_no_numbers);
  RUN(test_the_numbers_do_not_decide_who_is_collected);
  RUN(test_the_memory_of_the_host_is_not_the_commands);
  check_nobody_is_left();
  return check_done();
}
