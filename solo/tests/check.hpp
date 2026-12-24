// A tiny test harness: CHECK records a failure and carries on; main returns check_done().
#pragma once
#include <cstdio>
#include <functional>

#include "loop.hpp"

inline int check_count = 0, check_failed = 0;
#define CHECK(...)                                                             \
  do {                                                                         \
    check_count++;                                                             \
    if (!(__VA_ARGS__)) {                                                      \
      check_failed++;                                                          \
      printf("%s:%d: failed: %s\n", __FILE__, __LINE__, #__VA_ARGS__);         \
    }                                                                          \
  } while (0)
#define CHECK_EQ(a, b)                                                                                   \
  do {                                                                                                   \
    check_count++;                                                                                       \
    auto left_ = (a);                                                                                    \
    decltype(left_) right_ = decltype(left_)(b);                                                         \
    if (!(left_ == right_)) {                                                                            \
      check_failed++;                                                                                    \
      printf("%s:%d: %s\n  got:  %s\n  want: %s\n", __FILE__, __LINE__, #a, show(left_).c_str(), show(right_).c_str()); \
    }                                                                                                    \
  } while (0)
inline std::string show(const std::string &s) { return s; }
inline std::string show(solo::sv s) { return std::string(s); }
inline std::string show(const char *s) { return s; }
template <class T>
std::string show(const T &v) {
  return std::to_string(static_cast<long long>(v));
}
#define RUN(test)                      \
  do {                                 \
    int before_ = check_failed;        \
    test();                            \
    if (check_failed != before_) printf("FAIL %s\n", #test); \
  } while (0)
inline int check_done(const char *name) {
  printf("%-16s %d checks, %d failed\n", name, check_count, check_failed);
  return check_failed == 0 ? 0 : 1;
}

// Runs one coroutine to its end on the process's loop.
inline void run_loop(std::function<solo::Task<solo::Unit>()> body) {
  auto wrap = [](std::function<solo::Task<solo::Unit>()> inner) -> solo::Task<solo::Unit> {
    (void)co_await inner();
    solo::loop().stop();
    co_return solo::Unit{};
  };
  solo::loop().restart();
  solo::loop().spawn(wrap(std::move(body)));
  solo::loop().run();
}

// A folder that is removed at the end.
struct TempDir {
  std::string path;
  TempDir() {
    std::string base = solo::env("TMPDIR");
    if (base.empty()) base = "/tmp";
    path = solo::cat({base, "/", solo::make_id("solo-test")});
    (void)solo::make_dirs(path);
  }
  ~TempDir() { solo::remove_tree(path); }
  std::string operator/(solo::sv name) const { return solo::cat({path, "/", name}); }
};
