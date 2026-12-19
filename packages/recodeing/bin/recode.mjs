#!/usr/bin/env node
import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const VERSION = process.env.RECODE_VERSION || "v1.10.0";
const REPO = process.env.RECODE_REPO || "New1Direction/Recodeing";

function targetTriple() {
  const { platform, arch } = process;
  if (platform === "darwin" && arch === "arm64") return "aarch64-apple-darwin";
  if (platform === "darwin" && arch === "x64") return "x86_64-apple-darwin";
  if (platform === "linux" && arch === "x64") return "x86_64-unknown-linux-musl";
  if (platform === "linux" && arch === "arm64") return "aarch64-unknown-linux-musl";
  throw new Error(
    `Unsupported platform ${platform}/${arch}. Supported targets: macOS arm64/x64, Linux arm64/x64.`
  );
}

function cacheDir(triple) {
  const base =
    process.env.XDG_CACHE_HOME ||
    (process.platform === "darwin"
      ? path.join(os.homedir(), "Library", "Caches")
      : path.join(os.homedir(), ".cache"));
  return path.join(base, "recodeing", VERSION, triple);
}

async function fetchBytes(url) {
  const res = await fetch(url, { redirect: "follow" });
  if (!res.ok) {
    throw new Error(`HTTP ${res.status} downloading ${url}`);
  }
  return Buffer.from(await res.arrayBuffer());
}

async function ensureBinary() {
  const triple = targetTriple();
  const dir = cacheDir(triple);
  const binPath = path.join(dir, "recode");
  if (fs.existsSync(binPath)) {
    return binPath;
  }

  fs.mkdirSync(dir, { recursive: true });
  const archiveName = `recode-${triple}.tar.gz`;
  const baseUrl = `https://github.com/${REPO}/releases/download/${VERSION}`;
  const archiveUrl = `${baseUrl}/${archiveName}`;
  const shaUrl = `${baseUrl}/recode-${triple}.sha256`;

  process.stderr.write(`Downloading Recodeing ${VERSION} (${triple})...\n`);
  const [archiveBuf, shaTextBuf] = await Promise.all([
    fetchBytes(archiveUrl),
    fetchBytes(shaUrl),
  ]);

  const expectedHash = shaTextBuf.toString("utf8").trim().split(/\s+/)[0].toLowerCase();
  if (!/^[a-f0-9]{64}$/.test(expectedHash)) {
    throw new Error(`Invalid SHA256 checksum file from ${shaUrl}`);
  }
  const actualHash = createHash("sha256").update(archiveBuf).digest("hex").toLowerCase();
  if (actualHash !== expectedHash) {
    throw new Error(
      `SHA256 mismatch for ${archiveName}: expected ${expectedHash}, got ${actualHash}`
    );
  }

  const archivePath = path.join(dir, archiveName);
  fs.writeFileSync(archivePath, archiveBuf);
  const tar = spawnSync("tar", ["-xzf", archivePath, "-C", dir], { stdio: "inherit" });
  fs.rmSync(archivePath, { force: true });
  if (tar.status !== 0 || !fs.existsSync(binPath)) {
    throw new Error(`Failed to extract ${archiveName}`);
  }
  fs.chmodSync(binPath, 0o755);
  return binPath;
}

try {
  const binPath = await ensureBinary();
  const child = spawnSync(binPath, process.argv.slice(2), {
    stdio: "inherit",
    env: { ...process.env, RECODE_INSTALL_CHANNEL: "npm" },
  });
  if (child.error) {
    throw child.error;
  }
  process.exit(child.status ?? 0);
} catch (err) {
  process.stderr.write(`recodeing launcher error: ${err instanceof Error ? err.message : String(err)}\n`);
  process.exit(1);
}
