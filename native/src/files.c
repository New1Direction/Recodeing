/* Bounded filesystem metadata queries for guarded file replacement. */
#include "rcn_internal.h"

#include <errno.h>
#include <sys/stat.h>
#ifdef __linux__
#include <sys/xattr.h>
#endif

rcn_status rcn_file_has_xattrs(int32_t fd, int32_t *out) {
  if (fd < 0 || out == NULL) return RCN_E_INVAL;
  *out = 0;
  struct stat st;
  if (fstat(fd, &st) != 0) return rcn_fail_sys(errno);
  if (!S_ISREG(st.st_mode)) return RCN_E_INVAL;
#ifdef __linux__
  ssize_t size = flistxattr(fd, NULL, 0);
  if (size < 0) return rcn_fail_sys(errno);
  *out = size > 0;
  return RCN_OK;
#else
  return RCN_E_UNSUPPORTED;
#endif
}
