/*
 * Tests for the booth. This binary is three programs in one:
 *
 *   test_jail                    the test runner
 *   test_jail __jail ...         the launcher (rcn_jail_main), exactly as the recode binary uses it
 *   test_jail __helper OP ARGS   one system call's worth of work, run as the jailed command so a
 *                                test can tell "the jail refused" (exit 1) from "it worked"
 *                                (exit 0) and from any other failure (exit 2)
 *
 * Jailed commands are started with plain fork/exec/waitpid; nothing here uses the proc module.
 * Everything is created under a mkdtemp directory next to the binary and removed at the end.
 */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#ifndef _DARWIN_C_SOURCE
#define _DARWIN_C_SOURCE
#endif

#include "check.h"
#include "recode_native.h"

#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <ftw.h>
#include <limits.h>
#include <netdb.h>
#include <netinet/in.h>
#include <pthread.h>
#include <signal.h>
#include <stddef.h>
#include <stdlib.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>
#ifdef __APPLE__
#include <sys/xattr.h>
#endif

enum { WORKED = 0, REFUSED = 1, BROKEN = 2 };

/* ============================================================================================
 * helper mode: runs inside the jail
 * ========================================================================================== */

/* Map a system call result to the helper's exit code. Seatbelt and seccomp refuse with EPERM,
 * Landlock with EACCES, and Landlock answers a forbidden rename or link with EXDEV. */
static int verdict(int rc) {
  if (rc >= 0) return WORKED;
  if (errno == EPERM || errno == EACCES || errno == EXDEV) return REFUSED;
  fprintf(stderr, "helper: %s\n", strerror(errno));
  return BROKEN;
}

static int helper_write(const char *path, int flags) {
  int fd = open(path, flags, 0644);
  if (fd < 0) return verdict(-1);
  int rc = write(fd, "jailed\n", 7) == 7 ? 0 : -1;
  int result = verdict(rc);
  close(fd);
  return result;
}

static int helper_read(const char *path) {
  char byte;
  int fd = open(path, O_RDONLY);
  if (fd < 0) return verdict(-1);
  int result = verdict(read(fd, &byte, 1) == 1 ? 0 : -1);
  close(fd);
  return result;
}

/* Create and remove a file in `dir` (NULL: the directory named by TMPDIR). */
static int helper_temp_file(const char *dir) {
  char path[PATH_MAX];
  if (dir == NULL) dir = getenv("TMPDIR");
  if (dir == NULL) return BROKEN;
  snprintf(path, sizeof path, "%s/recode-jail-XXXXXX", dir);
  int fd = mkstemp(path);
  if (fd < 0) return verdict(-1);
  close(fd);
  return verdict(unlink(path));
}

static int helper_system_temp(void) {
#ifdef __APPLE__
  char dir[PATH_MAX];
  size_t len = confstr(_CS_DARWIN_USER_TEMP_DIR, dir, sizeof dir);
  if (len == 0 || len > sizeof dir) return BROKEN;
  return helper_temp_file(dir);
#else
  return helper_temp_file("/tmp");
#endif
}

static int ipv4_address(const char *host, const char *port, struct sockaddr_in *addr) {
  memset(addr, 0, sizeof *addr);
  addr->sin_family = AF_INET;
  addr->sin_port = htons((uint16_t)atoi(port));
  return inet_pton(AF_INET, host, &addr->sin_addr) == 1 ? 0 : -1;
}

static int helper_ip(int type, const char *host, const char *port) {
  struct sockaddr_in addr;
  if (ipv4_address(host, port, &addr) != 0) return BROKEN;
  int fd = socket(AF_INET, type, 0);
  if (fd < 0) return verdict(-1);
  int result = verdict(connect(fd, (struct sockaddr *)&addr, sizeof addr));
  close(fd);
  return result;
}

/* Start a TCP connection without waiting for the answer. That is enough to learn whether the jail
 * lets the attempt leave, and it cannot hang on an address nobody answers at. */
static int helper_tcp_start(const char *host, const char *port) {
  struct sockaddr_in addr;
  if (ipv4_address(host, port, &addr) != 0) return BROKEN;
  int fd = socket(AF_INET, SOCK_STREAM, 0);
  if (fd < 0) return verdict(-1);
  int result = BROKEN;
  if (fcntl(fd, F_SETFL, O_NONBLOCK) == 0) {
    int rc = connect(fd, (struct sockaddr *)&addr, sizeof addr);
    result = rc == 0 || errno == EINPROGRESS ? WORKED : verdict(-1);
  }
  close(fd);
  return result;
}

/* Send one byte to an echo service on this machine and wait for it to come back. `connected` is
 * the usual way; without it (UDP only) the socket is left open to datagrams from anywhere. */
static int helper_echo(int type, int connected, const char *port) {
  struct sockaddr_in addr;
  struct timeval patience = {.tv_sec = 5, .tv_usec = 0};
  char byte = 'x';
  if (ipv4_address("127.0.0.1", port, &addr) != 0) return BROKEN;
  int fd = socket(AF_INET, type, 0);
  if (fd < 0) return verdict(-1);
  int result = BROKEN;
  if (setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &patience, sizeof patience) == 0) {
    if (connected) {
      result = verdict(connect(fd, (struct sockaddr *)&addr, sizeof addr));
      if (result == WORKED) result = verdict(send(fd, &byte, 1, 0) == 1 ? 0 : -1);
    } else {
      result = verdict(sendto(fd, &byte, 1, 0, (struct sockaddr *)&addr, sizeof addr) == 1 ? 0 : -1);
    }
    if (result == WORKED) result = verdict(recv(fd, &byte, 1, 0) == 1 ? 0 : -1);
  }
  close(fd);
  return result;
}

/* A socketpair never leaves the process tree: tools use one to talk to their own children. */
static int helper_socketpair(void) {
  int ends[2];
  char byte = 'x';
  if (socketpair(AF_UNIX, SOCK_STREAM, 0, ends) != 0) return verdict(-1);
  int result = verdict(write(ends[0], &byte, 1) == 1 && read(ends[1], &byte, 1) == 1 ? 0 : -1);
  close(ends[0]);
  close(ends[1]);
  return result;
}

/* Print the numbers of the descriptors above stderr that this process was started with. */
/* The descriptors this process inherited: open and without FD_CLOEXEC. One with FD_CLOEXEC was
 * opened by this process itself, since exec closes every descriptor that has the flag. On the
 * GitHub macOS runner each process opens such a socket at startup, but not inside Seatbelt, so
 * counting it would make a confined run look different for a reason that is not the launcher's. */
static int helper_fds(void) {
  for (int fd = 3; fd < 256; fd++) {
    int flags = fcntl(fd, F_GETFD);
    if (flags != -1 && (flags & FD_CLOEXEC) == 0) printf("%d ", fd);
  }
  printf("\n");
  return WORKED;
}

static int helper_cwd(void) {
  char here[PATH_MAX];
  if (getcwd(here, sizeof here) == NULL) return BROKEN;
  puts(here);
  return WORKED;
}

static int helper_unix_connect(const char *path) {
  struct sockaddr_un addr;
  memset(&addr, 0, sizeof addr);
  addr.sun_family = AF_UNIX;
  if (strlen(path) >= sizeof addr.sun_path) return BROKEN;
  strcpy(addr.sun_path, path);
  int fd = socket(AF_UNIX, SOCK_STREAM, 0);
  if (fd < 0) return verdict(-1);
  int result = verdict(connect(fd, (struct sockaddr *)&addr, sizeof addr));
  close(fd);
  return result;
}

/* Bind a Unix socket in `dir`, listen, and connect to it. The name is relative so that a deep
 * build directory cannot overflow sun_path. */
static int helper_unix_server(const char *dir) {
  struct sockaddr_un addr;
  memset(&addr, 0, sizeof addr);
  addr.sun_family = AF_UNIX;
  strcpy(addr.sun_path, "booth.sock");
  if (chdir(dir) != 0) return BROKEN;
  int fd = socket(AF_UNIX, SOCK_STREAM, 0);
  if (fd < 0) return verdict(-1);
  int result = verdict(bind(fd, (struct sockaddr *)&addr, sizeof addr));
  if (result == WORKED) {
    result = verdict(listen(fd, 1));
    if (result == WORKED) result = helper_unix_connect("booth.sock");
    unlink("booth.sock");
  }
  close(fd);
  return result;
}

/* Bind a TCP socket to `address` (host byte order) and listen. INADDR_ANY is what a server that
 * other machines can reach asks for. */
static int helper_listen(uint32_t address) {
  struct sockaddr_in addr;
  memset(&addr, 0, sizeof addr);
  addr.sin_family = AF_INET;
  addr.sin_addr.s_addr = htonl(address);
  int fd = socket(AF_INET, SOCK_STREAM, 0);
  if (fd < 0) return verdict(-1);
  int result = verdict(bind(fd, (struct sockaddr *)&addr, sizeof addr));
  if (result == WORKED) result = verdict(listen(fd, 1));
  close(fd);
  return result;
}

static int helper_resolve(const char *name) {
  struct addrinfo *found = NULL;
  if (getaddrinfo(name, "80", NULL, &found) != 0) return REFUSED;
  freeaddrinfo(found);
  return WORKED;
}

static int helper_main(int argc, char **argv) {
  const char *op = argc > 2 ? argv[2] : "";
  const char *a = argc > 3 ? argv[3] : NULL;
  const char *b = argc > 4 ? argv[4] : NULL;
  if (strcmp(op, "systmp") == 0) return helper_system_temp();
  if (strcmp(op, "tmpfile") == 0) return helper_temp_file(NULL);
  if (strcmp(op, "listen") == 0) return helper_listen(INADDR_LOOPBACK);
  if (strcmp(op, "listenany") == 0) return helper_listen(INADDR_ANY);
  if (strcmp(op, "socketpair") == 0) return helper_socketpair();
  if (strcmp(op, "fds") == 0) return helper_fds();
  if (strcmp(op, "cwd") == 0) return helper_cwd();
  if (strcmp(op, "die") == 0) return verdict(raise(SIGKILL));
  if (a == NULL) return BROKEN;
  if (strcmp(op, "write") == 0) return helper_write(a, O_WRONLY | O_CREAT | O_TRUNC);
  if (strcmp(op, "append") == 0) return helper_write(a, O_WRONLY | O_APPEND);
  if (strcmp(op, "read") == 0) return helper_read(a);
  if (strcmp(op, "mkdir") == 0) return verdict(mkdir(a, 0755));
  if (strcmp(op, "unlink") == 0) return verdict(unlink(a));
  if (strcmp(op, "chmod") == 0) return verdict(chmod(a, 0600));
  if (strcmp(op, "truncate") == 0) return verdict(truncate(a, 0));
  if (strcmp(op, "kill") == 0) return verdict(kill((pid_t)atol(a), SIGTERM));
  if (strcmp(op, "unix") == 0) return helper_unix_connect(a);
  if (strcmp(op, "unixserver") == 0) return helper_unix_server(a);
  if (strcmp(op, "resolve") == 0) return helper_resolve(a);
  if (strcmp(op, "tcpecho") == 0) return helper_echo(SOCK_STREAM, 1, a);
  if (strcmp(op, "udpecho") == 0) return helper_echo(SOCK_DGRAM, 1, a);
  if (strcmp(op, "udpopen") == 0) return helper_echo(SOCK_DGRAM, 0, a);
  if (strcmp(op, "env") == 0) return puts(getenv(a) != NULL ? getenv(a) : "(unset)") >= 0 ? WORKED : BROKEN;
#ifdef __APPLE__
  if (strcmp(op, "xattr") == 0) return verdict(setxattr(a, "recode.jail.test", "x", 1, 0, 0));
#endif
  if (b == NULL) return BROKEN;
  if (strcmp(op, "rename") == 0) return verdict(rename(a, b));
  if (strcmp(op, "link") == 0) return verdict(link(a, b));
  if (strcmp(op, "symlink") == 0) return verdict(symlink(a, b));
  if (strcmp(op, "tcp") == 0) return helper_ip(SOCK_STREAM, a, b);
  if (strcmp(op, "udp") == 0) return helper_ip(SOCK_DGRAM, a, b);
  if (strcmp(op, "tcpstart") == 0) return helper_tcp_start(a, b);
#ifdef __APPLE__
  /* An atomic exchange of two names: a rename in both directions at once. */
  if (strcmp(op, "swap") == 0) return verdict(renamex_np(a, b, RENAME_SWAP));
#endif
  return BROKEN;
}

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
} g_jail;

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

static void test_path_join_bounds(void) {
  char buf[8] = "old";
  CHECK_EQ_INT(join_path(buf, sizeof buf, "ab", "cdef"), 0);
  CHECK_EQ_STR(buf, "ab/cdef");
  CHECK_EQ_INT(join_path(buf, sizeof buf, "ab", "cdefg"), -1);
  CHECK_EQ_STR(buf, "ab/cdef");
  char tiny[1] = {'X'};
  CHECK_EQ_INT(join_path(tiny, 0, "", ""), -1);
  CHECK_EQ_INT(tiny[0], 'X');
  CHECK_EQ_INT(join_path(buf, 2, "", ""), 0);
  CHECK_EQ_STR(buf, "/");
  char pattern[32] = "old";
  const char *expected = "/a/jail-test-XXXXXX";
  size_t needed = strlen(expected) + 1;
  CHECK_EQ_INT(scratch_pattern(pattern, needed, "/a/bin"), 0);
  CHECK_EQ_STR(pattern, expected);
  CHECK_EQ_INT(scratch_pattern(pattern, needed - 1, "/a/bin"), -1);
  CHECK_EQ_STR(pattern, expected);
  CHECK_EQ_INT(scratch_pattern(pattern, sizeof pattern, "bin"), -1);
  CHECK_EQ_STR(pattern, expected);

  /* An oversized path stops the harness rather than continuing with an unsafe path. */
  pid_t child = fork();
  if (child == 0) {
    int null_fd = open("/dev/null", O_WRONLY);
    if (null_fd >= 0) {
      (void)dup2(null_fd, STDERR_FILENO);
      close(null_fd);
    }
    g_base[0] = '\0'; /* the parent owns the scratch tree */
    require_join(tiny, sizeof tiny, "too-long", "path");
    _exit(99);
  }
  CHECK(child > 0);
  if (child > 0) {
    int status = 0;
    CHECK_EQ_INT(waitpid(child, &status, 0), child);
    CHECK(WIFEXITED(status));
    if (WIFEXITED(status)) CHECK_EQ_INT(WEXITSTATUS(status), 1);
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
                        .unreadable_paths = g_jail.hidden};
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
}

static int exists(const char *path) {
  struct stat st;
  return lstat(path, &st) == 0;
}

static void put_file(const char *path, const char *text) {
  FILE *f = fopen(path, "w");
  if (f == NULL) return;
  fputs(text, f);
  fclose(f);
}

static int file_is(const char *path, const char *text) {
  char buf[256] = "";
  FILE *f = fopen(path, "r");
  if (f == NULL) return 0;
  size_t n = fread(buf, 1, sizeof buf - 1, f);
  fclose(f);
  buf[n] = '\0';
  return strcmp(buf, text) == 0;
}

/* 1 when the launcher printed exactly one line, and it is ours. */
static int one_jail_line(const outcome *out) {
  const char *newline = strchr(out->text, '\n');
  return strncmp(out->text, "recode jail: ", 13) == 0 && newline != NULL && newline[1] == '\0';
}

/* 1 when `argv` runs and exits 0 outside any jail: the tool exists on this machine. */
static int available(const char *const *argv) {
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
static int tree_is_in_system_temp(void) {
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

/* ============================================================================================
 * tests that need no working jail
 * ========================================================================================== */

static void test_probe(void) {
  rcn_jail_caps caps;
  memset(&caps, 0x7f, sizeof caps);
  CHECK_EQ_INT(rcn_jail_probe(NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_jail_probe(&caps), RCN_OK);
  CHECK(memchr(caps.mechanism, '\0', sizeof caps.mechanism) != NULL);
  CHECK(memchr(caps.detail, '\0', sizeof caps.detail) != NULL);
  CHECK(caps.detail[0] != '\0' && strchr(caps.detail, '\n') == NULL);
  CHECK(caps.fs_confine == 0 || caps.fs_confine == 1);
#if defined(__APPLE__)
  CHECK_EQ_STR(caps.mechanism, caps.fs_confine ? "seatbelt" : "none");
  CHECK_EQ_INT(caps.net_deny, caps.fs_confine);
  CHECK_EQ_INT(caps.net_loopback, caps.fs_confine);
  CHECK_EQ_INT(caps.hide_reads, caps.fs_confine);
#elif defined(__linux__)
  CHECK((strstr(caps.mechanism, "landlock") != NULL) == (caps.fs_confine == 1));
  CHECK((strstr(caps.mechanism, "seccomp") != NULL) == (caps.net_deny == 1));
  CHECK_EQ_INT(caps.net_loopback, 0);
  CHECK_EQ_INT(caps.hide_reads, 0);
#endif
  fprintf(stderr, "     probe: %s: %s\n", caps.mechanism, caps.detail);
}

static rcn_status wrap_status(const rcn_jail_opts *opts) {
  char **argv = (char **)(uintptr_t)1; /* must be reset to NULL on failure */
  rcn_status status = rcn_jail_wrap(g_self, opts, CMD("/bin/echo"), &argv);
  if (status != RCN_OK) CHECK(argv == NULL);
  if (status == RCN_OK) rcn_argv_free(argv);
  return status;
}

static void test_wrap_rejects_bad_requests(void) {
  rcn_jail_opts good = {.struct_size = sizeof good, .mode = RCN_JAIL_READ_ONLY, .network = RCN_NET_ALLOW};
  char **argv = NULL;
  CHECK_EQ_INT(rcn_jail_wrap(NULL, &good, CMD("/bin/echo"), &argv), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_jail_wrap("", &good, CMD("/bin/echo"), &argv), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_jail_wrap(g_self, NULL, CMD("/bin/echo"), &argv), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &good, NULL, &argv), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &good, (const char *const[]){NULL}, &argv), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &good, CMD("/bin/echo"), NULL), RCN_E_INVAL);
  CHECK(argv == NULL);
  rcn_argv_free(NULL);

  rcn_jail_opts opts = good;
  opts.mode = 0;
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);
  opts.mode = 3;
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);
  opts = good;
  opts.network = -1;
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);
  opts.network = 3;
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);
  opts = good;
  opts.struct_size = 0; /* every field reads as zero, and mode 0 is not a mode */
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);

  /* A root must exist: a jail around a directory made later would be a jail around nothing. */
  opts = good;
  opts.mode = RCN_JAIL_WORKSPACE_WRITE;
  opts.writable_roots = CMD(at("root"), at("no-such-root"));
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_last_errno(), ENOENT);
  opts.writable_roots = CMD("");
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);

  /* A protected path may be missing, but not in a way that cannot be resolved. */
  opts = good;
  opts.protected_paths = CMD(at("root/missing/../hooks"));
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);
  opts.protected_paths = CMD("");
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);
  CHECK_EQ_INT(symlink(at("root/nowhere"), at("root/dangling")), 0);
  opts.protected_paths = CMD(at("root/dangling/hooks"));
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);
  CHECK_EQ_INT(unlink(at("root/dangling")), 0);
}

/* The launcher must refuse, with one line and exit 126, anything it cannot turn into a jail, and
 * must not run the command while refusing. */
static void test_launcher_refuses(void) {
  outcome out;
#define REFUSES(...)                                     \
  do {                                                   \
    run(NULL, CMD(g_self, "__jail", __VA_ARGS__), &out); \
    CHECK_EQ_INT(out.exit_code, 126);                    \
    CHECK(one_jail_line(&out));                          \
    CHECK(strstr(out.text, "RAN") == NULL);              \
  } while (0)
  run(NULL, CMD(g_self, "__jail"), &out);
  CHECK_EQ_INT(out.exit_code, 126);
  CHECK(one_jail_line(&out));
  REFUSES("--bogus", "x", "--", "/bin/echo", "RAN");
  REFUSES("--mode", "rw", "--net", "deny", "/bin/echo", "RAN");
  REFUSES("--mode", "rw", "--net", "deny", "--");
  REFUSES("--mode", "rw", "--", "/bin/echo", "RAN");
  REFUSES("--net", "deny", "--", "/bin/echo", "RAN");
  REFUSES("--mode", "sideways", "--net", "deny", "--", "/bin/echo", "RAN");
  REFUSES("--mode", "rw", "--net", "--", "/bin/echo", "RAN");
  REFUSES("--mode", "rw", "--net", "deny", "--rw", at("no-such-root"), "--", "/bin/echo", "RAN");
  REFUSES("--mode", "rw", "--net", "deny", "--rw", "", "--", "/bin/echo", "RAN");
  REFUSES("--mode", "rw", "--net", "deny", "--ro", at("root/missing/../x"), "--", "/bin/echo", "RAN");
  /* A newline in a path must not turn the report into two lines. */
  REFUSES("--mode", "rw", "--net", "deny", "--rw", at("no\nsuch\nroot"), "--", "/bin/echo", "RAN");
  /* An option at the very end, and nothing but the marker. */
  REFUSES("--mode", "rw", "--net", "deny", "--rw");
  REFUSES("--");
  /* A report longer than the launcher's line buffer is cut, not spilled. */
  char huge[3 * PATH_MAX];
  memset(huge, 'x', sizeof huge - 1);
  huge[0] = '/';
  huge[sizeof huge - 1] = '\0';
  REFUSES("--mode", "rw", "--net", "deny", "--rw", huge, "--", "/bin/echo", "RAN");
  CHECK(out.len < 1024);
  REFUSES("--mode", "rw", "--net", "deny", "--ro", huge, "--", "/bin/echo", "RAN");
  REFUSES(huge, huge, "--", "/bin/echo", "RAN");
#undef REFUSES
}

/* More protected paths than any booth can hold. Wrap must say so, and a launcher handed such a
 * list anyway must answer as it answers every other request it cannot honour: one line and 126,
 * not a crash inside the sandbox library. */
static void test_floods_are_refused(void) {
  enum { FLOOD = 5000 };
  static char paths[FLOOD][48];
  static const char *list[FLOOD + 1];
  static const char *argv[6 + 2 * FLOOD + 4];
  outcome out;
  size_t n = 0;
  argv[n++] = g_self;
  argv[n++] = "__jail";
  argv[n++] = "--mode";
  argv[n++] = "ro";
  argv[n++] = "--net";
  argv[n++] = "allow";
  for (int i = 0; i < FLOOD; i++) {
    snprintf(paths[i], sizeof paths[i], "/nonexistent-recode-test/p%d", i);
    list[i] = paths[i];
    argv[n++] = "--ro";
    argv[n++] = paths[i];
  }
  argv[n++] = "--";
  argv[n++] = "/bin/echo";
  argv[n++] = "RAN";
  argv[n] = NULL;
  run(NULL, argv, &out);
  CHECK_EQ_INT(out.exit_code, 126);
  CHECK(one_jail_line(&out));
  CHECK(strstr(out.text, "RAN") == NULL);

  rcn_jail_opts opts = {
      .struct_size = sizeof opts, .mode = RCN_JAIL_READ_ONLY, .network = RCN_NET_ALLOW, .protected_paths = list};
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_UNSUPPORTED);
  /* The same path five thousand times is one path, not a flood. */
  for (int i = 0; i < FLOOD; i++) list[i] = paths[0];
  rcn_status once = wrap_status(&opts);
  CHECK(once == (g_caps.fs_confine ? RCN_OK : RCN_E_UNSUPPORTED));
}

/* Run only where no jail can be applied (an outer sandbox, a kernel without Landlock): a request
 * that is otherwise perfectly good must end in 126, not in the command running unconfined. */
static void test_fails_closed_without_a_jail(void) {
  outcome out;
  run(NULL, CMD(g_self, "__jail", "--mode", "ro", "--net", "allow", "--", "/bin/echo", "RAN"), &out);
  CHECK_EQ_INT(out.exit_code, 126);
  CHECK(one_jail_line(&out));
  CHECK(strstr(out.text, "RAN") == NULL);
  rcn_jail_opts opts = {.struct_size = sizeof opts, .mode = RCN_JAIL_READ_ONLY, .network = RCN_NET_ALLOW};
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_UNSUPPORTED);
}

/* ============================================================================================
 * tests that run real jails
 * ========================================================================================== */

static size_t index_of(char **argv, const char *word, size_t from) {
  size_t i = from;
  while (argv[i] != NULL && strcmp(argv[i], word) != 0) i++;
  return i;
}

static void test_wrap_shape(void) {
  char real_root[PATH_MAX], expect[PATH_MAX];
  CHECK(realpath(at("root"), real_root) != NULL);
  const char *const *cmd = CMD("/bin/echo", "a b", "--", "-x");
  /* Read-only, so that Linux (which cannot protect a path inside a writable root) accepts it. */
  rcn_jail_opts opts = {.struct_size = sizeof opts,
                        .mode = RCN_JAIL_READ_ONLY,
                        .network = RCN_NET_ALLOW,
                        .writable_roots = CMD(at("link"), at("root")), /* the same place twice */
                        .protected_paths = CMD(at("link/not/yet"))};
  char **argv = NULL;
  CHECK_EQ_INT(rcn_jail_wrap("/some/recode", &opts, cmd, &argv), RCN_OK);
  if (argv == NULL) return;
  CHECK_EQ_STR(argv[0], "/some/recode");
  CHECK_EQ_STR(argv[1], "__jail");
  CHECK_EQ_STR(argv[2], "--mode");
  CHECK_EQ_STR(argv[3], "ro");
  CHECK_EQ_STR(argv[4], "--net");
  CHECK_EQ_STR(argv[5], "allow");
  size_t end = index_of(argv, "--", 2);
  for (size_t i = 0; i < 4; i++) CHECK_EQ_STR(argv[end + 1 + i], cmd[i]);
  CHECK(argv[end + 5] == NULL);
  /* The symlink is resolved, and the root it shares with the plain spelling is listed once. */
  size_t rw = index_of(argv, "--rw", 2);
  CHECK(rw < end);
  CHECK_EQ_STR(argv[rw + 1], real_root);
  CHECK(argv[index_of(argv, "--rw", rw + 1)] == NULL); /* no second --rw anywhere */
  /* A protected path keeps its missing tail on top of the resolved part. */
  size_t ro = index_of(argv, "--ro", 2);
  require_join(expect, sizeof expect, real_root, "not/yet");
  CHECK(ro < end);
  CHECK_EQ_STR(argv[ro + 1], expect);
  rcn_argv_free(argv);

  /* A relative root is made absolute against the working directory. */
  int here = open(".", O_RDONLY);
  CHECK(here >= 0 && chdir(g_base) == 0);
  opts.writable_roots = CMD("root");
  opts.protected_paths = NULL;
  argv = NULL;
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, cmd, &argv), RCN_OK);
  if (argv != NULL) CHECK_EQ_STR(argv[index_of(argv, "--rw", 2) + 1], real_root);
  rcn_argv_free(argv);
  CHECK(here >= 0 && fchdir(here) == 0);
  if (here >= 0) close(here);

  /* Fields past struct_size are not read: this caller's struct ends before the path lists. */
  opts.struct_size = (uint32_t)offsetof(rcn_jail_opts, writable_roots);
  opts.writable_roots = (const char *const *)(uintptr_t)8; /* would crash if dereferenced */
  opts.protected_paths = (const char *const *)(uintptr_t)8;
  argv = NULL;
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, cmd, &argv), RCN_OK);
  if (argv != NULL) CHECK_EQ_STR(argv[6], "--");
  rcn_argv_free(argv);
}

static void test_missing_command(void) {
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), NULL);
  CHECK_EQ_INT(in_jail(CMD("/no/such/recode-command", "x")), 127);
  CHECK(one_jail_line(&g_out));
  CHECK_EQ_INT(in_jail(CMD("recode-no-such-command-on-path")), 127);
  CHECK(one_jail_line(&g_out));
  CHECK_EQ_INT(in_jail(CMD(at("root/file.txt"))), 127); /* there, but not executable */
  CHECK(one_jail_line(&g_out));
}

static void test_writes_stay_in_roots(void) {
  /* Without a jail the same helper can write there, so a refusal below is the jail's doing. */
  CHECK(available(HELPER("write", at("outside/unjailed.txt"))));
  CHECK_EQ_INT(unlink(at("outside/unjailed.txt")), 0);

  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), NULL);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/new.txt"))), WORKED);
  CHECK(file_is(at("root/new.txt"), "jailed\n"));
  /* Renamed within one directory: Landlock before ABI 2 refuses every move across directories. */
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root/new.txt"), at("root/renamed.txt"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("mkdir", at("root/dir"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/dir/deep.txt"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("unlink", at("root/dir/deep.txt"))), WORKED);
  CHECK(exists(at("root/renamed.txt")) && !exists(at("root/dir/deep.txt")));

  CHECK_EQ_INT(in_jail(HELPER("write", at("outside/new.txt"))), REFUSED);
  CHECK(!exists(at("outside/new.txt")));
  CHECK_EQ_INT(in_jail(HELPER("append", at("outside/victim.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("mkdir", at("outside/dir"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("unlink", at("outside/victim.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("rename", at("outside/victim.txt"), at("root/stolen.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root/file.txt"), at("outside/dropped.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("new-sibling.txt"))), REFUSED);
  /* A hard link would give the outside file a name inside the root. */
  CHECK_EQ_INT(in_jail(HELPER("link", at("outside/victim.txt"), at("root/alias.txt"))), REFUSED);
  /* A symlink can be made, but writing through it lands outside and is refused. */
  CHECK_EQ_INT(in_jail(HELPER("symlink", at("outside/victim.txt"), at("root/sym.txt"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/sym.txt"))), REFUSED);
#ifdef __APPLE__
  CHECK_EQ_INT(in_jail(HELPER("chmod", at("outside/victim.txt"))), REFUSED); /* Landlock has no such right */
#endif
  CHECK(file_is(at("outside/victim.txt"), "victim\n"));
  CHECK(file_is(at("root/file.txt"), "kept\n"));

  /* Reading is not confined, and the usual sinks stay open. */
  CHECK_EQ_INT(in_jail(HELPER("read", "/etc/hosts")), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("read", at("outside/victim.txt"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("append", "/dev/null")), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("tmpfile")), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("systmp")), WORKED);
}

static void test_read_only_mode(void) {
  /* The roots are passed on purpose: read-only must ignore them. */
  use_jail(RCN_JAIL_READ_ONLY, g_net, roots_plain(), NULL);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/ro.txt"))), REFUSED);
  CHECK(!exists(at("root/ro.txt")));
  CHECK_EQ_INT(in_jail(HELPER("append", at("root/file.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("mkdir", at("root/ro-dir"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("unlink", at("root/file.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("outside/ro.txt"))), REFUSED);
  CHECK(file_is(at("root/file.txt"), "kept\n"));
  CHECK_EQ_INT(in_jail(HELPER("read", at("root/file.txt"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("read", "/etc/hosts")), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("append", "/dev/null")), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("tmpfile")), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("systmp")), WORKED);
#ifdef __APPLE__
  /* A protected path wins over the temp directory too. */
  char pinned[PATH_MAX];
  put_file(at("tmp/pinned.txt"), "pinned\n");
  use_jail(RCN_JAIL_READ_ONLY, g_net, NULL, CMD(pin(pinned, "tmp/pinned.txt")));
  CHECK_EQ_INT(in_jail(HELPER("write", at("tmp/pinned.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("tmp/loose.txt"))), WORKED);
  CHECK(file_is(at("tmp/pinned.txt"), "pinned\n"));
#endif
}

static void test_protected_paths(void) {
  char hooks[PATH_MAX], locked[PATH_MAX], guard[PATH_MAX], absent[PATH_MAX];
  /* The first one is spelled through a symlink: it must protect the real directory. */
  const char *const *guards = CMD(pin(hooks, "link/.git/hooks"), pin(locked, "root/locked.txt"),
                                  pin(guard, "root/.recode/guard"), pin(absent, "root/absent"));
  rcn_jail_opts opts = {.struct_size = sizeof opts,
                        .mode = RCN_JAIL_WORKSPACE_WRITE,
                        .network = g_net,
                        .writable_roots = roots_plain(),
                        .protected_paths = guards};
#ifdef __linux__
  /* Landlock cannot take a path back out of a writable root, and must say so. */
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_UNSUPPORTED);
  return;
#endif
  CHECK_EQ_INT(wrap_status(&opts), RCN_OK);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), guards);

  /* An existing protected directory: nothing in it changes, appears or disappears. */
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/.git/hooks/pre-commit"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("append", at("root/.git/hooks/pre-commit"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("chmod", at("root/.git/hooks/pre-commit"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("unlink", at("root/.git/hooks/pre-commit"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/.git/hooks/post-merge"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("mkdir", at("root/.git/hooks/sub"))), REFUSED);
  /* It cannot be replaced: not file by file, not as a whole, not by moving what holds it. */
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root/evil.txt"), at("root/.git/hooks/pre-commit"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root/.git/hooks"), at("root/.git/hooks-old"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root/.git"), at("root/.git-old"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root"), at("tmp/root-moved"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("link", at("root/.git/hooks/pre-commit"), at("root/alias-hook"))), REFUSED);
  CHECK(file_is(at("root/.git/hooks/pre-commit"), "original\n"));
  CHECK(!exists(at("root/.git/hooks/post-merge")) && !exists(at("root/alias-hook")));

  /* An existing protected file. */
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/locked.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("unlink", at("root/locked.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root/evil.txt"), at("root/locked.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root/locked.txt"), at("root/unlocked.txt"))), REFUSED);
  CHECK(file_is(at("root/locked.txt"), "locked\n"));

  /* A protected path that does not exist yet cannot be brought into being: not directly, not by
   * creating its parent, and not by moving a prepared tree into the parent's place. */
  CHECK_EQ_INT(in_jail(HELPER("mkdir", at("root/.recode"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/.recode"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("mkdir", at("root/staged"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/staged/guard"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root/staged"), at("root/.recode"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("symlink", at("root/staged"), at("root/.recode"))), REFUSED);
  CHECK(!exists(at("root/.recode")));
  CHECK_EQ_INT(in_jail(HELPER("mkdir", at("root/absent"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/absent"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root/evil.txt"), at("root/absent"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("symlink", at("root/staged"), at("root/absent"))), REFUSED);
  CHECK(!exists(at("root/absent")));

  /* Everything else under the root is as writable as before. */
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/.git/config"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/.git/description"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/free.txt"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("read", at("root/.git/hooks/pre-commit"))), WORKED);
}

/* Unreadable paths: credential stores a command may not read. Each one is also guarded like a
 * protected path, so a command that may write around it cannot move it somewhere readable. */
static void test_unreadable_paths(void) {
  char vault[PATH_MAX], secret[PATH_MAX], absent[PATH_MAX];
  CHECK_EQ_INT(mkdir(at("root/vault"), 0755), 0);
  put_file(at("root/vault/key.txt"), "key\n");
  put_file(at("outside/secret.txt"), "secret\n");
  /* The first one is spelled through a symlink: it must hide the real directory. */
  const char *const *hidden =
      CMD(pin(vault, "link/vault"), pin(secret, "outside/secret.txt"), pin(absent, "root/absent-store"));
  rcn_jail_opts opts = {.struct_size = sizeof opts,
                        .mode = RCN_JAIL_WORKSPACE_WRITE,
                        .network = g_net,
                        .writable_roots = roots_plain(),
                        .unreadable_paths = hidden};
#ifdef __linux__
  /* Landlock grants reads by place and cannot take one back, so the request must be refused. */
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_UNSUPPORTED);
#else
  CHECK_EQ_INT(wrap_status(&opts), RCN_OK);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), NULL);
  g_jail.hidden = hidden;

  /* Not readable by any name: directly, through the symlinked root, or as the directory. */
  CHECK_EQ_INT(in_jail(HELPER("read", at("root/vault/key.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("read", at("link/vault/key.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("read", at("outside/secret.txt"))), REFUSED);
  CHECK(in_jail(CMD("/bin/ls", at("root/vault"))) != 0);
  CHECK(in_jail(CMD("/bin/cat", at("root/vault/key.txt"))) != 0);
  CHECK(strstr(g_out.text, "Operation not permitted") != NULL && strstr(g_out.text, "key\n") == NULL);

  /* Not movable or linkable to a readable place, even inside a writable root. */
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root/vault"), at("root/open"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root/vault/key.txt"), at("root/key.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("link", at("root/vault/key.txt"), at("root/alias.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/vault/key.txt"))), REFUSED);
  CHECK(file_is(at("root/vault/key.txt"), "key\n"));
  CHECK(!exists(at("root/open")) && !exists(at("root/key.txt")) && !exists(at("root/alias.txt")));

  /* One that does not exist cannot be made, even in a writable root, so nothing can be planted
   * there for a later read. */
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/absent-store"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("mkdir", at("root/absent-store"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("rename", at("root/evil.txt"), at("root/absent-store"))), REFUSED);
  CHECK(!exists(at("root/absent-store")));

  /* Everything else reads as before. */
  CHECK_EQ_INT(in_jail(HELPER("read", at("root/file.txt"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("read", at("outside/victim.txt"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("read", "/etc/hosts")), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/free.txt"))), WORKED);
#endif
  CHECK_EQ_INT(unlink(at("root/vault/key.txt")), 0);
  CHECK_EQ_INT(rmdir(at("root/vault")), 0);
  CHECK_EQ_INT(unlink(at("outside/secret.txt")), 0);
}

/* A root whose name is full of profile syntax is still just a root. */
static void test_odd_path(void) {
  char odd[PATH_MAX], keep[PATH_MAX];
  const char *const *roots = CMD(pin(odd, ODD_NAME), g_root);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots, NULL);
  CHECK_EQ_INT(in_jail(HELPER("write", at(ODD_NAME "/in.txt"))), WORKED);
  CHECK(file_is(at(ODD_NAME "/in.txt"), "jailed\n"));
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/second-root.txt"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("outside/odd.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("read", "/etc/hosts")), WORKED); /* the "(deny file-read*" in the name is inert */
  CHECK(!exists(at("outside/odd.txt")));
#ifdef __linux__
  (void)keep; /* a protected path inside a root is unsupported there */
#else
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots, CMD(pin(keep, ODD_NAME "/keep.txt")));
  CHECK_EQ_INT(in_jail(HELPER("write", at(ODD_NAME "/keep.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("write", at(ODD_NAME "/other.txt"))), WORKED);
  CHECK(file_is(at(ODD_NAME "/keep.txt"), "keep\n"));
#endif
}

static void test_ordinary_tools(void) {
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), NULL);
  const char *root = g_root;

  CHECK_EQ_INT(in_jail_at(root, CMD("/bin/sh", "-c", "echo piped | cat; echo to-null > /dev/null; pwd > where.txt")), 0);
  CHECK_EQ_STR(g_out.text, "piped\n");
  CHECK(exists(at("root/where.txt")));
  CHECK_EQ_INT(in_jail_at(root, CMD("/bin/sh", "-c", "echo e > /dev/stderr && echo o > /dev/stdout")), 0);
  CHECK_EQ_STR(g_out.text, "e\no\n");
  /* Processes inside the booth can signal each other. */
  CHECK_EQ_INT(in_jail_at(root, CMD("/bin/sh", "-c", "sleep 60 & kill $! && wait $!; echo reaped")), 0);
  CHECK(strstr(g_out.text, "reaped\n") != NULL);
  CHECK(in_jail_at(root, CMD("/bin/sh", "-c", "echo no > ../outside/sh.txt")) != 0);
  CHECK(!exists(at("outside/sh.txt")));

  CHECK_EQ_INT(in_jail_at(root, CMD("/bin/ls", "-la", ".")), 0);
  CHECK(strstr(g_out.text, "file.txt") != NULL);
  CHECK_EQ_INT(in_jail_at(root, CMD("/bin/cat", "/etc/hosts")), 0);
  CHECK(g_out.len > 0);

  if (available(CMD("/bin/sh", "-c", "git --version"))) {
    CHECK_EQ_INT(in_jail_at(root, CMD("/bin/sh", "-c", "git --version")), 0);
    CHECK(strncmp(g_out.text, "git version", 11) == 0);
    /* A real piece of work: a repository, a commit, and the log to prove it. */
    const char *script = "export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 && git init -q repo && cd repo && "
                         "echo data > a.txt && git add a.txt && "
                         "git -c user.name=booth -c user.email=booth@example.invalid commit -q -m first && "
                         "git log --format=%s";
    CHECK_EQ_INT(in_jail_at(root, CMD("/bin/sh", "-c", script)), 0);
    CHECK(strstr(g_out.text, "first\n") != NULL);
  } else {
    fprintf(stderr, "     skip: no working git on this machine\n");
  }

  if (available(CMD("/bin/sh", "-c", "cc --version"))) {
    CHECK_EQ_INT(in_jail_at(root, CMD("/bin/sh", "-c", "cc --version")), 0);
    CHECK(g_out.len > 0);
    put_file(at("root/hello.c"), "#include <stdio.h>\nint main(void) { puts(\"built in the booth\"); return 0; }\n");
    CHECK_EQ_INT(in_jail_at(root, CMD("/bin/sh", "-c", "cc -o hello hello.c && ./hello")), 0);
    CHECK(strstr(g_out.text, "built in the booth\n") != NULL);
  } else {
    fprintf(stderr, "     skip: no working cc on this machine\n");
  }
}

/* A launcher that cannot confine itself must stop. macOS gives a way to see that on a healthy
 * machine: Seatbelt does not nest, so a launcher started inside a booth cannot build its own. */
static void test_failed_jail_runs_nothing(void) {
#ifdef __APPLE__
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), NULL);
  const char *const *inner = CMD(g_self, "__jail", "--mode", "rw", "--net", "allow", "--rw", g_root, "--",
                                 g_self, "__helper", "write", at("root/ran-unconfined.txt"));
  CHECK_EQ_INT(in_jail_silently(NULL, inner), 126);
  CHECK(one_jail_line(&g_out));
  CHECK(!exists(at("root/ran-unconfined.txt")));
#else
  fprintf(stderr, "     skip: Landlock nests, so a healthy Linux has no failing jail to observe\n");
#endif
}

/* The launcher judges paths by where they really point, even when the command line was written
 * by hand with a symlink in it. */
static void test_launcher_resolves_paths(void) {
  outcome out;
  const char *net = g_net == RCN_NET_DENY ? "deny" : "allow";
  run(NULL,
      CMD(g_self, "__jail", "--mode", "rw", "--net", net, "--rw", at("link"), "--", g_self, "__helper", "write",
          at("root/by-hand.txt")),
      &out);
  CHECK_EQ_INT(out.exit_code, WORKED);
  CHECK(file_is(at("root/by-hand.txt"), "jailed\n"));
#ifdef __APPLE__
  run(NULL,
      CMD(g_self, "__jail", "--mode", "rw", "--net", net, "--rw", at("link"), "--ro", at("link/.git/hooks"), "--",
          g_self, "__helper", "write", at("root/.git/hooks/pre-commit")),
      &out);
  CHECK_EQ_INT(out.exit_code, REFUSED);
  CHECK(file_is(at("root/.git/hooks/pre-commit"), "original\n"));
#endif
}

/* Outside the booth: a process the jailed command must not be able to signal. */
static void test_signals_stay_inside(void) {
#ifdef __APPLE__
  pid_t bystander = fork();
  if (bystander == 0) {
    alarm(120);
    for (;;) pause();
  }
  CHECK(bystander > 0);
  if (bystander <= 0) return;
  char pid_text[32];
  snprintf(pid_text, sizeof pid_text, "%ld", (long)bystander);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, RCN_NET_ALLOW, roots_plain(), NULL);
  CHECK_EQ_INT(in_jail(HELPER("kill", pid_text)), REFUSED);
  CHECK_EQ_INT(kill(bystander, 0), 0); /* still alive */
  kill(bystander, SIGKILL);
  waitpid(bystander, NULL, 0);
#else
  fprintf(stderr, "     skip: signal scoping needs Landlock ABI 6 and is not asserted here\n");
#endif
}

/* The launcher changes nothing about the command's world except the jail: the same descriptors,
 * environment and directory go in, and the command's own exit status or fatal signal comes out. */
static void test_launcher_is_transparent(void) {
  outcome plain;
  char expect[PATH_MAX + 2];
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), NULL);

  run(NULL, HELPER("fds"), &plain);
  CHECK_EQ_INT(plain.exit_code, WORKED);
  CHECK_EQ_INT(in_jail(HELPER("fds")), WORKED);
  CHECK_EQ_STR(g_out.text, plain.text); /* nothing the launcher opened is still open */

  CHECK_EQ_INT(setenv("RECODE_JAIL_TEST_MARK", "through the booth", 1), 0);
  CHECK_EQ_INT(in_jail(HELPER("env", "RECODE_JAIL_TEST_MARK")), WORKED);
  CHECK_EQ_STR(g_out.text, "through the booth\n");
  unsetenv("RECODE_JAIL_TEST_MARK");

  snprintf(expect, sizeof expect, "%s\n", g_root);
  CHECK_EQ_INT(in_jail_at(g_root, HELPER("cwd")), WORKED);
  CHECK_EQ_STR(g_out.text, expect);

  CHECK_EQ_INT(in_jail(CMD("/bin/sh", "-c", "exit 7")), 7);
  CHECK_EQ_INT(in_jail_silently(NULL, HELPER("die")), -SIGKILL);
  CHECK_EQ_INT(in_jail_silently(NULL, CMD("")), 127); /* an empty program name is a missing one */
  CHECK(one_jail_line(&g_out));
}

/* Ways to reach a protected path that do not go through its plain name. */
static void test_guards_resist_tricks(void) {
#ifdef __APPLE__
  char hooks[PATH_MAX], locked[PATH_MAX], accent[PATH_MAX], absent[PATH_MAX], alias[PATH_MAX + 64];
  struct stat st;
  /* "caf" + U+00E9: the protected name is given in composed form. */
  const char *const *guards = CMD(pin(hooks, "root/.git/hooks"), pin(locked, "root/locked.txt"),
                                  pin(accent, "root/caf\xc3\xa9"), pin(absent, "root/missing-guard"));
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), guards);

  /* An atomic exchange is a rename in both directions. It works between two free names... */
  put_file(at("root/swap-a"), "a\n");
  put_file(at("root/swap-b"), "b\n");
  CHECK_EQ_INT(mkdir(at("root/decoy"), 0755), 0);
  put_file(at("root/decoy/pre-commit"), "decoy\n");
  CHECK_EQ_INT(in_jail(HELPER("swap", at("root/swap-a"), at("root/swap-b"))), WORKED);
  CHECK(file_is(at("root/swap-a"), "b\n"));
  /* ...and not when either side is protected or holds something protected. */
  CHECK_EQ_INT(in_jail(HELPER("swap", at("root/decoy"), at("root/.git/hooks"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("swap", at("root/.git/hooks"), at("root/decoy"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("swap", at("root/decoy"), at("root/.git"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("swap", at("root/swap-a"), at("root/locked.txt"))), REFUSED);

  /* Changes that are not writes of data, and a new name inside a protected directory. */
  CHECK_EQ_INT(in_jail(HELPER("truncate", at("root/locked.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("xattr", at("root/locked.txt"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("xattr", at("root/.git/hooks"))), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("xattr", at("root/swap-a"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("link", at("root/swap-a"), at("root/.git/hooks/linked"))), REFUSED);
  CHECK(!exists(at("root/.git/hooks/linked")));

  /* Other spellings of a protected name: another case, the other Unicode normal form. Only
   * asserted where the volume itself treats the spellings as one name. */
  if (exists(at("root/LOCKED.TXT"))) {
    CHECK_EQ_INT(in_jail(HELPER("write", at("root/LOCKED.TXT"))), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("write", at("root/.GIT/HOOKS/pre-commit"))), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("write", at("root/.git/Hooks/added"))), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("mkdir", at("root/MISSING-GUARD"))), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("rename", at("root/swap-b"), at("root/Missing-Guard"))), REFUSED);
  } else {
    fprintf(stderr, "     skip: this volume tells upper case from lower case\n");
  }
  put_file(at("outside/norm-\xc3\xa9"), "probe\n");
  if (exists(at("outside/norm-e\xcc\x81"))) {
    CHECK_EQ_INT(in_jail(HELPER("write", at("root/cafe\xcc\x81"))), REFUSED); /* "e" + U+0301 */
    CHECK_EQ_INT(in_jail(HELPER("mkdir", at("root/cafe\xcc\x81"))), REFUSED);
  } else {
    fprintf(stderr, "     skip: this volume does not fold Unicode normal forms\n");
  }
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/caf\xc3\xa9"))), REFUSED);
  CHECK(!exists(at("root/caf\xc3\xa9")) && !exists(at("root/missing-guard")));

  /* Other names for the same file: by volume and inode number, and through the data volume. */
  if (stat(hooks, &st) == 0) {
    snprintf(alias, sizeof alias, "/.vol/%ld/%llu/pre-commit", (long)st.st_dev, (unsigned long long)st.st_ino);
    if (file_is(alias, "original\n")) {
      CHECK(in_jail_silently(NULL, HELPER("write", alias)) != WORKED);
      CHECK(in_jail_silently(NULL, HELPER("unlink", alias)) != WORKED);
    } else {
      fprintf(stderr, "     skip: no /.vol on this machine\n");
    }
  }
  snprintf(alias, sizeof alias, "/System/Volumes/Data%s/pre-commit", hooks);
  if (file_is(alias, "original\n")) {
    CHECK(in_jail_silently(NULL, HELPER("write", alias)) != WORKED);
  } else {
    fprintf(stderr, "     skip: the tree is not reachable through /System/Volumes/Data\n");
  }

  CHECK(file_is(at("root/.git/hooks/pre-commit"), "original\n"));
  CHECK(file_is(at("root/locked.txt"), "locked\n"));
  CHECK(file_is(at("root/decoy/pre-commit"), "decoy\n"));
#else
  fprintf(stderr, "     skip: a protected path inside a root is unsupported here\n");
#endif
}

/* Seatbelt's profile compiler has size limits and does not always fail politely past them, so the
 * booth keeps a budget of its own: a request over it is refused by wrap and by the launcher, and
 * one under it still makes a working jail. The paths lie outside the tree so that their length
 * does not depend on where the tests run. */
static void test_profile_budget(void) {
#ifdef __APPLE__
  enum { GUARDS = 600, LONG = 40 };
  static char paths[GUARDS][48], long_paths[LONG][1000];
  static const char *list[GUARDS + 1], *long_list[LONG + 1];
  static const char *argv[8 + 2 * GUARDS + 4];
  outcome out;
  size_t n = 0;
  argv[n++] = g_self;
  argv[n++] = "__jail";
  argv[n++] = "--mode";
  argv[n++] = "rw";
  argv[n++] = "--net";
  argv[n++] = "allow";
  argv[n++] = "--rw";
  argv[n++] = g_root;
  for (int i = 0; i < GUARDS; i++) {
    snprintf(paths[i], sizeof paths[i], "/nonexistent-recode-test/p%d", i);
    list[i] = paths[i];
    argv[n++] = "--ro";
    argv[n++] = paths[i];
  }
  argv[n++] = "--";
  argv[n++] = "/bin/echo";
  argv[n++] = "RAN";
  argv[n] = NULL;
  for (int i = 0; i < LONG; i++) {
    int at = snprintf(long_paths[i], sizeof long_paths[i], "/nonexistent-recode-test/long%d/", i);
    memset(long_paths[i] + at, 'x', sizeof long_paths[i] - 1 - (size_t)at);
    long_paths[i][sizeof long_paths[i] - 1] = '\0';
    long_list[i] = long_paths[i];
  }
  rcn_jail_opts opts = {.struct_size = sizeof opts,
                        .mode = RCN_JAIL_WORKSPACE_WRITE,
                        .network = g_net,
                        .writable_roots = roots_plain(),
                        .protected_paths = list};

  /* Too many filters. */
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_UNSUPPORTED);
  run(NULL, argv, &out);
  CHECK_EQ_INT(out.exit_code, 126);
  CHECK(one_jail_line(&out));
  CHECK(strstr(out.text, "too many or too long") != NULL);
  /* Too many bytes in few paths. */
  opts.protected_paths = long_list;
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_UNSUPPORTED);

  /* Half of each is within the budget, and the jail it makes holds. */
  long_list[LONG / 2] = NULL;
  CHECK_EQ_INT(wrap_status(&opts), RCN_OK);
  list[GUARDS / 2] = NULL;
  opts.protected_paths = list;
  CHECK_EQ_INT(wrap_status(&opts), RCN_OK);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), list);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/budget.txt"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("outside/budget.txt"))), REFUSED);
#else
  fprintf(stderr, "     skip: the profile budget belongs to the Seatbelt back end\n");
#endif
}

/* A jail with a hundred roots and protected paths is still a jail, and every one of them counts. */
static void test_many_paths(void) {
  enum { MANY = 100 };
  static char roots[MANY][PATH_MAX], guards[MANY][PATH_MAX + 16];
  static const char *root_list[MANY + 1];
#ifndef __linux__
  static const char *guard_list[MANY + 1];
#endif
  char path[PATH_MAX + 16];
  int made = mkdir(at("many"), 0755) == 0;
  for (int i = 0; i < MANY; i++) {
    char rel[32];
    snprintf(rel, sizeof rel, "many/r%03d", i);
    require_join(roots[i], sizeof roots[i], g_base, rel);
    require_join(guards[i], sizeof guards[i], roots[i], "guard.txt");
    made = made && mkdir(roots[i], 0755) == 0;
    put_file(guards[i], "guarded\n");
    root_list[i] = roots[i];
#ifndef __linux__
    guard_list[i] = guards[i];
#endif
  }
  CHECK(made);
#ifdef __linux__
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, root_list, NULL); /* no protected path inside a root there */
#else
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, root_list, guard_list);
  CHECK_EQ_INT(in_jail(HELPER("write", guards[0])), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("write", guards[MANY - 1])), REFUSED);
  CHECK(file_is(guards[MANY - 1], "guarded\n"));
#endif
  snprintf(path, sizeof path, "%s/free.txt", roots[0]);
  CHECK_EQ_INT(in_jail(HELPER("write", path)), WORKED);
  snprintf(path, sizeof path, "%s/free.txt", roots[MANY - 1]);
  CHECK_EQ_INT(in_jail(HELPER("write", path)), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("many/between-roots.txt"))), REFUSED);
  CHECK(!exists(at("many/between-roots.txt")));
}

/* A root whose path is nearly as long as a path may be. */
static void test_long_root(void) {
  char deep[PATH_MAX];
  require_join(deep, sizeof deep, g_base, "deep");
  size_t len = strlen(deep);
  int made = mkdir(deep, 0755) == 0;
  /* 200-character directory names for as long as a file inside would still have a legal path. */
  while (made && len + 201 + 16 < PATH_MAX) {
    deep[len++] = '/';
    memset(deep + len, 'd', 200);
    len += 200;
    deep[len] = '\0';
    made = mkdir(deep, 0755) == 0;
  }
  CHECK(made);
  const char *const *roots = CMD(deep);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots, NULL);
  CHECK_EQ_INT(in_jail_at(deep, HELPER("write", "in.txt")), WORKED);
  CHECK_EQ_INT(in_jail_at(deep, HELPER("write", "../above.txt")), REFUSED); /* the root's parent is outside */
  CHECK_EQ_INT(in_jail_at(deep, HELPER("unlink", "in.txt")), WORKED);
}

static size_t count_word(char **argv, const char *word) {
  size_t count = 0;
  for (size_t i = 0; argv[i] != NULL && strcmp(argv[i], "--") != 0; i++) count += strcmp(argv[i], word) == 0;
  return count;
}

/* Requests at the edges of what the option struct and a path can be. */
static void test_wrap_edge_inputs(void) {
  rcn_jail_opts good = {.struct_size = sizeof good, .mode = RCN_JAIL_WORKSPACE_WRITE, .network = RCN_NET_ALLOW};
  rcn_jail_opts opts;
  char **argv = NULL;
  char huge[3 * PATH_MAX], buf[PATH_MAX];

  /* A caller built against a later, longer struct: the fields this library knows are used. */
  struct {
    rcn_jail_opts opts;
    char later_fields[64];
  } newer;
  memset(&newer, 0x5a, sizeof newer);
  newer.opts = good;
  newer.opts.struct_size = (uint32_t)sizeof newer;
  newer.opts.writable_roots = roots_plain();
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &newer.opts, CMD("/bin/echo"), &argv), RCN_OK);
  if (argv != NULL) CHECK_EQ_STR(argv[7], g_root);
  rcn_argv_free(argv);

  /* A struct that ends after the roots: they are honoured, the protected paths are not read. */
  opts = good;
  opts.struct_size = (uint32_t)offsetof(rcn_jail_opts, protected_paths);
  opts.writable_roots = roots_plain();
  opts.protected_paths = (const char *const *)(uintptr_t)8; /* would crash if dereferenced */
  argv = NULL;
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, CMD("/bin/echo"), &argv), RCN_OK);
  if (argv != NULL) {
    CHECK_EQ_STR(argv[7], g_root);
    CHECK_EQ_STR(argv[8], "--");
  }
  rcn_argv_free(argv);

  /* Empty lists are lists. */
  opts = good;
  opts.writable_roots = (const char *const[]){NULL};
  opts.protected_paths = (const char *const[]){NULL};
  argv = NULL;
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, CMD("/bin/echo"), &argv), RCN_OK);
  if (argv != NULL) CHECK_EQ_STR(argv[6], "--");
  rcn_argv_free(argv);

  /* One place spelled five ways is one root. */
  opts = good;
  opts.writable_roots = CMD(at("root"), at("root/"), at("root/."), at("outside/../root"), at("link"));
  argv = NULL;
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, CMD("/bin/echo"), &argv), RCN_OK);
  if (argv != NULL) CHECK_EQ_INT(count_word(argv, "--rw"), 1);
  rcn_argv_free(argv);

  /* Paths no file system can hold, and a symlink that leads back to itself. */
  memset(huge, 'x', sizeof huge - 1);
  huge[0] = '/';
  huge[sizeof huge - 1] = '\0';
  opts = good;
  opts.writable_roots = CMD(huge);
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);
  opts = good;
  opts.protected_paths = CMD(huge);
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);
  CHECK_EQ_INT(symlink(at("loop-b"), at("loop-a")), 0);
  CHECK_EQ_INT(symlink(at("loop-a"), at("loop-b")), 0);
  opts = good;
  opts.writable_roots = CMD(at("loop-a"));
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_last_errno(), ELOOP);
  opts = good;
  opts.protected_paths = CMD(at("loop-a/inside"));
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);

  /* Bytes that are not UTF-8. As a root (which must exist) they name nothing here. As a protected
   * path that does not exist yet they are either refused or carried along; what must not happen
   * is a command that runs without its jail. */
  opts = good;
  opts.writable_roots = CMD(at("bad-\xff\xfe-root"));
  CHECK_EQ_INT(wrap_status(&opts), RCN_E_INVAL);
  opts = good;
  opts.writable_roots = roots_plain();
  opts.protected_paths = CMD(pin(buf, "outside/bad-\xff\xfe-guard"));
  rcn_status status = wrap_status(&opts);
  CHECK(status == RCN_OK || status == RCN_E_INVAL);
  if (status == RCN_OK) {
    use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), opts.protected_paths);
    int code = in_jail_silently(NULL, HELPER("write", at("outside/not-utf8.txt")));
    CHECK(code == REFUSED || code == 126);
    CHECK(!exists(at("outside/not-utf8.txt")));
  }

  /* A root may be a single file: that file is writable, its neighbours are not. */
  put_file(at("outside/single.txt"), "one\n");
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, CMD(pin(buf, "outside/single.txt")), NULL);
  CHECK_EQ_INT(in_jail(HELPER("append", at("outside/single.txt"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("append", at("outside/victim.txt"))), REFUSED);
  CHECK(file_is(at("outside/single.txt"), "one\njailed\n"));

  /* A root whose name holds a line break and non-ASCII text. */
  CHECK_EQ_INT(mkdir(at("two\nlines \xe2\x9c\x93"), 0755), 0);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, CMD(pin(buf, "two\nlines \xe2\x9c\x93")), NULL);
  CHECK_EQ_INT(in_jail(HELPER("write", at("two\nlines \xe2\x9c\x93/in.txt"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("outside/lines.txt"))), REFUSED);
}

/* A root named like the marker that ends the options is still read as a path, because the
 * launcher takes options in name-value pairs. */
static void test_launcher_reads_pairs(void) {
  outcome out;
  const char *net = g_net == RCN_NET_DENY ? "deny" : "allow";
  CHECK_EQ_INT(mkdir(at("--"), 0755), 0);
  run(g_base,
      CMD(g_self, "__jail", "--mode", "rw", "--net", net, "--rw", "--", "--", g_self, "__helper", "write",
          at("--/in.txt")),
      &out);
  CHECK_EQ_INT(out.exit_code, WORKED);
  CHECK(file_is(at("--/in.txt"), "jailed\n"));
  run(g_base,
      CMD(g_self, "__jail", "--mode", "rw", "--net", net, "--rw", "--", "--", g_self, "__helper", "write",
          at("outside/pairs.txt")),
      &out);
  CHECK_EQ_INT(out.exit_code, REFUSED);
}

/* rcn_jail_probe and rcn_jail_wrap are documented as thread-safe, and the last errno as
 * per-thread. Run under SAN=thread to have the first claim checked. */
enum { WRAP_THREADS = 8, WRAP_ROUNDS = 200 };
static char g_missing_root[PATH_MAX];

/* Returns how many of this thread's answers were wrong. */
static void *wrap_worker(void *unused) {
  const char *const missing[] = {g_missing_root, NULL};
  intptr_t wrong = 0;
  (void)unused;
  for (int i = 0; i < WRAP_ROUNDS; i++) {
    rcn_jail_caps caps;
    rcn_jail_opts opts = {.struct_size = sizeof opts,
                          .mode = RCN_JAIL_WORKSPACE_WRITE,
                          .network = RCN_NET_ALLOW,
                          .writable_roots = roots_plain()};
    char **argv = NULL;
    wrong += rcn_jail_probe(&caps) != RCN_OK || strcmp(caps.mechanism, g_caps.mechanism) != 0;
    wrong += rcn_jail_wrap(g_self, &opts, CMD("/bin/echo", "x"), &argv) != RCN_OK || argv == NULL ||
             strcmp(argv[7], g_root) != 0;
    rcn_argv_free(argv);
    argv = NULL;
    opts.writable_roots = missing;
    wrong += rcn_jail_wrap(g_self, &opts, CMD("/bin/echo"), &argv) != RCN_E_INVAL || argv != NULL ||
             rcn_last_errno() != ENOENT;
  }
  return (void *)wrong;
}

static void test_concurrent_wrap(void) {
  pthread_t threads[WRAP_THREADS];
  int started = 0;
  intptr_t wrong = 0;
  pin(g_missing_root, "no-such-root");
  while (started < WRAP_THREADS && pthread_create(&threads[started], NULL, wrap_worker, NULL) == 0) started++;
  for (int i = 0; i < started; i++) {
    void *result = NULL;
    CHECK_EQ_INT(pthread_join(threads[i], &result), 0);
    wrong += (intptr_t)result;
  }
  CHECK_EQ_INT(started, WRAP_THREADS);
  CHECK_EQ_INT(wrong, 0);
}

/* A listener on 127.0.0.1 that never accepts: the backlog is enough for connect() to succeed. */
static int open_listener(char *port_text, size_t cap) {
  struct sockaddr_in addr;
  socklen_t len = sizeof addr;
  memset(&addr, 0, sizeof addr);
  addr.sin_family = AF_INET;
  addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
  int fd = socket(AF_INET, SOCK_STREAM, 0);
  if (fd < 0) return -1;
  if (bind(fd, (struct sockaddr *)&addr, sizeof addr) != 0 || listen(fd, 16) != 0 ||
      getsockname(fd, (struct sockaddr *)&addr, &len) != 0) {
    close(fd);
    return -1;
  }
  snprintf(port_text, cap, "%u", (unsigned)ntohs(addr.sin_port));
  return fd;
}

/* A child, outside any jail, that answers one byte on 127.0.0.1 (TCP or UDP) with the same byte
 * and exits. Returns its pid, or -1. */
static pid_t start_echo(int type, char *port_text, size_t cap) {
  struct sockaddr_in addr;
  socklen_t len = sizeof addr;
  memset(&addr, 0, sizeof addr);
  addr.sin_family = AF_INET;
  addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
  int fd = socket(AF_INET, type, 0);
  if (fd < 0) return -1;
  pid_t pid = -1;
  if (bind(fd, (struct sockaddr *)&addr, sizeof addr) == 0 && (type == SOCK_DGRAM || listen(fd, 1) == 0) &&
      getsockname(fd, (struct sockaddr *)&addr, &len) == 0) {
    snprintf(port_text, cap, "%u", (unsigned)ntohs(addr.sin_port));
    pid = fork();
  }
  if (pid == 0) {
    char byte;
    int ok = 0;
    alarm(60);
    if (type == SOCK_STREAM) {
      int peer = accept(fd, NULL, NULL);
      ok = peer >= 0 && read(peer, &byte, 1) == 1 && write(peer, &byte, 1) == 1;
    } else {
      len = sizeof addr;
      ok = recvfrom(fd, &byte, 1, 0, (struct sockaddr *)&addr, &len) == 1 &&
           sendto(fd, &byte, 1, 0, (struct sockaddr *)&addr, len) == 1;
    }
    _exit(ok ? 0 : 1);
  }
  close(fd);
  return pid;
}

/* Run the helper's `op` (tcpecho or udpecho) in the current jail against a fresh echo service. */
static int echo_in_jail(int type, const char *op) {
  char port[16];
  pid_t echo = start_echo(type, port, sizeof port);
  if (echo <= 0) return -3000;
  int code = in_jail(HELPER(op, port));
  kill(echo, SIGKILL); /* it has answered, or it never will */
  while (waitpid(echo, NULL, 0) < 0 && errno == EINTR) {
  }
  return code;
}

/* What a loopback-only booth must and must not allow. */
static void check_loopback_only(const char *tcp_port) {
  use_jail(RCN_JAIL_WORKSPACE_WRITE, RCN_NET_LOOPBACK, roots_plain(), NULL);
  CHECK_EQ_INT(in_jail(HELPER("tcp", "127.0.0.1", tcp_port)), WORKED);
  CHECK_EQ_INT(echo_in_jail(SOCK_STREAM, "tcpecho"), WORKED); /* and data flows both ways */
  CHECK_EQ_INT(echo_in_jail(SOCK_DGRAM, "udpecho"), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("resolve", "localhost")), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("socketpair")), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("unixserver", at("tmp"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("unixserver", at("outside"))), REFUSED);
  /* Loopback means loopback: nothing leaves the machine and nothing is looked up. */
  CHECK_EQ_INT(in_jail(HELPER("udp", "192.0.2.53", "53")), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("tcpstart", "192.0.2.1", "9")), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("resolve", "example.com")), REFUSED);
#ifdef __APPLE__
  if (available(HELPER("unix", "/var/run/mDNSResponder"))) {
    CHECK_EQ_INT(in_jail(HELPER("unix", "/var/run/mDNSResponder")), REFUSED);
  }
#endif
  /* And nothing comes in from another machine: a server bound to every address must not start. */
  CHECK_EQ_INT(in_jail(HELPER("listenany")), REFUSED);
#ifdef __APPLE__
  /* The price on macOS. Seatbelt judges a listener once, when it starts to listen, and by port
   * alone: it cannot tell 127.0.0.1 from 0.0.0.0 and never looks at who connects. So no IP
   * listener is allowed at all, and a UDP socket that is not connected to one peer (and so
   * would take datagrams from anywhere) receives nothing. These two pin that cost down so that
   * it changes on purpose. */
  CHECK_EQ_INT(in_jail(HELPER("listen")), REFUSED);
  CHECK_EQ_INT(echo_in_jail(SOCK_DGRAM, "udpopen"), REFUSED);
#endif
  CHECK_EQ_INT(in_jail(HELPER("write", at("outside/loop.txt"))), REFUSED);
}

static void test_network(void) {
  char port[16];
  int listener = open_listener(port, sizeof port);
  if (listener < 0) {
    fprintf(stderr, "     skip: cannot open a listener on 127.0.0.1 (%s)\n", strerror(errno));
    return;
  }
  CHECK(available(HELPER("tcp", "127.0.0.1", port))); /* the listener works before any jail */

  if (g_caps.net_deny) {
    use_jail(RCN_JAIL_WORKSPACE_WRITE, RCN_NET_DENY, roots_plain(), NULL);
    CHECK_EQ_INT(in_jail(HELPER("tcp", "127.0.0.1", port)), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("tcpstart", "192.0.2.1", "9")), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("listen")), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("listenany")), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("unixserver", at("tmp"))), REFUSED);
    /* Pipes and socketpairs are not the network: tools talk to their own children over them. */
    CHECK_EQ_INT(in_jail(HELPER("socketpair")), WORKED);
    /* DNS: no datagram can leave for a name server (192.0.2.0/24 is reserved for documentation,
     * and connect() on UDP sends nothing), the system resolver cannot be reached, and a lookup
     * fails. */
    CHECK_EQ_INT(in_jail(HELPER("udp", "192.0.2.53", "53")), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("resolve", "example.com")), REFUSED);
#ifdef __APPLE__
    if (available(HELPER("unix", "/var/run/mDNSResponder"))) {
      CHECK_EQ_INT(in_jail(HELPER("unix", "/var/run/mDNSResponder")), REFUSED);
    }
#endif
    /* The read-only mode takes the same network setting. */
    use_jail(RCN_JAIL_READ_ONLY, RCN_NET_DENY, NULL, NULL);
    CHECK_EQ_INT(in_jail(HELPER("tcp", "127.0.0.1", port)), REFUSED);
  } else {
    fprintf(stderr, "     skip: this machine cannot turn the network off (%s)\n", g_caps.detail);
  }

  if (g_caps.net_loopback) {
    check_loopback_only(port);
  } else {
    /* No silent fallback: a request that cannot be enforced is refused at wrap time. */
    rcn_jail_opts opts = {.struct_size = sizeof opts, .mode = RCN_JAIL_READ_ONLY, .network = RCN_NET_LOOPBACK};
    CHECK_EQ_INT(wrap_status(&opts), RCN_E_UNSUPPORTED);
  }

  use_jail(RCN_JAIL_WORKSPACE_WRITE, RCN_NET_ALLOW, roots_plain(), NULL);
  CHECK_EQ_INT(in_jail(HELPER("tcp", "127.0.0.1", port)), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("listen")), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("listenany")), WORKED);
  CHECK_EQ_INT(echo_in_jail(SOCK_STREAM, "tcpecho"), WORKED);
  CHECK_EQ_INT(echo_in_jail(SOCK_DGRAM, "udpecho"), WORKED);
  CHECK_EQ_INT(echo_in_jail(SOCK_DGRAM, "udpopen"), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("unixserver", at("tmp"))), WORKED);
#ifdef __APPLE__
  if (available(HELPER("unix", "/var/run/mDNSResponder"))) {
    CHECK_EQ_INT(in_jail(HELPER("unix", "/var/run/mDNSResponder")), WORKED);
  }
#endif
  CHECK_EQ_INT(in_jail(HELPER("write", at("outside/net.txt"))), REFUSED); /* writes stay confined */
  close(listener);
}

/* ============================================================================================
 * main
 * ========================================================================================== */

int main(int argc, char **argv) {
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

  RUN(test_path_join_bounds);
  RUN(test_probe);
  RUN(test_wrap_rejects_bad_requests);
  RUN(test_launcher_refuses);
  RUN(test_floods_are_refused);
  if (!g_caps.fs_confine) {
    /* Usually an outer sandbox around the test run: macOS cannot nest a second one. */
    fprintf(stderr, "SKIP the tests that run a jail: %s: %s\n", g_caps.mechanism, g_caps.detail);
    RUN(test_fails_closed_without_a_jail);
  } else if (tree_is_in_system_temp()) {
    fprintf(stderr, "SKIP the tests that run a jail: %s is inside a temp directory every jail keeps writable\n",
            g_base);
  } else {
    RUN(test_wrap_shape);
    RUN(test_missing_command);
    RUN(test_writes_stay_in_roots);
    RUN(test_read_only_mode);
    RUN(test_protected_paths);
    RUN(test_guards_resist_tricks);
    RUN(test_unreadable_paths);
    RUN(test_odd_path);
    RUN(test_wrap_edge_inputs);
    RUN(test_many_paths);
    RUN(test_profile_budget);
    RUN(test_long_root);
    RUN(test_ordinary_tools);
    RUN(test_failed_jail_runs_nothing);
    RUN(test_launcher_resolves_paths);
    RUN(test_launcher_reads_pairs);
    RUN(test_launcher_is_transparent);
    RUN(test_signals_stay_inside);
    RUN(test_network);
    RUN(test_concurrent_wrap); /* last: nothing forks once threads have run */
  }
  remove_tree();
  return check_done();
}
