import { expect, test } from "vitest";
import { ago, exact, span, when } from "./time.ts";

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

test.for([
  [at(2026, 11, 24, 12, 1), "now", "jetzt"],
  [at(2026, 11, 24, 11, 1), "59 minutes ago", "vor 59 Minuten"],
  [at(2026, 11, 23, 12, 1), "23 hours ago", "vor 23 Stunden"],
  [at(2026, 11, 23, 12), "1 day ago", "vor 1 Tag"],
  [at(2026, 10, 14, 12), "40 days ago", "vor 40 Tagen"],
] as const)("%s has waited since %s", ([time, english, german]) => {
  expect(ago(time, now, "en")).toBe(english);
  expect(ago(time, now, "de")).toBe(german);
});

test("the opened post names its day and minute", () => {
  const time = new Date(2026, 11, 24, 9, 5).toISOString();
  expect(exact(time, "de")).toBe("24. Dezember 2026 um 09:05");
  expect(exact(time, "en")).toMatch(/^December 24, 2026 at 9:05\sAM$/);
});

test.for([
  [300, "5 minutes", "5 Minuten"],
  [3600, "1 hour", "1 Stunde"],
  [21_600, "6 hours", "6 Stunden"],
  [86_400, "1 day", "1 Tag"],
  [2_592_000, "30 days", "30 Tage"],
] as const)("%i seconds are %s", ([seconds, english, german]) => {
  expect(span(seconds, "en")).toBe(english);
  expect(span(seconds, "de")).toBe(german);
});
