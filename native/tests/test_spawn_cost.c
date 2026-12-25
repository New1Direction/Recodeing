/* Starting a command must not get slower the more memory the host holds. fork() copies the page
 * tables of all of it, and afterwards each page the host writes costs it one fault; a child that
 * borrows the memory costs nothing of the kind. Faults are counted because time is not reliable.
 *
 * Nothing is checked where the module still forks: see PR_BORROW_MEMORY in proc_internal.h. */
#include "check.h"
#include "proc_internal.h"
#include "recode_native.h"

#include <sys/mman.h>
#include <sys/resource.h>
#include <unistd.h>

#ifdef PR_BORROW_MEMORY
static long minor_faults(void) {
  struct rusage usage;
  return getrusage(RUSAGE_SELF, &usage) == 0 ? usage.ru_minflt : -1;
}

static void test_spawn_does_not_copy_the_host(void) {
  enum { PAGES = 8192 };
  size_t page = (size_t)sysconf(_SC_PAGESIZE);
  size_t bytes = PAGES * page;
  char *held = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  CHECK(held != MAP_FAILED);
  if (held == MAP_FAILED) return;
  (void)madvise(held, bytes, MADV_NOHUGEPAGE); /* one page, one possible fault */
  for (size_t at = 0; at < bytes; at += page) held[at] = 1;

  static const char *const argv[] = {"/bin/sh", "-c", "read line", NULL};
  static const char *const envp[] = {"PATH=/usr/bin:/bin", NULL};
  rcn_spawn_opts opts;
  memset(&opts, 0, sizeof opts);
  opts.struct_size = sizeof opts;
  opts.argv = argv;
  opts.envp = envp;
  opts.stdin_mode = RCN_STDIN_PIPE; /* so the child is alive while the host writes */
  rcn_proc *p = NULL;
  long before = minor_faults();
  CHECK_EQ_INT(rcn_proc_spawn(&opts, &p), RCN_OK);
  for (size_t at = 0; at < bytes; at += page) held[at] = 2;
  long faults = minor_faults() - before;
  if (faults >= PAGES / 4) fprintf(stderr, "%ld faults for %d pages: the host was copied\n", faults, PAGES);
  CHECK(before >= 0 && faults < PAGES / 4);
  rcn_proc_free(p);
  munmap(held, bytes);
}
#endif

int main(void) {
  alarm(60);
#ifdef PR_BORROW_MEMORY
  RUN(test_spawn_does_not_copy_the_host);
#endif
  return check_done();
}
