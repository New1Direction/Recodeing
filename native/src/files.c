/* Bounded filesystem metadata queries for guarded file replacement. */
#include "rcn_internal.h"

#include <errno.h>
#include <fcntl.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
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

rcn_status rcn_open_directory(const char *path, int32_t *out_fd) {
  if (out_fd == NULL) return RCN_E_INVAL;
  *out_fd = -1;
  if (path == NULL) return RCN_E_INVAL;
  size_t length = strnlen(path, 4097);
  /* A trailing slash can make the kernel resolve a final symlink before O_NOFOLLOW applies. */
  if (length == 0 || length > 4096 || (length > 1 && path[length - 1] == '/')) return RCN_E_INVAL;
  int directory = open(path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);
  if (directory < 0) return rcn_fail_sys(errno);
  *out_fd = directory;
  return RCN_OK;
}

rcn_status rcn_open_regular_beneath(int32_t root_fd, const char *relative, int32_t *out_fd) {
  if (out_fd == NULL) return RCN_E_INVAL;
  *out_fd = -1;
  if (root_fd < 0 || relative == NULL) return RCN_E_INVAL;
  size_t length = strnlen(relative, 4097);
  if (length == 0 || length > 4096 || relative[0] == '/') return RCN_E_INVAL;
  struct stat root_stat;
  if (fstat(root_fd, &root_stat) != 0) return rcn_fail_sys(errno);
  if (!S_ISDIR(root_stat.st_mode)) return RCN_E_INVAL;

  int current = root_fd;
  int owned = -1;
  const char *part = relative;
  size_t components = 0;
  rcn_status result = RCN_E_INVAL;
  for (;;) {
    const char *slash = strchr(part, '/');
    size_t size = slash == NULL ? strlen(part) : (size_t)(slash - part);
    if (++components > 32 || size == 0 || size > 255 ||
        (size == 1 && part[0] == '.') ||
        (size == 2 && part[0] == '.' && part[1] == '.')) break;
    char name[256];
    memcpy(name, part, size);
    name[size] = '\0';

    if (slash != NULL) {
      int next = openat(current, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
      if (next < 0) { result = rcn_fail_sys(errno); break; }
      if (owned >= 0) close(owned);
      owned = next;
      current = next;
      part = slash + 1;
      continue;
    }

    struct stat before;
    if (fstatat(current, name, &before, AT_SYMLINK_NOFOLLOW) != 0) {
      result = rcn_fail_sys(errno);
      break;
    }
    if (!S_ISREG(before.st_mode) || before.st_nlink != 1) break;
    int file = openat(current, name, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC | O_NOCTTY);
    if (file < 0) { result = rcn_fail_sys(errno); break; }
    struct stat after;
    if (fstat(file, &after) != 0) {
      int saved = errno;
      close(file);
      result = rcn_fail_sys(saved);
      break;
    }
    if (!S_ISREG(after.st_mode) || after.st_nlink != 1 ||
        before.st_dev != after.st_dev || before.st_ino != after.st_ino) {
      close(file);
      break;
    }
    *out_fd = file;
    result = RCN_OK;
    break;
  }
  if (owned >= 0) close(owned);
  return result;
}
