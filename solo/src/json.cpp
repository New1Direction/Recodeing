#include "json.hpp"

#include <algorithm>
#include <cstdlib>
#include <cstring>

#if defined(__ARM_NEON)
#include <arm_neon.h>
#elif defined(__SSE2__)
#include <emmintrin.h>
#endif

namespace solo {

const char *json_special_scalar(const char *p, const char *end) {
  while (p < end && *p != '"' && *p != '\\' && static_cast<u8>(*p) >= 0x20) p++;
  return p;
}

const char *json_special(const char *p, const char *end) {
#if defined(__ARM_NEON)
  const uint8x16_t quote = vdupq_n_u8('"'), slash = vdupq_n_u8('\\'), space = vdupq_n_u8(0x20);
  for (; end - p >= 16; p += 16) {
    uint8x16_t bytes = vld1q_u8(reinterpret_cast<const u8 *>(p));
    uint8x16_t hit = vorrq_u8(vorrq_u8(vceqq_u8(bytes, quote), vceqq_u8(bytes, slash)), vcltq_u8(bytes, space));
    // Narrowing by four leaves 4 bits per byte in a register the CPU can count zeros in.
    u64 mask = vget_lane_u64(vreinterpret_u64_u8(vshrn_n_u16(vreinterpretq_u16_u8(hit), 4)), 0);
    if (mask != 0) return p + (__builtin_ctzll(mask) >> 2);
  }
#elif defined(__SSE2__)
  const __m128i quote = _mm_set1_epi8('"'), slash = _mm_set1_epi8('\\'), last = _mm_set1_epi8(0x1F);
  for (; end - p >= 16; p += 16) {
    __m128i bytes = _mm_loadu_si128(reinterpret_cast<const __m128i *>(p));
    __m128i control = _mm_cmpeq_epi8(_mm_min_epu8(bytes, last), bytes);
    __m128i hit = _mm_or_si128(_mm_or_si128(_mm_cmpeq_epi8(bytes, quote), _mm_cmpeq_epi8(bytes, slash)), control);
    unsigned mask = static_cast<unsigned>(_mm_movemask_epi8(hit));
    if (mask != 0) return p + __builtin_ctz(mask);
  }
#endif
  return json_special_scalar(p, end);
}

// --- checking -------------------------------------------------------------------------------------

namespace {

constexpr int kMaxDepth = 64;

bool is_space(char c) { return c == ' ' || c == '\n' || c == '\r' || c == '\t'; }
bool is_digit(char c) { return c >= '0' && c <= '9'; }

int hex_value(char c) {
  if (c >= '0' && c <= '9') return c - '0';
  if (c >= 'a' && c <= 'f') return c - 'a' + 10;
  if (c >= 'A' && c <= 'F') return c - 'A' + 10;
  return -1;
}

struct Checker {
  const char *p;
  const char *end;

  void space() {
    while (p < end && is_space(*p)) p++;
  }
  bool word(sv text) {
    if (static_cast<size_t>(end - p) < text.size() || memcmp(p, text.data(), text.size()) != 0) return false;
    p += text.size();
    return true;
  }
  bool string() {
    p++;
    for (;;) {
      p = json_special(p, end);
      if (p == end || static_cast<u8>(*p) < 0x20) return false;
      if (*p++ == '"') return true;
      if (p == end) return false;
      char c = *p++;
      if (c == 'u') {
        for (int i = 0; i < 4; i++, p++) {
          if (p == end || hex_value(*p) < 0) return false;
        }
      } else if (c == 0 || strchr("\"\\/bfnrt", c) == nullptr) {
        return false;
      }
    }
  }
  bool digits() {
    if (p == end || !is_digit(*p)) return false;
    while (p < end && is_digit(*p)) p++;
    return true;
  }
  bool number() {
    if (*p == '-') p++;
    if (p == end) return false;
    if (*p == '0') {
      p++;
    } else if (!digits()) {
      return false;
    }
    if (p < end && *p == '.') {
      p++;
      if (!digits()) return false;
    }
    if (p < end && (*p == 'e' || *p == 'E')) {
      p++;
      if (p < end && (*p == '+' || *p == '-')) p++;
      if (!digits()) return false;
    }
    return true;
  }
  bool value(int depth) {
    if (p == end || depth > kMaxDepth) return false;
    switch (*p) {
      case '"': return string();
      case 't': return word("true");
      case 'f': return word("false");
      case 'n': return word("null");
      case '{':
      case '[': return container(depth, *p == '{');
      default: return (*p == '-' || is_digit(*p)) && number();
    }
  }
  bool container(int depth, bool object) {
    const char close = object ? '}' : ']';
    p++;
    space();
    if (p < end && *p == close) return p++, true;
    for (;;) {
      if (object) {
        if (p == end || *p != '"' || !string()) return false;
        space();
        if (p == end || *p++ != ':') return false;
        space();
      }
      if (!value(depth + 1)) return false;
      space();
      if (p == end) return false;
      char c = *p++;
      if (c == close) return true;
      if (c != ',') return false;
      space();
    }
  }
};

// Moves past one value of a checked document.
size_t skip(sv s, size_t at) {
  if (at >= s.size()) return s.size();
  const char *base = s.data(), *end = base + s.size(), *p = base + at;
  auto past_string = [&] {
    p++;
    while (p < end) {
      p = json_special(p, end);
      if (p >= end) break;
      if (*p == '"') {
        p++;
        break;
      }
      p += *p == '\\' ? 2 : 1;
    }
    if (p > end) p = end;
  };
  if (*p == '"') {
    past_string();
  } else if (*p == '{' || *p == '[') {
    int depth = 0;
    while (p < end) {
      if (*p == '"') {
        past_string();
        continue;
      }
      if (*p == '{' || *p == '[') depth++;
      if ((*p == '}' || *p == ']') && --depth == 0) {
        p++;
        break;
      }
      p++;
    }
  } else {
    while (p < end && *p != ',' && *p != '}' && *p != ']' && !is_space(*p)) p++;
  }
  return static_cast<size_t>(p - base);
}

void put_utf8(std::string &out, u32 c) {
  if (c < 0x80) {
    out += static_cast<char>(c);
  } else if (c < 0x800) {
    out += static_cast<char>(0xC0 | c >> 6);
    out += static_cast<char>(0x80 | (c & 63));
  } else if (c < 0x10000) {
    out += static_cast<char>(0xE0 | c >> 12);
    out += static_cast<char>(0x80 | (c >> 6 & 63));
    out += static_cast<char>(0x80 | (c & 63));
  } else {
    out += static_cast<char>(0xF0 | c >> 18);
    out += static_cast<char>(0x80 | (c >> 12 & 63));
    out += static_cast<char>(0x80 | (c >> 6 & 63));
    out += static_cast<char>(0x80 | (c & 63));
  }
}

bool hex4(sv s, size_t at, u32 &out) {
  if (at + 4 > s.size()) return false;
  out = 0;
  for (size_t i = 0; i < 4; i++) {
    int digit = hex_value(s[at + i]);
    if (digit < 0) return false;
    out = out << 4 | static_cast<u32>(digit);
  }
  return true;
}

}  // namespace

Result<Json> json_parse(sv text) {
  Checker checker{text.data(), text.data() + text.size()};
  checker.space();
  const char *from = checker.p;
  bool good = checker.value(0);
  const char *to = checker.p;
  checker.space();
  if (!good || checker.p != checker.end)
    return fail("bad_json", {"not valid JSON at byte ", unum(static_cast<u64>(checker.p - text.data()))});
  return Json(sv(from, static_cast<size_t>(to - from)));
}

std::optional<std::string> json_repeated(Json json, bool any_case) {
  std::optional<std::string> found;
  std::vector<std::string> names;
  auto look = [&](Json value) {
    if (!found && (value.is_object() || value.is_array())) found = json_repeated(value, any_case);
  };
  json.each(look);
  json.members([&](std::string name, Json value) {
    look(value);
    names.push_back(any_case ? lower(name) : std::move(name));
  });
  if (found) return found;
  std::sort(names.begin(), names.end());
  auto twice = std::adjacent_find(names.begin(), names.end());
  if (twice != names.end()) found = std::move(*twice);
  return found;
}

bool json_mend(std::string &json) {
  bool mended = !is_utf8(json);
  if (mended) json = to_utf8(json);
  for (size_t at = json.find('\\'); at != std::string::npos; at = json.find('\\', at)) {
    u32 unit = 0, low = 0;
    if (at + 1 >= json.size() || json[at + 1] != 'u' || !hex4(json, at + 2, unit)) {
      at += 2;
      continue;
    }
    bool pair = unit >= 0xD800 && unit < 0xDC00 && sv(json).substr(at + 6, 2) == "\\u" && hex4(json, at + 8, low) && low >= 0xDC00 && low < 0xE000;
    if (!pair && unit >= 0xD800 && unit < 0xE000) {
      json.replace(at + 2, 4, "fffd");
      mended = true;
    }
    at += pair ? 12 : 6;
  }
  return mended;
}

// --- reading --------------------------------------------------------------------------------------

bool Json::next_value(size_t &at, Json &value) const {
  while (at < raw_.size() && (is_space(raw_[at]) || raw_[at] == ',' || raw_[at] == ':')) at++;
  if (at >= raw_.size() || raw_[at] == '}' || raw_[at] == ']') return false;
  size_t next = skip(raw_, at);
  value = Json(raw_.substr(at, next - at));
  at = next;
  return true;
}

Json Json::operator[](sv key) const {
  if (!is_object()) return {};
  size_t at = 1;
  Json name, value;
  while (next_value(at, name) && next_value(at, value)) {
    if (name.is(key)) return value;
  }
  return {};
}

sv Json::plain() const {
  if (!is_string() || raw_.size() < 2) return {};
  sv body = raw_.substr(1, raw_.size() - 2);
  return memchr(body.data(), '\\', body.size()) == nullptr ? body : sv{};
}

bool Json::is(sv text) const {
  if (!is_string() || raw_.size() < 2) return false;
  sv body = raw_.substr(1, raw_.size() - 2);
  if (body == text) return memchr(body.data(), '\\', body.size()) == nullptr;
  if (body.size() < text.size() || memchr(body.data(), '\\', body.size()) == nullptr) return false;
  return str() == text;
}

void Json::append_str(std::string &out) const {
  if (!is_string() || raw_.size() < 2) return;
  sv s = raw_.substr(1, raw_.size() - 2);
  out.reserve(out.size() + s.size());
  for (size_t i = 0; i < s.size();) {
    size_t slash = s.find('\\', i);
    out.append(s.substr(i, slash == sv::npos ? sv::npos : slash - i));
    if (slash == sv::npos || slash + 1 >= s.size()) return;
    i = slash + 2;
    switch (s[slash + 1]) {
      case 'n': out += '\n'; break;
      case 't': out += '\t'; break;
      case 'r': out += '\r'; break;
      case 'b': out += '\b'; break;
      case 'f': out += '\f'; break;
      case 'u': {
        u32 unit = 0, low = 0;
        if (!hex4(s, i, unit)) return;
        i += 4;
        if (unit >= 0xD800 && unit < 0xDC00 && s.substr(i, 2) == "\\u" && hex4(s, i + 2, low) && low >= 0xDC00 &&
            low < 0xE000) {
          unit = 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
          i += 6;
        } else if (unit >= 0xD800 && unit < 0xE000) {
          unit = 0xFFFD;  // half a pair is no character
        }
        put_utf8(out, unit);
        break;
      }
      default: out += s[slash + 1];
    }
  }
}

std::string Json::str(sv fallback) const {
  std::string out;
  if (!is_string()) return std::string(fallback);
  append_str(out);
  return out;
}

double Json::number(double fallback) const {
  if (!is_number()) return fallback;
  return strtod(std::string(raw_).c_str(), nullptr);
}

i64 Json::integer(i64 fallback) const {
  if (!is_number()) return fallback;
  u64 magnitude = 0;
  bool negative = raw_[0] == '-';
  if (!parse_u64(raw_.substr(negative ? 1 : 0), magnitude) || magnitude > INT64_MAX) return fallback;
  return negative ? -static_cast<i64>(magnitude) : static_cast<i64>(magnitude);
}

std::optional<u64> Json::count() const {
  u64 value = 0;
  if (!parse_u64(raw_, value)) return std::nullopt;
  return value;
}

bool Json::boolean(bool fallback) const { return raw_ == "true" ? true : raw_ == "false" ? false : fallback; }

// --- writing --------------------------------------------------------------------------------------

void json_quote(std::string &out, sv text) {
  static constexpr char hex[] = "0123456789abcdef";
  if (!is_utf8(text)) return json_quote(out, to_utf8(text));
  out.reserve(out.size() + text.size() + 2);
  out += '"';
  const char *p = text.data(), *end = p + text.size();
  while (p < end) {
    const char *stop = json_special(p, end);
    out.append(p, static_cast<size_t>(stop - p));
    if (stop == end) break;
    char c = *stop;
    p = stop + 1;
    switch (c) {
      case '"': out += "\\\""; break;
      case '\\': out += "\\\\"; break;
      case '\n': out += "\\n"; break;
      case '\t': out += "\\t"; break;
      case '\r': out += "\\r"; break;
      default:
        out += "\\u00";
        out += hex[static_cast<u8>(c) >> 4];
        out += hex[static_cast<u8>(c) & 15];
    }
  }
  out += '"';
}

void json_one_line(std::string &json) {
  for (char &c : json) {
    if (c == '\n' || c == '\r') c = ' ';
  }
}

void Out::comma() {
  if (!first_) out_ += ',';
  first_ = false;
}
Out &Out::open(char c) {
  comma();
  out_ += c;
  closers_ += c == '{' ? '}' : ']';
  first_ = true;
  return *this;
}
Out &Out::end() {
  out_ += closers_.back();
  closers_.pop_back();
  first_ = false;
  return *this;
}
Out &Out::key(sv name) {
  comma();
  json_quote(out_, name);
  out_ += ':';
  first_ = true;
  return *this;
}
Out &Out::val(sv text) {
  comma();
  json_quote(out_, text);
  return *this;
}
Out &Out::raw(sv json) {
  comma();
  out_.append(json);
  return *this;
}

}  // namespace solo
