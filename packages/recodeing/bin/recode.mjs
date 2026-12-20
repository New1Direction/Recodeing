#!/usr/bin/env node
import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const VERSION = process.env.RECODE_VERSION || "v1.16.0";
const REPO = process.env.RECODE_REPO || "New1Direction/Recodeing";

export function targetTriple(platform = process.platform, arch = process.arch) {
  if (platform === "darwin" && arch === "arm64") return "aarch64-apple-darwin";
  if (platform === "darwin" && arch === "x64") return "x86_64-apple-darwin";
  if (platform === "linux" && arch === "x64") return "x86_64-unknown-linux-musl";
  if (platform === "linux" && arch === "arm64") return "aarch64-unknown-linux-musl";
  if (platform === "win32" && arch === "x64") return "x86_64-unknown-linux-musl";
  if (platform === "win32" && arch === "arm64") return "aarch64-unknown-linux-musl";
  throw new Error(
    `Unsupported platform ${platform}/${arch}. Supported targets: macOS arm64/x64, Linux arm64/x64, Windows x64/arm64 (via WSL2).`
  );
}

export function cacheDir(triple, platform = process.platform) {
  const base =
    process.env.XDG_CACHE_HOME ||
    (platform === "darwin"
      ? path.join(os.homedir(), "Library", "Caches")
      : platform === "win32"
        ? process.env.LOCALAPPDATA || path.join(os.homedir(), "AppData", "Local")
        : path.join(os.homedir(), ".cache"));
  return path.join(base, "recodeing", VERSION, triple);
}

export function buildWslInvocation(wslBinPath, cwd, argv, distro = process.env.RECODE_WSL_DISTRO || "") {
  const args = [];
  if (distro.trim()) {
    args.push("-d", distro.trim());
  }
  if (cwd) {
    args.push("--cd", cwd);
  }
  args.push("--", wslBinPath, ...argv);
  return args;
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
  const tarCmd = process.platform === "win32" ? "tar.exe" : "tar";
  const tar = spawnSync(tarCmd, ["-xzf", archivePath, "-C", dir], { stdio: "inherit" });
  fs.rmSync(archivePath, { force: true });
  if (tar.status !== 0 || !fs.existsSync(binPath)) {
    throw new Error(`Failed to extract ${archiveName}`);
  }
  if (process.platform !== "win32") {
    fs.chmodSync(binPath, 0o755);
  }
  return binPath;
}

function runWindowsViaWsl(winBinPath, userArgs) {
  const probe = spawnSync(
    "wsl.exe",
    ["--", "wslpath", "-u", winBinPath.replaceAll("\\", "/")],
    { encoding: "utf8" }
  );
  if (probe.error || probe.status !== 0 || !probe.stdout?.trim()) {
    throw new Error(
      "Windows requires WSL2 so Recodeing can run inside its Linux kernel sandbox. Run `wsl --install -d Ubuntu` or `irm https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.ps1 | iex` in PowerShell."
    );
  }
  const wslMountBin = probe.stdout.trim();
  const wslHomeCopy = `$HOME/.cache/recodeing/${VERSION}/recode`;
  const stage = spawnSync(
    "wsl.exe",
    [
      "--",
      "sh",
      "-ceu",
      `mkdir -p "$HOME/.cache/recodeing/${VERSION}" && install -m 0755 "$1" "${wslHomeCopy}" && printf '%s' "${wslHomeCopy}"`,
      "sh",
      wslMountBin,
    ],
    { encoding: "utf8" }
  );
  const targetInWsl =
    stage.status === 0 && stage.stdout?.trim() ? stage.stdout.trim() : wslMountBin;
  const wslArgs = buildWslInvocation(targetInWsl, process.cwd(), userArgs);
  return spawnSync("wsl.exe", wslArgs, {
    stdio: "inherit",
    env: { ...process.env, RECODE_INSTALL_CHANNEL: "npm" },
  });
}

async function main() {
  const binPath = await ensureBinary();
  const userArgs = process.argv.slice(2);
  const child =
    process.platform === "win32"
      ? runWindowsViaWsl(binPath, userArgs)
      : spawnSync(binPath, userArgs, {
          stdio: "inherit",
          env: { ...process.env, RECODE_INSTALL_CHANNEL: "npm" },
        });
  if (child.error) {
    throw child.error;
  }
  process.exit(child.status ?? 0);
}

const isDirectRun =
  process.argv[1] &&
  path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url));

if (isDirectRun) {
  main().catch((err) => {
    process.stderr.write(
      `recodeing launcher error: ${err instanceof Error ? err.message : String(err)}\n`
    );
    process.exit(1);
  });
}
