/* The booth: what the portable code (jail.c) and the per-OS back ends share. Not part of the ABI. */
#ifndef RCN_JAIL_INTERNAL_H
#define RCN_JAIL_INTERNAL_H

#include "rcn_internal.h"

/* An owned, NULL-terminated array of owned strings. A zeroed struct is a valid empty list, and
 * `items` is NULL until the first string is added. */
typedef struct rcn_strlist {
  char **items;
  size_t len;
  size_t cap;
} rcn_strlist;

/* Append a copy of `text`. Returns 0, or -1 when memory runs out (the list is left unchanged). */
int rcn_strlist_add(rcn_strlist *list, const char *text);

/* 1 when `text` is already in the list. */
int rcn_strlist_has(const rcn_strlist *list, const char *text);

/* Release every string and the array, and zero the struct. */
void rcn_strlist_free(rcn_strlist *list);

/* A jail request after validation. Every path is absolute with its symlinks resolved, because both
 * Seatbelt and Landlock judge the real location of a file, not the name it was reached by. */
typedef struct rcn_jail_plan {
  int32_t mode;        /* RCN_JAIL_* */
  int32_t network;     /* RCN_NET_* */
  rcn_strlist roots;   /* writable roots; a back end ignores them under RCN_JAIL_READ_ONLY */
  rcn_strlist guarded; /* protected paths; the tail of one may not exist yet */
  rcn_strlist hidden;  /* unreadable paths; the tail of one may not exist yet */
  rcn_strlist git;     /* not empty: nothing named `.git`, nor git's code paths, may be made or changed */
} rcn_jail_plan;

/* 1 when `path` is `dir` itself or lies beneath it. Both are resolved absolute paths. */
int rcn_jail_path_within(const char *path, const char *dir);

/* Resolve `candidate` and add it to `dirs` as a temp directory the command may write to. A
 * candidate that is NULL, relative, missing, not a directory, the filesystem root, or already
 * listed is skipped without error: skipping only ever makes the jail tighter. Returns 0, or -1
 * when memory runs out. */
int rcn_jail_add_temp_dir(rcn_strlist *dirs, const char *candidate);

/* ---- the per-OS back end: exactly one implementation is compiled in ---- */

/* Fill every field of `caps`. Must not fail and must not change the process. */
void rcn_jail_os_probe(rcn_jail_caps *caps);

/* Called by rcn_jail_wrap after the generic capability checks. RCN_OK when this back end can
 * enforce every part of `plan`, RCN_E_UNSUPPORTED when it cannot. */
rcn_status rcn_jail_os_check(const rcn_jail_plan *plan);

/* Confine the calling process, which must be single-threaded. Returns 0 once the whole plan is
 * in force. Returns -1 with a one-line reason in `why` otherwise; the process may then be partly
 * confined and must not go on to run the command. */
int rcn_jail_os_apply(const rcn_jail_plan *plan, char *why, size_t why_cap);

#endif /* RCN_JAIL_INTERNAL_H */
