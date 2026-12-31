/* clone: a copy of a folder that shares its data with the original, until one of them is changed.
 *
 * Everything in the folder is listed first, which counts it, too. Then the copy is made: on macOS with one system call
 * for all of it if that works, and otherwise file by file. A folder is always opened by its path from the top of its
 * tree, and only if no part of that path is a link. So nothing outside is ever reached, and a few descriptors are
 * enough for any depth.
 */
#include "rcn_internal.h"

#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#if defined(__APPLE__)
#include <sys/attr.h>
#include <sys/clonefile.h>
#define WRITTEN_AT st_mtimespec
#else
#define WRITTEN_AT st_mtim
#endif
#if defined(__linux__)
#include <linux/fs.h>
#include <sys/ioctl.h>
#endif

#define FOLDER (O_RDONLY | O_DIRECTORY | O_NONBLOCK | O_CLOEXEC)
#define PATH_ROOM 4096 /* for a path from the top, with the NUL at its end */
#define AT_ONCE 262144 /* how many bytes are copied at a time */
#define GONE '-'       /* the type of a folder that was deleted since it was listed */
#define TOO_MUCH (-1)  /* in place of an errno: more than one of the limits */

/* A function here that returns an int gives 0, an errno or TOO_MUCH, if its comment says nothing else. */

/* ------------------------------------------------------------------------------------------------
 * What is in a folder
 * ---------------------------------------------------------------------------------------------- */

typedef struct folder {
  size_t above;      /* the folder that it is in. The top has none, and 0 here */
  size_t record;     /* its own entry in the list */
  size_t first, end; /* the entries that are in it, which lie together */
  bool has_others;   /* one of them is a socket, a pipe or a device */
} folder;

typedef struct tree {
  int top;         /* borrowed */
  rcn_buf list;    /* all entries, as rcn_list_directory has them: a type, a name and a NUL */
  folder *folders; /* the top, and then every folder after the one that it is in */
  size_t count, room;
  uint64_t entries, others;
  bool is_mixed; /* something of another file system is mounted in it */
} tree;

static const char *name_of(const tree *t, size_t record) { return (const char *)t->list.ptr + record + 1; }

static void free_tree(tree *t) {
  free(t->folders);
  rcn_buf_free(&t->list);
}

static bool add_folder(tree *t, size_t above, size_t record) {
  if (t->count == t->room) {
    size_t room = t->room == 0 ? 64 : t->room * 2;
    folder *more = (folder *)realloc(t->folders, room * sizeof *more);
    if (more == NULL) return false;
    t->folders = more;
    t->room = room;
  }
  t->folders[t->count++] = (folder){.above = above, .record = record};
  return true;
}

/* The path of a folder from the top, somewhere in `room`. NULL when it is too long. */
static char *path_of(const tree *t, size_t f, char room[PATH_ROOM]) {
  char *at = room + PATH_ROOM - 1;
  *at = '\0';
  if (f == 0) *--at = '.';
  for (; f != 0; f = t->folders[f].above) {
    const char *name = name_of(t, t->folders[f].record);
    size_t length = strlen(name), slash = *at != '\0';
    if (length + slash > (size_t)(at - room)) {
      errno = ENAMETOOLONG;
      return NULL;
    }
    if (slash) *--at = '/';
    at -= length;
    memcpy(at, name, length);
  }
  return at;
}

/* Open the folder at `path` below `top`, which nothing in the path may be a link for. */
static int open_in(int top, char *path) {
  if (path == NULL) return -1;
#if defined(O_NOFOLLOW_ANY)
  int whole = openat(top, path, FOLDER | O_NOFOLLOW_ANY);
  if (whole >= 0 || errno != ENAMETOOLONG) return whole; /* the system takes shorter paths than this does */
#endif
  for (int at = top;;) {
    char *slash = strchr(path, '/');
    if (slash != NULL) *slash = '\0';
    int next = openat(at, path, FOLDER | O_NOFOLLOW), err = errno;
    if (slash != NULL) *slash = '/';
    if (at != top) close(at);
    if (next < 0 || slash == NULL) {
      errno = err;
      return next;
    }
    path = slash + 1;
    at = next;
  }
}

/* It failed at `name` in folder f, or at that folder if there is no name. */
static int failed_at(const tree *t, size_t f, const char *name, int err, rcn_buf *place) {
  char room[PATH_ROOM];
  while (path_of(t, f, room) == NULL) f = t->folders[f].above; /* what can be told of it */
  if (f != 0) rcn_buf_printf(place, "%s%s", path_of(t, f, room), *name == '\0' ? "" : "/");
  rcn_buf_append_str(place, name);
  return err;
}

/* Add the entries of folder f, which `stream` reads. */
static int list_folder(tree *t, size_t f, DIR *stream, uint64_t max_entries, rcn_buf *place) {
  t->folders[f].first = t->list.len;
  for (;;) {
    errno = 0;
    const struct dirent *entry = readdir(stream);
    if (entry == NULL) break;
    if (strcmp(entry->d_name, ".") == 0 || strcmp(entry->d_name, "..") == 0) continue;
    if (t->entries++ >= max_entries) return TOO_MUCH;
    const uint8_t type = rcn_entry_type(dirfd(stream), entry, false);
    const size_t record = t->list.len;
    if (rcn_buf_append_byte(&t->list, type) != 0 ||
        rcn_buf_append(&t->list, entry->d_name, strlen(entry->d_name) + 1) != 0 ||
        (type == 'd' && !add_folder(t, f, record))) return ENOMEM;
    if (type == 'o') {
      t->others++;
      t->folders[f].has_others = true;
    }
  }
  if (errno != 0) return failed_at(t, f, "", errno, place);
  t->folders[f].end = t->list.len;
  return 0;
}

/* List what is below t->top. No file is opened. */
static int list_tree(tree *t, uint64_t max_entries, rcn_buf *place) {
  if (!add_folder(t, 0, 0)) return ENOMEM;
  dev_t device = 0;
  int err = 0;
  for (size_t f = 0; err == 0 && f < t->count; f++) {
    char room[PATH_ROOM];
    struct stat st;
    int fd = open_in(t->top, path_of(t, f, room));
    DIR *stream = fd >= 0 && fstat(fd, &st) == 0 ? fdopendir(fd) : NULL;
    if (stream == NULL) {
      int why = errno;
      if (fd >= 0) close(fd);
      if (f == 0 || why != ENOENT) return failed_at(t, f, "", why, place);
      t->list.ptr[t->folders[f].record] = GONE;
      continue;
    }
    if (f == 0) device = st.st_dev;
    t->is_mixed = t->is_mixed || st.st_dev != device;
    err = list_folder(t, f, stream, max_entries, place);
    closedir(stream);
  }
  return err;
}

/* ------------------------------------------------------------------------------------------------
 * The copy. A file, a link or a folder that was deleted since it was listed is no failure: it is just not in the copy.
 * ---------------------------------------------------------------------------------------------- */

typedef struct job {
  tree from;
  int to; /* the new folder */
  int32_t way;
  bool is_whole; /* everything came with one call already */
  uint64_t max_bytes;
  uint8_t *bytes; /* that are on their way from one file to another */
  rcn_clone_info *info;
} job;

/* Give `to` the permissions and the time that `from` has now. The time it had before it was read would be wrong when it
 * was changed meanwhile: a program that finds an old time takes the content for old, too. */
static int keep(int from, int to) {
  struct stat st;
  if (fstat(from, &st) != 0) return errno;
  const mode_t kept = S_IRWXU | S_IRWXG | S_IRWXO | (S_ISDIR(st.st_mode) ? S_ISVTX : 0);
  const struct timespec times[2] = {{.tv_nsec = UTIME_OMIT}, st.WRITTEN_AT};
  return fchmod(to, st.st_mode & kept) == 0 && futimens(to, times) == 0 ? 0 : errno;
}

static bool share_data(int from, int to) {
#if defined(__linux__)
  return ioctl(to, FICLONE, from) == 0;
#else
  (void)from, (void)to;
  return false;
#endif
}

/* How many bytes may still be copied. */
static uint64_t left_of(const job *j) { return j->max_bytes - j->info->copied_bytes; }

static int copy_data(job *j, int from, int to) {
  if (j->bytes == NULL) j->bytes = (uint8_t *)malloc(AT_ONCE);
  if (j->bytes == NULL) return ENOMEM;
  for (;;) {
    ssize_t got = read(from, j->bytes, AT_ONCE);
    if (got < 0 && errno == EINTR) continue;
    if (got <= 0) return got == 0 ? 0 : errno;
    if ((uint64_t)got > left_of(j)) return TOO_MUCH;
    for (ssize_t done = 0; done < got;) {
      ssize_t put = write(to, j->bytes + done, (size_t)(got - done));
      if (put < 0 && errno == EINTR) continue;
      if (put <= 0) return put == 0 ? EIO : errno;
      done += put;
    }
    j->info->copied_bytes += (uint64_t)got;
  }
}

static int make_file(job *j, int from_dir, int to_dir, const char *name) {
  /* It may be something else by now, and opening a pipe must not wait for somebody to write. */
  int from = openat(from_dir, name, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_NOCTTY | O_CLOEXEC);
  if (from < 0) return errno == ENOENT ? 0 : errno;
  struct stat st;
  int to = -1, err = 0;
  if (fstat(from, &st) != 0) err = errno;
  else if (!S_ISREG(st.st_mode)) err = EINVAL;
  if (err == 0) {
    to = openat(to_dir, name, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, S_IRUSR | S_IWUSR);
    if (to < 0) err = errno;
  }
  if (err == 0 && (j->way == RCN_CLONE_BYTES || !share_data(from, to)))
    err = (uint64_t)st.st_size > left_of(j) ? TOO_MUCH : copy_data(j, from, to);
  if (err == 0) err = keep(from, to);
  if (to >= 0 && close(to) != 0 && err == 0) err = errno;
  close(from);
  return err;
}

static int make_link(int from_dir, int to_dir, const char *name) {
  char target[PATH_ROOM + 1];
  struct stat st;
  ssize_t length = readlinkat(from_dir, name, target, sizeof target);
  if (length < 0 || fstatat(from_dir, name, &st, AT_SYMLINK_NOFOLLOW) != 0) return errno == ENOENT ? 0 : errno;
  if ((size_t)length == sizeof target) return ENAMETOOLONG;
  target[length] = '\0';
  if (symlinkat(target, to_dir, name) != 0) return errno;
  const struct timespec times[2] = {{.tv_nsec = UTIME_OMIT}, st.WRITTEN_AT};
  utimensat(to_dir, name, times, AT_SYMLINK_NOFOLLOW); /* not every file system can, and little depends on it */
  return 0;
}

static int make_entry(job *j, int from_dir, int to_dir, uint8_t type, const char *name) {
  if (type == GONE) return 0;
  if (type == 'o') return !j->is_whole || unlinkat(to_dir, name, 0) == 0 || errno == ENOENT ? 0 : errno;
  if (j->is_whole) return 0;
  if (type == 'd') return mkdirat(to_dir, name, S_IRWXU) == 0 ? 0 : errno;
#if defined(__APPLE__)
  if (j->way != RCN_CLONE_BYTES &&
      clonefileat(from_dir, name, to_dir, name, CLONE_NOFOLLOW | CLONE_NOOWNERCOPY) == 0) return 0;
#endif
  return type == 'l' ? make_link(from_dir, to_dir, name) : make_file(j, from_dir, to_dir, name);
}

/* Let entries be put into a folder of the copy, and taken out of it. */
static void open_up(int dir) {
#if defined(__APPLE__)
  struct stat st; /* a locked folder is cloned with its lock */
  const uint32_t locks = UF_IMMUTABLE | UF_APPEND;
  if (fstat(dir, &st) == 0 && (st.st_flags & locks) != 0) fchflags(dir, st.st_flags & ~locks);
#endif
  fchmod(dir, S_IRWXU);
}

/* Make what is in folder f of the copy, which is there itself, and then finish that folder. */
static int fill(job *j, size_t f) {
  const tree *t = &j->from;
  const folder *here = &t->folders[f];
  char room[PATH_ROOM], *path = path_of(t, f, room);
  int from = open_in(t->top, path), to = from < 0 ? -1 : open_in(j->to, path), err = to < 0 ? errno : 0;
  const char *name = "";
  if (err == 0) {
    if (j->is_whole) open_up(to);
    for (size_t at = here->first; err == 0 && at < here->end; at += strlen(name) + 2) {
      name = name_of(t, at);
      err = make_entry(j, from, to, t->list.ptr[at], name);
    }
    if (err == 0) {
      name = "";
      err = keep(from, to);
    }
  } else if (err == ENOENT && f != 0) {
    err = 0; /* deleted, and maybe there again, but too late for the copy */
  }
  if (from >= 0) close(from);
  if (to >= 0) close(to);
  return err == 0 ? 0 : failed_at(t, f, name, err, &j->info->place);
}

#if defined(__APPLE__)
/* Whether a folder that came with the whole is finished. One that is not empty has the time of the clone, and gets the
 * right one here. By its path that takes a third of the time that opening the folder would. */
static bool is_finished(const job *j, size_t f) {
  const folder *here = &j->from.folders[f];
  if (here->first == here->end) return true;
  if (here->has_others) return false;
  char room[PATH_ROOM], time[sizeof(uint32_t) + sizeof(struct timespec)]; /* it comes with a length before it */
  const char *path = path_of(&j->from, f, room);
  struct attrlist what = {.bitmapcount = ATTR_BIT_MAP_COUNT, .commonattr = ATTR_CMN_MODTIME};
  return getattrlistat(j->from.top, path, &what, time, sizeof time, FSOPT_NOFOLLOW_ANY) == 0 &&
         setattrlistat(j->to, path, &what, time + sizeof(uint32_t), sizeof(struct timespec), FSOPT_NOFOLLOW_ANY) == 0;
}
#endif

static void take_out(int dir, const char *name, bool is_folder) {
  if (unlinkat(dir, name, is_folder ? AT_REMOVEDIR : 0) == 0) return;
#if defined(__APPLE__)
  uint32_t none = 0; /* a locked file is cloned with its lock */
  struct attrlist flags = {.bitmapcount = ATTR_BIT_MAP_COUNT, .commonattr = ATTR_CMN_FLAGS};
  if (errno == EPERM && setattrlistat(dir, name, &flags, &none, sizeof none, FSOPT_NOFOLLOW) == 0)
    unlinkat(dir, name, 0);
#endif
}

/* Take the new folder away again, with everything that is in it by now. Whether it is gone then. */
static bool take_away(int parent, const char *name, int top) {
  tree made = {.top = top};
  rcn_buf place = {0};
  list_tree(&made, UINT64_MAX, &place); /* what this cannot list stays, and so does the new folder */
  for (size_t f = made.count; f-- > 0;) {
    char room[PATH_ROOM];
    int dir = open_in(top, path_of(&made, f, room));
    if (dir < 0) continue;
    open_up(dir);
    const folder *here = &made.folders[f];
    for (size_t at = here->first; at < here->end; at += strlen(name_of(&made, at)) + 2)
      take_out(dir, name_of(&made, at), made.list.ptr[at] == 'd');
    close(dir);
  }
  rcn_buf_free(&place);
  free_tree(&made);
  return unlinkat(parent, name, AT_REMOVEDIR) == 0;
}

static int make(job *j, int parent, const char *name) {
#if defined(__APPLE__)
  /* This makes everything or nothing. When it fails, going file by file works or finds the file that is the trouble.
   * The manual would rather have copyfile(3) for a folder, but going file by file takes several times as long.
   * Where something is mounted in the folder, this call would copy what lies hidden below it. */
  if (j->way == RCN_CLONE_WHOLE && !j->from.is_mixed)
    j->is_whole = fclonefileat(j->from.top, parent, name, CLONE_NOFOLLOW | CLONE_NOOWNERCOPY) == 0;
#endif
  const bool is_there = j->is_whole || mkdirat(parent, name, S_IRWXU) == 0;
  if (is_there) j->to = openat(parent, name, FOLDER | O_NOFOLLOW);
  int err = j->to < 0 ? errno : 0;
  j->info->not_made = err != 0;
  for (size_t f = 0; err == 0 && f < j->from.count; f++) {
#if defined(__APPLE__)
    if (j->is_whole && is_finished(j, f)) continue;
#endif
    err = fill(j, f);
  }
  if (err != 0 && is_there) j->info->is_left = !take_away(parent, name, j->to);
  if (j->to >= 0) close(j->to);
  return err;
}

rcn_status rcn_clone_tree(int32_t from_fd, int32_t parent_fd, const char *name, uint64_t max_entries,
                          uint64_t max_bytes, int32_t way, rcn_clone_info *out) {
  if (out == NULL) return RCN_E_INVAL;
  memset(out, 0, sizeof *out);
  if (from_fd < 0 || parent_fd < 0 || !rcn_is_component(name) || way < RCN_CLONE_WHOLE || way > RCN_CLONE_BYTES)
    return RCN_E_INVAL;
  job j = {.from = {.top = from_fd}, .to = -1, .way = way, .max_bytes = max_bytes, .info = out};
  int err = list_tree(&j.from, max_entries, &out->place);
  out->entries = j.from.entries;
  if (err == 0) {
    out->left_out = j.from.others;
    out->entries -= out->left_out;
    err = make(&j, parent_fd, name);
  }
  free(j.bytes);
  free_tree(&j.from);
  return err == 0 ? RCN_OK : err == TOO_MUCH ? RCN_E_RANGE : err == ENOMEM ? RCN_E_NOMEM : rcn_fail_sys(err);
}
