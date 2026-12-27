/* Counts what a program does to make its writes durable and how it starts processes, on macOS, where
 * there is no strace and dtrace needs root. Loaded into the program with DYLD_INSERT_LIBRARIES.
 *
 *   ENGINES_COUNTS=FILE   where the counts are added up. A mapped file, so that they are there after
 *                         _exit and after a kill, and so that several processes share them.
 *   ENGINES_SYNC=full     (default) do what the program asked for
 *   ENGINES_SYNC=plain    do fsync() where F_FULLFSYNC or F_BARRIERFSYNC was asked for
 *   ENGINES_SYNC=none     do not wait for the disk at all
 *
 * `plain` makes two programs comparable of which one makes the drive empty its cache and the other
 * does not. `none` shows what is left of a difference when neither waits for the disk.
 *
 * Limits: only calls through the system's C library are seen. A command that a program starts is not
 * counted, as the loader ignores the variable for the system's own programs. */
#include <fcntl.h>
#include <spawn.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

enum { PLAIN, FULL, BARRIER, SPAWN, FORK, SLOTS };
enum { AS_ASKED, ONLY_PLAIN, NOTHING };

static _Atomic unsigned long long fallback[SLOTS];
static _Atomic unsigned long long *counts = fallback;
static int mode = AS_ASKED;

__attribute__((constructor)) static void begin(void) {
  const char *path = getenv("ENGINES_COUNTS"), *how = getenv("ENGINES_SYNC");
  if (how != NULL) mode = strcmp(how, "plain") == 0 ? ONLY_PLAIN : strcmp(how, "none") == 0 ? NOTHING : AS_ASKED;
  int fd = path != NULL ? open(path, O_RDWR | O_CLOEXEC) : -1;
  if (fd < 0) return;
  void *at = mmap(NULL, sizeof fallback, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  if (at != MAP_FAILED) counts = at;
  close(fd);
}

static void count(int slot) { atomic_fetch_add_explicit(&counts[slot], 1, memory_order_relaxed); }

static int my_fsync(int fd) {
  count(PLAIN);
  return mode == NOTHING ? 0 : fsync(fd);
}

/* fcntl takes its third argument as a variable one, which this platform passes on the stack. */
static int my_fcntl(int fd, int command, ...) {
  va_list rest;
  va_start(rest, command);
  void *argument = va_arg(rest, void *);
  va_end(rest);
  if (command == F_FULLFSYNC || command == F_BARRIERFSYNC) {
    count(command == F_FULLFSYNC ? FULL : BARRIER);
    if (mode == NOTHING) return 0;
    if (mode == ONLY_PLAIN) return fsync(fd);
  }
  return fcntl(fd, command, argument);
}

static int my_posix_spawn(pid_t *pid, const char *path, const posix_spawn_file_actions_t *actions,
                          const posix_spawnattr_t *attributes, char *const argv[], char *const env[]) {
  /* posix_spawnp ends here too, once for each folder of PATH, so only a start that worked is one. */
  int failed = posix_spawn(pid, path, actions, attributes, argv, env);
  if (failed == 0) count(SPAWN);
  return failed;
}

static pid_t my_fork(void) {
  count(FORK);
  return fork();
}

#define REPLACE(mine, theirs)                                                                        \
  __attribute__((used, section("__DATA,__interpose"))) static const struct { const void *a, *b; }    \
      swap_##theirs = {(const void *)(unsigned long)&mine, (const void *)(unsigned long)&theirs}
REPLACE(my_fsync, fsync);
REPLACE(my_fcntl, fcntl);
REPLACE(my_posix_spawn, posix_spawn);
REPLACE(my_fork, fork);
