/* Shared helpers for the native layer. Not part of the public ABI. */
#ifndef RCN_INTERNAL_H
#define RCN_INTERNAL_H

#include "recode_native.h"

#include <dirent.h>
#include <errno.h>
#include <stdarg.h>
#include <stdbool.h>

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

/* Whether `name` is one ordinary component of a path, of at most 255 bytes. */
bool rcn_is_component(const char *name);

/* What an entry of the open directory is, as in a record of rcn_list_directory. A regular file with other links is 'f'
 * as well unless count_links is set, which costs a system call for each file. */
uint8_t rcn_entry_type(int dir_fd, const struct dirent *entry, bool count_links);

/* For the small text files in which Linux tells about itself. */

/* Read the file at `path`, up to cap - 1 bytes of it. False when it cannot be read or is empty. */
bool rcn_read_text(const char *path, char *text, size_t cap);

/* What follows `label` at the start of a line of `text`, or NULL. */
const char *rcn_after(const char *text, const char *label);

/* The number that follows `label`. False when there is none, or nothing behind it: the rest may have been cut off. */
bool rcn_number_after(const char *text, const char *label, uint64_t *out);

#endif /* RCN_INTERNAL_H */
