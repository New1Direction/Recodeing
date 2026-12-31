// Every way through the shop's chat ends as it says: what the model does is done here to a new shop, without Recodeing.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { FILES, writeShop } from './shop.mjs';
import { WAYS, inTheWayOf } from './ways.mjs';

/** Does what a call of the model asks for in `folder`. */
function carryOut({ name, input }, folder) {
  const at = (file) => path.join(folder, file);
  if (name === 'write_file') fs.writeFileSync(at(input.path), input.content);
  if (name !== 'patch') return;
  for (const { path: file, old_text: before, new_text: now } of input.edits) {
    const text = fs.readFileSync(at(file), 'utf8');
    assert.equal(text.split(before).length, 2, `the place in ${file} is there once: ${before}`);
    fs.writeFileSync(at(file), text.replace(before, () => now));
  }
}

const isRight = (folder) => {
  // Without this a test run inside of one says nothing.
  const { NODE_TEST_CONTEXT: _, ...env } = process.env;
  return spawnSync(process.execPath, ['--test'], { cwd: folder, env }).status === 0;
};

test('there are thirty ways, each with a sentence of its own', () => {
  assert.equal(WAYS.length, 30);
  assert.equal(new Set(WAYS.map(([name]) => name)).size, 30);
  for (const [name, sentence] of WAYS) assert.equal(WAYS.find(([, other]) => sentence.includes(other))[0], name);
  assert.equal(inTheWayOf('Yes, fix it.'), null);
});

for (const [name, , plan, ends] of WAYS) {
  test(`"${name}" ends with tests that ${ends ? 'pass' : 'fail'}`, (context) => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), 'ways-'));
    context.after(() => fs.rmSync(folder, { recursive: true }));
    writeShop(folder);
    for (const { call = [] } of plan(name)) for (const one of call) carryOut(one, folder);
    assert.equal(isRight(folder), ends);
    const changed = Object.entries(FILES).filter(([file, text]) => fs.readFileSync(path.join(folder, file), 'utf8') !== text);
    const signs = changed.filter(([file]) => fs.readFileSync(path.join(folder, file), 'utf8').includes(name));
    assert.equal(signs.length > 0, changed.length > 0, 'a branch that changed something left its name');
  });
}
