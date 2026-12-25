/* One blocking wait for everything the pump cares about: readable output, the child's exit, and a
 * nudge from another thread. kqueue on macOS, poll elsewhere. Timers are not kept here; the pump
 * turns its nearest deadline into the timeout of the wait. */
#include "proc_internal.h"

#include <fcntl.h>
#include <limits.h>
#include <unistd.h>

#ifdef PR_KQUEUE
#include <sys/event.h>
#include <time.h>
#else
#include <poll.h>
#ifdef __linux__
#include <sys/epoll.h>
#include <sys/syscall.h>
#endif
#endif

/* ------------------------------------------------------------------------------------------------
 * Descriptor helpers
 * ---------------------------------------------------------------------------------------------- */

void pr_close(int *fd) {
  /* Not retried on EINTR: the descriptor is gone either way, and a retry could close a stranger's. */
  if (*fd >= 0) close(*fd);
  *fd = -1;
}

int pr_set_nonblock(int fd) {
  int flags = fcntl(fd, F_GETFL);
  if (flags < 0) return -1;
  return fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0 ? -1 : 0;
}

int pr_pipe(int *read_end, int *write_end) {
  int fds[2];
#ifdef __linux__
  if (pipe2(fds, O_CLOEXEC) != 0) return -1;
#else
  /* No pipe2 here. Between these calls another thread's fork can inherit the pipe; everything
   * built on pr_pipe is written so that such a stray copy delays nothing and breaks nothing. */
  if (pipe(fds) != 0) return -1;
  if (fcntl(fds[0], F_SETFD, FD_CLOEXEC) != 0 || fcntl(fds[1], F_SETFD, FD_CLOEXEC) != 0) {
    int err = errno;
    close(fds[0]);
    close(fds[1]);
    errno = err;
    return -1;
  }
#endif
  *read_end = fds[0];
  *write_end = fds[1];
  return 0;
}

#ifdef PR_KQUEUE
/* ------------------------------------------------------------------------------------------------
 * kqueue
 * ---------------------------------------------------------------------------------------------- */

#define WAKE_IDENT 1

static int change(pr_mux *mux, uintptr_t ident, int16_t filter, uint16_t flags, uint32_t fflags, int ready_bit) {
  struct kevent ev;
  EV_SET(&ev, ident, filter, flags, fflags, 0, (void *)(intptr_t)ready_bit);
  int rc;
  do {
    rc = kevent(mux->kq, &ev, 1, NULL, 0, NULL);
  } while (rc < 0 && errno == EINTR);
  return rc < 0 ? -1 : 0;
}

int pr_mux_open(pr_mux *mux) {
  mux->kq = kqueue();
  if (mux->kq < 0) return -1;
  /* fork never copies a kqueue into a child; the flag is for a host that execs itself. */
  if (fcntl(mux->kq, F_SETFD, FD_CLOEXEC) != 0 ||
      change(mux, WAKE_IDENT, EVFILT_USER, EV_ADD | EV_CLEAR, 0, 0) != 0) {
    int err = errno;
    pr_close(&mux->kq);
    errno = err;
    return -1;
  }
  return 0;
}

void pr_mux_close(pr_mux *mux) { pr_close(&mux->kq); }

int pr_mux_watch_child(pr_mux *mux, pid_t pid) {
  /* EV_CLEAR: report each of exec and exit once, not on every wait from then on. */
  return change(mux, (uintptr_t)pid, EVFILT_PROC, EV_ADD | EV_CLEAR, NOTE_EXEC | NOTE_EXIT, 0);
}

bool pr_mux_reports_exit(const pr_mux *mux) {
  (void)mux;
  return true;
}

void pr_mux_forget_child(pr_mux *mux) { (void)mux; /* EV_CLEAR: reported once and gone */ }

int pr_mux_wait_fd(pr_mux *mux) { return mux->kq; /* a kqueue can itself be watched */ }

int pr_mux_watch_fd(pr_mux *mux, int fd, int ready_bit) {
  return change(mux, (uintptr_t)fd, EVFILT_READ, EV_ADD, 0, ready_bit);
}

void pr_mux_forget_fd(pr_mux *mux, int ready_bit) {
  /* Nothing to do: closing a descriptor removes its events from every kqueue. */
  (void)mux;
  (void)ready_bit;
}

/* The longest single wait. The kernel rejects a timeout too large for it (EINVAL), and a deadline
 * that is merely far away must not turn into an error. Coming back early is harmless: it reads as
 * "nothing happened", and the pump looks at its clock and waits again. */
#define LONGEST_WAIT_MS ((int64_t)24 * 60 * 60 * 1000)

int pr_mux_wait(pr_mux *mux, int64_t timeout_ms) {
  struct kevent events[6];
  struct timespec limit;
  if (timeout_ms > LONGEST_WAIT_MS) timeout_ms = LONGEST_WAIT_MS;
  if (timeout_ms >= 0) {
    limit.tv_sec = (time_t)(timeout_ms / 1000);
    limit.tv_nsec = (long)(timeout_ms % 1000) * 1000000L;
  }
  int count = kevent(mux->kq, NULL, 0, events, 6, timeout_ms >= 0 ? &limit : NULL);
  if (count < 0) return errno == EINTR ? 0 : -1;
  int ready = 0;
  for (int i = 0; i < count; i++) {
    if (events[i].filter == EVFILT_READ) ready |= (int)(intptr_t)events[i].udata;
    if (events[i].filter != EVFILT_PROC) continue;
    if (events[i].fflags & NOTE_EXEC) ready |= PR_READY_EXEC;
    if (events[i].fflags & NOTE_EXIT) ready |= PR_READY_EXIT;
  }
  return ready;
}

void pr_mux_wake(pr_mux *mux) {
  struct kevent ev;
  EV_SET(&ev, WAKE_IDENT, EVFILT_USER, 0, NOTE_TRIGGER, 0, NULL);
  (void)kevent(mux->kq, &ev, 1, NULL, 0, NULL);
}

#else
/* ------------------------------------------------------------------------------------------------
 * poll
 * ---------------------------------------------------------------------------------------------- */

#define WATCH_SLOTS 3

static int slot_of(int ready_bit) {
  if (ready_bit == PR_READY_OUT) return 0;
  if (ready_bit == PR_READY_ERR) return 1;
  return 2;
}

int pr_mux_open(pr_mux *mux) {
  mux->wake_r = mux->wake_w = mux->pid_fd = mux->set_fd = -1;
  for (int i = 0; i < WATCH_SLOTS; i++) mux->fds[i] = -1;
  if (pr_pipe(&mux->wake_r, &mux->wake_w) != 0) return -1;
  /* Non-blocking on both ends: a wake-up must never wait, and a full pipe already means "awake". */
  if (pr_set_nonblock(mux->wake_r) != 0 || pr_set_nonblock(mux->wake_w) != 0) {
    int err = errno;
    pr_mux_close(mux);
    errno = err;
    return -1;
  }
  return 0;
}

void pr_mux_close(pr_mux *mux) {
  pr_close(&mux->wake_r);
  pr_close(&mux->wake_w);
  pr_close(&mux->pid_fd);
  pr_close(&mux->set_fd);
}

/* Keep the epoll set, when there is one, equal to what pr_mux_wait polls. */
static int set_change(pr_mux *mux, int fd, bool add) {
#ifdef __linux__
  if (mux->set_fd < 0 || fd < 0) return 0;
  struct epoll_event ev = {.events = EPOLLIN};
  return epoll_ctl(mux->set_fd, add ? EPOLL_CTL_ADD : EPOLL_CTL_DEL, fd, &ev);
#else
  (void)mux;
  (void)fd;
  (void)add;
  return 0;
#endif
}

int pr_mux_wait_fd(pr_mux *mux) {
#ifdef __linux__
  if (mux->set_fd >= 0) return mux->set_fd;
  mux->set_fd = epoll_create1(EPOLL_CLOEXEC);
  if (mux->set_fd < 0) return -1;
  int failed = set_change(mux, mux->wake_r, true) != 0 || set_change(mux, mux->pid_fd, true) != 0;
  for (int i = 0; i < WATCH_SLOTS && !failed; i++) failed = set_change(mux, mux->fds[i], true) != 0;
  if (!failed) return mux->set_fd;
  int err = errno;
  pr_close(&mux->set_fd);
  errno = err;
  return -1;
#else
  (void)mux;
  errno = ENOSYS;
  return -1;
#endif
}

void pr_mux_forget_child(pr_mux *mux) {
  (void)set_change(mux, mux->pid_fd, false);
  pr_close(&mux->pid_fd);
}

int pr_mux_watch_child(pr_mux *mux, pid_t pid) {
#if defined(__linux__) && defined(SYS_pidfd_open)
  /* Close-on-exec by definition. A kernel older than 5.3 has no pidfd; pr_mux_reports_exit then
   * says so and the pump looks for the exit on a short tick instead. */
  mux->pid_fd = (int)syscall(SYS_pidfd_open, pid, 0);
#else
  (void)mux;
  (void)pid;
#endif
  return 0;
}

bool pr_mux_reports_exit(const pr_mux *mux) { return mux->pid_fd >= 0; }

int pr_mux_watch_fd(pr_mux *mux, int fd, int ready_bit) {
  mux->fds[slot_of(ready_bit)] = fd;
  return set_change(mux, fd, true);
}

void pr_mux_forget_fd(pr_mux *mux, int ready_bit) {
  (void)set_change(mux, mux->fds[slot_of(ready_bit)], false);
  mux->fds[slot_of(ready_bit)] = -1;
}

static void drain_wake(pr_mux *mux) {
  char sink[64];
  while (read(mux->wake_r, sink, sizeof sink) > 0) {
  }
}

int pr_mux_wait(pr_mux *mux, int64_t timeout_ms) {
  struct pollfd set[WATCH_SLOTS + 2];
  int flag[WATCH_SLOTS + 2];
  nfds_t count = 0;
  set[count] = (struct pollfd){.fd = mux->wake_r, .events = POLLIN};
  flag[count++] = 0;
  if (mux->pid_fd >= 0) {
    set[count] = (struct pollfd){.fd = mux->pid_fd, .events = POLLIN};
    flag[count++] = PR_READY_EXIT;
  }
  for (int i = 0; i < WATCH_SLOTS; i++) {
    if (mux->fds[i] < 0) continue;
    set[count] = (struct pollfd){.fd = mux->fds[i], .events = POLLIN};
    flag[count++] = 1 << i;
  }
  int limit = timeout_ms < 0 ? -1 : timeout_ms > INT_MAX ? INT_MAX : (int)timeout_ms;
  if (poll(set, count, limit) < 0) return errno == EINTR ? 0 : -1;
  int ready = 0;
  /* Any answer counts, also POLLHUP and POLLERR: the read that follows finds out what it means. */
  for (nfds_t i = 0; i < count; i++) {
    if (set[i].revents != 0) ready |= flag[i];
  }
  if (set[0].revents != 0) drain_wake(mux);
  return ready;
}

void pr_mux_wake(pr_mux *mux) {
  ssize_t sent;
  do {
    sent = write(mux->wake_w, "w", 1);
  } while (sent < 0 && errno == EINTR);
}

#endif /* PR_KQUEUE */
