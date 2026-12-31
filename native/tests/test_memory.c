/* Tests for how tight memory is: on this machine, and with made-up files for what Linux says about it. They live in a
 * mkdtemp directory that is removed again. */
#include "check.h"
#include "memory_internal.h"

#include <fcntl.h>
#include <limits.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>

#define UNKNOWN (-1) /* for the available bytes */

static char root[PATH_MAX];

static const char *const folders[] = {"/proc",   "/proc/self",     "/proc/pressure",     "/sys",
                                      "/sys/fs", "/sys/fs/cgroup", "/sys/fs/cgroup/box", "/sys/fs/cgroup/box/app"};
static const char *const names[] = {"meminfo",        "memory",          "cgroup",     "memory.max",
                                    "memory.current", "memory.pressure", "memory.stat"};
#define COUNT(list) (sizeof(list) / sizeof(list)[0])

static void give(const char *path, const char *text) {
  char whole[PATH_MAX + 128];
  snprintf(whole, sizeof whole, "%s%s", root, path);
  int fd = open(whole, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
  CHECK(fd >= 0);
  CHECK_EQ_INT(write(fd, text, strlen(text)), strlen(text));
  close(fd);
}

/* Take every file out of the tree again. */
static void forget(void) {
  char whole[PATH_MAX + 128];
  for (size_t i = 0; i < COUNT(folders); i++) {
    for (size_t k = 0; k < COUNT(names); k++) {
      snprintf(whole, sizeof whole, "%s%s/%s", root, folders[i], names[k]);
      unlink(whole);
    }
  }
}

static void check_tree(int line, uint64_t total, int64_t available, int32_t pressure) {
  rcn_memory_info info;
  memset(&info, 0, sizeof info);
  CHECK(mem_read_linux(root, &info));
  if (info.total_bytes != total || info.has_available != (available != UNKNOWN) || info.pressure != pressure)
    fprintf(stderr, "FAIL is about line %d\n", line);
  CHECK_EQ_INT(info.total_bytes, total);
  CHECK_EQ_INT(info.has_available, available != UNKNOWN);
  CHECK_EQ_INT(info.available_bytes, available == UNKNOWN ? 0 : available);
  CHECK_EQ_INT(info.pressure, pressure);
}
#define TREE_IS(total, available, pressure) check_tree(__LINE__, total, available, pressure)

#define MEMINFO(total, available) \
  "MemTotal:       " total " kB\nMemFree:           12 kB\nMemAvailable:   " available " kB\nBuffers:           34 kB\n"
#define STALLED(some, full)                                      \
  "some avg10=" some " avg60=99.00 avg300=99.00 total=123456\n" \
  "full avg10=" full " avg60=99.00 avg300=99.00 total=123456\n"
#define MACHINE 1024000000 /* a million kB */
#define BOX "/sys/fs/cgroup/box"
#define APP "/sys/fs/cgroup/box/app"

/* ------------------------------------------------------------------------------------------------
 * This machine
 * ---------------------------------------------------------------------------------------------- */

static void test_this_machine_says_how_much_it_has(void) {
  rcn_memory_info info;
  memset(&info, 0xff, sizeof info);
  CHECK_EQ_INT(rcn_memory(&info), RCN_OK);
  uint64_t installed = (uint64_t)sysconf(_SC_PHYS_PAGES) * (uint64_t)sysconf(_SC_PAGESIZE);
  CHECK(info.total_bytes > 0 && info.total_bytes <= installed);
  CHECK_EQ_INT(info.has_available, 1);
  CHECK(info.available_bytes > 0 && info.available_bytes <= info.total_bytes);
  CHECK(info.pressure >= RCN_PRESSURE_NORMAL && info.pressure <= RCN_PRESSURE_CRITICAL);
  fprintf(stderr, "note: %llu MiB, %llu of them available, pressure %d\n", (unsigned long long)info.total_bytes >> 20,
          (unsigned long long)info.available_bytes >> 20, info.pressure);
  CHECK_EQ_INT(rcn_memory(NULL), RCN_E_INVAL);
}

/* ------------------------------------------------------------------------------------------------
 * What Linux says, on a made-up tree
 * ---------------------------------------------------------------------------------------------- */

static void test_the_time_lost_to_waiting_is_the_pressure(void) {
  forget();
  give("/proc/meminfo", MEMINFO("1000000", "600000"));
  give("/proc/pressure/memory", STALLED("0.00", "0.00"));
  TREE_IS(MACHINE, 614400000, RCN_PRESSURE_NORMAL);
  give("/proc/pressure/memory", STALLED("10.00", "10.00"));
  TREE_IS(MACHINE, 614400000, RCN_PRESSURE_NORMAL);
  give("/proc/pressure/memory", STALLED("10.01", "0.00"));
  TREE_IS(MACHINE, 614400000, RCN_PRESSURE_WARNING);
  give("/proc/pressure/memory", STALLED("100.00", "10.01"));
  TREE_IS(MACHINE, 614400000, RCN_PRESSURE_CRITICAL);
  /* Little is free, but nobody has to wait for more. */
  give("/proc/meminfo", MEMINFO("1000000", "10000"));
  give("/proc/pressure/memory", STALLED("0.00", "0.00"));
  TREE_IS(MACHINE, 10240000, RCN_PRESSURE_NORMAL);
}

static void test_without_it_the_share_that_is_left_is_the_pressure(void) {
  const struct {
    const char *text;
    int64_t available;
    int32_t pressure;
  } cases[] = {
      {MEMINFO("1000000", "100000"), 102400000, RCN_PRESSURE_NORMAL},
      {MEMINFO("1000000", "99999"), 102398976, RCN_PRESSURE_WARNING},
      {MEMINFO("1000000", "50000"), 51200000, RCN_PRESSURE_WARNING},
      {MEMINFO("1000000", "49999"), 51198976, RCN_PRESSURE_CRITICAL},
      {MEMINFO("1000000", "0"), 0, RCN_PRESSURE_CRITICAL},
  };
  for (size_t i = 0; i < COUNT(cases); i++) {
    forget();
    give("/proc/meminfo", cases[i].text);
    TREE_IS(MACHINE, cases[i].available, cases[i].pressure);
    give("/proc/pressure/memory", "something else\n");
    TREE_IS(MACHINE, cases[i].available, cases[i].pressure);
  }
}

static void test_what_is_not_said_is_unknown(void) {
  rcn_memory_info info;
  memset(&info, 0, sizeof info);
  forget();
  CHECK(!mem_read_linux(root, &info));
  const char *const useless[] = {"", "MemTotal:\n", "MemTotal: lots\n", "MemTotal: 0 kB\n", "MemTotal: 1000000",
                                 "MemTotal: 99999999999999999999999 kB\n", "MemTotal: 18014398509481984 kB\n",
                                 "NotMemTotal: 1000000 kB\n"};
  for (size_t i = 0; i < COUNT(useless); i++) {
    give("/proc/meminfo", useless[i]);
    CHECK(!mem_read_linux(root, &info));
    CHECK_EQ_INT(info.total_bytes, 0);
  }

  /* A kernel from before 2014 does not estimate what is available. */
  give("/proc/meminfo", "MemTotal: 1000000 kB\nMemFree: 12 kB\n");
  TREE_IS(MACHINE, UNKNOWN, RCN_PRESSURE_UNKNOWN);
  give("/proc/pressure/memory", STALLED("11.00", "0.00"));
  TREE_IS(MACHINE, UNKNOWN, RCN_PRESSURE_WARNING);
  /* More than there is cannot be available. */
  give("/proc/meminfo", MEMINFO("1000000", "1000001"));
  TREE_IS(MACHINE, MACHINE, RCN_PRESSURE_WARNING);
}

/* A group whose limit is 200 MB, of which 50 MB are left and 30 MB more can be taken back. */
static void give_a_group(const char *line) {
  forget();
  give("/proc/meminfo", MEMINFO("1000000", "600000"));
  give("/proc/pressure/memory", STALLED("0.00", "0.00"));
  give("/proc/self/cgroup", line);
  give(APP "/memory.max", "200000000\n");
  give(APP "/memory.current", "150000000\n");
  give(APP "/memory.stat", "anon 100000000\nfile 50000000\ninactive_file 30000000\nactive_file 20000000\n");
  give(APP "/memory.pressure", STALLED("0.00", "0.00"));
}

static void test_the_limit_of_a_group_counts_instead(void) {
  give_a_group("0::/box/app\n");
  TREE_IS(200000000, 80000000, RCN_PRESSURE_NORMAL);
  give(APP "/memory.pressure", STALLED("50.00", "20.00"));
  TREE_IS(200000000, 80000000, RCN_PRESSURE_CRITICAL);
  give_a_group("12:memory:/somewhere\n1:name=systemd:/else\n0::/box/app\n");
  TREE_IS(200000000, 80000000, RCN_PRESSURE_NORMAL);

  /* No limit, or one that the machine cannot reach. */
  give(APP "/memory.max", "max\n");
  TREE_IS(MACHINE, 614400000, RCN_PRESSURE_NORMAL);
  give(APP "/memory.max", "1024000000\n");
  TREE_IS(MACHINE, 614400000, RCN_PRESSURE_NORMAL);
  give(APP "/memory.max", "1023999999\n");
  TREE_IS(1023999999, 614400000, RCN_PRESSURE_NORMAL);
}

static void test_a_group_can_be_full(void) {
  give_a_group("0::/box/app\n");
  give(APP "/memory.current", "230000001\n"); /* its limit can be lowered below what it has */
  TREE_IS(200000000, 0, RCN_PRESSURE_NORMAL);
  give(APP "/memory.stat", "inactive_file 999999999\n");
  TREE_IS(200000000, 200000000, RCN_PRESSURE_NORMAL);
}

static void test_a_limit_further_up_counts_too(void) {
  give_a_group("0::/box/app\n");
  give(BOX "/memory.max", "300000000\n");
  give(BOX "/memory.current", "290000000\n");
  TREE_IS(200000000, 10000000, RCN_PRESSURE_NORMAL);

  give(APP "/memory.max", "max\n");
  give(BOX "/memory.pressure", STALLED("12.00", "0.00"));
  TREE_IS(300000000, 10000000, RCN_PRESSURE_WARNING);

  /* In a container the group is at the top of what can be seen. */
  give_a_group("0::/\n");
  TREE_IS(MACHINE, 614400000, RCN_PRESSURE_NORMAL);
  give("/sys/fs/cgroup/memory.max", "200000000\n");
  give("/sys/fs/cgroup/memory.current", "150000000\n");
  TREE_IS(200000000, 50000000, RCN_PRESSURE_NORMAL);
}

static void test_a_group_that_says_only_part_of_it(void) {
  give_a_group("0::/box/app\n");
  char whole[PATH_MAX + 128];
  snprintf(whole, sizeof whole, "%s%s", root, APP "/memory.pressure");
  CHECK_EQ_INT(unlink(whole), 0);
  give("/proc/pressure/memory", STALLED("30.00", "0.00")); /* the machine's has the group's in it */
  TREE_IS(200000000, 80000000, RCN_PRESSURE_WARNING);
  snprintf(whole, sizeof whole, "%s%s", root, "/proc/pressure/memory");
  CHECK_EQ_INT(unlink(whole), 0);
  give(APP "/memory.current", "221000000\n");
  TREE_IS(200000000, 9000000, RCN_PRESSURE_CRITICAL);

  snprintf(whole, sizeof whole, "%s%s", root, APP "/memory.current");
  CHECK_EQ_INT(unlink(whole), 0);
  TREE_IS(200000000, UNKNOWN, RCN_PRESSURE_UNKNOWN);

  /* A group that cannot be seen from here, and no group at all. */
  give_a_group("0::/../../box/app\n");
  TREE_IS(MACHINE, 614400000, RCN_PRESSURE_NORMAL);
  give_a_group("9:memory:/box/app\n");
  TREE_IS(MACHINE, 614400000, RCN_PRESSURE_NORMAL);
}

int main(void) {
  const char *base = getenv("TMPDIR");
  if (base == NULL || base[0] == '\0') base = "/tmp";
  snprintf(root, sizeof root, "%s/rcn-memory-XXXXXX", base);
  if (mkdtemp(root) == NULL) return 1;
  char whole[PATH_MAX + 128];
  for (size_t i = 0; i < COUNT(folders); i++) {
    snprintf(whole, sizeof whole, "%s%s", root, folders[i]);
    CHECK_EQ_INT(mkdir(whole, 0700), 0);
  }

  RUN(test_this_machine_says_how_much_it_has);
  RUN(test_the_time_lost_to_waiting_is_the_pressure);
  RUN(test_without_it_the_share_that_is_left_is_the_pressure);
  RUN(test_what_is_not_said_is_unknown);
  RUN(test_the_limit_of_a_group_counts_instead);
  RUN(test_a_group_can_be_full);
  RUN(test_a_limit_further_up_counts_too);
  RUN(test_a_group_that_says_only_part_of_it);

  forget();
  for (size_t i = COUNT(folders); i-- > 0;) {
    snprintf(whole, sizeof whole, "%s%s", root, folders[i]);
    CHECK_EQ_INT(rmdir(whole), 0);
  }
  CHECK_EQ_INT(rmdir(root), 0);
  return check_done();
}
