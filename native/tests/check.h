/* A tiny test harness: CHECK(...) records a failure and carries on; main returns check_done(). */
#ifndef RCN_CHECK_H
#define RCN_CHECK_H

#include <stdio.h>
#include <string.h>

static int check_failures = 0;
static int check_count = 0;

#define CHECK(cond)                                                              \
  do {                                                                           \
    check_count++;                                                               \
    if (!(cond)) {                                                               \
      check_failures++;                                                          \
      fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond);            \
    }                                                                            \
  } while (0)

#define CHECK_EQ_INT(a, b)                                                       \
  do {                                                                           \
    long long check_a = (long long)(a), check_b = (long long)(b);                \
    check_count++;                                                               \
    if (check_a != check_b) {                                                    \
      check_failures++;                                                          \
      fprintf(stderr, "FAIL %s:%d: %s == %s (%lld vs %lld)\n", __FILE__, __LINE__, #a, #b, check_a, check_b); \
    }                                                                            \
  } while (0)

#define CHECK_EQ_STR(a, b)                                                       \
  do {                                                                           \
    const char *check_a = (a), *check_b = (b);                                   \
    check_count++;                                                               \
    if (check_a == NULL || check_b == NULL || strcmp(check_a, check_b) != 0) {   \
      check_failures++;                                                          \
      fprintf(stderr, "FAIL %s:%d: %s == %s\n  left:  %s\n  right: %s\n", __FILE__, __LINE__, #a, #b, \
              check_a ? check_a : "(null)", check_b ? check_b : "(null)");       \
    }                                                                            \
  } while (0)

#define RUN(test)                                                                \
  do {                                                                           \
    int check_before = check_failures;                                           \
    test();                                                                      \
    fprintf(stderr, "%s %s\n", check_failures == check_before ? "ok  " : "FAIL", #test); \
  } while (0)

static int check_done(void) {
  fprintf(stderr, "%d checks, %d failed\n", check_count, check_failures);
  return check_failures == 0 ? 0 : 1;
}

#endif /* RCN_CHECK_H */
