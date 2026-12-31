/* Tests for waiting until a file was written to. Every file lives in a mkdtemp directory that is removed again. */
#include "check.h"
#include "rcn_internal.h"

#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

#define LONG_MS 10000u /* a wait that takes this long has missed what it was for */
#define SHORT_MS 50u   /* how long nothing is given to happen */

static char dir[PATH_MAX], file[PATH_MAX], other[PATH_MAX];

static void sleep_ms(long ms) {
  struct timespec left = {ms / 1000, (ms % 1000) * 1000000L};
  while (nanosleep(&left, &left) != 0 && errno == EINTR) {
  }
}

static bool written(const char *path, int flags, const char *text) {
  int fd = open(path, O_WRONLY | O_CREAT | O_CLOEXEC | flags, 0600);
  if (fd < 0) return false;
  bool all = write(fd, text, strlen(text)) == (ssize_t)strlen(text);
  return close(fd) == 0 && all;
}

static void put(const char *path, int flags, const char *text) { CHECK(written(path, flags, text)); }
static void append(const char *path, const char *text) { put(path, O_APPEND, text); }

/* What failed in another thread than main's, which is the only one that may CHECK. */
static atomic_int failed_elsewhere;
static void expect(bool ok) {
  if (!ok) atomic_fetch_add(&failed_elsewhere, 1);
}

static rcn_watch *open_watch(const char *path) {
  rcn_watch *w = NULL;
  CHECK_EQ_INT(rcn_watch_open(path, &w), RCN_OK);
  CHECK(w != NULL);
  return w;
}

/* A watch on a new file of ten bytes. */
static rcn_watch *watch_new_file(void) {
  unlink(file);
  unlink(other);
  put(file, 0, "0123456789");
  return open_watch(file);
}

static int32_t wait_ms(rcn_watch *w, uint32_t timeout_ms) {
  int32_t what = -1;
  CHECK_EQ_INT(rcn_watch_wait(w, timeout_ms, &what), RCN_OK);
  return what;
}

/* ------------------------------------------------------------------------------------------------
 * Changes
 * ---------------------------------------------------------------------------------------------- */

static uint64_t thread_cpu_ms(void) {
  struct timespec used;
  if (clock_gettime(CLOCK_THREAD_CPUTIME_ID, &used) != 0) return 0;
  return (uint64_t)used.tv_sec * 1000u + (uint64_t)used.tv_nsec / 1000000u;
}

static void *append_later(void *nothing) {
  (void)nothing;
  sleep_ms(300);
  expect(written(file, O_APPEND, "more"));
  return NULL;
}

static void test_an_append_wakes_the_waiter(void) {
  rcn_watch *w = watch_new_file();
  uint64_t begun = rcn_now_ms(), cpu = thread_cpu_ms();
  pthread_t writer;
  CHECK_EQ_INT(pthread_create(&writer, NULL, append_later, NULL), 0);
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_CHANGED);
  uint64_t took = rcn_now_ms() - begun;
  CHECK(took >= 290 && took < LONG_MS / 2);
  CHECK(thread_cpu_ms() - cpu < 100); /* it slept, and did not look again and again */
  pthread_join(writer, NULL);
  rcn_watch_free(w);
}

static void test_a_change_while_nobody_waits_is_kept(void) {
  rcn_watch *w = watch_new_file();
  append(file, "before the first wait");
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_CHANGED);
  CHECK_EQ_INT(wait_ms(w, SHORT_MS), RCN_WATCH_TIMEOUT);
  append(file, "between");
  append(file, "two waits");
  sleep_ms(20);
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_CHANGED);
  CHECK_EQ_INT(wait_ms(w, SHORT_MS), RCN_WATCH_TIMEOUT);
  rcn_watch_free(w);
}

static void overwrite(void) { put(file, 0, "xx"); }
static void shorten(void) { CHECK_EQ_INT(truncate(file, 3), 0); }
static void lengthen(void) { CHECK_EQ_INT(truncate(file, 100), 0); }
static void empty(void) { put(file, O_TRUNC, ""); }
static void empty_and_fill_with_zeros(void) {
  CHECK_EQ_INT(truncate(file, 0), 0);
  CHECK_EQ_INT(truncate(file, 10), 0);
}

static void test_every_way_to_write_is_a_change(void) {
  void (*const ways[])(void) = {overwrite, shorten, lengthen, empty, empty_and_fill_with_zeros};
  for (size_t i = 0; i < sizeof ways / sizeof ways[0]; i++) {
    rcn_watch *w = watch_new_file();
    ways[i]();
    CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_CHANGED);
    CHECK_EQ_INT(wait_ms(w, SHORT_MS), RCN_WATCH_TIMEOUT);
    ways[i](); /* the second time too, after the file was looked at */
    append(file, ".");
    CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_CHANGED);
    rcn_watch_free(w);
  }
}

static void test_what_leaves_the_text_alone_is_no_change(void) {
  rcn_watch *w = watch_new_file();
  CHECK_EQ_INT(chmod(file, 0644), 0);
  CHECK_EQ_INT(wait_ms(w, SHORT_MS), RCN_WATCH_TIMEOUT);
  char byte;
  int fd = open(file, O_RDONLY | O_CLOEXEC);
  CHECK_EQ_INT(read(fd, &byte, 1), 1);
  close(fd);
  CHECK_EQ_INT(link(file, other), 0);
  CHECK_EQ_INT(wait_ms(w, SHORT_MS), RCN_WATCH_TIMEOUT);
  append(other, "through the other name");
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_CHANGED);
  rcn_watch_free(w);
}

#define LINES 100

static void *append_lines(void *nothing) {
  (void)nothing;
  for (int i = 0; i < LINES; i++) expect(written(file, O_APPEND, "a line\n"));
  return NULL;
}

/* Somebody who reads on after each report has all of it in the end, however the reports fall together. */
static void test_quick_appends_are_never_lost(void) {
  for (int round = 0; round < 20; round++) {
    rcn_watch *w = watch_new_file();
    int fd = open(file, O_RDONLY | O_CLOEXEC);
    CHECK(fd >= 0);
    pthread_t writer;
    CHECK_EQ_INT(pthread_create(&writer, NULL, append_lines, NULL), 0);
    size_t seen = 0, all = 10 + LINES * strlen("a line\n");
    int32_t what = RCN_WATCH_CHANGED;
    while (what == RCN_WATCH_CHANGED) {
      char buf[4096];
      ssize_t got;
      while ((got = read(fd, buf, sizeof buf)) > 0) seen += (size_t)got;
      if (seen == all) break;
      what = wait_ms(w, LONG_MS);
    }
    CHECK_EQ_INT(what, RCN_WATCH_CHANGED);
    CHECK_EQ_INT(seen, all);
    pthread_join(writer, NULL);
    close(fd);
    rcn_watch_free(w);
  }
}

/* ------------------------------------------------------------------------------------------------
 * Gone
 * ---------------------------------------------------------------------------------------------- */

static void delete_it(void) { CHECK_EQ_INT(unlink(file), 0); }
static void rename_it(void) { CHECK_EQ_INT(rename(file, other), 0); }
static void replace_it(void) {
  put(other, 0, "another file");
  CHECK_EQ_INT(rename(other, file), 0);
}
static void delete_it_while_it_is_open(void) {
  int fd = open(file, O_WRONLY | O_CLOEXEC);
  CHECK_EQ_INT(unlink(file), 0);
  close(fd);
}

static void test_a_file_that_is_not_there_any_more_is_gone(void) {
  void (*const ways[])(void) = {delete_it, rename_it, replace_it, delete_it_while_it_is_open};
  for (size_t i = 0; i < sizeof ways / sizeof ways[0]; i++) {
    rcn_watch *w = watch_new_file();
    ways[i]();
    CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_GONE);
    CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_GONE);
    rcn_watch_free(w);
  }
}

static void test_a_file_that_loses_one_of_its_names_is_gone(void) {
  rcn_watch *w = watch_new_file();
  CHECK_EQ_INT(link(file, other), 0);
  CHECK_EQ_INT(wait_ms(w, SHORT_MS), RCN_WATCH_TIMEOUT);
  CHECK_EQ_INT(unlink(file), 0);
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_GONE);
  rcn_watch_free(w);
}

/* Who hears only that the file is gone goes on with the new one, and the last lines of the old are never read. */
static void test_a_change_is_told_before_the_file_is_gone(void) {
  rcn_watch *w = watch_new_file();
  append(file, "last words");
  replace_it();
  append(file, "of the new one");
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_CHANGED);
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_GONE);
  rcn_watch_free(w);
}

static atomic_bool enough;

static void *write_on(void *fd) {
  while (!atomic_load(&enough)) expect(write(*(int *)fd, "x", 1) == 1);
  return NULL;
}

/* A program can write on into a file that was renamed. That must not keep the news from getting through. */
static void test_writing_on_does_not_hide_that_a_file_is_gone(void) {
  rcn_watch *w = watch_new_file();
  int fd = open(file, O_WRONLY | O_APPEND | O_CLOEXEC);
  CHECK(fd >= 0);
  atomic_store(&enough, false);
  pthread_t writer;
  CHECK_EQ_INT(pthread_create(&writer, NULL, write_on, &fd), 0);
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_CHANGED);
  rename_it();
  int32_t what = wait_ms(w, LONG_MS);
  if (what == RCN_WATCH_CHANGED) what = wait_ms(w, LONG_MS);
  CHECK_EQ_INT(what, RCN_WATCH_GONE);
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_GONE);
  atomic_store(&enough, true);
  pthread_join(writer, NULL);
  close(fd);
  rcn_watch_free(w);
}

static void spin_us(uint64_t us) {
  struct timespec begun, now;
  clock_gettime(CLOCK_MONOTONIC, &begun);
  do {
    clock_gettime(CLOCK_MONOTONIC, &now);
  } while ((uint64_t)((now.tv_sec - begun.tv_sec) * 1000000000L + now.tv_nsec - begun.tv_nsec) < us * 1000u);
}

static atomic_int replace_round, replaced_round;

static void *replace_each_round(void *rounds) {
  for (int round = 1; round <= *(int *)rounds; round++) {
    while (atomic_load(&replace_round) < round) {
    }
    expect(rename(other, file) == 0);
    atomic_store(&replaced_round, round);
  }
  return NULL;
}

/* A file can be replaced in the middle of rcn_watch_open. The caller then reads the new one, and would wait for ever if
 * the watch were on the old one and nobody said so. */
static void test_a_file_that_is_replaced_while_it_is_opened(void) {
  int rounds = 3000, changed = 0, gone = 0, lost = 0;
  atomic_store(&replace_round, 0);
  atomic_store(&replaced_round, 0);
  pthread_t other_thread;
  CHECK_EQ_INT(pthread_create(&other_thread, NULL, replace_each_round, &rounds), 0);
  for (int round = 1; round <= rounds; round++) {
    put(file, O_TRUNC, "old");
    put(other, O_TRUNC, "new");
    atomic_store(&replace_round, round);
    spin_us((uint64_t)round % 100); /* so that it falls before, into and after the opening */
    rcn_watch *w = open_watch(file);
    while (atomic_load(&replaced_round) < round) {
    }
    append(file, "and more");
    int32_t what = wait_ms(w, lost == 0 ? 2000 : 0);
    if (what == RCN_WATCH_CHANGED) changed++;
    if (what == RCN_WATCH_GONE) gone++;
    if (what == RCN_WATCH_TIMEOUT) lost++;
    rcn_watch_free(w);
  }
  pthread_join(other_thread, NULL);
  fprintf(stderr, "note: opened %d old files and %d new ones\n", gone, changed);
  CHECK_EQ_INT(lost, 0);
}

/* ------------------------------------------------------------------------------------------------
 * Waking, and the time
 * ---------------------------------------------------------------------------------------------- */

static void *wake_later(void *w) {
  sleep_ms(100);
  expect(rcn_watch_wake(w) == RCN_OK);
  return NULL;
}

static void test_another_thread_wakes_the_waiter(void) {
  rcn_watch *w = watch_new_file();
  pthread_t waker;
  uint64_t begun = rcn_now_ms();
  CHECK_EQ_INT(pthread_create(&waker, NULL, wake_later, w), 0);
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_WOKEN);
  CHECK(rcn_now_ms() - begun < LONG_MS / 2);
  pthread_join(waker, NULL);
  CHECK_EQ_INT(wait_ms(w, SHORT_MS), RCN_WATCH_TIMEOUT);
  rcn_watch_free(w);
}

static void test_a_wake_waits_for_the_next_wait_and_hides_nothing(void) {
  rcn_watch *w = watch_new_file();
  CHECK_EQ_INT(rcn_watch_wake(w), RCN_OK);
  CHECK_EQ_INT(rcn_watch_wake(w), RCN_OK);
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_WOKEN);
  CHECK_EQ_INT(wait_ms(w, 0), RCN_WATCH_TIMEOUT);

  append(file, "more");
  CHECK_EQ_INT(rcn_watch_wake(w), RCN_OK);
  delete_it();
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_WOKEN);
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_CHANGED);
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_GONE);
  CHECK_EQ_INT(rcn_watch_wake(w), RCN_OK);
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_WOKEN);
  CHECK_EQ_INT(wait_ms(w, LONG_MS), RCN_WATCH_GONE);
  rcn_watch_free(w);
}

static void test_the_time_runs_out(void) {
  rcn_watch *w = watch_new_file();
  uint64_t begun = rcn_now_ms();
  CHECK_EQ_INT(wait_ms(w, 0), RCN_WATCH_TIMEOUT);
  CHECK(rcn_now_ms() - begun < LONG_MS / 2);
  begun = rcn_now_ms();
  CHECK_EQ_INT(wait_ms(w, 200), RCN_WATCH_TIMEOUT);
  uint64_t took = rcn_now_ms() - begun;
  CHECK(took >= 199 && took < LONG_MS / 2);
  /* The longest time there is must not be too long for the system. */
  CHECK_EQ_INT(rcn_watch_wake(w), RCN_OK);
  CHECK_EQ_INT(wait_ms(w, UINT32_MAX), RCN_WATCH_WOKEN);
  rcn_watch_free(w);
}

static void on_signal(int signo) { (void)signo; }

static void *interrupt_often(void *waiter) {
  for (int i = 0; i < 10; i++) {
    sleep_ms(10);
    expect(pthread_kill(*(pthread_t *)waiter, SIGUSR1) == 0);
  }
  return NULL;
}

static void test_a_signal_does_not_end_the_wait(void) {
  struct sigaction act, before;
  memset(&act, 0, sizeof act);
  act.sa_handler = on_signal; /* without SA_RESTART */
  CHECK_EQ_INT(sigaction(SIGUSR1, &act, &before), 0);
  rcn_watch *w = watch_new_file();
  pthread_t own = pthread_self(), interrupter;
  uint64_t begun = rcn_now_ms();
  CHECK_EQ_INT(pthread_create(&interrupter, NULL, interrupt_often, &own), 0);
  CHECK_EQ_INT(wait_ms(w, 300), RCN_WATCH_TIMEOUT);
  CHECK(rcn_now_ms() - begun >= 299);
  pthread_join(interrupter, NULL);
  rcn_watch_free(w);
  CHECK_EQ_INT(sigaction(SIGUSR1, &before, NULL), 0);
}

/* ------------------------------------------------------------------------------------------------
 * Opening and freeing
 * ---------------------------------------------------------------------------------------------- */

/* How many descriptors are open, and how many of them a program that is started would be given. This one was given some
 * itself where the tests are run by a service, so only what is added to them says something about a watch. */
static int open_fds(int *handed_on) {
  int count = 0;
  *handed_on = 0;
  for (int fd = 3; fd < 4096; fd++) {
    int flags = fcntl(fd, F_GETFD);
    if (flags == -1) continue;
    count++;
    if (!(flags & FD_CLOEXEC)) *handed_on += 1;
  }
  return count;
}

static void refuse(const char *path, rcn_status status, int err) {
  rcn_watch *w = (rcn_watch *)&w; /* not NULL, so that it is seen to be set */
  CHECK_EQ_INT(rcn_watch_open(path, &w), status);
  CHECK(w == NULL);
  if (status == RCN_E_SYS) CHECK_EQ_INT(rcn_last_errno(), err);
}

static void test_only_a_regular_file_is_accepted(void) {
  char link_path[PATH_MAX + 8], pipe_path[PATH_MAX + 8], slash[PATH_MAX + 8];
  snprintf(link_path, sizeof link_path, "%s/link", dir);
  snprintf(pipe_path, sizeof pipe_path, "%s/pipe", dir);
  snprintf(slash, sizeof slash, "%s/", file);
  unlink(file);
  CHECK_EQ_INT(symlink(file, link_path), 0);
  CHECK_EQ_INT(mkfifo(pipe_path, 0600), 0);

  refuse(file, RCN_E_SYS, ENOENT);
  refuse("", RCN_E_SYS, ENOENT);
  refuse(link_path, RCN_E_INVAL, 0);
  put(file, 0, "text");
  refuse(link_path, RCN_E_INVAL, 0);
  refuse(dir, RCN_E_INVAL, 0);
  refuse(pipe_path, RCN_E_INVAL, 0); /* and does not wait for somebody to write to it */
  refuse("/dev/null", RCN_E_INVAL, 0);
  refuse(slash, RCN_E_SYS, ENOTDIR);
  refuse(NULL, RCN_E_INVAL, 0);
  CHECK_EQ_INT(rcn_watch_open(file, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(unlink(link_path), 0);
  CHECK_EQ_INT(unlink(pipe_path), 0);

  int32_t what;
  rcn_watch *w = open_watch(file);
  CHECK_EQ_INT(rcn_watch_wait(NULL, 0, &what), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_watch_wait(w, 0, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_watch_wake(NULL), RCN_E_INVAL);
  rcn_watch_free(w);
  rcn_watch_free(NULL);
}

static void test_no_descriptor_is_left_open(void) {
  put(file, O_TRUNC, "text");
  int handed_on_before, handed_on;
  int before = open_fds(&handed_on_before);
  rcn_watch *w = open_watch(file);
  CHECK(open_fds(&handed_on) > before);
  CHECK_EQ_INT(handed_on, handed_on_before);
  rcn_watch_free(w);
  for (int round = 0; round < 1000; round++) {
    w = NULL;
    if (rcn_watch_open(file, &w) != RCN_OK) break;
    if (round % 100 == 0) CHECK_EQ_INT(rcn_watch_wake(w), RCN_OK);
    rcn_watch_free(w);
    CHECK(rcn_watch_open(dir, &w) != RCN_OK && rcn_watch_open(other, &w) != RCN_OK);
  }
  CHECK(w == NULL);
  CHECK_EQ_INT(open_fds(&handed_on), before);
}

int main(void) {
  /* If a wait ever hangs, the run must end in a failure and not sit there. */
  alarm(300);
  const char *base = getenv("TMPDIR");
  if (base == NULL || base[0] == '\0') base = "/tmp";
  snprintf(dir, sizeof dir, "%s/rcn-watch-XXXXXX", base);
  if (mkdtemp(dir) == NULL) return 1;
  CHECK(snprintf(file, sizeof file, "%s/file", dir) < (int)sizeof file);
  CHECK(snprintf(other, sizeof other, "%s/other", dir) < (int)sizeof other);

  RUN(test_an_append_wakes_the_waiter);
  RUN(test_a_change_while_nobody_waits_is_kept);
  RUN(test_every_way_to_write_is_a_change);
  RUN(test_what_leaves_the_text_alone_is_no_change);
  RUN(test_quick_appends_are_never_lost);
  RUN(test_a_file_that_is_not_there_any_more_is_gone);
  RUN(test_a_file_that_loses_one_of_its_names_is_gone);
  RUN(test_a_change_is_told_before_the_file_is_gone);
  RUN(test_writing_on_does_not_hide_that_a_file_is_gone);
  RUN(test_a_file_that_is_replaced_while_it_is_opened);
  RUN(test_another_thread_wakes_the_waiter);
  RUN(test_a_wake_waits_for_the_next_wait_and_hides_nothing);
  RUN(test_the_time_runs_out);
  RUN(test_a_signal_does_not_end_the_wait);
  RUN(test_only_a_regular_file_is_accepted);
  RUN(test_no_descriptor_is_left_open);

  unlink(file);
  unlink(other);
  CHECK_EQ_INT(rmdir(dir), 0);
  CHECK_EQ_INT(atomic_load(&failed_elsewhere), 0);
  return check_done();
}
