#!/usr/bin/env node
import fs from 'node:fs';
import path from 'node:path';
import { finished } from 'node:stream/promises';
import { run } from 'node:test';
import { spec, tap } from 'node:test/reporters';
import { fileURLToPath } from 'node:url';
import { cargoBuild } from './lib/cargo_driver.mjs';
import { REPO_ROOT } from './lib/env.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const VALID_TIERS = new Set(['1', '2', '3', '4']);
const VALID_FEATURES = new Set(Array.from({ length: 15 }, (_, i) => `F${i + 1}`));
const VALID_REPORTERS = new Set(['spec', 'tap']);

function printHelp() {
  console.log(`Recodeing E2E Test Runner

Usage:
  node tests/e2e/run.mjs [options]

Options:
  --tier <1|2|3|4>        Select tier(s) (repeatable or comma-separated)
  --feature <F1..F15>     Filter tests by feature ID (repeatable or comma-separated)
  --harness               Run E2E harness driver self-tests (harness.test.mjs)
  --live                  Enable live provider smoke tests (sets RECODE_E2E_LIVE=1)
  --no-chrome             Skip tests that launch Chrome (sets RECODE_E2E_NO_CHROME=1)
  --no-cargo              Skip tests that run cargo themselves (sets RECODE_E2E_NO_CARGO=1)
  --build                 Build recode (and orbd if present) before running tests
  --no-build              Skip automatic build step (default)
  --timeout <ms>          Per-test timeout in milliseconds (default: 60000)
  --reporter <spec|tap>   Output reporter format (default: spec)
  --help, -h              Show this help message
`);
}

function splitCommaList(val, flagName) {
  const parts = String(val)
    .split(',')
    .map((s) => s.trim());
  if (parts.length === 0 || parts.some((s) => s.length === 0)) {
    throw new Error(`Invalid ${flagName} value "${val}": empty token.`);
  }
  return parts;
}

export function parseArgs(argv) {
  const opts = {
    tiers: [],
    features: [],
    harness: false,
    live: false,
    noChrome: false,
    noCargo: false,
    build: false,
    noBuild: false,
    timeoutMs: 60_000,
    reporter: 'spec',
    help: false,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--help' || arg === '-h') {
      opts.help = true;
      continue;
    }
    if (arg === '--harness') {
      opts.harness = true;
      continue;
    }
    if (arg === '--live') {
      opts.live = true;
      continue;
    }
    if (arg === '--no-chrome') {
      opts.noChrome = true;
      continue;
    }
    if (arg === '--no-cargo') {
      opts.noCargo = true;
      continue;
    }
    if (arg === '--build') {
      opts.build = true;
      continue;
    }
    if (arg === '--no-build') {
      opts.noBuild = true;
      continue;
    }
    if (arg === '--tier' || arg.startsWith('--tier=')) {
      const raw = arg.includes('=') ? arg.slice('--tier='.length) : argv[++i];
      if (!raw) throw new Error('--tier requires a value (1, 2, 3, or 4)');
      for (const t of splitCommaList(raw, '--tier')) {
        if (!VALID_TIERS.has(t)) {
          throw new Error(`Invalid tier "${t}". Expected 1, 2, 3, or 4.`);
        }
        if (!opts.tiers.includes(t)) opts.tiers.push(t);
      }
      continue;
    }
    if (arg === '--feature' || arg.startsWith('--feature=')) {
      const raw = arg.includes('=') ? arg.slice('--feature='.length) : argv[++i];
      if (!raw) throw new Error('--feature requires a value (F1..F15)');
      for (const f of splitCommaList(raw, '--feature')) {
        const norm = f.toUpperCase();
        if (!VALID_FEATURES.has(norm)) {
          throw new Error(`Invalid feature "${f}". Expected F1..F15.`);
        }
        if (!opts.features.includes(norm)) opts.features.push(norm);
      }
      continue;
    }
    if (arg === '--timeout' || arg.startsWith('--timeout=')) {
      const raw = arg.includes('=') ? arg.slice('--timeout='.length) : argv[++i];
      const num = Number(raw);
      if (!raw || !Number.isFinite(num) || !Number.isInteger(num) || num <= 0) {
        throw new Error(`Invalid --timeout value "${raw}". Expected positive integer ms.`);
      }
      opts.timeoutMs = num;
      continue;
    }
    if (arg === '--reporter' || arg.startsWith('--reporter=')) {
      const raw = arg.includes('=') ? arg.slice('--reporter='.length) : argv[++i];
      if (!raw || !VALID_REPORTERS.has(raw)) {
        throw new Error(`Invalid --reporter "${raw}". Expected "spec" or "tap".`);
      }
      opts.reporter = raw;
      continue;
    }
    throw new Error(`Unknown option: ${arg}`);
  }

  if (opts.build && opts.noBuild) {
    throw new Error('Cannot combine --build and --no-build');
  }

  return opts;
}

function classifyFileTier(fileName) {
  if (fileName === 'harness.test.mjs') return 'harness';
  if (/^tier1_.*\.test\.mjs$/.test(fileName)) return 'tier1';
  if (/^tier2_.*\.test\.mjs$/.test(fileName)) return 'tier2';
  if (fileName === 'tier3_pairwise.test.mjs') return 'tier3';
  if (fileName === 'tier4_scenarios.test.mjs' || fileName === 'live_smoke.test.mjs') return 'tier4';
  return 'other';
}

function resolveTestFiles(opts) {
  const entries = fs.readdirSync(__dirname).filter((name) => name.endsWith('.test.mjs')).sort();
  const byTier = {
    harness: entries.filter((f) => f === 'harness.test.mjs'),
    1: entries.filter((f) => /^tier1_.*\.test\.mjs$/.test(f)),
    2: entries.filter((f) => /^tier2_.*\.test\.mjs$/.test(f)),
    3: entries.filter((f) => f === 'tier3_pairwise.test.mjs'),
    4: entries.filter(
      (f) => f === 'tier4_scenarios.test.mjs' || f === 'live_smoke.test.mjs',
    ),
  };

  const selected = [];
  const addFiles = (files) => {
    for (const f of files) {
      const abs = path.join(__dirname, f);
      if (!selected.includes(abs)) selected.push(abs);
    }
  };

  if (opts.harness) {
    if (byTier.harness.length === 0) {
      throw new Error('Requested --harness, but harness.test.mjs was not found.');
    }
    addFiles(byTier.harness);
  }

  if (opts.tiers.length > 0) {
    for (const t of opts.tiers) {
      const matches = byTier[t] || [];
      if (matches.length === 0) {
        throw new Error(`Requested --tier ${t}, but no matching test files exist under ${__dirname}.`);
      }
      addFiles(matches);
    }
  } else if (!opts.harness) {
    // Default: run all available tiers (1..4) without requiring every future tier file to exist yet,
    // or live_smoke if --live was explicitly passed.
    if (opts.live && byTier[4].includes('live_smoke.test.mjs') && opts.features.length === 0) {
      // Include all tiers when running default suite with --live
    }
    for (const t of ['1', '2', '3', '4']) {
      addFiles(byTier[t]);
    }
    if (selected.length === 0) {
      throw new Error(
        `No tier test files found under ${__dirname}. Pass --harness to run harness self-tests.`,
      );
    }
  }

  return selected;
}

async function main() {
  let opts;
  try {
    opts = parseArgs(process.argv.slice(2));
  } catch (err) {
    console.error(`Argument error: ${err.message}`);
    console.error('Run with --help for usage.');
    process.exit(2);
  }

  if (opts.help) {
    printHelp();
    process.exit(0);
  }

  if (opts.live) {
    process.env.RECODE_E2E_LIVE = '1';
  }
  // The test files read these when they load (lib/env.mjs needsChrome, needsCargo).
  if (opts.noChrome) {
    process.env.RECODE_E2E_NO_CHROME = '1';
  }
  if (opts.noCargo) {
    process.env.RECODE_E2E_NO_CARGO = '1';
  }

  let files;
  try {
    files = resolveTestFiles(opts);
  } catch (err) {
    console.error(`Selection error: ${err.message}`);
    process.exit(2);
  }

  if (opts.build) {
    console.error('[e2e] Building recode binary via cargo...');
    const recodeRes = await cargoBuild({ pkg: 'recode', bin: 'recode', cwd: REPO_ROOT });
    if (!recodeRes.ok) {
      console.error(`[e2e] cargo build -p recode failed:\n${recodeRes.stderr}`);
      process.exit(1);
    }
    // The F1 tests in tiers 1 and 2 run orbd and orbd-runner.
    const shouldBuildOrbd =
      opts.tiers.includes('1') ||
      opts.tiers.includes('2') ||
      opts.tiers.includes('4') ||
      (opts.tiers.length === 0 && !opts.harness);
    if (shouldBuildOrbd) {
      const orbdRes = await cargoBuild({
        pkg: 'orbd',
        extraArgs: ['-p', 'orbd-runner'],
        cwd: REPO_ROOT,
      });
      if (!orbdRes.ok) {
        console.error(`[e2e] cargo build -p orbd -p orbd-runner failed:\n${orbdRes.stderr}`);
        process.exit(1);
      }
    }
  }

  const testNamePatterns =
    opts.features.length > 0
      ? opts.features.map((f) => new RegExp(`\\b${f}\\b`, 'i'))
      : undefined;

  const startedAt = performance.now();
  const tierStats = new Map();
  const ensureTier = (tierKey) => {
    if (!tierStats.has(tierKey)) {
      tierStats.set(tierKey, { pass: 0, fail: 0, skip: 0, todo: 0 });
    }
    return tierStats.get(tierKey);
  };

  let totals = { pass: 0, fail: 0, skip: 0, todo: 0 };
  let aborted = false;

  const testStream = run({
    files,
    timeout: opts.timeoutMs,
    testNamePatterns,
  });

  const onSignal = (sig) => {
    aborted = true;
    console.error(`\n[e2e] Received ${sig}, aborting test run...`);
    process.exit(130);
  };
  process.on('SIGINT', onSignal);
  process.on('SIGTERM', onSignal);

  testStream.on('test:pass', (data) => {
    if (data.details?.type === 'suite') return;
    const fileName = data.file ? path.basename(data.file) : 'unknown';
    const bucket = ensureTier(classifyFileTier(fileName));
    if (data.skip !== undefined) {
      bucket.skip += 1;
      totals.skip += 1;
    } else if (data.todo !== undefined) {
      bucket.todo += 1;
      totals.todo += 1;
    } else {
      bucket.pass += 1;
      totals.pass += 1;
    }
  });

  testStream.on('test:fail', (data) => {
    if (data.details?.type === 'suite') return;
    const fileName = data.file ? path.basename(data.file) : 'unknown';
    const bucket = ensureTier(classifyFileTier(fileName));
    bucket.fail += 1;
    totals.fail += 1;
  });

  const reporter = opts.reporter === 'tap' ? tap : new spec();
  const composed = testStream.compose(reporter);
  composed.pipe(process.stdout);

  await finished(composed);

  process.off('SIGINT', onSignal);
  process.off('SIGTERM', onSignal);

  const elapsedMs = Math.round(performance.now() - startedAt);
  const executedCount = totals.pass + totals.fail + totals.skip + totals.todo;

  const summaryOut = opts.reporter === 'tap' ? process.stderr : process.stdout;
  summaryOut.write('\n=== Recodeing E2E Summary ===\n');
  for (const [tier, s] of Array.from(tierStats.entries()).sort(([a], [b]) => a.localeCompare(b))) {
    summaryOut.write(
      `  ${tier.padEnd(8)} pass=${s.pass} fail=${s.fail} skip=${s.skip} todo=${s.todo}\n`,
    );
  }
  summaryOut.write(
    `  TOTAL    pass=${totals.pass} fail=${totals.fail} skip=${totals.skip} todo=${totals.todo} elapsed=${elapsedMs}ms\n`,
  );

  if (aborted || totals.fail > 0 || executedCount === 0 || (totals.pass === 0 && !opts.harness)) {
    if (executedCount === 0) {
      console.error('[e2e] ERROR: Zero tests executed.');
    }
    process.exit(1);
  }
  if (opts.harness && totals.pass === 0) {
    console.error('[e2e] ERROR: Harness run had zero passing tests.');
    process.exit(1);
  }

  process.exit(0);
}

main().catch((err) => {
  console.error(`[e2e] Fatal error: ${err?.stack || err}`);
  process.exit(1);
});
