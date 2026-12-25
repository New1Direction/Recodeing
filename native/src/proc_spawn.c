/* Starting the child: a new process, a handful of async-signal-safe steps, exec.
 *
 * The host is multi-threaded, so between its start and exec the child may only make calls that are
 * safe in a signal handler: no malloc, no stdio, no locks. Everything that needs memory (the PATH
 * candidates, the argv for a script without an interpreter line) is built by the parent first.
 *
 * On Linux the child borrows the host's memory until exec, as in posix_spawn, instead of getting a
 * copy of it from fork. fork copies the page tables of everything the host has in use, so each
 * command would take longer the more memory the host holds, and every page the host writes
 * meanwhile costs it a fault. See borrow_memory below for the rules that come with it.
 *
 * A step that fails in the child writes its errno into a close-on-exec pipe and exits. The parent
 * does not return until it knows which way it went, so "no such program" and "no such directory"
 * are errors from rcn_proc_spawn and never a mysterious exit code 127. */
#include "proc_internal.h"

#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <signal.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>

#ifdef __APPLE__
#include <libproc.h>
#endif
#ifdef __linux__
#include <sched.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#endif

/* The child's descriptors 0..2 are its stdio and 3 briefly holds the status pipe. Every descriptor
 * the parent prepares for the child is moved to FIRST_FREE_FD or above, so that a dup2 onto 0..3
 * can never overwrite a descriptor that is still needed (a host started with stdin closed would
 * otherwise hand us pipe ends numbered 0 or 1). */
#define STATUS_FD 3
#define FIRST_FREE_FD 4

/* What execvp uses when the environment has no PATH. */
#define FALLBACK_PATH "/usr/bin:/bin"

enum {
  /* The child's side. The parent closes its copies as soon as the child exists. */
  NULL_IN, /* /dev/null, for RCN_STDIN_NULL */
  SLAVE,   /* pty slave */
  IN_R,
  OUT_W,
  ERR_W,
  STATUS_W,
  GO_R,
  /* The parent's side. */
  IN_W,  /* stdin pipe, or a second descriptor for the pty master */
  OUT_R, /* stdout pipe, or the pty master */
  ERR_R,
  STATUS_R,
  GO_W,
  FD_COUNT
};
#define CHILD_SIDE IN_W /* indexes below this belong to the child */

typedef struct child_plan {
  char **candidates; /* paths to try, in PATH order; NULL-terminated; owned */
  char **sh_argv;    /* "sh", a slot for the script, argv[1..]; the array is owned, the strings are not */
  char *const *argv;
  char *const *envp;
  const char *cwd;
  int in, out, err; /* become 0, 1, 2 */
  int tty;          /* pty slave to take as controlling terminal; -1 without a pty */
  int status;       /* close-on-exec; the errno of a failed step is written here */
  int go;           /* the child reads one byte here before it does anything; -1 = do not wait */
  int max_fd;       /* bound for closing descriptors one by one when they cannot be listed */
  struct sigaction dfl;
} child_plan;

/* ------------------------------------------------------------------------------------------------
 * In the child. Async-signal-safe calls only.
 * ---------------------------------------------------------------------------------------------- */

static void child_fail(int status_fd, int err) __attribute__((noreturn));
static void child_fail(int status_fd, int err) {
  int32_t code = (int32_t)err;
  ssize_t sent;
  do {
    sent = write(status_fd, &code, sizeof code);
  } while (sent < 0 && errno == EINTR);
  _exit(127);
}

static void child_wait_for_go(int fd) {
  char byte;
  ssize_t got;
  do {
    got = read(fd, &byte, 1);
  } while (got < 0 && errno == EINTR);
  if (got != 1) _exit(127); /* the parent gave up, or died, before releasing us */
}

/* True for the descriptors the child still has a use for. A NULL plan needs none. */
static bool plan_needs(const child_plan *plan, int fd) {
  if (plan == NULL) return false;
  return fd == plan->in || fd == plan->out || fd == plan->err || fd == plan->tty || fd == plan->status ||
         fd == plan->go;
}

#if defined(__APPLE__)
/* Darwin has no close_range. proc_pidinfo is a bare system call that fills the caller's buffer, so
 * it is usable here, and listing what is open beats closing a million numbers blind when the
 * descriptor limit has been raised. */
static bool close_listed(int lowfd, const child_plan *keep) {
  struct proc_fdinfo open_fds[256];
  for (;;) {
    int bytes = proc_pidinfo(getpid(), PROC_PIDLISTFDS, 0, open_fds, (int)sizeof open_fds);
    if (bytes <= 0) return false;
    size_t count = (size_t)bytes / sizeof open_fds[0];
    size_t closed = 0;
    for (size_t i = 0; i < count; i++) {
      if (open_fds[i].proc_fd < lowfd || plan_needs(keep, open_fds[i].proc_fd)) continue;
      close(open_fds[i].proc_fd);
      closed++;
    }
    if ((size_t)bytes < sizeof open_fds) return true; /* the whole table fitted */
    if (closed == 0) return false;
  }
}
#elif defined(__linux__) && defined(SYS_close_range)
static bool close_listed(int lowfd, const child_plan *keep) {
  if (keep != NULL) return false; /* a range cannot leave holes */
  return syscall(SYS_close_range, (unsigned)lowfd, ~0u, 0u) == 0;
}
#else
static bool close_listed(int lowfd, const child_plan *keep) {
  (void)lowfd;
  (void)keep;
  return false;
}
#endif

/* Close every descriptor from lowfd up, except the ones `keep` (may be NULL) still needs. */
static void child_close_from(int lowfd, int max_fd, const child_plan *keep) {
  if (close_listed(lowfd, keep)) return;
  for (int fd = lowfd; fd < max_fd; fd++) {
    if (!plan_needs(keep, fd)) close(fd);
  }
}

static void child_reset_signals(const struct sigaction *dfl) {
  /* Ignored signals survive exec, and hosts ignore SIGPIPE as a matter of course: a pipeline run
   * by the child would never stop. KILL and STOP refuse the call, which is fine. */
  for (int signo = 1; signo < NSIG; signo++) (void)sigaction(signo, dfl, NULL);
  sigset_t none;
  sigemptyset(&none);
  (void)sigprocmask(SIG_SETMASK, &none, NULL);
}

static void child_exec(const child_plan *plan, int status_fd) __attribute__((noreturn));
static void child_exec(const child_plan *plan, int status_fd) {
  /* The rules of execvp: keep looking past "not here" and "not allowed", prefer reporting "not
   * allowed" when that was ever the reason, and stop at anything else. */
  int verdict = ENOENT;
  for (size_t i = 0; plan->candidates[i] != NULL; i++) {
    execve(plan->candidates[i], plan->argv, plan->envp);
    if (errno == ENOEXEC) {
      /* A script with no interpreter line: run it with the shell, as execvp does. */
      plan->sh_argv[1] = plan->candidates[i];
      execve("/bin/sh", plan->sh_argv, plan->envp);
      verdict = errno;
      break;
    }
    if (errno == EACCES) {
      verdict = EACCES;
    } else if (errno != ENOENT && errno != ENOTDIR && errno != ESTALE && errno != ENODEV && errno != ETIMEDOUT) {
      verdict = errno;
      break;
    }
  }
  child_fail(status_fd, verdict);
}

static void child_main(const child_plan *plan) __attribute__((noreturn));
static void child_main(const child_plan *plan) {
  int status_fd = plan->status;
  if (plan->go >= 0) {
    /* Fork handed us a copy of everything the host had open: the write end of our own go pipe,
     * and the pipes of every child another thread is starting at this moment. End of file on the
     * go pipe is how we learn that the host died before releasing us, and it cannot come while
     * any such copy is open. So all of them go first, in every child, before any of them waits;
     * otherwise a killed host leaves its half-started children waiting on each other for ever,
     * each a full copy of the host with all its files, and with every signal but KILL blocked. */
    child_close_from(0, plan->max_fd, plan);
    child_wait_for_go(plan->go);
  }
  /* A session of its own: no controlling terminal to read the user's keys from, and a process
   * group whose id is this pid, so one kill reaches the whole tree. */
  if (setsid() < 0) child_fail(status_fd, errno);
  if (plan->tty >= 0 && ioctl(plan->tty, TIOCSCTTY, 0) < 0) child_fail(status_fd, errno);
  if (dup2(plan->in, 0) < 0 || dup2(plan->out, 1) < 0 || dup2(plan->err, 2) < 0 ||
      dup2(status_fd, STATUS_FD) < 0) {
    child_fail(status_fd, errno);
  }
  status_fd = STATUS_FD;
  if (fcntl(status_fd, F_SETFD, FD_CLOEXEC) < 0) child_fail(status_fd, errno);
  child_close_from(FIRST_FREE_FD, plan->max_fd, NULL);
  if (plan->cwd != NULL && chdir(plan->cwd) < 0) child_fail(status_fd, errno);
  child_reset_signals(&plan->dfl);
  child_exec(plan, status_fd);
}

/* ------------------------------------------------------------------------------------------------
 * In the parent, before the child exists: everything it will need
 * ---------------------------------------------------------------------------------------------- */

static const char *env_lookup(const char *const *envp, const char *name) {
  size_t name_len = strlen(name);
  for (; *envp != NULL; envp++) {
    if (strncmp(*envp, name, name_len) == 0 && (*envp)[name_len] == '=') return *envp + name_len + 1;
  }
  return NULL;
}

static void free_strings(char **list) {
  if (list == NULL) return;
  for (char **item = list; *item != NULL; item++) free(*item);
  free(list);
}

static char *join_path(const char *dir, size_t dir_len, const char *file) {
  /* An empty PATH element means the working directory. */
  if (dir_len == 0) {
    dir = ".";
    dir_len = 1;
  }
  size_t file_len = strlen(file);
  char *path = (char *)malloc(dir_len + 1 + file_len + 1);
  if (path == NULL) return NULL;
  memcpy(path, dir, dir_len);
  path[dir_len] = '/';
  memcpy(path + dir_len + 1, file, file_len + 1);
  return path;
}

/* The paths execve should be tried with. A name with a slash is used as it is; anything else is
 * looked up on the PATH of the environment the child will get, not of the host. Relative entries
 * resolve in the child, after it has changed directory. */
static char **build_candidates(const char *file, const char *const *envp) {
  const char *path = NULL;
  size_t count = 1;
  if (strchr(file, '/') == NULL) {
    path = env_lookup(envp, "PATH");
    if (path == NULL) path = FALLBACK_PATH;
    for (const char *c = path; *c != '\0'; c++) count += *c == ':';
  }
  char **list = (char **)calloc(count + 1, sizeof *list);
  if (list == NULL) return NULL;
  size_t used = 0;
  for (const char *dir = path; dir != NULL;) {
    const char *end = strchr(dir, ':');
    list[used] = join_path(dir, end != NULL ? (size_t)(end - dir) : strlen(dir), file);
    if (list[used++] == NULL) goto no_memory;
    dir = end != NULL ? end + 1 : NULL;
  }
  if (path == NULL && (list[0] = strdup(file)) == NULL) goto no_memory;
  return list;
no_memory:
  free_strings(list);
  return NULL;
}

static char **build_sh_argv(const char *const *argv) {
  size_t argc = 0;
  while (argv[argc] != NULL) argc++;
  char **list = (char **)calloc(argc + 2, sizeof *list);
  if (list == NULL) return NULL;
  list[0] = (char *)"sh";
  for (size_t i = 1; i < argc; i++) list[i + 1] = (char *)argv[i];
  return list;
}

static int descriptor_limit(void) {
  struct rlimit limit;
  if (getrlimit(RLIMIT_NOFILE, &limit) != 0 || limit.rlim_cur == RLIM_INFINITY || limit.rlim_cur > (rlim_t)INT_MAX) {
    return 1 << 20;
  }
  return (int)limit.rlim_cur;
}

static rcn_status plan_build(child_plan *plan, const rcn_spawn_opts *opts) {
  memset(plan, 0, sizeof *plan);
  plan->argv = (char *const *)opts->argv;
  plan->envp = (char *const *)opts->envp;
  plan->cwd = opts->cwd;
  plan->max_fd = descriptor_limit();
  plan->dfl.sa_handler = SIG_DFL;
  sigemptyset(&plan->dfl.sa_mask);
  plan->candidates = build_candidates(opts->argv[0], opts->envp);
  plan->sh_argv = build_sh_argv(opts->argv);
  return plan->candidates != NULL && plan->sh_argv != NULL ? RCN_OK : RCN_E_NOMEM;
}

static void plan_free(child_plan *plan) {
  free_strings(plan->candidates);
  free(plan->sh_argv);
}

static void close_some(int *fds, int from, int to) {
  for (int i = from; i < to; i++) pr_close(&fds[i]);
}

static int lift(int *fd) {
  if (*fd < 0 || *fd >= FIRST_FREE_FD) return 0;
  int moved = fcntl(*fd, F_DUPFD_CLOEXEC, FIRST_FREE_FD);
  if (moved < 0) return -1;
  close(*fd);
  *fd = moved;
  return 0;
}

static int open_pipes(const rcn_spawn_opts *opts, int *fds) {
  if (opts->stdin_mode == RCN_STDIN_PIPE && pr_pipe(&fds[IN_R], &fds[IN_W]) != 0) return -1;
  if (pr_pipe(&fds[OUT_R], &fds[OUT_W]) != 0) return -1;
  /* Merged: the child's 1 and 2 are the same pipe, so the kernel keeps the two in order. */
  if (!opts->merge_stderr && pr_pipe(&fds[ERR_R], &fds[ERR_W]) != 0) return -1;
  return 0;
}

static int open_pty(const rcn_spawn_opts *opts, int *fds) {
  fds[OUT_R] = posix_openpt(O_RDWR | O_NOCTTY | O_CLOEXEC);
  if (fds[OUT_R] < 0) return -1;
  if (grantpt(fds[OUT_R]) != 0 || unlockpt(fds[OUT_R]) != 0) return -1;
  char name[128];
  int rc = ptsname_r(fds[OUT_R], name, sizeof name);
  if (rc != 0) {
    if (rc > 0) errno = rc; /* glibc returns the error number, Darwin sets errno */
    return -1;
  }
  /* O_NOCTTY: this is to become the child's controlling terminal, never the host's. */
  fds[SLAVE] = open(name, O_RDWR | O_NOCTTY | O_CLOEXEC);
  if (fds[SLAVE] < 0) return -1;
  struct winsize size = {.ws_row = opts->pty_rows, .ws_col = opts->pty_cols};
  if (ioctl(fds[OUT_R], TIOCSWINSZ, &size) != 0) return -1;
  /* Output is read and closed by the pumping thread alone; input and resizing come from any
   * thread. A second descriptor lets each side live by its own rule. */
  fds[IN_W] = fcntl(fds[OUT_R], F_DUPFD_CLOEXEC, 0);
  return fds[IN_W] < 0 ? -1 : 0;
}

static int prepare_parent_ends(const rcn_spawn_opts *opts, int *fds) {
  if (pr_set_nonblock(fds[OUT_R]) != 0) return -1;
  if (fds[ERR_R] >= 0 && pr_set_nonblock(fds[ERR_R]) != 0) return -1;
  /* The pty's second descriptor shares the master's flags, and a terminal never raises SIGPIPE. */
  if (opts->use_pty || fds[IN_W] < 0) return 0;
  if (pr_set_nonblock(fds[IN_W]) != 0) return -1;
#ifdef F_SETNOSIGPIPE
  if (fcntl(fds[IN_W], F_SETNOSIGPIPE, 1) != 0) return -1;
#endif
  return 0;
}

static int open_all(const rcn_spawn_opts *opts, int *fds) {
  if (opts->stdin_mode == RCN_STDIN_NULL) {
    fds[NULL_IN] = open("/dev/null", O_RDONLY | O_CLOEXEC);
    if (fds[NULL_IN] < 0) return -1;
  }
  if ((opts->use_pty ? open_pty(opts, fds) : open_pipes(opts, fds)) != 0) return -1;
  if (pr_pipe(&fds[STATUS_R], &fds[STATUS_W]) != 0) return -1;
#ifdef PR_KQUEUE
  if (pr_pipe(&fds[GO_R], &fds[GO_W]) != 0) return -1;
  /* If the child is killed before it is released, the release must be an error, not a SIGPIPE. */
  if (fcntl(fds[GO_W], F_SETNOSIGPIPE, 1) != 0 || pr_set_nonblock(fds[STATUS_R]) != 0) return -1;
#endif
  for (int i = 0; i < CHILD_SIDE; i++) {
    if (lift(&fds[i]) != 0) return -1;
  }
  return prepare_parent_ends(opts, fds);
}

static void plan_wire(child_plan *plan, const rcn_spawn_opts *opts, const int *fds) {
  plan->tty = fds[SLAVE];
  plan->out = opts->use_pty ? fds[SLAVE] : fds[OUT_W];
  plan->err = opts->use_pty ? fds[SLAVE] : opts->merge_stderr ? fds[OUT_W] : fds[ERR_W];
  if (opts->stdin_mode == RCN_STDIN_NULL) {
    plan->in = fds[NULL_IN];
  } else {
    plan->in = opts->use_pty ? fds[SLAVE] : fds[IN_R];
  }
  plan->status = fds[STATUS_W];
  plan->go = fds[GO_R];
}

/* ------------------------------------------------------------------------------------------------
 * In the parent, once the child exists: did exec happen?
 * ---------------------------------------------------------------------------------------------- */

/* Read what the child reported. Returns 1 with *err set when it reported a failure, 0 at end of
 * file (the pipe was closed by a successful exec), -1 when there is nothing to read yet. */
static int read_report(int fd, int *err) {
  int32_t code = 0;
  ssize_t got;
  do {
    got = read(fd, &code, sizeof code);
  } while (got < 0 && errno == EINTR);
  if (got == 0) return 0;
  if (got < 0) {
    if (errno == EAGAIN || errno == EWOULDBLOCK) return -1;
    code = errno;
  } else if (got != (ssize_t)sizeof code || code == 0) {
    code = EIO;
  }
  *err = code;
  return 1;
}

#ifdef PR_KQUEUE
/* Returns 0 once the child runs the new image, or the errno of what stopped it.
 *
 * End of file on the status pipe is the usual proof of exec, but macOS cannot create a pipe that
 * is close-on-exec from birth. If another thread forks in that gap, its child holds our write end
 * and end of file would only come when that stranger exits. So the wait also accepts the kernel's
 * own word, NOTE_EXEC. For that word not to be missed the watch must exist before the child can
 * reach exec, which is why the child sits on the go pipe until the watch is in place. */
static int await_exec(pr_mux *mux, int *fds, pid_t pid, bool *exit_seen) {
  if (pr_mux_watch_child(mux, pid) != 0 || pr_mux_watch_fd(mux, fds[STATUS_R], PR_READY_STATUS) != 0) {
    return errno;
  }
  ssize_t sent;
  do {
    sent = write(fds[GO_W], "g", 1);
  } while (sent < 0 && errno == EINTR);
  if (sent != 1) return sent < 0 ? errno : EIO;
  for (;;) {
    int ready = pr_mux_wait(mux, -1);
    if (ready < 0) return errno;
    if (ready & PR_READY_EXIT) *exit_seen = true;
    int err = 0;
    int report = read_report(fds[STATUS_R], &err);
    if (report >= 0) return err;
    /* Nothing in the pipe. An exit without a report is a child that ran and finished already, or
     * was killed first; either way the pump has an exit to deliver, not spawn an error. */
    if (ready & (PR_READY_EXEC | PR_READY_EXIT)) return 0;
  }
}
#else
/* Returns 0 once the child runs the new image, or the errno of what stopped it. On Linux pipe2
 * made the status pipe close-on-exec atomically, so nobody else can be holding its write end and
 * end of file means exactly "exec happened". */
static int await_exec(pr_mux *mux, int *fds, pid_t pid, bool *exit_seen) {
  (void)exit_seen;
  int err = 0;
  if (read_report(fds[STATUS_R], &err) != 0) return err != 0 ? err : EIO;
  return pr_mux_watch_child(mux, pid) != 0 ? errno : 0;
}
#endif

/* The child never became the program. It is ours alone and has no descendants yet. */
static void discard_child(pid_t pid) {
  int status;
  (void)kill(pid, SIGKILL);
  while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {
  }
}

#ifdef PR_BORROW_MEMORY
/* Enough for the child's few frames and for the dynamic linker, should one of the child's calls be
 * the first to that function. Below it lies a page that may not be touched. */
#define CHILD_STACK ((size_t)64 * 1024)
#define CHILD_STACK_GUARD ((size_t)64 * 1024) /* a multiple of any page size in use */

static int borrowed_main(void *plan) {
  child_main((const child_plan *)plan);
}

/* Run child_main in a new process that uses the host's memory until it calls exec or exits.
 *
 * What makes that safe: CLONE_VFORK suspends this thread for as long as the memory is shared, so
 * nothing the child reads (the plan, the caller's argv and envp) can change or be freed under it.
 * The child has a stack of its own, so it cannot overwrite this thread's frames. Descriptors, the
 * working directory and signal dispositions are not shared: what the child closes, enters or
 * resets stays its own. Signals are blocked, so no handler of the host can run in the child. The
 * host's other threads keep running, and none of them can wait for the child, which takes no lock.
 * The child sets errno, which is this thread's; it is only read here when no child was made. */
static pid_t borrow_memory(child_plan *plan) {
  size_t size = CHILD_STACK_GUARD + CHILD_STACK;
  char *stack = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_STACK, -1, 0);
  if (stack == MAP_FAILED) return -1;
  pid_t pid = -1;
  if (mprotect(stack, CHILD_STACK_GUARD, PROT_NONE) == 0) {
    pid = clone(borrowed_main, stack + size, CLONE_VM | CLONE_VFORK | SIGCHLD, plan);
  }
  int saved = errno;
  munmap(stack, size);
  errno = saved;
  return pid;
}
#endif

static pid_t new_child(child_plan *plan) {
#ifdef PR_BORROW_MEMORY
  return borrow_memory(plan);
#else
  pid_t pid = fork();
  if (pid == 0) child_main(plan);
  return pid;
#endif
}

static rcn_status start(child_plan *plan, int *fds, pr_mux *mux, pr_child *child) {
  /* A handler of the host must not run in the child, where it would act on the host's own pipes
   * and state. Everything stays blocked there until the dispositions are back to default. */
  sigset_t everything, before;
  sigfillset(&everything);
  pthread_sigmask(SIG_SETMASK, &everything, &before);
  pid_t pid = new_child(plan);
  int start_errno = errno;
  pthread_sigmask(SIG_SETMASK, &before, NULL);
  if (pid < 0) return rcn_fail_sys(start_errno);
  /* Our copy of the status pipe's write end has to go before its end of file can mean anything. */
  close_some(fds, 0, CHILD_SIDE);
  bool exit_seen = false;
  int err = await_exec(mux, fds, pid, &exit_seen);
  if (err != 0) {
    discard_child(pid);
    return rcn_fail_sys(err);
  }
  child->pid = pid;
  child->exit_seen = exit_seen;
  return RCN_OK;
}

rcn_status pr_launch(const rcn_spawn_opts *opts, pr_mux *mux, pr_child *child) {
  int fds[FD_COUNT];
  for (int i = 0; i < FD_COUNT; i++) fds[i] = -1;
  child_plan plan;
  rcn_status st = plan_build(&plan, opts);
  if (st == RCN_OK && open_all(opts, fds) != 0) st = rcn_fail_sys(errno);
  if (st == RCN_OK) {
    plan_wire(&plan, opts, fds);
    st = start(&plan, fds, mux, child);
  }
  if (st == RCN_OK) {
    child->out_fd = fds[OUT_R];
    child->err_fd = fds[ERR_R];
    child->in_fd = fds[IN_W];
    fds[OUT_R] = fds[ERR_R] = fds[IN_W] = -1;
  }
  close_some(fds, 0, FD_COUNT);
  plan_free(&plan);
  return st;
}
