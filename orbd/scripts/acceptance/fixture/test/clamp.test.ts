import { expect, test } from "bun:test";
import { clamp } from "../src/math.ts";

test("clamp keeps values inside the range", () => {
  expect(clamp(5, 0, 10)).toBe(5);
});

test("clamp limits values below and above the range", () => {
  expect(clamp(-3, 0, 10)).toBe(0);
  expect(clamp(42, 0, 10)).toBe(10);
});

test("clamp rejects an inverted range", () => {
  expect(() => clamp(1, 5, 0)).toThrow(RangeError);
});
