// A shop that takes a cent too little: the project that the agent of the story works on, and what an agent can do to it.
import fs from 'node:fs';
import path from 'node:path';

export const CART = 'src/cart.mjs';
export const DISCOUNT = 'src/discount.mjs';
export const TAX = 'src/tax.mjs';

/** The tax is rounded for every line of the cart, and the cents that are cut off add up. */
const BROKEN_CART = `import { discountOn } from './discount.mjs';
import { taxOn } from './tax.mjs';

/** What a customer pays for \`items\`, in cents. */
export function totalOf(items, { coupon } = {}) {
  let total = 0;
  for (const { cents, count } of items) {
    const price = cents * count;
    const reduced = price - discountOn(price, coupon);
    total += reduced + taxOn(reduced);
  }
  return total;
}
`;

export const FIXED_CART = `import { discountOn } from './discount.mjs';
import { taxOn } from './tax.mjs';

/** What a customer pays for \`items\`, in cents. The tax is on the whole cart, so it is rounded only once. */
export function totalOf(items, { coupon } = {}) {
  let net = 0;
  for (const { cents, count } of items) {
    const price = cents * count;
    net += price - discountOn(price, coupon);
  }
  return net + taxOn(net);
}
`;

export const discount = (rounding) => `const COUPONS = { TEN: 0.1, HALF: 0.5 };

/** What a coupon takes off an amount, in cents. */
export function discountOn(cents, coupon) {
  const share = COUPONS[coupon] ?? 0;
  return Math.${rounding}(cents * share);
}
`;

export const FILES = {
  'package.json': '{\n  "name": "small-shop",\n  "type": "module",\n  "scripts": { "test": "node --test" }\n}\n',
  'README.md': '# Small shop\n\nCounts what a cart costs, with coupons and tax. All amounts are cents.\n',
  'AGENTS.md': '# Rules\n\nAmounts are whole cents. Run `node --test` after a change.\n',
  [CART]: BROKEN_CART,
  [DISCOUNT]: discount('round'),
  [TAX]: `const RATE = 0.19;

/** The tax on an amount, in whole cents. */
export function taxOn(cents) {
  return Math.round(cents * RATE);
}
`,
  'src/order.mjs': `import { totalOf } from './cart.mjs';

export function orderOf(id, items, options) {
  return { id, items, total: totalOf(items, options), at: new Date(0).toISOString() };
}
`,
  'test/cart.test.mjs': `import assert from 'node:assert/strict';
import test from 'node:test';
import { totalOf } from '../src/cart.mjs';

const book = { cents: 333, count: 1 };

test('one item costs its price and the tax', () => {
  assert.equal(totalOf([{ cents: 1000, count: 2 }]), 2380);
});

test('the tax is rounded once, on the whole cart', () => {
  assert.equal(totalOf([book, book, book]), 999 + 190);
});

test('a coupon takes ten percent off, and half a cent more', () => {
  assert.equal(totalOf([{ cents: 1005, count: 1 }], { coupon: 'TEN' }), 904 + 172);
});

test('a coupon takes no more than its share', () => {
  assert.equal(totalOf([{ cents: 1003, count: 1 }], { coupon: 'TEN' }), 903 + 172);
});
`,
};

/** The project, in an empty folder. \`more\` files that nobody needs make it as large as a real one. */
export function writeShop(folder, more = 0) {
  const write = (name, text) => {
    const file = path.join(folder, name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, text);
  };
  for (const [name, text] of Object.entries(FILES)) write(name, text);
  for (let at = 1; at <= more; at += 1) {
    const part = String(Math.ceil(at / 100)).padStart(3, '0');
    write(`src/pages/${part}/page-${at}.mjs`, `export const title = 'Page ${at}';\nexport const render = () => \`<h1>\${title}</h1>\`;\n`);
  }
}

export const read = (name) => ({ name: 'read_file', input: { path: name } });
export const run = (command) => ({ name: 'execute_command', input: { command } });
export const change = (name, before, now) => ({ name: 'patch', input: { dry_run: false, edits: [{ path: name, old_text: before, new_text: now }] } });
export const TESTS = run('node --test');
