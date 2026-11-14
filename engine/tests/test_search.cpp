#include "check.hpp"
#include "recode_engine.h"

#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <string>
#include <unistd.h>

namespace fs = std::filesystem;

struct Fixture {
  fs::path root;
  Fixture() {
    auto path = (fs::temp_directory_path() / "recode-engine-search-XXXXXX").string();
    char* name = mkdtemp(path.data());
    if (!name) std::abort();
    root = name;
    fs::create_directories(root / "src");
    fs::create_directories(root / ".git");
    fs::create_directories(root / ".hidden");
    write("src/a.c", "before\nneedle one needle\nafter\n");
    write("src/b.cpp", "other\nneedle two\n");
    write(".hidden/secret", "needle\n");
    write(".git/private", "needle\n");
    write("binary", std::string("needle\0x", 8));
    fs::create_symlink(root / "src/a.c", root / "link");
  }
  ~Fixture() { std::error_code ec; fs::remove_all(root, ec); }
  void write(const std::string& path, const std::string& text) {
    std::ofstream f(root / path, std::ios::binary); f.write(text.data(), static_cast<std::streamsize>(text.size()));
  }
};

std::string take(rce_buf* out) {
  std::string result(reinterpret_cast<const char*>(out->ptr), out->len);
  rce_buf_free(out); return result;
}

void files_and_fuzzy() {
  Fixture fixture;
  auto root = fixture.root.string();
  rce_walk_opts walk{}; walk.struct_size = sizeof(walk); walk.root = root.c_str(); walk.no_ignore = 1;
  rce_buf out{}, err{};
  CHECK_EQ(rce_files(&walk, RCE_SORT_PATH, 2, 0, nullptr, &out, &err), RCE_OK);
  auto json = take(&out);
  CHECK(json.find("\"total\":4") != std::string::npos);
  CHECK(json.find("\"truncated\":true") != std::string::npos);
  CHECK(json.find(".git/private") == std::string::npos);
  CHECK(json.find("link") == std::string::npos);
  const char* globs[] = {"*.c", "!b.c", nullptr};
  walk.globs = globs;
  CHECK_EQ(rce_files(&walk, RCE_SORT_MTIME, 0, 0, nullptr, &out, &err), RCE_OK);
  json = take(&out);
  CHECK(json.find("src/a.c") != std::string::npos);
  CHECK(json.find("src/b.cpp") == std::string::npos);
  CHECK_EQ(rce_fuzzy_files(&walk, "ac", 2, 10, nullptr, &out, &err), RCE_OK);
  json = take(&out);
  CHECK(json.find("src/a.c") != std::string::npos);
  CHECK(json.find("\"index\"") == std::string::npos);
  rce_cancel* cancel = rce_cancel_new(); rce_cancel_trigger(cancel);
  CHECK_EQ(rce_files(&walk, RCE_SORT_PATH, 0, 0, cancel, &out, &err), RCE_E_CANCELLED);
  rce_cancel_free(cancel);
  walk.no_ignore = 0;
  CHECK_EQ(rce_files(&walk, RCE_SORT_PATH, 0, 0, nullptr, &out, &err), RCE_E_INVAL);
  walk.no_ignore = 2;
  CHECK_EQ(rce_files(&walk, RCE_SORT_PATH, 0, 0, nullptr, &out, &err), RCE_E_INVAL);
  rce_buf_free(&err);
}

void contents_and_limits() {
  Fixture fixture;
  auto root = fixture.root.string();
  rce_walk_opts walk{}; walk.struct_size = sizeof(walk); walk.root = root.c_str(); walk.no_ignore = 1; walk.skip_hidden = 1;
  rce_search_opts search{}; search.struct_size = sizeof(search); search.pattern = "needle"; search.pattern_len = 6;
  search.before = 1; search.after = 1; search.max_matches = 1;
  rce_buf out{}, err{};
  CHECK_EQ(rce_search(&walk, &search, nullptr, &out, &err), RCE_OK);
  auto json = take(&out);
  CHECK(json.find("src/a.c") != std::string::npos);
  CHECK(json.find("\"line\":2,\"col\":1") != std::string::npos);
  CHECK(json.find("\"submatches\":[[0,6],[11,17]]") != std::string::npos);
  CHECK(json.find("\"before\":[\"before\"]") != std::string::npos);
  CHECK(json.find("\"after\":[\"after\"]") != std::string::npos);
  CHECK(json.find("\"files_skipped_binary\":1") != std::string::npos);
  CHECK(json.find("\"matches_seen\":2") != std::string::npos);
  CHECK(json.find("\"truncated\":true") != std::string::npos);
  search.files_only = 1;
  CHECK_EQ(rce_search(&walk, &search, nullptr, &out, &err), RCE_OK);
  json = take(&out);
  CHECK(json.find("\"matches\":[]") != std::string::npos);
  CHECK(json.find("src/a.c") != std::string::npos);
  CHECK(json.find("src/b.cpp") != std::string::npos);
  search.pattern = "a\\nb"; search.pattern_len = 4;
  CHECK_EQ(rce_search(&walk, &search, nullptr, &out, &err), RCE_E_INVAL);
  walk.follow_symlinks = 1;
  search.pattern = "needle"; search.pattern_len = 6;
  CHECK_EQ(rce_search(&walk, &search, nullptr, &out, &err), RCE_E_INVAL);
  rce_buf_free(&err);
}

int main() { RUN(files_and_fuzzy); RUN(contents_and_limits); return check_done(); }
