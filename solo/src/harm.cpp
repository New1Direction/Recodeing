// Reads a command line roughly as the shell would, to refuse what cannot be taken back: deleting the
// home folder, the project or the system, wiping a disk, a fork bomb, a write to a guarded file; and
// commits, mail or a release sent to others. The rules are those of crates/recode-gate/src/command.rs
// in short.
//
// It stops accidents, not somebody who hides a command; the sandbox is what limits a command that
// runs. Not caught: what a script or a program does once it runs (`make clean`, `python -c`);
// variables, functions and aliases that this line does not set; `${HOME:-x}` and other forms that
// change a variable; names a program prints (`rm -rf "$(pwd)"`, `| xargs rm -rf`); `~user`; loops over
// a list (`for d in /; do rm -rf $d`); what is nested more than eight deep; a brace list of hundreds of
// words; other ways to lose files, such as `mv ~ x`, `rsync --delete` or `git clean`; a pattern that
// names a guarded file by a part of its name (`rm .env*`); a git alias or hook that is saved, and
// programs that push by themselves (`cargo release`, `git annex sync`).
#include <algorithm>

#include "guard.hpp"
#include "line.hpp"

namespace solo {

namespace line {

namespace {

bool within(sv path, sv folder) { return path.starts_with(folder) && (path.size() == folder.size() || path[folder.size()] == '/'); }
// Whether a short option has the letter: `-rf` has r.
bool has_letter(sv word, sv letters) { return word.size() > 1 && word[0] == '-' && word[1] != '-' && word.find_first_of(letters) != sv::npos; }

// Programs of GNU that have a `g` before their name where the system has its own: `grm`, `gcp`.
constexpr sv kGnu = "chgrp chmod chown cp dd env find install ln mkdir mv nice nohup rm rmdir sed shred stdbuf tar tee timeout touch truncate unlink xargs";
std::string program(sv path) {
  sv name = base_name(path);
  return std::string(name.starts_with('g') && one_of(name.substr(1), kGnu) ? name.substr(1) : name);
}

// Programs that run the command after their own options, and which of those take a value.
struct Wrapper {
  sv names, takes;
};
constexpr Wrapper kWrappers[] = {
    {"sudo doas", "-u -g -h -p -C -D -R -T -U -r -t --user --group --host --prompt --chdir --role --type"},
    {"env", "-u --unset -C --chdir"},
    {"nohup setsid builtin chronic unbuffer busybox toybox coproc command", ""},
    {"exec", "-a"},
    {"caffeinate", "-t -w"},
    {"arch", "-arch"},
    {"ionice", "-c -n -p"},
    {"nice", "-n --adjustment"},
    {"stdbuf", "-i -o -e"},
    {"time", "-f -o"},
    {"timeout gtimeout", "-s --signal -k --kill-after"},
    {"npx bunx pnpx uvx", "-p --package --from --with"},
    {"xargs gxargs",
     "-I -n -P -L -s -d -E -a -J -R -S --max-args --max-procs --delimiter --arg-file --max-lines --max-chars --eof --replace"},
};
// Package managers that run a program after one of these words.
constexpr Wrapper kRunners[] = {{"npm bundle", "exec"}, {"pnpm yarn", "exec dlx"}, {"bun", "x"}, {"uv poetry pdm pipx", "run"}};
// Options of file commands that take a value, which is no file.
constexpr Wrapper kValued[] = {
    {"touch mkdir rmdir", "-m --mode -t -d --date -r --reference"},
    {"truncate", "-s --size -r --reference"},
    {"cp mv install ln", "-t --target-directory -m --mode -o --owner -g --group -S --suffix"},
};
// Git commands that send commits or mail away, and the word after them that does; none: they always do.
constexpr Wrapper kSends[] = {{"push send-pack http-push send-email", ""}, {"subtree lfs", "push"}, {"svn", "dcommit set-tree commit-diff branch tag"}, {"p4", "submit"}};
constexpr sv kGitValued = "-C -c --git-dir --work-tree --namespace --super-prefix --config-env --attr-source";
constexpr sv kInput = "/dev/stdin /dev/fd/0";
constexpr sv kShells = "sh bash zsh dash ksh ash fish";
constexpr sv kSystem =
    "/bin /sbin /usr /usr/bin /usr/sbin /usr/lib /usr/local /usr/share /etc /var /lib /lib64 /boot /dev /proc /sys /opt /root /home "
    "/users /system /library /applications /private /private/etc /private/var";
constexpr sv kOwnable = "/usr/local /usr/share /opt /home /users /root /applications";  // whose owner people do change
constexpr sv kFormats = "ext2 ext3 ext4 xfs btrfs vfat fat msdos ntfs exfat f2fs minix bfs cramfs jfs reiserfs hfs hfsplus apfs udf nilfs2 erofs zfs";
constexpr sv kErases = "erasedisk erasevolume reformat partitiondisk zerodisk randomdisk secureerase deletecontainer deletevolume";

bool is_format_tool(sv name) {
  if (one_of(name, "mkfs newfs mke2fs mkswap wipefs blkdiscard")) return true;
  size_t kind = name.starts_with("mkfs.") ? 5 : name.starts_with("newfs_") ? 6 : name.size();
  return one_of(name.substr(kind), kFormats);
}

// Whether a name under /dev is a whole disk or a partition.
bool is_disk(sv name) {
  for (sv kind : {sv("sd"), sv("hd"), sv("vd"), sv("xvd")}) {
    if (!name.starts_with(kind)) continue;
    sv rest = name.substr(kind.size());
    size_t letters = std::min(rest.find_first_not_of("abcdefghijklmnopqrstuvwxyz"), rest.size());
    if ((letters == 1 || letters == 2) && (letters == rest.size() || digits(rest.substr(letters)))) return true;
  }
  for (sv kind : {sv("nvme"), sv("mmcblk"), sv("disk"), sv("rdisk"), sv("dm-"), sv("md"), sv("loop"), sv("sr"), sv("zd"), sv("nbd")})
    if (name.starts_with(kind) && name.size() > kind.size() && digits(name.substr(kind.size(), 1))) return true;
  return name.starts_with("mapper/") && name.size() > 7;
}

}  // namespace

// --- what a command does --------------------------------------------------------------------------

template <size_t N>
static const Wrapper *listed(const Wrapper (&table)[N], sv name) {
  for (const Wrapper &one : table)
    if (one_of(name, one.names)) return &one;
  return nullptr;
}

// The text of the words from `at` on, as one command line.
static std::string joined(const Words &words, size_t at) {
  std::string out;
  for (; at < words.size(); at++) out += cat({out.empty() ? "" : " ", plain(words[at])});
  return out;
}

// Where the options and assignments that begin at `at` end.
static size_t after_options(const Words &words, size_t at, sv takes) {
  while (at < words.size()) {
    std::string one = plain(words[at]);
    if (one == "--") return at + 1;
    size_t is = one.find('=');
    if (!one.starts_with('-') && (is == std::string::npos || !is_name(sv(one).substr(0, is)))) break;
    at += one_of(one, takes) ? 2 : 1;
  }
  return std::min(at, words.size());
}

// Where git's command is: after its own options, which begin at `at`.
static size_t git_command(const Words &words, size_t at) {
  while (at < words.size() && words[at].starts_with('-')) at += one_of(words[at], kGitValued) ? 2 : 1;
  return std::min(at, words.size());
}

bool publishes(const Words &words, size_t at) {
  auto word = [&](size_t n) { return n < words.size() ? plain(words[n]) : std::string(); };
  std::string name = program(lower(word(at)));
  size_t next = name.starts_with("git-") ? at + 1 : git_command(words, at + 1);
  if (name == "gh") {
    std::string what = cat({word(next), " ", word(next + 1)});
    return one_of(word(next), "pr release") ? what == "pr create" || what == "pr merge" || what == "release create"
                                            : what == "repo create" && std::find(words.begin(), words.end(), "--push") != words.end();
  }
  if (name == "hg") return word(next) == "push";
  if (name == "jj") return word(next) == "git" && word(next + 1) == "push";
  std::string command = name.starts_with("git-") ? name.substr(4) : name == "git" || name == "hub" ? word(next++) : std::string();
  const Wrapper *sends = listed(kSends, command);
  return sends != nullptr && (sends->takes.empty() || one_of(word(after_options(words, next, "-P --prefix -b --branch -m --message --annotate --onto")), sends->takes));
}

// What printf makes of its arguments, for the plain formats.
static std::string formatted(const Words &args) {
  size_t next = !args.empty() && args[0] == "--" ? 1 : 0;
  if (next >= args.size()) return {};
  std::string format = unescape(plain(args[next++])), out;
  for (bool again = true; again && out.size() < kMostWord;) {
    again = false;
    for (size_t i = 0; i < format.size(); i++) {
      char kind = format[i] == '%' && i + 1 < format.size() ? format[i + 1] : '\0';
      if (kind == '\0') {
        out += format[i];
        continue;
      }
      i++;
      if (kind == '%') {
        out += kind;
      } else if (kind != 's' && kind != 'b') {
        return {};  // not known, so not guessed
      } else if (next < args.size()) {
        out += kind == 'b' ? unescape(plain(args[next])) : plain(args[next]);
        next++;
        again = next < args.size();
      }
    }
  }
  return out;
}

std::string Reader::run(const Words &given, Shell &shell, const std::string &input, const std::string &files, int depth) {
  Words words;
  for (const std::string &one : given) {
    size_t had = words.size();
    expand(words, one);
    if (busy((words.size() - had) * one.size())) return {};
  }
  size_t at = 0;
  std::string name;
  for (int peeled = 0;; peeled++) {
    if (at >= words.size() || peeled > 16 || depth > kMostDepth) return {};
    std::string whole = lower(plain(words[at]));
    if (whole.find(static_cast<char>(kUnknown)) != std::string::npos) return {};
    name = program(whole);
    if (const Wrapper *runner = listed(kRunners, name)) {
      size_t word = at + 1;
      while (word < words.size() && words[word].starts_with('-')) word++;
      if (word >= words.size() || !one_of(words[word], runner->takes)) return {};
      at = after_options(words, word + 1, "");
      continue;
    }
    const Wrapper *wrapper = listed(kWrappers, name);
    if (wrapper == nullptr) break;
    if (one_of(name, "npx bunx pnpx uvx")) {
      for (size_t n = at + 1; n + 1 < words.size(); n++)
        if (one_of(words[n], "-c --call")) return inner(plain(words[n + 1]), shell, depth, input);
    }
    if (name == "env") {
      for (size_t n = at + 1; n < words.size(); n++) {
        std::string one = plain(words[n]);
        for (sv flag : {sv("--split-string"), sv("-S")}) {
          if (!one.starts_with(flag)) continue;
          one.erase(0, flag.size() + (one.substr(flag.size()).starts_with('=') ? 1 : 0));
          return inner(cat({one, " ", joined(words, n + 1)}), shell, depth, input);
        }
      }
    }
    if (name == "command" && at + 1 < words.size() && one_of(words[at + 1], "-v -V")) return {};  // a lookup
    at = after_options(words, at + 1, wrapper->takes) + (name.ends_with("timeout") ? 1 : 0);
  }
  const Words args(words.begin() + static_cast<std::ptrdiff_t>(at) + 1, words.end());
  auto has = [&](sv list) { return std::any_of(args.begin(), args.end(), [&](const std::string &one) { return one_of(one, list); }); };
  Words names;  // what is not an option
  const Wrapper *valued = listed(kValued, name);
  for (size_t n = 0, options = 1; n < args.size(); n++) {
    if (options != 0 && args[n] == "--") options = 0;
    else if (options == 0 || args[n].size() < 2 || args[n][0] != '-') names.push_back(args[n]);
    else if (valued != nullptr && one_of(args[n], valued->takes)) n++;
  }

  // Commands that run others.
  if (publishes(words, at)) return harm("publishes", {"it sends commits, mail or a release to others"}), std::string();
  if (name == "git" || name == "hub" || name.starts_with("git-")) return run_git(words, at, shell, depth), std::string();
  if (one_of(name, kShells)) return run_shell(args, shell, input, files, depth);
  if (name == "eval") return read(joined(args, 0), shell, depth + 1, input);
  if (name == "watch") return inner(joined(args, after_options(args, 0, "-n --interval -q --equexit")), shell, depth);
  if (name == "su") {
    for (size_t n = 0; n + 1 < args.size(); n++)
      if (one_of(args[n], "-c --command")) return inner(plain(args[n + 1]), shell, depth, input);
    return {};
  }
  if (name == "trap") {
    size_t first = !args.empty() && args[0] == "--" ? 1 : 0;
    if (first < args.size() && !one_of(args[first], "- -p -l")) (void)inner(plain(args[first]), shell, depth);
    return {};
  }
  if ((name == "." || name == "source") && !args.empty()) {
    if (one_of(args[0], kInput)) return read(input, shell, depth + 1);
    return args[0][0] == kUnknown ? read(files, shell, depth + 1) : std::string();
  }

  // Commands that print what is known, and those that change what later words mean.
  if (name == "echo") {
    size_t first = 0;
    while (first < args.size() && args[first].size() > 1 && args[first][0] == '-' && args[first].find_first_not_of("neE", 1) == std::string::npos) first++;
    std::string raw = joined(args, first), text = unescape(raw);
    // Whether `\n` is a line break depends on the shell, so what follows reads both.
    return raw == text ? raw + "\n" : cat({raw, "\n", text, "\n"});
  }
  if (name == "printf") return formatted(args);
  if (name == "cat") return names.empty() || names[0] == "-" ? input : std::string();
  if (name == "cd" || name == "pushd") {
    size_t first = 0;
    while (first < args.size() && one_of(args[first], "-P -L -e -@")) first++;
    if (first < args.size() && args[first] == "--") first++;
    Target to = target(first < args.size() ? args[first] : home_, shell);
    shell.cwd = to.kind == Kind::exact && !(first < args.size() && args[first] == "-") ? to.path : std::string();
    return {};
  }
  if (name == "popd") return shell.cwd.clear(), std::string();
  if (one_of(name, "export declare local readonly typeset for read select unset")) {
    for (const std::string &one : args) {
      size_t is = one.find('=');
      std::string variable = one.substr(0, is);
      if (is_name(variable) && (is != std::string::npos || one_of(name, "for read select unset")))
        shell.vars[variable] = is == std::string::npos ? std::string(1, kUnknown) : plain(one.substr(is + 1));
    }
    return {};
  }

  // Commands that write or delete.
  if (name == "rm" || name == "unlink") {
    for (const std::string &one : names) writes(one, shell, false);
    bool recursive = has("--recursive") || std::any_of(args.begin(), args.end(), [](const std::string &one) { return has_letter(one, "rR"); });
    if (recursive) deletes(names, shell);
  } else if (name == "find") {
    run_find(args, shell, depth);
  } else if (one_of(name, "chmod chown chgrp")) {
    bool recursive = has("--recursive") || std::any_of(args.begin(), args.end(), [](const std::string &one) { return has_letter(one, "R"); });
    // The first name is the mode or the owner, unless the mode takes away and looks like an option.
    bool takes_away = std::any_of(args.begin(), args.end(), [](const std::string &one) {
      return one.size() > 1 && one[0] == '-' && one.find_first_not_of("rwxXstugo", 1) == std::string::npos;
    });
    for (size_t n = takes_away ? 0 : 1; recursive && n < names.size(); n++) {
      Target what = target(names[n], shell);
      std::string path = lower(what.path);
      if ((what.kind == Kind::exact || what.kind == Kind::all_in) && (path == "/" || (one_of(path, kSystem) && !one_of(path, kOwnable))))
        harm("catastrophic_command", {"it changes the owner or the permissions of everything in ", what.path, ", which breaks the system"});
    }
  } else if (name == "dd") {
    for (const std::string &one : args)
      if (one.starts_with("of=")) writes(one.substr(3), shell);
  } else if (is_format_tool(name)) {
    if (!has("--help -h -V --version")) harm("catastrophic_command", {"it formats or wipes a disk"});
  } else if (name == "diskutil") {
    if (std::any_of(names.begin(), names.end(), [](const std::string &one) { return one_of(lower(one), kErases); }))
      harm("catastrophic_command", {"it erases or repartitions a disk"});
  } else if (one_of(name, "tee shred truncate")) {
    for (const std::string &one : names) writes(one, shell);
    if (name == "tee") return input;
  } else if (one_of(name, "touch mkdir rmdir")) {
    for (const std::string &one : names) writes(one, shell, false);
  } else if (one_of(name, "cp mv install ln")) {
    puts(name, args, names, shell);
  } else if (name == "curl" || name == "wget") {
    downloads(args, name == "curl", shell);
  }
  return {};
}

// `sh -c TEXT`, `sh FILE`, `sh` with its program on standard input.
std::string Reader::run_shell(const Words &args, const Shell &shell, const std::string &input, const std::string &files, int depth) {
  bool is_text = false, from_input = false;
  size_t at = 0;
  for (; at < args.size(); at++) {
    const std::string &one = args[at];
    if (one == "--" || one == "-") {
      at++;
      break;
    }
    if (one_of(one, "-o +o -O +O --rcfile --init-file")) {
      at++;
      continue;
    }
    if (!one.starts_with('-') && !one.starts_with('+')) break;
    is_text |= has_letter(one, "c");
    from_input |= has_letter(one, "s");
  }
  bool has_operand = at < args.size();
  if (is_text) return has_operand ? inner(plain(args[at]), shell, depth, input) : std::string();
  if (has_operand && !from_input) {
    if (args[at] == std::string(1, kUnknown)) return inner(files, shell, depth);  // sh <(..)
    if (!one_of(args[at], kInput)) return {};
  }
  return inner(input, shell, depth);
}

// What git runs itself: an alias that the line sets, and the text or the command that `submodule
// foreach` and its like are given, in a folder that is not known here.
void Reader::run_git(const Words &words, size_t at, const Shell &shell, int depth) {
  Shell own = copy(shell);
  own.cwd.clear();
  auto runs = [&](size_t from, Words line) {
    if (from < words.size()) line.insert(line.end(), words.begin() + static_cast<std::ptrdiff_t>(from), words.end());
    if (line.empty()) return;
    if (line.size() == 1 || line[0].find_first_of(" \t\n") != std::string::npos) (void)read(joined(line, 0), own, depth + 1);
    else (void)run(line, own, {}, {}, depth + 1);
  };
  std::string whole = lower(base_name(plain(words[at])));
  const bool is_own = whole.starts_with("git-");  // `git-submodule`
  size_t command = is_own ? at : git_command(words, at + 1);
  if (command >= words.size()) return;
  const std::string verb = is_own ? whole.substr(4) : plain(words[command]);
  for (size_t n = at + 1; n + 1 < command; n++) {
    std::string set = plain(words[n + 1]);
    size_t is = set.find('=');
    if (words[n] != "-c" || is == std::string::npos || lower(set.substr(0, is)) != cat({"alias.", lower(verb)})) continue;
    set.erase(0, is + 1);
    (void)read(cat({set.starts_with('!') ? "" : "git ", sv(set).substr(set.starts_with('!') ? 1 : 0), " ", joined(words, command + 1)}), own, depth + 1);
  }
  size_t first = after_options(words, command + 1, verb == "for-each-repo" ? "--config" : "");
  sv what = first < words.size() ? sv(words[first]) : sv();
  if (verb == "submodule" && what == "foreach") runs(after_options(words, first + 1, ""), {});
  if (verb == "bisect" && what == "run") runs(first + 1, {});
  if (verb == "for-each-repo" && !what.empty()) runs(first, {"git"});
  for (size_t n = command + 1; verb == "rebase" && n < words.size(); n++) {  // -x TEXT, --exec=TEXT
    const std::string &one = words[n];
    size_t x = one.starts_with("--exec=") ? 6 : has_letter(one, "x") ? one.find('x') : one == "--exec" ? one.size() - 1 : one.size();
    if (x == one.size() || (one[1] != '-' && one.find_first_of("sXC") < x)) continue;
    std::string text = x + 1 < one.size() ? one.substr(x + 1) : n + 1 < words.size() ? words[n + 1] : std::string();
    (void)read(plain(std::move(text)), own, depth + 1);
  }
}

void Reader::run_find(const Words &args, Shell &shell, int depth) {
  size_t at = 0;
  Words starts;
  for (; at < args.size() && !one_of(args[at], "( !") && (!args[at].starts_with('-') || one_of(args[at], "-H -L -P")); at++)
    if (!args[at].starts_with('-')) starts.push_back(args[at]);
  if (starts.empty()) starts.emplace_back(".");
  bool removes = false, selects = false;  // a test such as -name leaves files out
  for (; at < args.size(); at++) {
    if (args[at] == "-delete") {
      removes = true;
    } else if (one_of(args[at], "-exec -execdir -ok -okdir")) {
      Words command;
      for (at++; at < args.size() && args[at] != ";" && args[at] != "+"; at++) command.push_back(args[at]);
      if (!command.empty()) removes |= one_of(program(lower(command[0])), "rm shred unlink rmdir");
      Shell own = copy(shell);
      (void)run(command, own, {}, {}, depth + 1);
    } else if (args[at].starts_with('-') && !one_of(args[at], "-depth -d -print -print0 -xdev -mount -follow -noleaf -ls -a -and -o -or -not")) {
      selects = true;
    }
  }
  if (removes && !selects) deletes(starts, shell);
}

// Where curl -o and wget -O put a file.
void Reader::downloads(const Words &args, bool curl, const Shell &shell) {
  sv letter = curl ? "o" : "O", whole = curl ? "--output" : "--output-document";
  sv valued = curl ? "AbcCdDeEFHKmPQrtTuUwxXyYz" : "oaeiBtTwQPUlARDIX";  // options before it that take the rest
  for (size_t n = 0; n < args.size(); n++) {
    sv one = args[n];
    size_t at = has_letter(one, letter) ? one.find(letter) : sv::npos;
    std::string file;
    if (one == whole || (at != sv::npos && at + 1 == one.size() && one.find_first_of(valued) > at)) {
      if (n + 1 < args.size()) file = args[++n];
    } else if (one.starts_with(whole) && one[whole.size()] == '=') {
      file = one.substr(whole.size() + 1);
    } else if (at != sv::npos && one.find_first_of(valued) > at) {
      file = one.substr(at + 1);
    }
    if (!file.empty() && file != "-") writes(file, shell);
  }
}

// Where `cp`, `mv`, `install` and `ln` put files. A file that goes into a folder gets its own name there, and both count:
// `cp other/.env .` writes `.env`. What a pattern stands for, and what is in a folder that is copied, is not known here.
void Reader::puts(sv name, const Words &args, Words names, const Shell &shell) {
  constexpr sv whole = "--target-directory";  // any beginning of it that is clear means the same
  Words folders;
  for (size_t n = 0; n < args.size(); n++) {
    const std::string &one = args[n];
    size_t is = std::min(one.find('='), one.size()), at = has_letter(one, "t") ? one.find('t') : sv::npos;
    size_t value = sv::npos;  // where it begins in this word; at the end: it is the next word
    if (is > 2 && whole.starts_with(sv(one).substr(0, is))) value = std::min(is + 1, one.size());
    else if (at != sv::npos && one.find_first_of("gmoS") > at) value = at + 1;
    if (value == sv::npos) continue;
    if (value < one.size()) folders.push_back(one.substr(value));
    else if (is == one.size() && n + 1 < args.size()) folders.push_back(args[++n]);
  }
  if (folders.size() == 1) std::erase(names, folders[0]);  // in `-rt DIR` it stands where a file could
  if (name == "mv")
    for (const std::string &one : names) writes(one, shell, false);
  for (const std::string &one : folders) writes(one, shell, false);
  if (folders.empty()) {
    if (names.empty()) return;
    std::string last = std::move(names.back());  // where the others go
    names.pop_back();
    Target to = target(last, shell);
    writes(to, name == "cp");
    sv end = sv(last).substr(last.rfind('/') + 1);
    if (name == "ln" && names.empty()) {
      folders.push_back(".");  // `ln -s other/.env` makes `.env` here
      names.push_back(std::move(last));
    } else if (names.size() > 1 || end.empty() || one_of(end, ". ..") || (to.kind == Kind::exact && is_dir(to.path))) {
      folders.push_back(std::move(last));
    }
  }
  if (folders.size() != 1) return;  // with more than one these programs do nothing
  Target into = target(folders[0], shell);
  for (const std::string &one : names) {
    Target file = target(one, shell);
    if (into.kind == Kind::exact && file.kind == Kind::exact) writes({Kind::exact, cat({into.path, "/", sv(file.path).substr(file.path.rfind('/') + 1)})}, false);
  }
}

// --- paths ----------------------------------------------------------------------------------------

std::string Reader::absolute(sv path, const Shell &shell) {
  if (!path.starts_with('/') && shell.cwd.empty()) return {};
  std::string whole = path.starts_with('/') ? std::string(path) : cat({shell.cwd, "/", path}), out;
  for (sv rest = whole; !rest.empty();) {
    size_t end = std::min(rest.find('/'), rest.size());
    sv part = rest.substr(0, end);
    rest.remove_prefix(std::min(end + 1, rest.size()));
    if (part == "..") out.resize(out.empty() ? 0 : out.rfind('/'));
    else if (!part.empty() && part != ".") out += cat({"/", part});
  }
  return out.empty() ? "/" : out;
}

Reader::Target Reader::target(const std::string &word, const Shell &shell) {
  if (busy(kPathWork + shell.cwd.size() + word.size()) || word.empty() || word.find(static_cast<char>(kUnknown)) != std::string::npos) return {};
  size_t live = word.find_first_of("\x01\x02\x03");  // kStar, kAny, kSet
  if (live == std::string::npos) {
    std::string path = absolute(plain(word), shell);
    return {path.empty() ? Kind::unknown : Kind::exact, path};
  }
  size_t slash = word.rfind('/', live), start = slash == std::string::npos ? 0 : slash + 1;
  std::string part = plain(word.substr(start, std::min(word.find('/', live), word.size()) - start));
  std::string folder = absolute(plain(word.substr(0, start)), shell);
  if (folder.empty()) return {};
  return {one_of(part, "* .* .[!.]* .[^.]* ..?* ?*") ? Kind::all_in : Kind::some_in, folder};
}

// What would be lost with the target when that is too much to lose; empty otherwise.
std::string Reader::grave(const Target &target) const {
  if (target.kind != Kind::exact && target.kind != Kind::all_in) return {};
  for (const std::string &path : {target.path, real_path(target.path)}) {
    std::string form = lower(path);
    if (form == "/") return "the whole filesystem";
    for (const std::string &home : {home_, real_path(home_)})
      if (!home.empty() && home != "/" && within(lower(home), form)) return cat({"the home folder ", home_});
    if (!root_.empty() && within(lower(root_), form)) return cat({"the project ", root_});
    if (one_of(form, kSystem)) return cat({"the system folder ", path});
  }
  return {};
}

void Reader::deletes(const Words &names, const Shell &shell) {
  for (const std::string &name : names) {
    if (std::string what = grave(target(name, shell)); !what.empty())
      harm("catastrophic_command", {"it would delete ", what, " and everything in it"});
  }
}

// `contents`: something is written into what is there, not only a name made or removed.
void Reader::writes(const Target &to, bool contents) {
  if (to.kind == Kind::unknown) return;
  if (to.path.starts_with("/dev/")) {
    if (contents && to.kind == Kind::exact && is_disk(sv(to.path).substr(5)))
      harm("catastrophic_command", {"it writes straight onto the disk ", to.path});
  } else if (guard_at(root_, to.path) != Guard::none || guard_at(root_, real_path(to.path)) != Guard::none) {
    harm("guarded", {"it writes or deletes ", to.path, " (it may hold keys, or decides what runs later)"});
  }
}

}  // namespace line

std::optional<Error> harm_of(sv command, const std::string &root, const std::string &cwd) {
  line::Reader reader(root);
  line::Reader::Shell shell{cwd.empty() ? root : cwd, {}};
  (void)reader.read(command, shell, 0);
  return std::move(reader.found);
}

}  // namespace solo
