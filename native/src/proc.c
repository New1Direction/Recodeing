/* proc: run a child process and pump its output, its exit and its deadlines from one call.
 *
 * Who touches what:
 *   - One thread at a time pumps. It alone reads the output descriptors, feeds the captures and
 *     reaps the child.
 *   - terminate and signal come from any thread. They share state_mu with the pump: the lock is
 *     what keeps a kill from landing between "the leader was reaped" and "the group is known to be
 *     gone", after which the group's id may belong to somebody else.
 *   - write, close_stdin and resize come from any thread and share io_mu, which guards the one
 *     descriptor they use. They never wait on state_mu, so a slow reader of stdin cannot delay a
 *     terminate.
 */
#include "proc_internal.h"

#include <fcntl.h> /* F_SETNOSIGPIPE, where it exists, decides how write_quietly works */
#include <limits.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/wait.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

#define DEFAULT_KILL_GRACE_MS 2000u
#define DEFAULT_CAP_HEAD 16384u
#define DEFAULT_CAP_TAIL 49152u
#define DEFAULT_PTY_ROWS 24
#define DEFAULT_PTY_COLS 80

/* How long the pump keeps listening after the child itself is gone, for descendants that still
 * hold its pipes. */
#define DRAIN_WINDOW_MS 250u

/* How often to look at things nobody announces: strays ignoring TERM, and a child's exit on a
 * kernel with no way to wait for it together with descriptors. */
#define LOOK_EVERY_MS 20u

/* The kernel has announced the exit; the wait status follows within moments. */
#define REAP_RETRY_MS 1u

/* How long a write waits for room in a full pipe before reporting that nothing was written. */
#define WRITE_WAIT_MS 20

/* How long the timeout waits, once, when it falls due while output is waiting to be read. On macOS
 * a child on a terminal is not announced as exited until its last output has been read, so a
 * caller that comes back late would otherwise see a child that finished in time as still running. */
#define LATE_OUTPUT_WAIT_MS 250u

typedef struct pr_stream {
  int fd;        /* read end; -1 once closed */
  int ready_bit; /* PR_READY_OUT or PR_READY_ERR */
  int32_t event; /* RCN_EV_STDOUT or RCN_EV_STDERR */
  bool final;    /* the drain window is over: only `left` more bytes are taken */
  size_t left;
  pr_capture cap;
} pr_stream;

struct rcn_proc {
  pid_t pid; /* also the process group id; 0 until the child exists */
  pr_mux mux;
  bool use_pty;
  uint64_t start_ms;
  uint64_t kill_grace_ms;

  /* The pumping thread's own. */
  pr_stream out, err;
  bool exit_announced;     /* the kernel said the child exited; its status has not been collected yet */
  bool err_first;          /* which stream is served first when both have data, so neither starves */
  uint64_t drain_deadline; /* meaningful once reaped */

  /* Shared with terminate and signal. `reaped` and `finished` are written by the pumping thread
   * only (under the lock), so that thread may read them without it. */
  pthread_mutex_t state_mu;
  bool reaped;       /* the child has been collected */
  bool finished;     /* RCN_EV_EXIT has been delivered */
  bool group_gone;   /* nothing is left in the process group; never signal it again */
  bool term_sent;    /* a stop is under way: TERM went out and kill_deadline is set */
  bool kill_sent;
  bool timed_out;
  bool timeout_waited; /* the timeout has used its one wait for output to be read */
  bool cancelled;
  bool status_known; /* false when the host's SIGCHLD handling took the status from us */
  int wait_status;
  pr_usage used;
  uint64_t inherited_peak; /* a peak up to this says nothing about the child */
  uint64_t timeout_deadline; /* 0 = no timeout, or no longer applicable */
  uint64_t kill_deadline;
  uint64_t wall_ms;

  /* Shared by write, close_stdin and resize. */
  pthread_mutex_t io_mu;
  int in_fd;         /* stdin pipe's write end, or a second descriptor for the pty master; -1 = none */
  bool takes_input;  /* there was something to write to when the child started */
  bool tty_is_stdin; /* on a pty with RCN_STDIN_PIPE: descriptor 0 of the child is the terminal */
  bool input_ended;  /* close_stdin was called, or the child's end is gone */
};

static uint64_t add_ms(uint64_t base, uint64_t delta) { return delta > UINT64_MAX - base ? UINT64_MAX : base + delta; }

static uint64_t earlier(uint64_t a, uint64_t b) { return a < b ? a : b; }

/* ------------------------------------------------------------------------------------------------
 * Spawn
 * ---------------------------------------------------------------------------------------------- */

static rcn_status read_opts(const rcn_spawn_opts *given, rcn_spawn_opts *opts) {
  if (given == NULL || given->struct_size < sizeof given->struct_size) return RCN_E_INVAL;
  /* Fields the caller's (older, shorter) struct does not have read as zero. */
  memset(opts, 0, sizeof *opts);
  memcpy(opts, given, given->struct_size < sizeof *opts ? given->struct_size : sizeof *opts);
  if (opts->argv == NULL || opts->argv[0] == NULL || opts->envp == NULL) return RCN_E_INVAL;
  if (opts->stdin_mode != RCN_STDIN_NULL && opts->stdin_mode != RCN_STDIN_PIPE) return RCN_E_INVAL;
  opts->use_pty = opts->use_pty != 0;
  opts->merge_stderr = opts->merge_stderr != 0;
  if (opts->pty_rows == 0) opts->pty_rows = DEFAULT_PTY_ROWS;
  if (opts->pty_cols == 0) opts->pty_cols = DEFAULT_PTY_COLS;
  if (opts->kill_grace_ms == 0) opts->kill_grace_ms = DEFAULT_KILL_GRACE_MS;
  if (opts->cap_head == 0) opts->cap_head = DEFAULT_CAP_HEAD;
  if (opts->cap_tail == 0) opts->cap_tail = DEFAULT_CAP_TAIL;
  return RCN_OK;
}

static int locks_init(rcn_proc *p) {
  int err = pthread_mutex_init(&p->state_mu, NULL);
  if (err != 0) return err;
  err = pthread_mutex_init(&p->io_mu, NULL);
  if (err != 0) pthread_mutex_destroy(&p->state_mu);
  return err;
}

/* A handle with no child yet. Whatever it returns in *out can be given to rcn_proc_free. */
static rcn_status proc_create(const rcn_spawn_opts *opts, rcn_proc **out) {
  rcn_proc *p = (rcn_proc *)calloc(1, sizeof *p);
  if (p == NULL) return RCN_E_NOMEM;
  p->out = (pr_stream){.fd = -1, .ready_bit = PR_READY_OUT, .event = RCN_EV_STDOUT};
  p->err = (pr_stream){.fd = -1, .ready_bit = PR_READY_ERR, .event = RCN_EV_STDERR};
  p->in_fd = -1;
  int err = locks_init(p);
  if (err == 0 && pr_mux_open(&p->mux) != 0) {
    err = errno;
    pthread_mutex_destroy(&p->state_mu);
    pthread_mutex_destroy(&p->io_mu);
  }
  if (err != 0) {
    free(p);
    return rcn_fail_sys(err);
  }
  bool own_stderr = !opts->use_pty && !opts->merge_stderr;
  if (pr_capture_init(&p->out.cap, opts->cap_head, opts->cap_tail) != 0 ||
      (own_stderr && pr_capture_init(&p->err.cap, opts->cap_head, opts->cap_tail) != 0)) {
    rcn_proc_free(p);
    return RCN_E_NOMEM;
  }
  *out = p;
  return RCN_OK;
}

/* Take over a child that is already running. From here on rcn_proc_free knows how to stop it. */
static rcn_status proc_adopt(rcn_proc *p, const rcn_spawn_opts *opts, const pr_child *child, uint64_t start_ms) {
  p->pid = child->pid;
  p->out.fd = child->out_fd;
  p->err.fd = child->err_fd;
  p->in_fd = child->in_fd;
  p->exit_announced = child->exit_seen;
  p->use_pty = opts->use_pty != 0;
  p->takes_input = child->in_fd >= 0;
  p->tty_is_stdin = p->use_pty && opts->stdin_mode == RCN_STDIN_PIPE;
  p->start_ms = start_ms;
  p->inherited_peak = pr_inherited_peak();
  p->kill_grace_ms = opts->kill_grace_ms;
  p->timeout_deadline = opts->timeout_ms != 0 ? add_ms(start_ms, opts->timeout_ms) : 0;
  if (pr_mux_watch_fd(&p->mux, p->out.fd, PR_READY_OUT) != 0) return rcn_fail_sys(errno);
  if (p->err.fd >= 0 && pr_mux_watch_fd(&p->mux, p->err.fd, PR_READY_ERR) != 0) return rcn_fail_sys(errno);
  return RCN_OK;
}

rcn_status rcn_proc_spawn(const rcn_spawn_opts *given, rcn_proc **out) {
  if (out == NULL) return RCN_E_INVAL;
  *out = NULL;
  rcn_spawn_opts opts;
  rcn_status st = read_opts(given, &opts);
  if (st != RCN_OK) return st;
  if (opts.argv[0][0] == '\0') return rcn_fail_sys(ENOENT);
  rcn_proc *p = NULL;
  st = proc_create(&opts, &p);
  if (st != RCN_OK) return st;
  pr_child child = {.pid = 0, .out_fd = -1, .err_fd = -1, .in_fd = -1, .exit_seen = false};
  st = pr_launch(&opts, &p->mux, &child);
  /* The clock starts when the program does: the time fork and exec took is ours, not the
   * command's, and must not eat into its timeout. */
  if (st == RCN_OK) st = proc_adopt(p, &opts, &child, rcn_now_ms());
  if (st != RCN_OK) {
    rcn_proc_free(p);
    return st;
  }
  *out = p;
  return RCN_OK;
}

int64_t rcn_proc_pid(const rcn_proc *proc) { return proc != NULL ? (int64_t)proc->pid : -1; }

/* ------------------------------------------------------------------------------------------------
 * Signalling the group
 * ---------------------------------------------------------------------------------------------- */

/* Signal every member of the child's process group; signo 0 only asks whether anyone is there.
 * Returns 0 or the errno of killpg. The caller holds state_mu. */
static int signal_group(rcn_proc *p, int signo) {
  if (p->group_gone) return ESRCH;
  if (killpg(p->pid, signo) == 0) return 0;
  int err = errno;
  /* Darwin answers EPERM instead of ESRCH while the only members left are zombies. Either way
   * there is nobody to signal, and once the leader has been reaped nobody can join. */
  if (p->reaped && (err == ESRCH || err == EPERM)) p->group_gone = true;
  return err;
}

/* killpg just failed with EPERM and the leader has not been reaped. That is Darwin's zombie answer
 * again, unless the child really is beyond our reach (it changed owner, as sudo does). The leader
 * tells the two apart: our own child can be probed even as a zombie, a process we may not signal
 * cannot. The pid is safe to use here because an unreaped child still owns it. */
static bool only_zombies_left(const rcn_proc *p) { return !p->reaped && kill(p->pid, 0) == 0; }

/* TERM now, KILL after the grace period. The caller holds state_mu. */
static void begin_stop(rcn_proc *p, uint64_t now) {
  if (p->term_sent) return;
  p->term_sent = true;
  p->kill_deadline = add_ms(now, p->kill_grace_ms);
  (void)signal_group(p, SIGTERM);
}

rcn_status rcn_proc_signal(rcn_proc *p, int32_t signo) {
  if (p == NULL || signo < 0 || signo >= NSIG) return RCN_E_INVAL;
  pthread_mutex_lock(&p->state_mu);
  int err = signal_group(p, signo);
  if (p->group_gone || (err == EPERM && only_zombies_left(p))) err = ESRCH;
  pthread_mutex_unlock(&p->state_mu);
  if (err == 0) return RCN_OK;
  if (err == ESRCH) return RCN_E_CLOSED;
  if (err == EINVAL) return RCN_E_INVAL;
  return rcn_fail_sys(err);
}

rcn_status rcn_proc_terminate(rcn_proc *p) {
  if (p == NULL) return RCN_E_INVAL;
  pthread_mutex_lock(&p->state_mu);
  if (!p->finished) {
    p->cancelled = true;
    begin_stop(p, rcn_now_ms());
  } else {
    /* The exit has been reported and its record is final. Descendants that outlived the child
     * still get the TERM; the KILL for them is rcn_proc_free's. */
    (void)signal_group(p, SIGTERM);
  }
  pthread_mutex_unlock(&p->state_mu);
  /* The pump may be asleep with no deadline at all; it has to learn about the new one. */
  pr_mux_wake(&p->mux);
  return RCN_OK;
}

/* ------------------------------------------------------------------------------------------------
 * Input
 * ---------------------------------------------------------------------------------------------- */

/* write(2) that reports a vanished reader as EPIPE and never as a signal to the host. */
static ssize_t write_quietly(int fd, const uint8_t *data, size_t len) {
  ssize_t sent;
#ifdef F_SETNOSIGPIPE
  /* The descriptor was marked at creation; nothing to do per call. */
  do {
    sent = write(fd, data, len);
  } while (sent < 0 && errno == EINTR);
#else
  /* No per-descriptor switch here, so hold SIGPIPE back for this thread and, if the write raised
   * one, swallow it before letting signals through again. One that was already pending is not ours. */
  sigset_t pipe_only, before, pending;
  sigemptyset(&pipe_only);
  sigaddset(&pipe_only, SIGPIPE);
  pthread_sigmask(SIG_BLOCK, &pipe_only, &before);
  sigpending(&pending);
  do {
    sent = write(fd, data, len);
  } while (sent < 0 && errno == EINTR);
  int err = errno;
  if (sent < 0 && err == EPIPE && !sigismember(&pending, SIGPIPE)) {
    const struct timespec no_wait = {0, 0};
    while (sigtimedwait(&pipe_only, NULL, &no_wait) < 0 && errno == EINTR) {
    }
  }
  pthread_sigmask(SIG_SETMASK, &before, NULL);
  errno = err;
#endif
  return sent;
}

/* The caller holds io_mu. */
static rcn_status write_input(rcn_proc *p, const uint8_t *data, size_t len, size_t *written) {
  if (!p->takes_input) return RCN_E_STATE;
  if (p->in_fd < 0 || p->input_ended) return RCN_E_CLOSED;
  if (len == 0) return RCN_OK;
  for (int attempt = 0;; attempt++) {
    ssize_t sent = write_quietly(p->in_fd, data, len);
    if (sent >= 0) {
      *written = (size_t)sent;
      return RCN_OK;
    }
    int err = errno;
    if (err == EPIPE || err == EIO) {
      /* The reading side is gone for good: every later write would fail the same way. */
      p->input_ended = true;
      if (!p->use_pty) pr_close(&p->in_fd);
      return RCN_E_CLOSED;
    }
    if (err != EAGAIN && err != EWOULDBLOCK) return rcn_fail_sys(err);
    /* Full. Give the child a moment to read, once; a caller must never hang here, because the
     * child may itself be blocked writing output that this caller has yet to pump. */
    if (attempt > 0) return RCN_OK;
    struct pollfd room = {.fd = p->in_fd, .events = POLLOUT};
    (void)poll(&room, 1, WRITE_WAIT_MS);
  }
}

rcn_status rcn_proc_write(rcn_proc *p, const uint8_t *data, size_t len, size_t *written) {
  if (p == NULL || written == NULL || (data == NULL && len != 0)) return RCN_E_INVAL;
  *written = 0;
  pthread_mutex_lock(&p->io_mu);
  rcn_status st = write_input(p, data, len, written);
  pthread_mutex_unlock(&p->io_mu);
  return st;
}

/* A terminal has no "close only the input". What ends input there is the line discipline's EOF
 * character, the one a person types as Ctrl-D. It is sent twice. After an unfinished line the
 * first one only hands that line to the reader, which would then wait for more; the second is the
 * end of file. After a finished line the first is the end of file and the second waits for
 * whoever reads next, which is what a stdin that really was closed would tell them too. */
static void send_tty_eof(int fd) {
  struct termios settings;
  uint8_t eof_chars[2] = {4, 4};
  if (tcgetattr(fd, &settings) == 0) {
    if (settings.c_cc[VEOF] == _POSIX_VDISABLE) return;
    eof_chars[0] = eof_chars[1] = settings.c_cc[VEOF];
  }
  size_t done = 0;
  while (done < sizeof eof_chars) {
    ssize_t sent = write(fd, eof_chars + done, sizeof eof_chars - done);
    if (sent > 0) {
      done += (size_t)sent;
    } else if (sent == 0 || errno != EINTR) {
      return; /* the terminal is full or gone; there is nothing more to do from here */
    }
  }
}

rcn_status rcn_proc_close_stdin(rcn_proc *p) {
  if (p == NULL) return RCN_E_INVAL;
  pthread_mutex_lock(&p->io_mu);
  if (p->in_fd >= 0 && !p->input_ended) {
    if (!p->use_pty) {
      pr_close(&p->in_fd);
      p->input_ended = true;
    } else if (p->tty_is_stdin) {
      /* The descriptor stays: it is also what resize uses. */
      send_tty_eof(p->in_fd);
      p->input_ended = true;
    }
  }
  pthread_mutex_unlock(&p->io_mu);
  return RCN_OK;
}

rcn_status rcn_proc_resize(rcn_proc *p, uint16_t rows, uint16_t cols) {
  if (p == NULL || rows == 0 || cols == 0) return RCN_E_INVAL;
  if (!p->use_pty) return RCN_E_STATE;
  struct winsize size = {.ws_row = rows, .ws_col = cols};
  rcn_status st = RCN_OK;
  pthread_mutex_lock(&p->io_mu);
  if (p->in_fd < 0) {
    st = RCN_E_CLOSED;
  } else if (ioctl(p->in_fd, TIOCSWINSZ, &size) != 0) {
    st = rcn_fail_sys(errno);
  }
  pthread_mutex_unlock(&p->io_mu);
  return st;
}

static void close_input(rcn_proc *p) {
  pthread_mutex_lock(&p->io_mu);
  pr_close(&p->in_fd);
  p->input_ended = true;
  pthread_mutex_unlock(&p->io_mu);
}

/* ------------------------------------------------------------------------------------------------
 * Pump
 * ---------------------------------------------------------------------------------------------- */

/* The caller holds state_mu. */
static void note_reaped(rcn_proc *p, int status, bool known, uint64_t now) {
  p->reaped = true;
  p->status_known = known;
  p->wait_status = status;
  p->wall_ms = now - p->start_ms;
  p->timeout_deadline = 0; /* the timeout was the child's; what is left is clean-up */
  /* A KILL that already went out reached every member. Otherwise ask whether anyone remains. */
  if (p->kill_sent) {
    p->group_gone = true;
  } else {
    (void)signal_group(p, 0);
  }
}

/* Collect the child's status if it has one to give. Never that of any child (-1): others of the host
 * belong to whoever started them. Never blocks either: the kernel may announce an exit before the
 * status is there, and on a pty the child cannot finish exiting until its last output is read. */
static void try_reap(rcn_proc *p, uint64_t now) {
  pthread_mutex_lock(&p->state_mu);
  int status = 0;
  pid_t got = pr_reap(p->pid, &status, WNOHANG, &p->used);
  if (got == p->pid) {
    note_reaped(p, status, true, now);
  } else if (got < 0) {
    /* ECHILD: the host ignores SIGCHLD or reaped the child itself. It is gone; how is unknown. */
    note_reaped(p, 0, false, now);
  }
  pthread_mutex_unlock(&p->state_mu);
}

static void collect_exit(rcn_proc *p, int ready, uint64_t now) {
  if (p->reaped) return;
  if (ready & PR_READY_EXIT) p->exit_announced = true;
  if (!p->exit_announced && pr_mux_reports_exit(&p->mux)) return;
  try_reap(p, now);
  if (!p->reaped) return;
  pr_mux_forget_child(&p->mux);
  p->exit_announced = false;
  p->drain_deadline = add_ms(now, DRAIN_WINDOW_MS);
}

/* The timeout is for a child that is still running. One whose exit the kernel has announced is
 * done, even while its status cannot be collected yet: on a terminal that takes until the caller
 * has read the child's last output, which may be long after the deadline. */
static bool timeout_applies(const rcn_proc *p) {
  return !p->reaped && !p->exit_announced && !p->term_sent && p->timeout_deadline != 0;
}

static void run_timers(rcn_proc *p, int ready, uint64_t now) {
  pthread_mutex_lock(&p->state_mu);
  bool output_waiting = (ready & (PR_READY_OUT | PR_READY_ERR)) != 0;
  if (timeout_applies(p) && now >= p->timeout_deadline && output_waiting && !p->timeout_waited) {
    /* Read what is waiting and look for the exit once more before calling it a timeout. */
    p->timeout_waited = true;
    p->timeout_deadline = add_ms(now, LATE_OUTPUT_WAIT_MS);
  }
  if (timeout_applies(p) && now >= p->timeout_deadline) {
    p->timed_out = true;
    begin_stop(p, now);
  }
  if (p->term_sent && !p->kill_sent && now >= p->kill_deadline) {
    p->kill_sent = true;
    (void)signal_group(p, SIGKILL);
    /* With the leader reaped, that KILL was the last thing this group will get from us. */
    if (p->reaped) p->group_gone = true;
  }
  pthread_mutex_unlock(&p->state_mu);
}

static void stream_close(rcn_proc *p, pr_stream *s) {
  pr_mux_forget_fd(&p->mux, s->ready_bit);
  pr_close(&s->fd);
  s->final = false;
}

/* The drain window is over and something still holds this stream open. Take what is in the pipe
 * right now and nothing after it: a slow caller loses no byte the child wrote, and a chatty stray
 * cannot keep the pump here. */
static void end_drain(rcn_proc *p, pr_stream *s) {
  if (s->fd < 0 || s->final) return;
  int waiting = 0;
  if (ioctl(s->fd, FIONREAD, &waiting) != 0 || waiting <= 0) {
    stream_close(p, s);
    return;
  }
  s->final = true;
  s->left = (size_t)waiting;
}

/* One read. Returns the number of bytes placed in buf for the caller, which is 0 when nothing came,
 * when the stream ended, and when the caller gave no buffer and the bytes were only retained. */
static size_t stream_read(rcn_proc *p, pr_stream *s, uint8_t *buf, size_t cap) {
  uint8_t scratch[8192];
  uint8_t *into = cap > 0 ? buf : scratch;
  size_t want = cap > 0 ? cap : sizeof scratch;
  if (s->final && want > s->left) want = s->left;
  if (want > (size_t)SSIZE_MAX) want = (size_t)SSIZE_MAX;
  ssize_t got;
  do {
    got = read(s->fd, into, want);
  } while (got < 0 && errno == EINTR);
  if (got < 0 && (errno == EAGAIN || errno == EWOULDBLOCK) && !s->final) return 0;
  if (got <= 0) {
    /* End of file; EIO from a pty whose other side is closed; or a descriptor that went bad. */
    stream_close(p, s);
    return 0;
  }
  pr_capture_feed(&s->cap, into, (size_t)got);
  if (s->final) {
    s->left -= (size_t)got;
    if (s->left == 0) stream_close(p, s);
  }
  return cap > 0 ? (size_t)got : 0;
}

static bool deliver(rcn_proc *p, int ready, uint8_t *buf, size_t cap, rcn_pump_event *event) {
  for (int turn = 0; turn < 2; turn++) {
    pr_stream *s = (turn == 0) == p->err_first ? &p->err : &p->out;
    if (s->fd < 0 || !(s->final || (ready & s->ready_bit))) continue;
    size_t got = stream_read(p, s, buf, cap);
    if (got == 0) continue;
    p->err_first = s == &p->out;
    event->kind = s->event;
    event->len = got;
    return true;
  }
  return false;
}

static bool try_finish(rcn_proc *p) {
  if (!p->reaped || p->out.fd >= 0 || p->err.fd >= 0) return false;
  pthread_mutex_lock(&p->state_mu);
  /* A stop is under way and strays are sitting out the TERM: stay until they leave or the KILL
   * has gone out, because nobody will pump for them after RCN_EV_EXIT. */
  bool strays = p->term_sent && !p->kill_sent && signal_group(p, 0) == 0;
  if (!strays) p->finished = true;
  pthread_mutex_unlock(&p->state_mu);
  if (strays) return false;
  close_input(p);
  return true;
}

/* How long the pump may sleep: until the caller's limit or the nearest thing it has to do itself. */
static int64_t sleep_budget(rcn_proc *p, uint64_t now, uint64_t until) {
  if (p->out.final || p->err.final) return 0;
  uint64_t next = until;
  if (p->exit_announced) next = earlier(next, add_ms(now, REAP_RETRY_MS));
  pthread_mutex_lock(&p->state_mu);
  if (timeout_applies(p)) next = earlier(next, p->timeout_deadline);
  if (!p->reaped) {
    if (!pr_mux_reports_exit(&p->mux)) next = earlier(next, add_ms(now, LOOK_EVERY_MS));
  } else if (p->out.fd >= 0 || p->err.fd >= 0) {
    next = earlier(next, p->drain_deadline);
  } else {
    next = earlier(next, add_ms(now, LOOK_EVERY_MS)); /* only strays keep us; nobody reports those */
  }
  if (p->term_sent && !p->kill_sent) next = earlier(next, p->kill_deadline);
  pthread_mutex_unlock(&p->state_mu);
  if (next == UINT64_MAX) return -1;
  if (next <= now) return 0;
  return next - now > (uint64_t)INT64_MAX ? INT64_MAX : (int64_t)(next - now);
}

rcn_status rcn_proc_pump(rcn_proc *p, int32_t max_wait_ms, uint8_t *buf, size_t cap, rcn_pump_event *event) {
  if (p == NULL || event == NULL || (buf == NULL && cap != 0)) return RCN_E_INVAL;
  event->kind = RCN_EV_NONE;
  event->len = 0;
  if (p->finished) {
    event->kind = RCN_EV_EXIT;
    return RCN_OK;
  }
  uint64_t until = max_wait_ms < 0 ? UINT64_MAX : add_ms(rcn_now_ms(), (uint64_t)max_wait_ms);
  for (;;) {
    int ready = pr_mux_wait(&p->mux, sleep_budget(p, rcn_now_ms(), until));
    if (ready < 0) return rcn_fail_sys(errno);
    uint64_t now = rcn_now_ms();
    /* The exit is collected before the timers run, so a child that finished in time is never
     * reported as timed out just because the caller came back late. */
    collect_exit(p, ready, now);
    run_timers(p, ready, now);
    if (p->reaped && now >= p->drain_deadline) {
      end_drain(p, &p->out);
      end_drain(p, &p->err);
    }
    if (deliver(p, ready, buf, cap, event)) return RCN_OK;
    if (try_finish(p)) {
      event->kind = RCN_EV_EXIT;
      return RCN_OK;
    }
    if (now >= until) return RCN_OK;
  }
}

rcn_status rcn_proc_wait_fd(rcn_proc *p, int32_t *fd, int64_t *timeout_ms) {
  if (p == NULL || fd == NULL || timeout_ms == NULL) return RCN_E_INVAL;
  *fd = -1;
  *timeout_ms = 0;
  int set = pr_mux_wait_fd(&p->mux);
  if (set < 0) return errno == ENOSYS ? RCN_E_UNSUPPORTED : rcn_fail_sys(errno);
  *fd = set;
  if (!p->finished) *timeout_ms = sleep_budget(p, rcn_now_ms(), UINT64_MAX);
  return RCN_OK;
}

/* ------------------------------------------------------------------------------------------------
 * Results
 * ---------------------------------------------------------------------------------------------- */

/* recode-ffi has a copy of this struct, which is filled here to the last byte. It checks the same size. */
_Static_assert(sizeof(rcn_exit_info) == 96, "change the copy of rcn_exit_info in recode-ffi too");

rcn_status rcn_proc_exit_info(const rcn_proc *proc, rcn_exit_info *out) {
  if (proc == NULL || out == NULL) return RCN_E_INVAL;
  rcn_proc *p = (rcn_proc *)proc; /* const for the caller; the lock is ours to take */
  memset(out, 0, sizeof *out);
  pthread_mutex_lock(&p->state_mu);
  bool finished = p->finished;
  if (finished) {
    /* Neither flag set means the status was not observed, which is not the same as exit code 0. */
    if (p->status_known && WIFEXITED(p->wait_status)) {
      out->exited = 1;
      out->exit_code = WEXITSTATUS(p->wait_status);
    } else if (p->status_known && WIFSIGNALED(p->wait_status)) {
      out->signaled = 1;
      out->term_signal = WTERMSIG(p->wait_status);
    }
    out->timed_out = p->timed_out;
    out->cancelled = p->cancelled;
    out->wall_ms = p->wall_ms;
    out->has_usage = p->used.known;
    out->cpu_us = p->used.cpu_us;
    out->has_peak = p->used.peak_bytes > p->inherited_peak;
    if (out->has_peak) out->peak_bytes = p->used.peak_bytes;
  }
  pthread_mutex_unlock(&p->state_mu);
  if (!finished) return RCN_E_STATE;
  out->stdout_bytes = p->out.cap.total;
  out->stderr_bytes = p->err.cap.total;
  out->stdout_dropped = pr_capture_dropped(&p->out.cap);
  out->stderr_dropped = pr_capture_dropped(&p->err.cap);
  return RCN_OK;
}

rcn_status rcn_proc_retained(const rcn_proc *proc, int32_t stream, rcn_buf *out) {
  if (out == NULL) return RCN_E_INVAL;
  *out = (rcn_buf){0};
  if (proc == NULL || (stream != RCN_EV_STDOUT && stream != RCN_EV_STDERR)) return RCN_E_INVAL;
  const pr_capture *cap = stream == RCN_EV_STDOUT ? &proc->out.cap : &proc->err.cap;
  if (pr_capture_render(cap, out) != 0) {
    rcn_buf_free(out);
    return RCN_E_NOMEM;
  }
  return RCN_OK;
}

/* ------------------------------------------------------------------------------------------------
 * Free
 * ---------------------------------------------------------------------------------------------- */

static void stop_for_good(rcn_proc *p) {
  pthread_mutex_lock(&p->state_mu);
  int kill_err = signal_group(p, SIGKILL);
  bool reaped = p->reaped;
  bool unkillable = kill_err == EPERM && !only_zombies_left(p);
  pthread_mutex_unlock(&p->state_mu);
  /* Let go of the terminal before waiting: a child exiting on a pty stays in the kernel until its
   * last output has been read or the master is closed. */
  pr_close(&p->in_fd);
  pr_close(&p->out.fd);
  pr_close(&p->err.fd);
  if (reaped) return;
  /* KILL cannot be refused by the child, only by the kernel on its behalf. Waiting for a process
   * that cannot be killed would hang the host, so in that one case its status is collected only if
   * it is already there, and otherwise the child is left to end in its own time. */
  int status;
  (void)pr_reap(p->pid, &status, unkillable ? WNOHANG : 0, NULL);
}

void rcn_proc_free(rcn_proc *p) {
  if (p == NULL) return;
  if (p->pid > 0) stop_for_good(p);
  pr_mux_close(&p->mux);
  pr_capture_free(&p->out.cap);
  pr_capture_free(&p->err.cap);
  pthread_mutex_destroy(&p->state_mu);
  pthread_mutex_destroy(&p->io_mu);
  free(p);
}
