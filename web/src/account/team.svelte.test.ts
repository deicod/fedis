import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import type { Invitation, Offer, Rights } from "../api/team.ts";
import { empty, json, lost, opened, serve } from "../api/testing.ts";
import { Access } from "./access.svelte.ts";
import { Team } from "./team.svelte.ts";

/** One browser whose person acts for a profile, as Fedis would answer it */
let complete: boolean;
let fresh: boolean;
let rights: Rights;
let offers: Partial<Offer>[];
let invitations: Partial<Invitation>[];
let answers: Record<string, () => Response | Promise<Response>>;
let calls: ReturnType<typeof serve>;
const ask = vi.fn<(passkey: boolean) => Promise<boolean>>();
let api: Connection;
let team: Team;

const sent = () =>
  calls.filter((c) => c.path === "/team").map((c) => c.body!["action"]);
const until = (minutes: number) =>
  new Date(Date.now() + minutes * 60_000).toISOString();

beforeEach(async () => {
  vi.useFakeTimers({ now: new Date("2026-12-26T10:00:00Z") });
  complete = fresh = true;
  rights = { role: "owner", permissions: ["invite"] };
  offers = [{ id: "5", username: "band", expires_at: until(10) }];
  invitations = [{ id: "7", expires_at: until(20) }];
  answers = {};
  calls = serve(({ path, body }) => {
    if (path === "/browser") return opened("t", "1", 3600, rights);
    if (path === "/session") {
      const label = complete ? "Signed in" : "Signed out";
      return new Response(`<p>${label}</p><input name="csrf" value="t">`);
    }
    const action = body!["action"] as string;
    if (path === "/access") {
      const confirmed = fresh ? { passkey: true, seconds: 299 } : null;
      return complete ? json({ email: "a@b.test", confirmed }) : empty(403);
    }
    if (answers[action]) return answers[action]();
    if (action === "inbox") return json(offers);
    if (!fresh || rights.role !== "owner") return empty(403);
    return action === "list"
      ? json({ members: [], invitations, more: false })
      : json({ id: "1", changes: [], opens_private_messages: false });
  });
  api = new Connection();
  await api.open("1");
  const access = new Access(ask);
  ask.mockReset().mockImplementation(async () => {
    complete = fresh = true;
    return access.read();
  });
  team = new Team(api, access);
  return () => vi.useRealTimers();
});
afterEach(() => vi.unstubAllGlobals());

test("reading shows whatever the last login permits and asks nothing", async () => {
  await team.read();
  expect(sent()).toEqual(["inbox", "list"]);
  expect(team.roster).toBeDefined();

  // Later the roster stays on screen. Only a change needs a login again.
  fresh = false;
  await team.look();
  expect(team.roster).toBeDefined();
  // Once this page knows that the login is old, it does not even try.
  vi.advanceTimersByTime(6 * 60_000);
  const before = calls.length;
  await team.look();
  expect(calls).toHaveLength(before);
  const another = new Team(api, new Access(ask));
  await another.read();
  expect(sent()).toEqual(["inbox", "list", "inbox", "inbox"]);
  expect(another.roster).toBeUndefined();
  expect(another.offers).toHaveLength(1);

  complete = false;
  await another.read();
  expect(another.offers).toBeUndefined();
  expect(ask).not.toHaveBeenCalled();
  await another.open();
  expect(ask).toHaveBeenCalledOnce();
  expect(another.roster).toBeDefined();
});

test("nobody but owners asks for the others", async () => {
  rights = { role: "manager", permissions: [] };
  await api.update();
  await team.read();
  expect(sent()).toEqual(["inbox"]);

  rights = { role: "owner", permissions: [] };
  await api.update();
  await team.read();
  expect(team.roster).toBeDefined();
  // The role goes, and the names go with it.
  rights = { role: "manager", permissions: [] };
  await api.update();
  await team.read();
  expect(team.roster).toBeUndefined();
});

test("a preview and the change itself differ only in one field", async () => {
  const wanted = { action: "leave" } as const;
  await team.preview(wanted);
  await team.apply(wanted);
  const [first, second] = calls.slice(-2).map((c) => c.body);
  expect(second).toEqual({ action: "leave", profile: "1" });
  expect(first).toEqual({ ...second, preview: true });
});

test("invitations disappear once they have expired", async () => {
  await team.read();
  expect([team.offers, team.invitations].map((l) => l!.length)).toEqual([1, 1]);
  vi.advanceTimersByTime(11 * 60_000);
  expect([team.offers, team.invitations].map((l) => l!.length)).toEqual([0, 1]);
  vi.advanceTimersByTime(11 * 60_000);
  expect(team.invitations).toEqual([]);
});

test("accepting repeats the login and finds the new profile", async () => {
  await team.read();
  fresh = false;
  vi.advanceTimersByTime(6 * 60_000);
  const { store } = api;
  await team.accept(team.offers![0]!);
  expect(ask).toHaveBeenCalledOnce();
  expect(calls.at(-1)!.path).toBe("/browser");
  // The acting profile stays, and so does its page.
  expect(api.store).toBe(store);

  // Even if this answer gets lost, the invitation has been accepted.
  const { fetch } = globalThis;
  vi.stubGlobal("fetch", (path: string, init: RequestInit) =>
    path === "/browser" ? lost() : fetch(path, init),
  );
  await team.accept(team.offers![0]!);
  answers["accept"] = () => empty(404);
  await expect(team.accept(team.offers![0]!)).rejects.toMatchObject({
    kind: "missing",
  });
});
