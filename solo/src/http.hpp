// An HTTP client for streaming replies. Plain http - local model servers, tests - is spoken here
// directly, with kept-alive connections. https goes through the system's libcurl, loaded the first
// time it is needed: TLS stays something the operating system updates, and a process that never
// talks to a remote provider never maps it.
//
// What a caller needs to know about a failure is whether the server may have done the work. That
// is `sent`: false means it certainly did not see the whole request.
#pragma once

#include "loop.hpp"

namespace solo {

struct HttpRequest {
  sv method = "POST";
  std::string url;
  std::vector<std::string> headers;  // "Name: value"
  std::vector<sv> body;              // segments, sent in order; they must outlive the request
  u64 connect_timeout_ms = 15000;
  u64 idle_timeout_ms = 300000;  // longest silence
  size_t max_body = 1u << 20;    // of a reply that is kept rather than streamed
};

struct HttpReply {
  int status = 0;     // 0 = no reply arrived
  bool sent = false;  // the request may have reached the server whole
  bool cancelled = false;
  std::string error;  // empty when the reply was received to its end
  std::string body;   // unless it was streamed: only a 2xx reply is, and only when asked
  std::vector<std::pair<std::string, std::string>> headers;  // names in lower case
  sv header(sv name) const;
  bool good() const { return error.empty() && status >= 200 && status < 300; }
};

// Receives the body of a 2xx reply as it arrives. Returning false ends the transfer.
using OnBody = std::function<bool(sv bytes)>;

Task<HttpReply> http(HttpRequest request, OnBody on_body, Cancel *cancel);

struct Url {
  bool tls = false;
  std::string host, port, target;
};
bool parse_url(sv text, Url &out);
bool is_loopback(sv host);

// Reads one HTTP/1.1 reply from bytes in any pieces, keeping no copy of the body.
class ReplyParser {
 public:
  ReplyParser(HttpReply &reply, const OnBody &on_body, size_t max_body)
      : reply_(reply), on_body_(on_body), max_body_(max_body) {}
  // False once nothing more is wanted: the reply is complete, broken or refused by its reader.
  bool feed(sv bytes);
  void end_of_stream();
  bool complete() const { return state_ == State::done; }
  bool keep_alive() const { return complete() && keep_alive_; }

 private:
  enum class State : u8 { status, headers, sized, until_close, chunk_size, chunk, chunk_end, trailers, done, failed };
  bool line(sv &bytes, sv &out);
  void on_line(sv text);
  void begin_body();
  bool deliver(sv bytes);
  void broken(sv why);
  HttpReply &reply_;
  const OnBody &on_body_;
  size_t max_body_;
  State state_ = State::status;
  std::string partial_;
  u64 left_ = 0;
  bool sized_ = false, chunked_ = false, keep_alive_ = true;
};

// Server-sent events: calls `on_data` with the data of each event. An event that lies whole in one
// piece is handed over in place, without a copy.
class SseParser {
 public:
  using OnData = std::function<bool(sv data)>;
  explicit SseParser(OnData on_data) : on_data_(std::move(on_data)) {}
  bool feed(sv bytes);  // false once on_data has
  bool finish();        // a last event without its blank line

 private:
  bool line(sv text);
  bool dispatch();
  OnData on_data_;
  std::string partial_, data_;
  sv view_;  // a single data line, still in the caller's buffer
  bool has_data_ = false, has_view_ = false;
};

namespace detail {
Task<HttpReply> http_tls(HttpRequest request, OnBody on_body, Cancel *cancel);  // tls.cpp
}

}  // namespace solo
