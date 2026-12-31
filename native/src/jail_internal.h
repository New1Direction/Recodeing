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
  rcn_strlist links;   /* the directory of each link on the way to a root: see rcn_jail_loose_link */
  rcn_strlist guarded; /* protected paths; the tail of one may not exist yet */
  rcn_strlist hidden;  /* unreadable paths; the tail of one may not exist yet */
  rcn_strlist git;     /* not empty: nothing named `.git`, nor git's code paths, may be made or changed */
  rcn_strlist home;    /* the person's home folder: empty, or one path */
  rcn_strlist kept;    /* more of it that stays as it is; the tail of one may not exist yet, or be a link */
  rcn_strlist ports;   /* refused ports, each as its decimal digits */
  rcn_strlist sockets; /* refused Unix sockets; the tail of one may not exist yet */
} rcn_jail_plan;

/* The home folder, when a writable root is it or holds it: then only a part of that root may be written, see home_root
 * in recode_native.h. NULL otherwise. */
const char *rcn_jail_home_in_a_root(const rcn_jail_plan *plan);

/* 1 when `path` is `dir` itself or lies beneath it. Both are resolved absolute paths. */
int rcn_jail_path_within(const char *path, const char *dir);

/* 1 when `path` is one of `dirs` or lies beneath one. */
int rcn_jail_within_any(const char *path, const rcn_strlist *dirs);

/* Resolve `candidate` and add it to `dirs` as a temp directory the command may write to. A
 * candidate that is NULL, relative, missing, not a directory, the filesystem root, already
 * listed, or reached through a link that a command could have made, is skipped without error:
 * skipping only ever makes the jail tighter. Returns 0, or -1 when memory runs out. */
int rcn_jail_add_temp_dir(const rcn_jail_plan *plan, rcn_strlist *dirs, const char *candidate);

/* Where a command may write is worked out again for each one, from names. A name can lead through
 * a link, and an earlier command could have made any link that lies where commands may write, to
 * have a later one write wherever it leads. Returns the directory of the first such link in
 * `links`, or NULL when there is none. `temps` are the temp directories of the command. */
const char *rcn_jail_loose_link(const rcn_strlist *links, const rcn_jail_plan *plan, const rcn_strlist *temps);
#define RCN_JAIL_LOOSE_LINK \
  "a link in %s leads to a writable folder, and a command could have made it; name the folder itself"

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

/* ---- which programs are in a jail: jail_inside.c ---- */

/* What a jail whose first writable root is `root` is known by. Whoever has it may be sent a signal, so
 * nothing else may ever have it. */
uint64_t rcn_jail_mark_of(const char *root);

/* The same as the name of a service, for a profile of Seatbelt. */
#define RCN_JAIL_MARK_CAP 32
void rcn_jail_mark_name(const char *root, char name[RCN_JAIL_MARK_CAP]);

/* Called by the launcher once the jail is in force: marks a process whose jail cannot carry the mark itself. */
void rcn_jail_mark(const rcn_jail_plan *plan);

/* rcn_jail_signal for a `root` that is resolved. *found is 0 before. */
rcn_status rcn_jail_os_signal(const char *root, int32_t signo, uint32_t *found);

#endif /* RCN_JAIL_INTERNAL_H */
