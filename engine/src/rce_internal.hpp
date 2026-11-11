// Shared helpers for the engine. Not part of the public ABI.
#pragma once

#include "recode_engine.h"

#include <cstdint>
#include <exception>
#include <new>
#include <string>
#include <string_view>

namespace rce {

// Copy `text` into a malloc'd rce_buf (NUL-terminated at ptr[len]). `out` must be non-null.
rce_status to_buf(std::string_view text, rce_buf* out) noexcept;

// Store a message in `err` if it is non-null. Never throws.
void set_err(rce_buf* err, std::string_view message) noexcept;

// Run `body` (which returns rce_status), turning any exception into a status code. Every exported
// function wraps its work in this so that no C++ exception reaches a Rust frame.
template <class Body>
rce_status guard(rce_buf* err, Body&& body) noexcept {
  try {
    return body();
  } catch (const std::bad_alloc&) {
    set_err(err, "out of memory");
    return RCE_E_NOMEM;
  } catch (const std::exception& e) {
    set_err(err, e.what());
    return RCE_E_INTERNAL;
  } catch (...) {
    set_err(err, "unknown internal error");
    return RCE_E_INTERNAL;
  }
}

// One decoded UTF-8 character. `len` is always at least 1. An invalid or truncated sequence
// decodes as valid == false, cp == 0xFFFD, len == 1.
struct Decoded {
  char32_t cp;
  uint8_t len;
  bool valid;
};
Decoded utf8_decode(const uint8_t* p, const uint8_t* end) noexcept;

// Append `cp` to `out` as UTF-8.
void utf8_append(std::string& out, char32_t cp);

// Append `bytes` to `out` as a quoted JSON string. Invalid UTF-8 is replaced with U+FFFD and
// `*lossy` (if non-null) is set to true. Control characters are escaped.
void json_append_string(std::string& out, std::string_view bytes, bool* lossy = nullptr);

// Has `cancel` been triggered? A null pointer is never cancelled.
bool is_cancelled(const rce_cancel* cancel) noexcept;

}  // namespace rce
