/* Shared helpers for the native layer: status strings, last errno, buffers, the clock, small text files. */
#include "rcn_internal.h"

#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static _Thread_local int32_t rcn_tls_errno = 0;

uint32_t rcn_abi_version(void) { return RCN_ABI_VERSION; }

int32_t rcn_last_errno(void) { return rcn_tls_errno; }

void rcn_set_errno(int err) { rcn_tls_errno = (int32_t)err; }

rcn_status rcn_fail_sys(int err) {
  rcn_tls_errno = (int32_t)err;
  return RCN_E_SYS;
}

const char *rcn_status_str(rcn_status status) {
  switch (status) {
    case RCN_OK: return "ok";
    case RCN_E_INVAL: return "invalid argument";
    case RCN_E_NOMEM: return "out of memory";
    case RCN_E_SYS: return "system call failed";
    case RCN_E_UNSUPPORTED: return "not supported on this system";
    case RCN_E_TIMEOUT: return "timed out";
    case RCN_E_CLOSED: return "closed";
    case RCN_E_PARSE: return "not valid JSON";
    case RCN_E_RANGE: return "number outside the ledger's integer domain";
    case RCN_E_STATE: return "called at the wrong time";
    default: return "unknown status";
  }
}

void rcn_buf_free(rcn_buf *buf) {
  if (buf == NULL) return;
  free(buf->ptr);
  buf->ptr = NULL;
  buf->len = 0;
  buf->cap = 0;
}

int rcn_buf_reserve(rcn_buf *buf, size_t extra) {
  /* Room for `extra` more bytes plus the trailing NUL. */
  if (extra > SIZE_MAX - buf->len - 1) return -1;
  size_t need = buf->len + extra + 1;
  if (need <= buf->cap) return 0;
  size_t cap = buf->cap ? buf->cap : 64;
  while (cap < need) {
    if (cap > SIZE_MAX / 2) {
      cap = need;
      break;
    }
    cap *= 2;
  }
  uint8_t *grown = (uint8_t *)realloc(buf->ptr, cap);
  if (grown == NULL) return -1;
  buf->ptr = grown;
  buf->cap = cap;
  buf->ptr[buf->len] = 0;
  return 0;
}

int rcn_buf_append(rcn_buf *buf, const void *data, size_t len) {
  if (rcn_buf_reserve(buf, len) != 0) return -1;
  if (len > 0) memcpy(buf->ptr + buf->len, data, len);
  buf->len += len;
  buf->ptr[buf->len] = 0;
  return 0;
}

int rcn_buf_append_str(rcn_buf *buf, const char *text) { return rcn_buf_append(buf, text, strlen(text)); }

int rcn_buf_append_byte(rcn_buf *buf, uint8_t byte) { return rcn_buf_append(buf, &byte, 1); }

int rcn_buf_printf(rcn_buf *buf, const char *fmt, ...) {
  va_list args;
  va_start(args, fmt);
  va_list copy;
  va_copy(copy, args);
  int need = vsnprintf(NULL, 0, fmt, copy);
  va_end(copy);
  if (need < 0 || rcn_buf_reserve(buf, (size_t)need) != 0) {
    va_end(args);
    return -1;
  }
  vsnprintf((char *)buf->ptr + buf->len, (size_t)need + 1, fmt, args);
  va_end(args);
  buf->len += (size_t)need;
  return 0;
}

uint64_t rcn_now_ms(void) {
  struct timespec ts;
  clock_gettime(CLOCK_MONOTONIC, &ts);
  return (uint64_t)ts.tv_sec * 1000u + (uint64_t)ts.tv_nsec / 1000000u;
}

bool rcn_read_text(const char *path, char *text, size_t cap) {
  int fd = open(path, O_RDONLY | O_CLOEXEC);
  if (fd < 0) return false;
  size_t used = 0;
  while (used < cap - 1) {
    ssize_t got = read(fd, text + used, cap - 1 - used);
    if (got < 0 && errno == EINTR) continue;
    if (got <= 0) break;
    used += (size_t)got;
  }
  close(fd);
  text[used] = '\0';
  return used > 0;
}

const char *rcn_after(const char *text, const char *label) {
  size_t len = strlen(label);
  while (strncmp(text, label, len) != 0) {
    text = strchr(text, '\n');
    if (text == NULL) return NULL;
    text++;
  }
  return text + len;
}

bool rcn_number_after(const char *text, const char *label, uint64_t *out) {
  const char *at = rcn_after(text, label);
  if (at == NULL) return false;
  while (*at == ' ' || *at == '\t') at++;
  if (*at < '0' || *at > '9') return false;
  char *end;
  errno = 0;
  unsigned long long value = strtoull(at, &end, 10);
  if (errno != 0 || *end == '\0') return false;
  *out = value;
  return true;
}
