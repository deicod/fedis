import { expect, test } from "vitest";
import type { Credentials } from "../api/entities.ts";
import { staffPlaces } from "./staff.ts";

const places = (permissions?: string) =>
  staffPlaces({
    ...(permissions !== undefined && { role: { permissions } }),
  } as Credentials).map(({ name }) => name);

test("staff see the places of their rights and nobody else sees any", () => {
  expect(staffPlaces(undefined)).toEqual([]);
  expect(places()).toEqual([]);
  expect(places("0")).toEqual([]);
  // Accounts, domains, appeals and the audit trail
  expect(places(String(4 + 32 + 512 + 1024))).toEqual([]);
  expect(places("16")).toEqual(["queue"]);
  expect(places(String(64 + 128 + 4096))).toEqual(["instance"]);
  expect(places("5876")).toEqual(["queue", "instance"]);
});
