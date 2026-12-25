// The part of libcurl's stable ABI that tls.cpp uses. Written down here so that building solo needs
// no curl headers; tests/test_curl_abi.cpp compares every number with <curl/curl.h>.
#pragma once

namespace solo::curl_abi {

int global_init(long flags);  // only for its type
constexpr long kGlobalAll = 3;

constexpr int kUrl = 10002, kPrivate = 10103, kHttpHeader = 10023, kUserAgent = 10018, kNoSignal = 99,
              kConnectTimeoutMs = 156, kPipeWait = 237, kHeaderFunction = 20079, kHeaderData = 10029,
              kWriteFunction = 20011, kWriteData = 10001, kPost = 47, kReadFunction = 20012, kReadData = 10009,
              kPostFieldSizeLarge = 30120, kCaInfo = 10065;
constexpr int kInfoPrivate = 0x100000 + 21;
constexpr int kMultiSocketFunction = 20001, kMultiTimerFunction = 20004, kMultiTimerData = 10005;
constexpr int kPollRemove = 4, kSocketTimeout = -1, kMessageDone = 1;

struct Message {
  int kind;
  void *easy;
  union {
    void *whatever;
    int result;
  } data;
};

}  // namespace solo::curl_abi
