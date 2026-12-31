/* Bounded filesystem metadata queries for guarded file replacement. */
#include "rcn_internal.h"

#include <errno.h>
#include <dirent.h>
#include <fcntl.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#ifdef __linux__
#include <sys/xattr.h>
#elif defined(__APPLE__)
#include <sys/acl.h>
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
#elif defined(__APPLE__)
  for (int attempt = 0; attempt < 4; attempt++) {
    ssize_t size = flistxattr(fd, NULL, 0, 0);
    if (size < 0) return rcn_fail_sys(errno);
    if (size == 0) {
      *out = 0;
      return RCN_OK;
    }
    if ((size_t)size > 1048576u) return RCN_E_RANGE;
    char *buf = malloc((size_t)size);
    if (buf == NULL) return RCN_E_NOMEM;
    ssize_t len = flistxattr(fd, buf, (size_t)size, 0);
    if (len < 0) {
      int saved = errno;
      free(buf);
      if (saved == ERANGE) continue;
      return rcn_fail_sys(saved);
    }
    int found = 0;
    size_t pos = 0;
    while (pos < (size_t)len) {
      const char *name = buf + pos;
      size_t name_len = strnlen(name, (size_t)len - pos);
      if (name_len == (size_t)len - pos) break;
      /* macOS stamps kernel-managed com.apple.provenance on files created by provenance-tracked
       * processes; it cannot be removed in user space and is not an attribute to preserve. */
      if (strcmp(name, "com.apple.provenance") != 0) {
        found = 1;
        break;
      }
      pos += name_len + 1;
    }
    free(buf);
    *out = found;
    return RCN_OK;
  }
  return rcn_fail_sys(ERANGE);
#else
  return RCN_E_UNSUPPORTED;
#endif
}

rcn_status rcn_file_has_acls(int32_t fd, int32_t *out) {
  if (fd < 0 || out == NULL) return RCN_E_INVAL;
  *out = 0;
  struct stat st;
  if (fstat(fd, &st) != 0) return rcn_fail_sys(errno);
  if (!S_ISREG(st.st_mode)) return RCN_E_INVAL;
#if defined(__APPLE__)
  acl_t acl = acl_get_fd_np(fd, ACL_TYPE_EXTENDED);
  if (acl == NULL) {
    if (errno == ENOENT) {
      *out = 0;
      return RCN_OK;
    }
    return rcn_fail_sys(errno);
  }
  acl_entry_t entry = NULL;
  int has_entry = acl_get_entry(acl, ACL_FIRST_ENTRY, &entry) == 0 ? 1 : 0;
  acl_free(acl);
  *out = has_entry;
  return RCN_OK;
#elif defined(__linux__)
  for (int attempt = 0; attempt < 4; attempt++) {
    ssize_t size = flistxattr(fd, NULL, 0);
    if (size < 0) return rcn_fail_sys(errno);
    if (size == 0) {
      *out = 0;
      return RCN_OK;
    }
    if ((size_t)size > 1048576u) return RCN_E_RANGE;
    char *buf = malloc((size_t)size);
    if (buf == NULL) return RCN_E_NOMEM;
    ssize_t len = flistxattr(fd, buf, (size_t)size);
    if (len < 0) {
      int saved = errno;
      free(buf);
      if (saved == ERANGE) continue;
      return rcn_fail_sys(saved);
    }
    int found = 0;
    size_t pos = 0;
    while (pos < (size_t)len) {
      const char *name = buf + pos;
      size_t name_len = strnlen(name, (size_t)len - pos);
      if (name_len == (size_t)len - pos) break;
      if (strcmp(name, "system.posix_acl_access") == 0 ||
          strcmp(name, "system.posix_acl_default") == 0) {
        found = 1;
        break;
      }
      pos += name_len + 1;
    }
    free(buf);
    *out = found;
    return RCN_OK;
  }
  return rcn_fail_sys(ERANGE);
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

bool rcn_is_component(const char *name) {
  if (name == NULL) return false;
  size_t length = strnlen(name, 256);
  return length > 0 && length <= 255 && strchr(name, '/') == NULL && strcmp(name, ".") != 0 && strcmp(name, "..") != 0;
}

rcn_status rcn_open_child_directory(int32_t parent_fd, const char *name, int32_t *out_fd) {
  if (out_fd == NULL) return RCN_E_INVAL;
  *out_fd = -1;
  if (parent_fd < 0 || !rcn_is_component(name)) return RCN_E_INVAL;
  struct stat parent;
  if (fstat(parent_fd, &parent) != 0) return rcn_fail_sys(errno);
  if (!S_ISDIR(parent.st_mode)) return RCN_E_INVAL;
  int child = openat(parent_fd, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);
  if (child < 0) return rcn_fail_sys(errno);
  *out_fd = child;
  return RCN_OK;
}

/* The type the directory itself gave for an entry, which costs no system call, or 0 when the entry
 * has to be inspected: the filesystem does not say, or it is a regular file and the caller wants
 * its links counted. */
static uint8_t listed_type(const struct dirent *entry, bool count_links) {
  switch (entry->d_type) {
    case DT_DIR: return 'd';
    case DT_LNK: return 'l';
    case DT_REG: return count_links ? 0 : 'f';
    case DT_UNKNOWN: return 0;
    default: return 'o';
  }
}

uint8_t rcn_entry_type(int dir_fd, const struct dirent *entry, bool count_links) {
  uint8_t type = listed_type(entry, count_links);
  if (type != 0) return type;
  struct stat info;
  if (fstatat(dir_fd, entry->d_name, &info, AT_SYMLINK_NOFOLLOW) != 0) return 'u';
  return S_ISDIR(info.st_mode) ? 'd' : S_ISREG(info.st_mode) ? (info.st_nlink == 1 ? 'f' : 'h') :
         S_ISLNK(info.st_mode) ? 'l' : 'o';
}

static rcn_status list_directory(int32_t dir_fd, uint32_t max_entries, size_t max_bytes,
                                 rcn_buf *out, int32_t *truncated) {
  if (out == NULL) return RCN_E_INVAL;
  *out = (rcn_buf){0};
  if (dir_fd < 0 || max_entries == 0 || max_entries > 4096 ||
      max_bytes == 0 || max_bytes > 1048576) return RCN_E_INVAL;
  struct stat directory;
  if (fstat(dir_fd, &directory) != 0) return rcn_fail_sys(errno);
  if (!S_ISDIR(directory.st_mode)) return RCN_E_INVAL;
  /* openat creates an independent file description; dup would share the directory offset. */
  int copy = openat(dir_fd, ".", O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);
  if (copy < 0) return rcn_fail_sys(errno);
  DIR *stream = fdopendir(copy);
  if (stream == NULL) {
    int saved = errno;
    close(copy);
    return rcn_fail_sys(saved);
  }
  rcn_status result = RCN_OK;
  int saved = 0;
  uint32_t count = 0;
  for (;;) {
    errno = 0;
    struct dirent *entry = readdir(stream);
    if (entry == NULL) {
      if (errno != 0) { saved = errno; result = RCN_E_SYS; }
      break;
    }
    if (strcmp(entry->d_name, ".") == 0 || strcmp(entry->d_name, "..") == 0) continue;
    size_t length = strnlen(entry->d_name, 256);
    if (count == max_entries && truncated != NULL) {
      *truncated = 1;
      break;
    }
    if (length == 0 || length > 255 || count == max_entries ||
        length + 2 > max_bytes || out->len > max_bytes - (length + 2)) {
      result = RCN_E_RANGE;
      break;
    }
    if (rcn_buf_append_byte(out, rcn_entry_type(dir_fd, entry, truncated == NULL)) != 0 ||
        rcn_buf_append(out, entry->d_name, length) != 0 ||
        rcn_buf_append_byte(out, 0) != 0) {
      result = RCN_E_NOMEM;
      break;
    }
    count++;
  }
  if (closedir(stream) != 0 && result == RCN_OK) { saved = errno; result = RCN_E_SYS; }
  if (result != RCN_OK) {
    rcn_buf_free(out);
    if (truncated != NULL) *truncated = 0;
  }
  if (result == RCN_E_SYS) return rcn_fail_sys(saved);
  return result;
}

rcn_status rcn_list_directory(int32_t dir_fd, uint32_t max_entries, size_t max_bytes, rcn_buf *out) {
  return list_directory(dir_fd, max_entries, max_bytes, out, NULL);
}

rcn_status rcn_list_directory_prefix(int32_t dir_fd, uint32_t max_entries, size_t max_bytes,
                                     rcn_buf *out, int32_t *truncated) {
  if (truncated == NULL) return RCN_E_INVAL;
  *truncated = 0;
  return list_directory(dir_fd, max_entries, max_bytes, out, truncated);
}
