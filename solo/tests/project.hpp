// A folder of files for the tests of snapshots, with a store of its own.
#pragma once

#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#include <algorithm>
#include <cstdlib>
#include <functional>

#include "check.hpp"
#include "snapshot.hpp"

using namespace solo;

inline void put(const std::string &path, sv text, u32 mode = 0644) {
  (void)make_dirs(std::string(dir_name(path)), 0755);
  CHECK(bool(write_file_atomic(path, text, mode)));
}
inline std::string get(const std::string &path) {
  auto text = read_file(path);
  return text ? *text : std::string("(missing)");
}
inline int sh(const std::string &folder, sv script) {
  return system(cat({"cd '", folder, "' && { ", script, "; } >/dev/null 2>&1"}).c_str());
}
struct Project {
  TempDir temp;
  std::string root = temp / "project";
  Workspace ws;
  static Workspace make(const TempDir &temp) {
    (void)make_dirs(temp / "project", 0755);
    return *Workspace::open(temp / "project", temp / "store");
  }
  Project() : ws(make(temp)) {}
  std::string at(sv name) const { return cat({root, "/", name}); }
  Tree take() {
    auto tree = ws.capture();
    CHECK(bool(tree));
    return tree ? *tree : Tree{};
  }
};
inline bool has(const std::vector<std::string> &list, sv path) {
  return std::find(list.begin(), list.end(), path) != list.end();
}

// As somebody permissions mean something to: they do not to root.
inline void as_nobody(const std::string &folder, const std::function<void()> &body) {
  int before = check_failed;
  if (geteuid() != 0) return body();
  CHECK(sh(folder, "chown -R 65534:65534 .") == 0);
  pid_t child = fork();
  if (child == 0) {
    if (setgid(65534) != 0 || setuid(65534) != 0) _exit(1);
    setenv("HOME", folder.c_str(), 1);
    body();
    fflush(stdout);
    _exit(check_failed == before ? 0 : 1);
  }
  int status = 0;
  waitpid(child, &status, 0);
  CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}
