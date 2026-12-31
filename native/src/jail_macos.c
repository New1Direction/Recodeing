/*
 * The booth on macOS: a Seatbelt profile applied to the launcher, inherited by everything it execs.
 *
 * The profile denies by default and then allows what ordinary command-line tools need. Reads are
 * open everywhere; writes are open only under the writable roots, the temp directories and a few
 * terminal devices; the network is off unless the request says otherwise. Protected paths are
 * denied last, so they win over the roots that contain them.
 *
 * Paths never appear in the profile text. Each one is handed to Seatbelt as a named parameter and
 * read back with (param "Pn"), so no byte in a path can be taken for profile syntax.
 *
 * Seatbelt matches the real location of a file. Hard links are refused by the kernel unless the
 * source is writable, and literal/subpath filters match without regard to case on a
 * case-insensitive volume (both checked on macOS 26.5).
 */
#ifdef __APPLE__

#ifndef _DARWIN_C_SOURCE
#define _DARWIN_C_SOURCE
#endif

#include "jail_internal.h"

#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* Neither entry point is in a public header. Both are imported weakly so that a macOS which drops
 * them still starts the program: the probe then says the booth is unavailable instead of dyld
 * refusing to load the binary. */
extern int sandbox_init_with_parameters(const char *profile, uint64_t flags, const char *const parameters[],
                                        char **errorbuf) __attribute__((weak_import));
extern int sandbox_check(pid_t pid, const char *operation, int type, ...) __attribute__((weak_import));
/* Public in <sandbox.h>, declared here to keep that header's deprecation warnings out of the build. */
extern void sandbox_free_error(char *errorbuf);

/* What every booth gets, whatever the request.
 *   - signal and process-info stop at the booth's edge, so a stray `kill` cannot reach the agent
 *     or anything else the person is running.
 *   - The mach services are the ones sh, ls, git, cc, make, python and node were seen to look up
 *     for user and group names, logging, notifications, the per-user directories and file
 *     watching. Services that act on a caller's behalf outside the booth (LaunchServices, Apple
 *     events, launchd job submission, the pasteboard) are deliberately absent.
 *   - /dev/fd/N, /dev/stdout and /dev/stderr reopen a descriptor the command already holds.
 *   - dyld opens /dev/dtracehelper in every process; allowing it keeps the system log quiet.
 * Executing a set-user-ID program stays forbidden by Seatbelt itself. */
static const char PROFILE_BASE[] =
    "(version 1)\n"
    "(deny default)\n"
    "(allow file-read*)\n"
    "(allow process-exec*)\n"
    "(allow process-fork)\n"
    "(allow signal (target same-sandbox))\n"
    "(allow process-info* (target same-sandbox))\n"
    "(allow sysctl-read)\n"
    "(allow user-preference-read)\n"
    "(allow ipc-posix*)\n"
    "(allow ipc-sysv*)\n"
    "(allow pseudo-tty)\n"
    "(allow file-ioctl)\n"
    "(allow mach-lookup"
    " (global-name \"com.apple.system.opendirectoryd.libinfo\")"
    " (global-name \"com.apple.system.opendirectoryd.membership\")"
    " (global-name \"com.apple.system.notification_center\")"
    " (global-name \"com.apple.system.logger\")"
    " (global-name \"com.apple.logd\")"
    " (global-name \"com.apple.bsd.dirhelper\")"
    " (global-name \"com.apple.cfprefsd.daemon\")"
    " (global-name \"com.apple.cfprefsd.agent\")"
    " (global-name \"com.apple.FSEvents\"))\n"
    "(allow file-write-data"
    " (literal \"/dev/null\") (literal \"/dev/tty\") (literal \"/dev/ptmx\")"
    " (literal \"/dev/stdout\") (literal \"/dev/stderr\") (literal \"/dev/dtracehelper\")"
    " (regex #\"^/dev/ttys[0-9]+$\") (regex #\"^/dev/fd/[0-9]+$\"))\n";

/* Loopback: the command may reach TCP and UDP services on this machine, and nothing else. The
 * resolver's socket is not opened, so nothing can be looked up (or leaked) through DNS;
 * "localhost" still resolves from /etc/hosts.
 *
 * There is deliberately no network-bind and no network-inbound rule for IP sockets. Seatbelt
 * checks them once, at bind() and listen(), and in a (local ip "localhost:PORT") filter only the
 * port counts: a socket bound to 0.0.0.0 or to the LAN address passes exactly like one bound to
 * 127.0.0.1, and no rule is consulted when a peer connects (all checked on macOS 26.5). Allowing
 * them would let a server started in the booth be reached from other machines, which is not
 * "limited to this machine". The price is that a command cannot run an IP server of its own in a
 * loopback booth, and that a UDP socket receives only once it is connect()ed to its one peer.
 * Unix sockets under the writable areas (see emit_network) still work.
 *
 * The rule names the whole family, and takes listening back in the next line, for the sake of
 * emit_refused. In a profile that had "(allow network-outbound (remote ip ...))" here and no rule
 * for a Unix socket after it, a rule that denies a port held for a few numbers and not for most.
 * After this form, and after "(allow network*)", it held for every port tried, with and without
 * such rules (macOS 26.5; tests/test_jail_ports.c tries it in the profiles used here). */
static const char PROFILE_NET_LOOPBACK[] =
    "(allow network* (remote ip \"localhost:*\"))\n"
    "(deny network-bind network-inbound (local ip \"*:*\"))\n";

/* Network on: sockets of every kind, plus the services name resolution and TLS trust go through. */
static const char PROFILE_NET_ALLOW[] =
    "(allow network*)\n"
    "(allow system-socket)\n"
    "(allow mach-lookup"
    " (global-name \"com.apple.SystemConfiguration.configd\")"
    " (global-name \"com.apple.SystemConfiguration.DNSConfiguration\")"
    " (global-name \"com.apple.dnssd.service\")"
    " (global-name \"com.apple.networkd\")"
    " (global-name \"com.apple.SecurityServer\")"
    " (global-name \"com.apple.trustd.agent\")"
    " (global-name \"com.apple.ocspd\"))\n";

/* How much one profile may hold. Seatbelt compiles the profile inside the launcher, and its
 * compiler has limits it does not always report politely. Measured on macOS 26.5: path data past
 * 64 KiB is refused ("data object length ... exceeds maximum (65535)"), a few thousand filters
 * fail to compile, and beyond that (about nine thousand parameters, or a few hundred kilobytes
 * of long paths) an assert() inside libsandbox aborts the process. Compile time also grows
 * faster than the number of paths: a thousand filters take seconds. A request over this budget
 * is turned away before Seatbelt sees it, so that it ends in the launcher's one line and never
 * in a crash. */
#define SB_MAX_PATH_FILTERS 1024u
#define SB_MAX_PATH_BYTES 65536u
/* Refused ports are filters too, though without a parameter. No machine runs this many servers
 * that a command must be kept from. */
#define SB_MAX_PORTS 256u

enum { SB_OK = 0, SB_NOMEM = -1, SB_TOO_BIG = -2 };

/* A profile under construction. */
typedef struct seatbelt {
  rcn_buf profile;    /* SBPL text; never holds a byte that came from a path */
  rcn_strlist params; /* key, value, key, value, ...: how the paths travel */
  size_t path_bytes;  /* total length of the parameter values so far */
  int failed;         /* sticky out-of-memory flag, so the emitters need no error plumbing */
  int too_big;        /* sticky as well: the budget above is spent */
} seatbelt;

static void sb_free(seatbelt *sb) {
  rcn_strlist_free(&sb->params);
  rcn_buf_free(&sb->profile);
}

static void sb_emit(seatbelt *sb, const char *text) {
  if (sb->failed || sb->too_big) return;
  if (rcn_buf_append_str(&sb->profile, text) != 0) sb->failed = 1;
}

/* Emit ` (<filter> (param "Pn"))` and bind Pn to `path`. */
static void sb_emit_path(seatbelt *sb, const char *filter, const char *path) {
  if (sb->failed || sb->too_big) return;
  size_t count = sb->params.len / 2;
  sb->path_bytes += strlen(path);
  if (count >= SB_MAX_PATH_FILTERS || sb->path_bytes > SB_MAX_PATH_BYTES) {
    sb->too_big = 1;
    return;
  }
  char key[32];
  snprintf(key, sizeof key, "P%zu", count);
  if (rcn_buf_printf(&sb->profile, " (%s (param \"%s\"))", filter, key) != 0 ||
      rcn_strlist_add(&sb->params, key) != 0 || rcn_strlist_add(&sb->params, path) != 0) {
    sb->failed = 1;
  }
}

/* One rule over a list of paths: `open` then a filter per path then ")". Nothing is emitted for
 * an empty list, because a rule without a filter would apply to every path there is. */
static void sb_emit_rule(seatbelt *sb, const char *open, const char *filter, const rcn_strlist *paths) {
  if (paths->len == 0) return;
  sb_emit(sb, open);
  for (size_t i = 0; i < paths->len; i++) sb_emit_path(sb, filter, paths->items[i]);
  sb_emit(sb, ")\n");
}

static void emit_network(seatbelt *sb, int32_t network, const rcn_strlist *areas) {
  if (network == RCN_NET_ALLOW) {
    sb_emit(sb, PROFILE_NET_ALLOW);
  } else if (network == RCN_NET_LOOPBACK) {
    sb_emit(sb, PROFILE_NET_LOOPBACK);
    /* A Unix socket the command creates where it may create files is as local as loopback, and
     * test suites lean on them. Sockets elsewhere (the resolver, Docker, agents) stay shut. */
    for (size_t i = 0; i < areas->len; i++) {
      sb_emit(sb, "(allow network-bind network-inbound (local unix-socket");
      sb_emit_path(sb, "subpath", areas->items[i]);
      sb_emit(sb, "))\n(allow network-outbound (remote unix-socket");
      sb_emit_path(sb, "subpath", areas->items[i]);
      sb_emit(sb, "))\n");
    }
  }
  /* Anything else, RCN_NET_DENY included, adds nothing: (deny default) already covers network*. */
}

/* Servers the command must not reach although its network is on. A port is refused at every address:
 * "localhost:PORT" would miss 127.0.0.1 written as an IPv6 address (checked on macOS 26.5), and
 * Seatbelt takes no other host. Last among the network rules, because later rules win. */
static void emit_refused(seatbelt *sb, const rcn_jail_plan *plan) {
  if (plan->network == RCN_NET_DENY) return; /* everything is refused already */
  if (plan->ports.len > SB_MAX_PORTS) sb->too_big = 1;
  if (plan->ports.len > 0) {
    sb_emit(sb, "(deny network-outbound");
    for (size_t i = 0; i < plan->ports.len; i++) {
      sb_emit(sb, " (remote ip \"*:");
      sb_emit(sb, plan->ports.items[i]);
      sb_emit(sb, "\")");
    }
    sb_emit(sb, ")\n");
  }
  for (size_t i = 0; i < plan->sockets.len; i++) {
    sb_emit(sb, "(deny network-outbound (remote unix-socket");
    sb_emit_path(sb, "subpath", plan->sockets.items[i]);
    sb_emit(sb, "))\n");
  }
}

/* Protected paths. Seatbelt judges a path by name, so denying the path alone is not enough: the
 * command could rename a directory above it out of the way and build a replacement, or move a
 * prepared tree into the place of a parent that does not exist yet. Every directory above a
 * protected path is therefore pinned: it can be neither created nor removed (a rename is both).
 * The cost is that a parent which does not exist yet cannot be created inside the booth.
 *
 * Removing is named on its own beside `file-write*`. A rule that names one operation is
 * consulted before any rule for the whole family, wherever the two stand in the profile, so the
 * permission to remove in emit_git_names would otherwise reach a protected path (checked on
 * macOS 26.5: `rm` of a protected `.git/config` went through until it was named here). */
static void emit_guards(seatbelt *sb, const rcn_strlist *guarded, const rcn_strlist *parents) {
  if (guarded->len > 0) {
    sb_emit(sb, "(deny file-write* file-write-unlink");
    for (size_t i = 0; i < guarded->len; i++) {
      sb_emit_path(sb, "subpath", guarded->items[i]);
      /* On macOS 26 subpath already covers creating the path itself. The literal is kept because
       * other releases were reported to leave that gap. */
      sb_emit_path(sb, "literal", guarded->items[i]);
    }
    sb_emit(sb, ")\n");
  }
  sb_emit_rule(sb, "(deny file-write-create file-write-unlink", "literal", parents);
}

/* What git runs or follows later, kept as it is in every place the command may write. A
 * repository has hooks and settings of its own, and git runs them when it looks inside: one
 * listed in the project's index is looked into by a plain `git status`. So a command may not
 * make an entry named `.git` (a folder, or the pointer file of a submodule or a linked
 * worktree) nor change one, and in a folder of that name it may not make or change `config`,
 * `config.worktree`, `commondir`, `hooks`, `modules` (the repositories of submodules), nor
 * `worktrees`, an entry under it, or that entry's pointer and settings: a prepared entry moved
 * into the place of a linked worktree's would be a repository of its own. The rest of a `.git`
 * folder, and of a worktree's entry, stays writable, so that a command can commit.
 *
 * The rule goes by name, at any depth, and covers the temp folders as well as the project. A
 * rename checks only the name that moves, never what the moved folder holds, so a repository a
 * command could build anywhere it may write could be moved into the project whole. With the
 * rule everywhere, there is nowhere to build one: the name it would need is the one refused.
 *
 * Removing is allowed, so that a build or cache folder that holds a repository can be deleted.
 * A command cannot put another by that name in its place. What it can do is lay the folder around
 * it out as a repository without a `.git` (a bare one): its settings lie in the folder itself,
 * where no name gives them away. Recodeing's own git refuses to be run in one (`git_command` in
 * recode_tape::checkout). The project's own settings and hooks are protected paths as well
 * (emit_guards), which keeps them from being removed. Letters are matched in both cases because
 * the usual macOS volume ignores case. */
#define GIT_C(lower, upper) "[" lower upper "]"
#define GIT_DOT_GIT "/\\." GIT_C("g", "G") GIT_C("i", "I") GIT_C("t", "T")
#define GIT_CONFIG GIT_C("c", "C") GIT_C("o", "O") GIT_C("n", "N") GIT_C("f", "F") GIT_C("i", "I") GIT_C("g", "G")
#define GIT_WORKTREE GIT_C("w", "W") GIT_C("o", "O") GIT_C("r", "R") GIT_C("k", "K") GIT_C("t", "T") GIT_C("r", "R") GIT_C("e", "E") GIT_C("e", "E")
#define GIT_COMMONDIR GIT_C("c", "C") GIT_C("o", "O") GIT_C("m", "M") GIT_C("m", "M") GIT_C("o", "O") GIT_C("n", "N") GIT_C("d", "D") GIT_C("i", "I") GIT_C("r", "R")
#define GIT_HOOKS GIT_C("h", "H") GIT_C("o", "O") GIT_C("o", "O") GIT_C("k", "K") GIT_C("s", "S")
#define GIT_MODULES GIT_C("m", "M") GIT_C("o", "O") GIT_C("d", "D") GIT_C("u", "U") GIT_C("l", "L") GIT_C("e", "E") GIT_C("s", "S")
#define GIT_SETTINGS "(" GIT_CONFIG "(\\." GIT_WORKTREE ")?|" GIT_COMMONDIR ")"
static const char GIT_NAMES[] =
    " (regex #\"" GIT_DOT_GIT "(/(" GIT_SETTINGS "|(" GIT_HOOKS "|" GIT_MODULES ")(/.*)?|" GIT_WORKTREE GIT_C("s", "S") "(/[^/]+(/" GIT_SETTINGS ")?)?))?$\")))\n";

static void emit_git_names(seatbelt *sb, const rcn_strlist *areas) {
  static const char *const RULES[] = {"(deny file-write* (require-all", "(allow file-write-unlink (require-all"};
  for (size_t i = 0; i < areas->len; i++) {
    for (size_t rule = 0; rule < sizeof RULES / sizeof RULES[0]; rule++) {
      sb_emit(sb, RULES[rule]);
      sb_emit_path(sb, "subpath", areas->items[i]);
      sb_emit(sb, GIT_NAMES);
    }
  }
}

/* What stays as it is in the home folder when that is a place the command may write, or lies in one: the entries whose
 * names start with a dot, with all that is in them, and the paths of `kept`. The first are found by name, so that one
 * which is not there yet cannot be made either. The pattern tells how many folders deep the home folder is, and the
 * filter beside it which one it is: no byte of its path is in the profile's text.
 *
 * A place of the command that lies in the home folder is then opened again, with git's names kept in it as elsewhere. */
static void emit_home(seatbelt *sb, const rcn_jail_plan *plan, const char *home, const rcn_strlist *areas) {
  sb_emit(sb, "(deny file-write* file-write-unlink (require-all");
  sb_emit_path(sb, "subpath", home);
  sb_emit(sb, " (regex #\"^");
  for (const char *slash = strchr(home, '/'); slash != NULL && slash[1] != '\0'; slash = strchr(slash + 1, '/')) {
    sb_emit(sb, "/[^/]+");
  }
  sb_emit(sb, "/\\.\")))\n");
  sb_emit_rule(sb, "(deny file-write* file-write-unlink", "subpath", &plan->kept);

  rcn_strlist inner = {0};
  for (size_t i = 0; i < areas->len && !sb->failed; i++) {
    const char *area = areas->items[i];
    int in_home = strcmp(area, home) != 0 && rcn_jail_path_within(area, home);
    if (in_home && rcn_strlist_add(&inner, area) != 0) sb->failed = 1;
  }
  sb_emit_rule(sb, "(allow file-write* file-write-unlink", "subpath", &inner);
  if (plan->git.len > 0) emit_git_names(sb, &inner);
  rcn_strlist_free(&inner);
}

/* Add every directory above `path`, the filesystem root excepted, to `parents`. */
static int add_parents(rcn_strlist *parents, const char *path) {
  char *copy = strdup(path);
  if (copy == NULL) return -1;
  int rc = 0;
  for (char *slash = strrchr(copy, '/'); rc == 0 && slash != NULL && slash != copy; slash = strrchr(copy, '/')) {
    *slash = '\0';
    if (!rcn_strlist_has(parents, copy)) rc = rcn_strlist_add(parents, copy);
  }
  free(copy);
  return rc;
}

/* Add every writable area to `parents`, and what is above it as far as that is writable too: an
 * area is pinned like a directory above a protected path. The next command may write wherever its
 * name leads then, so this one must not put a link there. */
static int add_areas(rcn_strlist *parents, const rcn_strlist *areas) {
  int rc = 0;
  for (size_t i = 0; rc == 0 && i < areas->len; i++) {
    char *path = strdup(areas->items[i]);
    if (path == NULL) return -1;
    while (rc == 0 && rcn_jail_within_any(path, areas)) {
      char *slash = strrchr(path, '/');
      if (slash[1] == '\0') break; /* the filesystem root stays where it is */
      if (!rcn_strlist_has(parents, path)) rc = rcn_strlist_add(parents, path);
      slash[slash == path] = '\0';
    }
    free(path);
  }
  return rc;
}

static int add_once(rcn_strlist *to, const char *path) {
  return rcn_strlist_has(to, path) ? 0 : rcn_strlist_add(to, path);
}

static int add_all(rcn_strlist *to, const rcn_strlist *from) {
  for (size_t i = 0; i < from->len; i++) {
    if (add_once(to, from->items[i]) != 0) return -1;
  }
  return 0;
}

/* The per-user temp directory, and TMPDIR when the command's environment names another one. */
static int collect_temp_dirs(const rcn_jail_plan *plan, rcn_strlist *temps) {
  char user_temp[PATH_MAX];
  size_t len = confstr(_CS_DARWIN_USER_TEMP_DIR, user_temp, sizeof user_temp);
  if (len > 0 && len <= sizeof user_temp && rcn_jail_add_temp_dir(plan, temps, user_temp) != 0) return -1;
  return rcn_jail_add_temp_dir(plan, temps, getenv("TMPDIR"));
}

/* How rcn_jail_signal knows later what runs in this jail: only here may a program look up a service of this name. Nobody
 * offers one. */
static void emit_mark(seatbelt *sb, const rcn_jail_plan *plan) {
  char name[RCN_JAIL_MARK_CAP], rule[RCN_JAIL_MARK_CAP + 48];
  if (plan->mode != RCN_JAIL_WORKSPACE_WRITE || plan->roots.len == 0) return;
  rcn_jail_mark_name(plan->roots.items[0], name);
  snprintf(rule, sizeof rule, "(allow mach-lookup (global-name \"%s\"))\n", name);
  sb_emit(sb, rule);
}

/* Returns SB_OK, SB_NOMEM, or SB_TOO_BIG when the plan does not fit in one profile. */
static int build_profile(seatbelt *sb, const rcn_jail_plan *plan, const rcn_strlist *temps) {
  /* A protected path costs two filters at the least, an unreadable one three. Saying no here
   * spares a hostile list the work of having its parents collected first. */
  if (plan->guarded.len + plan->hidden.len + plan->kept.len + plan->sockets.len > SB_MAX_PATH_FILTERS / 3) return SB_TOO_BIG;
  const char *home = rcn_jail_home_in_a_root(plan);
  rcn_strlist areas = {0};   /* everywhere the command may write */
  rcn_strlist pinned = {0};  /* protected and unreadable paths, and refused sockets: none may change or move */
  rcn_strlist parents = {0}; /* every directory above one of them, and the areas: they stay where they are */
  int bad = (plan->mode == RCN_JAIL_WORKSPACE_WRITE && add_all(&areas, &plan->roots) != 0) ||
            add_all(&areas, temps) != 0 || add_all(&pinned, &plan->guarded) != 0 ||
            add_all(&pinned, &plan->hidden) != 0 || add_all(&pinned, &plan->sockets) != 0;
  for (size_t i = 0; !bad && i < pinned.len; i++) bad = add_parents(&parents, pinned.items[i]) != 0;
  /* What is kept in the home folder is known by its path, so the folders on the way to it stay as well. */
  for (size_t i = 0; !bad && home != NULL && i < plan->kept.len; i++) bad = add_parents(&parents, plan->kept.items[i]) != 0;
  if (!bad && home != NULL) bad = add_parents(&parents, home) != 0 || add_once(&parents, home) != 0;
  bad = bad || add_areas(&parents, &areas) != 0;
  if (!bad) {
    sb_emit(sb, PROFILE_BASE);
    sb_emit_rule(sb, "(allow file-write*", "subpath", &areas);
    emit_network(sb, plan->network, &areas);
    emit_refused(sb, plan);
    emit_mark(sb, plan);
    /* Last, because later rules win: over the writable areas, and over "(allow file-read*)". An
     * unreadable path is pinned as well, or a command that may write around it could move it
     * to a readable name. */
    if (plan->git.len > 0) emit_git_names(sb, &areas);
    if (home != NULL) emit_home(sb, plan, home, &areas);
    emit_guards(sb, &pinned, &parents);
    sb_emit_rule(sb, "(deny file-read*", "subpath", &plan->hidden);
  }
  rcn_strlist_free(&areas);
  rcn_strlist_free(&pinned);
  rcn_strlist_free(&parents);
  if (bad || sb->failed) return SB_NOMEM;
  return sb->too_big ? SB_TOO_BIG : SB_OK;
}

/* libsandbox prints its own "sandbox initialization failed" line. The launcher promises exactly
 * one line, so stderr points at /dev/null while Seatbelt runs. Returns the descriptor to restore,
 * or -1 when stderr was left alone. */
static int hush_stderr(void) {
  int saved = fcntl(STDERR_FILENO, F_DUPFD_CLOEXEC, 3);
  if (saved < 0) return -1;
  int quiet = open("/dev/null", O_WRONLY | O_CLOEXEC);
  int swapped = quiet >= 0 && dup2(quiet, STDERR_FILENO) >= 0;
  if (quiet >= 0) close(quiet);
  if (!swapped) {
    close(saved);
    return -1;
  }
  return saved;
}

static void restore_stderr(int saved) {
  if (saved < 0) return;
  dup2(saved, STDERR_FILENO);
  close(saved);
}

static int already_sandboxed(void) {
  return sandbox_check != NULL && sandbox_check(getpid(), NULL, 0) == 1;
}

/* Hand the finished profile to Seatbelt. Returns 0 once the process is confined. */
static int enter_sandbox(const seatbelt *sb, char *why, size_t why_cap) {
  static const char *const no_params[] = {NULL};
  const char *const *params = sb->params.items != NULL ? (const char *const *)sb->params.items : no_params;
  char *message = NULL;
  int saved = hush_stderr();
  int rc = sandbox_init_with_parameters((const char *)sb->profile.ptr, 0, params, &message);
  restore_stderr(saved);
  if (rc != 0) {
    /* Seatbelt's message can run to several lines; the first one names the problem. */
    int first_line = message != NULL ? (int)strcspn(message, "\n") : 0;
    snprintf(why, why_cap, "Seatbelt did not accept the profile: %.*s%s", first_line, message != NULL ? message : "",
             already_sandboxed() ? " (this process is already inside a sandbox)" : "");
  }
  if (message != NULL) sandbox_free_error(message);
  return rc == 0 ? 0 : -1;
}

void rcn_jail_os_probe(rcn_jail_caps *caps) {
  const char *detail =
      "Seatbelt: writes confined to roots and temp; network off, or outbound to this machine only; "
      "credential stores can be kept unreadable";
  int usable = 0;
  if (sandbox_init_with_parameters == NULL) {
    detail = "Seatbelt: this macOS has no sandbox_init_with_parameters, so no profile can be applied";
  } else if (already_sandboxed()) {
    detail = "Seatbelt: this process is already inside a sandbox and macOS does not nest a second one";
  } else {
    usable = 1;
  }
  caps->fs_confine = usable;
  caps->net_deny = usable;
  caps->net_loopback = usable;
  caps->hide_reads = usable;
  caps->net_refuse = usable;
  snprintf(caps->mechanism, sizeof caps->mechanism, "%s", usable ? "seatbelt" : "none");
  snprintf(caps->detail, sizeof caps->detail, "%s", detail);
}

rcn_status rcn_jail_os_check(const rcn_jail_plan *plan) {
  /* Seatbelt can express every request the header allows; what it cannot take is a profile over
   * its size limits. The profile is built here without the temp directories (wrap must not read
   * the environment, which another thread may be changing); the launcher builds it again in
   * full and has the last word. */
  seatbelt sb;
  memset(&sb, 0, sizeof sb);
  const rcn_strlist no_temps = {0};
  int built = build_profile(&sb, plan, &no_temps);
  sb_free(&sb);
  if (built == SB_NOMEM) return RCN_E_NOMEM;
  return built == SB_TOO_BIG ? RCN_E_UNSUPPORTED : RCN_OK;
}

int rcn_jail_os_apply(const rcn_jail_plan *plan, char *why, size_t why_cap) {
  if (sandbox_init_with_parameters == NULL) {
    snprintf(why, why_cap, "this macOS has no sandbox_init_with_parameters");
    return -1;
  }
  seatbelt sb;
  memset(&sb, 0, sizeof sb);
  rcn_strlist temps = {0};
  int rc = -1;
  int built = collect_temp_dirs(plan, &temps) != 0 ? SB_NOMEM : build_profile(&sb, plan, &temps);
  const char *loose = rcn_jail_loose_link(&plan->links, plan, &temps);
  if (loose != NULL) {
    snprintf(why, why_cap, RCN_JAIL_LOOSE_LINK, loose);
  } else if (built == SB_NOMEM) {
    snprintf(why, why_cap, "out of memory while building the Seatbelt profile");
  } else if (built == SB_TOO_BIG) {
    snprintf(why, why_cap, "the roots, protected and unreadable paths and refused ports are too many or too long for one Seatbelt profile");
  } else {
    rc = enter_sandbox(&sb, why, why_cap);
  }
  rcn_strlist_free(&temps);
  sb_free(&sb);
  return rc;
}

#else
/* ISO C wants something in every translation unit. */
typedef int rcn_jail_macos_not_built;
#endif /* __APPLE__ */
