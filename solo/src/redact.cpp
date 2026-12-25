#include "redact.hpp"

namespace solo {

namespace {

bool upper(char c) { return c >= 'A' && c <= 'Z'; }
bool digit(char c) { return c >= '0' && c <= '9'; }
bool alnum(char c) { return upper(c) || digit(c) || (c >= 'a' && c <= 'z'); }
bool word(char c) { return alnum(c) || c == '_'; }
bool dashed(char c) { return word(c) || c == '-'; }
bool blank(char c) { return c == ' ' || c == '\t'; }

template <class Fn>
size_t run(sv s, size_t at, Fn in) {
  size_t end = at;
  while (end < s.size() && in(s[end])) end++;
  return end - at;
}

constexpr size_t kNone = 0;

// Each rule looks at one position and returns how many bytes to replace from there, or 0. `keep`
// is how many of those stay in front of the marker.
struct Hit {
  size_t length = kNone;
  size_t keep = 0;
  sv rule;
  sv tail;  // written after the marker
};

Hit token_at(sv s, size_t at) {
  sv rest = s.substr(at);
  auto prefixed = [&](sv prefix, size_t least, auto in, sv rule) -> Hit {
    if (!rest.starts_with(prefix)) return {};
    size_t body = run(rest, prefix.size(), in);
    return body >= least ? Hit{prefix.size() + body, 0, rule, {}} : Hit{};
  };
  switch (s[at]) {
    case 's': return prefixed("sk-", 20, dashed, "provider_api_key");
    case 'g': {
      if (Hit hit = prefixed("github_pat_", 22, word, "github_token"); hit.length != 0) return hit;
      if (rest.size() > 4 && rest[1] == 'h' && sv("pousr").find(rest[2]) != sv::npos && rest[3] == '_') {
        size_t body = run(rest, 4, alnum);
        if (body >= 36) return {4 + body, 0, "github_token", {}};
      }
      return {};
    }
    case 'x':
      if (rest.size() > 5 && rest.starts_with("xox") && sv("abposr").find(rest[3]) != sv::npos && rest[4] == '-') {
        size_t body = run(rest, 5, [](char c) { return alnum(c) || c == '-'; });
        if (body >= 10) return {5 + body, 0, "slack_token", {}};
      }
      return {};
    case 'A': {
      auto shouting = [](char c) { return upper(c) || digit(c); };
      if (rest.starts_with("AKIA") || rest.starts_with("ASIA")) {
        if (run(rest, 4, shouting) >= 16) return {20, 0, "aws_access_key_id", {}};
      }
      if (rest.starts_with("AIza") && run(rest, 4, dashed) >= 35) return {39, 0, "google_api_key", {}};
      return {};
    }
    case 'e': {
      if (!rest.starts_with("eyJ")) return {};
      size_t a = run(rest, 3, dashed);
      size_t second = 3 + a + 1;
      if (a < 8 || !rest.substr(3 + a).starts_with(".eyJ")) return {};
      size_t b = run(rest, second + 3, dashed);
      size_t third = second + 3 + b;
      if (b < 8 || third >= rest.size() || rest[third] != '.') return {};
      size_t c = run(rest, third + 1, dashed);
      return c >= 8 ? Hit{third + 1 + c, 0, "jwt", {}} : Hit{};
    }
    default: return {};
  }
}

// Length of an identifier at `at`, or 0.
size_t name_at(sv s, size_t at) {
  return at < s.size() && word(s[at]) && !digit(s[at]) ? run(s, at, word) : 0;
}

// Length of ${NAME} or ${{ path.name }} at `at`, or 0.
size_t reference_at(sv s, size_t at) {
  bool two = s.substr(at).starts_with("${{");
  if (!two && !s.substr(at).starts_with("${")) return 0;
  size_t p = at + (two ? 3 : 2);
  if (two) p += run(s, p, blank);
  if (name_at(s, p) == 0) return 0;
  p += run(s, p, [two](char c) { return word(c) || (two && (c == '.' || c == '-')); });
  if (two) p += run(s, p, blank);
  sv close = two ? sv("}}") : sv("}");
  return s.substr(p).starts_with(close) ? p + close.size() - at : 0;
}

// Whether a word ends at `at`: brackets, then a blank or the end, or the end of a text it is in.
bool ends_at(sv s, size_t at) {
  auto closing = [](char c) { return c == ')' || c == ']' || c == '}'; };
  auto edge = [&](size_t p) { return p >= s.size() || blank(s[p]) || sv("\r\n,;").find(s[p]) != sv::npos; };
  at += run(s, at, closing);
  if (edge(at)) return true;
  return sv("\"'`").find(s[at]) != sv::npos && edge(at + 1 + run(s, at + 1, closing));
}

// Whether the value at `at` says where a secret is kept, or is a small number. A default beside the
// reference can be a real secret, so no quoted text may follow it in the same expression.
bool names_a_place(sv s, size_t at) {
  // NAME := value and NAME == value.
  size_t signs = run(s, at, [](char c) { return c == '='; });
  size_t gap = signs == 1 || signs == 2 ? run(s, at + signs, blank) : 0;
  if (gap > 0) at += signs + gap;
  if (at >= s.size()) return false;
  if (size_t digits = run(s, at, digit); digits > 0) return digits <= 4 && ends_at(s, at + digits);
  if (s[at] == '"' || s[at] == '\'') {
    size_t length = reference_at(s, at + 1);
    size_t end = at + 1 + length;
    return length > 0 && end < s.size() && s[end] == s[at] && ends_at(s, end + 1);
  }
  if (size_t length = reference_at(s, at); length > 0) return ends_at(s, at + length);
  for (sv read : {sv("process.env."), sv("import.meta.env."), sv("process.env["), sv("os.environ["), sv("ENV["),
                  sv("os.environ.get("), sv("os.getenv("), sv("os.Getenv("), sv("System.getenv("), sv("env::var("),
                  sv("std::env::var("), sv("ENV.fetch(")}) {
    if (!s.substr(at).starts_with(read)) continue;
    size_t p = at + read.size();
    char last = read.back();
    char quote = last != '.' && p < s.size() ? s[p] : '\0';
    if (last != '.' && quote != '"' && quote != '\'') return false;
    if (quote != '\0') p++;
    size_t name = name_at(s, p);
    if (name == 0) return false;
    p += name;
    if (quote != '\0') {
      if (p + 1 >= s.size() || s[p] != quote || s[p + 1] != (last == '[' ? ']' : ')')) return false;
      p += 2;
    }
    // Calls such as .trim(), then brackets, then anything but another text.
    auto mark = [&] { p += p < s.size() && (s[p] == '!' || s[p] == '?'); };
    mark();
    while (p < s.size() && s[p] == '.' && name_at(s, p + 1) > 0) {
      p += 1 + name_at(s, p + 1);
      if (s.substr(p).starts_with("()")) p += 2;
      mark();
    }
    p += run(s, p, [](char c) { return c == ')' || c == ']' || c == '}'; });
    if (p < s.size() && (blank(s[p]) || s[p] == '\r')) p += run(s, p, [](char c) { return sv("\"'`,;\n").find(c) == sv::npos; });
    return p >= s.size() || s[p] == ',' || s[p] == ';' || s[p] == '\n';
  }
  return false;
}

// NAME_TOKEN=value and NAME_TOKEN: value, with the value quoted or not.
Hit assignment_at(sv s, size_t at) {
  if (!upper(s[at])) return {};
  size_t name = run(s, at, [](char c) { return upper(c) || digit(c) || c == '_'; });
  sv text = s.substr(at, name);
  bool secret = false;
  for (sv end : {sv("API_KEY"), sv("APIKEY"), sv("SECRET"), sv("SECRET_KEY"), sv("PASSWORD"), sv("PASSWD"), sv("TOKEN"),
                 sv("PRIVATE_KEY"), sv("ACCESS_KEY")})
    secret |= text.ends_with(end) && text.size() > end.size() - 1;
  if (!secret) return {};
  size_t p = at + name;
  p += run(s, p, blank);
  if (p >= s.size() || (s[p] != '=' && s[p] != ':')) return {};
  p++;
  p += run(s, p, blank);
  if (p >= s.size() || names_a_place(s, p)) return {};
  size_t value = 0;
  if (s[p] == '"' || s[p] == '\'') {
    char quote = s[p];
    size_t end = p + 1 + run(s, p + 1, [quote](char c) { return c != quote && c != '\n'; });
    if (end < s.size() && s[end] == quote) value = end + 1 - p;
  } else {
    value = run(s, p, [](char c) { return !blank(c) && sv("\r\n\"',;&").find(c) == sv::npos; });
  }
  return value > 0 ? Hit{p - at + value, p - at, "env_assignment", {}} : Hit{};
}

// "password": "value" in JSON.
Hit json_field_at(sv s, size_t at) {
  if (s[at] != '"') return {};
  sv rest = s.substr(at + 1);
  for (sv name : {sv("password"), sv("passwd"), sv("passphrase"), sv("secret"), sv("client_secret"), sv("api_key"),
                  sv("apikey"), sv("access_token"), sv("refresh_token"), sv("auth_token"), sv("id_token"), sv("token"),
                  sv("private_key"), sv("authorization")}) {
    if (!rest.starts_with(name) || rest.size() <= name.size() || rest[name.size()] != '"') continue;
    size_t p = at + name.size() + 2;
    p += run(s, p, blank);
    if (p >= s.size() || s[p] != ':') return {};
    p++;
    p += run(s, p, blank);
    if (p >= s.size() || s[p] != '"') return {};
    size_t end = p + 1;
    while (end < s.size() && s[end] != '"' && s[end] != '\n') end += s[end] == '\\' ? 2 : 1;
    if (end >= s.size() || s[end] != '"') return {};
    if (size_t reference = reference_at(s, p + 1); reference > 0 && p + 1 + reference == end) return {};
    return {end + 1 - at, p + 1 - at, "json_secret_field", "\""};
  }
  return {};
}

Hit bearer_at(sv s, size_t at) {
  sv rest = s.substr(at);
  if (!rest.starts_with("Bearer") && !rest.starts_with("bearer") && !rest.starts_with("BEARER")) return {};
  size_t gap = run(rest, 6, blank);
  if (gap == 0) return {};
  size_t body = run(rest, 6 + gap, [](char c) { return alnum(c) || sv("._~+/-").find(c) != sv::npos; });
  if (body < 16) return {};
  body += run(rest, 6 + gap + body, [](char c) { return c == '='; });
  return {6 + gap + body, 6 + gap, "bearer_token", {}};
}

// scheme://user:password@
Hit url_at(sv s, size_t at) {
  if (!s.substr(at).starts_with("://")) return {};
  auto plain = [](char c) { return !blank(c) && sv("\r\n/:@[]").find(c) == sv::npos; };
  size_t user = run(s, at + 3, plain);
  size_t p = at + 3 + user;
  if (user == 0 || p >= s.size() || s[p] != ':') return {};
  size_t pass = run(s, p + 1, [](char c) { return !blank(c) && sv("\r\n/@[]").find(c) == sv::npos; });
  p += 1 + pass;
  if (pass == 0 || p >= s.size() || s[p] != '@') return {};
  if (reference_at(s, p - pass) == pass) return {};
  return {p + 1 - at, 3, "url_credentials", "@"};
}

constexpr sv kKeyBegin = "-----BEGIN", kKeyEnd = "PRIVATE KEY-----";

// Length of a private key's first line from `at`, or 0.
size_t key_begin(sv s, size_t at) {
  if (!s.substr(at).starts_with(kKeyBegin)) return 0;
  size_t p = at + kKeyBegin.size();
  p += run(s, p, [](char c) { return upper(c) || c == ' '; });
  // The run has swallowed "PRIVATE KEY"; step back over it.
  sv head = s.substr(at, p - at);
  if (!head.ends_with("PRIVATE KEY") || !s.substr(p).starts_with("-----")) return 0;
  return p + 5 - at;
}

void redact_line(sv s, std::string &out) {
  size_t from = 0;
  for (size_t at = 0; at < s.size();) {
    char c = s[at];
    Hit hit;
    if (c == ':') {
      hit = url_at(s, at);
    } else if (c == '"') {
      hit = json_field_at(s, at);
    } else if (alnum(c) && (at == 0 || !word(s[at - 1]))) {
      hit = token_at(s, at);
      if (hit.length == 0) hit = assignment_at(s, at);
      if (hit.length == 0) hit = bearer_at(s, at);
    }
    if (hit.length == 0) {
      at++;
      continue;
    }
    out.append(s.substr(from, at + hit.keep - from));
    out.append("[REDACTED:").append(hit.rule).append("]").append(hit.tail);
    at += hit.length;
    from = at;
  }
  out.append(s.substr(from));
}

}  // namespace

void Redactor::line(sv text, std::string &out) {
  while (!text.empty()) {
    if (in_key_) {
      size_t dash = text.find("-----END");
      size_t end = dash == sv::npos ? sv::npos : text.find(kKeyEnd, dash);
      if (end == sv::npos) {  // still inside; nothing of it is shown
        if (keep_lines_ && text.ends_with('\n')) out += '\n';
        return;
      }
      in_key_ = false;
      text.remove_prefix(end + kKeyEnd.size());
      continue;
    }
    size_t at = text.find(kKeyBegin);
    while (at != sv::npos && key_begin(text, at) == 0) at = text.find(kKeyBegin, at + 1);
    redact_line(text.substr(0, at), out);
    if (at == sv::npos) return;
    out += "[REDACTED:private_key_block]";
    in_key_ = true;
    text.remove_prefix(at + key_begin(text, at));
    if (keep_lines_ && text == "\n") {
      out += text;
      return;
    }
  }
}

void Redactor::feed(sv bytes, std::string &out) {
  while (!bytes.empty()) {
    size_t end = bytes.find('\n');
    if (end == sv::npos) {
      held_.append(bytes);
      // A line this long is data, not text somebody typed. Give out all but the end of it, which
      // is long enough to hold any of the token shapes whole.
      if (held_.size() > 65536) {
        size_t cut = held_.rfind(' ', held_.size() - 4096);
        if (cut == std::string::npos || cut == 0) cut = utf8_floor(held_, held_.size() - 4096);
        line(sv(held_).substr(0, cut), out);
        held_.erase(0, cut);
      }
      return;
    }
    sv whole = bytes.substr(0, end + 1);
    if (held_.empty()) {
      line(whole, out);
    } else {
      held_.append(whole);
      line(held_, out);
      held_.clear();
    }
    bytes.remove_prefix(end + 1);
  }
}

void Redactor::finish(std::string &out) {
  line(held_, out);
  held_.clear();
}

static std::string redact_with(Redactor redactor, sv text) {
  std::string out;
  out.reserve(text.size());
  redactor.feed(text, out);
  redactor.finish(out);
  return out;
}
std::string redact(sv text) { return redact_with(Redactor(), text); }
std::string redact_lines(sv text) { return redact_with(Redactor(true), text); }

void HeadTail::feed(sv bytes) {
  total_ += bytes.size();
  if (head_.size() < head_cap_ && tail_.empty()) {
    sv part = bytes.substr(0, head_cap_ - head_.size());
    head_.append(part);
    bytes.remove_prefix(part.size());
  }
  if (bytes.empty()) return;
  tail_.append(bytes);
  // Trimmed now and then, not on every feed, so the cost per byte stays constant.
  if (tail_.size() > tail_cap_ * 2) tail_.erase(0, tail_.size() - tail_cap_);
}

std::string HeadTail::render(sv note) const {
  sv tail = tail_;
  if (tail.size() > tail_cap_) tail.remove_prefix(tail.size() - tail_cap_);
  if (total_ == head_.size() + tail.size()) return to_utf8(cat({head_, tail}));
  sv head = sv(head_).substr(0, utf8_floor(head_, head_.size()));
  size_t line = tail.find('\n');  // start the tail on a whole line when there is one near
  if (line != sv::npos && line < 400) tail.remove_prefix(line + 1);
  return cat({to_utf8(head), "\n", note, "\n", to_utf8(tail)});
}

}  // namespace solo
