// node --test bench/thread-debugger/figures.test.mjs
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { Figures } from './figures.mjs';

const made = () => {
  const figures = new Figures();
  figures.times({ part: 'page', what: 'A press on a step', size: '1,000 steps', samples: Array.from({ length: 100 }, (_, at) => at + 1), most: 50 });
  return figures;
};

test('95 of 100 have to meet the target', () => {
  const [line] = made().lines();
  assert.deepEqual([line.samples, line.failed, line.median, line.p95, line.p99, line.slowest, line.met], [100, 0, 50, 95, 99, 100, false]);
  const figures = new Figures();
  figures.times({ part: 'page', what: 'x', samples: [...Array(95).fill(49.9), ...Array(5).fill(400)], most: 50 });
  assert.equal(figures.lines()[0].met, true);
});

test('what failed is slower than everything, and never left out', () => {
  const figures = new Figures();
  figures.times({ part: 'page', what: 'x', samples: [...Array(18).fill(1), Infinity, Infinity], most: 50 });
  const [line] = figures.lines();
  assert.deepEqual([line.samples, line.failed, line.p95, line.met], [20, 2, Infinity, false]);
  assert.match(figures.markdown(), /failed/);
  assert.equal(figures.isGood(), false);
});

test('what was not measured does not meet a target, and what has none is only told', () => {
  const figures = new Figures();
  figures.times({ part: 'page', what: 'none', samples: [], most: 50 });
  figures.times({ part: 'page', what: 'told', samples: [700] });
  figures.value({ part: 'disk', what: 'The recording', value: 3 * 1024 * 1024, unit: 'bytes' });
  assert.deepEqual(figures.lines().map((one) => one.met), [false, null, null]);
  assert.match(figures.markdown(), /not measured/);
  assert.match(figures.markdown(), /3\.0 MB/);
});

/** What two programs needed for the same work, one right after the other, while the computer got slower and slower. */
const pairs = (factor) => Array.from({ length: 24 }, (_, at) => [100 + 2 * at, (100 + 2 * at) * factor * (1 + ((at % 5) - 2) / 400)]);

test('a change is told with how sure it is', () => {
  const figures = new Figures();
  const tell = (factor, most = 1) => figures.compare({ part: 'cost', what: 'A round', programs: ['before', 'closed'], pairs: pairs(factor), most });
  const slower = tell(1.04);
  assert.ok(Math.abs(slower.change - 4) < 0.2, String(slower.change));
  assert.ok(slower.from > 3.5 && slower.from < slower.change && slower.until > slower.change && slower.until < 4.5, JSON.stringify(slower));
  assert.equal(slower.met, 'no');
  assert.equal(tell(1.002).met, 'yes');
  assert.equal(tell(1.01).met, 'unclear', 'when the limit is within what can be, nobody knows');
  assert.equal(tell(1.04, null).met, null);
  assert.equal(figures.isGood(), false);
  assert.deepEqual(tell(1.04), slower, 'the same numbers give the same answer');
  assert.match(figures.markdown(), /\| A round \|.*\| before to closed \| \+4\.0 % \|/);
});

test('what cannot be told apart from the limit is no failure, but a pair that failed is one', () => {
  const figures = new Figures();
  figures.compare({ part: 'cost', what: 'A round', programs: ['before', 'closed'], pairs: pairs(1.01), most: 1 });
  assert.equal(figures.isGood(), true);
  const line = figures.compare({ part: 'cost', what: 'A round', programs: ['before', 'closed'], pairs: [...pairs(1), [100, Infinity]], most: 1 });
  assert.deepEqual([line.change, line.met], [null, 'no']);
  assert.equal(figures.isGood(), false);
  assert.equal(new Figures().compare({ part: 'cost', what: 'x', programs: ['a', 'b'], pairs: [], most: 1 }).met, 'no', 'nothing was measured');
});

test('the files have every sample, and say with what they were made', () => {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), 'figures-'));
  try {
    const figures = made();
    figures.times({ part: 'page', what: 'It says "stop, now"', samples: [Infinity], most: 1 });
    figures.check('page', 'nothing is lost', false, 'a step was gone');
    figures.compare({ part: 'cost', what: 'A round', programs: ['before', 'closed'], pairs: [[100, 101], [100, 103]] });
    figures.save(folder, { program: 'recode 1' });
    const kept = JSON.parse(fs.readFileSync(path.join(folder, 'figures.json'), 'utf8'));
    assert.equal(kept.about.program, 'recode 1');
    assert.equal(kept.rows[0].samples.length, 100);
    assert.deepEqual(kept.rows[1].samples, ['failed']);
    assert.deepEqual(kept.checks[0], { part: 'page', what: 'nothing is lost', ok: false, why: 'a step was gone' });
    const lines = fs.readFileSync(path.join(folder, 'figures.csv'), 'utf8').trim().split('\n');
    assert.equal(lines[0], 'part,what,size,program,unit,samples,failed,median,p95,p99,slowest,target,met');
    assert.equal(lines[1], 'page,A press on a step,"1,000 steps",candidate,ms,100,0,50,95,99,100,50,no');
    assert.equal(lines[2], 'page,"It says ""stop, now""",,candidate,ms,1,1,failed,failed,failed,failed,1,no');
    assert.equal(fs.readFileSync(path.join(folder, 'samples.csv'), 'utf8').trim().split('\n').length, 102);
    assert.match(fs.readFileSync(path.join(folder, 'report.md'), 'utf8'), /\| nothing is lost \| 0 of 1 \| a step was gone \|/);
    assert.deepEqual(kept.comparisons[0].pairs, [[100, 101], [100, 103]]);
    const compared = fs.readFileSync(path.join(folder, 'comparisons.csv'), 'utf8').trim().split('\n');
    assert.equal(compared[0], 'part,what,size,before,after,pairs,change,from,until,limit,met');
    assert.match(compared[1], /^cost,A round,,before,closed,2,2,1,3,,$/);
  } finally {
    fs.rmSync(folder, { recursive: true, force: true });
  }
});
