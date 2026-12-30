#include "guard.hpp"

#include <sys/stat.h>

#include <algorithm>
#include <cerrno>
#include <cstdlib>

namespace solo {

namespace {

struct Place {
  sv path;
  Guard guard;
  bool hidden = false;  // from commands too; not what git, npm and builds read
};
// In the home folder; what is under a place counts as well.
constexpr Place kHome[] = {
    {".ssh", Guard::keys, true}, {".gnupg", Guard::keys, true}, {".aws", Guard::keys, true}, {".azure", Guard::keys, true},
    {".kube", Guard::keys, true}, {".config/gcloud", Guard::keys, true}, {".docker/config.json", Guard::keys, true},
    {".config/gh", Guard::keys, true}, {".config/glab-cli", Guard::keys, true}, {".git-credentials", Guard::keys, true},
    {".netrc", Guard::keys, true}, {".pypirc", Guard::keys, true}, {".cargo/credentials", Guard::keys, true},
    {".cargo/credentials.toml", Guard::keys, true}, {".gem/credentials", Guard::keys, true}, {".dockercfg", Guard::keys, true},
    {".gitconfig", Guard::keys}, {".config/git", Guard::keys}, {".npmrc", Guard::keys},
    {".bashrc", Guard::runs}, {".bash_profile", Guard::runs}, {".bash_login", Guard::runs}, {".bash_logout", Guard::runs},
    {".profile", Guard::runs}, {".zshrc", Guard::runs}, {".zshenv", Guard::runs}, {".zprofile", Guard::runs},
    {".zlogin", Guard::runs}, {".zlogout", Guard::runs}, {".kshrc", Guard::runs}, {".cshrc", Guard::runs},
    {".tcshrc", Guard::runs}, {".config/fish/config.fish", Guard::runs}, {".config/fish/conf.d", Guard::runs},
};
// The same for a project that is the home folder or holds it, from which the tools could get here. A `*` at the end
// stands for any ending.
constexpr Place kAtHome[] = {
    {"Library/LaunchAgents", Guard::runs}, {".config/autostart", Guard::runs}, {".config/systemd", Guard::runs},
    {".config/environment.d", Guard::runs}, {".local/share/systemd", Guard::runs}, {".xprofile", Guard::runs},
    {".xsession", Guard::runs}, {".xsessionrc", Guard::runs}, {".xinitrc", Guard::runs},
    {"Library/Application Support/Google", Guard::keys}, {"Library/Application Support/Chromium", Guard::keys},
    {"Library/Application Support/BraveSoftware", Guard::keys}, {"Library/Application Support/Microsoft Edge", Guard::keys},
    {"Library/Application Support/Firefox", Guard::keys}, {"Library/Application Support/Arc", Guard::keys},
    {"Library/Application Support/Vivaldi", Guard::keys}, {"Library/Application Support/Orion", Guard::keys},
    {"Library/Application Support/com.operasoftware.*", Guard::keys}, {"Library/Safari", Guard::keys}, {"Library/Cookies", Guard::keys},
    {"Library/HTTPStorages", Guard::keys}, {"Library/WebKit", Guard::keys}, {"Library/Containers/com.apple.Safari*", Guard::keys},
    {".mozilla", Guard::keys}, {".librewolf", Guard::keys}, {".zen", Guard::keys}, {".config/google-chrome*", Guard::keys},
    {".config/chromium", Guard::keys}, {".config/BraveSoftware", Guard::keys}, {".config/microsoft-edge*", Guard::keys},
    {".config/vivaldi*", Guard::keys}, {".config/opera*", Guard::keys}, {"snap/firefox", Guard::keys}, {"snap/chromium", Guard::keys},
    {"snap/brave", Guard::keys}, {"snap/opera", Guard::keys}, {"snap/vivaldi", Guard::keys}, {".var/app/org.mozilla.*", Guard::keys},
    {".var/app/com.google.*", Guard::keys}, {".var/app/org.chromium.*", Guard::keys}, {".var/app/com.brave.*", Guard::keys},
    {".var/app/com.microsoft.*", Guard::keys}, {".var/app/com.vivaldi.*", Guard::keys}, {".var/app/com.opera.*", Guard::keys},
    {"Library/Keychains", Guard::keys}, {"Library/Application Support/1Password", Guard::keys},
    {"Library/Application Support/Bitwarden", Guard::keys}, {"Library/Application Support/KeePassXC", Guard::keys},
    {"Library/Group Containers", Guard::keys}, {".password-store", Guard::keys}, {".op", Guard::keys}, {".pki", Guard::keys},
    {".config/op", Guard::keys}, {".config/1Password", Guard::keys}, {".config/Bitwarden", Guard::keys},
    {".config/keepassxc", Guard::keys}, {".local/share/keyrings", Guard::keys}, {".local/share/kwalletd", Guard::keys},
};
// Kept from commands there, as in crates/recode-core/src/home_folder.rs.
constexpr sv kKeptAtHome[] = {"Library", "Applications", "bin", "go/bin", "snap"};
constexpr sv kEtc[] = {"/etc/profile", "/etc/profile.d", "/etc/bashrc", "/etc/bash.bashrc", "/etc/zshrc", "/etc/zshenv", "/etc/zprofile"};
// In Recodeing's settings folder; the last is solo's own.
constexpr sv kSettings[] = {"settings.json", "pedals", "rack", "solo"};
// In Recodeing's data folder: saved keys, the sign-in with a plan, sign-ins and tokens of MCP servers,
// tokens of remote boxes, the token of a cloud dashboard.
constexpr sv kSavedKeys[] = {"secrets.json", "chatgpt-auth.json", "mcp-logins", "mcp-secrets.json", "orb-fleet-secrets.json", "cloud.token"};
constexpr sv kCloudKeys = "cloud.env";  // in its settings folder
constexpr sv kKeyNames[] = {".envrc", ".netrc", ".npmrc", ".pypirc", ".htpasswd", ".git-credentials", "credentials.json", "secrets.json",
                            "id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"};
constexpr sv kKeyEnds[] = {".pem", ".key", ".p12", ".pfx", ".jks", ".keystore", ".crt", ".cer"};

// Whether a file in one of those two folders is a copy of a key file that an unfinished save left.
bool is_leftover(sv name) {
  return name == "secrets.json.tmp" || name.starts_with(".recode-") || name.starts_with("orb-fleet-secrets.tmp.") ||
         name.starts_with("cloud.env.tmp.") || (name.starts_with(".chatgpt-auth.json.") && name.ends_with(".tmp"));
}

// Whether `path` is `folder` or in it. The root folder is "".
bool within(sv path, sv folder) {
  return path.starts_with(folder) && (path.size() == folder.size() || path[folder.size()] == '/');
}

// The folders this is about, as the environment gives them and with links followed.
struct Folders {
  std::string home, config, data;
  std::vector<std::string> homes, configs, datas;  // both forms, in lower case
  Folders() : home(env("HOME")), config(dir_name(config_home())), data(dir_name(data_home())) {
    auto forms = [](const std::string &folder) -> std::vector<std::string> {
      std::string real = real_path(folder);
      return real == folder ? std::vector{lower(folder)} : std::vector{lower(folder), lower(real)};
    };
    while (home.ends_with('/')) home.pop_back();
    if (!env("HOME").empty()) homes = forms(home);
    configs = forms(config);
    datas = forms(data);
  }
};
const Folders &folders() {
  static const Folders *known = new Folders;
  return *known;
}

// Whether the project itself is one of solo's own copies in the data folder: a fork, or the copy a
// member of a swarm works in. Its files are the project's.
bool is_own_copy(const std::string &root, const std::string &data) {
  for (sv kind : {sv("/solo/workspaces/"), sv("/solo/swarms/")})
    if (root.starts_with(data + std::string(kind))) return true;
  return false;
}

// Whether a sandbox rule can be written for the path. Where a link leads nowhere there is nothing to
// hide, and the sandbox refuses to start over a path that it cannot resolve.
bool resolves(std::string path) {
  struct stat info{};
  while (stat(path.c_str(), &info) != 0) {
    if ((errno != ENOENT && errno != ENOTDIR) || lstat(path.c_str(), &info) == 0) return false;
    size_t slash = path.rfind('/');
    if (slash == std::string::npos || slash == 0) break;
    path.resize(slash);
  }
  return true;
}

}  // namespace

std::string real_path(std::string path) {
  std::string rest;
  for (;;) {
    if (char *found = realpath(path.c_str(), nullptr)) {
      std::string real = found;
      free(found);
      return real == "/" && !rest.empty() ? rest : real + rest;
    }
    size_t slash = path.rfind('/');
    if (slash == std::string::npos || slash == 0) return path + rest;
    rest.insert(0, path, slash);
    path.resize(slash);
  }
}

Guard guard_at(const std::string &given_root, const std::string &given_path) {
  std::string root = lower(given_root), path = lower(given_path);
  sv name = base_name(path);
  bool is_template = name == ".env.example" || name == ".env.sample" || name == ".env.template";
  if (name == ".env" || (name.starts_with(".env.") && !is_template)) return Guard::keys;
  for (sv whole : kKeyNames)
    if (name == whole) return Guard::keys;
  for (sv end : kKeyEnds)
    if (name.ends_with(end)) return Guard::keys;
  if (path.find("/.ssh/") != std::string::npos || path.find("/.gnupg/") != std::string::npos) return Guard::keys;

  const Folders &at = folders();
  auto below = [&](const std::string &folder) { return within(path, folder) && path != folder ? sv(path).substr(folder.size() + 1) : sv(); };
  for (const std::string &home : at.homes)
    for (const Place &place : kHome)
      if (within(below(home), place.path)) return place.guard;
  for (const std::string &data : at.datas)
    if (within(path, data) && !(is_own_copy(root, data) && within(path, root))) return Guard::keys;
  for (const std::string &config : at.configs)
    if (sv file = below(config); file == kCloudKeys || is_leftover(file)) return Guard::keys;
  for (const std::string &config : at.configs)
    for (sv place : kSettings)
      if (within(below(config), place)) return Guard::runs;
  if (path.ends_with("/.recode/settings.json")) return Guard::runs;
  sv system = path;
  if (system.starts_with("/private/")) system.remove_prefix(8);
  for (sv place : kEtc)
    if (within(system, place)) return Guard::runs;
  if (size_t git = path.find("/.git/"); git != std::string::npos) {
    sv rest = sv(path).substr(git + 6);
    if (rest == "config" || within(rest, "hooks")) return Guard::runs;
    if (rest.starts_with("modules/") && (rest.ends_with("/config") || rest.find("/hooks/") != sv::npos)) return Guard::runs;
  }
  return Guard::none;
}

Guard guard_of(const std::string &root, sv path) {
  std::string whole = cat({root == "/" ? sv() : sv(root), "/", path});
  if (Guard guard = guard_at(root, whole); guard != Guard::none) return guard;
  std::string from = lower(root), low = lower(whole);
  for (const std::string &home : folders().homes) {
    if (!within(home, from == "/" ? sv() : sv(from)) || !within(low, home) || low == home) continue;
    sv below = sv(low).substr(home.size() + 1);
    for (const Place &place : kAtHome) {
      std::string name = lower(std::string(place.path));
      bool is_start = name.ends_with('*');
      if (is_start ? below.starts_with(sv(name).substr(0, name.size() - 1)) : within(below, name)) return place.guard;
    }
  }
  return Guard::none;
}

std::vector<std::string> kept_at_home(const std::string &workspace) {
  const Folders &at = folders();
  std::string home = real_path(at.home), root = real_path(workspace);
  if (at.home.empty() || !within(home, root == "/" ? sv() : sv(root))) return {};
  std::vector<std::string> kept;
  for (sv name : kKeptAtHome) kept.push_back(cat({home, "/", name}));
  for (const std::string &own : {real_path(at.config), real_path(at.data)})
    if (within(own, home) && own != home) kept.push_back(own);
  return kept;
}

std::vector<std::string> key_stores(const std::string &workspace) {
  // A link's target is not hidden when one of these would go with it.
  const Folders &at = folders();
  const std::string home = real_path(at.home), needed[] = {home, workspace, real_path(at.config), real_path(at.data)};
  constexpr size_t kMostLooked = 256, kMostLinks = 32;  // in one store: a large one must not slow every command

  std::vector<std::string> stores, hidden;
  for (const Place &place : kHome)
    if (place.hidden) stores.push_back(cat({at.home, "/", place.path}));
  for (sv name : kSavedKeys) stores.push_back(cat({at.data, "/", name}));
  stores.push_back(cat({at.config, "/", kCloudKeys}));
  for (const std::string *folder : {&at.data, &at.config})
    for (const std::string &name : list_dir(*folder))
      if (is_leftover(name)) stores.push_back(cat({*folder, "/", name}));
  for (const std::string &store : stores) {
    if (!resolves(store)) continue;
    hidden.push_back(store);
    // The sandbox goes by where a link leads: a key file that is kept elsewhere is hidden there.
    std::string real = real_path(store);
    size_t looked = 0, links = 0;
    for (const std::string &name : list_dir(store)) {
      if (++looked > kMostLooked || links >= kMostLinks) break;
      std::string link = cat({store, "/", name});
      struct stat info{};
      if (lstat(link.c_str(), &info) != 0 || !S_ISLNK(info.st_mode)) continue;
      std::string target = real_path(link);  // of one that leads nowhere: the link
      bool takes_more = std::any_of(std::begin(needed), std::end(needed), [&](const std::string &folder) { return within(folder, target); });
      if (within(target, real) || !within(target, home) || takes_more) continue;
      hidden.push_back(std::move(target));
      links++;
    }
  }
  return hidden;
}

}  // namespace solo
