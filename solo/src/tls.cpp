// https through the system's libcurl, driven by the loop. The library is loaded on first use, and
// only the dozen functions and options below are used; tests/test_curl_abi.cpp checks the numbers
// against curl's own header.
#include <dlfcn.h>

#include <cerrno>
#include <cstring>

#include "curl_abi.hpp"
#include "http.hpp"

namespace solo {

namespace {

struct Curl {
  using Handle = void *;
  decltype(&curl_abi::global_init) global_init;
  Handle (*easy_init)();
  void (*easy_cleanup)(Handle);
  int (*easy_setopt)(Handle, int, ...);
  int (*easy_getinfo)(Handle, int, ...);
  const char *(*easy_strerror)(int);
  void *(*slist_append)(void *, const char *);
  void (*slist_free_all)(void *);
  Handle (*multi_init)();
  int (*multi_setopt)(Handle, int, ...);
  int (*multi_add_handle)(Handle, Handle);
  int (*multi_remove_handle)(Handle, Handle);
  int (*multi_socket_action)(Handle, int, int, int *);
  curl_abi::Message *(*multi_info_read)(Handle, int *);
  Handle multi = nullptr;
  u64 deadline = 0;
  WaitList timer_changed;
};

struct Transfer {
  HttpReply reply;
  OnBody on_body;
  std::vector<sv> parts;
  size_t max_body = 0, part = 0, offset = 0;
  u64 last_byte = 0;
  bool finished = false, refused = false;
  int code = 0;
  WaitList done;
};

size_t on_read(char *into, size_t size, size_t count, void *self) {
  auto &t = *static_cast<Transfer *>(self);
  size_t room = size * count, used = 0;
  while (used < room && t.part < t.parts.size()) {
    sv rest = t.parts[t.part].substr(t.offset);
    size_t take = std::min(room - used, rest.size());
    memcpy(into + used, rest.data(), take);
    used += take;
    t.offset += take;
    if (t.offset == t.parts[t.part].size()) t.part++, t.offset = 0;
  }
  if (t.part == t.parts.size()) t.reply.sent = true;
  return used;
}

size_t on_write(char *bytes, size_t size, size_t count, void *self) {
  auto &t = *static_cast<Transfer *>(self);
  sv data(bytes, size * count);
  t.last_byte = mono_ms();
  if (t.on_body && t.reply.status >= 200 && t.reply.status < 300) {
    if (t.on_body(data)) return data.size();
    t.refused = true;
    return 0;
  }
  if (t.reply.body.size() + data.size() > t.max_body) return t.reply.error = "the reply is too large", 0;
  t.reply.body.append(data);
  return data.size();
}

size_t on_header(char *bytes, size_t size, size_t count, void *self) {
  auto &t = *static_cast<Transfer *>(self);
  sv line = trim(sv(bytes, size * count));
  t.last_byte = mono_ms();
  t.reply.sent = true;
  if (line.starts_with("HTTP/")) {  // also starts the reply that follows an interim one or a proxy's
    u64 status = 0;
    size_t space = line.find(' ');
    if (space != sv::npos) parse_u64(line.substr(space + 1, 3), status);
    t.reply.status = static_cast<int>(status);
    t.reply.headers.clear();
  } else if (size_t colon = line.find(':'); colon != sv::npos) {
    t.reply.headers.emplace_back(lower(line.substr(0, colon)), trim(line.substr(colon + 1)));
  }
  return size * count;
}

Curl *curl();

void act(int fd, int mask) {
  Curl &c = *curl();
  int running = 0;
  c.multi_socket_action(c.multi, fd, mask, &running);
  int left = 0;
  while (curl_abi::Message *message = c.multi_info_read(c.multi, &left)) {
    if (message->kind != curl_abi::kMessageDone) continue;
    void *owner = nullptr;
    c.easy_getinfo(message->easy, curl_abi::kInfoPrivate, &owner);
    auto &t = *static_cast<Transfer *>(owner);
    t.code = message->data.result;
    t.finished = true;
    t.done.notify_all();
  }
}

int on_socket(void *, int fd, int what, void *, void *) {
  if (what == curl_abi::kPollRemove) {
    loop().forget(fd);
  } else {
    loop().watch_raw(fd, static_cast<u8>(what));  // curl's bits are the loop's: 1 read, 2 write
  }
  return 0;
}

int on_timer(void *, long timeout_ms, void *self) {
  auto &c = *static_cast<Curl *>(self);
  c.deadline = timeout_ms < 0 ? 0 : mono_ms() + static_cast<u64>(timeout_ms);
  c.timer_changed.notify_all();
  return 0;
}

Task<Unit> run_timer(Curl *c) {
  for (;;) {
    if (co_await loop().wait(c->timer_changed, c->deadline) != Woke::timeout) continue;
    c->deadline = 0;
    act(curl_abi::kSocketTimeout, 0);
  }
}

Curl *load() {
  void *lib = nullptr;
#ifdef __APPLE__
  for (const char *name : {"/usr/lib/libcurl.4.dylib", "libcurl.4.dylib"})
#else
  for (const char *name : {"libcurl.so.4", "libcurl-gnutls.so.4"})
#endif
    if (lib == nullptr) lib = dlopen(name, RTLD_NOW | RTLD_LOCAL);
  if (lib == nullptr) return nullptr;
  static Curl c{};
  bool whole = true;
  auto find = [&](auto &function, const char *name) {
    function = reinterpret_cast<std::remove_reference_t<decltype(function)>>(dlsym(lib, name));
    whole &= function != nullptr;
  };
  find(c.global_init, "curl_global_init");
  find(c.easy_init, "curl_easy_init");
  find(c.easy_cleanup, "curl_easy_cleanup");
  find(c.easy_setopt, "curl_easy_setopt");
  find(c.easy_getinfo, "curl_easy_getinfo");
  find(c.easy_strerror, "curl_easy_strerror");
  find(c.slist_append, "curl_slist_append");
  find(c.slist_free_all, "curl_slist_free_all");
  find(c.multi_init, "curl_multi_init");
  find(c.multi_setopt, "curl_multi_setopt");
  find(c.multi_add_handle, "curl_multi_add_handle");
  find(c.multi_remove_handle, "curl_multi_remove_handle");
  find(c.multi_socket_action, "curl_multi_socket_action");
  find(c.multi_info_read, "curl_multi_info_read");
  if (!whole || c.global_init(curl_abi::kGlobalAll) != 0) return nullptr;
  c.multi = c.multi_init();
  if (c.multi == nullptr) return nullptr;
  c.multi_setopt(c.multi, curl_abi::kMultiSocketFunction, on_socket);
  c.multi_setopt(c.multi, curl_abi::kMultiTimerFunction, on_timer);
  c.multi_setopt(c.multi, curl_abi::kMultiTimerData, &c);
  loop().on_raw = [](int fd, u8 mask) { act(fd, mask); };
  loop().spawn(run_timer(&c));
  return &c;
}

Curl *curl() {
  static Curl *loaded = load();
  return loaded;
}

}  // namespace

Task<HttpReply> detail::http_tls(HttpRequest request, OnBody on_body, Cancel *cancel) {
  Curl *c = curl();
  Transfer t;
  if (c == nullptr) {
    t.reply.error = "https needs the system's libcurl (libcurl.so.4), and it could not be loaded";
    co_return std::move(t.reply);
  }
  t.on_body = std::move(on_body);
  t.parts = request.body;
  t.max_body = request.max_body;
  u64 size = 0;
  for (sv part : t.parts) size += part.size();
  void *headers = c->slist_append(nullptr, "Expect:");
  for (const std::string &line : request.headers) headers = c->slist_append(headers, line.c_str());
  void *easy = c->easy_init();
  auto set = [&](int option, auto value) { c->easy_setopt(easy, option, value); };
  set(curl_abi::kUrl, request.url.c_str());
  set(curl_abi::kPrivate, static_cast<void *>(&t));
  set(curl_abi::kHttpHeader, headers);
  set(curl_abi::kUserAgent, "recode-solo");
  set(curl_abi::kNoSignal, 1L);
  set(curl_abi::kConnectTimeoutMs, static_cast<long>(request.connect_timeout_ms));
  set(curl_abi::kPipeWait, 1L);  // share one HTTP/2 connection between agents
  set(curl_abi::kHeaderFunction, on_header);
  set(curl_abi::kHeaderData, static_cast<void *>(&t));
  set(curl_abi::kWriteFunction, on_write);
  set(curl_abi::kWriteData, static_cast<void *>(&t));
  if (request.method != "GET") {
    set(curl_abi::kPost, 1L);
    set(curl_abi::kReadFunction, on_read);
    set(curl_abi::kReadData, static_cast<void *>(&t));
    set(curl_abi::kPostFieldSizeLarge, static_cast<i64>(size));
  }
  // The curl command reads these; the library leaves it to its caller.
  for (const char *name : {"CURL_CA_BUNDLE", "SSL_CERT_FILE"}) {
    if (std::string file = env(name); !file.empty()) {
      set(curl_abi::kCaInfo, file.c_str());
      break;
    }
  }
  t.last_byte = mono_ms();
  if (c->multi_add_handle(c->multi, easy) != 0) t.reply.error = "cannot start the transfer", t.finished = true;
  while (!t.finished) {
    Woke woke = co_await loop().wait(t.done, t.last_byte + request.idle_timeout_ms, cancel);
    if (t.finished || woke == Woke::ready) continue;
    if (woke == Woke::timeout && mono_ms() < t.last_byte + request.idle_timeout_ms) continue;
    t.reply.cancelled = woke == Woke::cancelled;
    t.reply.error = t.reply.cancelled ? "cancelled" : "the server went silent";
    break;
  }
  if (t.finished && t.code != 0 && t.reply.error.empty() && !t.refused) t.reply.error = c->easy_strerror(t.code);
  c->multi_remove_handle(c->multi, easy);
  c->easy_cleanup(easy);
  c->slist_free_all(headers);
  co_return std::move(t.reply);
}

}  // namespace solo
