/* memory on Linux: what the files under /proc and /sys/fs/cgroup say.
 *
 * Nothing but plain files is read here, so it compiles on every system and is tested there on a made-up tree.
 */
#include "memory_internal.h"

#include <limits.h>
#include <stdio.h>
#include <string.h>

#define GROUPS "/sys/fs/cgroup"
#define KEPT 4096   /* bytes of each file; what is looked for is in its first lines */
#define A_LOT 1000u /* 10 percent of the time, in hundredths of a percent */

static bool read_in(const char *root, const char *folder, const char *name, char text[KEPT]) {
  char whole[PATH_MAX];
  int len = snprintf(whole, sizeof whole, "%s%s/%s", root, folder, name);
  return len > 0 && (size_t)len < sizeof whole && rcn_read_text(whole, text, KEPT);
}

static bool kilobytes(const char *text, const char *label, uint64_t *bytes) {
  uint64_t value;
  if (!rcn_number_after(text, label, &value) || value > UINT64_MAX / 1024) return false;
  *bytes = value * 1024;
  return true;
}

/* How much of the last ten seconds was lost to waiting for memory, by `who`: some tasks, or all at once ("full"). */
static bool lost_time(const char *text, const char *who, unsigned *hundredths) {
  const char *at = rcn_after(text, who);
  unsigned whole, part;
  if (at == NULL || sscanf(at, " avg10=%6u.%2u", &whole, &part) != 2) return false;
  *hundredths = whole * 100 + part;
  return true;
}

static int32_t pressure_in(const char *root, const char *folder, const char *name) {
  char text[KEPT];
  unsigned some, full;
  if (!read_in(root, folder, name, text) || !lost_time(text, "some", &some) || !lost_time(text, "full", &full))
    return RCN_PRESSURE_UNKNOWN;
  if (full > A_LOT) return RCN_PRESSURE_CRITICAL;
  return some > A_LOT ? RCN_PRESSURE_WARNING : RCN_PRESSURE_NORMAL;
}

/* How much more the group in `folder` can have before it reaches `limit`. */
static bool room_in(const char *root, const char *folder, uint64_t limit, uint64_t *room) {
  char text[KEPT];
  uint64_t used, idle;
  if (!read_in(root, folder, "memory.current", text) || !rcn_number_after(text, "", &used)) return false;
  /* What was read from files and is not in use is given up before a group runs out. MemAvailable counts it too. */
  if (read_in(root, folder, "memory.stat", text) && rcn_number_after(text, "inactive_file ", &idle))
    used -= idle < used ? idle : used;
  *room = used < limit ? limit - used : 0;
  return true;
}

/* The process is in a control group, that group in another, and so on. Each can have a limit, and the tightest counts.
 * `folder` receives the group with the lowest limit, or "" if none is lower than what the machine has. */
static void apply_limits(const char *root, rcn_memory_info *out, char folder[PATH_MAX]) {
  folder[0] = '\0';
  char text[KEPT], group[PATH_MAX];
  if (!read_in(root, "/proc/self", "cgroup", text)) return;
  const char *own = rcn_after(text, "0::");
  /* With ".." in front it is a group that this process cannot see. */
  if (own == NULL || strncmp(own, "/..", 3) == 0) return;
  int len = snprintf(group, sizeof group, GROUPS "%.*s", (int)strcspn(own, "\n"), own);
  if (len < 0 || (size_t)len >= sizeof group) return;

  const uint64_t machine = out->total_bytes;
  while (strlen(group) >= strlen(GROUPS)) {
    uint64_t limit, room;
    if (read_in(root, group, "memory.max", text) && rcn_number_after(text, "", &limit) && limit < machine) {
      if (limit < out->total_bytes) {
        out->total_bytes = limit;
        memcpy(folder, group, strlen(group) + 1);
      }
      if (!room_in(root, group, limit, &room)) {
        out->has_available = 0;
      } else if (room < out->available_bytes) {
        out->available_bytes = room;
      }
    }
    *strrchr(group, '/') = '\0';
  }
}

bool mem_read_linux(const char *root, rcn_memory_info *out) {
  char text[KEPT], folder[PATH_MAX];
  uint64_t total;
  if (!read_in(root, "/proc", "meminfo", text) || !kilobytes(text, "MemTotal:", &total) || total == 0) return false;
  out->total_bytes = total;
  out->has_available = kilobytes(text, "MemAvailable:", &out->available_bytes);
  apply_limits(root, out, folder);
  if (!out->has_available) out->available_bytes = 0;
  if (out->available_bytes > out->total_bytes) out->available_bytes = out->total_bytes;

  if (folder[0] != '\0') out->pressure = pressure_in(root, folder, "memory.pressure");
  if (out->pressure == RCN_PRESSURE_UNKNOWN) out->pressure = pressure_in(root, "/proc/pressure", "memory");
  if (out->pressure == RCN_PRESSURE_UNKNOWN && out->has_available) {
    /* The kernel does not measure it. What is left has to do. */
    out->pressure = out->available_bytes < out->total_bytes / 20   ? RCN_PRESSURE_CRITICAL
                    : out->available_bytes < out->total_bytes / 10 ? RCN_PRESSURE_WARNING
                                                                   : RCN_PRESSURE_NORMAL;
  }
  return true;
}
