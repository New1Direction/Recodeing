// The floor below the gate: what no mode, rule or approval allows. Files that hold keys or decide
// what runs later, key stores that a command in the sandbox may not read, and command lines that
// destroy more than a project. The same rules as in crates/recode-gate, written again; both are
// checked against the cases in crates/recode-tape/tests/recode-*-v1.json, which also say where the
// two differ and why.
#pragma once

#include "base.hpp"

namespace solo {

// Why the tools neither read nor write a file.
enum class Guard : u8 {
  none,  // they do
  keys,  // it may hold keys
  runs,  // it decides what runs or is trusted later
};
// `path` is relative to the project `root`.
Guard guard_of(const std::string &root, sv path);
// The same for a path from "/".
Guard guard_at(const std::string &root, const std::string &path);

// The paths a command in the sandbox may not read, where the system can hide a path.
std::vector<std::string> key_stores(const std::string &workspace);

// What a command in the sandbox may not change when the workspace is the home folder or holds it, besides every
// entry there whose name starts with a dot. Empty for any other workspace. Links there are not followed.
std::vector<std::string> kept_at_home(const std::string &workspace);

// Whether a command line, run in `cwd`, would destroy more than something in the project (the code
// is `catastrophic_command`), write a guarded file (`guarded`) or send commits to others
// (`publishes`). It is read, never run; harm.cpp says what that does not catch.
std::optional<Error> harm_of(sv command, const std::string &root, const std::string &cwd);

// The path with links followed as far as it exists.
std::string real_path(std::string path);

}  // namespace solo
