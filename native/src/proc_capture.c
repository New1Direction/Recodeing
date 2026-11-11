/* What is kept of one output stream: the first cap_head bytes and the last cap_tail bytes.
 *
 * A build log is useful at both ends: the command line and first error at the top, the summary at
 * the bottom. The middle is counted and thrown away, which is also what lets the pump keep reading
 * for ever without the memory growing. */
#include "proc_internal.h"

#include <stdlib.h>
#include <string.h>

int pr_capture_init(pr_capture *cap, uint64_t head_cap, uint64_t tail_cap) {
  memset(cap, 0, sizeof *cap);
  if (head_cap > SIZE_MAX / 2 || tail_cap > SIZE_MAX / 2) return -1;
  /* One block for both, taken now so that feeding can never fail. Pages nobody writes to are never
   * backed by memory, so a quiet command does not pay for its caps. */
  size_t bytes = (size_t)head_cap + (size_t)tail_cap;
  cap->head = (uint8_t *)malloc(bytes ? bytes : 1);
  if (cap->head == NULL) return -1;
  cap->tail = cap->head + head_cap;
  cap->head_cap = (size_t)head_cap;
  cap->tail_cap = (size_t)tail_cap;
  return 0;
}

void pr_capture_free(pr_capture *cap) {
  free(cap->head); /* tail lives in the same block */
  memset(cap, 0, sizeof *cap);
}

static void tail_push(pr_capture *cap, const uint8_t *data, size_t len) {
  if (cap->tail_cap == 0) return;
  if (len >= cap->tail_cap) {
    /* Only the end of this chunk can still be among the newest tail_cap bytes. */
    memcpy(cap->tail, data + (len - cap->tail_cap), cap->tail_cap);
    cap->tail_start = 0;
    cap->tail_len = cap->tail_cap;
    return;
  }
  size_t write_at = (cap->tail_start + cap->tail_len) % cap->tail_cap;
  size_t to_edge = cap->tail_cap - write_at;
  size_t first = len < to_edge ? len : to_edge;
  memcpy(cap->tail + write_at, data, first);
  memcpy(cap->tail, data + first, len - first);
  size_t filled = cap->tail_len + len;
  if (filled > cap->tail_cap) {
    cap->tail_start = (cap->tail_start + (filled - cap->tail_cap)) % cap->tail_cap;
    filled = cap->tail_cap;
  }
  cap->tail_len = filled;
}

void pr_capture_feed(pr_capture *cap, const uint8_t *data, size_t len) {
  cap->total += len;
  size_t room = cap->head_cap - cap->head_len;
  size_t take = len < room ? len : room;
  if (take > 0) {
    memcpy(cap->head + cap->head_len, data, take);
    cap->head_len += take;
  }
  if (len > take) tail_push(cap, data + take, len - take);
}

uint64_t pr_capture_dropped(const pr_capture *cap) { return cap->total - cap->head_len - cap->tail_len; }

static bool is_continuation(uint8_t byte) { return (byte & 0xC0) == 0x80; }

/* How many bytes a UTF-8 character starting with `lead` occupies; 1 for anything that cannot start
 * a multi-byte character, so bytes that are not UTF-8 at all are left exactly as they came. */
static size_t utf8_width(uint8_t lead) {
  if (lead >= 0xF8) return 1;
  if (lead >= 0xF0) return 4;
  if (lead >= 0xE0) return 3;
  if (lead >= 0xC0) return 2;
  return 1;
}

/* The longest prefix of the head that does not stop inside a character. */
static size_t whole_prefix(const uint8_t *bytes, size_t len) {
  size_t trailing = 0;
  while (trailing < 3 && trailing < len && is_continuation(bytes[len - 1 - trailing])) trailing++;
  if (trailing == len) return len;
  size_t lead_at = len - 1 - trailing;
  return utf8_width(bytes[lead_at]) > trailing + 1 ? lead_at : len;
}

static uint8_t tail_at(const pr_capture *cap, size_t index) {
  return cap->tail[(cap->tail_start + index) % cap->tail_cap];
}

/* Bytes at the start of the tail that belong to a character whose beginning was dropped. */
static size_t orphaned_prefix(const pr_capture *cap) {
  size_t skip = 0;
  while (skip < 3 && skip < cap->tail_len && is_continuation(tail_at(cap, skip))) skip++;
  return skip;
}

static int append_tail(const pr_capture *cap, size_t skip, rcn_buf *out) {
  if (skip >= cap->tail_len) return 0;
  size_t from = (cap->tail_start + skip) % cap->tail_cap;
  size_t count = cap->tail_len - skip;
  size_t to_edge = cap->tail_cap - from;
  size_t first = count < to_edge ? count : to_edge;
  if (rcn_buf_append(out, cap->tail + from, first) != 0) return -1;
  return rcn_buf_append(out, cap->tail, count - first);
}

int pr_capture_render(const pr_capture *cap, rcn_buf *out) {
  uint64_t dropped = pr_capture_dropped(cap);
  size_t head_len = cap->head_len;
  size_t skip = 0;
  /* Head and tail only stop mid-character where a cut separates them. With nothing dropped they
   * are one continuous run of bytes and are passed through untouched. */
  if (dropped > 0) {
    head_len = whole_prefix(cap->head, cap->head_len);
    skip = orphaned_prefix(cap);
  }
  if (rcn_buf_append(out, cap->head, head_len) != 0) return -1;
  if (dropped > 0 &&
      rcn_buf_printf(out, "\n[... %llu bytes truncated ...]\n", (unsigned long long)dropped) != 0) {
    return -1;
  }
  return append_tail(cap, skip, out);
}
