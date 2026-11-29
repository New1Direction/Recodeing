// Read-only Agent Skills discovery. Never execute skill scripts or MCP specs.
import { closeSync, constants, existsSync, fstatSync, lstatSync, openSync, readdirSync, readSync, realpathSync } from "node:fs";
import { createHash } from "node:crypto";
import { homedir } from "node:os";
import { dirname, isAbsolute, join, relative, resolve } from "node:path";

export const MAX_FILES = 256, MAX_BYTES = 4 * 1024 * 1024, MAX_SKILLS = 128;
export const sha256 = (bytes: string | Uint8Array) => createHash("sha256").update(bytes).digest("hex");

export function resourceName(resource: string) {
  if (!resource || Buffer.byteLength(resource) > 1024 || resource.split("/").length > 17 || isAbsolute(resource) || resource.includes("\0") || resource.includes("\\") ||
      resource.split("/").some(p => !p || p === "." || p === "..")) throw new Error("invalid skill resource (escapes or noncanonical path)");
}

let darwinOpenAt: ((fd: number, path: Uint8Array, flags: number) => number) | undefined;

function openComponentNoFollow(fd: number, part: string, isDir: boolean): number {
  const flags = constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK |
    (isDir ? constants.O_DIRECTORY : 0);
  if (process.platform === "darwin") {
    if (!darwinOpenAt) {
      const { dlopen, FFIType } = require("bun:ffi");
      const lib = dlopen("libSystem.B.dylib", {
        openat: { args: [FFIType.i32, FFIType.ptr, FFIType.i32], returns: FFIType.i32 },
      });
      darwinOpenAt = lib.symbols.openat;
    }
    const next = darwinOpenAt!(fd, Buffer.from(`${part}\0`), flags);
    if (next < 0) throw new Error("skill path unavailable or escapes through symlink");
    return next;
  }
  return openSync(`/proc/self/fd/${fd}/${part}`, flags);
}

export function skillResourceBytes(base: string, resource: string): Buffer {
  resourceName(resource);
  if (!isAbsolute(base)) throw new Error("absolute skill base required");
  // Open one component at a time with NOFOLLOW, including all source-root
  // ancestors, so a rename racing discovery cannot substitute a symlink to an
  // unauthorized source.
  const parts = [...resolve(base).split("/").filter(Boolean), ...resource.split("/")];
  let fd = openSync("/", constants.O_RDONLY | constants.O_DIRECTORY);
  try {
    for (let i = 0; i < parts.length; i++) {
      let next: number;
      try {
        next = openComponentNoFollow(fd, parts[i], i + 1 < parts.length);
      } catch { throw new Error("skill path unavailable or escapes through symlink"); }
      closeSync(fd);
      fd = next;
    }
    const stat = fstatSync(fd);
    if (!stat.isFile() || stat.size > 256 * 1024) throw new Error("skill resource must be a file of at most 256 KiB");
    const bytes = Buffer.alloc(256 * 1024 + 1);
    let size = 0, n: number;
    while (size < bytes.length && (n = readSync(fd, bytes, size, bytes.length - size, null)) > 0) size += n;
    if (size > 256 * 1024) throw new Error("skill resource exceeds 256 KiB");
    return bytes.subarray(0, size);
  } finally { closeSync(fd); }
}

export function skillResource(base: string, resource: string): string {
  // Preserve a UTF-8 BOM: it is content, not an encoding upgrade. Inventory
  // hashes raw bytes, while this text-only tool rejects non-UTF-8 on load.
  return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(skillResourceBytes(base, resource));
}

export function skillResources(base: string) {
  const resources: Record<string, { sha256: string; bytes: number }> = Object.create(null);
  let bytes = 0, count = 0;
  function walk(dir: string, depth: number) {
    if (depth > 16) throw new Error("skill resource depth limit exceeded");
    const names = readdirSync(join(base, dir));
    if (names.length + count > MAX_FILES) throw new Error("skill resource count limit exceeded");
    for (const name of names.sort()) {
      const rel = dir ? `${dir}/${name}` : name;
      resourceName(rel);
      const stat = lstatSync(join(base, rel));
      if (++count > MAX_FILES) throw new Error("skill resource count limit exceeded");
      if (stat.isSymbolicLink()) continue; // Never admit symlinks, including in-root links.
      if (stat.isDirectory()) { walk(rel, depth + 1); continue; }
      const content = skillResourceBytes(base, rel), size = content.length;
      if ((bytes += size) > MAX_BYTES) throw new Error("skill resource byte limit exceeded");
      resources[rel] = { sha256: sha256(content), bytes: size };
    }
  }
  walk("", 0);
  return resources;
}

export function admittedResource(scope: string, path: string, resource: string, digest: string, skillDigest: string) {
  const roots = scope === "project" ? ["/workspace/project/.agents/skills"] : scope === "user" ?
    [join(homedir(), ".config/agents/skills"), join(homedir(), ".agents/skills")] : [];
  if (!roots.some(root => dirname(dirname(path)) === root) || !path.endsWith("/SKILL.md")) throw new Error("unauthorized skill source");
  const base = dirname(path);
  if (sha256(skillResourceBytes(base, "SKILL.md")) !== skillDigest) throw new Error("admitted SKILL.md changed");
  const content = skillResourceBytes(base, resource);
  if (sha256(content) !== digest) throw new Error("admitted skill resource changed");
  return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(content);
}

export function discoverSkills(project: string, userRoots: string[]) {
  const found: { scope: string; location: string; path: string; text: string; resources: ReturnType<typeof skillResources> }[] = [];
  let totalBytes = 0;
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
      const resources = skillResources(base);
      totalBytes += Object.values(resources).reduce((sum, r) => sum + r.bytes, 0);
      if (found.length >= MAX_SKILLS || totalBytes > MAX_BYTES) throw new Error("skill discovery admission limit exceeded");
      found.push({ scope, location: "orb", path: file, text: skillResource(base, "SKILL.md"), resources });
    }
  }
  return found;
}

if (import.meta.main) {
  // This scanner is embedded by Rust and invoked with `bun -e`.
  const args = process.argv.slice(1);
  if (args[0] === "admitted-resource") process.stdout.write(JSON.stringify({ text: admittedResource(args[1], args[2], args[3], args[4], args[5]) }));
  else if (args[0] === "resource") process.stdout.write(skillResource(args[1], args[2]));
  else process.stdout.write(JSON.stringify(discoverSkills("/workspace/project", [
    join(homedir(), ".config/agents/skills"), join(homedir(), ".agents/skills"),
  ])));
}
