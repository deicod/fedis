import { expect, test } from "vitest";
import { when } from "./time.ts";

const now = new Date(2026, 11, 24, 12).getTime();
const at = (...date: [number, number, number, number, number?]) =>
  new Date(...date).toISOString();

test.for([
  [at(2026, 11, 24, 12), "now", "jetzt"],
  [at(2026, 11, 24, 11, 1), "59 minutes ago", "vor 59 Minuten"],
  [at(2026, 11, 24, 11), "1 hour ago", "vor 1 Stunde"],
  [at(2026, 11, 23, 12, 1), "23 hours ago", "vor 23 Stunden"],
  [at(2026, 11, 23, 12), "Dec 23", "23. Dez."],
  [at(2025, 11, 24, 12), "Dec 24, 2025", "24. Dez. 2025"],
  [at(2026, 11, 24, 15, 30), "in 3 hours", "in 3 Stunden"],
  [at(2027, 0, 2, 12), "Jan 2, 2027", "2. Jan. 2027"],
] as const)("%s is %s", ([time, english, german]) => {
  expect(when(time, now, "en")).toBe(english);
  expect(when(time, now, "de")).toBe(german);
});
