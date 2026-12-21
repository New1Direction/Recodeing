/*
 * The booth, portable half.
 *
 *   rcn_jail_wrap  turns a request into the launcher command line
 *                      self_exe __jail --mode ro|rw --net deny|loopback|allow
 *                               [--rw ROOT]... [--ro PROTECTED]... [--hide UNREADABLE]...
 *                               [--git ROOT]... -- argv...
 *   rcn_jail_main  runs in that re-executed, single-threaded process: it reads the options back,
 *                  confines itself through the per-OS back end, then execs the command.
 *
 * Every path is its own argv element, so no path can be mistaken for an option or for the end of
 * the options. The launcher resolves each path again instead of trusting what it was handed: a
 * command line written by hand, or a directory swapped for a symlink between wrap and launch, is
 * still judged by where it really points.
 */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

#include "jail_internal.h"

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
  rcn_strlist_free(&plan->guarded);
  rcn_strlist_free(&plan->hidden);
  rcn_strlist_free(&plan->git);
}

/* ---- paths ------------------------------------------------------------------------------- */

int rcn_jail_path_within(const char *path, const char *dir) {
  size_t n = strlen(dir);
  if (strncmp(path, dir, n) != 0) return 0;
  if (n > 0 && dir[n - 1] == '/') return 1; /* dir is "/" */
  return path[n] == '\0' || path[n] == '/';
}

int rcn_jail_add_temp_dir(rcn_strlist *dirs, const char *candidate) {
  if (candidate == NULL || candidate[0] != '/') return 0;
  char *real = realpath(candidate, NULL);
  if (real == NULL) return errno == ENOMEM ? -1 : 0;
  struct stat st;
  /* TMPDIR comes from the environment. It must not be able to hand the command the whole disk. */
  int usable = strcmp(real, "/") != 0 && stat(real, &st) == 0 && S_ISDIR(st.st_mode) &&
               !rcn_strlist_has(dirs, real);
  int rc = usable ? rcn_strlist_add(dirs, real) : 0;
  free(real);
  return rc;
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

/* Resolve one path and add it to a list of the plan, once. A list that would grow past
 * JAIL_MAX_PATHS distinct paths is RCN_E_UNSUPPORTED. */
static rcn_status plan_add(rcn_strlist *list, const char *path, int must_exist) {
  if (path[0] == '\0') return RCN_E_INVAL;
  char *resolved = NULL;
  rcn_status status = must_exist ? resolve_existing(path, &resolved) : resolve_lenient(path, &resolved);
  if (status != RCN_OK) return status;
  if (!rcn_strlist_has(list, resolved)) {
    if (list->len >= JAIL_MAX_PATHS) {
      status = RCN_E_UNSUPPORTED;
    } else if (rcn_strlist_add(list, resolved) != 0) {
      status = RCN_E_NOMEM;
    }
  }
  free(resolved);
  return status;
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
  for (size_t i = 0; !bad && i < plan->guarded.len; i++) bad = add_pair(out, "--ro", plan->guarded.items[i]) != 0;
  for (size_t i = 0; !bad && i < plan->hidden.len; i++) bad = add_pair(out, "--hide", plan->hidden.items[i]) != 0;
  for (size_t i = 0; !bad && i < plan->git.len; i++) bad = add_pair(out, "--git", plan->git.items[i]) != 0;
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
  rcn_status status = RCN_OK;
  for (const char *const *p = known.writable_roots; status == RCN_OK && p != NULL && *p != NULL; p++) {
    status = plan_add(&plan->roots, *p, 1);
  }
  for (const char *const *p = known.protected_paths; status == RCN_OK && p != NULL && *p != NULL; p++) {
    status = plan_add(&plan->guarded, *p, 0);
  }
  for (const char *const *p = known.unreadable_paths; status == RCN_OK && p != NULL && *p != NULL; p++) {
    status = plan_add(&plan->hidden, *p, 0);
  }
  if (status == RCN_OK && known.git_guard_root != NULL) status = plan_add(&plan->git, known.git_guard_root, 1);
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
    status = plan_add(&plan->roots, value, 1);
  } else if (strcmp(name, "--ro") == 0) {
    status = plan_add(&plan->guarded, value, 0);
  } else if (strcmp(name, "--hide") == 0) {
    status = plan_add(&plan->hidden, value, 0);
  } else if (strcmp(name, "--git") == 0) {
    status = plan_add(&plan->git, value, 1);
  } else {
    snprintf(why, cap, "unknown option %s", name);
    return -1;
  }
  if (status == RCN_OK) return 0;
  if (status == RCN_E_NOMEM) {
    snprintf(why, cap, "out of memory");
  } else if (status == RCN_E_UNSUPPORTED) {
    snprintf(why, cap, "more than %u %s paths", JAIL_MAX_PATHS, name);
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

int rcn_jail_main(int argc, char **argv) {
  rcn_jail_plan plan = {0};
  char **command = NULL;
  char why[WHY_MAX] = "";
  int code = EXIT_NOT_CONFINED;
  /* The command is reached only through a successful rcn_jail_os_apply: there is no path on
   * which it runs without the jail in force. */
  if (launcher_parse(argc, argv, &plan, &command, why, sizeof why) == 0 &&
      rcn_jail_os_apply(&plan, why, sizeof why) == 0) {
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
