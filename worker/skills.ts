// Read-only Agent Skills discovery. Never execute skill scripts or MCP specs.
import { existsSync, lstatSync, readdirSync, readFileSync, realpathSync } from "node:fs";
import { homedir } from "node:os";
import { isAbsolute, join, relative } from "node:path";

export function skillResource(base: string, resource: string): string {
  if (isAbsolute(resource) || resource.includes("\0")) throw new Error("invalid skill resource");
  const root = realpathSync(base), file = realpathSync(join(root, resource));
  const rel = relative(root, file);
  if (rel === ".." || rel.startsWith("../") || isAbsolute(rel)) throw new Error("skill resource escapes its directory");
  if (lstatSync(file).size > 256 * 1024) throw new Error("skill resource exceeds 256 KiB");
  return readFileSync(file, "utf8");
}

export function discoverSkills(project: string, userRoots: string[]) {
  const found: { scope: string; path: string; text: string }[] = [];
  for (const [scope, root] of [["project", join(project, ".agents/skills")], ...userRoots.map(r => ["user", r])]) {
    if (!existsSync(root) || lstatSync(root).isSymbolicLink()) continue;
    if (scope === "project") {
      const rel = relative(realpathSync(project), realpathSync(root));
      if (rel === ".." || rel.startsWith("../") || isAbsolute(rel)) throw new Error("skill root escapes project");
    }
    for (const dir of readdirSync(root).sort()) {
      const base = join(root, dir);
      if (!lstatSync(base).isDirectory() || lstatSync(base).isSymbolicLink()) continue;
      const file = join(base, "SKILL.md");
      if (!existsSync(file) || lstatSync(file).isSymbolicLink()) continue;
      found.push({ scope, path: file, text: skillResource(base, "SKILL.md") });
    }
  }
  return found;
}

if (import.meta.main) {
  // This scanner is embedded by Rust and invoked with `bun -e`.
  const args = process.argv.slice(1);
  if (args[0] === "resource") process.stdout.write(skillResource(args[1], args[2]));
  else process.stdout.write(JSON.stringify(discoverSkills("/workspace/project", [
    join(homedir(), ".config/agents/skills"), join(homedir(), ".agents/skills"),
  ])));
}
