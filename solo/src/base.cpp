#include "base.hpp"

#include <dirent.h>
#include <fcntl.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include <cerrno>
#include <charconv>
#include <cstdio>
#include <cstdlib>
#include <cstring>

#ifdef __APPLE__
#include <mach/mach.h>
#include <malloc/malloc.h>
#include <sys/random.h>
#elif defined(__GLIBC__)
#include <malloc.h>
#endif

#include "recode_native.h"

namespace solo {

std::string cat(std::initializer_list<sv> parts) {
  size_t size = 0;
  for (sv part : parts) size += part.size();
  std::string out;
  out.reserve(size);
  for (sv part : parts) out.append(part);
  return out;
}

std::string num(i64 value) {
  char buf[24];
  auto end = std::to_chars(buf, buf + sizeof buf, value).ptr;
  return {buf, end};
}

std::string unum(u64 value) {
  char buf[24];
  auto end = std::to_chars(buf, buf + sizeof buf, value).ptr;
  return {buf, end};
}

sv trim(sv text) {
  constexpr sv space = " \t\r\n\v\f";
  size_t from = text.find_first_not_of(space);
  if (from == sv::npos) return {};
  return text.substr(from, text.find_last_not_of(space) - from + 1);
}

static char low(char c) { return c >= 'A' && c <= 'Z' ? static_cast<char>(c + 32) : c; }

bool ieq(sv a, sv b) {
  if (a.size() != b.size()) return false;
  for (size_t i = 0; i < a.size(); i++) {
    if (low(a[i]) != low(b[i])) return false;
  }
  return true;
}

std::string lower(sv text) {
  std::string out(text);
  for (char &c : out) c = low(c);
  return out;
}

bool parse_u64(sv text, u64 &out) {
  if (text.empty()) return false;
  auto [end, err] = std::from_chars(text.data(), text.data() + text.size(), out);
  return err == std::errc{} && end == text.data() + text.size();
}

bool next_line(sv &rest, sv &line) {
  if (rest.empty()) return false;
  size_t end = rest.find('\n');
  line = rest.substr(0, end);
  rest = end == sv::npos ? sv{} : rest.substr(end + 1);
  return true;
}

size_t utf8_floor(sv text, size_t limit) {
  if (limit >= text.size()) return text.size();
  while (limit > 0 && (static_cast<u8>(text[limit]) & 0xC0) == 0x80) limit--;
  return limit;
}

// Length of the valid UTF-8 sequence at `at`, or 0.
static size_t utf8_sequence(sv s, size_t at) {
  auto byte = [&](size_t i) -> u32 { return i < s.size() ? static_cast<u8>(s[i]) : 0; };
  auto cont = [&](size_t i) { return (byte(i) & 0xC0) == 0x80; };
  u32 a = byte(at);
  if (a < 0x80) return 1;
  if (a >= 0xC2 && a <= 0xDF) return cont(at + 1) ? 2 : 0;
  if (a >= 0xE0 && a <= 0xEF) {
    u32 b = byte(at + 1);
    if (!cont(at + 1) || !cont(at + 2)) return 0;
    if ((a == 0xE0 && b < 0xA0) || (a == 0xED && b > 0x9F)) return 0;
    return 3;
  }
  if (a >= 0xF0 && a <= 0xF4) {
    u32 b = byte(at + 1);
    if (!cont(at + 1) || !cont(at + 2) || !cont(at + 3)) return 0;
    if ((a == 0xF0 && b < 0x90) || (a == 0xF4 && b > 0x8F)) return 0;
    return 4;
  }
  return 0;
}

bool is_utf8(sv bytes) {
  for (size_t i = 0; i < bytes.size();) {
    u64 eight = 0;
    if (i + sizeof eight <= bytes.size()) {
      memcpy(&eight, bytes.data() + i, sizeof eight);
      if ((eight & 0x8080808080808080u) == 0) {
        i += sizeof eight;
        continue;
      }
    }
    size_t len = utf8_sequence(bytes, i);
    if (len == 0) return false;
    i += len;
  }
  return true;
}

std::string to_utf8(sv bytes) {
  std::string out;
  out.reserve(bytes.size());
  for (size_t i = 0; i < bytes.size();) {
    size_t len = utf8_sequence(bytes, i);
    if (len == 0) {
      out += "\xEF\xBF\xBD";
      i++;
    } else {
      out.append(bytes.substr(i, len));
      i += len;
    }
  }
  return out;
}

std::string sha256_hex(sv data) {
  u8 digest[32];
  rcn_sha256(reinterpret_cast<const u8 *>(data.data()), data.size(), digest);
  char hex[65];
  rcn_hex(digest, 32, hex);
  return {hex, 64};
}

// --- time and ids ---------------------------------------------------------------------------------

static u64 clock_ns(clockid_t id) {
  timespec now{};
  clock_gettime(id, &now);
  return static_cast<u64>(now.tv_sec) * 1000000000u + static_cast<u64>(now.tv_nsec);
}
u64 mono_ns() { return clock_ns(CLOCK_MONOTONIC); }
u64 mono_ms() { return mono_ns() / 1000000u; }
u64 wall_ms() { return clock_ns(CLOCK_REALTIME) / 1000000u; }

std::string iso_time(u64 wall) {
  time_t seconds = static_cast<time_t>(wall / 1000);
  tm parts{};
  gmtime_r(&seconds, &parts);
  char buf[40];
  size_t len = strftime(buf, sizeof buf, "%Y-%m-%dT%H:%M:%S", &parts);
  snprintf(buf + len, sizeof buf - len, ".%03dZ", static_cast<int>(wall % 1000));
  return buf;
}

std::string make_id(sv prefix) {
  static constexpr char digits[] = "0123456789abcdefghjkmnpqrstvwxyz";
  u64 random = 0;
  if (getentropy(&random, sizeof random) != 0) random = mono_ns() * 0x9E3779B97F4A7C15u;
  std::string id = cat({prefix, "_"});
  u64 now = wall_ms();
  for (int shift = 35; shift >= 0; shift -= 5) id += digits[(now >> shift) & 31];
  for (int i = 0; i < 8; i++, random >>= 5) id += digits[random & 31];
  return id;
}

// --- files ----------------------------------------------------------------------------------------

void Fd::reset() {
  if (fd_ >= 0) ::close(fd_);
  fd_ = -1;
}

Error sys_error(sv what, int err) { return {err == ENOSPC || err == EDQUOT ? "disk_full" : "io", cat({what, ": ", strerror(err)})}; }
Error fail(sv code, std::initializer_list<sv> message) { return {std::string(code), cat(message)}; }

Fd open_parent(const std::string &root, sv relative, bool create) {
  Fd folder(::open(root.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC));
  while (folder) {
    size_t slash = relative.find('/');
    if (slash == sv::npos) break;
    std::string name(relative.substr(0, slash));
    relative.remove_prefix(slash + 1);
    int next = openat(folder.get(), name.c_str(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (next < 0 && errno == ENOENT && create && (mkdirat(folder.get(), name.c_str(), 0755) == 0 || errno == EEXIST))
      next = openat(folder.get(), name.c_str(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    int err = errno;
    folder = Fd(next);
    errno = err;
  }
  return folder;
}

Result<std::string> read_file(const std::string &path, size_t limit, bool follow_link) {
  Fd fd(::open(path.c_str(), O_RDONLY | O_CLOEXEC | O_NONBLOCK | (follow_link ? 0 : O_NOFOLLOW)));
  struct stat info{};
  if (!fd || fstat(fd.get(), &info) != 0) return sys_error(cat({"cannot read ", path}), errno);
  if (!S_ISREG(info.st_mode)) return fail("not_a_file", {"cannot read ", path, ": it is not a regular file"});
  std::string out;
  size_t expected = info.st_size > 0 ? static_cast<size_t>(info.st_size) : 0;
  if (expected > limit) return fail("too_large", {path, " is larger than ", unum(limit), " bytes"});
  out.resize(expected + 1);
  size_t used = 0;
  for (;;) {
    if (used == out.size()) out.resize(out.size() * 2);
    ssize_t got = ::read(fd.get(), out.data() + used, out.size() - used);
    if (got < 0 && errno == EINTR) continue;
    if (got < 0) return sys_error(cat({"cannot read ", path}), errno);
    if (got == 0) break;
    used += static_cast<size_t>(got);
    if (used > limit) return fail("too_large", {path, " is larger than ", unum(limit), " bytes"});
  }
  out.resize(used);
  return out;
}

bool write_all(int fd, sv data) {
  while (!data.empty()) {
    ssize_t sent = ::write(fd, data.data(), data.size());
    if (sent < 0 && errno == EINTR) continue;
    if (sent < 0) return false;
    data.remove_prefix(static_cast<size_t>(sent));
  }
  return true;
}

Status write_file_atomic(const std::string &path, sv data, u32 mode) {
  std::string temp = cat({path, ".tmp-", make_id("w")});
  Fd fd(::open(temp.c_str(), O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, 0600));
  if (!fd) return sys_error(cat({"cannot write ", path}), errno);
  int err = 0;
  if (!write_all(fd.get(), data) || fchmod(fd.get(), static_cast<mode_t>(mode)) != 0 || fsync(fd.get()) != 0)
    err = errno;
  fd.reset();
  if (err == 0 && rename(temp.c_str(), path.c_str()) != 0) err = errno;
  if (err != 0) {
    unlink(temp.c_str());
    return sys_error(cat({"cannot write ", path}), err);
  }
  sync_dir(std::string(dir_name(path)));
  return ok();
}

Status make_dirs(const std::string &path, u32 mode) {
  if (path.empty() || is_dir(path)) return ok();
  std::string parent(dir_name(path));
  if (parent != path) SOLO_CHECK(make_dirs(parent, mode));
  if (mkdir(path.c_str(), static_cast<mode_t>(mode)) != 0 && errno != EEXIST)
    return sys_error(cat({"cannot create ", path}), errno);
  return ok();
}

bool sync_dir(const std::string &path) {
  Fd fd(::open(path.empty() ? "." : path.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC));
  return fd && fsync(fd.get()) == 0;
}

bool exists(const std::string &path) {
  struct stat info{};
  return lstat(path.c_str(), &info) == 0;
}
bool is_dir(const std::string &path) {
  struct stat info{};
  return stat(path.c_str(), &info) == 0 && S_ISDIR(info.st_mode);
}

static void remove_at(int parent, const char *name) {
  if (unlinkat(parent, name, 0) == 0 || errno == ENOENT) return;
  int fd = openat(parent, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
  if (fd < 0) return;
  // A folder a command made read-only must not keep its contents alive.
  (void)fchmod(fd, 0700);
  if (DIR *dir = fdopendir(fd)) {
    while (dirent *entry = readdir(dir)) {
      sv child = entry->d_name;
      if (child != "." && child != "..") remove_at(fd, entry->d_name);
    }
    closedir(dir);
  } else {
    ::close(fd);
  }
  unlinkat(parent, name, AT_REMOVEDIR);
}
void remove_tree(const std::string &path) {
  if (!path.empty() && path != "/") remove_at(AT_FDCWD, path.c_str());
}

sv dir_name(sv path) {
  size_t slash = path.rfind('/');
  if (slash == sv::npos) return ".";
  return slash == 0 ? path.substr(0, 1) : path.substr(0, slash);
}
sv base_name(sv path) { return path.substr(path.rfind('/') + 1); }

static i64 in_ns(const timespec &at) { return static_cast<i64>(at.tv_sec) * 1000000000 + at.tv_nsec; }
#ifdef __APPLE__
i64 mtime_ns(const struct stat &info) { return in_ns(info.st_mtimespec); }
i64 ctime_ns(const struct stat &info) { return in_ns(info.st_ctimespec); }
#else
i64 mtime_ns(const struct stat &info) { return in_ns(info.st_mtim); }
i64 ctime_ns(const struct stat &info) { return in_ns(info.st_ctim); }
#endif

std::vector<std::string> list_dir(const std::string &path) {
  std::vector<std::string> names;
  if (DIR *dir = opendir(path.c_str())) {
    while (dirent *entry = readdir(dir)) {
      sv name = entry->d_name;
      if (name != "." && name != "..") names.emplace_back(name);
    }
    closedir(dir);
  }
  return names;
}

std::string env(const char *name) {
  const char *value = getenv(name);
  return value != nullptr ? value : "";
}

static std::string home_for(sv kind, const char *xdg, sv fallback) {
  if (std::string root = env("RECODE_HOME"); !root.empty()) return cat({root, "/", kind, "/solo"});
  if (std::string base = env(xdg); base.starts_with('/')) return cat({base, "/recode/solo"});
  return cat({env("HOME"), fallback, "/recode/solo"});
}
std::string data_home() { return home_for("data", "XDG_DATA_HOME", "/.local/share"); }
std::string config_home() { return home_for("config", "XDG_CONFIG_HOME", "/.config"); }

u64 peak_rss_kib() {
#ifdef __APPLE__
  rusage usage{};
  return getrusage(RUSAGE_SELF, &usage) == 0 ? static_cast<u64>(usage.ru_maxrss) / 1024 : 0;  // bytes there
#else
  // Not getrusage: its figure is carried over exec, so it would be that of whoever started us.
  Fd fd(::open("/proc/self/status", O_RDONLY | O_CLOEXEC));
  char buf[4096];
  ssize_t got = fd ? ::read(fd.get(), buf, sizeof buf - 1) : 0;
  if (got <= 0) return 0;
  buf[got] = 0;
  const char *line = strstr(buf, "VmHWM:");
  return line != nullptr ? strtoull(line + 6, nullptr, 10) : 0;
#endif
}

void release_memory() {
#ifdef __APPLE__
  malloc_zone_pressure_relief(nullptr, 0);
#elif defined(__GLIBC__)
  malloc_trim(0);
#endif
}

u64 rss_kib() {
#ifdef __APPLE__
  mach_task_basic_info info{};
  mach_msg_type_number_t count = MACH_TASK_BASIC_INFO_COUNT;
  if (task_info(mach_task_self(), MACH_TASK_BASIC_INFO, reinterpret_cast<task_info_t>(&info), &count) != 0) return 0;
  return info.resident_size / 1024;
#else
  Fd fd(::open("/proc/self/statm", O_RDONLY | O_CLOEXEC));
  char buf[128];
  ssize_t got = fd ? ::read(fd.get(), buf, sizeof buf - 1) : 0;
  if (got <= 0) return 0;
  buf[got] = 0;
  unsigned long total = 0, resident = 0;
  if (sscanf(buf, "%lu %lu", &total, &resident) != 2) return 0;
  return static_cast<u64>(resident) * static_cast<u64>(sysconf(_SC_PAGESIZE)) / 1024;
#endif
}

}  // namespace solo
