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
// the Mac app. `badAppSum` writes a checksum that does not match the app archive. `linked`
// ("cli" or "app") ships a symlink in place of `recode` or Recodeing.app, pointing at `victim`.
function makeRelease(
  root,
  machine,
  { app = true, badAppSum = false, version = "9.9.9", linked = null } = {},
) {
  const release = path.join(root, "release");
  const stage = path.join(root, "stage");
  fs.mkdirSync(release, { recursive: true });
  fs.mkdirSync(stage, { recursive: true });
  const victim = path.join(root, "victim");
  fs.mkdirSync(path.join(victim, "Contents", "MacOS"), { recursive: true });
  fs.writeFileSync(path.join(victim, "Contents", "MacOS", "recode"), "#!/bin/sh\n", { mode: 0o700 });
  fs.writeFileSync(path.join(victim, "secret"), "key", { mode: 0o600 });
  if (linked === "cli") {
    fs.symlinkSync(path.join(victim, "secret"), path.join(stage, "recode"));
  } else {
    fs.writeFileSync(path.join(stage, "recode"), `#!/bin/sh\necho "recode ${version}"\n`, {
      mode: 0o755,
    });
  }
  const cli = path.join(release, `recode-${machine.target}.tar.gz`);
  tarDir(stage, "recode", cli);
  fs.writeFileSync(path.join(release, `recode-${machine.target}.sha256`), `${sha256(cli)}  x\n`);
  if (app && linked === "app") {
    fs.symlinkSync(victim, path.join(stage, "Recodeing.app"));
  } else if (app) {
    const macos = path.join(stage, "Recodeing.app", "Contents", "MacOS");
    fs.mkdirSync(macos, { recursive: true });
    fs.writeFileSync(path.join(macos, "Recodeing"), "#!/bin/sh\n", { mode: 0o755 });
    fs.writeFileSync(path.join(macos, "recode"), `#!/bin/sh\necho "recode ${version}"\n`, {
      mode: 0o755,
    });
    fs.writeFileSync(path.join(stage, "Recodeing.app", "Contents", "Info.plist"), version);
  }
  if (app) {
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
    cwd: root,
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
// What the installer left in the home folder of what it downloaded.
const unpacked = (home) => fs.readdirSync(home).filter((name) => name.startsWith(".recode"));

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
  assert.match(first.out, /Done\. Run `recode` in a project folder\.\n?$/);
  assert.doesNotMatch(first.out, /recode setup|--demo/);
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
  assert.match(r.out, /Done\. Run `recode` in a project folder, or open Recodeing from your Applications folder\./);
  assert.doesNotMatch(r.out, /--demo/);
  assert.ok(fs.existsSync(path.join(home, ".local", "bin", "recode")));
});

// Interrupt just the installer launched here. The surrounding test runner shares no signals.
function interruptedInstall(root, home, release, commands) {
  const bin = fakeUname(root, MAC);
  for (const [name, body] of Object.entries(commands)) {
    fs.writeFileSync(path.join(bin, name), "#!/bin/sh\nset -eu\n" + body, { mode: 0o755 });
  }
  return spawnSync("sh", ["-c", 'export INSTALLER_PID=$$; exec sh "$1"', "test", INSTALL_SH], {
    cwd: root,
    env: {
      HOME: home,
      PATH: [bin, "/usr/bin", "/bin"].join(":"),
      TMPDIR: root,
      SHELL: "/bin/bash",
      RECODE_DOWNLOAD_URL: `file://${release}`,
    },
    encoding: "utf8",
    timeout: 30_000,
  });
}

test("an interrupted command copy leaves the installed command intact", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC);
  const bin = path.join(home, ".local", "bin");
  fs.mkdirSync(bin, { recursive: true });
  fs.writeFileSync(path.join(bin, "recode"), "original", { mode: 0o755 });
  // Model a cross-filesystem move stopped after the first few bytes.
  const stopped = interruptedInstall(root, home, release, {
    mv: `case "$1" in
  */.recode-install.*/recode) head -c 5 "$1" > "$2"; kill -TERM "$INSTALLER_PID" ;;
  *) exec /bin/mv "$@" ;;
esac
`,
  });
  assert.equal(stopped.status, 143, stopped.stderr);
  assert.equal(read(path.join(bin, "recode")), "original");
  assert.deepEqual(fs.readdirSync(bin), ["recode"]);
  assert.deepEqual(unpacked(home), []);
});

test("what was checked is not unpacked in the folder for temporary files, where a command of an agent can change it", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC);
  const tools = path.join(root, "tools");
  const seen = path.join(root, "unpacked-in");
  fs.mkdirSync(tools);
  fs.writeFileSync(
    path.join(tools, "tar"),
    `#!/bin/sh\necho "$4" >> '${seen}'\nexec /usr/bin/tar "$@"\n`,
    { mode: 0o755 },
  );

  const r = install({ root, home, machine: MAC, release, extraPath: [tools] });

  assert.equal(r.status, 0, r.err);
  const folders = read(seen).trim().split("\n");
  assert.equal(folders.length, 2);
  for (const folder of folders) assert.ok(folder.startsWith(`${home}/`), folder);
  assert.deepEqual(unpacked(home), []);
});

test("a home folder that takes no new folder does not stop the install", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, LINUX, { app: false });
  const bin = path.join(root, "bin");
  fs.chmodSync(home, 0o500);

  const r = install({ root, home, machine: LINUX, release, env: { RECODE_INSTALL_DIR: bin } });

  fs.chmodSync(home, 0o700);
  assert.equal(r.status, 0, r.err);
  assert.deepEqual(fs.readdirSync(bin), ["recode"]);
});

test("an interrupted app replacement leaves a working copy in Applications", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC);
  const apps = path.join(home, "Applications");
  const app = path.join(apps, "Recodeing.app");
  fs.mkdirSync(app, { recursive: true });
  // Send TERM as soon as the previous bundle leaves its usual path.
  const stopped = interruptedInstall(root, home, release, {
    rm: `/bin/rm "$@"
case "$*" in *"/Applications/Recodeing.app") kill -TERM "$INSTALLER_PID" ;; esac
`,
    mv: `/bin/mv "$@"
case "$1" in */Applications/Recodeing.app) kill -TERM "$INSTALLER_PID" ;; esac
`,
  });
  assert.equal(stopped.status, 143, stopped.stderr);
  assert.ok(fs.existsSync(path.join(app, "Contents", "MacOS", "recode")));
  assert.deepEqual(fs.readdirSync(apps), ["Recodeing.app"]);
});

// The dashboard starts the installer in a group of its own and ends that whole group when it closes.
test("a stop of the installer and all that it started leaves the app and the command whole", () => {
  for (const moment of ["command", "app"]) {
    const { root, home } = scratch();
    const release = makeRelease(root, MAC);
    const app = path.join(home, "Applications", "Recodeing.app");
    const bin = path.join(home, ".local", "bin");
    assert.equal(install({ root, home, machine: MAC, release }).status, 0);
    const before = read(path.join(bin, "recode"));
    const fake = fakeUname(root, MAC);
    const slow = {
      command: `case "$1" in
  */.recode-install.*/recode) head -c 5 "$1" > "$2"; kill -TERM 0 ;;
  *) exec /bin/mv "$@" ;;
esac
`,
      app: `/bin/mv "$@"
case "$1" in */Applications/Recodeing.app) kill -TERM 0 ;; esac
`,
    };
    fs.writeFileSync(path.join(fake, "mv"), "#!/bin/sh\n" + slow[moment], { mode: 0o755 });
    const ownGroup = "setpgrp(0, 0); exec @ARGV or die";
    const stopped = spawnSync("perl", ["-e", ownGroup, "sh", INSTALL_SH], {
      cwd: root,
      env: {
        HOME: home,
        PATH: [fake, "/usr/bin", "/bin"].join(":"),
        TMPDIR: root,
        SHELL: "/bin/bash",
        RECODE_DOWNLOAD_URL: `file://${release}`,
      },
      encoding: "utf8",
      timeout: 30_000,
    });

    assert.equal(stopped.status, 143, `${moment}: ${stopped.stderr}`);
    assert.ok(fs.existsSync(path.join(app, "Contents", "MacOS", "recode")), `${moment}: no app`);
    assert.deepEqual(fs.readdirSync(path.dirname(app)), ["Recodeing.app"], moment);
    assert.equal(read(path.join(bin, "recode")), before, moment);
    assert.deepEqual(fs.readdirSync(bin), ["recode"], moment);
    assert.deepEqual(unpacked(home), [], moment);
  }
});

test("a failed final app move restores the previous bundle", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC);
  const apps = path.join(home, "Applications");
  const app = path.join(apps, "Recodeing.app");
  fs.mkdirSync(app, { recursive: true });
  fs.writeFileSync(path.join(app, "old"), "original");
  const result = interruptedInstall(root, home, release, {
    mv: `case "$2" in
  */Applications/Recodeing.app) case "$1" in */previous) ;; *) exit 1 ;; esac ;;
esac
exec /bin/mv "$@"
`,
  });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /Could not install the Recodeing app/);
  assert.equal(read(path.join(app, "old")), "original");
  assert.deepEqual(fs.readdirSync(apps), ["Recodeing.app"]);
});

test("a failed rollback preserves the previous app and names its recovery path", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC);
  const apps = path.join(home, "Applications");
  const app = path.join(apps, "Recodeing.app");
  const recovery = path.join(apps, ".Recodeing.app.installing", "previous");
  fs.mkdirSync(app, { recursive: true });
  fs.writeFileSync(path.join(app, "old"), "original");
  const result = interruptedInstall(root, home, release, {
    mv: `case "$2" in */Applications/Recodeing.app) exit 1 ;; esac
exec /bin/mv "$@"
`,
  });
  assert.equal(result.status, 0, result.stderr);
  assert.ok(result.stdout.includes(recovery));
  assert.equal(read(path.join(recovery, "old")), "original");
});

test("a directory in place of the command stays intact", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC);
  const command = path.join(home, ".local", "bin", "recode");
  fs.mkdirSync(command, { recursive: true });
  const result = install({ root, home, machine: MAC, release });
  assert.equal(result.status, 1, result.err);
  assert.match(result.err, /recode is a directory/);
  assert.deepEqual(fs.readdirSync(command), []);
});

test("another app install's staging directory stays untouched", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC);
  const stage = path.join(home, "Applications", ".Recodeing.app.installing");
  fs.mkdirSync(stage, { recursive: true });
  fs.writeFileSync(path.join(stage, "keep"), "original");
  const result = install({ root, home, machine: MAC, release });
  assert.equal(result.status, 0, result.err);
  assert.equal(read(path.join(stage, "keep")), "original");
  assert.match(result.out, /Could not install the Recodeing app/);
});

test("an early exit leaves folders named by the caller's environment alone", () => {
  const { root, home } = scratch();
  const keep = path.join(root, "keep");
  fs.mkdirSync(keep);
  fs.writeFileSync(path.join(keep, "work"), "original");
  const result = install({
    root, home, machine: MAC, release: path.join(root, "missing"),
    env: { staged: keep, app_stage: keep, work: keep },
  });
  assert.equal(result.status, 1, result.err);
  assert.equal(read(path.join(keep, "work")), "original");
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

test("a command archive that fails its checksum stops the install before anything is installed", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, LINUX, { app: false });
  fs.writeFileSync(path.join(release, `recode-${LINUX.target}.sha256`), `${"0".repeat(64)}  x\n`);

  const r = install({ root, home, machine: LINUX, release });

  assert.notEqual(r.status, 0);
  assert.match(r.err, /recode: checksum does not match/);
  assert.match(r.err, /Nothing was installed/);
  assert.deepEqual(fs.readdirSync(home), []);
});

test("a release without the command's archive stops and names the address it could not download", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, LINUX, { app: false });
  fs.rmSync(path.join(release, `recode-${LINUX.target}.tar.gz`));

  const r = install({ root, home, machine: LINUX, release });

  assert.notEqual(r.status, 0);
  assert.match(r.err, new RegExp(`could not download file://.*recode-${LINUX.target}\\.tar\\.gz`));
  assert.deepEqual(fs.readdirSync(home), []);
});

test("an install folder that isn't an absolute path, or that has a ':', is refused before anything happens", () => {
  for (const dir of ["bin", "~/bin", "/opt/a:b"]) {
    const { root, home } = scratch();
    const release = makeRelease(root, LINUX, { app: false });

    const r = install({ root, home, machine: LINUX, release, env: { RECODE_INSTALL_DIR: dir } });

    assert.notEqual(r.status, 0, dir);
    assert.match(r.err, /RECODE_INSTALL_DIR/, dir);
    assert.match(r.err, /Nothing was installed/, dir);
    assert.deepEqual(fs.readdirSync(home), [], dir);
    assert.ok(!fs.existsSync(path.join(root, "bin")), dir);
  }
});

test("a symlink where the archive should hold recode or the app is refused, and its target is left alone", () => {
  const cli = scratch();
  const app = scratch();
  const cliRelease = makeRelease(cli.root, LINUX, { app: false, linked: "cli" });
  const appRelease = makeRelease(app.root, MAC, { linked: "app" });

  const c = install({ ...cli, machine: LINUX, release: cliRelease });
  const a = install({ ...app, machine: MAC, release: appRelease });

  assert.notEqual(c.status, 0);
  assert.match(c.err, /Nothing was installed/);
  assert.equal(fs.statSync(path.join(cli.root, "victim", "secret")).mode & 0o777, 0o600);
  assert.notEqual(a.status, 0);
  assert.match(a.err, /Nothing was installed/);
  assert.deepEqual(fs.readdirSync(cli.home), []);
  assert.deepEqual(fs.readdirSync(app.home), []);
});

test("a download from somewhere other than GitHub says where it comes from", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, LINUX, { app: false });

  const r = install({ root, home, machine: LINUX, release });

  assert.equal(r.status, 0, r.err);
  assert.match(r.out, new RegExp(`from file://${release} \\(set by RECODE_DOWNLOAD_URL\\)`));
});

test("bash on a Mac adds to the login file it already reads, so an existing .profile keeps loading", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC, { app: false });
  fs.writeFileSync(path.join(home, ".profile"), "# mine\n");

  const r = install({ root, home, machine: MAC, release, env: { SHELL: "/bin/bash" } });

  assert.equal(r.status, 0, r.err);
  assert.ok(!fs.existsSync(path.join(home, ".bash_profile")));
  assert.match(read(path.join(home, ".profile")), /^# mine\n[\s\S]*export PATH=/);
});

test("an app that can't be installed still leaves the command installed, on PATH, and says so", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC);
  fs.writeFileSync(path.join(home, "Applications"), "not a folder");

  const r = install({ root, home, machine: MAC, release, env: { SHELL: "/bin/zsh" } });

  assert.equal(r.status, 0, r.err);
  assert.ok(fs.existsSync(path.join(home, ".local", "bin", "recode")));
  assert.match(read(path.join(home, ".zshrc")), /export PATH=/);
  assert.match(r.out, /Could not install the Recodeing app/);
  assert.doesNotMatch(r.out, /Installed the Recodeing app/);
});

test("a PATH entry with a trailing slash counts as the install folder", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, LINUX, { app: false });

  const r = install({
    root, home, machine: LINUX, release,
    extraPath: [`${path.join(home, ".local", "bin")}/`],
  });

  assert.equal(r.status, 0, r.err);
  assert.equal(read(path.join(home, ".bashrc")), "");
});

test("RECODE_APP_DIR updates Recodeing.app in a custom Applications folder on macOS", () => {
  const { root, home } = scratch();
  const release = makeRelease(root, MAC, { version: "1.10.0" });
  const customApps = path.join(root, "CustomApps");
  fs.mkdirSync(path.join(customApps, "Recodeing.app", "Contents"), { recursive: true });
  fs.writeFileSync(path.join(customApps, "Recodeing.app", "Contents", "Info.plist"), "1.8.0");

  const r = install({
    root,
    home,
    machine: MAC,
    release,
    env: { RECODE_APP_DIR: customApps, RECODE_NO_MODIFY_PATH: "1" },
  });

  assert.equal(r.status, 0, r.err);
  assert.equal(read(path.join(customApps, "Recodeing.app", "Contents", "Info.plist")), "1.10.0");
  assert.ok(!fs.existsSync(path.join(home, "Applications", "Recodeing.app")));
});

test("every published release starts the clean-install check", () => {
  // A release made with github.token starts no workflow through a `release` trigger, so the
  // release workflow itself must ask for the run, with only the permission that needs.
  const dir = path.join(__dirname, "..", ".github", "workflows");
  const release = fs.readFileSync(path.join(dir, "release.yml"), "utf8");
  const job = release.slice(release.indexOf("\n  install-clean:\n"));
  assert.ok(job.length > 1, "release.yml has an install-clean job");
  assert.match(job, /\n {4}needs: release\n/);
  assert.match(job, /\n {6}actions: write\b/);
  assert.match(job, /gh workflow run install-clean\.yml --repo "\$GITHUB_REPOSITORY" --ref main/);
  const clean = fs.readFileSync(path.join(dir, "install-clean.yml"), "utf8");
  assert.match(clean, /\n {2}workflow_dispatch:/);
  assert.doesNotMatch(clean, /\n {2}release:/, "a release trigger that can never fire");
});

test("Windows PowerShell installer verifies SHA-256, checks WSL2, and writes recode.cmd shims", () => {
  const ps1 = fs.readFileSync(path.join(__dirname, "..", "install.ps1"), "utf8");
  assert.match(ps1, /Get-FileHash -Path \$ArchivePath -Algorithm SHA256/);
  assert.match(ps1, /SHA-256 mismatch for \$ArchiveName/);
  assert.match(ps1, /wsl\.exe/);
  assert.match(ps1, /recode\.cmd/);
  assert.match(ps1, /RECODE_NO_MODIFY_PATH/);
});

test("npx recodeing launcher maps win32 x64 and arm64 to verified WSL2 musl targets", async () => {
  const { pathToFileURL } = require("node:url");
  const launcherUrl = pathToFileURL(
    path.join(__dirname, "..", "packages", "recodeing", "bin", "recode.mjs")
  ).href;
  const mod = await import(launcherUrl);
  assert.equal(mod.targetTriple("win32", "x64"), "x86_64-unknown-linux-musl");
  assert.equal(mod.targetTriple("win32", "arm64"), "aarch64-unknown-linux-musl");
  assert.deepEqual(
    mod.buildWslInvocation("/home/u/.cache/recode", "C:\\proj", ["dashboard"], "Ubuntu"),
    ["-d", "Ubuntu", "--cd", "C:\\proj", "--", "/home/u/.cache/recode", "dashboard"]
  );
});
