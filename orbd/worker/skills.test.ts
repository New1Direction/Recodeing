import { expect, test } from "bun:test";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { MAX_BYTES, MAX_FILES, MAX_SKILLS, sha256, skillResource, skillResources } from "./skills.ts";

test("discovers project and user Agent Skills with relative resources, without executing them", async () => {
  const { discoverSkills, skillResource } = await import("./skills.ts");
  const root = realpathSync(mkdtempSync(join(tmpdir(), "imorb-skills-")));
  try {
    const project = join(root, "project"), user = join(root, "user");
    for (const base of [join(project, ".agents/skills/checking"), join(user, "checking")]) {
      mkdirSync(join(base, "features"), { recursive: true });
      writeFileSync(join(base, "SKILL.md"), '---\nname: checking\ndescription: "Checks: on demand"\n---\nInstructions');
      writeFileSync(join(base, "features/README.md"), "feature map");
      writeFileSync(join(base, "asset.png"), Buffer.from([0x89, 0x50, 0x4e, 0x47, 0xff]));
      writeFileSync(join(base, "mcp.json"), "INVALID AND MUST NOT EXECUTE");
      writeFileSync(join(base, "script.sh"), `#!/bin/sh\ntouch '${join(root, "executed")}'\n`);
    }
    const found = discoverSkills(project, [user]);
    expect(found.map(e => e.scope)).toEqual(["project", "user"]);
    expect(found.map(e => e.text)).toEqual([found[0].text, found[0].text]);
    expect(found[0].resources["asset.png"]).toEqual({ sha256: sha256(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0xff])), bytes: 5 });
    expect(existsSync(join(root, "executed"))).toBe(false);
    expect(skillResource(join(user, "checking"), "features/README.md")).toBe("feature map");
    symlinkSync(join(user, "checking"), join(user, "escaping"));
    expect(discoverSkills(project, [user]).length).toBe(2);
    symlinkSync(join(root, "secret"), join(user, "checking/leak"));
    writeFileSync(join(root, "secret"), "must not leak");
    expect(() => skillResource(join(user, "checking"), "leak")).toThrow("escapes");
    expect(() => skillResource(join(user, "checking"), "../../secret")).toThrow("escapes");
    expect(() => skillResource(join(user, "checking"), "/etc/passwd")).toThrow("invalid");
    const escaped = join(root, "escaped-project"), external = join(root, "external-agents");
    mkdirSync(escaped); mkdirSync(join(external, "skills"), { recursive: true });
    symlinkSync(external, join(escaped, ".agents"));
    expect(() => discoverSkills(escaped, [])).toThrow("skill root escapes project");
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("admitted reads bind exact bytes and SKILL metadata, authorize roots, and preserve whitespace", () => {
  const home = realpathSync(mkdtempSync(join(tmpdir(), "imorb-admission-")));
  try {
    const base = join(home, ".agents/skills/checking"), file = join(base, "SKILL.md");
    mkdirSync(join(base, "features"), { recursive: true });
    const skill = "---\nname: checking\ndescription: Checks\n---\nOriginal\n";
    const text = "\n  original resource\r\n";
    writeFileSync(file, skill);
    writeFileSync(join(base, "features/README.md"), text);
    writeFileSync(join(base, "asset.png"), Buffer.from([0x89, 0x50, 0xff]));
    const resources = skillResources(base);
    expect(resources["SKILL.md"]).toEqual({ sha256: sha256(skill), bytes: Buffer.byteLength(skill) });
    expect(resources["features/README.md"]).toEqual({ sha256: sha256(text), bytes: Buffer.byteLength(text) });
    const scanner = readFileSync(join(import.meta.dir, "skills.ts"), "utf8");
    const load = (path = file, resource = "features/README.md", scope = "user") => Bun.spawnSync([
      process.execPath, "-e", scanner, "--", "admitted-resource", scope, path, resource,
      resources[resource]?.sha256 ?? resources["features/README.md"].sha256, resources["SKILL.md"].sha256,
    ], { env: { ...process.env, HOME: home } });
    const good = load();
    expect(good.exitCode).toBe(0);
    expect(JSON.parse(good.stdout.toString()).text).toBe(text);
    const binary = load(file, "asset.png");
    expect(binary.exitCode).not.toBe(0);
    expect(binary.stdout.toString()).toBe("");
    writeFileSync(join(base, "asset.png"), "new");
    const replacedBinary = load(file, "asset.png");
    expect(replacedBinary.exitCode).not.toBe(0);
    expect(replacedBinary.stdout.toString()).toBe("");
    writeFileSync(join(base, "features/README.md"), "new content must not escape");
    const changed = load();
    expect(changed.exitCode).not.toBe(0);
    expect(changed.stdout.toString()).toBe("");
    writeFileSync(join(base, "features/README.md"), text);
    writeFileSync(file, skill.replace("Checks", "Changed metadata"));
    expect(load().exitCode).not.toBe(0);
    writeFileSync(file, skill);
    expect(load(file, "features/README.md", "unknown").exitCode).not.toBe(0);
    expect(load(join(home, "elsewhere/checking/SKILL.md")).exitCode).not.toBe(0);
    rmSync(join(base, "features/README.md"));
    writeFileSync(join(home, "secret"), text); // Equal bytes still do not authorize symlink paths.
    symlinkSync(join(home, "secret"), join(base, "features/README.md"));
    expect(load().exitCode).not.toBe(0);
  } finally { rmSync(home, { recursive: true, force: true }); }
});

test("resource admission hashes raw binary bytes, bounds input, and ignores symlinks", async () => {
  const { discoverSkills } = await import("./skills.ts");
  const root = realpathSync(mkdtempSync(join(tmpdir(), "imorb-skill-limits-")));
  try {
    writeFileSync(join(root, "SKILL.md"), "instructions");
    for (const path of ["", "../SKILL.md", "a/../SKILL.md", "./SKILL.md", "a//b", "/etc/passwd", "a\\b", "bad\0name"]) {
      expect(() => skillResource(root, path)).toThrow();
    }
    symlinkSync(join(root, "SKILL.md"), join(root, "alias"));
    expect(skillResources(root).alias).toBeUndefined();
    expect(() => skillResource(root, "alias")).toThrow();
    writeFileSync(join(root, "bom"), "\uFEFForiginal");
    expect(skillResource(root, "bom")).toBe("\uFEFForiginal");
    writeFileSync(join(root, "__proto__"), "prototype is just a filename");
    expect(skillResources(root)["__proto__"].sha256).toBe(sha256("prototype is just a filename"));
    writeFileSync(join(root, "binary"), Buffer.from([0xff]));
    expect(skillResources(root).binary).toEqual({ sha256: sha256(Buffer.from([0xff])), bytes: 1 });
    expect(() => skillResource(root, "binary")).toThrow();
    rmSync(join(root, "binary"));
    writeFileSync(join(root, "large"), "x".repeat(256 * 1024 + 1));
    expect(() => skillResources(root)).toThrow("256 KiB");
    rmSync(join(root, "large"));
    const deep = join(root, ...Array(17).fill("deep"));
    mkdirSync(deep, { recursive: true });
    expect(() => skillResources(root)).toThrow("depth limit");
    rmSync(join(root, "deep"), { recursive: true });
    for (let i = 0; i < MAX_BYTES / (256 * 1024) + 1; i++) writeFileSync(join(root, `data-${i}`), "x".repeat(256 * 1024));
    expect(() => skillResources(root)).toThrow("byte limit");
    for (let i = 0; i < MAX_BYTES / (256 * 1024) + 1; i++) rmSync(join(root, `data-${i}`));
    for (let i = 0; i <= MAX_FILES; i++) writeFileSync(join(root, `file-${i}`), "");
    expect(() => skillResources(root)).toThrow("count limit");
    const project = join(root, "project");
    for (let i = 0; i <= MAX_SKILLS; i++) {
      const base = join(project, ".agents/skills", `skill-${i}`);
      mkdirSync(base, { recursive: true });
      writeFileSync(join(base, "SKILL.md"), "instructions");
    }
    expect(() => discoverSkills(project, [])).toThrow("admission limit");
  } finally { rmSync(root, { recursive: true, force: true }); }
});
