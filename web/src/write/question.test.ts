import { expect, test, vi } from "vitest";
import type { Poll } from "../api/entities.ts";
import { status } from "../api/testing.ts";
import {
  durations,
  fields,
  flaw,
  isBegun,
  newQuestion,
  posed,
  samePoll,
} from "./question.ts";

const limits = {
  max_options: 4,
  max_characters_per_option: 100,
  min_expiration: 1,
  max_expiration: 2_592_000,
};
const asking = (...choices: string[]) => ({ ...newQuestion(), choices });

test("an empty field waits until all answers are there", () => {
  const count = (...choices: string[]) => fields(choices, limits);
  expect(count()).toBe(2);
  expect(count("Tea")).toBe(2);
  expect(count("Tea", "Coffee")).toBe(3);
  expect(count("Tea", "", "Juice")).toBe(4);
  expect(count("Tea", " ", "", "")).toBe(2);
  expect(count("a", "b", "c", "d")).toBe(4);
  // Nothing that somebody has written disappears.
  expect(fields(["a", "b", "c"], { ...limits, max_options: 2 })).toBe(3);
  expect(fields(["a", "b", "c", "d"])).toBe(4);
});

test("the durations stay within the limits", () => {
  const all = [300, 1800, 3600, 21_600, 86_400, 259_200, 604_800, 2_592_000];
  expect(durations(limits)).toEqual(all);
  expect(durations()).toEqual(all);
  expect(
    durations({ ...limits, min_expiration: 1800, max_expiration: 86_400 }),
  ).toEqual(all.slice(1, 5));
  expect(durations()).toContain(newQuestion().duration);
});

test("the first answer to correct is named", () => {
  const long = "🦊".repeat(101);
  const found = (...choices: string[]) => flaw(asking(...choices), limits);
  expect(found("Tea", "Coffee")).toBeUndefined();
  expect(found("Tea", "", " ", "Coffee")).toBeUndefined();
  expect(found("Tea", "tea")).toBeUndefined();
  expect(found()).toMatchObject({ at: 0, reason: "few" });
  expect(found("Tea")).toMatchObject({ at: 1, reason: "few" });
  expect(found("Tea", "  ")).toMatchObject({ at: 1, reason: "few" });
  expect(found("", "Tea")).toMatchObject({ at: 0, reason: "few" });
  expect(found("Tea", "", "Tea ")).toMatchObject({ at: 2, reason: "twice" });
  expect(found("Tea", long)).toEqual({ at: 1, reason: "long", over: 1 });
  // Spaces around it do not count.
  expect(found("Tea", ` ${long.slice(2)} `)).toBeUndefined();
  // Without the limits only Fedis counts.
  expect(flaw(asking("Tea", long))).toBeUndefined();
});

test("only what somebody has written reaches Fedis", () => {
  expect(isBegun(asking("", " "))).toBe(false);
  expect(isBegun(asking("", "Tea"))).toBe(true);
  const question = asking(" Tea", "", "Black  coffee ", " ");
  expect(posed({ ...question, hidden: true, duration: 300 })).toEqual({
    options: ["Tea", "Black  coffee"],
    expires_in: 300,
    multiple: false,
    hide_totals: true,
  });
  expect(posed({ ...question, multiple: true })).toMatchObject({
    multiple: true,
    hide_totals: false,
  });
});

test("a poll is recognized by everything that was sent", () => {
  const sent = posed(asking("Tea", "Coffee"));
  const same = (
    {
      hidden = false,
      seconds = 86_401,
      ...more
    }: Partial<Poll> & {
      hidden?: boolean;
      seconds?: number;
    },
    letter: typeof sent | undefined = sent,
  ) => {
    const { created_at } = status("1");
    const end = new Date(Date.parse(created_at) + seconds * 1000);
    const poll: Poll = {
      ...{ id: "5", multiple: false, expired: false },
      ...{ votes_count: 0, voters_count: null },
      expires_at: end.toISOString(),
      options: ["Tea", "Coffee"].map((title) => ({
        ...{ title, votes_count: hidden ? null : 0 },
      })),
      ...more,
    };
    return samePoll({ poll, created_at }, letter);
  };
  const options = (...titles: string[]) => ({
    options: titles.map((title) => ({ title, votes_count: 0 })),
  });
  expect(same({})).toBe(true);
  expect(same({ multiple: true })).toBe(false);
  expect(same({ seconds: 259_200 })).toBe(false);
  expect(same({ seconds: 3600 })).toBe(false);
  expect(same(options("Coffee", "Tea"))).toBe(false);
  expect(same(options("Tea"))).toBe(false);
  expect(same(options("Tea", "Coffee", "Juice"))).toBe(false);
  expect(same({ hidden: true })).toBe(false);
  expect(same({ hidden: true }, { ...sent, hide_totals: true })).toBe(true);
  expect(same({}, { ...sent, hide_totals: true })).toBe(false);
  // After the end the votes are there in any case.
  expect(same({ expired: true }, { ...sent, hide_totals: true })).toBe(true);
  // A post has a poll only if the letter had one.
  const { created_at } = status("1");
  expect(samePoll({ poll: null, created_at }, undefined)).toBe(true);
  expect(samePoll({ poll: null, created_at }, sent)).toBe(false);
});

test("the poll of a published post keeps its end until somebody chooses", () => {
  const from = Date.parse("2026-01-01T00:00:00Z");
  vi.useFakeTimers({ now: from });
  const ends = "2026-01-01T01:00:00.400Z";
  const kept = { ...asking("Tea", "Coffee"), duration: 0, ends };
  const patient = { ...limits, min_expiration: 300 };
  expect(posed(kept).expires_in).toBe(3601);
  expect(posed({ ...kept, duration: 300 }).expires_in).toBe(300);
  expect(flaw(kept, patient)).toBeUndefined();

  // Fedis refuses an end that is too close or has passed.
  vi.setSystemTime(from + 3500_000);
  expect(flaw(kept, patient)).toMatchObject({ at: -1, reason: "ended" });
  expect(flaw(kept)).toBeUndefined();
  vi.setSystemTime(from + 3700_000);
  expect(flaw(kept)).toMatchObject({ at: -1, reason: "ended" });
  expect(flaw({ ...kept, duration: 300 })).toBeUndefined();
  // The answers come first.
  expect(flaw({ ...kept, choices: ["Tea"] })).toMatchObject({ reason: "few" });
  vi.useRealTimers();
});
