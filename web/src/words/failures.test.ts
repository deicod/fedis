import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { Failure, type Kind } from "../api/failure.ts";
import { explain, type Situation } from "./failures.ts";

const design = readFileSync(
  `${import.meta.dirname}/../../../docs/web-design.md`,
  "utf8",
);

test.for<[string, Kind, Situation?, number?]>([
  ["Missing team permission", "denied", { profile: "project" }],
  ["Missing or hidden post", "missing"],
  ["Missing or hidden profile", "missing", { about: "profile" }],
  ["Rate limit", "limited", {}, 40],
  ["Server unreachable", "unreachable", { draft: true }],
  ["Request refused", "refused"],
  ["No room for a file", "full"],
  ["Access renewed during a change", "expired"],
  ["Signed out elsewhere", "signed-out"],
  ["Access to the profile lost", "removed"],
])("%s has the documented text", ([name, kind, situation, seconds]) => {
  const text = explain(new Failure(kind, seconds), "en", situation);
  expect(design).toContain(`\n| ${name} | ${text} |\n`);
});

test("times and context change the text in both languages", () => {
  const limited = (seconds?: number) => new Failure("limited", seconds);
  expect(explain(limited(), "en")).toMatch(/Try again in 1 minute\.$/);
  expect(explain(limited(0), "en")).toMatch(/Try again in 1 second\.$/);
  expect(explain(limited(90), "en")).toMatch(/Try again in 2 minutes\.$/);
  expect(explain(limited(40), "de")).toBe(
    "Das war viel in einer Minute. Versuch es in 40 Sekunden noch einmal.",
  );
  const silent = new Failure("unreachable");
  expect(explain(silent, "en")).toBe("Fedis isn't answering.");
  expect(explain(silent, "de", { draft: true })).toBe(
    "Fedis antwortet nicht. Dein Text ist noch da.",
  );
  // Without a profile a wrong password is not a missing permission.
  expect(explain(new Failure("denied"), "de")).toMatch(/nicht angenommen/);
});
