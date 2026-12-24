/* Runs a program and prints what it cost as JSON: wall time, CPU time and peak resident memory.
 * A small program does this because Linux carries the peak of the calling process over exec: started
 * from Python, every program would seem to have used Python's memory. */
#include <fcntl.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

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
  if (pid < 0 || wait4(pid, &status, 0, &use) != pid) return 1;
  clock_gettime(CLOCK_MONOTONIC, &b);
  long rss = use.ru_maxrss;
#ifdef __APPLE__
  rss /= 1024;
#endif
  printf("{\"ms\":%.3f,\"cpu_ms\":%.3f,\"peak_kib\":%ld,\"exit\":%d}\n",
         (double)(b.tv_sec - a.tv_sec) * 1e3 + (double)(b.tv_nsec - a.tv_nsec) / 1e6,
         (double)(use.ru_utime.tv_sec + use.ru_stime.tv_sec) * 1e3 + (double)(use.ru_utime.tv_usec + use.ru_stime.tv_usec) / 1e3,
         rss, WIFEXITED(status) ? WEXITSTATUS(status) : -1);
  return 0;
}
