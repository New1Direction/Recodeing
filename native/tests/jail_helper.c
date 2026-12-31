/* The helper program inside test_jail (see jail_helper.h). Moved unchanged out of test_jail.c. */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#ifndef _DARWIN_C_SOURCE
#define _DARWIN_C_SOURCE
#endif

#include "jail_helper.h"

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

#include <stdio.h>
#include <string.h>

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

/* Connect to each port of the list `ports` ("80,81") at `host`, an IPv4 or IPv6 address, and print a
 * letter for each: w when it worked, r when it was refused, b for anything else. */
static int helper_reach(const char *host, const char *ports) {
  for (const char *p = ports; p != NULL && *p != '\0'; p = strchr(p, ',') != NULL ? strchr(p, ',') + 1 : NULL) {
    struct sockaddr_in v4 = {.sin_family = AF_INET, .sin_port = htons((uint16_t)strtoul(p, NULL, 10))};
    struct sockaddr_in6 v6 = {.sin6_family = AF_INET6, .sin6_port = v4.sin_port};
    int is_v4 = inet_pton(AF_INET, host, &v4.sin_addr) == 1;
    if (!is_v4 && inet_pton(AF_INET6, host, &v6.sin6_addr) != 1) return BROKEN;
    int fd = socket(is_v4 ? AF_INET : AF_INET6, SOCK_STREAM, 0);
    int rc = -1;
    if (fd >= 0) rc = is_v4 ? connect(fd, (struct sockaddr *)&v4, sizeof v4) : connect(fd, (struct sockaddr *)&v6, sizeof v6);
    putchar("wrb"[verdict(rc)]);
    if (fd >= 0) close(fd);
  }
  putchar('\n');
  return WORKED;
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

/* Leave a program running in a session of its own, without a parent, a terminal or an open file, as a
 * server does that puts itself in the background, and print its id. It ends by itself after a while. */
static int helper_leave(void) {
  pid_t pid = fork();
  if (pid < 0) return verdict(-1);
  if (pid == 0) {
    if (setsid() < 0 || chdir("/") != 0) _exit(1);
    pid_t left = fork();
    if (left != 0) {
      printf("%ld\n", (long)left);
      _exit(fflush(stdout) != 0 || left < 0);
    }
    for (int fd = 0; fd < 64; fd++) close(fd);
    sleep(60);
    _exit(0);
  }
  int status = 0;
  return waitpid(pid, &status, 0) == pid && status == 0 ? WORKED : BROKEN;
}

int helper_main(int argc, char **argv) {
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
  if (strcmp(op, "leave") == 0) return helper_leave();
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
  if (strcmp(op, "reach") == 0) return helper_reach(a, b);
#ifdef __APPLE__
  /* An atomic exchange of two names: a rename in both directions at once. */
  if (strcmp(op, "swap") == 0) return verdict(renamex_np(a, b, RENAME_SWAP));
#endif
  return BROKEN;
}
