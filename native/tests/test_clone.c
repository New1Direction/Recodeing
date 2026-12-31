/* Tests for copying a folder: what the tests of recode-ffi cannot see, such as descriptors, and paths that are too long
 * for the system. What a copy looks like is tested there. Everything lives in a temporary folder, which is removed
 * again. */
#include "check.h"
#include "rcn_internal.h"

#include <dirent.h>
#include <fcntl.h>
#include <limits.h>
#include <stdbool.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <unistd.h>

#define FOLDER (O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
#define PLENTY 1000000u
#define WAYS 3 /* RCN_CLONE_WHOLE, RCN_CLONE_FILES and RCN_CLONE_BYTES */
#define LEVEL "a-folder-with-a-longer-name" /* so that a few of them make a long path */

static int top = -1; /* the mkdtemp directory */

static void put(int dir, const char *name, const char *text) {
  int fd = openat(dir, name, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
  CHECK(fd >= 0);
  CHECK_EQ_INT(write(fd, text, strlen(text)), strlen(text));
  close(fd);
}

/* Make a folder and open it. */
static int make_folder(int dir, const char *name) {
  CHECK_EQ_INT(mkdirat(dir, name, 0700), 0);
  int fd = openat(dir, name, FOLDER);
  CHECK(fd >= 0);
  return fd;
}

static bool is_there(const char *name) {
  struct stat st;
  return fstatat(top, name, &st, AT_SYMLINK_NOFOLLOW) == 0;
}

/* Take away everything in a folder, and close it. */
static void empty(int dir) {
  DIR *stream = dir < 0 ? NULL : fdopendir(dir);
  if (stream == NULL) return;
  for (struct dirent *entry; (entry = readdir(stream)) != NULL;) {
    if (strcmp(entry->d_name, ".") == 0 || strcmp(entry->d_name, "..") == 0) continue;
    if (unlinkat(dir, entry->d_name, 0) == 0) continue;
    if (fchmodat(dir, entry->d_name, 0700, 0) != 0) continue;
    empty(openat(dir, entry->d_name, FOLDER));
    unlinkat(dir, entry->d_name, AT_REMOVEDIR);
  }
  closedir(stream);
}

static int open_descriptors(void) {
  int count = 0;
  for (int fd = 0; fd < 1024; fd++) count += fcntl(fd, F_GETFD) != -1;
  return count;
}

static rcn_status copy(int from, const char *name, int32_t way, rcn_clone_info *info) {
  return rcn_clone_tree(from, top, name, PLENTY, PLENTY, way, info);
}

/* Folders in each other, and a file in the last. */
static int make_chain(const char *name, int levels) {
  int first = make_folder(top, name), at = dup(first);
  for (int i = 0; i < levels; i++) {
    int next = make_folder(at, LEVEL);
    close(at);
    at = next;
  }
  put(at, "file", "at the bottom");
  close(at);
  return first;
}

static bool is_chain(const char *name, int levels) {
  int at = openat(top, name, FOLDER);
  for (int i = 0; i < levels && at >= 0; i++) {
    int next = openat(at, LEVEL, FOLDER);
    close(at);
    at = next;
  }
  char text[32] = "";
  int fd = at < 0 ? -1 : openat(at, "file", O_RDONLY | O_CLOEXEC);
  bool good = fd >= 0 && read(fd, text, sizeof text - 1) >= 0 && strcmp(text, "at the bottom") == 0;
  if (fd >= 0) close(fd);
  if (at >= 0) close(at);
  return good;
}

static void test_what_is_refused(void) {
  rcn_clone_info info;
  int from = make_folder(top, "from");
  put(from, "file", "text");
  int file = openat(from, "file", O_RDONLY | O_CLOEXEC);
  CHECK_EQ_INT(rcn_clone_tree(from, top, "copy", 9, 9, 0, NULL), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_clone_tree(-1, top, "copy", 9, 9, 0, &info), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_clone_tree(from, -1, "copy", 9, 9, 0, &info), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_clone_tree(from, top, "copy", 9, 9, -1, &info), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_clone_tree(from, top, "copy", 9, 9, WAYS, &info), RCN_E_INVAL);
  const char *names[] = {NULL, "", ".", "..", "/", "a/b", "copy/", "/copy"};
  for (size_t i = 0; i < sizeof names / sizeof names[0]; i++)
    CHECK_EQ_INT(rcn_clone_tree(from, top, names[i], 9, 9, 0, &info), RCN_E_INVAL);
  for (int32_t way = 0; way < WAYS; way++) {
    memset(&info, 0xff, sizeof info);
    CHECK_EQ_INT(copy(file, "copy", way, &info), RCN_E_SYS);
    CHECK_EQ_INT(rcn_last_errno(), ENOTDIR);
    CHECK(info.place.len == 0 && info.not_made == 0 && info.is_left == 0);
    rcn_buf_free(&info.place);
  }
  CHECK(!is_there("copy"));
  close(file);
  close(from);
  empty(openat(top, ".", FOLDER));
}

static void test_it_says_what_it_made_and_what_it_failed_at(void) {
  int from = make_folder(top, "from"), a = make_folder(from, "a"), b = make_folder(a, "b");
  put(from, "one", "1");
  put(b, "two", "22");
  CHECK_EQ_INT(symlinkat("one", a, "link"), 0);
  CHECK_EQ_INT(mkfifoat(b, "pipe", 0600), 0);
  rcn_clone_info info;
  for (int32_t way = 0; way < WAYS; way++) {
    memset(&info, 0xff, sizeof info);
    CHECK_EQ_INT(copy(from, "copy", way, &info), RCN_OK);
    CHECK_EQ_INT(info.entries, 5);
    CHECK_EQ_INT(info.left_out, 1);
    if (way == RCN_CLONE_BYTES) CHECK_EQ_INT(info.copied_bytes, 3);
    CHECK(info.place.len == 0 && info.not_made == 0 && info.is_left == 0);
    CHECK_EQ_INT(lseek(from, 0, SEEK_CUR), 0); /* where it was when it was opened */
    rcn_buf_free(&info.place);

    CHECK_EQ_INT(copy(from, "copy", way, &info), RCN_E_SYS);
    CHECK_EQ_INT(rcn_last_errno(), EEXIST);
    CHECK(info.place.len == 0 && info.not_made == 1 && info.is_left == 0);
    rcn_buf_free(&info.place);
    CHECK(is_there("copy"));
    empty(openat(top, "copy", FOLDER));
    CHECK_EQ_INT(unlinkat(top, "copy", AT_REMOVEDIR), 0);

    /* The pipe counts, too. */
    CHECK_EQ_INT(rcn_clone_tree(from, top, "copy", 5, PLENTY, way, &info), RCN_E_RANGE);
    CHECK(info.entries > 5);
    rcn_buf_free(&info.place);
    CHECK(!is_there("copy"));
  }
  CHECK_EQ_INT(rcn_clone_tree(from, top, "copy", 6, 2, RCN_CLONE_BYTES, &info), RCN_E_RANGE);
  CHECK(info.entries <= 6);
  rcn_buf_free(&info.place);
  CHECK(!is_there("copy"));

  /* A file that is too long by itself is not copied in part first. */
  int file = openat(b, "two", O_WRONLY | O_CLOEXEC);
  CHECK_EQ_INT(ftruncate(file, 1000000), 0);
  close(file);
  CHECK_EQ_INT(rcn_clone_tree(b, top, "copy", 6, 999999, RCN_CLONE_BYTES, &info), RCN_E_RANGE);
  CHECK_EQ_INT(info.copied_bytes, 0);
  rcn_buf_free(&info.place);
  CHECK(!is_there("copy"));

  CHECK_EQ_INT(fchmodat(b, "two", 0, 0), 0);
  int secret = openat(b, "two", O_RDONLY | O_CLOEXEC);
  for (int32_t way = 0; way < WAYS && secret < 0; way++) { /* the superuser can read it */
    CHECK_EQ_INT(copy(from, "copy", way, &info), RCN_E_SYS);
    CHECK_EQ_INT(rcn_last_errno(), EACCES);
    CHECK(info.not_made == 0 && info.is_left == 0);
    CHECK_EQ_STR((char *)info.place.ptr, "a/b/two");
    rcn_buf_free(&info.place);
    CHECK(!is_there("copy"));
  }
  if (secret >= 0) close(secret);
  close(b);
  close(a);
  close(from);
  empty(openat(top, ".", FOLDER));
}

static void test_paths_that_are_too_long_for_the_system(void) {
  /* 1,960 bytes, where macOS takes 1,024 and Linux 4,096. */
  int from = make_chain("from", 70);
  for (int32_t way = 0; way < WAYS; way++) {
    const char *name = way == 0 ? "copy0" : way == 1 ? "copy1" : "copy2";
    rcn_clone_info info;
    CHECK_EQ_INT(copy(from, name, way, &info), RCN_OK);
    CHECK_EQ_INT(info.entries, 71);
    rcn_buf_free(&info.place);
    CHECK(is_chain(name, 70));
  }
  close(from);

  /* 4,480 bytes are more than this takes itself. */
  from = make_chain("longer", 160);
  for (int32_t way = 0; way < WAYS; way++) {
    rcn_clone_info info;
    CHECK_EQ_INT(copy(from, "copy", way, &info), RCN_E_SYS);
    CHECK_EQ_INT(rcn_last_errno(), ENAMETOOLONG);
    CHECK(info.place.len > 4000 && info.place.len < 4096);
    rcn_buf_free(&info.place);
    CHECK(!is_there("copy"));
  }
  close(from);
  empty(openat(top, ".", FOLDER));
}

static void test_a_few_descriptors_are_enough(void) {
  struct rlimit before, few;
  CHECK_EQ_INT(getrlimit(RLIMIT_NOFILE, &before), 0);
  int from = make_chain("from", 60), open_before = open_descriptors();
  /* Five more, whatever is open already: this program may have been given some by the one that started it. */
  int limit = 0;
  for (int unused = 0; unused < 5; limit++) unused += fcntl(limit, F_GETFD) == -1;
  few = before;
  few.rlim_cur = (rlim_t)limit;
  CHECK_EQ_INT(setrlimit(RLIMIT_NOFILE, &few), 0);
  for (int32_t way = 0; way < WAYS; way++) {
    const char *name = way == 0 ? "copy0" : way == 1 ? "copy1" : "copy2";
    rcn_clone_info info;
    CHECK_EQ_INT(copy(from, name, way, &info), RCN_OK);
    rcn_buf_free(&info.place);
    CHECK(is_chain(name, 60));
    /* A failure closes what it opened, too: here at the file, which is the last thing that is made. */
    CHECK_EQ_INT(rcn_clone_tree(from, top, "failed", PLENTY, 5, RCN_CLONE_BYTES, &info), RCN_E_RANGE);
    rcn_buf_free(&info.place);
    CHECK(!is_there("failed"));
    CHECK_EQ_INT(open_descriptors(), open_before);
  }
  CHECK_EQ_INT(setrlimit(RLIMIT_NOFILE, &before), 0);
  close(from);
  empty(openat(top, ".", FOLDER));
}

int main(void) {
  /* A build that is boxed in may have a temporary folder of its own, and no other. */
  const char *temporary = getenv("TMPDIR");
  char path[PATH_MAX];
  snprintf(path, sizeof path, "%s/recode-clone-test-XXXXXX", temporary == NULL ? "/tmp" : temporary);
  CHECK(mkdtemp(path) != NULL);
  top = open(path, FOLDER);
  CHECK(top >= 0);
  RUN(test_what_is_refused);
  RUN(test_it_says_what_it_made_and_what_it_failed_at);
  RUN(test_paths_that_are_too_long_for_the_system);
  RUN(test_a_few_descriptors_are_enough);
  close(top);
  CHECK_EQ_INT(rmdir(path), 0);
  return check_done();
}
