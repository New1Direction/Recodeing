#include "recode_native.h"
#include "check.h"

#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>
#ifdef __linux__
#include <sys/xattr.h>
#elif defined(__APPLE__)
#include <sys/acl.h>
#include <sys/xattr.h>
#endif

static void test_file_attributes(void) {
  char path[] = "/tmp/recode-file-test-XXXXXX";
  int fd = mkstemp(path);
  CHECK(fd >= 0);
  if (fd < 0) return;
  int32_t result = -1;
#ifdef __linux__
  int status = rcn_file_has_xattrs(fd, &result);
  if (status == RCN_OK) {
    CHECK(result == 0 || result == 1);
    int set_result = fsetxattr(fd, "user.recode_test", "value", 5, 0);
    if (set_result == 0) {
      CHECK_EQ_INT(rcn_file_has_xattrs(fd, &result), RCN_OK);
      CHECK_EQ_INT(result, 1);
    } else {
      CHECK(errno == ENOTSUP || errno == EOPNOTSUPP || errno == EPERM);
    }
  } else {
    CHECK(status == RCN_E_SYS && (rcn_last_errno() == ENOTSUP || rcn_last_errno() == EOPNOTSUPP));
  }
  int acl_status = rcn_file_has_acls(fd, &result);
  if (acl_status == RCN_OK) {
    CHECK(result == 0 || result == 1);
  } else {
    CHECK(acl_status == RCN_E_SYS &&
          (rcn_last_errno() == ENOTSUP || rcn_last_errno() == EOPNOTSUPP));
  }
#elif defined(__APPLE__)
  int status = rcn_file_has_xattrs(fd, &result);
  if (status == RCN_OK) {
    CHECK_EQ_INT(result, 0);
    int set_result = fsetxattr(fd, "user.recode_test", "value", 5, 0, 0);
    if (set_result == 0) {
      CHECK_EQ_INT(rcn_file_has_xattrs(fd, &result), RCN_OK);
      CHECK_EQ_INT(result, 1);
    } else {
      CHECK(errno == ENOTSUP || errno == EOPNOTSUPP || errno == EPERM);
    }
  } else {
    CHECK(status == RCN_E_SYS && (rcn_last_errno() == ENOTSUP || rcn_last_errno() == EOPNOTSUPP));
  }

  char acl_path[] = "/tmp/recode-acl-test-XXXXXX";
  int acl_fd = mkstemp(acl_path);
  CHECK(acl_fd >= 0);
  if (acl_fd >= 0) {
    int acl_status = rcn_file_has_acls(acl_fd, &result);
    if (acl_status == RCN_OK) {
      CHECK_EQ_INT(result, 0);
      acl_t acl = acl_init(1);
      acl_entry_t entry = NULL;
      acl_permset_t perms = NULL;
      const unsigned char everyone_uuid[16] = {
        0xab, 0xcd, 0xef, 0xab, 0xcd, 0xef, 0xab, 0xcd,
        0xef, 0xab, 0xcd, 0xef, 0x00, 0x00, 0x00, 0x0c
      };
      if (acl != NULL &&
          acl_create_entry(&acl, &entry) == 0 &&
          acl_set_tag_type(entry, ACL_EXTENDED_DENY) == 0 &&
          acl_set_qualifier(entry, everyone_uuid) == 0 &&
          acl_get_permset(entry, &perms) == 0 &&
          acl_add_perm(perms, ACL_WRITE_DATA) == 0) {
        if (acl_set_fd_np(acl_fd, acl, ACL_TYPE_EXTENDED) == 0) {
          CHECK_EQ_INT(rcn_file_has_acls(acl_fd, &result), RCN_OK);
          CHECK_EQ_INT(result, 1);
        } else {
          CHECK(errno == ENOTSUP || errno == EOPNOTSUPP || errno == EPERM);
        }
      } else {
        CHECK(0);
      }
      if (acl != NULL) acl_free(acl);
    } else {
      CHECK(acl_status == RCN_E_SYS &&
            (rcn_last_errno() == ENOTSUP || rcn_last_errno() == EOPNOTSUPP));
    }
    close(acl_fd);
    unlink(acl_path);
  }
#else
  CHECK_EQ_INT(rcn_file_has_xattrs(fd, &result), RCN_E_UNSUPPORTED);
  CHECK_EQ_INT(rcn_file_has_acls(fd, &result), RCN_E_UNSUPPORTED);
#endif
  CHECK_EQ_INT(rcn_file_has_xattrs(fd, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_file_has_xattrs(-1, &result), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_file_has_acls(fd, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_file_has_acls(-1, &result), RCN_E_INVAL);
  close(fd);
  unlink(path);
}

static void test_open_regular_beneath(void) {
  char root[] = "/tmp/recode-open-test-XXXXXX";
  CHECK(mkdtemp(root) != NULL);
  int32_t dir = -1;
  CHECK_EQ_INT(rcn_open_directory(root, &dir), RCN_OK);
  CHECK(dir >= 0);
  if (dir < 0) return;
  CHECK_EQ_INT(mkdirat(dir, "docs", 0700), 0);
  int original = openat(dir, "docs/SKILL.md", O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
  CHECK(original >= 0);
  if (original < 0) { close(dir); return; }
  CHECK_EQ_INT(write(original, "hello", 5), 5);
  close(original);

  int32_t found = -1;
  CHECK_EQ_INT(rcn_open_regular_beneath(dir, "docs/SKILL.md", &found), RCN_OK);
  CHECK(found >= 0);
  if (found >= 0) {
    char content[6] = {0};
    CHECK_EQ_INT(read(found, content, 5), 5);
    CHECK_EQ_STR(content, "hello");
    CHECK((fcntl(found, F_GETFD) & FD_CLOEXEC) != 0);
    close(found);
  }

  CHECK_EQ_INT(symlinkat("docs/SKILL.md", dir, "file-link"), 0);
  CHECK_EQ_INT(symlinkat("docs", dir, "dir-link"), 0);
  CHECK_EQ_INT(mkfifoat(dir, "fifo", 0600), 0);
  char root_link[512];
  char root_pipe[512];
  CHECK(snprintf(root_link, sizeof(root_link), "%s/dir-link", root) > 0);
  CHECK(snprintf(root_pipe, sizeof(root_pipe), "%s/fifo", root) > 0);
  int32_t refused = 123;
  CHECK(rcn_open_directory(root_link, &refused) != RCN_OK);
  CHECK_EQ_INT(refused, -1);
  char root_link_slash[512];
  CHECK(snprintf(root_link_slash, sizeof(root_link_slash), "%s/dir-link/", root) > 0);
  CHECK(rcn_open_directory(root_link_slash, &refused) != RCN_OK);
  if (refused >= 0) close(refused);
  CHECK_EQ_INT(refused, -1);
  CHECK(rcn_open_directory(root_pipe, &refused) != RCN_OK);
  CHECK_EQ_INT(refused, -1);
  char root_slash[512];
  CHECK(snprintf(root_slash, sizeof(root_slash), "%s/", root) > 0);
  CHECK_EQ_INT(rcn_open_directory(root_slash, &refused), RCN_E_INVAL);
  CHECK_EQ_INT(refused, -1);
  int32_t filesystem_root = -1;
  CHECK_EQ_INT(rcn_open_directory("/", &filesystem_root), RCN_OK);
  if (filesystem_root >= 0) close(filesystem_root);
  CHECK_EQ_INT(rcn_open_directory(NULL, &refused), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_open_directory(root, NULL), RCN_E_INVAL);
  const char *invalid[] = {"", "/etc/passwd", "../etc/passwd", "docs/../file-link",
                           "docs//SKILL.md", "./docs/SKILL.md", "docs/",
                           "file-link", "dir-link/SKILL.md", "fifo", "docs"};
  for (size_t i = 0; i < sizeof(invalid) / sizeof(invalid[0]); i++) {
    found = 123;
    CHECK(rcn_open_regular_beneath(dir, invalid[i], &found) != RCN_OK);
    CHECK_EQ_INT(found, -1);
  }
  CHECK_EQ_INT(linkat(dir, "docs/SKILL.md", dir, "hard-link", 0), 0);
  found = 123;
  CHECK(rcn_open_regular_beneath(dir, "hard-link", &found) != RCN_OK);
  CHECK_EQ_INT(found, -1);
  CHECK_EQ_INT(rcn_open_regular_beneath(-1, "docs/SKILL.md", &found), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_open_regular_beneath(dir, NULL, &found), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_open_regular_beneath(dir, "docs/SKILL.md", NULL), RCN_E_INVAL);
  char oversized[4098];
  memset(oversized, 'a', sizeof(oversized) - 1);
  oversized[sizeof(oversized) - 1] = '\0';
  CHECK_EQ_INT(rcn_open_regular_beneath(dir, oversized, &found), RCN_E_INVAL);
  char component[257];
  memset(component, 'a', sizeof(component) - 1);
  component[sizeof(component) - 1] = '\0';
  CHECK_EQ_INT(rcn_open_regular_beneath(dir, component, &found), RCN_E_INVAL);

  int chain[33];
  chain[0] = dup(dir);
  CHECK(chain[0] >= 0);
  int depth = 0;
  char deep[128] = {0};
  for (; depth < 32 && chain[depth] >= 0; depth++) {
    if (mkdirat(chain[depth], "d", 0700) != 0) { CHECK(0); break; }
    chain[depth + 1] = openat(chain[depth], "d", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    if (chain[depth + 1] < 0) { CHECK(0); unlinkat(chain[depth], "d", AT_REMOVEDIR); break; }
    strcat(deep, "d/");
  }
  if (depth == 32) {
    int leaf = openat(chain[depth], "SKILL.md", O_WRONLY | O_CREAT | O_EXCL, 0600);
    CHECK(leaf >= 0);
    if (leaf >= 0) close(leaf);
    strcat(deep, "SKILL.md");
    CHECK_EQ_INT(rcn_open_regular_beneath(dir, deep, &found), RCN_E_INVAL);
    CHECK_EQ_INT(unlinkat(chain[depth], "SKILL.md", 0), 0);
  }
  for (int i = depth; i > 0; i--) {
    close(chain[i]);
    CHECK_EQ_INT(unlinkat(chain[i - 1], "d", AT_REMOVEDIR), 0);
  }
  if (chain[0] >= 0) close(chain[0]);

  CHECK_EQ_INT(unlinkat(dir, "hard-link", 0), 0);
  CHECK_EQ_INT(unlinkat(dir, "fifo", 0), 0);
  CHECK_EQ_INT(unlinkat(dir, "file-link", 0), 0);
  CHECK_EQ_INT(unlinkat(dir, "dir-link", 0), 0);
  CHECK_EQ_INT(unlinkat(dir, "docs/SKILL.md", 0), 0);
  CHECK_EQ_INT(unlinkat(dir, "docs", AT_REMOVEDIR), 0);
  close(dir);
  CHECK_EQ_INT(rmdir(root), 0);
}

static int has_entry(const rcn_buf *buf, char kind, const char *name) {
  size_t pos = 0;
  while (pos < buf->len) {
    char actual = (char)buf->ptr[pos++];
    size_t size = strnlen((char *)buf->ptr + pos, buf->len - pos);
    if (size == buf->len - pos) return 0;
    if (actual == kind && strcmp((char *)buf->ptr + pos, name) == 0) return 1;
    pos += size + 1;
  }
  return 0;
}

static void test_directory_handles_and_bounded_listing(void) {
  char root[] = "/tmp/recode-list-test-XXXXXX";
  CHECK(mkdtemp(root) != NULL);
  int32_t dir = -1;
  CHECK_EQ_INT(rcn_open_directory(root, &dir), RCN_OK);
  if (dir < 0) return;
  CHECK_EQ_INT(mkdirat(dir, "docs", 0700), 0);
  int file = openat(dir, "plain", O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
  CHECK(file >= 0);
  if (file >= 0) close(file);
  CHECK_EQ_INT(symlinkat("docs", dir, "link"), 0);
  CHECK_EQ_INT(mkfifoat(dir, "fifo", 0600), 0);

  int32_t child = -1;
  CHECK_EQ_INT(rcn_open_child_directory(dir, "docs", &child), RCN_OK);
  CHECK(child >= 0);
  if (child >= 0) {
    CHECK((fcntl(child, F_GETFD) & FD_CLOEXEC) != 0);
    close(child);
  }
  const char *invalid[] = {"", ".", "..", "docs/..", "/etc", "link", "plain", "fifo"};
  for (size_t i = 0; i < sizeof(invalid) / sizeof(invalid[0]); i++) {
    child = 123;
    CHECK(rcn_open_child_directory(dir, invalid[i], &child) != RCN_OK);
    CHECK_EQ_INT(child, -1);
  }
  CHECK_EQ_INT(rcn_open_child_directory(-1, "docs", &child), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_open_child_directory(dir, NULL, &child), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_open_child_directory(dir, "docs", NULL), RCN_E_INVAL);

  rcn_buf entries = {0};
  CHECK_EQ_INT(rcn_list_directory(dir, 20, 4096, &entries), RCN_OK);
  CHECK(has_entry(&entries, 'd', "docs"));
  CHECK(has_entry(&entries, 'f', "plain"));
  CHECK(has_entry(&entries, 'l', "link"));
  CHECK(has_entry(&entries, 'o', "fifo"));
  rcn_buf_free(&entries);
  CHECK_EQ_INT(linkat(dir, "plain", dir, "hard", 0), 0);
  CHECK_EQ_INT(rcn_list_directory(dir, 20, 4096, &entries), RCN_OK);
  CHECK(has_entry(&entries, 'd', "docs")); /* the first listing did not consume the handle */
  CHECK(has_entry(&entries, 'h', "plain"));
  CHECK(has_entry(&entries, 'h', "hard"));
  rcn_buf_free(&entries);
  CHECK_EQ_INT(rcn_list_directory(dir, 1, 4096, &entries), RCN_E_RANGE);
  CHECK(entries.ptr == NULL && entries.len == 0);
  CHECK_EQ_INT(rcn_list_directory(dir, 20, 1, &entries), RCN_E_RANGE);
  CHECK(entries.ptr == NULL && entries.len == 0);
  CHECK_EQ_INT(rcn_list_directory(-1, 20, 4096, &entries), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_list_directory(dir, 0, 4096, &entries), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_list_directory(dir, 4097, 4096, &entries), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_list_directory(dir, 20, 1048577, &entries), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_list_directory(dir, 20, 4096, NULL), RCN_E_INVAL);
  int32_t truncated = -1;
  CHECK_EQ_INT(rcn_list_directory_prefix(dir, 20, 4096, &entries, &truncated), RCN_OK);
  CHECK_EQ_INT(truncated, 0);
  CHECK(has_entry(&entries, 'd', "docs"));
  CHECK(has_entry(&entries, 'f', "plain"));
  CHECK(has_entry(&entries, 'l', "link"));
  CHECK(has_entry(&entries, 'o', "fifo"));
  /* Links are not counted here, unless this filesystem lists no types. */
  CHECK(has_entry(&entries, 'f', "hard") || has_entry(&entries, 'h', "hard"));
  rcn_buf_free(&entries);
  CHECK_EQ_INT(rcn_list_directory_prefix(dir, 5, 4096, &entries, &truncated), RCN_OK);
  CHECK_EQ_INT(truncated, 0); /* Exactly five entries is complete. */
  rcn_buf_free(&entries);
  CHECK_EQ_INT(rcn_list_directory_prefix(dir, 1, 4096, &entries, &truncated), RCN_OK);
  CHECK_EQ_INT(truncated, 1);
  CHECK(entries.len > 0);
  rcn_buf_free(&entries);
  CHECK_EQ_INT(rcn_list_directory_prefix(dir, 20, 1, &entries, &truncated), RCN_E_RANGE);
  CHECK_EQ_INT(truncated, 0);
  CHECK(entries.ptr == NULL && entries.len == 0);
  CHECK_EQ_INT(rcn_list_directory_prefix(dir, 20, 4096, &entries, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(unlinkat(dir, "fifo", 0), 0);
  CHECK_EQ_INT(unlinkat(dir, "link", 0), 0);
  CHECK_EQ_INT(unlinkat(dir, "hard", 0), 0);
  CHECK_EQ_INT(unlinkat(dir, "plain", 0), 0);
  CHECK_EQ_INT(unlinkat(dir, "docs", AT_REMOVEDIR), 0);
  close(dir);
  CHECK_EQ_INT(rmdir(root), 0);
}

int main(void) {
  RUN(test_file_attributes);
  RUN(test_open_regular_beneath);
  RUN(test_directory_handles_and_bounded_listing);
  return check_done();
}
