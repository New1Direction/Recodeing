#include "line.hpp"

namespace solo::line {

std::string plain(std::string word) {
  for (char &c : word)
    if (c >= kStar && c <= kClose) c = kLive[static_cast<size_t>(c - 1)];
  return word;
}
static char literal(char c) { return c >= kStar && c <= kUnknown ? static_cast<char>(kUnknown) : c; }
static bool name_char(char c, bool first) { return c == '_' || (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (!first && c >= '0' && c <= '9'); }
bool is_name(sv text) {
  for (size_t i = 0; i < text.size(); i++)
    if (!name_char(text[i], i == 0)) return false;
  return !text.empty();
}
bool digits(sv text) { return !text.empty() && text.find_first_not_of("0123456789") == sv::npos; }
bool one_of(sv word, sv list) {
  if (word.empty()) return false;
  for (size_t at = 0; (at = list.find(word, at)) != sv::npos; at += word.size()) {
    size_t end = at + word.size();
    if ((at == 0 || list[at - 1] == ' ') && (end == list.size() || list[end] == ' ')) return true;
  }
  return false;
}

std::string unescape(sv text) {
  std::string out;
  for (size_t i = 0; i < text.size(); i++) {
    if (text[i] != '\\' || i + 1 == text.size()) {
      out += text[i];
      continue;
    }
    char c = text[++i];
    if (size_t at = sv("ntrabfve").find(c); at != sv::npos) {
      out += "\n\t\r\a\b\f\v\x1b"[at];
    } else if (c == 'x' || (c >= '0' && c <= '7')) {
      int base = c == 'x' ? 16 : 8, value = 0;
      size_t at = c == 'x' ? i + 1 : i;
      for (int n = 0; n < (c == 'x' ? 2 : 4) && at < text.size(); n++, at++) {
        size_t digit = sv("0123456789abcdef").find(lower(text.substr(at, 1)));
        if (digit >= static_cast<size_t>(base)) break;
        value = value * base + static_cast<int>(digit);
      }
      out += literal(static_cast<char>(value));
      i = at - 1;
    } else {
      if (c != '\\' && c != '\'' && c != '"') out += '\\';
      out += c;
    }
  }
  return out;
}

void expand(Words &into, std::string word) {
  Words todo{std::move(word)};
  for (int budget = 256; !todo.empty();) {
    std::string one = std::move(todo.back());
    todo.pop_back();
    size_t open = one.find(static_cast<char>(kOpen)), shut = open;
    std::vector<size_t> commas;
    for (int deep = 0; shut < one.size(); shut++) {
      if (one[shut] == kOpen) deep++;
      if (one[shut] == kComma && deep == 1) commas.push_back(shut);
      if (one[shut] == kClose && --deep == 0) break;
    }
    if (open == std::string::npos || --budget < 0) {
      into.push_back(std::move(one));
    } else if (shut >= one.size() || commas.empty()) {
      one[open] = '{';
      todo.push_back(std::move(one));
    } else {
      commas.push_back(shut);
      for (size_t n = commas.size(); n-- > 0;) {
        size_t from = n == 0 ? open : commas[n - 1];
        todo.push_back(cat({sv(one).substr(0, open), sv(one).substr(from + 1, commas[n] - from - 1), sv(one).substr(shut + 1)}));
      }
    }
  }
}

// The end marker of a here-document, as written: nothing in it is expanded.
std::string Reader::mark(sv s, size_t &i, bool &quoted) {
  std::string out;
  for (char quote = 0; i < s.size(); i++) {
    char c = s[i];
    if (quote != 0) {
      if (c == quote) quote = 0;
      else out += c;
    } else if (c == '\'' || c == '"') {
      quote = c;
      quoted = true;
    } else if (c == '\\' && i + 1 < s.size()) {
      out += s[++i];
      quoted = true;
    } else if (c == '$' && i + 1 < s.size() && s[i + 1] == '(') {
      size_t end = std::min(s.find(')', i), s.size() - 1);
      out += s.substr(i, end - i + 1);
      i = end;
    } else if (sv(" \t\n;&|<>()").find(c) != sv::npos) {
      break;
    } else {
      out += c;
    }
  }
  return out;
}

// Reads a here-document that begins at `at`; returns where the line after it begins.
size_t Reader::document(sv s, size_t at, sv mark, bool tabs, std::string *body) {
  while (at < s.size()) {
    size_t end = std::min(s.find('\n', at), s.size());
    sv line = s.substr(at, end - at);
    at = std::min(end + 1, s.size());
    if (tabs) line.remove_prefix(std::min(line.find_first_not_of('\t'), line.size()));
    if (line == mark) break;
    if (body != nullptr) *body += cat({line, "\n"});
  }
  return at;
}

// Where the bracket at `i` is closed, or the end of the text.
size_t Reader::close(sv s, size_t i, bool in_quotes, int deep) {
  if (found) return s.size();
  const size_t from = i;
  const char open = s[i], shut = open == '(' ? ')' : '}';
  int level = 0;
  char quote = 0;
  std::vector<std::pair<std::string, bool>> documents;
  for (; i < s.size(); i++) {
    char c = s[i];
    if (c == '\\' && quote != '\'') {
      i++;
    } else if (quote == '"' && c == '$' && i + 1 < s.size() && s[i + 1] == '(' && deep < kMostDepth) {
      i = close(s, i + 1, false, deep + 1);
    } else if (quote != 0) {
      if (c == quote) quote = 0;
    } else if (c == '"' || c == '`' || (c == '\'' && !in_quotes)) {
      quote = c;
    } else if (open == '(' && s.substr(i).starts_with("<<") && !s.substr(i).starts_with("<<<")) {
      i += 2;
      bool tabs = i < s.size() && s[i] == '-', quoted = false;
      i = std::min(s.find_first_not_of(" \t", i + (tabs ? 1 : 0)), s.size());
      documents.emplace_back(mark(s, i, quoted), tabs);
      i--;
    } else if (c == '\n' && !documents.empty()) {
      for (const auto &[end, tabs] : documents) i = document(s, i + 1, end, tabs, nullptr) - 1;
      documents.clear();
    } else if (c == open) {
      level++;
    } else if (c == shut && --level == 0) {
      break;
    }
  }
  i = std::min(i, s.size());
  return busy(i - from) ? s.size() : i;
}

std::string Reader::variable(sv name, const Shell &shell) const {
  if (auto at = shell.vars.find(name); at != shell.vars.end()) return at->second;
  std::string value = name == "HOME" ? home_ : name == "PWD" ? shell.cwd : name == "TMPDIR" ? env("TMPDIR") : std::string();
  return value.empty() ? std::string(1, kUnknown) : value;
}

// What the `$` at `i` stands for. `simple`: it is a variable and nothing else.
std::string Reader::dollar(sv s, size_t &i, Shell &shell, int depth, bool in_quotes, bool &simple) {
  const std::string unknown(1, kUnknown);
  char next = i + 1 < s.size() ? s[i + 1] : 0;
  size_t from = i + 2;
  if (next == '(') {
    size_t end = close(s, i + 1);
    i = std::min(end + 1, s.size());
    std::string said = inner(s.substr(from, end - from), shell, depth);
    while (said.ends_with('\n')) said.pop_back();
    return said.empty() ? unknown : said;
  }
  if (next == '{' || next == '[') {
    size_t end = next == '{' ? close(s, i + 1, in_quotes) : std::min(find_from(s, ']', i), s.size());
    // Never closed: what follows is read as if it stood alone, so that nothing in it is missed.
    i = end < s.size() ? end + 1 : from;
    if (end >= s.size()) return unknown;
    sv held = s.substr(from, end - from);
    simple = is_name(held);
    if (simple) return variable(held, shell);
    expansions(held, shell, depth);
    return unknown;
  }
  size_t end = i + 1;
  while (end < s.size() && name_char(s[end], end == i + 1)) end++;
  simple = end > i + 1;
  if (simple) {
    sv name = s.substr(i + 1, end - i - 1);
    i = end;
    return variable(name, shell);
  }
  bool special = next != 0 && sv("0123456789@*#?!$-").find(next) != sv::npos;
  i += special ? 2 : 1;
  return special ? unknown : "$";
}

// Runs through text of which only the substitutions are run: a here-document, arithmetic.
void Reader::expansions(sv text, Shell &shell, int depth) {
  bool simple = false;
  for (size_t i = 0; i < text.size() && !busy(1);) {
    if (text[i] == '$') {
      (void)dollar(text, i, shell, depth, true, simple);
    } else if (text[i] == '`') {
      (void)word(text, i, shell, depth, simple);
    } else {
      i += text[i] == '\\' ? 2 : 1;
    }
  }
}

// One word, its quotes removed and what is known written out. `split`: it is nothing but a variable,
// which the shell splits at its blanks.
std::string Reader::word(sv s, size_t &i, Shell &shell, int depth, bool &split) {
  std::string out;
  const size_t from = i;
  size_t variable_end = 0, written_out = 0;
  bool quoted = false;
  // `a=$a$a`, repeated, doubles each time. A word that is too long because of what it writes out is
  // refused, not taken for unknown.
  auto put = [&](const std::string &value) {
    out += value;
    written_out += value.size();
    if (written_out > kMostWord || (out.size() > kMostWord && written_out > kMostWord / 2)) tangled();
  };
  auto at = [&](size_t n) { return n < s.size() ? s[n] : '\0'; };
  while (i < s.size()) {
    if (busy(out.size() > kMostWord ? out.size() : 0)) {
      i = s.size();
      return out;
    }
    if (out.size() > kMostWord) out.assign(1, kUnknown);
    char c = s[i];
    if (c == '"') {
      quoted = !quoted;
      i++;
      continue;
    }
    if (!quoted) {
      if (sv(" \t\n;&|()<>").find(c) != sv::npos) break;
      bool escapes = c == '$' && at(i + 1) == '\'';
      if (c == '\'' || escapes) {
        size_t begin = i + (escapes ? 2 : 1), end = begin;
        while (end < s.size() && s[end] != '\'') end += escapes && s[end] == '\\' ? 2 : 1;
        end = std::min(end, s.size());
        std::string held(s.substr(std::min(begin, end), end - std::min(begin, end)));
        for (char each : escapes ? unescape(held) : held) out += literal(each);
        i = std::min(end + 1, s.size());
        continue;
      }
      if (c == '$' && at(i + 1) == '"') {
        i++;
        continue;
      }
      if (c == '~' && (out.empty() || out.ends_with('=') || out.back() == kOpen || out.back() == kComma) && sv("/ \t\n;&|()<>,}\0", 15).find(at(i + 1)) != sv::npos) {
        out += home_.empty() ? std::string(1, kUnknown) : home_;
        i++;
        continue;
      }
      // `a[1<<2]=5` sets one element; the brackets hold arithmetic.
      if (size_t end = c == '[' && is_name(out) ? find_from(s, ']', i) : sv::npos; end != sv::npos && (at(end + 1) == '=' || at(end + 1) == '+')) {
        expansions(s.substr(i, end - i), shell, depth);
        out += kUnknown;
        i = end + 1;
        continue;
      }
      if (size_t live = kLive.find(c); live != sv::npos) {
        out += static_cast<char>(live + 1);
        i++;
        continue;
      }
    }
    if (c == '\\') {
      char next = at(i + 1);
      i = std::min(i + 2, s.size());
      if (next == '\n' || next == '\0') continue;
      if (quoted && sv("$`\"\\").find(next) == sv::npos) out += '\\';
      out += literal(next);
    } else if (c == '$') {
      bool simple = false, first = i == from;
      put(dollar(s, i, shell, depth, quoted, simple));
      if (simple && first) variable_end = i;
    } else if (c == '`') {
      std::string held;
      for (i++; i < s.size() && s[i] != '`'; i++) {
        if (s[i] == '\\' && i + 1 < s.size() && sv("`\\$").find(s[i + 1]) != sv::npos) i++;
        held += s[i];
      }
      i = std::min(i + 1, s.size());
      std::string said = inner(held, shell, depth);
      while (said.ends_with('\n')) said.pop_back();
      put(said.empty() ? std::string(1, kUnknown) : said);
    } else {
      out += literal(c);
      i++;
    }
  }
  split = variable_end == i && i > from;
  if (busy(i - from + out.size()) || out.size() > kMostWord) return std::string(1, kUnknown);
  return out;
}

std::string Reader::read(sv s, Shell &shell, int depth, std::string input) {
  std::string said, printed, files;
  if (depth > kMostDepth) return said;
  Words words, assigned;
  std::vector<Group> groups;
  size_t documents_end = 0, word_end = 0;
  const bool shifts = s.find("<<") != sv::npos;

  auto finish = [&](bool pipe) {
    if (!words.empty()) {
      printed = run(words, shell, input, files, depth);
      input.clear();
    }
    for (const std::string &one : assigned) {
      size_t is = one.find('=');
      if (words.empty()) shell.vars[one.substr(0, is)] = plain(one.substr(is + 1));
    }
    words.clear();
    assigned.clear();
    files.clear();
    (void)busy(printed.size());
    if (pipe) input = std::move(printed);
    else said += printed;
    printed.clear();
  };
  // What a group prints is what its commands print.
  auto leave = [&] {
    finish(false);
    if (groups.empty()) return;
    if (groups.back().before) shell = std::move(*groups.back().before);
    printed = said.substr(std::min(groups.back().said, said.size()));
    said.resize(said.size() - printed.size());
    groups.pop_back();
  };

  for (size_t i = 0; i < s.size() && !busy(1);) {
    char c = s[i], next = i + 1 < s.size() ? s[i + 1] : '\0';
    if (c == ' ' || c == '\t' || (c == '\\' && next == '\n')) {
      i += c == '\\' ? 2 : 1;
    } else if (c == '#') {
      i = std::min(s.find('\n', i), s.size());
    } else if (c == '\n') {
      finish(false);
      i = std::max(i + 1, documents_end);
      documents_end = 0;
    } else if (c == ';' || (c == '&' && next != '>')) {
      finish(false);
      i++;
    } else if (c == '&') {
      i++;  // `&> file`
    } else if (c == '|') {
      finish(next != '|');
      i += next == '|' || next == '&' ? 2 : 1;
    } else if (c == '(') {
      size_t end = shifts && next == '(' ? close(s, i) : s.size();
      bool is_shift = end < s.size() && s[end - 1] == ')' && s.substr(i, end - i).find("<<") != sv::npos;
      bool is_list = words.empty() && !assigned.empty() && s[i - 1] == '=';
      if (is_list) end = close(s, i);
      if (is_shift || is_list) {  // `(( 1 << 2 ))`, `x=(a b)`
        expansions(s.substr(i + 1, end - i - 1), shell, depth);
        i = std::min(end + 1, s.size());
        continue;
      }
      if (words.size() == 1) {  // f() { f | f & }
        std::string body, bomb = cat({"){", words[0], "|", words[0], "&"});
        for (size_t at = i + 1; at < s.size() && body.size() < bomb.size(); at++)
          if (sv(" \t\n").find(s[at]) == sv::npos) body += s[at];
        if (body == bomb) harm("catastrophic_command", {"it defines a function that starts copies of itself without end"});
      }
      finish(false);
      groups.push_back({copy(shell), said.size()});
      i++;
    } else if (c == ')') {
      leave();
      i++;
    } else if (c == '<' || c == '>') {
      if (word_end == i && !words.empty() && digits(words.back())) words.pop_back();  // 2> file
      if (next == '(') {
        size_t end = close(s, i + 1);
        files += inner(s.substr(i + 2, end - std::min(end, i + 2)), shell, depth);
        words.emplace_back(1, kUnknown);
        i = std::min(end + 1, s.size());
        continue;
      }
      bool split = false;
      if (c == '<' && next == '<') {
        i += 2;
        if (i < s.size() && s[i] == '<') {
          i = std::min(s.find_first_not_of(" \t", i + 1), s.size());
          input = plain(word(s, i, shell, depth, split));
          continue;
        }
        bool tabs = i < s.size() && s[i] == '-', quoted = false;
        i = std::min(s.find_first_not_of(" \t", i + (tabs ? 1 : 0)), s.size());
        std::string end = mark(s, i, quoted), body;
        size_t begin = documents_end != 0 ? documents_end : std::min(s.find('\n', i), s.size() - 1) + 1;
        documents_end = document(s, begin, end, tabs, &body);
        if (!quoted) expansions(body, shell, depth);
        input = std::move(body);
        continue;
      }
      bool written = c == '>' || next == '>';
      i += next == '>' || (c == '>' && next == '|') ? 2 : 1;
      bool copies = i < s.size() && s[i] == '&';
      i = std::min(s.find_first_not_of(" \t", i + (copies ? 1 : 0)), s.size());
      std::string name = word(s, i, shell, depth, split);
      Words names;
      expand(names, std::move(name));
      if (!written || (copies && (names[0] == "-" || digits(names[0])))) continue;
      for (const std::string &one : names) writes(one, shell);
    } else {
      bool split = false;
      std::string one = word(s, i, shell, depth, split);
      word_end = i;
      if (one.size() == 1 && one[0] == kOpen) {
        finish(false);
        groups.push_back({std::nullopt, said.size()});
      } else if (one.size() == 1 && one[0] == kClose) {
        leave();
      } else if (words.empty() && one_of(one, "if then elif else while until do !")) {
        continue;
      } else if (size_t is = one.find('='); words.empty() && is != std::string::npos && is_name(sv(one).substr(0, is))) {
        assigned.push_back(std::move(one));
      } else if (split && one.find_first_of(" \t\n") != std::string::npos) {
        for (size_t at = 0, end; (at = one.find_first_not_of(" \t\n", at)) != std::string::npos; at = end) {
          end = std::min(one.find_first_of(" \t\n", at), one.size());
          words.push_back(one.substr(at, end - at));
          for (char &each : words.back())
            if (size_t live = sv("*?[").find(each); live != sv::npos) each = static_cast<char>(live + 1);
        }
      } else {
        words.push_back(std::move(one));
      }
    }
  }
  finish(false);
  return said;
}

}  // namespace solo::line
