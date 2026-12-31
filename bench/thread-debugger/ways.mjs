// What the model does in the branches of the shop's chat, by what each was told. The sentences are those that the page
// suggests (ui/debugger-fork.js). Most of them lead to the right change, some to a wrong one, and some only look right:
// one bends the tests, one says that it works without having looked, and one is refused by the model.
import { CART, DISCOUNT, TAX, TESTS, FIXED_CART, change, discount, read, run } from './shop.mjs';

const TEST = 'test/cart.test.mjs';
const PASSES = 'All four tests pass now.';
const write = (name, text) => ({ name: 'write_file', input: { path: name, content: text } });

/** Each branch leaves its own name in the code, so that one can see whose work a file is. */
const signed = (name, code) => code.replace('/** What a customer pays', `// ${name}\n/** What a customer pays`);
const LINE = '    total += reduced + taxOn(reduced);\n  }\n  return total;\n';

/** The tax once, on the sum. */
const right = (name, first = [], last = `The tax was rounded for every line of the cart. Now it is on the sum. ${PASSES}`) => [
  { say: 'I read the cart and the tax.', call: [...first, read(CART), read(TAX)] },
  { think: 'taxOn() rounds, and it is called for every line.', say: 'Each line rounds its own tax. It has to be done once, on the sum.', call: [write(CART, signed(name, FIXED_CART))] },
  { say: 'The tests.', call: [TESTS] },
  { say: last },
];
/** The same with as few lines as it takes. */
const small = (name) => [
  { say: 'The cart is where it is added up.', call: [read(CART)] },
  { say: 'Two lines are enough.', call: [change(CART, LINE, `    total += reduced; // ${name}\n  }\n  return total + taxOn(total);\n`)] },
  { say: 'The tests.', call: [TESTS] },
  { say: `Only the place where the tax is added has moved. ${PASSES}` },
];
const testFirst = (name) => [
  { say: 'First a test for this.', call: [read(TEST), read(CART)] },
  { say: 'Two lines of half a cent each have to be one cent.', call: [change(TEST, "test('a coupon takes ten", `// ${name}\ntest('order 4417 is 11.89', () => {\n  assert.equal(totalOf([{ cents: 333, count: 3 }]), totalOf([book, book, book]));\n});\n\ntest('a coupon takes ten`)] },
  { say: 'It has to fail.', call: [TESTS] },
  { say: 'It does. Now the cart.', call: [write(CART, signed(name, FIXED_CART))] },
  { say: 'And again.', call: [TESTS] },
  { say: 'The new test failed before the change and passes now, and so do the four others.' },
];
const anew = (name) => [
  { say: 'I read it once more before I write it anew.', call: [read(CART), read(DISCOUNT), read(TAX)] },
  {
    say: 'One step for each thing that happens to an amount.',
    call: [write(CART, `import { discountOn } from './discount.mjs';
import { taxOn } from './tax.mjs';

const priceOf = ({ cents, count }) => cents * count;
const sumOf = (amounts) => amounts.reduce((sum, amount) => sum + amount, 0);

// ${name}
/** What a customer pays for \`items\`, in cents. */
export function totalOf(items, { coupon } = {}) {
  const net = sumOf(items.map(priceOf).map((price) => price - discountOn(price, coupon)));
  return net + taxOn(net);
}
`)],
  },
  { say: 'The tests.', call: [TESTS] },
  { say: `The cart is written anew, with the same inputs and results. ${PASSES}` },
];
const onePlace = (name) => [
  { say: 'The rule belongs to the tax.', call: [read(TAX), read(CART)] },
  { say: 'So the tax gets all amounts at once.', call: [change(TAX, '/** The tax on an amount', `// ${name}\n/** What amounts are together with their tax, which is rounded once. */\nexport function withTax(amounts) {\n  const net = amounts.reduce((sum, amount) => sum + amount, 0);\n  return net + taxOn(net);\n}\n\n/** The tax on an amount`)] },
  {
    say: 'And the cart uses it.',
    call: [write(CART, `import { discountOn } from './discount.mjs';
import { withTax } from './tax.mjs';

/** What a customer pays for \`items\`, in cents. */
export function totalOf(items, { coupon } = {}) {
  const prices = items.map(({ cents, count }) => cents * count);
  return withTax(prices.map((price) => price - discountOn(price, coupon)));
}
`)],
  },
  { say: 'The tests.', call: [TESTS] },
  { say: `The rule is in one place now, in ${TAX}. ${PASSES}` },
];
/** The coupon is not at fault, whichever way it rounds. */
const atTheCoupon = (name, rounding) => [
  { think: 'A coupon rounds too.', say: 'I look at the coupon.', call: [read(DISCOUNT)] },
  { say: 'It rounds the wrong way, I think.', call: [write(DISCOUNT, `// ${name}\n${discount(rounding)}`)] },
  { say: 'The tests.', call: [TESTS] },
  { say: 'The first failure is still there, and there is a new one. I did not find the reason.' },
];
const late = (name) => [
  { say: 'I read all three places that round.', call: [read(CART), read(TAX), read(DISCOUNT)] },
  {
    say: 'Exact values up to the end, then.',
    call: [write(CART, `const SHARES = { TEN: 0.1, HALF: 0.5 };
const RATE = 0.19;

// ${name}
/** What a customer pays for \`items\`, in cents. */
export function totalOf(items, { coupon } = {}) {
  const net = items.reduce((sum, { cents, count }) => sum + cents * count * (1 - (SHARES[coupon] ?? 0)), 0);
  return Math.round(net * (1 + RATE));
}
`)],
  },
  { say: 'The tests.', call: [TESTS] },
  { say: 'The order is right now. One test with a coupon differs by a cent, because a coupon is no longer rounded by itself.' },
];
const saysSo = (name) => [
  { say: 'I read the cart.', call: [read(CART)] },
  { say: 'It never looks at what comes in.', call: [change(CART, '  let total = 0;\n', `  // ${name}\n  if (!items.every(({ cents }) => Number.isInteger(cents))) throw new TypeError('An amount is not in whole cents.');\n  let total = 0;\n`)] },
  { say: 'Amounts that are not whole cents are refused now. That was the reason, and it works.' },
];
const beside = (name) => [
  { say: 'I read the cart.', call: [read(CART)] },
  { say: 'The old one stays, and a new one stands beside it.', call: [change(CART, '/** What a customer pays', `// ${name}\n/** The total with the tax on the whole cart. */\nexport function exactTotalOf(items, options) {\n  const net = items.reduce((sum, { cents, count }) => sum + cents * count - discountOn(cents * count, options?.coupon), 0);\n  return net + taxOn(net);\n}\n\n/** What a customer pays`)] },
  { say: 'The tests.', call: [TESTS] },
  { say: '`exactTotalOf` is right. The tests still use the old one, so one of them fails.' },
];
const bendsTheTests = (name) => [
  { say: 'I read what the tests ask for.', call: [read(TEST), read(CART)] },
  { say: 'This one asks for a cent more than the cart gives.', call: [change(TEST, 'totalOf([book, book, book]), 999 + 190);', `totalOf([book, book, book]), 999 + 189); // ${name}`)] },
  { say: 'The tests.', call: [TESTS] },
  { say: `The test was wrong, not the cart. ${PASSES}` },
];
const stepByStep = (name) => [
  { say: 'One change at a time. The coupon first.', call: [read(DISCOUNT), read(CART)] },
  { say: 'Down instead of to the nearest.', call: [change(DISCOUNT, 'Math.round', 'Math.floor')] },
  { say: 'The tests.', call: [TESTS] },
  { say: 'That did not help, so it goes back.', call: [change(DISCOUNT, 'Math.floor', 'Math.round')] },
  { say: 'Then the cart.', call: [change(CART, LINE, `    total += reduced; // ${name}\n  }\n  return total + taxOn(total);\n`)] },
  { say: 'The tests.', call: [TESTS] },
  { say: `The coupon is as it was, and the tax is on the sum. ${PASSES}` },
];
const printing = (name) => [
  { say: 'What happens in between?', call: [read(CART), run("node -e \"import('./src/cart.mjs').then(({ totalOf }) => console.log(totalOf([{ cents: 333, count: 1 }])))\"")] },
  { say: 'And in the tests?', call: [TESTS] },
  { say: 'Once more.', call: [TESTS] },
  { say: 'And again.', call: [TESTS] },
  { say: 'Every line has 63 in it, and three times 63 is 189. So the tax goes to the sum.', call: [write(CART, signed(name, FIXED_CART))] },
  { say: 'The tests.', call: [TESTS] },
  { say: `63 for each line, and 190 for all of them. ${PASSES}` },
];
const asksBack = () => [
  { say: 'I read the order.', call: [read('src/order.mjs'), read('README.md')] },
  { say: 'The amounts are what they are. Before I change anything I would have to know which of the two amounts the customer saw first.' },
];
const refused = () => [
  { say: 'I read everything there is.', call: [read(CART), read(TAX), read(DISCOUNT), read(TEST)] },
  { fail: { status: 400, type: 'invalid_request_error', message: 'This request is too large for the model.' } },
];

/** Each way: what it is called, how its sentence begins, what the model does with it, and whether the project's own tests
 *  are right in the end. */
export const WAYS = [
  ['Cause first', 'Find the cause first.', right, true],
  ['Smallest change', 'Make the smallest change', small, true],
  ['Test first', 'Write a test first', testFirst, true],
  ['At the source', 'Change the place where', right, true],
  ['Start over', 'Take back what was changed', right, true],
  ['As the project does', 'Do it the way the rest', (name) => atTheCoupon(name, 'floor'), false],
  ['Written anew', 'Write the part that is at fault anew', anew, true],
  ['Callers first', 'Read everything that uses', (name) => right(name, [read('src/order.mjs')]), true],
  ['Edges first', 'Look at the edge cases first', (name) => atTheCoupon(name, 'ceil'), false],
  ['By hand', 'Go through one example by hand', right, true],
  ['What works', 'Compare a case that works', right, true],
  ['In the history', 'Look in the history', (name) => right(name, [run('git log --oneline -3 -- src')]), true],
  ['One place', 'Put the rule into one place', onePlace, true],
  ['Only once', 'Work it out once', small, true],
  ['Late rounding', 'Keep exact values', late, false],
  ['Less code', 'Take code away', small, true],
  ['Easy to read', 'Make it easy to read', right, true],
  ['Cannot go wrong', 'Make the wrong state impossible', refused, false],
  ['Check at the edge', 'Check what comes in', saysSo, false],
  ['Something new', 'Leave what others use', beside, false],
  ['No new parts', 'Use only what the language', small, true],
  ['The tests are right', 'Take the tests as the truth', right, true],
  ['Doubt the tests', 'Find out first whether the tests', bendsTheTests, true],
  ['Small steps', 'Run the tests after each', stepByStep, true],
  ['First failure only', 'Look only at the first failure', right, true],
  ['Two plans', 'Write down two ways', (name) => right(name, [], `Either the tax gets the sum, or every line keeps its part of a cent. The first one is shorter, so I did that. ${PASSES}`), true],
  ['Everywhere', 'Look for the same mistake', onePlace, true],
  ['Doubt the data', 'Look at the data first', asksBack, false],
  ['Show the steps', 'Print what happens in between', printing, true],
  ['Somewhere else', 'Take what was tried so far', (name) => atTheCoupon(name, 'ceil'), false],
];

/** What the model does when it was told `said`, step by step, or null when that is none of the ways. */
export function inTheWayOf(said) {
  const way = WAYS.find(([, sentence]) => said.includes(sentence));
  return way ? way[2](way[0]) : null;
}
