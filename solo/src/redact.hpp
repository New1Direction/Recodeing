// Takes recognised credentials out of text before it is stored, hashed or sent to a model. The
// shapes and rule names are those of recode-redact@v1 (crates/recode-tape/src/redact.rs), written as
// a scanner instead of regexes; crates/recode-tape/tests/recode-redact-v1.json is checked against
// both. A value that only says where a secret is kept, such as ${NAME}, and a number of up to four
// digits are left alone. It recognises shapes, not secrets: a password that looks like a word passes.
#pragma once

#include "base.hpp"

namespace solo {

std::string redact(sv text);
// The same with every line still a line of its own, also those of a private key, so that numbers of
// lines stay true.
std::string redact_lines(sv text);

// Redacts a stream in pieces. A secret cut in half by the end of a chunk is not recognisable, so
// an unfinished line waits for the rest of it, and a private key waits for its end.
class Redactor {
 public:
  explicit Redactor(bool keep_lines = false) : keep_lines_(keep_lines) {}
  // Appends what is safe to show to `out`.
  void feed(sv bytes, std::string &out);
  void finish(std::string &out);

 private:
  void line(sv text, std::string &out);
  std::string held_;
  bool in_key_ = false;
  bool keep_lines_;
};

// Keeps the first and last bytes of a stream that may be any length.
class HeadTail {
 public:
  HeadTail(size_t head, size_t tail) : head_cap_(head), tail_cap_(tail) {}
  void feed(sv bytes);
  u64 total() const { return total_; }
  bool cut() const { return total_ > head_.size() + (tail_.size() < tail_cap_ ? tail_.size() : tail_cap_); }
  std::string render(sv note) const;  // `note` goes where the middle was

 private:
  size_t head_cap_, tail_cap_;
  std::string head_, tail_;
  u64 total_ = 0;
};

}  // namespace solo
