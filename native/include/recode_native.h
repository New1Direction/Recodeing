/*
 * recode_native.h - the C native layer of Recodeing.
 *
 * C11, POSIX. Builds on macOS and Linux with no dependencies beyond libc.
 * Modules:
 *
 *   proc   run a child process: pipes or a pty, a process group of its own, wall-clock timeout,
 *          TERM-then-KILL of the whole group, output caps that keep the head and the tail.
 *   jail   the booth: confine a command's writes and network using what the OS provides
 *          (Seatbelt on macOS, Landlock + seccomp on Linux). Applied in a single-threaded
 *          launcher process, never between fork and exec of a threaded parent.
 *   tape   korg-ledger@v1: canonical JSON, SHA-256, HMAC-SHA256, chain and DAG verification.
 *          A from-scratch implementation that must reproduce the frozen conformance vectors.
 *   files  inspect filesystem metadata needed to avoid unsafe replacements.
 *   watch  wait until one file was written to, without looking at it again and again.
 *   memory how much memory there is, and how tight it is.
 *   clone  make a copy of a folder that shares its data with the original.
 *
 * ABI rules
 *   - Every function returns rcn_status unless documented otherwise. 0 is success, negative is failure.
 *   - Handles are opaque. Structs passed in start with struct_size so fields can be added later;
 *     set it to sizeof(the struct). Fields beyond the caller's struct_size are treated as zero.
 *   - Strings are NUL-terminated UTF-8 unless a length is given. Paths are bytes.
 *   - Buffers returned in rcn_buf are owned by the caller and released with rcn_buf_free.
 *   - No function calls exit(), abort() or longjmp, and none prints, except rcn_jail_main.
 *   - No global state except a thread-local last-errno.
 *   - Thread safety is stated per function. Anything not stated is "one thread at a time per handle".
 */
#ifndef RECODE_NATIVE_H
#define RECODE_NATIVE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RCN_ABI_VERSION 1u

typedef int32_t rcn_status;
#define RCN_OK 0
#define RCN_E_INVAL (-1)       /* a NULL or malformed argument */
#define RCN_E_NOMEM (-2)
#define RCN_E_SYS (-3)         /* a system call failed; see rcn_last_errno() */
#define RCN_E_UNSUPPORTED (-4) /* this OS or kernel cannot do it */
#define RCN_E_TIMEOUT (-5)
#define RCN_E_CLOSED (-6)      /* the stream or process is gone */
#define RCN_E_PARSE (-7)       /* input is not valid JSON */
#define RCN_E_RANGE (-8)       /* a number is outside the ledger's integer domain */
#define RCN_E_STATE (-9)       /* called at the wrong time (for example, exit info before exit) */

/* Returns RCN_ABI_VERSION of the compiled library. */
uint32_t rcn_abi_version(void);

/* errno captured by the most recent failing call on this thread. 0 if none. */
int32_t rcn_last_errno(void);

/* A short static English description of a status code. Never NULL. */
const char *rcn_status_str(rcn_status status);

/* A growable byte buffer handed to the caller. ptr is NUL-terminated at ptr[len] for convenience;
 * len does not count that terminator. A zeroed rcn_buf is a valid empty buffer. */
typedef struct rcn_buf {
  uint8_t *ptr;
  size_t len;
  size_t cap;
} rcn_buf;

/* Release a buffer and zero the struct. Safe on a zeroed struct. */
void rcn_buf_free(rcn_buf *buf);

/* For an open regular file, report whether any extended-attribute names are visible to the
 * calling process (excluding kernel-managed macOS `com.apple.provenance` tags). Does not change
 * the file offset or take ownership of fd. Returns RCN_E_SYS on inspection failure and
 * RCN_E_UNSUPPORTED on platforms without this implementation. Attributes hidden by filesystem
 * permissions may not be reported. Thread-safe. */
rcn_status rcn_file_has_xattrs(int32_t fd, int32_t *out);

/* For an open regular file, report whether any extended or POSIX access-control lists (ACLs) are
 * present and visible to the calling process. Does not change the file offset or take ownership of
 * fd. Returns RCN_E_INVAL on invalid arguments or non-regular descriptors, RCN_E_SYS on inspection
 * failure, and RCN_E_UNSUPPORTED on platforms without this implementation. Thread-safe. */
rcn_status rcn_file_has_acls(int32_t fd, int32_t *out);

/* Open a directory without following a symlink in its final component. The path must be nonempty,
 * at most 4096 bytes, and have no trailing slash except for the root path "/". The returned
 * descriptor is close-on-exec and owned by the caller; on failure *out_fd is -1. Opening may still
 * block on the filesystem, and ancestor symlinks or mount points are not prohibited. Thread-safe. */
rcn_status rcn_open_directory(const char *path, int32_t *out_fd);

/* Open one regular, singly-linked file beneath an already-open directory descriptor. `relative`
 * must be a nonempty relative path of at most 32 ordinary components, with no empty, "." or ".."
 * components; its total length is at most 4096 bytes and each component at most 255 bytes.
 * Directory components and the final file are opened without following symlinks. The operation
 * never blocks waiting for a FIFO. On success *out_fd is a new close-on-exec descriptor owned by
 * the caller; on failure it is -1. The borrowed root descriptor is never closed or repositioned.
 * It must refer to a directory. This pins traversal to that opened directory, not to a path that
 * might later be replaced. It is not a sandbox against a process that can modify an already-open
 * regular file, use mount points or alter mounts, or replace a special file during the final open.
 * Thread-safe. */
rcn_status rcn_open_regular_beneath(int32_t root_fd, const char *relative, int32_t *out_fd);

/* Open one direct child directory relative to a borrowed directory descriptor, without following
 * a symlink. `name` must be one nonempty component of at most 255 bytes, excluding "." and "..".
 * On success *out_fd is a new close-on-exec descriptor owned by the caller; on failure it is -1.
 * The parent is not closed or repositioned. Directory renames, mount points and changes to an
 * already-open directory are not prevented. Filesystem I/O may block. Thread-safe. */
rcn_status rcn_open_child_directory(int32_t parent_fd, const char *name, int32_t *out_fd);

/* List one open directory without following entry symlinks. Each record in the returned buffer
 * is a one-byte type ('d' directory, 'f' singly-linked regular file, 'h' other regular file,
 * 'l' symlink, 'o' other, 'u' unknown),
 * followed by the filename bytes and a NUL. Dot entries are omitted; order is unspecified.
 * `max_entries` must be 1..4096 and `max_bytes` 1..1048576. Exceeding either returns
 * RCN_E_RANGE with an empty output, never a partial list. Entry types can become stale immediately.
 * `out` must be zeroed on entry; the caller frees a successful buffer with rcn_buf_free. The
 * borrowed directory is not closed or repositioned. Filesystem I/O may block. Thread-safe. */
rcn_status rcn_list_directory(int32_t dir_fd, uint32_t max_entries, size_t max_bytes, rcn_buf *out);

/* Like rcn_list_directory, but returns up to max_entries and sets *truncated to 1 if another
 * entry was observed. A byte limit or other error returns an empty buffer and *truncated = 0.
 * The returned prefix has unspecified order and is not an atomic snapshot. `truncated` and `out`
 * must be non-NULL; the caller frees a successful buffer with rcn_buf_free. Links are not counted:
 * 'f' is any regular file, unless the filesystem gives no types and the file had to be inspected,
 * when one with other links can be 'h'. Thread-safe. */
rcn_status rcn_list_directory_prefix(int32_t dir_fd, uint32_t max_entries, size_t max_bytes,
                                     rcn_buf *out, int32_t *truncated);

/* ============================================================================================
 * proc
 * ========================================================================================== */

typedef struct rcn_proc rcn_proc;

#define RCN_STDIN_NULL 0 /* child reads /dev/null */
#define RCN_STDIN_PIPE 1 /* parent may write with rcn_proc_write */

typedef struct rcn_spawn_opts {
  uint32_t struct_size;
  const char *const *argv; /* NULL-terminated. argv[0] is looked up on PATH (from envp). Required. */
  const char *const *envp; /* NULL-terminated "KEY=VALUE". Required: the caller decides the environment. */
  const char *cwd;         /* NULL = inherit. Must exist. */
  int32_t stdin_mode;      /* RCN_STDIN_* */
  int32_t use_pty;         /* 1 = run on a pseudo-terminal (stdout and stderr are one stream) */
  uint16_t pty_rows;       /* 0 = 24 */
  uint16_t pty_cols;       /* 0 = 80 */
  int32_t merge_stderr;    /* pipes only: 1 = stderr is delivered in the stdout stream, in order */
  uint64_t timeout_ms;     /* wall clock, monotonic; 0 = none */
  uint64_t kill_grace_ms;  /* TERM to KILL delay; 0 = 2000 */
  uint64_t cap_head;       /* bytes retained from the start of each stream; 0 = 16384 */
  uint64_t cap_tail;       /* bytes retained from the end of each stream; 0 = 49152 */
} rcn_spawn_opts;

/* Start a child. The child is the leader of a new session and process group, has no controlling
 * terminal unless use_pty is set, has default signal dispositions and an empty signal mask, and
 * inherits no file descriptors other than 0, 1 and 2.
 * On failure *out is NULL. A program that cannot be found or executed is reported either as
 * RCN_E_SYS here (errno ENOENT/EACCES) or, on systems that only learn it after fork, as a normal
 * exit with spawn_errno set in rcn_exit_info. Thread-safe. */
rcn_status rcn_proc_spawn(const rcn_spawn_opts *opts, rcn_proc **out);

/* Process id of the child. Also its process group id. */
int64_t rcn_proc_pid(const rcn_proc *proc);

#define RCN_EV_NONE 0   /* nothing happened within max_wait_ms */
#define RCN_EV_STDOUT 1 /* len bytes of stdout (or pty output) were copied into buf */
#define RCN_EV_STDERR 2 /* len bytes of stderr were copied into buf */
#define RCN_EV_EXIT 3   /* the child was reaped and its output is drained; no more events follow */

typedef struct rcn_pump_event {
  int32_t kind; /* RCN_EV_* */
  size_t len;
} rcn_pump_event;

/* Wait up to max_wait_ms (negative = forever, 0 = poll) for the next event and report it.
 * Output is copied into buf (at most cap bytes per call) and is also retained internally in the
 * head/tail buffers. The pump enforces the timeout and the TERM-to-KILL escalation, so it must be
 * called repeatedly until RCN_EV_EXIT. If grandchildren keep the pipes open after the child
 * itself has exited, the pump stops waiting for them after a short drain window (250 ms).
 * One thread at a time per handle; the functions below marked "any thread" may run concurrently. */
rcn_status rcn_proc_pump(rcn_proc *proc, int32_t max_wait_ms, uint8_t *buf, size_t cap, rcn_pump_event *event);

/* For a host with an event loop of its own: a descriptor that becomes readable when the pump has
 * something to do, and how long the host may sleep before the pump has to run its own timers.
 * *fd is owned by the handle; do not read or close it. It stays the same for the life of the
 * handle. *timeout_ms is -1 when no timer is pending, and 0 when the pump should run now. Call the
 * pump with max_wait_ms 0 until it reports RCN_EV_NONE, then ask again, because each pump can change
 * the answer. A wake-up may find nothing to do. Belongs to the pumping thread. Returns
 * RCN_E_UNSUPPORTED on a system with neither kqueue nor epoll. */
rcn_status rcn_proc_wait_fd(rcn_proc *proc, int32_t *fd, int64_t *timeout_ms);

/* Write to the child's stdin (RCN_STDIN_PIPE or pty). *written may be short. RCN_E_CLOSED once the
 * child has closed its end; never raises SIGPIPE in the caller. Any thread. */
rcn_status rcn_proc_write(rcn_proc *proc, const uint8_t *data, size_t len, size_t *written);

/* Close the child's stdin so it sees end of file. Any thread. Idempotent. */
rcn_status rcn_proc_close_stdin(rcn_proc *proc);

/* Resize the pty. RCN_E_STATE when the child is not on a pty. Any thread. */
rcn_status rcn_proc_resize(rcn_proc *proc, uint16_t rows, uint16_t cols);

/* Send a signal to the whole process group. RCN_E_CLOSED when the group is already gone. Any thread. */
rcn_status rcn_proc_signal(rcn_proc *proc, int32_t signo);

/* Ask for the child to be stopped: TERM to the group now, KILL after kill_grace_ms if anything is
 * still alive. Returns at once; keep pumping until RCN_EV_EXIT. Marks the exit as cancelled.
 * Any thread. Idempotent. */
rcn_status rcn_proc_terminate(rcn_proc *proc);

typedef struct rcn_exit_info {
  int32_t exited;      /* 1 = ended by calling exit; exit_code is valid */
  int32_t exit_code;
  int32_t signaled;    /* 1 = killed by a signal; term_signal is valid */
  int32_t term_signal;
  int32_t timed_out;   /* 1 = the timeout fired */
  int32_t cancelled;   /* 1 = rcn_proc_terminate was called */
  int32_t spawn_errno; /* non-zero = the program could not be executed */
  int32_t reserved;
  uint64_t wall_ms;
  uint64_t stdout_bytes; /* total produced, including bytes not retained */
  uint64_t stderr_bytes;
  uint64_t stdout_dropped; /* bytes produced but not retained (the middle that was cut) */
  uint64_t stderr_dropped;
  uint64_t cpu_us;     /* processor time, user and system, in microseconds; valid when has_usage is 1 */
  uint64_t peak_bytes; /* the most memory in use at a time (resident); valid when has_peak is 1 */
  int32_t has_usage;   /* 1 = the system said what was used when the child was collected */
  int32_t has_peak;    /* 1 = and its peak is the command's own */
} rcn_exit_info;

/* Valid after RCN_EV_EXIT; RCN_E_STATE before.
 *
 * What was used is that of the child and of every descendant whose parent waited for it, such as what a shell
 * runs in the foreground. A process nobody waited for is not in it, such as one left running in the background.
 * cpu_us is the sum over them, so it can be more than wall_ms. peak_bytes is that of the largest single process
 * and not the sum of those that ran together.
 *
 * has_usage is 0 when the status was not observed either: the host ignores SIGCHLD, or collected the child itself.
 * has_peak is 0 then too, and on Linux also when the command's peak is not above the host's own. A program begins
 * there with the peak of the one that started it, so a lower one of its own is never told. A number that is not valid
 * is 0, and means unknown. */
rcn_status rcn_proc_exit_info(const rcn_proc *proc, rcn_exit_info *out);

/* The retained output of one stream (RCN_EV_STDOUT or RCN_EV_STDERR): the head, then if anything
 * was dropped the line "\n[... N bytes truncated ...]\n", then the tail. Cut points fall on UTF-8
 * character boundaries. May be called at any time; the buffer is a snapshot. */
rcn_status rcn_proc_retained(const rcn_proc *proc, int32_t stream, rcn_buf *out);

/* Kill the group if anything is still alive (KILL, no grace), reap, close everything, free.
 * NULL is allowed. */
void rcn_proc_free(rcn_proc *proc);

/* ============================================================================================
 * jail (the booth)
 * ========================================================================================== */

#define RCN_JAIL_READ_ONLY 1       /* the command may write nowhere except /dev/null and its temp dir */
#define RCN_JAIL_WORKSPACE_WRITE 2 /* the command may write under writable_roots and its temp dir */

#define RCN_NET_DENY 0
#define RCN_NET_LOOPBACK 1
#define RCN_NET_ALLOW 2

typedef struct rcn_jail_opts {
  uint32_t struct_size;
  int32_t mode;                       /* RCN_JAIL_* */
  int32_t network;                    /* RCN_NET_* */
  const char *const *writable_roots;  /* NULL-terminated absolute paths; may be NULL */
  const char *const *protected_paths; /* NULL-terminated absolute paths inside a writable root that
                                         stay read-only (for example <root>/.git/hooks); may be NULL */
  const char *const *unreadable_paths; /* NULL-terminated absolute paths the command may not read,
                                          such as credential stores; each is also kept from being
                                          changed, moved or created. A path may not exist yet. Only
                                          when rcn_jail_caps.hide_reads is 1; may be NULL */
  const char *git_guard_root;          /* the project, or NULL. When set, in every place the
                                          command may write (roots and temp folders) it may not
                                          make or change anything named `.git`, nor `config`,
                                          `config.worktree`, `commondir`, `hooks` and `modules`
                                          in a folder of that name: what git runs or follows
                                          later. It may remove them. Only where a protected path
                                          can be kept (macOS); refused elsewhere */
  const char *project_root;            /* the project, or NULL: a writable root that the caller resolved when
                                          its work began. A symlink on the way to it took the place of a
                                          directory since then, and gives RCN_E_INVAL. Only one in "/" is
                                          followed, where just the system makes any */
  const char *home_root;               /* the person's home folder, or NULL. When a writable root is this folder or
                                          holds it, the command may not make, change or move an entry directly in
                                          it whose name starts with a dot, nor what is below such an entry: the
                                          settings of the person's programs, and what new shells run. A writable
                                          root or temp folder that lies in the home folder stays writable. On Linux
                                          a command can then add nothing directly in the home folder, only change
                                          what is there and in its folders. It must exist */
  const char *const *home_kept;        /* NULL-terminated absolute paths in the home folder that are kept in the same
                                          way, for example ~/Library. The last name is not followed when it is a
                                          link, and may not exist yet. Used only with home_root; may be NULL */
  const uint16_t *refused_ports;       /* ports, the list ended by a 0, that the command may not connect to
                                          although its network is on: where a server listens that it must
                                          not reach. They are refused at every address, so on other machines
                                          too. Only when rcn_jail_caps.net_refuse is 1; may be NULL */
  const char *const *refused_sockets;  /* NULL-terminated absolute paths of Unix sockets the command may not
                                          connect to, nor move or change. One may not exist yet. Only when
                                          rcn_jail_caps.net_refuse is 1; may be NULL */
} rcn_jail_opts;

typedef struct rcn_jail_caps {
  int32_t fs_confine;    /* 1 = writes can be confined */
  int32_t net_deny;      /* 1 = network can be turned off */
  int32_t net_loopback;  /* 1 = network can be limited to this machine */
  int32_t hide_reads;    /* 1 = reads of chosen paths can be refused (unreadable_paths) */
  int32_t net_refuse;    /* 1 = chosen servers can be refused (refused_ports, refused_sockets) */
  char mechanism[64];    /* "seatbelt", "landlock+seccomp", "seccomp", "none", ... */
  char detail[192];      /* one line for `recode doctor`, for example "Landlock ABI 5, seccomp yes" */
} rcn_jail_caps;

/* Report what this machine can enforce. Probes the kernel; cheap; thread-safe. */
rcn_status rcn_jail_probe(rcn_jail_caps *out);

/* Build the argv that runs `argv` inside a jail, using `self_exe` (the path of the recode binary)
 * as launcher:   self_exe  __jail  <encoded options>  --  argv...
 * The option encoding is private to this library. Paths are made absolute and resolved through
 * symlinks first. A symlink that lies where the command may write leads to no writable root: an
 * earlier command could have made it, so the launcher then refuses to run anything.
 * RCN_E_UNSUPPORTED when the request cannot be enforced here (for example
 * RCN_NET_LOOPBACK on a kernel that cannot do it); the caller decides whether to refuse or to run
 * unconfined. The result is released with rcn_argv_free. Thread-safe. */
rcn_status rcn_jail_wrap(const char *self_exe, const rcn_jail_opts *opts, const char *const *argv,
                         char ***out_argv);

/* Release an argv returned by rcn_jail_wrap. NULL is allowed. */
void rcn_argv_free(char **argv);

/* The launcher. The host binary must call this as the first thing in main(), before it starts any
 * thread, when argv[1] is "__jail". It parses the encoded options, applies the jail to itself and
 * execs the command. It returns only on failure, after printing one line to stderr, and the caller
 * must exit with the returned code: 126 = the jail could not be applied, 127 = the command could
 * not be executed. It never runs the command unconfined. */
int rcn_jail_main(int argc, char **argv);

/* Find the programs of this user that run in a jail for `root`, the first of its writable roots, and
 * send each of them `signo`, or nothing when that is 0. What a jailed command starts is in its jail as
 * well, also in a session of its own and after the command has ended, and it cannot leave it. *found is how
 * many there are, the caller not counted; one that has ended but was not collected is none. `root` must
 * exist. RCN_E_UNSUPPORTED where nothing says in which jail a program is.
 *
 * A jail is known by a mark made from the path of `root`, which no other program has; one that an older
 * version of this library made has none. On Linux the mark is a limit that the launcher sets (RLIMIT_LOCKS,
 * which the kernel does not use), and a program that lowers its own is not found; nor is one whose launcher
 * had a lower limit already. Thread-safe. */
rcn_status rcn_jail_signal(const char *root, int32_t signo, uint32_t *found);

/* ============================================================================================
 * tape (korg-ledger@v1)
 * ========================================================================================== */

/* SHA-256 of data. out receives 32 bytes. */
void rcn_sha256(const uint8_t *data, size_t len, uint8_t out[32]);

/* HMAC-SHA256 (RFC 2104). out receives 32 bytes. */
void rcn_hmac_sha256(const uint8_t *key, size_t key_len, const uint8_t *data, size_t len, uint8_t out[32]);

/* Lowercase hex of n bytes. out receives 2n characters and a NUL. */
void rcn_hex(const uint8_t *bytes, size_t n, char *out);

/* Canonicalize one JSON value (korg-ledger@v1 section 2): object keys sorted ascending by Unicode
 * code point, separators "," and ":", no other whitespace, every non-ASCII character written as
 * \uXXXX with lowercase hex (surrogate pairs above U+FFFF), short escapes only for \" \\ \n \r \t
 * \b \f, other control characters as \u00XX. Numbers must be integers within +-(2^53 - 1); a
 * float with a zero fraction (2.0) is written as the integer; anything else is RCN_E_RANGE.
 * Duplicate keys, invalid UTF-8, lone surrogates and trailing garbage are RCN_E_PARSE.
 * out receives the canonical bytes (pure ASCII). */
rcn_status rcn_tape_canonicalize(const char *json, size_t len, rcn_buf *out);

/* The entry hash of one event object (section 3): canonicalize the event without its
 * "entry_hash" and "event_sig" members ("prev_hash" stays in), then SHA-256, or HMAC-SHA256 when
 * key is not NULL. out_hex receives 64 lowercase hex characters and a NUL. */
rcn_status rcn_tape_entry_hash(const char *event_json, size_t len, const uint8_t *key, size_t key_len,
                               char out_hex[65]);

/* Verify a journal: one JSON object per line (blank lines ignored). errors receives zero or more
 * lines, each exactly one of the spec's strings:
 *   "seq {sid}: missing entry_hash (event is not chained)"
 *   "seq {sid}: prev_hash breaks the chain (an event was inserted, deleted, or reordered)"
 *   "seq {sid}: entry_hash mismatch (content was tampered)"
 *   "seq {sid}: integer out of safe range (|n| > 2^53-1): {n}"
 * where {sid} is the event's seq_id, or "?" when it has none. The first event's prev_hash must be
 * 64 zeros. tip_hex (may be NULL) receives the last event's entry_hash, or 64 zeros for an empty
 * journal. event_count (may be NULL) receives the number of events read.
 * Returns RCN_OK whenever the journal could be read, even if errors is non-empty; RCN_E_PARSE when
 * a line is not a JSON object. */
rcn_status rcn_tape_verify_chain(const char *jsonl, size_t len, const uint8_t *key, size_t key_len,
                                 rcn_buf *errors, char tip_hex[65], uint64_t *event_count);

/* Verify the causal links of a journal (section 9.4). The parent of an event is its top-level
 * "triggered_by", or "metadata"."triggered_by" in the nested shape. errors receives zero or more
 * lines, each exactly one of:
 *   "duplicate seq_id present"                       (at most once, and first)
 *   "seq S: triggered_by is not an integer"
 *   "seq S: conflicting triggered_by (top-level A vs metadata B)"
 *   "seq S: triggered_by T does not exist"
 *   "seq S: triggered_by T is not strictly earlier"
 *   "seq ?: triggered_by T cannot be ordered (seq_id is not an integer)"
 * in journal order. */
rcn_status rcn_tape_verify_dag(const char *jsonl, size_t len, rcn_buf *errors);

/* ============================================================================================
 * watch
 * ========================================================================================== */

typedef struct rcn_watch rcn_watch;

/* Watch one regular file. What happens to it after this call returned is kept until a wait reports it, however long
 * that takes. So read the file after this call and again after each report, and nothing is missed.
 *
 * A link in the last part of the path is not followed. It gives RCN_E_INVAL, as does a directory or anything else that
 * is not a regular file, and none of them is opened. A file that is not there gives RCN_E_SYS (errno ENOENT). On
 * failure *out is NULL. The descriptors are close-on-exec. RCN_E_UNSUPPORTED on a system with neither kqueue nor
 * inotify. Thread-safe.
 *
 * Only this file is watched, and only what this machine does to it. Not reported are a rename of a directory above it,
 * what another machine does on a network file system, and writes through a memory mapping: on macOS until they
 * are written back, on Linux ever. On Linux each watch takes one of the user's inotify instances, often 128 in all. */
rcn_status rcn_watch_open(const char *path, rcn_watch **out);

#define RCN_WATCH_TIMEOUT 0 /* nothing happened within timeout_ms */
#define RCN_WATCH_CHANGED 1 /* it was written to, made longer or shorter, or its modification time was set */
#define RCN_WATCH_GONE 2    /* it was deleted, renamed or replaced: open a new watch */
#define RCN_WATCH_WOKEN 3   /* rcn_watch_wake was called */

/* Wait until something has happened since the last wait, or since the watch was opened. *what receives one of
 * RCN_WATCH_*. After timeout_ms (0 = only look) that is RCN_WATCH_TIMEOUT. A signal does not end the wait.
 *
 * Any number of changes is one report, and so is any number of wakes. When several things happened, each has a call of
 * its own: a wake first, then a change, then that the file is gone. The last is final: from then on nothing else but
 * wakes is reported, and no call waits. A file with several names is gone as soon as it loses one of them, because
 * the system does not say which. On Linux it is not noticed when a file got a second name and lost the first between
 * two waits. One thread at a time per handle. */
rcn_status rcn_watch_wait(rcn_watch *watch, uint32_t timeout_ms, int32_t *what);

/* Make the wait that is under way return at once, or else the next one. Any thread, also during a wait. */
rcn_status rcn_watch_wake(rcn_watch *watch);

/* Stop watching and free the handle, which nobody may be using any more. NULL is allowed. */
void rcn_watch_free(rcn_watch *watch);

/* ============================================================================================
 * memory
 * ========================================================================================== */

#define RCN_PRESSURE_UNKNOWN 0 /* the system does not say */
#define RCN_PRESSURE_NORMAL 1
#define RCN_PRESSURE_WARNING 2
#define RCN_PRESSURE_CRITICAL 3

typedef struct rcn_memory_info {
  uint64_t total_bytes;
  uint64_t available_bytes; /* what could still be had, at most total_bytes; valid when has_available is 1 */
  int32_t has_available;
  int32_t pressure; /* RCN_PRESSURE_* */
} rcn_memory_info;

/* How much memory there is, how much of it could still be had, and how tight it is, all at this moment.
 *
 * macOS: available_bytes is an estimate: all pages that are free, were not used lately, or may be thrown away. Some of
 * those not used lately must be compressed first, and one that may also be thrown away counts twice, so it is
 * more likely too high than too low. The pressure is the level that the system tells programs.
 *
 * Linux: available_bytes is the kernel's estimate, MemAvailable. The pressure is critical when all tasks at once
 * waited for memory for more than 10 % of the last ten seconds, and a warning when some did. Where the kernel does
 * not measure that, it is critical with less than 5 % of the total available, and a warning with less than 10 %.
 *
 * A control group that the process is in (cgroup v2, at /sys/fs/cgroup) can allow less than the machine has. Then its
 * limit is the total, available_bytes is what is left of it, with the file cache that the group is not using, and the
 * pressure is that inside the group.
 *
 * RCN_E_SYS or RCN_E_UNSUPPORTED when the system does not even say how much there is. *out is all zero then.
 * Thread-safe. */
rcn_status rcn_memory(rcn_memory_info *out);

/* ============================================================================================
 * clone
 * ========================================================================================== */

/* The way to begin with. When one does not work for a folder, the next is taken. */
#define RCN_CLONE_WHOLE 0 /* all of it with one system call, which only APFS has. This is the one to ask for */
#define RCN_CLONE_FILES 1 /* file by file. This one and the next are for tests */
#define RCN_CLONE_BYTES 2 /* file by file, and nothing is shared */

typedef struct rcn_clone_info {
  uint64_t entries;      /* files, folders and links, however deep, as they were counted beforehand */
  uint64_t left_out;     /* sockets, pipes and devices, which the copy does not have */
  uint64_t copied_bytes; /* what was really copied, because it could not be shared */
  int32_t not_made;      /* 1 = it failed because the new folder itself could not be made */
  int32_t is_left;       /* 1 = it failed, and some of the copy could not be taken away again */
  rcn_buf place;         /* what else it failed at, as a path below from_fd. Empty for that folder itself */
} rcn_clone_info;

/* Make `name` in the folder parent_fd a copy of the folder from_fd: its files, folders and links, with their permission
 * bits and modification times. Where the file system can do that (APFS, Btrfs, XFS) a file shares its data with the
 * original, and a change in one is still not seen in the other.
 *
 * `name` is one component, as for rcn_open_child_directory. Nothing may have it yet: that gives RCN_E_SYS with errno
 * EEXIST, and not_made is 1. Both descriptors are borrowed, and neither closed nor repositioned.
 *
 * A link is copied as a link and never followed. A folder is only opened if no part of its path below from_fd or `name`
 * is one. What is mounted somewhere in the folder is copied like the rest.
 *
 * Everything is counted before anything is made. More than max_entries, with sockets and the like, give RCN_E_RANGE,
 * and out->entries is above max_entries then. More than max_bytes to copy give RCN_E_RANGE too.
 *
 * After a failure nothing of the copy is there, unless is_left is 1. A file that somebody else put into it meanwhile
 * goes with it. out->place is freed with rcn_buf_free, after a success too.
 *
 * Not kept: owners, access control lists, the setuid and setgid bits, and which names are one file. Extended attributes
 * and flags come along on macOS, and only with shared data. A locked file (uchg) is locked in the copy then.
 *
 * What changes in the folder meanwhile is in the copy or not, and a file can be caught half written. What is deleted is
 * no failure, but a folder that becomes a link is one. A path may have up to 4095 bytes below the folder. A few
 * descriptors are used at a time, however deep the folder is. Thread-safe. */
rcn_status rcn_clone_tree(int32_t from_fd, int32_t parent_fd, const char *name, uint64_t max_entries,
                          uint64_t max_bytes, int32_t way, rcn_clone_info *out);

#ifdef __cplusplus
}
#endif

#endif /* RECODE_NATIVE_H */
