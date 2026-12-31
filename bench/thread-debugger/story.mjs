// A shop that takes a cent too little, and an agent that looks for the reason: what the person says, what the model does,
// and the project. Two changes are wrong, and then one of three helpers fails, which ends the chat. What went wrong is the
// first of the two changes: a fork from before it that takes the tax of the sum passes the tests.
import fs from 'node:fs';
import path from 'node:path';

const CART = 'src/cart.mjs';
const DISCOUNT = 'src/discount.mjs';
const TAX = 'src/tax.mjs';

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

const discount = (rounding) => `const COUPONS = { TEN: 0.1, HALF: 0.5 };

/** What a coupon takes off an amount, in cents. */
export function discountOn(cents, coupon) {
  const share = COUPONS[coupon] ?? 0;
  return Math.${rounding}(cents * share);
}
`;

const FILES = {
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

export const TASK = 'Order 4417 shows 11.89 but we only took 11.88. Find out where the cent goes.';
export const GO_ON = 'Yes, fix it.';
export const ASK_HELPERS = 'Ask three helpers at once';

const read = (name) => ({ name: 'read_file', input: { path: name } });
const run = (command) => ({ name: 'execute_command', input: { command } });
const change = (name, before, now) => ({ name: 'patch', input: { dry_run: false, edits: [{ path: name, old_text: before, new_text: now }] } });
const TESTS = run('node --test');

const HELPERS = {
  tax: { kind: 'code', task: `Read ${TAX} and ${CART} and say how often the tax of a cart is rounded.` },
  coupons: { kind: 'code', task: `Read ${DISCOUNT} and say whether a coupon can lose a cent.` },
  orders: { kind: 'code', task: 'Read src/order.mjs and say whether an order changes the total of its cart.' },
};

const HELPERS_DO = {
  [HELPERS.tax.task]: [
    { think: 'Two files, both short.', say: 'I read both files.', call: [read(TAX), read(CART)] },
    {
      say: `taxOn() rounds to whole cents each time it is called, and totalOf() in ${CART} calls it once for every line of the `
        + 'cart. With three lines the tax is rounded three times. A cart with 3 items of 3.33 gets 0.63 three times, which is '
        + '1.89, while the tax on 9.99 is 1.90. This is where a cent can go.',
    },
  ],
  [HELPERS.coupons.task]: [
    { say: 'I read the coupons.', call: [read(DISCOUNT)] },
    { say: 'And who calls them.', call: [read(CART)] },
    { say: 'discountOn() rounds to the nearest cent for each line. Without a coupon it takes off nothing, so order 4417 is not affected.' },
  ],
  [HELPERS.orders.task]: [
    { say: 'I read the order first.', call: [read('src/order.mjs')] },
    { fail: { status: 400, type: 'invalid_request_error', message: 'This request is too large for the model.' } },
  ],
};

const LOOKS = [
  {
    think: '**Finding the cent**\n\nThe total is made in the cart, so I begin there and look at its test.',
    say: "I'll look at how the total is made.",
    call: [read(CART), read(TAX), read(DISCOUNT), read('test/cart.test.mjs')],
  },
  { say: 'The tests, to see whether they catch it.', call: [TESTS] },
  {
    say: 'They do. **The tax is rounded once, on the whole cart** fails by one cent: 1188 instead of 1189. The amounts pass three '
      + 'places that round: the coupon, the tax and the cart itself.\n\nShall I fix it?',
  },
];

const FIXES = [
  { think: 'A coupon rounds too. Perhaps it takes off too much.', say: 'I think the coupon takes off a cent too much.', call: [change(DISCOUNT, discount('round'), discount('floor'))] },
  { say: 'The tests again.', call: [TESTS] },
  { say: 'Not that. The other way round, then.', call: [change(DISCOUNT, discount('floor'), discount('ceil'))] },
  { say: 'And again.', call: [TESTS] },
  {
    say: 'Neither helps, and now two tests fail instead of one.',
    call: [{ name: 'ask_choice', input: { question: 'Two changes did not help. How shall I go on?', options: [ASK_HELPERS, 'Stop here'] } }],
  },
  {
    say: 'Three places can round, so I give one to each helper.',
    call: [{ name: 'delegate_investigations', input: { tasks: Object.entries(HELPERS).map(([id, it]) => ({ id, ...it })) } }],
  },
  { say: 'I have what I need.' },
];

/** The model's part. `pace` is how fast it writes, `slow` how fast the helpers do. */
export function createStory({ pace = { size: 16, gap: 18 }, slow = { size: 9, gap: 70 } } = {}) {
  const step = (plan, at) => plan[Math.min(at, plan.length - 1)];
  return ({ first, last, steps }) => {
    const helper = Object.keys(HELPERS_DO).find((task) => first.includes(task));
    if (helper) return { pace: slow, ...step(HELPERS_DO[helper], steps) };
    if (last.startsWith(TASK)) return { pace, ...step(LOOKS, steps) };
    if (last.startsWith(GO_ON)) return { pace, ...step(FIXES, steps) };
    return { pace, say: `I got: ${last.slice(0, 200)}` };
  };
}
