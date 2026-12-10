#!/bin/sh
# Installs the latest Recodeing release with this checkout's install.sh, the way a new user does,
# and checks what they would find afterwards. CI runs it as a new user in fresh Linux containers
# and as a new macOS user (.github/workflows/install-clean.yml).
#
#   sh tests/install/clean-machine.sh VERSION STARTUP_FILE NEW_SHELL
#
#   VERSION       the version the latest release should install, such as 1.5.5
#   STARTUP_FILE  the shell startup file the installer should add the PATH line to
#   NEW_SHELL     a command that starts the user's shell the way a new terminal does and runs the
#                 one argument after it, such as 'bash -ic' or 'zsh -ic'
#
# Limits: it downloads the real release from GitHub, so it needs the network, and it changes the
# account it runs as (~/.local/bin, the startup file and, on a Mac, ~/Applications). Run it only
# as a throwaway user. It checks the newest published release, not a build of this checkout.
set -eu

[ $# -eq 3 ] || { echo "usage: clean-machine.sh VERSION STARTUP_FILE NEW_SHELL" >&2; exit 2; }
want=$1
startup=$2
new_shell=$3
here=$(cd "$(dirname "$0")" && pwd)
installer="$here/../../install.sh"
bin="$HOME/.local/bin/recode"
log=$(mktemp)
trap 'rm -f "$log"' EXIT

fail() { printf 'not ok - %s\n' "$*" >&2; exit 1; }
ok() { printf 'ok - %s\n' "$*"; }
path_lines() { # how many lines of the startup file mention .local/bin; 0 when it doesn't exist
  if [ -f "$startup" ]; then grep -c '\.local/bin' "$startup" || true; else echo 0; fi
}

# The account must be new: nothing installed, and nothing that already puts the folder on PATH.
[ ! -e "$bin" ] || fail "$bin already exists, so this is not a clean account"
[ "$(path_lines)" = 0 ] || fail "$startup already mentions .local/bin, so this is not a clean account"
ok "the account starts clean ($(id -un), shell ${SHELL:-unset})"

sh "$installer" >"$log" 2>&1 || { cat "$log"; fail "install.sh exited with an error"; }
cat "$log"
ok "install.sh finished"

got=$("$bin" --version)
[ "$got" = "recode $want" ] || fail "$bin --version printed '$got', expected 'recode $want'"
ok "$bin is version $want"

"$bin" --help >/dev/null || fail "$bin --help exited with an error"
ok "recode --help runs"

[ "$(path_lines)" = 1 ] || fail "$startup should have one PATH line for .local/bin, has $(path_lines)"
found=$($new_shell 'command -v recode' 2>/dev/null | tail -n 1)
[ "$found" = "$bin" ] || fail "a new shell ($new_shell) finds '$found' for recode, expected $bin"
ok "a new terminal finds recode through $startup"

sh "$installer" >"$log" 2>&1 || { cat "$log"; fail "a second install.sh run exited with an error"; }
grep -q 'already added to PATH' "$log" || { cat "$log"; fail "a second run did not say the PATH line was already there"; }
[ "$(path_lines)" = 1 ] || fail "a second run left $(path_lines) PATH lines in $startup"
ok "a second run installs again and adds no second PATH line"

if [ "$(uname -s)" = Darwin ]; then
  app="$HOME/Applications/Recodeing.app"
  app_version=$("$app/Contents/MacOS/recode" --version)
  [ "$app_version" = "recode $want" ] || fail "the app's recode printed '$app_version', expected 'recode $want'"
  codesign --verify --deep --strict "$app" || fail "codesign does not accept $app"
  ok "the Mac app is in ~/Applications, version $want, and its signature checks out"
fi
