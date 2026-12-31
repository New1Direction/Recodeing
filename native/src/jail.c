/*
 * The booth, portable half.
 *
 *   rcn_jail_wrap  turns a request into the launcher command line
 *                      self_exe __jail --mode ro|rw --net deny|loopback|allow
 *                               [--rw ROOT]... [--link DIRECTORY]... [--ro PROTECTED]...
 *                               [--hide UNREADABLE]... [--git ROOT]... [--home HOME] [--keep IN_HOME]...
 *                               [--no-port PORT]... [--no-socket SOCKET]... -- argv...
 *   rcn_jail_main  runs in that re-executed, single-threaded process: it reads the options back,
 *                  confines itself through the per-OS back end, then execs the command.
 *
 * Every path is its own argv element, so no path can be mistaken for an option or for the end of
 * the options. The launcher resolves each path again instead of trusting what it was handed, so a
 * command line written by hand is still judged by where it really points.
 *
 * What a path leads to can be the doing of an earlier command. A link on the way to a writable
 * root therefore counts only when it lies where the command may not write. wrap notes where each
 * one lies (--link), and the launcher decides, because only it knows the command's TMPDIR.
 */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

#include "jail_internal.h"

#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define JAIL_VERB "__jail"
#define EXIT_NOT_CONFINED 126
#define EXIT_NOT_EXECUTED 127
#define WHY_MAX 512
/* More roots, or more protected paths, than any real project lists. Each new path is compared
 * with every earlier one, so without a ceiling a hostile list would buy minutes of work. */
#define JAIL_MAX_PATHS 4096u
/* More links than on any real path. The system gives up at about as many. */
#define JAIL_MAX_LINKS 40u

/* ---- string lists ------------------------------------------------------------------------ */

int rcn_strlist_add(rcn_strlist *list, const char *text) {
  if (list->len + 2 > list->cap) { /* the new string and the terminating NULL */
    size_t cap = list->cap ? list->cap * 2 : 8;
    if (cap > SIZE_MAX / sizeof(char *)) return -1;
    char **grown = (char **)realloc(list->items, cap * sizeof(char *));
    if (grown == NULL) return -1;
    list->items = grown;
    list->cap = cap;
  }
  char *copy = strdup(text);
  if (copy == NULL) return -1;
  list->items[list->len++] = copy;
  list->items[list->len] = NULL;
  return 0;
}

int rcn_strlist_has(const rcn_strlist *list, const char *text) {
  for (size_t i = 0; i < list->len; i++) {
    if (strcmp(list->items[i], text) == 0) return 1;
  }
  return 0;
}

void rcn_strlist_free(rcn_strlist *list) {
  for (size_t i = 0; i < list->len; i++) free(list->items[i]);
  free(list->items);
  list->items = NULL;
  list->len = 0;
  list->cap = 0;
}

static void plan_free(rcn_jail_plan *plan) {
  rcn_strlist_free(&plan->roots);
  rcn_strlist_free(&plan->links);
  rcn_strlist_free(&plan->guarded);
  rcn_strlist_free(&plan->hidden);
  rcn_strlist_free(&plan->git);
  rcn_strlist_free(&plan->home);
  rcn_strlist_free(&plan->kept);
  rcn_strlist_free(&plan->ports);
  rcn_strlist_free(&plan->sockets);
}

/* ---- paths ------------------------------------------------------------------------------- */

int rcn_jail_path_within(const char *path, const char *dir) {
  size_t n = strlen(dir);
  if (strncmp(path, dir, n) != 0) return 0;
  if (n > 0 && dir[n - 1] == '/') return 1; /* dir is "/" */
  return path[n] == '\0' || path[n] == '/';
}

int rcn_jail_within_any(const char *path, const rcn_strlist *dirs) {
  for (size_t i = 0; i < dirs->len; i++) {
    if (rcn_jail_path_within(path, dirs->items[i])) return 1;
  }
  return 0;
}

const char *rcn_jail_home_in_a_root(const rcn_jail_plan *plan) {
  if (plan->mode != RCN_JAIL_WORKSPACE_WRITE || plan->home.len == 0) return NULL;
  const char *home = plan->home.items[0];
  return rcn_jail_within_any(home, &plan->roots) ? home : NULL;
}

const char *rcn_jail_loose_link(const rcn_strlist *links, const rcn_jail_plan *plan, const rcn_strlist *temps) {
  for (size_t i = 0; i < links->len; i++) {
    const char *dir = links->items[i];
    int in_root = plan->mode == RCN_JAIL_WORKSPACE_WRITE && rcn_jail_within_any(dir, &plan->roots);
    if (in_root || rcn_jail_within_any(dir, temps)) return dir;
  }
  return NULL;
}

/* Add a path to a list of the plan, once. A list that would grow past JAIL_MAX_PATHS distinct
 * paths is RCN_E_UNSUPPORTED. */
static rcn_status list_once(rcn_strlist *list, const char *path) {
  if (rcn_strlist_has(list, path)) return RCN_OK;
  if (list->len >= JAIL_MAX_PATHS) return RCN_E_UNSUPPORTED;
  return rcn_strlist_add(list, path) == 0 ? RCN_OK : RCN_E_NOMEM;
}

static rcn_status unresolved(int err) {
  if (err == ENOMEM) return RCN_E_NOMEM;
  rcn_set_errno(err);
  return RCN_E_INVAL;
}

/* A copy of `path`, which has no link in it, spelled as it is on the disk. */
static rcn_status as_on_disk(const char *path, char **out) {
  if (path[0] == '\0') path = "/";
#ifdef __APPLE__
  *out = realpath(path, NULL); /* the usual volume takes a name in any case */
#else
  *out = strdup(path);
#endif
  return *out != NULL ? RCN_OK : unresolved(errno);
}

/* Follow `path` to where it leads, as realpath does, and add the directory that each link on the
 * way lies in to `links`. */
static rcn_status follow(const char *path, char **out, rcn_strlist *links) {
  char at[PATH_MAX] = ""; /* as far as it has led: no link in it, and empty for the root */
  char rest[PATH_MAX];    /* what is left of the way */
  char next[PATH_MAX], target[PATH_MAX];
  unsigned followed = 0;
  if (path[0] != '/' && getcwd(at, sizeof at) == NULL) return unresolved(errno);
  if (strcmp(at, "/") == 0) at[0] = '\0';
  if (snprintf(rest, sizeof rest, "%s", path) >= (int)sizeof rest) return unresolved(ENAMETOOLONG);
  for (;;) {
    const char *name = rest + strspn(rest, "/");
    size_t len = strcspn(name, "/");
    const char *after = name + len;
    if (len == 0) return as_on_disk(at, out);
    ssize_t size = -1; /* the length of the link's target, and -1 when this is no link */
    if (len == 2 && strncmp(name, "..", len) == 0) {
      char *slash = strrchr(at, '/');
      if (slash != NULL) *slash = '\0';
    } else if (len != 1 || name[0] != '.') {
      int written = snprintf(next, sizeof next, "%s/%.*s", at, (int)len, name);
      if (written < 0 || (size_t)written >= sizeof next) return unresolved(ENAMETOOLONG);
      size = readlink(next, target, sizeof target - 1);
      if (size < 0 && errno != EINVAL) return unresolved(errno);
      if (size < 0) memcpy(at, next, strlen(next) + 1);
    }
    if (size < 0) {
      memmove(rest, after, strlen(after) + 1);
      continue;
    }
    if (++followed > JAIL_MAX_LINKS) return unresolved(ELOOP);
    char *dir = NULL;
    rcn_status status = as_on_disk(at, &dir);
    if (status == RCN_OK) status = list_once(links, dir);
    free(dir);
    if (status != RCN_OK) return status;
    target[size] = '\0';
    if (snprintf(next, sizeof next, "%s%s", target, after) >= (int)sizeof next) return unresolved(ENAMETOOLONG);
    memcpy(rest, next, strlen(next) + 1);
    if (target[0] == '/') at[0] = '\0';
  }
}

int rcn_jail_add_temp_dir(const rcn_jail_plan *plan, rcn_strlist *dirs, const char *candidate) {
  if (candidate == NULL || candidate[0] != '/') return 0;
  char *real = NULL;
  rcn_strlist links = {0};
  rcn_status status = follow(candidate, &real, &links);
  struct stat st;
  /* TMPDIR comes from the environment. It must not be able to hand the command the whole disk. */
  int usable = status == RCN_OK && strcmp(real, "/") != 0 && stat(real, &st) == 0 && S_ISDIR(st.st_mode) &&
               rcn_jail_loose_link(&links, plan, dirs) == NULL;
  /* A link in the very directory that it leads to could be changed as well. */
  for (size_t i = 0; usable && i < links.len; i++) usable = !rcn_jail_path_within(links.items[i], real);
  if (usable) status = list_once(dirs, real);
  rcn_strlist_free(&links);
  free(real);
  return status == RCN_E_NOMEM ? -1 : 0;
}

/* realpath into a fresh string. A path that cannot be resolved is RCN_E_INVAL, with the reason in
 * the thread's last errno. */
static rcn_status resolve_existing(const char *path, char **out) {
  char *real = realpath(path, NULL);
  if (real == NULL) {
    if (errno == ENOMEM) return RCN_E_NOMEM;
    rcn_set_errno(errno);
    return RCN_E_INVAL;
  }
  *out = real;
  return RCN_OK;
}

/* Copy path[0..len) without trailing slashes. "/" stays "/", and nothing at all becomes ".". */
static char *prefix_copy(const char *path, size_t len) {
  while (len > 1 && path[len - 1] == '/') len--;
  if (len == 0) return strdup(".");
  char *copy = (char *)malloc(len + 1);
  if (copy == NULL) return NULL;
  memcpy(copy, path, len);
  copy[len] = '\0';
  return copy;
}

/* Where the last component of path[0..len) begins, trailing slashes not counted. */
static size_t last_component_start(const char *path, size_t len) {
  while (len > 0 && path[len - 1] == '/') len--;
  while (len > 0 && path[len - 1] != '/') len--;
  return len;
}

/* Join the components of `tail` (which do not exist on disk) onto the resolved `real`. */
static rcn_status append_missing_tail(const char *real, const char *tail, char **out) {
  rcn_buf joined = {0};
  rcn_status status = rcn_buf_append_str(&joined, real) == 0 ? RCN_OK : RCN_E_NOMEM;
  while (status == RCN_OK && *tail != '\0') {
    size_t len = strcspn(tail, "/");
    if (len == 2 && tail[0] == '.' && tail[1] == '.') {
      /* ".." after a directory that is not there cannot be resolved, and guessing would put the
       * protection on the wrong path. */
      status = RCN_E_INVAL;
    } else if (len > 0 && !(len == 1 && tail[0] == '.')) {
      int need_slash = joined.ptr[joined.len - 1] != '/';
      if ((need_slash && rcn_buf_append_byte(&joined, '/') != 0) || rcn_buf_append(&joined, tail, len) != 0) {
        status = RCN_E_NOMEM;
      }
    }
    tail += len;
    while (*tail == '/') tail++;
  }
  if (status == RCN_OK) {
    *out = strdup((const char *)joined.ptr);
    if (*out == NULL) status = RCN_E_NOMEM;
  }
  rcn_buf_free(&joined);
  return status;
}

/* Resolve a path whose tail may not exist yet (a protected path can name something the command
 * must not be the first to create). The longest prefix that exists goes through realpath; the
 * missing components are appended as written. */
static rcn_status resolve_lenient(const char *path, char **out) {
  size_t tail_at = strlen(path);
  char *real = NULL;
  while (real == NULL) {
    char *prefix = prefix_copy(path, tail_at);
    if (prefix == NULL) return RCN_E_NOMEM;
    real = realpath(prefix, NULL);
    int err = errno;
    struct stat st;
    /* A name that exists but does not resolve is a dangling symlink. Whoever creates its target
     * decides where the rest of the path lands, so no rule written now could protect it. */
    if (real == NULL && err == ENOENT && lstat(prefix, &st) == 0) err = ELOOP;
    free(prefix);
    if (real != NULL) break;
    if (err == ENOMEM) return RCN_E_NOMEM;
    size_t shorter = last_component_start(path, tail_at);
    int exhausted = tail_at == 0 || (shorter == 0 && path[0] == '/');
    if ((err != ENOENT && err != ENOTDIR) || exhausted) {
      rcn_set_errno(err);
      return RCN_E_INVAL;
    }
    tail_at = shorter;
  }
  rcn_status status = append_missing_tail(real, path + tail_at, out);
  free(real);
  return status;
}

/* Resolve one path and add it to a list of the plan, once. */
static rcn_status plan_add(rcn_strlist *list, const char *path, int must_exist) {
  if (path[0] == '\0') return RCN_E_INVAL;
  char *resolved = NULL;
  rcn_status status = must_exist ? resolve_existing(path, &resolved) : resolve_lenient(path, &resolved);
  if (status != RCN_OK) return status;
  status = list_once(list, resolved);
  free(resolved);
  return status;
}

/* Resolve a path of the home folder that is kept, and add it to the plan, once. Its last name is not followed: when
 * that is a link, the link is what stays. */
static rcn_status plan_add_kept(rcn_jail_plan *plan, const char *path) {
  size_t end = strlen(path);
  size_t name = last_component_start(path, end);
  const char *last = path + name;
  if (path[0] != '/' || *last == '\0' || strcmp(last, ".") == 0 || strcmp(last, "..") == 0) return RCN_E_INVAL;
  char *above = prefix_copy(path, name), *real = NULL, *joined = NULL;
  if (above == NULL) return RCN_E_NOMEM;
  rcn_status status = resolve_lenient(above, &real);
  if (status == RCN_OK) status = append_missing_tail(real, last, &joined);
  if (status == RCN_OK) status = list_once(&plan->kept, joined);
  free(above);
  free(real);
  free(joined);
  return status;
}

/* Add a writable root. The directories of the links that led to it are kept beside it, because
 * only the launcher knows every place where the command may write. */
static rcn_status plan_add_root(rcn_jail_plan *plan, const char *path) {
  char *real = NULL;
  rcn_status status = path[0] != '\0' ? follow(path, &real, &plan->links) : RCN_E_INVAL;
  if (status == RCN_OK) status = list_once(&plan->roots, real);
  free(real);
  return status;
}

/* Add a root that was resolved before. No link is followed to it now: one that is on the way took the place of a
 * directory since. Only the system makes any in "/", such as /tmp on macOS. */
static rcn_status plan_add_resolved(rcn_jail_plan *plan, const char *path) {
  char *real = NULL;
  rcn_strlist links = {0};
  rcn_status status = path[0] != '\0' ? follow(path, &real, &links) : RCN_E_INVAL;
  for (size_t i = 0; status == RCN_OK && i < links.len; i++) {
    if (strcmp(links.items[i], "/") != 0) status = unresolved(ELOOP);
  }
  if (status == RCN_OK) status = list_once(&plan->roots, real);
  rcn_strlist_free(&links);
  free(real);
  return status;
}

/* Add a refused port, written as nothing but its decimal digits: the text goes into the profile. */
static rcn_status plan_add_port(rcn_jail_plan *plan, const char *text) {
  size_t len = strlen(text);
  if (len == 0 || len > 5 || strspn(text, "0123456789") != len) return RCN_E_INVAL;
  unsigned long port = strtoul(text, NULL, 10);
  if (port == 0 || port > 65535) return RCN_E_INVAL;
  char digits[8];
  snprintf(digits, sizeof digits, "%lu", port);
  return list_once(&plan->ports, digits);
}

/* ---- the option encoding ----------------------------------------------------------------- */

typedef struct choice {
  const char *word;
  int32_t value;
} choice;

static const choice MODES[] = {{"ro", RCN_JAIL_READ_ONLY}, {"rw", RCN_JAIL_WORKSPACE_WRITE}};
static const choice NETWORKS[] = {{"deny", RCN_NET_DENY}, {"loopback", RCN_NET_LOOPBACK}, {"allow", RCN_NET_ALLOW}};
#define COUNT(table) (sizeof(table) / sizeof((table)[0]))

/* The word for a value, or NULL when the value is not one of the table's. */
static const char *choice_word(const choice *table, size_t count, int32_t value) {
  for (size_t i = 0; i < count; i++) {
    if (table[i].value == value) return table[i].word;
  }
  return NULL;
}

static int choice_value(const choice *table, size_t count, const char *word, int32_t *out) {
  for (size_t i = 0; i < count; i++) {
    if (strcmp(table[i].word, word) == 0) {
      *out = table[i].value;
      return 0;
    }
  }
  return -1;
}

static int plan_is_complete(const rcn_jail_plan *plan) {
  return choice_word(MODES, COUNT(MODES), plan->mode) != NULL &&
         choice_word(NETWORKS, COUNT(NETWORKS), plan->network) != NULL;
}

static int add_pair(rcn_strlist *out, const char *name, const char *value) {
  return rcn_strlist_add(out, name) != 0 || rcn_strlist_add(out, value) != 0 ? -1 : 0;
}

static rcn_status encode(const char *self_exe, const rcn_jail_plan *plan, const char *const *argv, rcn_strlist *out) {
  int bad = rcn_strlist_add(out, self_exe) != 0 || rcn_strlist_add(out, JAIL_VERB) != 0 ||
            add_pair(out, "--mode", choice_word(MODES, COUNT(MODES), plan->mode)) != 0 ||
            add_pair(out, "--net", choice_word(NETWORKS, COUNT(NETWORKS), plan->network)) != 0;
  for (size_t i = 0; !bad && i < plan->roots.len; i++) bad = add_pair(out, "--rw", plan->roots.items[i]) != 0;
  for (size_t i = 0; !bad && i < plan->links.len; i++) bad = add_pair(out, "--link", plan->links.items[i]) != 0;
  for (size_t i = 0; !bad && i < plan->guarded.len; i++) bad = add_pair(out, "--ro", plan->guarded.items[i]) != 0;
  for (size_t i = 0; !bad && i < plan->hidden.len; i++) bad = add_pair(out, "--hide", plan->hidden.items[i]) != 0;
  for (size_t i = 0; !bad && i < plan->git.len; i++) bad = add_pair(out, "--git", plan->git.items[i]) != 0;
  for (size_t i = 0; !bad && i < plan->home.len; i++) bad = add_pair(out, "--home", plan->home.items[i]) != 0;
  for (size_t i = 0; !bad && i < plan->kept.len; i++) bad = add_pair(out, "--keep", plan->kept.items[i]) != 0;
  for (size_t i = 0; !bad && i < plan->ports.len; i++) bad = add_pair(out, "--no-port", plan->ports.items[i]) != 0;
  for (size_t i = 0; !bad && i < plan->sockets.len; i++) bad = add_pair(out, "--no-socket", plan->sockets.items[i]) != 0;
  bad = bad || rcn_strlist_add(out, "--") != 0;
  for (size_t i = 0; !bad && argv[i] != NULL; i++) bad = rcn_strlist_add(out, argv[i]) != 0;
  return bad ? RCN_E_NOMEM : RCN_OK;
}

/* ---- wrap -------------------------------------------------------------------------------- */

static rcn_status plan_from_opts(const rcn_jail_opts *opts, rcn_jail_plan *plan) {
  /* Fields beyond the caller's struct_size read as zero, so a caller built against an older
   * header keeps working when fields are added. */
  rcn_jail_opts known;
  memset(&known, 0, sizeof known);
  size_t given = opts->struct_size < sizeof known ? opts->struct_size : sizeof known;
  memcpy(&known, opts, given);

  plan->mode = known.mode;
  plan->network = known.network;
  if (!plan_is_complete(plan)) return RCN_E_INVAL;
  rcn_status status = known.project_root != NULL ? plan_add_resolved(plan, known.project_root) : RCN_OK;
  for (const char *const *p = known.writable_roots; status == RCN_OK && p != NULL && *p != NULL; p++) {
    status = plan_add_root(plan, *p);
  }
  for (const char *const *p = known.protected_paths; status == RCN_OK && p != NULL && *p != NULL; p++) {
    status = plan_add(&plan->guarded, *p, 0);
  }
  for (const char *const *p = known.unreadable_paths; status == RCN_OK && p != NULL && *p != NULL; p++) {
    status = plan_add(&plan->hidden, *p, 0);
  }
  if (status == RCN_OK && known.git_guard_root != NULL) status = plan_add(&plan->git, known.git_guard_root, 1);
  if (status == RCN_OK && known.home_root != NULL) status = plan_add(&plan->home, known.home_root, 1);
  for (const char *const *p = known.home_kept; status == RCN_OK && known.home_root != NULL && p != NULL && *p != NULL; p++) {
    status = plan_add_kept(plan, *p);
  }
  for (const uint16_t *p = known.refused_ports; status == RCN_OK && p != NULL && *p != 0; p++) {
    char digits[8];
    snprintf(digits, sizeof digits, "%u", (unsigned)*p);
    status = plan_add_port(plan, digits);
  }
  for (const char *const *p = known.refused_sockets; status == RCN_OK && p != NULL && *p != NULL; p++) {
    status = plan_add(&plan->sockets, *p, 0);
  }
  return status;
}

static rcn_status check_enforceable(const rcn_jail_plan *plan) {
  rcn_jail_caps caps;
  memset(&caps, 0, sizeof caps);
  rcn_jail_os_probe(&caps);
  /* Both modes confine writes, so a machine that cannot do that cannot run any booth. */
  if (!caps.fs_confine) return RCN_E_UNSUPPORTED;
  if (plan->network == RCN_NET_DENY && !caps.net_deny) return RCN_E_UNSUPPORTED;
  if (plan->network == RCN_NET_LOOPBACK && !caps.net_loopback) return RCN_E_UNSUPPORTED;
  if (plan->hidden.len > 0 && !caps.hide_reads) return RCN_E_UNSUPPORTED;
  if (plan->ports.len + plan->sockets.len > 0 && !caps.net_refuse) return RCN_E_UNSUPPORTED;
  return rcn_jail_os_check(plan);
}

rcn_status rcn_jail_probe(rcn_jail_caps *out) {
  if (out == NULL) return RCN_E_INVAL;
  memset(out, 0, sizeof *out);
  rcn_jail_os_probe(out);
  return RCN_OK;
}

rcn_status rcn_jail_wrap(const char *self_exe, const rcn_jail_opts *opts, const char *const *argv, char ***out_argv) {
  if (out_argv == NULL) return RCN_E_INVAL;
  *out_argv = NULL;
  if (self_exe == NULL || self_exe[0] == '\0' || opts == NULL || argv == NULL || argv[0] == NULL) return RCN_E_INVAL;

  rcn_jail_plan plan = {0};
  rcn_strlist out = {0};
  rcn_status status = plan_from_opts(opts, &plan);
  if (status == RCN_OK) status = check_enforceable(&plan);
  if (status == RCN_OK) status = encode(self_exe, &plan, argv, &out);
  plan_free(&plan);
  if (status != RCN_OK) {
    rcn_strlist_free(&out);
    return status;
  }
  *out_argv = out.items;
  return RCN_OK;
}

void rcn_argv_free(char **argv) {
  if (argv == NULL) return;
  for (char **p = argv; *p != NULL; p++) free(*p);
  free(argv);
}

/* ---- the launcher ------------------------------------------------------------------------ */

/* Read one `name value` pair into the plan. Returns 0, or -1 with the reason in `why`. */
static int launcher_option(rcn_jail_plan *plan, const char *name, const char *value, char *why, size_t cap) {
  rcn_status status = RCN_OK;
  rcn_set_errno(0);
  if (strcmp(name, "--mode") == 0) {
    if (choice_value(MODES, COUNT(MODES), value, &plan->mode) != 0) status = RCN_E_INVAL;
  } else if (strcmp(name, "--net") == 0) {
    if (choice_value(NETWORKS, COUNT(NETWORKS), value, &plan->network) != 0) status = RCN_E_INVAL;
  } else if (strcmp(name, "--rw") == 0) {
    status = plan_add_resolved(plan, value);
  } else if (strcmp(name, "--link") == 0) {
    status = list_once(&plan->links, value); /* as it was then: followed again it could lead elsewhere */
  } else if (strcmp(name, "--ro") == 0) {
    status = plan_add(&plan->guarded, value, 0);
  } else if (strcmp(name, "--hide") == 0) {
    status = plan_add(&plan->hidden, value, 0);
  } else if (strcmp(name, "--git") == 0) {
    status = plan_add(&plan->git, value, 1);
  } else if (strcmp(name, "--home") == 0) {
    status = plan->home.len == 0 ? plan_add(&plan->home, value, 1) : RCN_E_INVAL;
  } else if (strcmp(name, "--keep") == 0) {
    status = plan_add_kept(plan, value);
  } else if (strcmp(name, "--no-port") == 0) {
    status = plan_add_port(plan, value);
  } else if (strcmp(name, "--no-socket") == 0) {
    status = plan_add(&plan->sockets, value, 0);
  } else {
    snprintf(why, cap, "unknown option %s", name);
    return -1;
  }
  if (status == RCN_OK) return 0;
  if (status == RCN_E_NOMEM) {
    snprintf(why, cap, "out of memory");
  } else if (status == RCN_E_UNSUPPORTED) {
    snprintf(why, cap, "%s was given more than %u times", name, JAIL_MAX_PATHS);
  } else if (rcn_last_errno() == ELOOP) {
    snprintf(why, cap, "a link took the place of %s or of a folder above it", value);
  } else if (rcn_last_errno() != 0) {
    snprintf(why, cap, "%s %s: %s", name, value, strerror(rcn_last_errno()));
  } else {
    snprintf(why, cap, "%s %s is not valid", name, value);
  }
  return -1;
}

/* Turn the launcher's argv back into a plan and find the command. Returns 0, or -1 with the
 * reason in `why`. */
static int launcher_parse(int argc, char **argv, rcn_jail_plan *plan, char ***command, char *why, size_t cap) {
  if (argc < 2 || argv == NULL || strcmp(argv[1], JAIL_VERB) != 0) {
    snprintf(why, cap, "not a %s invocation", JAIL_VERB);
    return -1;
  }
  plan->mode = 0;     /* neither is a valid value: both options must be given */
  plan->network = -1;
  int i = 2;
  for (; i < argc && strcmp(argv[i], "--") != 0; i += 2) {
    if (i + 1 >= argc) {
      snprintf(why, cap, "option %s has no value", argv[i]);
      return -1;
    }
    if (launcher_option(plan, argv[i], argv[i + 1], why, cap) != 0) return -1;
  }
  if (i >= argc) {
    snprintf(why, cap, "no -- before the command");
  } else if (i + 1 >= argc) {
    snprintf(why, cap, "no command after --");
  } else if (!plan_is_complete(plan)) {
    snprintf(why, cap, "--mode and --net are both required");
  } else {
    *command = argv + i + 1;
    return 0;
  }
  return -1;
}

/* The one line the header promises. A path may contain a newline, so control characters are
 * replaced; one write keeps the line whole when stderr is shared with other processes. */
static void report(const char *why) {
  char line[WHY_MAX + 32];
  int formatted = snprintf(line, sizeof line, "recode jail: %s", why);
  if (formatted < 0) return;
  size_t len = (size_t)formatted < sizeof line - 1 ? (size_t)formatted : sizeof line - 2;
  for (size_t i = 0; i < len; i++) {
    unsigned char c = (unsigned char)line[i];
    if (c < 0x20 || c == 0x7f) line[i] = '?';
  }
  line[len++] = '\n';
  for (size_t done = 0; done < len;) {
    ssize_t n = write(STDERR_FILENO, line + done, len - done);
    if (n < 0 && errno != EINTR) return;
    if (n > 0) done += (size_t)n;
  }
}

rcn_status rcn_jail_signal(const char *root, int32_t signo, uint32_t *found) {
  if (found == NULL) return RCN_E_INVAL;
  *found = 0;
  if (root == NULL || signo < 0) return RCN_E_INVAL;
  char *real = NULL;
  rcn_status status = resolve_existing(root, &real);
  if (status == RCN_OK) status = rcn_jail_os_signal(real, signo, found);
  free(real);
  return status;
}

int rcn_jail_main(int argc, char **argv) {
  rcn_jail_plan plan = {0};
  char **command = NULL;
  char why[WHY_MAX] = "";
  int code = EXIT_NOT_CONFINED;
  /* The command is reached only through a successful rcn_jail_os_apply: there is no path on
   * which it runs without the jail in force. */
  if (launcher_parse(argc, argv, &plan, &command, why, sizeof why) == 0 &&
      rcn_jail_os_apply(&plan, why, sizeof why) == 0) {
    rcn_jail_mark(&plan);
    execvp(command[0], command);
    snprintf(why, sizeof why, "cannot execute %s: %s", command[0], strerror(errno));
    code = EXIT_NOT_EXECUTED;
  }
  plan_free(&plan);
  report(why);
  return code;
}

/* ---- an OS with no back end -------------------------------------------------------------- */

#if !defined(__APPLE__) && !defined(__linux__)
void rcn_jail_os_probe(rcn_jail_caps *caps) {
  caps->fs_confine = 0;
  caps->net_deny = 0;
  caps->net_loopback = 0;
  caps->hide_reads = 0;
  caps->net_refuse = 0;
  snprintf(caps->mechanism, sizeof caps->mechanism, "none");
  snprintf(caps->detail, sizeof caps->detail, "no sandbox mechanism is implemented for this operating system");
}

rcn_status rcn_jail_os_check(const rcn_jail_plan *plan) {
  (void)plan;
  return RCN_E_UNSUPPORTED;
}

int rcn_jail_os_apply(const rcn_jail_plan *plan, char *why, size_t why_cap) {
  (void)plan;
  snprintf(why, why_cap, "no sandbox mechanism is implemented for this operating system");
  return -1;
}
#endif
