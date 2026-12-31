/* watch: wait until one file was written to, or is no longer the file at its path.
 *
 * The system is told once which file it is about. From then on it keeps what happens to that file until a wait takes
 * it, so nothing is lost while nobody waits, and several changes become one. kqueue on macOS, inotify on Linux.
 *
 * One thread waits at a time, and what was noticed belongs to it. A wake comes from any thread. It uses nothing but
 * a descriptor, which stays the same for the life of the handle.
 */
#include "rcn_internal.h"

#include <fcntl.h>
#include <stdbool.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>

#if defined(__APPLE__)
#include <sys/event.h>
#include <time.h>
#define ONLY_TO_WATCH O_EVTONLY /* its volume can still be ejected */
#define WRITTEN_AT st_mtimespec
#elif defined(__linux__)
#include <limits.h>
#include <poll.h>
#include <stdio.h>
#include <sys/eventfd.h>
#include <sys/inotify.h>
#define ONLY_TO_WATCH O_PATH
#define WRITTEN_AT st_mtim
#else
#define ONLY_TO_WATCH O_RDONLY
#define WRITTEN_AT st_mtim
#endif

struct rcn_watch {
  int file;   /* the file that was opened, whatever is at its path by now */
  int events; /* a kqueue or an inotify instance */
  int bell;   /* the eventfd that a wake writes to; -1 on macOS, where a wake goes to the kqueue */

  /* The waiting thread's own. */
  struct stat last;          /* the file when it was last looked at */
  bool woken, changed, gone; /* noticed and not reported yet; `gone` stays */
};

/* Something happened to the file. What the system calls it is not enough to know what: on macOS a file that was made
 * shorter has only changed its attributes, like one with new permissions, and so has a deleted one on Linux. So the
 * file is also compared with what it was. */
static void notice(rcn_watch *w, bool written, bool lost) {
  /* A program can write on into a file that was renamed. That is no news, and would keep the rename from being told. */
  if (w->gone) return;
  struct stat now;
  if (fstat(w->file, &now) != 0) {
    lost = true;
  } else {
    written = written || now.st_size != w->last.st_size || now.WRITTEN_AT.tv_sec != w->last.WRITTEN_AT.tv_sec ||
              now.WRITTEN_AT.tv_nsec != w->last.WRITTEN_AT.tv_nsec;
    lost = lost || now.st_nlink < w->last.st_nlink;
    w->last = now;
  }
  w->changed = w->changed || written;
  w->gone = lost;
}

/* ------------------------------------------------------------------------------------------------
 * What the system does for it. Each returns 0, or -1 with errno.
 *   begin  keep what happens to the file from now on
 *   take   take what was kept, after waiting for it for at most wait_ms; a signal ends that early
 *   ring   end a take that waits, or the next one
 * ---------------------------------------------------------------------------------------------- */

#if defined(__APPLE__)
#define BELL 1

static int tell(rcn_watch *w, const struct kevent *what, int count) {
  int rc;
  do {
    rc = kevent(w->events, what, count, NULL, 0, NULL);
  } while (rc < 0 && errno == EINTR);
  return rc;
}

static int begin(rcn_watch *w) {
  w->events = kqueue();
  if (w->events < 0 || fcntl(w->events, F_SETFD, FD_CLOEXEC) != 0) return -1;
  /* EV_CLEAR: what was taken is forgotten, and what happens later is new. */
  struct kevent about[2];
  EV_SET(&about[0], w->file, EVFILT_VNODE, EV_ADD | EV_CLEAR,
         NOTE_WRITE | NOTE_EXTEND | NOTE_ATTRIB | NOTE_DELETE | NOTE_RENAME | NOTE_REVOKE, 0, NULL);
  EV_SET(&about[1], BELL, EVFILT_USER, EV_ADD | EV_CLEAR, 0, 0, NULL);
  return tell(w, about, 2);
}

static int take(rcn_watch *w, uint64_t wait_ms) {
  struct kevent said[2];
  struct timespec limit = {.tv_sec = (time_t)(wait_ms / 1000), .tv_nsec = (long)(wait_ms % 1000) * 1000000L};
  int count = kevent(w->events, NULL, 0, said, 2, &limit);
  if (count < 0) return errno == EINTR ? 0 : -1;
  for (int i = 0; i < count; i++) {
    if (said[i].filter == EVFILT_USER) {
      w->woken = true;
    } else {
      const uint32_t how = said[i].fflags;
      notice(w, how & (NOTE_WRITE | NOTE_EXTEND), how & (NOTE_DELETE | NOTE_RENAME | NOTE_REVOKE));
    }
  }
  return 0;
}

static int ring(rcn_watch *w) {
  struct kevent bell;
  EV_SET(&bell, BELL, EVFILT_USER, 0, NOTE_TRIGGER, 0, NULL);
  return tell(w, &bell, 1);
}

#elif defined(__linux__)
static int begin(rcn_watch *w) {
  w->bell = eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK);
  w->events = inotify_init1(IN_CLOEXEC | IN_NONBLOCK);
  if (w->bell < 0 || w->events < 0) return -1;
  /* By way of the descriptor, because the path can lead to another file by now. */
  char own[64];
  snprintf(own, sizeof own, "/proc/self/fd/%d", w->file);
  if (inotify_add_watch(w->events, own, IN_MODIFY | IN_ATTRIB | IN_MOVE_SELF | IN_DELETE_SELF) >= 0) return 0;
  if (errno == ENOENT) errno = ENOSYS; /* it is /proc that is not there */
  return -1;
}

static int take(rcn_watch *w, uint64_t wait_ms) {
  struct pollfd set[2] = {{.fd = w->bell, .events = POLLIN}, {.fd = w->events, .events = POLLIN}};
  /* Nobody reads what is said about a file that is gone, so it must not end the wait either. */
  if (poll(set, w->gone ? 1 : 2, wait_ms > INT_MAX ? INT_MAX : (int)wait_ms) < 0) return errno == EINTR ? 0 : -1;
  uint64_t rings;
  if (set[0].revents != 0 && read(w->bell, &rings, sizeof rings) > 0) w->woken = true;
  if (set[1].revents == 0) return 0;
  _Alignas(struct inotify_event) char said[4096];
  ssize_t size = read(w->events, said, sizeof said);
  if (size < 0) return errno == EAGAIN || errno == EINTR ? 0 : -1;
  uint32_t all = 0;
  for (ssize_t at = 0; at < size;) {
    const struct inotify_event *event = (const struct inotify_event *)(const void *)(said + at);
    all |= event->mask;
    at += (ssize_t)(sizeof *event + event->len);
  }
  /* What is neither a write nor an attribute: it was moved or deleted, its file system was unmounted, or more happened
   * than the system could keep. A new watch is the answer to each. */
  notice(w, all & (IN_MODIFY | IN_Q_OVERFLOW), all & ~(uint32_t)(IN_MODIFY | IN_ATTRIB));
  return 0;
}

static int ring(rcn_watch *w) {
  const uint64_t once = 1;
  ssize_t sent;
  do {
    sent = write(w->bell, &once, sizeof once);
  } while (sent < 0 && errno == EINTR);
  return sent < 0 && errno != EAGAIN ? -1 : 0; /* EAGAIN: it rings already, and cannot any louder */
}

#else
static int begin(rcn_watch *w) {
  (void)w;
  (void)notice;
  errno = ENOSYS;
  return -1;
}

static int take(rcn_watch *w, uint64_t wait_ms) {
  (void)wait_ms;
  return begin(w);
}

static int ring(rcn_watch *w) { return begin(w); }
#endif

/* ------------------------------------------------------------------------------------------------
 * The public functions
 * ---------------------------------------------------------------------------------------------- */

rcn_status rcn_watch_open(const char *path, rcn_watch **out) {
  if (out == NULL) return RCN_E_INVAL;
  *out = NULL;
  if (path == NULL) return RCN_E_INVAL;
  /* Before anything is opened, because that alone can do something to a pipe or a device. */
  struct stat found;
  if (lstat(path, &found) != 0) return rcn_fail_sys(errno);
  if (!S_ISREG(found.st_mode)) return RCN_E_INVAL;
  rcn_watch *w = (rcn_watch *)calloc(1, sizeof *w);
  if (w == NULL) return RCN_E_NOMEM;
  w->events = w->bell = -1;
  w->file = open(path, ONLY_TO_WATCH | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);
  if (w->file < 0 || fstat(w->file, &w->last) != 0 || begin(w) != 0) {
    int err = errno;
    rcn_watch_free(w);
    return err == ENOSYS ? RCN_E_UNSUPPORTED : rcn_fail_sys(err);
  }
  if (!S_ISREG(w->last.st_mode)) {
    rcn_watch_free(w);
    return RCN_E_INVAL;
  }
  /* What happened to the file before `begin` was kept by nobody. The caller has yet to read it, so a change is no
   * loss, but a watch on a file that is not at the path any more would never say anything. */
  w->gone = lstat(path, &found) != 0 || found.st_nlink == 0 || found.st_ino != w->last.st_ino ||
            found.st_dev != w->last.st_dev;
  *out = w;
  return RCN_OK;
}

rcn_status rcn_watch_wait(rcn_watch *w, uint32_t timeout_ms, int32_t *what) {
  if (w == NULL || what == NULL) return RCN_E_INVAL;
  *what = RCN_WATCH_TIMEOUT;
  uint64_t now = rcn_now_ms(), until = now + timeout_ms;
  for (;;) {
    /* With something to tell already, only what is there by now is taken along. */
    bool ready = w->woken || w->changed || w->gone;
    if (take(w, ready ? 0 : until - now) != 0) return rcn_fail_sys(errno);
    if (w->woken) {
      w->woken = false;
      *what = RCN_WATCH_WOKEN;
    } else if (w->changed) {
      w->changed = false;
      *what = RCN_WATCH_CHANGED;
    } else if (w->gone) {
      *what = RCN_WATCH_GONE;
    }
    now = rcn_now_ms();
    if (*what != RCN_WATCH_TIMEOUT || now >= until) return RCN_OK;
  }
}

rcn_status rcn_watch_wake(rcn_watch *w) {
  if (w == NULL) return RCN_E_INVAL;
  return ring(w) == 0 ? RCN_OK : rcn_fail_sys(errno);
}

void rcn_watch_free(rcn_watch *w) {
  if (w == NULL) return;
  if (w->events >= 0) close(w->events);
  if (w->bell >= 0) close(w->bell);
  if (w->file >= 0) close(w->file);
  free(w);
}
