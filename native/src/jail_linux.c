/*
 * The booth on Linux: Landlock confines writes, a seccomp-BPF filter turns the network off.
 *
 * Written against the kernel's documented interfaces (Documentation/userspace-api/landlock.rst,
 * include/uapi/linux/landlock.h, seccomp(2)). CI runs it on ubuntu-24.04: native/tests/test_jail.c
 * in native-tests, and real confined commands in crates/recode/tests/booth_settings.rs and
 * safe_default.rs. Kernels older than that runner's, and CPUs other than x86_64, are not tested.
 *
 * What Linux can and cannot do here:
 *   - Landlock only grants. It cannot take a path back out of a directory it has made writable,
 *     so a protected path that overlaps a writable area is refused as unsupported. What stays as it
 *     is in a home folder is left out instead: each other entry is granted by itself (grant_around),
 *     and nothing can be added beside them.
 *   - seccomp sees system call numbers and integer arguments, not socket addresses, so it can
 *     turn the network off but cannot limit it to loopback. RCN_NET_LOOPBACK is unsupported.
 *   - Before Landlock ABI 3 (Linux 6.2) truncate(2) is not confined; before ABI 2 (5.19) no file
 *     can be renamed or linked across directories inside the booth. The probe says which ABI
 *     the kernel has.
 *   - no_new_privs is required by both mechanisms, so set-user-ID programs gain nothing inside.
 */
#ifdef __linux__

#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

#include "jail_internal.h"

#include <dirent.h>
#include <fcntl.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

#include <linux/audit.h>
#include <linux/filter.h>
#include <linux/seccomp.h>

/* ---- Landlock, spelled out ---------------------------------------------------------------
 * Build hosts often carry an older <linux/landlock.h> than the kernel the binary will meet, so
 * the few definitions used are written here under names of our own. The system call numbers are
 * the same on every architecture this file supports. */

#ifndef __NR_landlock_create_ruleset
#define __NR_landlock_create_ruleset 444
#endif
#ifndef __NR_landlock_add_rule
#define __NR_landlock_add_rule 445
#endif
#ifndef __NR_landlock_restrict_self
#define __NR_landlock_restrict_self 446
#endif
#ifndef __NR_openat2 /* Linux 5.6, before Landlock */
#define __NR_openat2 437
#endif
#define LL_RESOLVE_NO_SYMLINKS 0x04

struct ll_ruleset_attr {
  uint64_t handled_access_fs;
  uint64_t handled_access_net; /* ABI 4 */
  uint64_t scoped;             /* ABI 6 */
};

struct ll_path_beneath_attr {
  uint64_t allowed_access;
  int32_t parent_fd;
} __attribute__((packed));

#define LL_CREATE_RULESET_VERSION (1u << 0)
#define LL_RULE_PATH_BENEATH 1

#define LL_FS_WRITE_FILE (1ull << 1)
#define LL_FS_REMOVE_DIR (1ull << 4)
#define LL_FS_REMOVE_FILE (1ull << 5)
#define LL_FS_MAKE_CHAR (1ull << 6)
#define LL_FS_MAKE_DIR (1ull << 7)
#define LL_FS_MAKE_REG (1ull << 8)
#define LL_FS_MAKE_SOCK (1ull << 9)
#define LL_FS_MAKE_FIFO (1ull << 10)
#define LL_FS_MAKE_BLOCK (1ull << 11)
#define LL_FS_MAKE_SYM (1ull << 12)
#define LL_FS_REFER (1ull << 13)    /* ABI 2: rename or link across directories */
#define LL_FS_TRUNCATE (1ull << 14) /* ABI 3 */
#define LL_SCOPE_SIGNAL (1ull << 1) /* ABI 6: no signals to processes outside the domain */

/* The only rights a rule on a file (not a directory) may carry; the kernel rejects the others. */
#define LL_FS_FILE_WRITES (LL_FS_WRITE_FILE | LL_FS_TRUNCATE)

static long ll_create_ruleset(const struct ll_ruleset_attr *attr, size_t size, uint32_t flags) {
  return syscall(__NR_landlock_create_ruleset, attr, size, flags);
}

static long ll_add_rule(int ruleset_fd, int rule_type, const void *rule, uint32_t flags) {
  return syscall(__NR_landlock_add_rule, ruleset_fd, rule_type, rule, flags);
}

static long ll_restrict_self(int ruleset_fd, uint32_t flags) {
  return syscall(__NR_landlock_restrict_self, ruleset_fd, flags);
}

/* The highest Landlock ABI the running kernel speaks, or a value below 1 when it has none. */
static long ll_abi(void) { return ll_create_ruleset(NULL, 0, LL_CREATE_RULESET_VERSION); }

/* Every right that changes the filesystem, limited to what this ABI knows. Read and execute
 * rights are left out of the ruleset on purpose: what a ruleset does not handle stays allowed. */
static uint64_t write_rights(long abi) {
  uint64_t rights = LL_FS_WRITE_FILE | LL_FS_REMOVE_DIR | LL_FS_REMOVE_FILE | LL_FS_MAKE_CHAR | LL_FS_MAKE_DIR |
                    LL_FS_MAKE_REG | LL_FS_MAKE_SOCK | LL_FS_MAKE_FIFO | LL_FS_MAKE_BLOCK | LL_FS_MAKE_SYM;
  if (abi >= 2) rights |= LL_FS_REFER;
  if (abi >= 3) rights |= LL_FS_TRUNCATE;
  return rights;
}

/* ---- seccomp ------------------------------------------------------------------------------ */

/* The filter reads the low half of a 64-bit argument at the argument's own offset, which is only
 * right on little-endian machines. */
#if defined(__x86_64__) && !defined(__ILP32__)
#define RCN_SECCOMP_ARCH AUDIT_ARCH_X86_64
#elif defined(__aarch64__) && defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
#define RCN_SECCOMP_ARCH AUDIT_ARCH_AARCH64
#endif

#ifndef SECCOMP_RET_KILL_PROCESS
#define SECCOMP_RET_KILL_PROCESS 0x80000000U
#endif
#ifndef SECCOMP_GET_ACTION_AVAIL
#define SECCOMP_GET_ACTION_AVAIL 2U
#endif
/* io_uring can open and connect sockets without a system call per operation, so the filter must
 * close that door as well. The numbers are the same on every architecture. */
#ifndef SYS_io_uring_setup
#define SYS_io_uring_setup 425
#endif
#ifndef SYS_io_uring_enter
#define SYS_io_uring_enter 426
#endif
#ifndef SYS_io_uring_register
#define SYS_io_uring_register 427
#endif

static int seccomp_available(void) {
#ifdef RCN_SECCOMP_ARCH
  uint32_t action = SECCOMP_RET_ERRNO;
  return syscall(SYS_seccomp, SECCOMP_GET_ACTION_AVAIL, 0, &action) == 0;
#else
  return 0; /* no filter has been written for this architecture */
#endif
}

#ifdef RCN_SECCOMP_ARCH
#define FILTER_ALLOW BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW)
#define FILTER_REFUSE BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | (EPERM & SECCOMP_RET_DATA))
/* With the call number loaded: refuse this call, otherwise fall through to the next test. */
#define FILTER_REFUSE_CALL(nr) BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, (nr), 0, 1), FILTER_REFUSE

/* No new sockets except AF_UNIX socketpairs, which only ever join two ends inside the booth.
 * With no way to make a socket there is nothing to connect, bind or send a DNS query on; the
 * address calls are refused all the same in case a socket was inherited. */
static int deny_network(char *why, size_t why_cap) {
  struct sock_filter filter[] = {
      /* A call made through another ABI (32-bit on x86-64) has different numbers: stop it. */
      BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, arch)),
      BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, RCN_SECCOMP_ARCH, 1, 0),
      BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS),
      BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, nr)),
#if defined(__x86_64__)
      /* x32 calls share the x86-64 audit architecture and are told apart by this bit. */
      BPF_JUMP(BPF_JMP | BPF_JGE | BPF_K, 0x40000000u, 0, 1),
      FILTER_REFUSE,
#endif
      FILTER_REFUSE_CALL(SYS_socket),
      FILTER_REFUSE_CALL(SYS_connect),
      FILTER_REFUSE_CALL(SYS_bind),
      FILTER_REFUSE_CALL(SYS_listen),
      FILTER_REFUSE_CALL(SYS_accept),
      FILTER_REFUSE_CALL(SYS_accept4),
      FILTER_REFUSE_CALL(SYS_io_uring_setup),
      FILTER_REFUSE_CALL(SYS_io_uring_enter),
      FILTER_REFUSE_CALL(SYS_io_uring_register),
      /* socketpair(domain, ...): allowed for AF_UNIX only. */
      BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, SYS_socketpair, 0, 3),
      BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, args[0])),
      BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, AF_UNIX, 1, 0),
      FILTER_REFUSE,
      FILTER_ALLOW,
  };
  struct sock_fprog program = {.len = (unsigned short)(sizeof filter / sizeof filter[0]), .filter = filter};
  if (syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, 0, &program) != 0) {
    snprintf(why, why_cap, "seccomp filter: %s", strerror(errno));
    return -1;
  }
  return 0;
}
#else
static int deny_network(char *why, size_t why_cap) {
  snprintf(why, why_cap, "no seccomp network filter exists for this architecture");
  return -1;
}
#endif

/* ---- the plan ----------------------------------------------------------------------------- */

/* /tmp, /dev/shm (where POSIX semaphores and shared memory live as files) and, in the launcher,
 * TMPDIR when the command's environment names another directory. rcn_jail_wrap leaves the
 * environment alone: it must be safe to call while another thread changes it. */
static int collect_temp_dirs(const rcn_jail_plan *plan, rcn_strlist *temps, int in_launcher) {
  if (rcn_jail_add_temp_dir(plan, temps, "/tmp") != 0 || rcn_jail_add_temp_dir(plan, temps, "/dev/shm") != 0) return -1;
  return in_launcher ? rcn_jail_add_temp_dir(plan, temps, getenv("TMPDIR")) : 0;
}

static int overlaps_any(const char *path, const rcn_strlist *areas) {
  for (size_t i = 0; i < areas->len; i++) {
    if (rcn_jail_path_within(path, areas->items[i]) || rcn_jail_path_within(areas->items[i], path)) return 1;
  }
  return 0;
}

/* The first protected path Landlock could not keep read-only, or NULL when there is none. A
 * protected path outside every writable area needs no rule: nothing there is writable anyway. */
static const char *unprotectable(const rcn_jail_plan *plan, const rcn_strlist *temps) {
  for (size_t i = 0; i < plan->guarded.len; i++) {
    const char *path = plan->guarded.items[i];
    if (plan->mode == RCN_JAIL_WORKSPACE_WRITE && overlaps_any(path, &plan->roots)) return path;
    if (overlaps_any(path, temps)) return path;
  }
  return NULL;
}

/* Open a path that was resolved, with no link on the way. Landlock cannot keep a directory where it
 * is, so a command that still runs could have put one there since. */
static int open_resolved(const char *path, uint64_t flags) {
  struct {
    uint64_t flags, mode, resolve;
  } how = {.flags = flags | O_CLOEXEC, .mode = 0, .resolve = LL_RESOLVE_NO_SYMLINKS};
  return (int)syscall(__NR_openat2, AT_FDCWD, path, &how, sizeof how);
}

/* Grant `rights` on the open `path` and everything beneath it. A device or temp directory this
 * machine does not have (`optional`) is skipped, which only makes the booth tighter. */
static int allow_writes(int ruleset_fd, int fd, const char *path, uint64_t rights, int optional, char *why,
                        size_t why_cap) {
  if (fd < 0) {
    if (optional && (errno == ENOENT || errno == ENOTDIR)) return 0;
    snprintf(why, why_cap, "cannot open %s: %s", path, strerror(errno));
    return -1;
  }
  struct ll_path_beneath_attr rule = {.allowed_access = rights, .parent_fd = fd};
  struct stat st;
  int rc = fstat(fd, &st);
  if (rc == 0 && !S_ISDIR(st.st_mode)) rule.allowed_access &= LL_FS_FILE_WRITES;
  if (rc == 0 && rule.allowed_access != 0) rc = (int)ll_add_rule(ruleset_fd, LL_RULE_PATH_BENEATH, &rule, 0);
  if (rc != 0) snprintf(why, why_cap, "Landlock rule for %s: %s", path, strerror(errno));
  close(fd);
  return rc == 0 ? 0 : -1;
}

/* Most entries granted one by one. Each is a rule that the kernel keeps for as long as the command runs. */
#define JAIL_MAX_ENTRIES 16384u

/* What grant_around needs at every directory it comes to. */
typedef struct around {
  int ruleset_fd;
  const rcn_jail_plan *plan;
  const char *home;
  uint64_t rights;
  unsigned entries; /* looked at so far */
  char *why;
  size_t why_cap;
} around;

/* 1 when something that stays as it is lies somewhere in `path`. */
static int holds_kept(const around *at, const char *path) {
  if (rcn_jail_path_within(at->home, path)) return 1;
  for (size_t i = 0; i < at->plan->kept.len; i++) {
    if (rcn_jail_path_within(at->plan->kept.items[i], path)) return 1;
  }
  return 0;
}

/* Grant the entry `name` of the open directory, unless it is a link: what that leads to has a rule of its own, or none. */
static int grant_entry(const around *at, int dir_fd, const char *name, const char *path) {
  int fd = openat(dir_fd, name, O_PATH | O_NOFOLLOW | O_CLOEXEC);
  struct stat st;
  if (fd >= 0 && fstat(fd, &st) == 0 && S_ISLNK(st.st_mode)) {
    close(fd);
    return 0;
  }
  return allow_writes(at->ruleset_fd, fd, path, at->rights, 1, at->why, at->why_cap);
}

/* Grant what is in the directory `dir`, one entry at a time, except what stays as it is in the home folder. */
static int grant_around(around *at, const char *dir) {
  int fd = open_resolved(dir, O_RDONLY | O_DIRECTORY);
  DIR *listing = fd >= 0 ? fdopendir(fd) : NULL;
  if (listing == NULL) {
    snprintf(at->why, at->why_cap, "cannot list %s: %s", dir, strerror(errno));
    if (fd >= 0) close(fd);
    return -1;
  }
  int rc = 0;
  int is_home = strcmp(dir, at->home) == 0;
  const struct dirent *entry;
  while (rc == 0 && (entry = readdir(listing)) != NULL) {
    const char *name = entry->d_name;
    if (strcmp(name, ".") == 0 || strcmp(name, "..") == 0 || (is_home && name[0] == '.')) continue;
    rcn_buf path = {0};
    if (++at->entries > JAIL_MAX_ENTRIES) {
      snprintf(at->why, at->why_cap, "more than %u entries around what stays as it is in %s", JAIL_MAX_ENTRIES, at->home);
      rc = -1;
    } else if (rcn_buf_printf(&path, "%s/%s", strcmp(dir, "/") == 0 ? "" : dir, name) != 0) {
      snprintf(at->why, at->why_cap, "out of memory");
      rc = -1;
    } else if (!rcn_jail_within_any((const char *)path.ptr, &at->plan->kept)) {
      const char *there = (const char *)path.ptr;
      rc = holds_kept(at, there) ? grant_around(at, there) : grant_entry(at, dirfd(listing), name, there);
    }
    rcn_buf_free(&path);
  }
  closedir(listing);
  return rc;
}

static int add_rules(int ruleset_fd, const rcn_jail_plan *plan, const rcn_strlist *temps, uint64_t rights, char *why,
                     size_t why_cap) {
  static const char *const devices[] = {"/dev/null", "/dev/tty", "/dev/ptmx", "/dev/pts"};
  int rc = 0;
  if (plan->mode == RCN_JAIL_WORKSPACE_WRITE) {
    const char *home = rcn_jail_home_in_a_root(plan);
    around at = {.ruleset_fd = ruleset_fd, .plan = plan, .home = home, .rights = rights, .why = why, .why_cap = why_cap};
    for (size_t i = 0; rc == 0 && i < plan->roots.len; i++) {
      const char *root = plan->roots.items[i];
      rc = home != NULL && rcn_jail_path_within(home, root)
               ? grant_around(&at, root)
               : allow_writes(ruleset_fd, open_resolved(root, O_PATH), root, rights, 0, why, why_cap);
    }
  }
  for (size_t i = 0; rc == 0 && i < temps->len; i++) {
    rc = allow_writes(ruleset_fd, open_resolved(temps->items[i], O_PATH), temps->items[i], rights, 1, why, why_cap);
  }
  for (size_t i = 0; rc == 0 && i < sizeof devices / sizeof devices[0]; i++) {
    int fd = open(devices[i], O_PATH | O_CLOEXEC); /* the name of a device can be a link */
    rc = allow_writes(ruleset_fd, fd, devices[i], rights & LL_FS_FILE_WRITES, 1, why, why_cap);
  }
  return rc;
}

static int confine_writes(const rcn_jail_plan *plan, const rcn_strlist *temps, char *why, size_t why_cap) {
  long abi = ll_abi();
  if (abi < 1) {
    snprintf(why, why_cap, "Landlock is not available: %s", strerror(errno));
    return -1;
  }
  /* The kernel accepts a struct longer than the one it knows as long as the extra fields are
   * zero, so one layout serves every ABI. */
  struct ll_ruleset_attr attr = {
      .handled_access_fs = write_rights(abi), .handled_access_net = 0, .scoped = abi >= 6 ? LL_SCOPE_SIGNAL : 0};
  int ruleset_fd = (int)ll_create_ruleset(&attr, sizeof attr, 0);
  if (ruleset_fd < 0) {
    snprintf(why, why_cap, "landlock_create_ruleset: %s", strerror(errno));
    return -1;
  }
  int rc = add_rules(ruleset_fd, plan, temps, attr.handled_access_fs, why, why_cap);
  if (rc == 0 && ll_restrict_self(ruleset_fd, 0) != 0) {
    snprintf(why, why_cap, "landlock_restrict_self: %s", strerror(errno));
    rc = -1;
  }
  close(ruleset_fd);
  return rc;
}

/* ---- the back end ------------------------------------------------------------------------- */

void rcn_jail_os_probe(rcn_jail_caps *caps) {
  long abi = ll_abi();
  int landlock_errno = errno;
  int landlock = abi >= 1;
  int seccomp = seccomp_available();
  caps->fs_confine = landlock;
  caps->net_deny = seccomp;
  caps->net_loopback = 0;
  /* Landlock grants reads by place, beneath a directory, and has no way to take one back. */
  caps->hide_reads = 0;
  /* Landlock can only list the ports a command may connect to, not one that it may not, and says
   * nothing about Unix sockets by name. */
  caps->net_refuse = 0;
  snprintf(caps->mechanism, sizeof caps->mechanism, "%s",
           landlock && seccomp ? "landlock+seccomp" : landlock ? "landlock" : seccomp ? "seccomp" : "none");
  if (landlock) {
    snprintf(caps->detail, sizeof caps->detail,
             "Landlock ABI %ld%s, seccomp %s; no loopback-only network, no protected paths inside writable areas, "
             "no unreadable paths", abi,
             abi < 3 ? " (truncate not confined before ABI 3)" : "", seccomp ? "yes" : "no");
  } else {
    snprintf(caps->detail, sizeof caps->detail, "Landlock unavailable (%s), seccomp %s", strerror(landlock_errno),
             seccomp ? "yes" : "no");
  }
}

rcn_status rcn_jail_os_check(const rcn_jail_plan *plan) {
  /* An early answer for the caller. The launcher checks again, with the command's TMPDIR. */
  if (plan->hidden.len > 0 || plan->git.len > 0 || plan->ports.len > 0 || plan->sockets.len > 0) return RCN_E_UNSUPPORTED;
  rcn_strlist temps = {0};
  rcn_status status = RCN_OK;
  if (collect_temp_dirs(plan, &temps, 0) != 0) {
    status = RCN_E_NOMEM;
  } else if (unprotectable(plan, &temps) != NULL) {
    status = RCN_E_UNSUPPORTED;
  }
  rcn_strlist_free(&temps);
  return status;
}

int rcn_jail_os_apply(const rcn_jail_plan *plan, char *why, size_t why_cap) {
  if (plan->network == RCN_NET_LOOPBACK) {
    snprintf(why, why_cap, "a loopback-only network cannot be enforced on Linux");
    return -1;
  }
  if (plan->hidden.len > 0) {
    snprintf(why, why_cap, "Landlock cannot keep a path unreadable");
    return -1;
  }
  if (plan->git.len > 0) {
    snprintf(why, why_cap, "Landlock cannot keep `.git` read-only inside a writable area");
    return -1;
  }
  if (plan->ports.len > 0 || plan->sockets.len > 0) {
    snprintf(why, why_cap, "Landlock cannot refuse one port or socket while the network is on");
    return -1;
  }
  rcn_strlist temps = {0};
  const char *exposed = NULL, *loose = NULL;
  int rc = -1;
  if (collect_temp_dirs(plan, &temps, 1) != 0) {
    snprintf(why, why_cap, "out of memory");
  } else if ((loose = rcn_jail_loose_link(&plan->links, plan, &temps)) != NULL) {
    snprintf(why, why_cap, RCN_JAIL_LOOSE_LINK, loose);
  } else if ((exposed = unprotectable(plan, &temps)) != NULL) {
    snprintf(why, why_cap, "Landlock cannot keep %s read-only inside a writable area", exposed);
  } else if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0) {
    snprintf(why, why_cap, "PR_SET_NO_NEW_PRIVS: %s", strerror(errno));
  } else if (confine_writes(plan, &temps, why, why_cap) == 0) {
    /* Only an explicit RCN_NET_ALLOW leaves the network on. */
    if (plan->network == RCN_NET_ALLOW || deny_network(why, why_cap) == 0) rc = 0;
  }
  rcn_strlist_free(&temps);
  return rc;
}

#else
/* ISO C wants something in every translation unit. */
typedef int rcn_jail_linux_not_built;
#endif /* __linux__ */
