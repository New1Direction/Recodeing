/* How long rcn_proc_spawn takes in a host that has a lot of memory in use.
 *
 *   make -C bench/loop-latency
 *   bench/loop-latency/build/spawn 0 128 512 1024      megabytes of memory the host has touched
 *
 * Each line: the median time of the spawn call itself, the median time from the call to the exit
 * of `/bin/true`, and how long the host then needs to write to all of its memory once. The last is
 * the part of fork() that does not show in the call: every page is shared copy-on-write until the
 * child has started, and a host that writes meanwhile pays a fault for each. */
#include "recode_native.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define RUNS 200

static double now_us(void) {
  struct timespec t;
  clock_gettime(CLOCK_MONOTONIC, &t);
  return (double)t.tv_sec * 1e6 + (double)t.tv_nsec / 1e3;
}

static int by_value(const void *a, const void *b) {
  double x = *(const double *)a, y = *(const double *)b;
  return (x > y) - (x < y);
}

static double median(double *values, size_t count) {
  qsort(values, count, sizeof *values, by_value);
  return values[count / 2];
}

static void touch(unsigned char *memory, size_t bytes, unsigned char value) {
  for (size_t at = 0; at < bytes; at += 4096) memory[at] = value;
}

int main(int argc, char **argv) {
  static const char *const command[] = {"/bin/true", NULL};
  static const char *const environment[] = {"PATH=/usr/bin:/bin", NULL};
  printf("%8s %14s %14s %16s\n", "host MiB", "spawn us", "to exit us", "touch all us");
  for (int arg = 1; arg < argc; arg++) {
    size_t bytes = (size_t)strtoul(argv[arg], NULL, 10) << 20;
    unsigned char *memory = bytes ? malloc(bytes) : NULL;
    if (bytes && memory == NULL) return 1;
    touch(memory, bytes, 1);
    double spawn[RUNS], whole[RUNS], after[RUNS];
    for (int i = 0; i < RUNS; i++) {
      rcn_spawn_opts opts;
      memset(&opts, 0, sizeof opts);
      opts.struct_size = sizeof opts;
      opts.argv = command;
      opts.envp = environment;
      rcn_proc *proc = NULL;
      double start = now_us();
      if (rcn_proc_spawn(&opts, &proc) != RCN_OK) return 1;
      spawn[i] = now_us() - start;
      touch(memory, bytes, (unsigned char)i);
      after[i] = now_us() - start - spawn[i];
      unsigned char output[256];
      rcn_pump_event event = {0};
      while (event.kind != RCN_EV_EXIT) {
        if (rcn_proc_pump(proc, -1, output, sizeof output, &event) != RCN_OK) return 1;
      }
      whole[i] = now_us() - start - after[i];
      rcn_proc_free(proc);
    }
    printf("%8zu %14.0f %14.0f %16.0f\n", bytes >> 20, median(spawn, RUNS), median(whole, RUNS), median(after, RUNS));
    free(memory);
  }
  return 0;
}
