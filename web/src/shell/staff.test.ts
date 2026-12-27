import { expect, test, vi } from "vitest";
import type { Connection } from "../api/connection.svelte.ts";
import type { Credentials } from "../api/entities.ts";
import { passOf } from "../api/pass.svelte.ts";
import { Store } from "../api/store.ts";
import { judging, queueParts, staffPlaces } from "./staff.ts";

const account = (permissions?: string) =>
  ({
    ...(permissions !== undefined && { role: { permissions } }),
  }) as Credentials;
const places = (permissions?: string) =>
  staffPlaces(account(permissions)).map(({ name }) => name);

test("staff see the places of their rights and nobody else sees any", () => {
  expect(staffPlaces(undefined)).toEqual([]);
  expect(places()).toEqual([]);
  expect(places("0")).toEqual([]);
  expect(places("4")).toEqual(["log"]);
  expect(places("32")).toEqual(["servers"]);
  expect(places("16")).toEqual(["queue"]);
  expect(places("512")).toEqual(["queue"]);
  expect(places("1024")).toEqual(["people"]);
  expect(places(String(64 + 128 + 4096))).toEqual(["instance"]);
  expect(places("5876")).toEqual([
    "queue",
    "people",
    "servers",
    "instance",
    "log",
  ]);
});

test("the queue has cases and appeals only for those who may read them", () => {
  const parts = (permissions?: string) => queueParts(account(permissions));
  expect(parts()).toEqual([]);
  expect(parts(String(4 + 32 + 64 + 1024))).toEqual([]);
  expect(parts("16")).toEqual(["cases"]);
  expect(parts("512")).toEqual(["appeals"]);
  expect(parts("5876")).toEqual(["appeals", "cases"]);
});

test("only whoever is at work as staff gets a way to a profile", () => {
  vi.useFakeTimers();
  try {
    const store = new Store();
    const at = (permissions: string, own = store) =>
      judging(
        {
          store: own,
          session: { acting: { account: account(permissions) } },
        } as unknown as Connection,
        "7",
      );
    expect(at("5876")).toBeUndefined();
    const pass = passOf(store);
    pass.begin("bearer", 1800);
    expect(at("5876")).toBe("/admin/accounts/7");
    expect(at("16")).toBeUndefined();
    expect(at("0")).toBeUndefined();
    // Another profile and another login have a store of their own.
    expect(at("5876", new Store())).toBeUndefined();
    vi.advanceTimersByTime(1_799_000);
    expect(at("5876")).toBe("/admin/accounts/7");
    vi.advanceTimersByTime(1000);
    expect(at("5876")).toBeUndefined();
    pass.begin("bearer", 1800);
    pass.end();
    expect(at("5876")).toBeUndefined();
  } finally {
    vi.useRealTimers();
  }
});
