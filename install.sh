#!/bin/sh
# Installs the latest Recodeing release for macOS or Linux: the `recode` command and, on a Mac,
# the Recodeing app.
#
#   curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh
#
# `recode` goes in ~/.local/bin, and that folder is added to PATH in your shell's startup file
# (one line, added once). On a Mac the app goes in ~/Applications, replacing an older copy.
# Every download is checked against its SHA-256 checksum before anything is installed.
#
# Settings, all optional:
#   RECODE_VERSION=v1.34.0      a release tag. Default: the latest release
#   RECODE_INSTALL_DIR=~/bin   where to put `recode`. Default: ~/.local/bin
#   RECODE_APP_DIR=~/Apps      on a Mac, folder for Recodeing.app. Default: ~/Applications
#   RECODE_NO_MODIFY_PATH=1    leave shell startup files alone
#   RECODE_NO_APP=1            on a Mac, install only the command
set -eu

REPO="New1Direction/Recodeing"
INSTALL_DIR="${RECODE_INSTALL_DIR:-$HOME/.local/bin}"
APP_DIR="${RECODE_APP_DIR:-$HOME/Applications}"

say() { printf '%s\n' "$*"; }
fail() { printf 'recode install: %s\n' "$*" >&2; exit 1; }

target() {
  os=$(uname -s)
  arch=$(uname -m)
  case "$os" in
    Darwin)
      # A shell running under Rosetta reports x86_64 on an Apple Silicon Mac.
      if [ "$arch" = x86_64 ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = 1 ]; then arch=arm64; fi
      case "$arch" in
        arm64) echo aarch64-apple-darwin ;;
        x86_64) echo x86_64-apple-darwin ;;
        *) fail "no build for macOS on $arch" ;;
      esac ;;
    Linux)
      case "$arch" in
        x86_64 | amd64) echo x86_64-unknown-linux-musl ;;
        aarch64 | arm64) echo aarch64-unknown-linux-musl ;;
        *) fail "no build for Linux on $arch. Build it with: cargo install --git https://github.com/$REPO" ;;
      esac ;;
    *) fail "recode runs on macOS and Linux, not $os" ;;
  esac
}

fetch() { # url file; fails without stopping the install
  rm -f "$2"
  if command -v curl >/dev/null 2>&1; then
    if [ -n "${RECODE_DOWNLOAD_URL:-}" ]; then
      curl -fsSL --retry 3 -o "$2" "$1" && [ -f "$2" ]
    else
      curl -fsSL --proto '=https' --tlsv1.2 --retry 3 -o "$2" "$1" && [ -f "$2" ]
    fi
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "$2" "$1" && [ -f "$2" ]
  else
    fail "needs curl or wget"
  fi
}

download() { # url file
  fetch "$1" "$2" || fail "could not download $1"
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d ' ' -f 1
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | cut -d ' ' -f 1
  else
    fail "needs sha256sum or shasum to check the download"
  fi
}

verify() { # archive checksum-file name
  want=$(cut -d ' ' -f 1 "$2")
  got=$(sha256_of "$1")
  [ -n "$want" ] && [ "$want" = "$got" ] ||
    fail "$3: checksum does not match (expected $want, got $got). Nothing was installed."
}

# Downloads and checks the Mac app into $work/app. Sets has_app=1 when it is ready to install.
# A release without the app (or a failed download) installs the command alone; a bad checksum
# stops everything.
fetch_app() {
  has_app=0
  case "$t" in *-apple-darwin) ;; *) return 0 ;; esac
  [ -z "${RECODE_NO_APP:-}" ] || return 0
  if ! fetch "$base/recode-app-$t.tar.gz" "$work/app.tar.gz" 2>/dev/null ||
    ! fetch "$base/recode-app-$t.sha256" "$work/app.sha256" 2>/dev/null; then
    app_note="Only the command was installed: there is no Mac app in this release, or it could not be downloaded."
    return 0
  fi
  verify "$work/app.tar.gz" "$work/app.sha256" "the Mac app"
  mkdir "$work/app"
  tar -xzf "$work/app.tar.gz" -C "$work/app"
  [ -d "$work/app/Recodeing.app" ] && [ ! -L "$work/app/Recodeing.app" ] &&
    [ -x "$work/app/Recodeing.app/Contents/MacOS/recode" ] ||
    fail "the Mac app archive has no Recodeing.app folder. Nothing was installed."
  has_app=1
}

# Claim the staging directory only if we created it. A previous install may still need it.
install_app() {
  mkdir -p "$APP_DIR" 2>/dev/null || return 1
  if ! mkdir -m 700 "$APP_DIR/.Recodeing.app.installing" 2>/dev/null; then
    say "Could not create $APP_DIR/.Recodeing.app.installing. Check for an unfinished install."
    return 1
  fi
  app_stage="$APP_DIR/.Recodeing.app.installing"
  mv "$work/app/Recodeing.app" "$app_stage/new" 2>/dev/null || return 1
  swap_app
}

# The parent waits for these same-volume moves to finish before handling a stop request.
swap_app() (
  trap '' HUP INT TERM
  current="$APP_DIR/Recodeing.app"
  if [ -e "$current" ] || [ -L "$current" ]; then
    mv "$current" "$app_stage/previous" || exit 1
  fi
  if mv "$app_stage/new" "$current"; then
    rm -rf "$app_stage/previous" || say "The previous app remains in $app_stage/previous."
    exit 0
  fi
  if [ -e "$app_stage/previous" ] || [ -L "$app_stage/previous" ]; then
    mv "$app_stage/previous" "$current" || say "Restore the previous app from $app_stage/previous."
  fi
  exit 1
)

startup_file() { # the file the user's shell reads at start
  case "${SHELL:-}" in
    */zsh) echo "${ZDOTDIR:-$HOME}/.zshrc" ;;
    */bash)
      if [ "$(uname -s)" != Darwin ]; then
        echo "$HOME/.bashrc"
        return 0
      fi
      # Terminal starts a login bash, which reads only the first of these that exists; creating
      # .bash_profile beside an existing .profile would stop the .profile from loading.
      for f in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
        if [ -e "$f" ]; then
          echo "$f"
          return 0
        fi
      done
      echo "$HOME/.bash_profile" ;;
    */fish) echo "${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/recode.fish" ;;
    *) echo "$HOME/.profile" ;;
  esac
}

# Adds INSTALL_DIR to PATH in the shell's startup file, once. Prints what it did, or the line to
# add by hand when it can't or shouldn't.
setup_path() {
  case ":$PATH:" in *":$INSTALL_DIR:"* | *":$INSTALL_DIR/:"*) return 0 ;; esac
  manual="  export PATH=\"$INSTALL_DIR:\$PATH\""
  # A folder name with characters a shell expands is never written into a startup file.
  case "$INSTALL_DIR" in
    *[\"\$\`\\]* | *"
"*) skip=1 ;;
    *) skip=${RECODE_NO_MODIFY_PATH:-} ;;
  esac
  if [ -n "$skip" ]; then
    say "$INSTALL_DIR is not on your PATH. Add this line to your shell's startup file:"
    say "$manual"
    return 0
  fi
  file=$(startup_file)
  case "$file" in
    *.fish) line="fish_add_path \"$INSTALL_DIR\"" ;;
    *) line="export PATH=\"$INSTALL_DIR:\$PATH\"" ;;
  esac
  if grep -qsF "$line" "$file"; then
    say "$INSTALL_DIR is already added to PATH in $file. Open a new terminal to use it."
  elif { mkdir -p "$(dirname "$file")" && printf '\n# Added by the Recodeing installer\n%s\n' "$line" >>"$file"; } 2>/dev/null; then
    say "Added $INSTALL_DIR to your PATH in $file. Open a new terminal to use it."
  else
    say "Could not write to $file, so $INSTALL_DIR is not on your PATH. Add this line to your shell's startup file:"
    say "$manual"
  fi
}

# A relative folder written into PATH would make every project's own folder of that name
# searched for commands; a ':' would split it into two PATH entries.
check_install_dir() {
  case "$INSTALL_DIR" in
    ?*/) INSTALL_DIR=${INSTALL_DIR%/} ;;
  esac
  case "$INSTALL_DIR" in
    /*) ;;
    *) fail "RECODE_INSTALL_DIR must be an absolute path, such as \$HOME/bin, not '$INSTALL_DIR'. Nothing was installed." ;;
  esac
  case "$INSTALL_DIR" in
    *:*) fail "RECODE_INSTALL_DIR can't contain ':', which separates PATH entries. Nothing was installed." ;;
  esac
  case "$APP_DIR" in
    ?*/) APP_DIR=${APP_DIR%/} ;;
  esac
  case "$APP_DIR" in
    /*) ;;
    *) fail "RECODE_APP_DIR must be an absolute path, not '$APP_DIR'. Nothing was installed." ;;
  esac
}

next_steps() {
  say ""
  if [ "$has_app" = 1 ]; then
    say "Done. Run \`recode\` in a project folder, or open Recodeing from your Applications folder."
  else
    say "Done. Run \`recode\` in a project folder."
  fi
}

main() {
  check_install_dir
  t=$(target)
  version="${RECODE_VERSION:-latest}"
  if [ "$version" = latest ]; then
    base="https://github.com/$REPO/releases/latest/download"
  else
    base="https://github.com/$REPO/releases/download/$version"
  fi
  base="${RECODE_DOWNLOAD_URL:-$base}" # allows testing against a local copy of a release
  app_note=""

  # Never take cleanup paths from the caller's environment.
  staged=""
  app_stage=""
  # In the folder for temporary files, a command that an agent left running could change what was checked.
  work=$(mktemp -d "$HOME/.recode-install.XXXXXXXX" 2>/dev/null) || work=$(mktemp -d)
  trap cleanup EXIT
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 143' TERM

  if [ -n "${RECODE_DOWNLOAD_URL:-}" ]; then
    say "Downloading recode for $t from $base (set by RECODE_DOWNLOAD_URL)"
  else
    say "Downloading recode ($version) for $t"
  fi
  download "$base/recode-$t.tar.gz" "$work/recode.tar.gz"
  download "$base/recode-$t.sha256" "$work/recode.sha256"
  verify "$work/recode.tar.gz" "$work/recode.sha256" "recode"
  tar -xzf "$work/recode.tar.gz" -C "$work"
  [ -f "$work/recode" ] && [ ! -L "$work/recode" ] ||
    fail "the archive has no recode program as a plain file. Nothing was installed."
  fetch_app

  mkdir -p "$INSTALL_DIR"
  chmod 755 "$work/recode"
  # Moving from there can copy across volumes. Only the final rename replaces the command.
  [ ! -d "$INSTALL_DIR/recode" ] || fail "$INSTALL_DIR/recode is a directory."
  staged=$(mktemp -d "$INSTALL_DIR/.recode.XXXXXXXX")
  mv "$work/recode" "$staged/recode"
  mv "$staged/recode" "$INSTALL_DIR/recode"
  say "Installed $("$INSTALL_DIR/recode" --version 2>/dev/null || echo recode) to $INSTALL_DIR/recode"
  if [ "$has_app" = 1 ]; then
    if install_app; then
      say "Installed the Recodeing app to $APP_DIR/Recodeing.app"
    else
      has_app=0
      say "Could not install the Recodeing app into $APP_DIR. The command is installed; run the installer again to retry the app."
    fi
  fi
  [ -z "$app_note" ] || say "$app_note"
  setup_path
  next_steps
}

cleanup() {
  rm -rf "$work"
  if [ -n "$staged" ]; then rm -rf "$staged"; fi
  # A failed rollback may have left the only working copy here.
  if [ -n "$app_stage" ] && [ ! -e "$app_stage/previous" ] && [ ! -L "$app_stage/previous" ]; then
    rm -rf "$app_stage"
  fi
}

main "$@"
