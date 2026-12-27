// JSON without a tree. A document stays the text it arrived as: a Json is a view of one value in
// it, lookups scan, and only the strings somebody asks for are decoded. A model's reply is a
// stream of small objects of which one or two members matter, so this does no allocation per
// event beyond the text that is kept.
//
// Untrusted text goes through json_parse once, which checks all of it. Views made from a checked
// document can then walk it without looking for errors again.
#pragma once

#include <concepts>

#include "base.hpp"

namespace solo {

class Json {
 public:
  Json() = default;
  explicit Json(sv checked) : raw_(checked) {}
  sv raw() const { return raw_; }
  explicit operator bool() const { return !raw_.empty(); }
  bool is_object() const { return raw_.starts_with('{'); }
  bool is_array() const { return raw_.starts_with('['); }
  bool is_string() const { return raw_.starts_with('"'); }
  bool is_null() const { return raw_.empty() || raw_ == "null"; }
  bool is_number() const { return !raw_.empty() && (raw_[0] == '-' || (raw_[0] >= '0' && raw_[0] <= '9')); }
  bool is_bool() const { return raw_ == "true" || raw_ == "false"; }

  // The member, or an empty Json. Of two with one name the first counts, and most other programs take the
  // last. So what others read too is refused before; see json_repeated.
  Json operator[](sv key) const;
  // Whether this is a string equal to `text`; decodes nothing when it has no escapes.
  bool is(sv text) const;
  std::string str(sv fallback = {}) const;  // `fallback` unless this is a string
  void append_str(std::string &out) const;  // decode onto the end of `out`
  // The characters of a string with no escapes, as a view. Empty when it has some.
  sv plain() const;
  i64 integer(i64 fallback = 0) const;
  std::optional<u64> count() const;  // a whole number that is not negative
  double number(double fallback = 0) const;
  bool boolean(bool fallback = false) const;

  // fn(Json) for each element; fn(std::string key, Json) for each member.
  template <class Fn>
  void each(Fn fn) const {
    if (!is_array()) return;
    size_t at = 1;
    Json value;
    while (next_value(at, value)) fn(value);
  }
  template <class Fn>
  void members(Fn fn) const {
    if (!is_object()) return;
    size_t at = 1;
    Json key, value;
    while (next_value(at, key) && next_value(at, value)) fn(key.str(), value);
  }

 private:
  bool next_value(size_t &at, Json &value) const;
  sv raw_;
};

// Checks that `text` is one JSON value and nothing else. At most 64 levels deep. A string in it may still
// hold bytes that are no UTF-8, or half of an escaped pair: str() and Out mend the first, str() the second.
// Whatever passes a value on as raw() mends it first.
Result<Json> json_parse(sv text);

// A name that stands twice in an object of `json`, at any depth. It is compared as it is read, so escapes make
// no difference, and with `any_case` upper and lower case make none either: some programs take those for one.
std::optional<std::string> json_repeated(Json json, bool any_case = false);

// Makes checked JSON fit for others to read: what is no character becomes U+FFFD. False when nothing was wrong.
bool json_mend(std::string &json);

// Appends `text` as a JSON string with its quotes. What is not UTF-8 in it becomes U+FFFD.
void json_quote(std::string &out, sv text);

// JSON that came from elsewhere may be spread over lines. Line ends cannot stand inside its strings,
// so blanks in their place change nothing, and it fits a file or a protocol of one record a line.
void json_one_line(std::string &json);

// Writes JSON and keeps track of the commas.
//   Out o; o.obj().kv("a", 1).key("b").arr().val("x").end().end();
class Out {
 public:
  Out() : out_(own_) {}
  explicit Out(std::string &target) : out_(target) {}
  Out(const Out &) = delete;
  Out &operator=(const Out &) = delete;

  Out &obj() { return open('{'); }
  Out &arr() { return open('['); }
  Out &end();
  Out &key(sv name);
  Out &val(sv text);
  Out &val(const char *text) { return val(sv(text)); }
  Out &val(const std::string &text) { return val(sv(text)); }
  // One template, because size_t and uint64_t are the same type on Linux and not on macOS.
  template <std::integral T>
  Out &val(T value) {
    if constexpr (std::same_as<T, bool>) return raw(value ? "true" : "false");
    if constexpr (std::is_signed_v<T>) return raw(num(static_cast<i64>(value)));
    return raw(unum(static_cast<u64>(value)));
  }
  Out &null() { return raw("null"); }
  Out &raw(sv json);  // already JSON
  // An unknown count is null, never 0.
  Out &val(std::optional<u64> value) { return value ? val(*value) : null(); }
  template <class T>
  Out &kv(sv name, const T &value) {
    return key(name).val(value);
  }
  Out &kraw(sv name, sv json) { return key(name).raw(json); }
  std::string take() { return std::move(out_); }
  const std::string &text() const { return out_; }

 private:
  Out &open(char c);
  void comma();
  std::string own_;
  std::string &out_;
  std::string closers_;
  bool first_ = true;
};

// The first '"', '\\' or control byte in [p, end), or end. NEON on ARM64, SSE2 on x86-64.
const char *json_special(const char *p, const char *end);
const char *json_special_scalar(const char *p, const char *end);

}  // namespace solo
