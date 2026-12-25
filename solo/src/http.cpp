#include "http.hpp"

#include <arpa/inet.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <unistd.h>

#include <cerrno>
#include <cstring>

namespace solo {

sv HttpReply::header(sv name) const {
  for (const auto &[key, value] : headers) {
    if (key == name) return value;
  }
  return {};
}

bool parse_url(sv text, Url &out) {
  if (text.starts_with("https://")) {
    out.tls = true;
    text.remove_prefix(8);
  } else if (text.starts_with("http://")) {
    out.tls = false;
    text.remove_prefix(7);
  } else {
    return false;
  }
  size_t slash = text.find_first_of("/?#");
  sv authority = text.substr(0, slash);
  out.target = slash == sv::npos ? "/" : std::string(text.substr(slash));
  if (out.target[0] != '/') out.target.insert(0, "/");
  if (authority.find('@') != sv::npos) return false;  // credentials do not belong in a URL
  size_t colon = authority.rfind(':');
  if (authority.starts_with('[')) {
    size_t close = authority.find(']');
    if (close == sv::npos) return false;
    out.host = authority.substr(1, close - 1);
    colon = authority.find(':', close);
  } else {
    out.host = authority.substr(0, colon);
  }
  out.port = colon == sv::npos ? (out.tls ? "443" : "80") : std::string(authority.substr(colon + 1));
  u64 port = 0;
  return !out.host.empty() && parse_u64(out.port, port) && port > 0 && port < 65536;
}

bool is_loopback(sv host) {
  if (host == "localhost" || host == "::1") return true;
  in_addr address{};  // "127.example.com" is a name like any other
  return inet_pton(AF_INET, std::string(host).c_str(), &address) == 1 && (ntohl(address.s_addr) >> 24) == 127;
}

// --- reply ----------------------------------------------------------------------------------------

void ReplyParser::broken(sv why) {
  state_ = State::failed;
  if (reply_.error.empty()) reply_.error = why;
}

bool ReplyParser::line(sv &bytes, sv &out) {
  size_t end = bytes.find('\n');
  if (partial_.size() + std::min(end, bytes.size()) > 65536) return broken("a header line is too long"), false;
  if (end == sv::npos) {
    partial_.append(bytes);
    bytes = {};
    return false;
  }
  if (partial_.empty()) {
    out = bytes.substr(0, end);
  } else {
    partial_.append(bytes.substr(0, end));
    out = partial_;
  }
  bytes.remove_prefix(end + 1);
  if (out.ends_with('\r')) out.remove_suffix(1);
  return true;
}

void ReplyParser::begin_body() {
  if (reply_.status >= 100 && reply_.status < 200) {
    state_ = State::status;  // an interim reply; the real one follows
    reply_.headers.clear();
  } else if (reply_.status == 204 || reply_.status == 304) {
    state_ = State::done;
  } else if (chunked_) {
    state_ = State::chunk_size;
  } else if (sized_) {
    state_ = left_ == 0 ? State::done : State::sized;
  } else {
    state_ = State::until_close;
    keep_alive_ = false;
  }
}

void ReplyParser::on_line(sv text) {
  switch (state_) {
    case State::status: {
      u64 status = 0;
      if (!text.starts_with("HTTP/1.") || text.size() < 12 || !parse_u64(text.substr(9, 3), status) || status < 100)
        return broken("not an HTTP reply");
      reply_.status = static_cast<int>(status);
      if (text[7] == '0') keep_alive_ = false;
      state_ = State::headers;
      return;
    }
    case State::headers: {
      if (text.empty()) return begin_body();
      size_t colon = text.find(':');
      if (colon == sv::npos || reply_.headers.size() > 200) return broken("a malformed header");
      std::string name = lower(text.substr(0, colon));
      sv value = trim(text.substr(colon + 1));
      if (name == "content-length") {
        u64 size = 0;
        if (!parse_u64(value, size) || (sized_ && size != left_)) return broken("a malformed Content-Length");
        sized_ = true;
        left_ = size;
      } else if (name == "transfer-encoding") {
        if (!lower(value).ends_with("chunked")) return broken("an unknown transfer coding");
        chunked_ = true;
      } else if (name == "connection" && lower(value).find("close") != std::string::npos) {
        keep_alive_ = false;
      }
      reply_.headers.emplace_back(std::move(name), value);
      return;
    }
    case State::chunk_size: {
      u64 size = 0;
      size_t digits = 0;
      for (; digits < text.size() && digits < 16; digits++) {
        char c = text[digits];
        int value = c >= '0' && c <= '9' ? c - '0' : (c | 32) >= 'a' && (c | 32) <= 'f' ? (c | 32) - 'a' + 10 : -1;
        if (value < 0) break;
        size = size << 4 | static_cast<u64>(value);
      }
      sv after = trim(text.substr(digits));
      if (digits == 0 || digits == 16 || (!after.empty() && after[0] != ';')) return broken("a malformed chunk");
      left_ = size;
      state_ = size == 0 ? State::trailers : State::chunk;
      return;
    }
    case State::chunk_end:
      if (!text.empty()) return broken("a malformed chunk");
      state_ = State::chunk_size;
      return;
    case State::trailers:
      if (text.empty()) state_ = State::done;
      return;
    default: return;
  }
}

bool ReplyParser::deliver(sv bytes) {
  bool success = reply_.status >= 200 && reply_.status < 300;
  if (success && on_body_) {
    if (on_body_(bytes)) return true;
    state_ = State::failed;
    return false;
  }
  if (reply_.body.size() + bytes.size() > max_body_) {
    // The start of an error page says enough; a result cut short would be a lie.
    reply_.body.append(bytes.substr(0, max_body_ - reply_.body.size()));
    broken("the reply is too large");
    return false;
  }
  reply_.body.append(bytes);
  return true;
}

bool ReplyParser::feed(sv bytes) {
  while (!bytes.empty() && state_ != State::done && state_ != State::failed) {
    if (state_ == State::sized || state_ == State::chunk || state_ == State::until_close) {
      sv part = state_ == State::until_close ? bytes : bytes.substr(0, left_);
      if (!deliver(part)) return false;
      bytes.remove_prefix(part.size());
      if (state_ == State::until_close) continue;
      left_ -= part.size();
      if (left_ == 0) state_ = state_ == State::sized ? State::done : State::chunk_end;
      continue;
    }
    sv text;
    if (!line(bytes, text)) continue;
    on_line(text);
    partial_.clear();
  }
  if (!bytes.empty()) keep_alive_ = false;  // more than one reply: do not trust the connection
  return state_ != State::done && state_ != State::failed;
}

void ReplyParser::end_of_stream() {
  if (state_ == State::until_close) {
    state_ = State::done;
  } else if (state_ != State::done && state_ != State::failed) {
    broken(reply_.status == 0 ? "the connection closed before a reply" : "the connection closed in mid-reply");
  }
}

// --- server-sent events ---------------------------------------------------------------------------

bool SseParser::dispatch() {
  if (!has_data_) return true;
  bool more = on_data_(has_view_ ? view_ : sv(data_));
  has_data_ = has_view_ = false;
  data_.clear();
  return more;
}

bool SseParser::line(sv text) {
  if (text.ends_with('\r')) text.remove_suffix(1);
  if (text.empty()) return dispatch();
  if (!text.starts_with("data")) return true;  // the event's name is repeated in its data
  text.remove_prefix(4);
  if (!text.empty() && text[0] != ':') return true;
  if (!text.empty()) text.remove_prefix(1);
  if (text.starts_with(' ')) text.remove_prefix(1);
  if (!has_data_) {
    has_data_ = has_view_ = true;
    view_ = text;
    return true;
  }
  if (has_view_) data_ = view_;
  has_view_ = false;
  data_ += '\n';
  data_ += text;
  return true;
}

bool SseParser::feed(sv bytes) {
  while (!bytes.empty()) {
    size_t end = bytes.find('\n');
    if (end == sv::npos) {
      partial_.append(bytes);
      break;
    }
    if (partial_.empty()) {
      if (!line(bytes.substr(0, end))) return false;
    } else {
      partial_.append(bytes.substr(0, end));
      bool more = line(partial_);
      // A view into partial_ must not outlive it.
      if (has_view_) {
        data_ = view_;
        has_view_ = false;
      }
      partial_.clear();
      if (!more) return false;
    }
    bytes.remove_prefix(end + 1);
  }
  if (has_view_) {  // the caller's buffer is about to go
    data_ = view_;
    has_view_ = false;
  }
  return true;
}

bool SseParser::finish() {
  if (!partial_.empty()) {
    std::string last = std::move(partial_);
    partial_.clear();
    if (!line(last)) return false;
    return dispatch();
  }
  return dispatch();
}

// --- plain connections ----------------------------------------------------------------------------

namespace {

struct Pooled {
  std::string key;
  LoopFd fd;
  u64 since;
};
std::vector<Pooled> &pool() {
  static auto *connections = new std::vector<Pooled>;
  return *connections;
}
constexpr size_t kMaxPooled = 64;
constexpr u64 kPooledMs = 30000;

LoopFd take_pooled(const std::string &key) {
  auto &idle = pool();
  u64 now = mono_ms();
  for (size_t i = idle.size(); i-- > 0;) {
    if (idle[i].key != key) continue;
    LoopFd fd = std::move(idle[i].fd);
    bool fresh = now - idle[i].since < kPooledMs;
    idle.erase(idle.begin() + static_cast<std::ptrdiff_t>(i));
    // The server closes connections too. Nothing should be readable on a healthy idle one.
    char byte;
    if (fresh && recv(fd.get(), &byte, 1, MSG_PEEK | MSG_DONTWAIT) < 0 && errno == EAGAIN) return fd;
  }
  return {};
}

struct Address {
  sockaddr_storage storage{};
  socklen_t size = 0;
};
using Addresses = std::vector<Address>;

Addresses resolve(const std::string &host, const std::string &port, int flags) {
  addrinfo hints{}, *list = nullptr;
  hints.ai_socktype = SOCK_STREAM;
  hints.ai_flags = flags;
  Addresses out;
  if (getaddrinfo(host.c_str(), port.c_str(), &hints, &list) != 0) return out;
  for (addrinfo *entry = list; entry != nullptr; entry = entry->ai_next) {
    Address address;
    memcpy(&address.storage, entry->ai_addr, entry->ai_addrlen);
    address.size = entry->ai_addrlen;
    out.push_back(address);
  }
  freeaddrinfo(list);
  return out;
}

Task<LoopFd> dial(Url url, u64 timeout_ms, Cancel *cancel, std::string *error) {
  Addresses found = resolve(url.host, url.port, AI_NUMERICHOST);
  if (found.empty() && url.host == "localhost") found = resolve("127.0.0.1", url.port, AI_NUMERICHOST);
  if (found.empty()) {
    std::function<Addresses()> lookup = [host = url.host, port = url.port] { return resolve(host, port, 0); };
    found = co_await loop().offload(std::move(lookup));
  }
  if (found.empty()) *error = cat({"cannot find the host ", url.host});
  u64 deadline = mono_ms() + timeout_ms;
  for (const Address &address : found) {
    LoopFd fd(socket(address.storage.ss_family, SOCK_STREAM, 0));
    if (!fd) continue;
    int yes = 1;
    setsockopt(fd.get(), IPPROTO_TCP, TCP_NODELAY, &yes, sizeof yes);
    int rc = connect(fd.get(), reinterpret_cast<const sockaddr *>(&address.storage), address.size);
    int err = rc == 0 ? 0 : errno;
    if (err == EINPROGRESS) {
      Woke woke = co_await loop().writable(fd.get(), deadline, cancel);
      if (woke == Woke::cancelled) co_return LoopFd();
      socklen_t size = sizeof err;
      if (woke == Woke::timeout) err = ETIMEDOUT;
      if (woke == Woke::ready && getsockopt(fd.get(), SOL_SOCKET, SO_ERROR, &err, &size) != 0) err = errno;
    }
    if (err == 0) co_return std::move(fd);
    *error = cat({"cannot connect to ", url.host, ":", url.port, ": ", strerror(err)});
  }
  co_return LoopFd();
}

std::string request_head(const HttpRequest &request, const Url &url) {
  u64 size = 0;
  for (sv part : request.body) size += part.size();
  bool v6 = url.host.find(':') != std::string::npos;
  std::string head = cat({request.method, " ", url.target, " HTTP/1.1\r\nHost: ", v6 ? "[" : "", url.host, v6 ? "]" : "",
                          ":", url.port, "\r\nUser-Agent: recode-solo\r\n"});
  for (const std::string &line : request.headers) head += cat({line, "\r\n"});
  if (request.method != "GET") head += cat({"Content-Length: ", unum(size), "\r\n"});
  return head += "\r\n";
}

// Sends every segment without joining them. False with errno, or on cancel or timeout.
Task<bool> send_segments(int fd, std::vector<sv> parts, u64 idle_ms, Cancel *cancel) {
  size_t at = 0;
  while (at < parts.size()) {
    iovec vectors[64];
    size_t count = 0;
    for (size_t i = at; i < parts.size() && count < 64; i++) {
      if (!parts[i].empty()) vectors[count++] = {const_cast<char *>(parts[i].data()), parts[i].size()};
    }
    if (count == 0) co_return true;
    msghdr message{};
    message.msg_iov = vectors;
    message.msg_iovlen = static_cast<decltype(message.msg_iovlen)>(count);
#ifdef MSG_NOSIGNAL
    ssize_t sent = sendmsg(fd, &message, MSG_NOSIGNAL);
#else
    ssize_t sent = sendmsg(fd, &message, 0);  // SIGPIPE is ignored process-wide
#endif
    if (sent < 0 && errno == EINTR) continue;
    if (sent < 0 && errno == EAGAIN) {
      if (co_await loop().writable(fd, mono_ms() + idle_ms, cancel) != Woke::ready) co_return false;
      continue;
    }
    if (sent < 0) co_return false;
    for (size_t left = static_cast<size_t>(sent); at < parts.size();) {
      size_t part = std::min(left, parts[at].size());
      parts[at].remove_prefix(part);
      left -= part;
      if (!parts[at].empty()) break;
      at++;
    }
  }
  co_return true;
}

Task<HttpReply> http_plain(HttpRequest request, Url url, OnBody on_body, Cancel *cancel) {
  HttpReply reply;
  std::string key = cat({url.host, ":", url.port});
  LoopFd fd = take_pooled(key);
  if (!fd) fd = co_await dial(url, request.connect_timeout_ms, cancel, &reply.error);
  if (!fd) {
    reply.cancelled = cancel != nullptr && cancel->fired();
    if (reply.error.empty()) reply.error = "cancelled";
    co_return reply;
  }
  std::string head = request_head(request, url);
  std::vector<sv> parts{head};
  parts.insert(parts.end(), request.body.begin(), request.body.end());
  if (!co_await send_segments(fd.get(), std::move(parts), request.idle_timeout_ms, cancel)) {
    // Part of a request is no request: the server cannot have acted on it. It may still have
    // answered, for example that the body is too large.
    reply.cancelled = cancel != nullptr && cancel->fired();
    if (reply.cancelled) co_return reply.error = "cancelled", reply;
  } else {
    reply.sent = true;
  }
  ReplyParser parser(reply, on_body, request.max_body);
  // One buffer for every connection: each read is parsed before anything else runs.
  static char buffer[65536];
  for (;;) {
    ssize_t got = ::recv(fd.get(), buffer, sizeof buffer, 0);
    if (got > 0) {
      reply.sent = true;
      if (!parser.feed(sv(buffer, static_cast<size_t>(got)))) break;
      continue;
    }
    if (got < 0 && errno == EINTR) continue;
    if (got < 0 && errno == EAGAIN) {
      Woke woke = co_await loop().readable(fd.get(), mono_ms() + request.idle_timeout_ms, cancel);
      if (woke == Woke::ready) continue;
      reply.cancelled = woke == Woke::cancelled;
      reply.error = reply.cancelled ? "cancelled" : "the server went silent";
      co_return reply;
    }
    if (got < 0 && reply.error.empty()) reply.error = cat({"the connection failed: ", strerror(errno)});
    parser.end_of_stream();
    break;
  }
  if (parser.keep_alive() && pool().size() < kMaxPooled) pool().push_back({key, std::move(fd), mono_ms()});
  co_return reply;
}

bool wants_proxy(const Url &url) {
  return !is_loopback(url.host) && (!env("http_proxy").empty() || !env("HTTP_PROXY").empty());
}

}  // namespace

Task<HttpReply> http(HttpRequest request, OnBody on_body, Cancel *cancel) {
  Url url;
  if (!parse_url(request.url, url)) {
    HttpReply reply;
    reply.error = cat({"not a usable URL: ", request.url});
    co_return reply;
  }
  if (url.tls || wants_proxy(url)) co_return co_await detail::http_tls(std::move(request), std::move(on_body), cancel);
  co_return co_await http_plain(std::move(request), std::move(url), std::move(on_body), cancel);
}

}  // namespace solo
