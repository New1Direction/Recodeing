// Takes recognised credentials out of text before it is stored, hashed or sent to a model. The
// shapes and rule names are those of recode-redact@v1 (crates/recode-tape/src/redact.rs), written as
// a scanner instead of regexes; crates/recode-tape/tests/recode-redact-v1.json is checked against
// both. A value that only says where a secret is kept, such as ${NAME}, and a number of up to four
// digits are left alone. It recognises shapes, not secrets: a password that looks like a word passes.
#pragma once

#include "json.hpp"

namespace solo {

std::string redact(sv text);
// The same with every line still a line of its own, also those of a private key, so that numbers of
// lines stay true.
std::string redact_lines(sv text);
// The rules that find something in a string of `value`, at any depth, each once. For what cannot be
// changed, such as the input of a tool call. Empty = clean.
std::vector<sv> secrets_in(Json value);

// Redacts a stream in pieces. A secret cut in half by the end of a chunk is not recognisable, so
// an unfinished line waits for the rest of it, and a private key waits for its end.
class Redactor {
 public:
  // `at_once` is for text that somebody watches while it is written: of an unfinished line only the
  // end waits in which a secret may have begun, mostly a part of one word. What comes out is the same.
  explicit Redactor(bool keep_lines = false, bool at_once = false) : keep_lines_(keep_lines), at_once_(at_once) {}
  // Appends what is safe to show to `out`.
  void feed(sv bytes, std::string &out);
  void finish(std::string &out);
  // The rules that took something out so far, each once.
  const std::vector<sv> &found() const { return found_; }

 private:
  // Returns how much of `text` is dealt with: all of it, unless more of the line is to come (`open`).
  size_t part(sv text, bool open, std::string &out);
  std::string held_;
  bool in_key_ = false;
  char before_ = '\n';  // the character in front of held_
  size_t look_from_ = 0;  // how long held_ must be before another look at it is worth the time
  std::vector<sv> found_;
  bool keep_lines_, at_once_;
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
