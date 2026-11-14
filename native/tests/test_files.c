#include "recode_native.h"
#include "check.h"

#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <unistd.h>
#ifdef __linux__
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
#else
  CHECK_EQ_INT(rcn_file_has_xattrs(fd, &result), RCN_E_UNSUPPORTED);
#endif
  CHECK_EQ_INT(rcn_file_has_xattrs(fd, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_file_has_xattrs(-1, &result), RCN_E_INVAL);
  close(fd);
  unlink(path);
}

int main(void) {
  RUN(test_file_attributes);
  return check_done();
}
