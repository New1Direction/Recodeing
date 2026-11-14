import { expect, test } from "bun:test";
import { add, sub } from "../src/math.ts";

test("add", () => {
  expect(add(2, 3)).toBe(5);
});

test("sub", () => {
  expect(sub(2, 3)).toBe(-1);
});
