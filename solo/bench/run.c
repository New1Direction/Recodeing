/* Runs a program and prints what it cost as JSON: wall time, CPU time and peak resident memory.
 * A small program does this because Linux carries the peak of the calling process over exec: started
 * from Python, every program would seem to have used Python's memory.
 *
 * On macOS it also prints what the kernel kept about the program itself, read after its end and
 * before it is reaped: peak physical footprint, instructions, energy, wake-ups, bytes written. These
 * leave out the program's own children, which cpu_ms includes. A figure the kernel did not give is
 * left out of the line; it is never printed as 0. */
#include <fcntl.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#ifdef __APPLE__
#include <libproc.h>
#include <mach/mach_time.h>

/* The kernel's record of a program that has ended but was not reaped yet. */
static void print_record(pid_t pid) {
  struct rusage_info_v6 r;
  mach_timebase_info_data_t base;
  if (proc_pid_rusage(pid, RUSAGE_INFO_V6, (rusage_info_t *)&r) != 0 || mach_timebase_info(&base) != 0) return;
  double tick_ms = (double)base.numer / (double)base.denom / 1e6;
  printf("\"own_cpu_ms\":%.3f,\"footprint_peak_kib\":%llu,\"instructions\":%llu,\"p_instructions\":%llu,\"cycles\":%llu,"
         "\"energy_nj\":%llu,\"wakeups\":%llu,\"written_bytes\":%llu,\"pageins\":%llu,",
         (double)(r.ri_user_time + r.ri_system_time) * tick_ms, r.ri_lifetime_max_phys_footprint / 1024, r.ri_instructions,
         r.ri_pinstructions, r.ri_cycles, r.ri_energy_nj, r.ri_pkg_idle_wkups + r.ri_interrupt_wkups, r.ri_logical_writes, r.ri_pageins);
}
#endif

int main(int argc, char **argv) {
  if (argc < 2) return 2;
  struct timespec a, b;
  clock_gettime(CLOCK_MONOTONIC, &a);
  pid_t pid = fork();
  if (pid == 0) {
    int null = open("/dev/null", O_RDWR);
    dup2(null, 0);
    dup2(null, 1);
    dup2(null, 2);
    execvp(argv[1], argv + 1);
    _exit(127);
  }
  int status = 0;
  struct rusage use;
#ifdef __APPLE__
  siginfo_t ended;
  if (pid < 0 || waitid(P_PID, (id_t)pid, &ended, WEXITED | WNOWAIT) != 0) return 1;
  clock_gettime(CLOCK_MONOTONIC, &b);
  putchar('{');
  print_record(pid);
  if (wait4(pid, &status, 0, &use) != pid) return 1;
#else
  if (pid < 0 || wait4(pid, &status, 0, &use) != pid) return 1;
  clock_gettime(CLOCK_MONOTONIC, &b);
  putchar('{');
#endif
  long rss = use.ru_maxrss;
#ifdef __APPLE__
  rss /= 1024;
#endif
  printf("\"ms\":%.3f,\"cpu_ms\":%.3f,\"peak_kib\":%ld,\"exit\":%d}\n",
         (double)(b.tv_sec - a.tv_sec) * 1e3 + (double)(b.tv_nsec - a.tv_nsec) / 1e6,
         (double)(use.ru_utime.tv_sec + use.ru_stime.tv_sec) * 1e3 + (double)(use.ru_utime.tv_usec + use.ru_stime.tv_usec) / 1e3,
         rss, WIFEXITED(status) ? WEXITSTATUS(status) : -1);
  return 0;
}
