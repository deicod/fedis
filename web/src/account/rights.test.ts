import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import type { Rights } from "../api/team.ts";
import { explainRights, rights as words } from "../words/rights.ts";
import {
  abilities,
  ABILITIES,
  adjustable,
  compare,
  meaning,
  PERMISSIONS,
} from "./rights.ts";

const server = readFileSync(
  `${import.meta.dirname}/../../../src/database/permissions.rs`,
  "utf8",
);
const list = /const ACTIONS: \[&str; 18\] = \[(.*?)\];/s.exec(server)![1]!;
/** The closed list. The first 5 belong to editors, the first 14 to managers. */
const ACTIONS = [...list.matchAll(/"(\w+)"/g)].map(([, name]) => name!);
const editor: Rights = { role: "editor", permissions: ACTIONS.slice(0, 5) };
const manager: Rights = { role: "manager", permissions: ACTIONS.slice(0, 14) };
const owner: Rights = { role: "owner", permissions: ACTIONS };
const without = (rights: Rights, ...gone: string[]): Rights => ({
  ...rights,
  permissions: rights.permissions.filter((one) => !gone.includes(one)),
});
const and = (rights: Rights, ...more: string[]): Rights => ({
  ...rights,
  permissions: [...rights.permissions, ...more],
});

test("every permission of the closed list has words", () => {
  expect(PERMISSIONS.toSorted()).toEqual(ACTIONS.toSorted());
  expect(adjustable("owner")).toHaveLength(18);
  expect(adjustable("manager").toSorted()).toEqual(
    manager.permissions.toSorted(),
  );
  expect(adjustable("editor")).toEqual(adjustable("manager"));
  const all = Object.values(words().can);
  expect(new Set(all).size).toBe(ABILITIES.length);
});

test("roles differ in what their members can do", () => {
  expect(abilities(editor)).toEqual([
    ...["public", "editPublic", "quiet", "editQuiet", "files"],
  ]);
  expect(abilities(owner)).toEqual(ABILITIES);
  expect(compare(manager, owner)).toEqual({
    gone: [],
    added: ["invite", "members", "owners", "end"],
  });
  expect(abilities(null)).toEqual([]);
});

test("a permission promises nothing it cannot do alone", () => {
  // Fedis lets no editor write to followers, whatever the exceptions say.
  expect(compare(editor, and(editor, "read_followers_only")).added).toEqual([
    "readFollowers",
  ]);
  expect(
    compare(without(manager, "read_followers_only"), manager).added,
  ).toEqual(["readFollowers", "writeFollowers"]);
  // Writing in private needs reading.
  expect(compare(editor, and(editor, "send_direct")).added).toEqual([]);
  expect(meaning("send_direct", and(editor, "send_direct"))).toEqual({
    abilities: ["writePrivate"],
    without: ["read_direct"],
  });
  expect(meaning("read_direct", editor).abilities).toEqual(["readPrivate"]);
  expect(meaning("read_direct", manager)).toEqual({
    abilities: ["readPrivate", "writePrivate"],
    without: [],
  });
  // A boost is a post as well.
  expect(meaning("publish_public", manager).abilities).toEqual([
    "public",
    "boostPublic",
  ]);
  expect(
    compare(manager, without(manager, "manage_interactions")).gone,
  ).toEqual(["react", "boostPublic", "boostQuiet"]);
  expect(
    meaning("transfer_ownership", without(owner, "manage_memberships")).without,
  ).toEqual(["manage_memberships"]);
});

test("a member learns what is gone and what is new", () => {
  const explain = (before: Rights, after: Rights) =>
    explainRights({ profile: "team", before, after });
  expect(explain(manager, without(manager, "read_direct"))).toBe(
    "An owner has changed what you can do for @team. You can no longer: read private mentions; write, edit and delete private mentions.",
  );
  expect(explain(editor, and(editor, "edit_profile"))).toContain(
    "You can now also: change the profile and the defaults for new posts.",
  );
  const text = explain(manager, editor);
  expect(text).toContain("Your role for @team is now: Editor.");
  expect(text).toMatch(/read private mentions; \d+ more things\. Team in/);
  expect(explain(editor, and(editor, "send_direct"))).toBe(
    "An owner has changed what you can do for @team.",
  );
});
