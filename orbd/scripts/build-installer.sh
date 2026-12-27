#!/usr/bin/env bash
# Build locally; never install, publish, or run package maintainer hooks.
set -euo pipefail
root=$(realpath "$(dirname "$0")/..")
cd "$root"
test "$(uname -s)" = Linux
case $(uname -m) in x86_64) arch=amd64;; aarch64) arch=arm64;; *) echo 'Unsupported architecture' >&2; exit 1;; esac
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --locked --release -p orbd --bin orbd
target_dir=$(cargo metadata --locked --offline --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
install -d "$stage/DEBIAN" "$stage/usr/bin" "$stage/usr/lib/imorb/bin" "$stage/usr/share/applications" "$stage/usr/share/doc/imorb/licenses"
install -m 0755 "$target_dir/release/orbd" "$stage/usr/lib/imorb/orbd"
install -m 0755 packaging/imorb "$stage/usr/bin/imorb"
ln -s ../lib/imorb/orbd "$stage/usr/bin/orbd"
install -m 0755 packaging/prepare packaging/configure-host "$stage/usr/lib/imorb/"
install -m 0755 packaging/docker "$stage/usr/lib/imorb/bin/docker"
sed 's|Exec=orbd app|Exec=/usr/bin/imorb|' ImOrb.desktop > "$stage/usr/share/applications/ImOrb.desktop"
install -m 0644 docs/installation.md "$stage/usr/share/doc/imorb/installation.md"
install -m 0644 agent/skills/LICENSE "$stage/usr/share/doc/imorb/licenses/contractor-skills-MIT"
# Keep dependency declarations and upstream notices with the native binary.
target=$(rustc -vV | sed -n 's/^host: //p')
cargo metadata --locked --offline --format-version 1 --filter-platform "$target" > "$stage/usr/share/doc/imorb/cargo-metadata.json"
python3 - "$stage" <<'PY'
import json, pathlib, shutil, sys
root = pathlib.Path(sys.argv[1]) / 'usr/share/doc/imorb'
metadata = json.loads((root / 'cargo-metadata.json').read_text())
notices = []
for package in metadata['packages']:
    if package['source'] is None:
        continue
    name = f"{package['name']}-{package['version']}"
    notices.append(f"{name}: {package['license'] or 'See upstream license files'}")
    source = pathlib.Path(package['manifest_path']).parent
    candidates = [p for p in source.iterdir() if p.name.upper().startswith(('LICENSE', 'COPYING', 'NOTICE'))]
    if package.get('license_file'):
        candidates.append(source / package['license_file'])
    dest = root / 'licenses' / name
    dest.mkdir(exist_ok=True)
    for path in candidates:
        if path.is_file():
            shutil.copyfile(path, dest / path.name)
        elif path.is_dir():
            shutil.copytree(path, dest / path.name, dirs_exist_ok=True)
(root / 'THIRD-PARTY.txt').write_text('\n'.join(notices) + '\n')
# Do not ship builder paths or environment metadata.
(root / 'cargo-metadata.json').unlink()
PY
# Conservative host libc floor: never claim compatibility older than the builder.
glibc=$(getconf GNU_LIBC_VERSION | awk '{print $2}')
cat > "$stage/DEBIAN/control" <<EOF
Package: imorb
Version: $version
Architecture: $arch
Maintainer: ImOrb maintainers
Depends: libc6 (>= $glibc), libgcc-s1, libstdc++6, python3 (>= 3.11), docker.io | docker-ce, nftables, sudo, passwd, kmod, iproute2, git, xdg-utils, pkexec, ca-certificates
Recommends: systemd-sysv
Description: Private browser-based coding workbench with isolated Docker workspaces
 Open ImOrb from the applications menu to finish explicitly authorized host
 setup, connect a provider and start bounded, independently verified tasks.
 No provider credentials, model calls or network downloads in package hooks.
EOF
mkdir -p target/installer
out="$root/target/installer/imorb_${version}_${arch}.deb"
dpkg-deb --root-owner-group --build "$stage" "$out"
digest=$(sha256sum "$out")
printf '%s  %s\n' "${digest%% *}" "${out##*/}" > "$out.sha256"
printf '\nBuilt (not installed or published): %s\n' "$out"
