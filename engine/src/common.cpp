// Shared helpers for the engine: buffers, status strings, UTF-8, JSON strings, cancellation.
#include "rce_internal.hpp"

#include <atomic>
#include <cstdlib>
#include <cstring>

struct rce_cancel {
  std::atomic<bool> flag{false};
};

namespace rce {

rce_status to_buf(std::string_view text, rce_buf* out) noexcept {
  auto* ptr = static_cast<uint8_t*>(std::malloc(text.size() + 1));
  if (ptr == nullptr) {
    out->ptr = nullptr;
    out->len = 0;
    out->cap = 0;
    return RCE_E_NOMEM;
  }
  if (!text.empty()) std::memcpy(ptr, text.data(), text.size());
  ptr[text.size()] = 0;
  out->ptr = ptr;
  out->len = text.size();
  out->cap = text.size() + 1;
  return RCE_OK;
}

void set_err(rce_buf* err, std::string_view message) noexcept {
  if (err == nullptr) return;
  std::free(err->ptr);
  (void)to_buf(message, err);
}

Decoded utf8_decode(const uint8_t* p, const uint8_t* end) noexcept {
  const Decoded bad{0xFFFD, 1, false};
  if (p >= end) return bad;
  const uint8_t b0 = p[0];
  if (b0 < 0x80) return {b0, 1, true};
  int need = 0;
  char32_t cp = 0;
  char32_t min = 0;
  if ((b0 & 0xE0) == 0xC0) {
    need = 1;
    cp = b0 & 0x1F;
    min = 0x80;
  } else if ((b0 & 0xF0) == 0xE0) {
    need = 2;
    cp = b0 & 0x0F;
    min = 0x800;
  } else if ((b0 & 0xF8) == 0xF0) {
    need = 3;
    cp = b0 & 0x07;
    min = 0x10000;
  } else {
    return bad;
  }
  if (end - p <= need) return bad;
  for (int i = 1; i <= need; i++) {
    if ((p[i] & 0xC0) != 0x80) return bad;
    cp = (cp << 6) | (p[i] & 0x3F);
  }
  if (cp < min || cp > 0x10FFFF || (cp >= 0xD800 && cp <= 0xDFFF)) return bad;
  return {cp, static_cast<uint8_t>(need + 1), true};
}

void utf8_append(std::string& out, char32_t cp) {
  if (cp < 0x80) {
    out.push_back(static_cast<char>(cp));
  } else if (cp < 0x800) {
    out.push_back(static_cast<char>(0xC0 | (cp >> 6)));
    out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
  } else if (cp < 0x10000) {
    out.push_back(static_cast<char>(0xE0 | (cp >> 12)));
    out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
    out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
  } else {
    out.push_back(static_cast<char>(0xF0 | (cp >> 18)));
    out.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3F)));
    out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
    out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
  }
}

void json_append_string(std::string& out, std::string_view bytes, bool* lossy) {
  static const char hex[] = "0123456789abcdef";
  out.push_back('"');
  const auto* p = reinterpret_cast<const uint8_t*>(bytes.data());
  const auto* end = p + bytes.size();
  while (p < end) {
    const uint8_t b = *p;
    if (b < 0x80) {
      switch (b) {
        case '"': out += "\\\""; break;
        case '\\': out += "\\\\"; break;
        case '\n': out += "\\n"; break;
        case '\r': out += "\\r"; break;
        case '\t': out += "\\t"; break;
        default:
          if (b < 0x20 || b == 0x7F) {
            out += "\\u00";
            out.push_back(hex[b >> 4]);
            out.push_back(hex[b & 0xF]);
          } else {
            out.push_back(static_cast<char>(b));
          }
      }
      p++;
      continue;
    }
    const Decoded d = utf8_decode(p, end);
    if (d.valid) {
      out.append(reinterpret_cast<const char*>(p), d.len);
    } else {
      out += "\xEF\xBF\xBD";
      if (lossy != nullptr) *lossy = true;
    }
    p += d.len;
  }
  out.push_back('"');
}

bool is_cancelled(const rce_cancel* cancel) noexcept {
  return cancel != nullptr && cancel->flag.load(std::memory_order_relaxed);
}

}  // namespace rce

extern "C" {

uint32_t rce_abi_version(void) { return RCE_ABI_VERSION; }

const char* rce_status_str(rce_status status) {
  switch (status) {
    case RCE_OK: return "ok";
    case RCE_E_INVAL: return "invalid argument";
    case RCE_E_NOMEM: return "out of memory";
    case RCE_E_IO: return "could not read";
    case RCE_E_REGEX: return "invalid or unsupported pattern";
    case RCE_E_LIMIT: return "limit exceeded";
    case RCE_E_CONFLICT: return "patch did not apply";
    case RCE_E_CANCELLED: return "cancelled";
    case RCE_E_INTERNAL: return "internal error";
    default: return "unknown status";
  }
}

void rce_buf_free(rce_buf* buf) {
  if (buf == nullptr) return;
  std::free(buf->ptr);
  buf->ptr = nullptr;
  buf->len = 0;
  buf->cap = 0;
}

rce_cancel* rce_cancel_new(void) { return new (std::nothrow) rce_cancel(); }

void rce_cancel_trigger(rce_cancel* cancel) {
  if (cancel != nullptr) cancel->flag.store(true, std::memory_order_relaxed);
}

void rce_cancel_free(rce_cancel* cancel) { delete cancel; }

}  // extern "C"
