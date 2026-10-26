import { expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

test("discovers project and user Agent Skills with relative resources, without executing them", async () => {
  const { discoverSkills, skillResource } = await import("./skills.ts");
  const root = mkdtempSync(join(tmpdir(), "imorb-skills-"));
  try {
    const project = join(root, "project"), user = join(root, "user");
    for (const base of [join(project, ".agents/skills/checking"), join(user, "checking")]) {
      mkdirSync(join(base, "features"), { recursive: true });
      writeFileSync(join(base, "SKILL.md"), '---\nname: checking\ndescription: "Checks: on demand"\n---\nInstructions');
      writeFileSync(join(base, "features/README.md"), "feature map");
      writeFileSync(join(base, "mcp.json"), "INVALID AND MUST NOT EXECUTE");
    }
    const found = discoverSkills(project, [user]);
    expect(found.map(e => e.scope)).toEqual(["project", "user"]);
    expect(found.map(e => e.text)).toEqual([found[0].text, found[0].text]);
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
