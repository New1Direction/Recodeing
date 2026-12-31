/*
 * The booth: which programs are in one.
 *
 * A jail is handed on to everything that its command starts and cannot be left, so it tells what
 * belongs to a command also when the command has ended and the program has another parent, group and
 * session.
 *
 * What is found here may be ended. So a jail is known by a mark that only ours have, made from the
 * path of the project, and never by what it allows: the system's own programs run in jails too, and
 * some of them may do all that ours may.
 *
 *   macOS  The mark is the name of a service that nobody offers, and the profile lets the command
 *          look it up (emit_mark in jail_macos.c). Seatbelt says of any process of the user what it
 *          may do. A profile that has never heard of the name allows either every such name or none,
 *          so a second name, which is in no profile, tells ours from the others.
 *   Linux  Nothing says which rules of Landlock a process has. The mark is the limit on the number
 *          of file locks, which no kernel after 2.4 looks at, and which every child inherits. A
 *          program can lower it, and without privileges never raise it again.
 */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#ifndef _DARWIN_C_SOURCE
#define _DARWIN_C_SOURCE
#endif

#include "jail_internal.h"

#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* FNV-1a. */
uint64_t rcn_jail_mark_of(const char *root) {
  uint64_t hash = 0xcbf29ce484222325u;
  for (const unsigned char *byte = (const unsigned char *)root; *byte != '\0'; byte++) hash = (hash ^ *byte) * 0x100000001b3u;
  return hash;
}

#ifdef __APPLE__

#include <libproc.h>

/* As in jail_macos.c: no public header has it, and a macOS may drop it. */
extern int sandbox_check(pid_t pid, const char *operation, int type, ...) __attribute__((weak_import));

/* From <sandbox/private.h>: what follows is the name of a service, and a refusal is not worth a line in the system's log. */
#define FILTER_GLOBAL_NAME 2
#define NO_REPORT 0x40000000

void rcn_jail_mark_name(const char *root, char name[RCN_JAIL_MARK_CAP]) {
  snprintf(name, RCN_JAIL_MARK_CAP, "recode.jail.%016llx", (unsigned long long)rcn_jail_mark_of(root));
}

static int may_look_up(pid_t pid, const char *name) {
  return sandbox_check(pid, "mach-lookup", FILTER_GLOBAL_NAME | NO_REPORT, name) == 0;
}

static int is_inside(pid_t pid, const char *mark, const char *unknown) {
  return sandbox_check(pid, NULL, 0) == 1 && may_look_up(pid, mark) && !may_look_up(pid, unknown);
}

rcn_status rcn_jail_os_signal(const char *root, int32_t signo, uint32_t *found) {
  if (sandbox_check == NULL) return RCN_E_UNSUPPORTED;
  char mark[RCN_JAIL_MARK_CAP], unknown[RCN_JAIL_MARK_CAP + 8];
  rcn_jail_mark_name(root, mark);
  snprintf(unknown, sizeof unknown, "%s.none", mark);
  pid_t *pids = NULL;
  int cap = proc_listpids(PROC_UID_ONLY, geteuid(), NULL, 0), used = cap;
  /* Full means that there can be more. */
  while (used >= cap) {
    cap = cap > 0 ? cap * 2 : (int)(1024 * sizeof *pids);
    pid_t *more = realloc(pids, (size_t)cap);
    if (more == NULL) {
      free(pids);
      return RCN_E_NOMEM;
    }
    pids = more;
    used = proc_listpids(PROC_UID_ONLY, geteuid(), pids, cap);
    if (used <= 0) {
      rcn_set_errno(errno);
      free(pids);
      return RCN_E_SYS;
    }
  }
  for (size_t i = 0; i < (size_t)used / sizeof *pids; i++) {
    if (pids[i] <= 1 || pids[i] == getpid() || !is_inside(pids[i], mark, unknown)) continue;
    *found += 1;
    if (signo != 0) kill(pids[i], signo);
  }
  free(pids);
  return RCN_OK;
}

void rcn_jail_mark(const rcn_jail_plan *plan) { (void)plan; } /* The profile has it. */

#elif defined(__linux__)

#include <dirent.h>
#include <sys/resource.h>

/* Below "no limit". */
static rlim_t limit_of(const char *root) { return (rlim_t)rcn_jail_mark_of(root) & (RLIM_INFINITY >> 1); }

/* In a jail within a jail the first mark stays: the limit there can only go down, and what is inside
 * belongs to the outer one. */
void rcn_jail_mark(const rcn_jail_plan *plan) {
  struct rlimit has;
  if (plan->mode != RCN_JAIL_WORKSPACE_WRITE || plan->roots.len == 0) return;
  if (getrlimit(RLIMIT_LOCKS, &has) != 0 || has.rlim_max != RLIM_INFINITY) return;
  has.rlim_cur = has.rlim_max = limit_of(plan->roots.items[0]);
  setrlimit(RLIMIT_LOCKS, &has);
}

static int is_inside(pid_t pid, rlim_t mark) {
  struct rlimit has;
  /* Refused for a process of somebody else. */
  if (prlimit(pid, RLIMIT_LOCKS, NULL, &has) != 0 || has.rlim_max != mark) return 0;
  /* One that has ended and was not collected yet has its limits still. Its name can hold any byte. */
  char path[64], text[1024];
  snprintf(path, sizeof path, "/proc/%ld/stat", (long)pid);
  if (!rcn_read_text(path, text, sizeof text)) return 0;
  const char *after = strrchr(text, ')');
  return after != NULL && after[1] == ' ' && after[2] != 'Z' && after[2] != 'X';
}

rcn_status rcn_jail_os_signal(const char *root, int32_t signo, uint32_t *found) {
  rlim_t mark = limit_of(root);
  DIR *all = opendir("/proc");
  if (all == NULL) {
    rcn_set_errno(errno);
    return RCN_E_SYS;
  }
  for (struct dirent *entry = readdir(all); entry != NULL; entry = readdir(all)) {
    char *end = NULL;
    long pid = strtol(entry->d_name, &end, 10);
    if (end == entry->d_name || *end != '\0' || pid <= 1 || pid == (long)getpid() || !is_inside((pid_t)pid, mark)) continue;
    *found += 1;
    if (signo != 0) kill((pid_t)pid, signo);
  }
  closedir(all);
  return RCN_OK;
}

#else

void rcn_jail_mark(const rcn_jail_plan *plan) { (void)plan; }

rcn_status rcn_jail_os_signal(const char *root, int32_t signo, uint32_t *found) {
  (void)root;
  (void)signo;
  (void)found;
  return RCN_E_UNSUPPORTED;
}

#endif
