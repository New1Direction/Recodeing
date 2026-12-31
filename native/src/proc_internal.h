/* The pieces rcn_proc is assembled from. Private to the proc module; not part of the public ABI.
 *
 *   proc_capture.c  what is kept of a stream: its first bytes and its last bytes
 *   proc_mux.c      one wait for output, child exit, timers and a wake-up from other threads
 *   proc_spawn.c    a new process, its few async-signal-safe steps, exec, and proof that exec happened
 *   proc_reap.c     collecting a child that has ended, and what the system says it used
 *   proc.c          the public functions
 */
#ifndef RCN_PROC_INTERNAL_H
#define RCN_PROC_INTERNAL_H

#include "rcn_internal.h"

#include <stdbool.h>
#include <sys/types.h>

/* kqueue where it exists; poll everywhere else. RCN_PROC_FORCE_POLL builds the poll flavour on
 * macOS too, so the code Linux runs can be exercised on a Mac. */
#if defined(__APPLE__) && !defined(RCN_PROC_FORCE_POLL)
#define PR_KQUEUE 1
#endif

/* The child borrows the host's memory on Linux. Not on macOS, where it has to wait for its parent
 * (await_exec in proc_spawn.c) and a parent that lent its memory is suspended. Not under a sanitizer either:
 * its bookkeeping lives in that memory, and the child leaves by exec without tidying it. */
#if defined(__SANITIZE_ADDRESS__) || defined(__SANITIZE_THREAD__)
#define PR_SANITIZED 1
#elif defined(__has_feature)
#if __has_feature(address_sanitizer) || __has_feature(thread_sanitizer) || __has_feature(memory_sanitizer)
#define PR_SANITIZED 1
#endif
#endif
#if defined(__linux__) && !defined(PR_SANITIZED)
#define PR_BORROW_MEMORY 1
#endif

/* ------------------------------------------------------------------------------------------------
 * Descriptor helpers (proc_mux.c)
 * ---------------------------------------------------------------------------------------------- */

/* A pipe whose two ends are close-on-exec. 0, or -1 with errno. */
int pr_pipe(int *read_end, int *write_end);

/* 0, or -1 with errno. */
int pr_set_nonblock(int fd);

/* Close *fd if it is open and mark it closed. */
void pr_close(int *fd);

/* ------------------------------------------------------------------------------------------------
 * Capture (proc_capture.c)
 * ---------------------------------------------------------------------------------------------- */

typedef struct pr_capture {
  uint8_t *head; /* the first head_cap bytes of the stream */
  size_t head_cap;
  size_t head_len;
  uint8_t *tail; /* a ring with the newest tail_cap bytes that did not fit in head */
  size_t tail_cap;
  size_t tail_len;
  size_t tail_start; /* index of the oldest byte in the ring */
  uint64_t total;    /* every byte the stream produced */
} pr_capture;

/* A zeroed pr_capture is valid: it retains nothing and renders as empty. */

/* 0, or -1 when memory runs out. */
int pr_capture_init(pr_capture *cap, uint64_t head_cap, uint64_t tail_cap);
void pr_capture_free(pr_capture *cap);

/* Never fails: the storage was taken up front, so a stream cannot break half way through. */
void pr_capture_feed(pr_capture *cap, const uint8_t *data, size_t len);

/* Bytes that were produced and are in neither the head nor the tail. */
uint64_t pr_capture_dropped(const pr_capture *cap);

/* Append head, truncation line, tail to out. 0, or -1 when memory runs out. */
int pr_capture_render(const pr_capture *cap, rcn_buf *out);

/* ------------------------------------------------------------------------------------------------
 * Mux (proc_mux.c)
 * ---------------------------------------------------------------------------------------------- */

#define PR_READY_OUT 0x01    /* stdout, or the pty master, can be read */
#define PR_READY_ERR 0x02    /* stderr can be read */
#define PR_READY_STATUS 0x04 /* the spawn status pipe can be read (only used while spawning) */
#define PR_READY_EXIT 0x08   /* the child has exited or is in the middle of it */
#define PR_READY_EXEC 0x10   /* the child replaced its image (kqueue only) */

typedef struct pr_mux {
#ifdef PR_KQUEUE
  int kq;
#else
  int wake_r, wake_w; /* a pipe other threads write to */
  int pid_fd;         /* Linux pidfd for the child; -1 when there is none */
  int set_fd;         /* epoll set over the rest, for a host's own loop; -1 until it is asked for */
  int fds[3];         /* watched descriptors, indexed by the bit position of their PR_READY_ flag */
#endif
} pr_mux;

/* 0, or -1 with errno. On failure nothing is left open. */
int pr_mux_open(pr_mux *mux);
void pr_mux_close(pr_mux *mux);

/* Ask to be told when the child exits (and, with kqueue, when it execs). 0, or -1 with errno. */
int pr_mux_watch_child(pr_mux *mux, pid_t pid);

/* False when nothing will announce the child's exit and the caller has to look by itself. */
bool pr_mux_reports_exit(const pr_mux *mux);

/* The child has been reaped: stop watching for its exit. A pidfd stays readable for ever after the
 * exit, so a wait that still included it would return at once, every time. */
void pr_mux_forget_child(pr_mux *mux);

/* One descriptor that is readable whenever pr_mux_wait would have something to report, or -1 with
 * errno (ENOSYS where the system has no such thing). */
int pr_mux_wait_fd(pr_mux *mux);

/* Report `ready_bit` (one of OUT, ERR, STATUS) whenever fd is readable or at end of file. */
int pr_mux_watch_fd(pr_mux *mux, int fd, int ready_bit);

/* Stop watching. Call it before closing the descriptor. */
void pr_mux_forget_fd(pr_mux *mux, int ready_bit);

/* Wait up to timeout_ms (negative = no limit). Returns the PR_READY_ flags that are set, 0 when the
 * time ran out, a signal arrived or another thread called pr_mux_wake, and -1 with errno when the
 * wait itself failed. */
int pr_mux_wait(pr_mux *mux, int64_t timeout_ms);

/* Make a pr_mux_wait in another thread return. Safe from any thread. */
void pr_mux_wake(pr_mux *mux);

/* ------------------------------------------------------------------------------------------------
 * Launch (proc_spawn.c)
 * ---------------------------------------------------------------------------------------------- */

typedef struct pr_child {
  pid_t pid;
  int out_fd;       /* non-blocking read end of stdout, or the pty master */
  int err_fd;       /* non-blocking read end of stderr; -1 when it is merged into stdout or on a pty */
  int in_fd;        /* non-blocking write end of stdin, or a second descriptor for the pty master; -1 when
                       there is nothing to write to */
  bool exit_seen;   /* the exit notice was already consumed while waiting for exec */
} pr_child;

/* Start the program described by opts (already validated, defaults filled in) and return once it
 * is running the new image. mux must be open; the child is registered with it. On failure nothing
 * is left behind: no process, no descriptor. */
rcn_status pr_launch(const rcn_spawn_opts *opts, pr_mux *mux, pr_child *child);

/* ------------------------------------------------------------------------------------------------
 * Collecting (proc_reap.c)
 * ---------------------------------------------------------------------------------------------- */

typedef struct pr_usage {
  bool known;
  uint64_t cpu_us;
  uint64_t peak_bytes;
} pr_usage;

/* waitpid for one child, also after an interruption. When it was collected, `used` (may be NULL) receives what the
 * child and all that was waited for below it used; otherwise `used` is left as it is. */
pid_t pr_reap(pid_t pid, int *status, int flags, pr_usage *used);

/* The peak that a child begins with before it needed any memory itself. On Linux exec hands it on, and it is the
 * host's. Ask once the child runs its program: the host's peak only rises, so it is then no lower than that. */
uint64_t pr_inherited_peak(void);

#endif /* RCN_PROC_INTERNAL_H */
