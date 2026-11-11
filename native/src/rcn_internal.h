/* Shared helpers for the native layer. Not part of the public ABI. */
#ifndef RCN_INTERNAL_H
#define RCN_INTERNAL_H

#include "recode_native.h"

#include <errno.h>
#include <stdarg.h>

/* Record `err` as this thread's last errno and return RCN_E_SYS. */
rcn_status rcn_fail_sys(int err);

/* Record `err` as this thread's last errno. */
void rcn_set_errno(int err);

/* Growable buffer helpers. Each returns 0 on success and -1 when memory runs out (the buffer is
 * left valid and unchanged). The buffer always keeps a NUL at ptr[len]. */
int rcn_buf_reserve(rcn_buf *buf, size_t extra);
int rcn_buf_append(rcn_buf *buf, const void *data, size_t len);
int rcn_buf_append_str(rcn_buf *buf, const char *text);
int rcn_buf_append_byte(rcn_buf *buf, uint8_t byte);
int rcn_buf_printf(rcn_buf *buf, const char *fmt, ...) __attribute__((format(printf, 2, 3)));

/* Milliseconds on the monotonic clock. */
uint64_t rcn_now_ms(void);

#endif /* RCN_INTERNAL_H */
