// The Mac release signing switch (scripts/macos-signing.sh mode) and the refusals of the signing
// scripts, run without any Apple account, certificate or network. Nothing here touches a
// keychain: the keychain script is only run in the case where it must refuse before doing anything.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const ROOT = path.join(__dirname, "..");
const SIGNING = path.join(ROOT, "scripts", "macos-signing.sh");
const KEYCHAIN = path.join(ROOT, "scripts", "macos-ci-keychain.sh");
const PACKAGE_CLI = path.join(ROOT, "scripts", "package-macos-cli.sh");
const ENTITLEMENTS = path.join(ROOT, "packaging", "macos", "Recodeing.entitlements");
const RELEASE_YML = path.join(ROOT, ".github", "workflows", "release.yml");

// Well-formed but made-up values. None of them is a real secret.
const ALL_SECRETS = {
  APPLE_DEVELOPER_ID_CERT_P12_BASE64: "cDEyLWJ5dGVzLWZvci1hLXRlc3Q=",
  APPLE_DEVELOPER_ID_CERT_PASSWORD: "test-password-123",
  APPLE_TEAM_ID: "ABCDE12345",
  APPLE_NOTARY_KEY_P8_BASE64: "cDgta2V5LWZvci1hLXRlc3Q=",
  APPLE_NOTARY_KEY_ID: "KEY1234567",
  APPLE_NOTARY_ISSUER_ID: "57246542-96fe-1a63-e053-0824d011072a",
};
const NAMES = Object.keys(ALL_SECRETS);

// A scratch home and only PATH from the real environment, so no Apple variable, keychain setting
// or GitHub Actions marker from the machine running the tests leaks in.
function cleanEnv(extra = {}) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "recode-signing-test-"));
  return { PATH: process.env.PATH, HOME: home, ...extra };
}

function run(script, args, env) {
  const r = spawnSync("bash", [script, ...args], { env, encoding: "utf8" });
  return { status: r.status, stdout: r.stdout, stderr: r.stderr };
}

function mode(env) {
  return run(SIGNING, ["mode"], env);
}

function assertNoValuesPrinted(r) {
  for (const value of Object.values(ALL_SECRETS)) {
    assert.ok(!r.stdout.includes(value), `stdout must not contain a secret value`);
    assert.ok(!r.stderr.includes(value), `stderr must not contain a secret value`);
  }
}

test("with none of the secrets set, signing is ad hoc and one plain line says it was skipped", () => {
  const r = mode(cleanEnv());
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.stdout, "adhoc\n");
  const lines = r.stderr.trim().split("\n");
  assert.equal(lines.length, 1, r.stderr);
  assert.match(lines[0], /skipped/);
  assert.match(lines[0], /not set/);
});

test("secrets that GitHub renders as empty strings count as not set", () => {
  const empty = Object.fromEntries(NAMES.map((name) => [name, ""]));
  const r = mode(cleanEnv(empty));
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.stdout, "adhoc\n");
});

test("with all six secrets set, signing is Developer ID and no value is printed", () => {
  const r = mode(cleanEnv(ALL_SECRETS));
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.stdout, "developer-id\n");
  assertNoValuesPrinted(r);
});

test("with some but not all set, the release fails and names exactly the missing ones", () => {
  const some = {
    APPLE_TEAM_ID: ALL_SECRETS.APPLE_TEAM_ID,
    APPLE_NOTARY_KEY_ID: ALL_SECRETS.APPLE_NOTARY_KEY_ID,
  };
  const r = mode(cleanEnv(some));
  assert.equal(r.status, 1);
  assert.equal(r.stdout, "", "no mode is printed when the decision fails");
  for (const name of NAMES) {
    if (name in some) {
      assert.ok(!r.stderr.includes(name), `${name} is set and must not be named as missing`);
    } else {
      assert.ok(r.stderr.includes(name), `${name} is missing and must be named`);
    }
  }
  assert.doesNotMatch(r.stderr, /ad hoc as before/, "must not fall back to ad hoc");
  assertNoValuesPrinted(r);
});

for (const missing of NAMES) {
  test(`only ${missing} missing fails and names it`, () => {
    const env = { ...ALL_SECRETS };
    delete env[missing];
    const r = mode(cleanEnv(env));
    assert.equal(r.status, 1);
    assert.equal(r.stdout, "");
    assert.ok(r.stderr.includes(missing), r.stderr);
    for (const other of NAMES.filter((n) => n !== missing)) {
      assert.ok(!r.stderr.includes(other), `${other} is set and must not be named`);
    }
    assertNoValuesPrinted(r);
  });
}

test("one secret set to an empty string, the rest set, fails and names it", () => {
  const r = mode(cleanEnv({ ...ALL_SECRETS, APPLE_NOTARY_ISSUER_ID: "" }));
  assert.equal(r.status, 1);
  assert.match(r.stderr, /APPLE_NOTARY_ISSUER_ID/);
});

const MALFORMED = [
  ["APPLE_TEAM_ID", "abcde12345"],
  ["APPLE_TEAM_ID", "ABCDE1234"],
  ["APPLE_TEAM_ID", "ABCDE12345\n"],
  ["APPLE_NOTARY_KEY_ID", "KEY 123"],
  ["APPLE_NOTARY_KEY_ID", "../KEY"],
  ["APPLE_NOTARY_ISSUER_ID", "not-a-uuid"],
  ["APPLE_NOTARY_ISSUER_ID", "57246542-96fe-1a63-e053-0824d011072a-extra"],
];
for (const [name, bad] of MALFORMED) {
  test(`a malformed ${name} fails, names it and does not print it`, () => {
    const r = mode(cleanEnv({ ...ALL_SECRETS, [name]: bad }));
    assert.equal(r.status, 1);
    assert.equal(r.stdout, "");
    assert.ok(r.stderr.includes(name), r.stderr);
    assert.ok(!r.stderr.includes(bad.trim()), "the malformed value must not be printed");
    assertNoValuesPrinted(r);
  });
}

test("an unknown subcommand is a usage error", () => {
  const r = run(SIGNING, ["frobnicate"], cleanEnv());
  assert.equal(r.status, 2);
  assert.match(r.stderr, /usage/);
});

test("signing without RECODE_MAC_SIGN_IDENTITY refuses instead of signing ad hoc", () => {
  const r = run(SIGNING, ["sign", "app", "/nonexistent/Recodeing.app"], cleanEnv());
  assert.equal(r.status, 1);
  assert.match(r.stderr, /RECODE_MAC_SIGN_IDENTITY/);
});

test("notarizing without the key settings refuses and names each missing one", () => {
  const r = run(SIGNING, ["notarize", "/nonexistent/Recodeing.app"], cleanEnv());
  assert.equal(r.status, 1);
  for (const name of ["RECODE_NOTARY_KEY_FILE", "APPLE_NOTARY_KEY_ID", "APPLE_NOTARY_ISSUER_ID"]) {
    assert.ok(r.stderr.includes(name), `${name} must be named`);
  }
});

test("the keychain script refuses outside GitHub Actions before touching anything", () => {
  const env = cleanEnv({ ...ALL_SECRETS, RUNNER_TEMP: os.tmpdir() });
  for (const action of ["create", "delete"]) {
    const r = run(KEYCHAIN, [action], env);
    assert.equal(r.status, 1, `${action}: ${r.stderr}`);
    assert.match(r.stderr, /only in GitHub Actions/);
    assertNoValuesPrinted(r);
  }
});

test("packaging the signed command refuses a target that is not a Mac", () => {
  const r = run(PACKAGE_CLI, ["x86_64-unknown-linux-musl", "/bin/sh", os.tmpdir()], cleanEnv());
  assert.equal(r.status, 1);
  assert.match(r.stderr, /not a Mac target/);
});

test("the app asks for the microphone entitlement only", () => {
  const plist = fs.readFileSync(ENTITLEMENTS, "utf8");
  const keys = [...plist.matchAll(/<key>([^<]+)<\/key>/g)].map((m) => m[1]);
  assert.deepEqual(keys, ["com.apple.security.device.audio-input"]);
  assert.match(plist, /<key>com\.apple\.security\.device\.audio-input<\/key>\s*<true\/>/);
});

test("the release workflow only hands Apple secrets to steps by name, in env", () => {
  const yml = fs.readFileSync(RELEASE_YML, "utf8");
  // The plan can see only whether any signing setting is present. No credential values.
  const [beforeMac, fromMac] = yml.split("\n  build-macos:\n");
  const presence = "SIGNING_CONFIGURED: >- ${{ " + NAMES.map((name) => `secrets.${name} != ''`).join(" || ") + " }}";
  const plan = beforeMac.replace(/\s+/g, " ");
  assert.ok(plan.includes(presence), "any one of the Apple settings must force a fresh signing check");
  assert.doesNotMatch(plan.replace(presence, ""), /secrets\./);
  const uses = fromMac.split("\n").filter((line) => line.includes("secrets.APPLE_"));
  assert.ok(uses.length > 0, "the workflow should pass the Apple secrets to the signing steps");
  for (const line of uses) {
    const m = line.match(/^\s+(APPLE_[A-Z0-9_]+): \$\{\{ secrets\.(APPLE_[A-Z0-9_]+) \}\}$/);
    assert.ok(m, `secret used outside an env mapping: ${line.trim()}`);
    assert.equal(m[1], m[2], `secret passed under another name: ${line.trim()}`);
    assert.ok(NAMES.includes(m[1]), `unknown Apple secret: ${m[1]}`);
  }
});
