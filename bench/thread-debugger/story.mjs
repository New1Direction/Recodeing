// A shop that takes a cent too little, and an agent that looks for the reason: what the person says, what the model does,
// and the project. Two changes are wrong, and then one of three helpers fails, which ends the chat. What went wrong is the
// first of the two changes: a fork from before it that takes the tax of the sum passes the tests.
import { CART, DISCOUNT, TAX, TESTS, change, discount, read } from './shop.mjs';
import { inTheWayOf } from './ways.mjs';

export { FIXED_CART, writeShop } from './shop.mjs';

export const TASK = 'Order 4417 shows 11.89 but we only took 11.88. Find out where the cent goes.';
export const GO_ON = 'Yes, fix it.';
export const ASK_HELPERS = 'Ask three helpers at once';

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

/** What the model says that a request took: about a token for four characters, most of them known from the one before. */
function usageOf(body, isFirst) {
  const all = Math.ceil(JSON.stringify(body).length / 4);
  const known = isFirst ? 0 : Math.floor(all * 0.9);
  const written = all - known;
  const cache_creation = { ephemeral_5m_input_tokens: written, ephemeral_1h_input_tokens: 0 };
  return { input_tokens: 12, cache_creation_input_tokens: written, cache_read_input_tokens: known, cache_creation };
}

/** The model's part. `pace` is how fast it writes, `slow` how fast the helpers do, and `inBranches` how fast it does in the
 *  branches of the chat. */
export function createStory({ pace = { size: 16, gap: 18 }, slow = { size: 9, gap: 70 }, inBranches = { size: 40, gap: 12 } } = {}) {
  const step = (plan, at) => plan[Math.min(at, plan.length - 1)];
  const part = ({ first, last, steps }) => {
    const helper = Object.keys(HELPERS_DO).find((task) => first.includes(task));
    if (helper) return { pace: slow, ...step(HELPERS_DO[helper], steps) };
    const plan = inTheWayOf(last);
    if (plan) return { pace: inBranches, ...step(plan, steps) };
    if (last.startsWith(TASK)) return { pace, ...step(LOOKS, steps) };
    if (last.startsWith(GO_ON)) return { pace, ...step(FIXES, steps) };
    return { pace, say: `I got: ${last.slice(0, 200)}` };
  };
  return (asked) => ({ usage: usageOf(asked.body, asked.body.messages.length < 3), ...part(asked) });
}
