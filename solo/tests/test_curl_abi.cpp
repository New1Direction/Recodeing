// curl_abi.hpp writes libcurl's numbers down so that building needs no curl headers. Where the
// headers are installed this compares every one of them.
#include "check.hpp"
#include "curl_abi.hpp"

#if __has_include(<curl/curl.h>)
#include <curl/curl.h>
namespace abi = solo::curl_abi;
static_assert(abi::kUrl == CURLOPT_URL && abi::kPrivate == CURLOPT_PRIVATE && abi::kHttpHeader == CURLOPT_HTTPHEADER);
static_assert(abi::kUserAgent == CURLOPT_USERAGENT && abi::kNoSignal == CURLOPT_NOSIGNAL && abi::kPipeWait == CURLOPT_PIPEWAIT);
static_assert(abi::kConnectTimeoutMs == CURLOPT_CONNECTTIMEOUT_MS && abi::kHeaderFunction == CURLOPT_HEADERFUNCTION);
static_assert(abi::kHeaderData == CURLOPT_HEADERDATA && abi::kWriteFunction == CURLOPT_WRITEFUNCTION && abi::kWriteData == CURLOPT_WRITEDATA);
static_assert(abi::kPost == CURLOPT_POST && abi::kReadFunction == CURLOPT_READFUNCTION && abi::kReadData == CURLOPT_READDATA);
static_assert(abi::kPostFieldSizeLarge == CURLOPT_POSTFIELDSIZE_LARGE && abi::kCaInfo == CURLOPT_CAINFO);
static_assert(static_cast<int>(abi::kInfoPrivate) == static_cast<int>(CURLINFO_PRIVATE) && abi::kGlobalAll == CURL_GLOBAL_ALL);
static_assert(abi::kMultiSocketFunction == CURLMOPT_SOCKETFUNCTION && abi::kMultiTimerFunction == CURLMOPT_TIMERFUNCTION);
static_assert(abi::kMultiTimerData == CURLMOPT_TIMERDATA && abi::kPollRemove == CURL_POLL_REMOVE && abi::kSocketTimeout == CURL_SOCKET_TIMEOUT);
static_assert(static_cast<int>(abi::kMessageDone) == static_cast<int>(CURLMSG_DONE) && sizeof(abi::Message) == sizeof(CURLMsg));
static_assert(offsetof(abi::Message, easy) == offsetof(CURLMsg, easy_handle) && offsetof(abi::Message, data) == offsetof(CURLMsg, data));
// The loop hands curl's own bits through unchanged.
static_assert(CURL_POLL_IN == 1 && CURL_POLL_OUT == 2 && CURL_CSELECT_IN == 1 && CURL_CSELECT_OUT == 2);
static const char *const kNote = "curl abi";
#else
static const char *const kNote = "curl abi (skip)";  // no header here to compare with
#endif

int main() {
  CHECK(true);
  return check_done(kNote);
}
