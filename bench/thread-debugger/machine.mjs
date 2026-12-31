// On what the numbers were made: the program, the computer, and how much else was going on. Everything is asked, nothing is
// assumed, and what this system does not say is left out.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { resolveChromeBin } from '../../tests/e2e/lib/cdp_driver.mjs';

const TOP = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');

/** What a program says, in one line or less, or null when it is not there. */
function ask(program, ...args) {
  try {
    return execFileSync(program, args, { cwd: TOP, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], timeout: 20_000 }).trim();
  } catch {
    return null;
  }
}
const setting = (name) => ask('sysctl', '-n', name);
const known = (all) => Object.fromEntries(Object.entries(all).filter(([, value]) => value !== null && value !== undefined && value !== ''));

/** The settings that the release program is built with, as they stand in Cargo.toml. */
function releaseProfile() {
  const text = fs.readFileSync(path.join(TOP, 'Cargo.toml'), 'utf8');
  const [, part] = text.match(/\[profile\.release\]\n([^[]*)/) ?? [];
  return part?.split('\n').map((line) => line.replace(/#.*/, '').trim()).filter(Boolean).join(', ') ?? null;
}

export function program(file) {
  const bytes = fs.readFileSync(file);
  return { file, version: ask(file, '--version'), bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') };
}

export function machine() {
  const isMac = process.platform === 'darwin';
  return known({
    model: isMac ? setting('hw.model') : null,
    chip: os.cpus()[0].model,
    cores: isMac ? `${setting('hw.perflevel0.physicalcpu')} fast and ${setting('hw.perflevel1.physicalcpu')} small` : String(os.cpus().length),
    memory: `${Math.round(os.totalmem() / 1024 ** 3)} GB`,
    system: isMac ? `macOS ${ask('sw_vers', '-productVersion')} (${ask('sw_vers', '-buildVersion')})` : `${os.type()} ${os.release()}`,
    power: isMac ? ask('pmset', '-g', 'batt')?.match(/'([^']+)'/)?.[1] : null,
    commit: ask('git', 'rev-parse', 'HEAD'),
    changed: ask('git', 'status', '--porcelain') ? 'with changes that are not committed' : 'nothing changed since',
    rust: ask('rustc', '--version'),
    c: ask('cc', '--version')?.split('\n')[0],
    release: releaseProfile(),
    node: process.version,
    browser: ask(resolveChromeBin(), '--version'),
  });
}

/** How much else the computer does. Times that were taken under load are only good to compare with each other. */
export function pressure() {
  const isMac = process.platform === 'darwin';
  const swap = isMac ? setting('vm.swapusage')?.match(/used = ([\d.]+)M/)?.[1] : null;
  const heat = isMac ? ask('pmset', '-g', 'therm')?.match(/CPU_Speed_Limit\s*=\s*(\d+)/)?.[1] : null;
  return known({
    at: new Date().toISOString(),
    load: os.loadavg().map((one) => Number(one.toFixed(1))),
    idle: isMac ? Number(ask('top', '-l', '2', '-n', '0', '-s', '1')?.match(/([\d.]+)% idle[^%]*$/)?.[1] ?? NaN) || null : null,
    swap_mb: swap ? Number(swap) : null,
    // 1 is normal, 2 a warning, 4 critical.
    memory_pressure: isMac ? Number(setting('kern.memorystatus_vm_pressure_level')) : null,
    // Below 100 the system slows the processor down because of its heat.
    cpu_speed_limit: heat ? Number(heat) : null,
    disk_free_gb: Number((fs.statfsSync(TOP).bavail * fs.statfsSync(TOP).bsize / 1024 ** 3).toFixed(1)),
  });
}

/** Whether nothing else is going on, by the rules for numbers that may be published, and if not, why. */
export function isQuiet(now) {
  const why = [];
  if (now.idle !== undefined && now.idle < 90) why.push(`the processor is only ${now.idle} % idle`);
  if ((now.swap_mb ?? 0) > 200) why.push(`${now.swap_mb} MB are swapped out`);
  if ((now.memory_pressure ?? 1) > 1) why.push('memory is short');
  if ((now.cpu_speed_limit ?? 100) < 100) why.push('the processor is slowed down because of its heat');
  return { ok: why.length === 0, why: why.join(', ') };
}
