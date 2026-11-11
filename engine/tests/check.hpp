// A tiny test harness: CHECK(...) records a failure and carries on; main returns check_done().
#pragma once

#include <cstdio>
#include <string>
#include <string_view>

inline int check_failures = 0;
inline int check_count = 0;

#define CHECK(cond)                                                          \
  do {                                                                       \
    check_count++;                                                           \
    if (!(cond)) {                                                           \
      check_failures++;                                                      \
      std::fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond);   \
    }                                                                        \
  } while (0)

#define CHECK_EQ(a, b)                                                       \
  do {                                                                       \
    check_count++;                                                           \
    const auto& check_a = (a);                                               \
    const auto& check_b = (b);                                               \
    if (!(check_a == check_b)) {                                             \
      check_failures++;                                                      \
      std::fprintf(stderr, "FAIL %s:%d: %s == %s\n", __FILE__, __LINE__, #a, #b); \
    }                                                                        \
  } while (0)

#define CHECK_STR(a, b)                                                      \
  do {                                                                       \
    check_count++;                                                           \
    const std::string check_a{(a)};                                          \
    const std::string check_b{(b)};                                          \
    if (check_a != check_b) {                                                \
      check_failures++;                                                      \
      std::fprintf(stderr, "FAIL %s:%d: %s == %s\n  left:  %s\n  right: %s\n", __FILE__, __LINE__, #a, #b, \
                   check_a.c_str(), check_b.c_str());                        \
    }                                                                        \
  } while (0)

#define RUN(test)                                                            \
  do {                                                                       \
    const int check_before = check_failures;                                 \
    test();                                                                  \
    std::fprintf(stderr, "%s %s\n", check_failures == check_before ? "ok  " : "FAIL", #test); \
  } while (0)

inline int check_done() {
  std::fprintf(stderr, "%d checks, %d failed\n", check_count, check_failures);
  return check_failures == 0 ? 0 : 1;
}
