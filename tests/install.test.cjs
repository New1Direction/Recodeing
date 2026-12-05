// install.sh, run the way people run it (`sh install.sh`) against a release on disk.
// Each test gets its own scratch home, a fake `uname` for the machine it pretends to be, and a
// PATH of only that and the system folders, so nothing here reads the real home or the network.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const INSTALL_SH = path.join(__dirname, "..", "install.sh");
const MAC = { os: "Darwin", arch: "arm64", target: "aarch64-apple-darwin" };
const LINUX = { os: "Linux", arch: "x86_64", target: "x86_64-unknown-linux-musl" };

function sha256(file) {
  return require("node:crypto").createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

function tarDir(srcParent, entry, out) {
  const r = spawnSync("tar", ["-czf", out, "-C", srcParent, entry], {
    env: { ...process.env, COPYFILE_DISABLE: "1" },
  });
  assert.equal(r.status, 0, String(r.stderr));
}

// A release folder like the GitHub one: the command for `machine`, and, unless `app` is false,
// the Mac app. `badAppSum` writes a checksum that does not match the app archive.
function makeRelease(root, machine, { app = true, badAppSum = false, version = "9.9.9" } = {}) {
  const release = path.join(root, "release");
  const stage = path.join(root, "stage");
  fs.mkdirSync(release, { recursive: true });
  fs.mkdirSync(stage, { recursive: true });
  fs.writeFileSync(path.join(stage, "recode"), `#!/bin/sh\necho "recode ${version}"\n`, {
    mode: 0o755,
  });
  const cli = path.join(release, `recode-${machine.target}.tar.gz`);
  tarDir(stage, "recode", cli);
  fs.writeFileSync(path.join(release, `recode-${machine.target}.sha256`), `${sha256(cli)}  x\n`);
  if (app) {
    const macos = path.join(stage, "Recodeing.app", "Contents", "MacOS");
    fs.mkdirSync(macos, { recursive: true });
    fs.writeFileSync(path.join(macos, "Recodeing"), "#!/bin/sh\n", { mode: 0o755 });
    fs.writeFileSync(path.join(macos, "recode"), `#!/bin/sh\necho "recode ${version}"\n`, {
      mode: 0o755,
    });
    fs.writeFileSync(path.join(stage, "Recodeing.app", "Contents", "Info.plist"), version);
    const archive = path.join(release, `recode-app-${machine.target}.tar.gz`);
    tarDir(stage, "Recodeing.app", archive);
    const sum = badAppSum ? "0".repeat(64) : sha256(archive);
    fs.writeFileSync(path.join(release, `recode-app-${machine.target}.sha256`), `${sum}  x\n`);
  }
  return release;
}

function scratch() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "recode-install-test-"));
  const home = path.join(root, "home");
  fs.mkdirSync(home);
  return { root, home };
}

function fakeUname(root, machine) {
  const bin = path.join(root, "fakebin");
  fs.mkdirSync(bin, { recursive: true });
  fs.writeFileSync(
    path.join(bin, "uname"),
    `#!/bin/sh\ncase "$1" in -s) echo ${machine.os} ;; -m) echo ${machine.arch} ;; *) echo ${machine.os} ;; esac\n`,
    { mode: 0o755 },
  );
  return bin;
}

function install({ root, home, machine, release, env = {}, extraPath = [] }) {
  const fakebin = fakeUname(root, machine);
  const r = spawnSync("sh", [INSTALL_SH], {
    env: {
      HOME: home,
      PATH: [...extraPath, fakebin, "/usr/bin", "/bin"].join(":"),
      TMPDIR: root,
      SHELL: "/bin/bash",
      RECODE_DOWNLOAD_URL: `file://${release}`,
      ...env,
    },
    encoding: "utf8",
  });
  return { status: r.status, out: r.stdout, err: r.stderr };
}

const read = (file) => (fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "");
const count = (text, part) => text.split(part).length - 1;

test("installs recode, puts its folder on PATH in the shell's profile once, and says what to run next", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, LINUX, { app: false });
  const bin = path.join(home, ".local", "bin");

  const first = install({ root, home, machine: LINUX, release });
  const second = install({ root, home, machine: LINUX, release });

  assert.equal(first.status, 0, first.err);
  assert.equal(second.status, 0, second.err);
  assert.match(first.out, new RegExp(`Installed recode 9\\.9\\.9 to ${bin}/recode`));
  const bashrc = read(path.join(home, ".bashrc"));
  assert.equal(count(bashrc, `export PATH="${bin}:$PATH"`), 1, bashrc);
  assert.match(first.out, new RegExp(`Added ${bin} to your PATH in ${home}/\\.bashrc`));
  assert.match(first.out, /Open a new terminal/);
  assert.match(first.out, /recode setup +connect a model/);
  assert.match(first.out, /recode dashboard --demo/);
  assert.doesNotMatch(first.out, /Applications/);
});

test("zsh keeps its PATH line in .zshrc, fish in its own conf.d file", () => {
  const zsh = scratch();
  const fish = scratch();
  const bin = (home) => path.join(home, ".local", "bin");

  const z = install({
    ...zsh,
    machine: LINUX,
    release: makeRelease(zsh.root, LINUX, { app: false }),
    env: { SHELL: "/bin/zsh" },
  });
  const f = install({
    ...fish,
    machine: LINUX,
    release: makeRelease(fish.root, LINUX, { app: false }),
    env: { SHELL: "/usr/bin/fish" },
  });

  assert.equal(z.status, 0, z.err);
  assert.equal(f.status, 0, f.err);
  assert.match(read(path.join(zsh.home, ".zshrc")), new RegExp(`export PATH="${bin(zsh.home)}:\\$PATH"`));
  assert.equal(read(path.join(zsh.home, ".bashrc")), "");
  const fishConf = read(path.join(fish.home, ".config", "fish", "conf.d", "recode.fish"));
  assert.match(fishConf, new RegExp(`fish_add_path "${bin(fish.home)}"`));
});

test("RECODE_NO_MODIFY_PATH=1 leaves shell files alone and shows the line to add", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, LINUX, { app: false });

  const r = install({ root, home, machine: LINUX, release, env: { RECODE_NO_MODIFY_PATH: "1" } });

  assert.equal(r.status, 0, r.err);
  assert.deepEqual(fs.readdirSync(home).sort(), [".local"]);
  assert.match(r.out, /is not on your PATH/);
  assert.match(r.out, /export PATH=/);
});

test("a folder already on PATH needs no change to any shell file", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, LINUX, { app: false });
  const bin = path.join(home, ".local", "bin");

  const r = install({ root, home, machine: LINUX, release, extraPath: [bin] });

  assert.equal(r.status, 0, r.err);
  assert.equal(read(path.join(home, ".bashrc")), "");
  assert.doesNotMatch(r.out, /PATH/);
  assert.doesNotMatch(r.out, /Open a new terminal/);
});

test("a folder name a shell would expand is never written into a shell file", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, LINUX, { app: false });
  const odd = path.join(root, "bin$(touch pwned)");

  const r = install({ root, home, machine: LINUX, release, env: { RECODE_INSTALL_DIR: odd } });

  assert.equal(r.status, 0, r.err);
  assert.ok(fs.existsSync(path.join(odd, "recode")));
  assert.equal(read(path.join(home, ".bashrc")), "");
  assert.match(r.out, /is not on your PATH/);
});

test("on a Mac it also installs the app into ~/Applications, replacing an older copy", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC);
  const app = path.join(home, "Applications", "Recodeing.app");
  fs.mkdirSync(path.join(app, "Contents"), { recursive: true });
  fs.writeFileSync(path.join(app, "Contents", "Info.plist"), "old");
  fs.writeFileSync(path.join(app, "Contents", "stale-file"), "old");

  const r = install({ root, home, machine: MAC, release, env: { SHELL: "/bin/zsh" } });

  assert.equal(r.status, 0, r.err);
  assert.equal(read(path.join(app, "Contents", "Info.plist")), "9.9.9");
  assert.ok(!fs.existsSync(path.join(app, "Contents", "stale-file")));
  assert.ok(fs.statSync(path.join(app, "Contents", "MacOS", "Recodeing")).mode & 0o100);
  assert.match(r.out, new RegExp(`Installed the Recodeing app to ${app}`));
  assert.match(r.out, /recode desktop --demo/);
  assert.match(r.out, /Applications folder/);
  assert.match(r.out, /opens the demo until you give it a\s+project and a model/);
  assert.match(r.out, /docs\/DASHBOARD\.md#the-mac-app/);
  assert.ok(fs.existsSync(path.join(home, ".local", "bin", "recode")));
});

test("RECODE_NO_APP=1 installs only the command on a Mac", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC);

  const r = install({ root, home, machine: MAC, release, env: { RECODE_NO_APP: "1" } });

  assert.equal(r.status, 0, r.err);
  assert.ok(!fs.existsSync(path.join(home, "Applications")));
  assert.doesNotMatch(r.out, /Installed the Recodeing app/);
});

test("a release without the Mac app still installs the command, and says the app was skipped", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC, { app: false });

  const r = install({ root, home, machine: MAC, release });

  assert.equal(r.status, 0, r.err);
  assert.ok(fs.existsSync(path.join(home, ".local", "bin", "recode")));
  assert.ok(!fs.existsSync(path.join(home, "Applications")));
  assert.match(r.out, /no Mac app/);
});

test("a Mac app that fails its checksum stops the install before anything is installed", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC, { badAppSum: true });

  const r = install({ root, home, machine: MAC, release });

  assert.notEqual(r.status, 0);
  assert.match(r.err, /checksum does not match/);
  assert.match(r.err, /Nothing was installed/);
  assert.ok(!fs.existsSync(path.join(home, ".local", "bin", "recode")));
  assert.deepEqual(fs.readdirSync(home), []);
});

test("the Getting Started guide works from an install: no checkout paths, and its mock is the example", () => {
  const guide = fs.readFileSync(path.join(__dirname, "..", "docs", "GETTING_STARTED.md"), "utf8");
  const example = fs.readFileSync(path.join(__dirname, "..", "examples", "mock-swarm.json"), "utf8");

  const inline = guide.match(/cat > "\$RECODE_DEMO\.mock\.json" <<'EOF'\n([\s\S]*?)\nEOF\n/);

  assert.doesNotMatch(guide, /RECODE_BIN|RECODE_CHECKOUT/);
  assert.ok(inline, "the guide writes its mock file inline");
  assert.deepEqual(JSON.parse(inline[1]), JSON.parse(example));
  assert.ok(guide.includes(fs.readFileSync(INSTALL_SH, "utf8").match(/curl -fsSL \S+ \| sh/)[0]));
});
