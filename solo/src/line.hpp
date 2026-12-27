// How harm.cpp reads a command line: roughly as the shell would, following quotes, variables, groups,
// pipes and here-documents, and noting what cannot be known. line.cpp takes the text apart, harm.cpp
// says what each command would do.
#pragma once

#include <algorithm>
#include <map>

#include "base.hpp"

namespace solo::line {

// What the shell still acts on once the quotes are gone stands in a word as one of these; a quoted
// `*` is only a `*`. kUnknown is a piece of text that cannot be known from the line.
enum : char { kStar = 1, kAny, kSet, kOpen, kComma, kClose, kUnknown };
constexpr sv kLive = "*?[{,}";
constexpr int kMostDepth = 8;
constexpr size_t kMostWord = 1u << 16;
constexpr u64 kMostWork = 1u << 26, kPathWork = 2048;  // in characters read; a path is looked up on disk

using Words = std::vector<std::string>;

// With the marks turned back into the characters they stand for.
std::string plain(std::string word);
// The escapes of $'..', echo -e and printf.
std::string unescape(sv text);
// Adds the word, its `{a,b}` lists written out.
void expand(Words &into, std::string word);
bool is_name(sv text);
bool digits(sv text);
// Whether `list`, words between blanks, has this one.
bool one_of(sv word, sv list);
// Whether the program at `at` and what follows it send commits, mail, a pull request or a release to
// others: git push under all its names, hg push, jj git push, gh. A dry run counts.
bool publishes(const Words &words, size_t at);

class Reader {
 public:
  explicit Reader(const std::string &root) : root_(root), home_(env("HOME")) {}
  struct Shell {
    std::string cwd;  // empty: not known
    std::map<std::string, std::string, std::less<>> vars;
  };
  // Goes through the commands of `text`; `input` is what the first reads. Returns what they print,
  // as far as that is known.
  std::string read(sv text, Shell &shell, int depth, std::string input = {});
  std::optional<Error> found;

 private:
  struct Target {
    enum class Kind : u8 { unknown, exact, all_in, some_in } kind = Kind::unknown;
    std::string path;  // the file, or the folder that a pattern is in
  };
  using Kind = Target::Kind;
  struct Group {
    std::optional<Shell> before;  // of a subshell
    size_t said;
  };

  void harm(sv code, std::initializer_list<sv> why) {
    if (!found) found = fail(code, why);
  }
  void tangled() { harm("catastrophic_command", {"the line is too tangled to tell what it would do"}); }
  bool busy(size_t work) {
    work_ += work;
    if (work_ > kMostWork) tangled();
    return found.has_value();
  }
  size_t find_from(sv s, char c, size_t i) {
    size_t at = s.find(c, i);
    (void)busy(std::min(at, s.size()) - i);
    return at;
  }
  size_t close(sv s, size_t i, bool in_quotes = false, int deep = 0);
  static std::string mark(sv s, size_t &i, bool &quoted);
  static size_t document(sv s, size_t at, sv mark, bool tabs, std::string *body);
  std::string word(sv s, size_t &i, Shell &shell, int depth, bool &split);
  std::string dollar(sv s, size_t &i, Shell &shell, int depth, bool in_quotes, bool &simple);
  std::string inner(sv text, const Shell &shell, int depth, std::string input = {}) {
    Shell own = copy(shell);
    return read(text, own, depth + 1, std::move(input));
  }
  Shell copy(const Shell &shell) {
    size_t size = 1;
    for (const auto &[name, value] : shell.vars) size += name.size() + value.size();
    return busy(size) ? Shell{} : shell;
  }
  void expansions(sv text, Shell &shell, int depth);
  std::string variable(sv name, const Shell &shell) const;

  std::string run(const Words &given, Shell &shell, const std::string &input, const std::string &files, int depth);
  std::string run_shell(const Words &args, const Shell &shell, const std::string &input, const std::string &files, int depth);
  void run_git(const Words &words, size_t at, const Shell &shell, int depth);
  void run_find(const Words &args, Shell &shell, int depth);
  void downloads(const Words &args, bool curl, const Shell &shell);
  void puts(sv name, const Words &args, Words names, const Shell &shell);

  static std::string absolute(sv path, const Shell &shell);
  Target target(const std::string &word, const Shell &shell);
  std::string grave(const Target &target) const;
  void deletes(const Words &names, const Shell &shell);
  void writes(const std::string &name, const Shell &shell, bool contents = true) { writes(target(name, shell), contents); }
  void writes(const Target &to, bool contents);

  const std::string &root_;
  std::string home_;
  u64 work_ = 0;
};

}  // namespace solo::line
