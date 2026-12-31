/* Collecting a child that has ended. It is the one moment at which the system says what the child used, so the status
 * and those numbers are taken with one call. */
#include "proc_internal.h"

#include <sys/resource.h>
#include <sys/wait.h>

static uint64_t in_us(struct timeval time) { return (uint64_t)time.tv_sec * 1000000u + (uint64_t)time.tv_usec; }

/* macOS counts it in bytes, and the others in kilobytes. */
static uint64_t peak_of(const struct rusage *used) {
#ifdef __APPLE__
  return (uint64_t)used->ru_maxrss;
#else
  return (uint64_t)used->ru_maxrss * 1024u;
#endif
}

pid_t pr_reap(pid_t pid, int *status, int flags, pr_usage *used) {
  struct rusage said;
  pid_t got;
  do {
    got = wait4(pid, status, flags, used != NULL ? &said : NULL);
  } while (got < 0 && errno == EINTR);
  if (got > 0 && used != NULL) {
    used->known = true;
    used->cpu_us = in_us(said.ru_utime) + in_us(said.ru_stime);
    used->peak_bytes = peak_of(&said);
  }
  /* The child has to be collected also when the numbers cannot be had. */
  if (got < 0 && used != NULL && errno != ECHILD) return pr_reap(pid, status, flags, NULL);
  return got;
}

uint64_t pr_inherited_peak(void) {
#ifdef __linux__
  /* getrusage can say more than the child was handed: it also counts what this program was handed when it was started
   * itself. So it only has to do where there is no /proc. */
  char text[4096];
  uint64_t kilobytes;
  if (rcn_read_text("/proc/self/status", text, sizeof text) && rcn_number_after(text, "VmHWM:", &kilobytes))
    return kilobytes * 1024u;
  struct rusage own;
  return getrusage(RUSAGE_SELF, &own) == 0 ? peak_of(&own) : UINT64_MAX;
#else
  return 0;
#endif
}
