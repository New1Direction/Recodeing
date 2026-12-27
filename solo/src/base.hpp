// Small things every part of solo uses: results that carry an error code, string building, time,
// ids and files. No exceptions are thrown by this code; running out of memory ends the process,
// and the journal is what a session recovers from.
#pragma once

#include <cstddef>
#include <cstdint>
#include <initializer_list>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

struct stat;

namespace solo {

using sv = std::string_view;
using u8 = std::uint8_t;
using u32 = std::uint32_t;
using u64 = std::uint64_t;
using i64 = std::int64_t;

// Every error has a stable code for programs and a sentence for people.
struct Error {
  std::string code;
  std::string message;
};

struct Unit {};

template <class T>
class [[nodiscard]] Result {
 public:
  Result(T value) : value_(std::move(value)) {}
  Result(Error error) : error_(std::move(error)) {}
  explicit operator bool() const { return value_.has_value(); }
  T &operator*() { return *value_; }
  const T &operator*() const { return *value_; }
  T *operator->() { return &*value_; }
  const T *operator->() const { return &*value_; }
  Error &error() { return error_; }
  const Error &error() const { return error_; }

 private:
  std::optional<T> value_;
  Error error_;
};

using Status = Result<Unit>;
inline Status ok() { return Status(Unit{}); }

// SOLO_TRY(name, expression): unwrap, or return the error from the enclosing function.
// SOLO_CO_TRY is the same inside a coroutine.
#define SOLO_TRY(name, ...)                            \
  auto name##_or = (__VA_ARGS__);                      \
  if (!name##_or) return std::move(name##_or.error()); \
  auto &name = *name##_or
#define SOLO_CHECK(...) \
  if (auto status_ = (__VA_ARGS__); !status_) return std::move(status_.error())
#define SOLO_CO_TRY(name, ...)                            \
  auto name##_or = (__VA_ARGS__);                         \
  if (!name##_or) co_return std::move(name##_or.error()); \
  auto &name = *name##_or

// --- text ----------------------------------------------------------------------------------------

std::string cat(std::initializer_list<sv> parts);
std::string num(i64 value);
std::string unum(u64 value);
sv trim(sv text);
bool ieq(sv a, sv b);  // ASCII, ignoring case
std::string lower(sv text);
bool parse_u64(sv text, u64 &out);
// The next line without its terminator; `rest` moves past it. False at the end.
bool next_line(sv &rest, sv &line);
// Cut at or before `limit` without splitting a UTF-8 sequence.
size_t utf8_floor(sv text, size_t limit);
// Bytes that are not UTF-8 become U+FFFD, so the result can go into JSON.
std::string to_utf8(sv bytes);
bool is_utf8(sv bytes);
std::string sha256_hex(sv data);

// --- time and ids --------------------------------------------------------------------------------

u64 mono_ms();
u64 mono_ns();
u64 wall_ms();
std::string iso_time(u64 wall);
// `prefix_` and 16 characters: a time part that sorts, then randomness from the system.
std::string make_id(sv prefix);

// --- files ---------------------------------------------------------------------------------------

class Fd {
 public:
  Fd() = default;
  explicit Fd(int fd) : fd_(fd) {}
  Fd(Fd &&other) noexcept : fd_(std::exchange(other.fd_, -1)) {}
  Fd &operator=(Fd &&other) noexcept {
    if (this != &other) {
      reset();
      fd_ = std::exchange(other.fd_, -1);
    }
    return *this;
  }
  ~Fd() { reset(); }
  int get() const { return fd_; }
  int release() { return std::exchange(fd_, -1); }
  explicit operator bool() const { return fd_ >= 0; }
  void reset();

 private:
  int fd_ = -1;
};

Error sys_error(sv what, int err);
Error fail(sv code, std::initializer_list<sv> message);

constexpr size_t kNoLimit = SIZE_MAX;
// Regular files only: a pipe or a device could keep the reader waiting for ever.
Result<std::string> read_file(const std::string &path, size_t limit = kNoLimit, bool follow_link = true);
// Opens the folder that holds `relative`, below `root`, following no link on the way. With `create`,
// folders that are missing are made. What is then done with the descriptor happens in that very
// folder, whatever becomes of the path meanwhile. On failure errno says why; ELOOP or ENOTDIR for a
// link or a file in the way.
Fd open_parent(const std::string &root, sv relative, bool create);
bool write_all(int fd, sv data);
// Replaces `path` in one step: a temporary file beside it, fsync, rename, fsync of the folder.
Status write_file_atomic(const std::string &path, sv data, u32 mode = 0600);
Status make_dirs(const std::string &path, u32 mode = 0700);
bool sync_dir(const std::string &path);
bool exists(const std::string &path);
bool is_dir(const std::string &path);
// Removes a tree without following symlinks. Missing is fine.
void remove_tree(const std::string &path);
sv dir_name(sv path);
sv base_name(sv path);
std::vector<std::string> list_dir(const std::string &path);
// When a file was last written, and when it last changed in any way. As exact as the system keeps it.
i64 mtime_ns(const struct stat &info);
i64 ctime_ns(const struct stat &info);
std::string env(const char *name);

// Where solo keeps its data: $RECODE_HOME/data/solo, else the XDG data folder.
std::string data_home();
std::string config_home();

// Resident memory of this process, now and at its highest, in KiB. 0 when unknown.
u64 rss_kib();
u64 peak_rss_kib();
// Gives freed heap memory back to the system. Worth it when nothing will run for a while.
void release_memory();

}  // namespace solo
