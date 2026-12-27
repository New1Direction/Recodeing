// Shared by the files that make up snapshots; not for anybody else.
#pragma once

#include <fcntl.h>
#include <sys/file.h>
#include <sys/stat.h>

#include <algorithm>
#include <atomic>
#include <thread>

#include "loop.hpp"
#include "recode_native.h"
#include "snapshot.hpp"

namespace solo {

constexpr u64 kMaxFile = 64u << 20;     // larger files are unknown
constexpr sv kTemp = ".solo-restore-";  // names of files being put back

inline Hash hash_of(sv data) {
  Hash hash;
  rcn_sha256(reinterpret_cast<const u8 *>(data.data()), data.size(), hash.data());
  return hash;
}

inline bool from_hex(sv text, Hash &hash) {
  if (text.size() != 64) return false;
  for (size_t i = 0; i < 32; i++) {
    int value = 0;
    for (char c : {text[2 * i], text[2 * i + 1]}) {
      int digit = c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 : -1;
      if (digit < 0) return false;
      value = value * 16 + digit;
    }
    hash[i] = static_cast<u8>(value);
  }
  return true;
}

// Holds the store for one process at a time.
class Lock {
 public:
  explicit Lock(const std::string &store) : fd_(::open(cat({store, "/lock"}).c_str(), O_RDWR | O_CREAT | O_CLOEXEC, 0600)) {
    if (fd_) flock(fd_.get(), LOCK_EX);
  }

 private:
  Fd fd_;
};

// A name that nothing outside the project can be reached by.
inline bool safe_path(sv path) {
  if (path.empty() || path.front() == '/' || path.back() == '/') return false;
  for (size_t at = 0; at <= path.size();) {
    size_t end = std::min(path.find('/', at), path.size());
    sv part = path.substr(at, end - at);
    if (part.empty() || part == "." || part == ".." || ieq(part, ".git")) return false;
    at = end + 1;
  }
  return path.find('\0') == sv::npos;
}

template <class Fn>
void each_difference(const Tree &from, const Tree &to, Fn fn) {
  size_t a = 0, b = 0;
  while (a < from.entries.size() || b < to.entries.size()) {
    const Entry *x = a < from.entries.size() ? &from.entries[a] : nullptr;
    const Entry *y = b < to.entries.size() ? &to.entries[b] : nullptr;
    int order = x == nullptr ? 1 : y == nullptr ? -1 : x->path.compare(y->path);
    if (order < 0) y = nullptr;
    if (order > 0) x = nullptr;
    a += x != nullptr;
    b += y != nullptr;
    if (x != nullptr && y != nullptr && x->same(*y)) continue;
    fn(x, y);
  }
}
// Whether a folder on the way to `path` is a symlink: writing there would leave the project.
inline bool parent_is_link(const std::string &root, sv path) {
  for (size_t slash = path.find('/'); slash != sv::npos; slash = path.find('/', slash + 1)) {
    struct stat info{};
    if (lstat(cat({root, "/", path.substr(0, slash)}).c_str(), &info) != 0) return false;
    if (S_ISLNK(info.st_mode)) return true;
  }
  return false;
}

// Whether two paths are one but for the case of their letters. Outside ASCII any two letters of the same
// length will do: this is asked only of names that a file system has found by each other.
inline bool same_but_case(sv a, sv b) {
  return std::equal(a.begin(), a.end(), b.begin(), b.end(), [](char x, char y) {
    auto fold = [](char c) { return c >= 'A' && c <= 'Z' ? static_cast<char>(c + 32) : c; };
    return fold(x) == fold(y) || (static_cast<u8>(x) >= 0x80 && static_cast<u8>(y) >= 0x80);
  });
}

// Calls fn(i) for each i below `count`, on several threads when there is enough to do.
template <class Fn>
void in_parallel(size_t count, Fn fn) {
  size_t workers = std::min<size_t>(static_cast<size_t>(std::min(cpu_count(), 8)), count / 16 + 1);
  std::atomic<size_t> next{0};
  auto work = [&] {
    for (size_t i; (i = next.fetch_add(1)) < count;) fn(i);
  };
  std::vector<std::thread> threads;
  for (size_t i = 1; i < workers; i++) threads.emplace_back(work);
  work();
  for (std::thread &thread : threads) thread.join();
}

}  // namespace solo
