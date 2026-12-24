import { expect, test } from "vitest";
import { latest } from "./latest.ts";

test("an answer counts unless a later request has one", () => {
  const ask = latest();
  const [first, second, third] = [ask(), ask(), ask()];
  expect(second()).toBe(true);
  expect(first()).toBe(false);
  expect(third()).toBe(true);
});
