/* What the two test programs of the booth share: running a command in a jail, and the scratch tree
 * it runs in. Definitions are static, as in check.h. Moved unchanged out of test_jail.c. */
#ifndef RCN_JAIL_RUNNER_H
#define RCN_JAIL_RUNNER_H

#include "check.h"
#include "jail_helper.h"
#include "recode_native.h"

#include <errno.h>
#include <fcntl.h>
#include <ftw.h>
#include <limits.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

/* ============================================================================================
 * runner plumbing
 * ========================================================================================== */

typedef struct outcome {
  int exit_code; /* the exit status, or -signal when a signal ended the command */
  size_t len;
  char text[8192]; /* stdout and stderr together, NUL-terminated */
} outcome;

static char g_self[PATH_MAX]; /* this binary, absolute */
static char g_base[PATH_MAX]; /* the scratch tree, resolved */
static char g_root[PATH_MAX]; /* g_base/root: the writable root most tests use */
static rcn_jail_caps g_caps;
static int32_t g_net; /* the network setting for tests that are not about the network */
static outcome g_out; /* what the most recent command printed */

/* The jail the next in_jail() call asks for. */
static struct {
  int32_t mode;
  int32_t network;
  const char *const *roots;
  const char *const *guards;
  const char *const *hidden;
  const char *home;
  const char *const *kept;
  const uint16_t *ports;
  const char *const *sockets;
} g_jail;

/* What not every test program needs. */
#define UNUSED __attribute__((unused))

#define CMD(...) ((const char *const[]){__VA_ARGS__, NULL})
#define HELPER(...) CMD(g_self, "__helper", __VA_ARGS__)

static void remove_tree(void);

/* Build a test path without silently truncating it. On failure, leave the output untouched. */
static int join_path(char *out, size_t capacity, const char *base, const char *rel) {
  size_t base_len = strlen(base), rel_len = strlen(rel);
  if (base_len >= capacity || capacity - base_len < 2 || rel_len > capacity - base_len - 2) return -1;
  memcpy(out, base, base_len);
  out[base_len] = '/';
  memcpy(out + base_len + 1, rel, rel_len + 1);
  return 0;
}

static int scratch_pattern(char *out, size_t capacity, const char *executable) {
  const char *slash = strrchr(executable, '/');
  static const char suffix[] = "/jail-test-XXXXXX";
  if (slash == NULL) return -1;
  size_t prefix_len = (size_t)(slash - executable);
  if (prefix_len > capacity || sizeof suffix > capacity - prefix_len) return -1;
  memcpy(out, executable, prefix_len);
  memcpy(out + prefix_len, suffix, sizeof suffix);
  return 0;
}

static void require_join(char *out, size_t capacity, const char *base, const char *rel) {
  if (join_path(out, capacity, base, rel) != 0) {
    CHECK(0 && "test path is too long");
    remove_tree();
    exit(1);
  }
}

/* base + "/" + rel, in one of a few rotating buffers so several fit in one expression. The
 * result is only good until a few more calls have been made; use pin() for anything kept. */
static const char *at(const char *rel) {
  static char slots[8][PATH_MAX];
  static int next = 0;
  char *slot = slots[next++ % 8];
  require_join(slot, PATH_MAX, g_base, rel);
  return slot;
}

/* The same path in a buffer the caller owns. */
static const char *pin(char buf[PATH_MAX], const char *rel) {
  require_join(buf, PATH_MAX, g_base, rel);
  return buf;
}

/* Run argv[0] with stdout and stderr captured, no stdin, and a watchdog so a stuck command
 * fails the test instead of hanging it. */
static void run(const char *cwd, const char *const *argv, outcome *out) {
  int fds[2];
  out->exit_code = -1000;
  out->len = 0;
  out->text[0] = '\0';
  if (pipe(fds) != 0) return;
  pid_t pid = fork();
  if (pid < 0) {
    close(fds[0]);
    close(fds[1]);
    return;
  }
  if (pid == 0) {
    int null_fd = open("/dev/null", O_RDONLY);
    if (null_fd >= 0) dup2(null_fd, 0);
    if (null_fd > 2) close(null_fd); /* otherwise every command inherits a spare /dev/null */
    dup2(fds[1], 1);
    dup2(fds[1], 2);
    close(fds[0]);
    close(fds[1]);
    if (cwd != NULL && chdir(cwd) != 0) _exit(124);
    alarm(120);
    execv(argv[0], (char *const *)argv);
    _exit(125);
  }
  close(fds[1]);
  for (;;) {
    char chunk[1024];
    ssize_t n = read(fds[0], chunk, sizeof chunk);
    if (n < 0 && errno == EINTR) continue;
    if (n <= 0) break;
    size_t room = sizeof out->text - 1 - out->len;
    size_t keep = (size_t)n < room ? (size_t)n : room;
    memcpy(out->text + out->len, chunk, keep);
    out->len += keep;
  }
  out->text[out->len] = '\0';
  close(fds[0]);
  int status = 0;
  while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {
  }
  out->exit_code = WIFEXITED(status) ? WEXITSTATUS(status) : -WTERMSIG(status);
}

/* Wrap `cmd` in the jail described by g_jail and run it in `cwd`, leaving what it printed in
 * g_out. Returns the exit code, or -2000 when the wrap itself failed. */
static int in_jail_silently(const char *cwd, const char *const *cmd) {
  rcn_jail_opts opts = {.struct_size = sizeof opts,
                        .mode = g_jail.mode,
                        .network = g_jail.network,
                        .writable_roots = g_jail.roots,
                        .protected_paths = g_jail.guards,
                        .unreadable_paths = g_jail.hidden,
                        .home_root = g_jail.home,
                        .home_kept = g_jail.kept,
                        .refused_ports = g_jail.ports,
                        .refused_sockets = g_jail.sockets};
  char **argv = NULL;
  rcn_status status = rcn_jail_wrap(g_self, &opts, cmd, &argv);
  if (status != RCN_OK) {
    fprintf(stderr, "     wrap failed: %s\n", rcn_status_str(status));
    return -2000;
  }
  run(cwd, (const char *const *)argv, &g_out);
  rcn_argv_free(argv);
  return g_out.exit_code;
}

/* The same, but say why when the command neither worked nor was refused: 126 is "no jail", 124
 * and 125 are run() failing to start it, a negative code is a signal. */
static int in_jail_at(const char *cwd, const char *const *cmd) {
  int code = in_jail_silently(cwd, cmd);
  if (code == BROKEN || (code < 0 && code != -2000) || (code >= 124 && code <= 126)) {
    fprintf(stderr, "     exit %d: %s", code, g_out.len > 0 ? g_out.text : "\n");
  }
  return code;
}

static int in_jail(const char *const *cmd) { return in_jail_at(NULL, cmd); }

static void use_jail(int32_t mode, int32_t network, const char *const *roots, const char *const *guards) {
  g_jail.mode = mode;
  g_jail.network = network;
  g_jail.roots = roots;
  g_jail.guards = guards;
  g_jail.hidden = NULL;
  g_jail.home = NULL;
  g_jail.kept = NULL;
  g_jail.ports = NULL;
  g_jail.sockets = NULL;
}

UNUSED static int exists(const char *path) {
  struct stat st;
  return lstat(path, &st) == 0;
}

static void put_file(const char *path, const char *text) {
  FILE *f = fopen(path, "w");
  if (f == NULL) return;
  fputs(text, f);
  fclose(f);
}

UNUSED static int file_is(const char *path, const char *text) {
  char buf[256] = "";
  FILE *f = fopen(path, "r");
  if (f == NULL) return 0;
  size_t n = fread(buf, 1, sizeof buf - 1, f);
  fclose(f);
  buf[n] = '\0';
  return strcmp(buf, text) == 0;
}

/* 1 when the launcher printed exactly one line, and it is ours. */
UNUSED static int one_jail_line(const outcome *out) {
  const char *newline = strchr(out->text, '\n');
  return strncmp(out->text, "recode jail: ", 13) == 0 && newline != NULL && newline[1] == '\0';
}

/* 1 when `argv` runs and exits 0 outside any jail: the tool exists on this machine. */
UNUSED static int available(const char *const *argv) {
  outcome out;
  run(NULL, argv, &out);
  return out.exit_code == 0;
}

/* ============================================================================================
 * the scratch tree
 * ========================================================================================== */

/* A directory name that would close the string and add a rule if it were pasted into a profile. */
#define ODD_NAME "we ird 'q' (p) \\ \") (allow file-write*) (deny file-read* (literal \"x"

static int remove_entry(const char *path, const struct stat *st, int type, struct FTW *ftw) {
  (void)st;
  (void)type;
  (void)ftw;
  return remove(path);
}

static void remove_tree(void) {
  if (g_base[0] != '\0') nftw(g_base, remove_entry, 16, FTW_DEPTH | FTW_PHYS);
}

/* Build the tree. Returns 0, or -1 when the directory could not be made. */
static int make_tree(void) {
  char pattern[PATH_MAX];
  if (scratch_pattern(pattern, sizeof pattern, g_self) != 0) {
    errno = ENAMETOOLONG;
    return -1;
  }
  if (mkdtemp(pattern) == NULL || realpath(pattern, g_base) == NULL) return -1;
  pin(g_root, "root");
  int bad = mkdir(at("root"), 0755) != 0 || mkdir(at("outside"), 0755) != 0 || mkdir(at("tmp"), 0755) != 0 ||
            mkdir(at(ODD_NAME), 0755) != 0 || mkdir(at("root/.git"), 0755) != 0 ||
            mkdir(at("root/.git/hooks"), 0755) != 0 || symlink(at("root"), at("link")) != 0;
  put_file(at("root/file.txt"), "kept\n");
  put_file(at("root/locked.txt"), "locked\n");
  put_file(at("root/evil.txt"), "evil\n");
  put_file(at("root/.git/config"), "config\n");
  put_file(at("root/.git/hooks/pre-commit"), "original\n");
  put_file(at("outside/victim.txt"), "victim\n");
  put_file(at(ODD_NAME "/keep.txt"), "keep\n");
  /* Jailed commands get a TMPDIR of their own, so the tests do not depend on the caller's. */
  return bad || setenv("TMPDIR", at("tmp"), 1) != 0 ? -1 : 0;
}

/* 1 when the scratch tree sits inside a directory every jail keeps writable, which would make
 * "a write outside the roots fails" untestable. */
UNUSED static int tree_is_in_system_temp(void) {
  char real[PATH_MAX];
#ifdef __APPLE__
  char dir[PATH_MAX];
  size_t len = confstr(_CS_DARWIN_USER_TEMP_DIR, dir, sizeof dir);
  const char *temps[] = {len > 0 && len <= sizeof dir ? dir : NULL};
#else
  const char *temps[] = {"/tmp", "/dev/shm"};
#endif
  for (size_t i = 0; i < sizeof temps / sizeof temps[0]; i++) {
    if (temps[i] == NULL || realpath(temps[i], real) == NULL) continue;
    size_t n = strlen(real);
    if (strncmp(g_base, real, n) == 0 && (g_base[n] == '/' || g_base[n] == '\0')) return 1;
  }
  return 0;
}

static const char *const *roots_plain(void) {
  static const char *const roots[] = {g_root, NULL};
  return roots;
}

/* The first thing in main. A test program is its own launcher and its own helper: run as one of
 * them, or without a scratch tree, it ends with the code this returns. -1 means: run the tests. */
static int start_program(int argc, char **argv) {
  if (argc > 1 && strcmp(argv[1], "__jail") == 0) return rcn_jail_main(argc, argv);
  if (argc > 1 && strcmp(argv[1], "__helper") == 0) return helper_main(argc, argv);

  if (realpath(argv[0], g_self) == NULL || strrchr(g_self, '/') == NULL) {
    fprintf(stderr, "cannot find this binary from argv[0] (%s)\n", argv[0]);
    return 1;
  }
  if (make_tree() != 0) {
    fprintf(stderr, "cannot build the scratch tree next to %s: %s\n", g_self, strerror(errno));
    remove_tree();
    return 1;
  }
  rcn_jail_probe(&g_caps);
  g_net = g_caps.net_deny ? RCN_NET_DENY : RCN_NET_ALLOW;
  return -1;
}

#endif /* RCN_JAIL_RUNNER_H */
