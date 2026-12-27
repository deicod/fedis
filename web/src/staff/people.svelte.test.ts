import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Decision, Judged, Kind } from "../api/cases.ts";
import { Connection } from "../api/connection.svelte.ts";
import { Desk } from "../api/staff.ts";
import {
  type Call,
  empty,
  held,
  json,
  lost,
  opened,
  serve,
} from "../api/testing.ts";
import { Cases } from "./cases.svelte.ts";
import { type Choice, NOTE } from "./choosing.svelte.ts";
import { Acting, People } from "./people.svelte.ts";

const BOB = "7";
/** What Fedis has */
let stored: Judged;
/** Every profile of the one login */
let profiles: string[];
let calls: Call[];
let instead: (call: Call) => Response | Promise<Response> | undefined;
let desk: Desk;
let people: People;
let acting: Acting;

beforeEach(async () => {
  const flags = { suspended: false, silenced: false, sensitized: false };
  stored = {
    ...{ id: BOB, domain: null, ...flags, disabled: false },
    ...{ decisions: [], last_decision: "0", account: {} as Judged["account"] },
    logins: [{ user_id: "5", role: "owner", state: "active", frozen: false }],
  };
  profiles = [BOB, "8"];
  instead = () => undefined;
  calls = serve((call) => instead(call) ?? respond(call));
  const api = new Connection();
  await api.open("1");
  desk = new Desk(api, () => Promise.resolve(false));
  people = new People();
  acting = new Acting(new Cases(), people, BOB);
  await acting.load(desk);
  calls.length = 0;
});
afterEach(() => vi.unstubAllGlobals());

/** Somebody decides, a colleague unless it is told otherwise. */
function decided(type: Kind, more: Partial<Decision> = {}): Decision {
  const id = `${Number(stored.last_decision) + 1}`;
  const one: Decision = {
    ...{ id, type, status_id: null, user_id: null, report_id: null, text: "" },
    ...{ created_at: "2026-12-01", lifted_at: null, decided_by_self: false },
    ...more,
  };
  stored = {
    ...stored,
    decisions: [one, ...stored.decisions],
    last_decision: one.status_id ? stored.last_decision : id,
    logins: stored.logins.map((login) =>
      type === "disable"
        ? { ...login, state: "disabled", frozen: true }
        : login,
    ),
  };
  return one;
}

/** Do what Fedis does. */
function respond({ method, path, body, headers }: Call): Response {
  if (path === "/session") return new Response('name="csrf" value="token"');
  if (path === "/browser") {
    return body!["action"] === "elevate"
      ? json({ access_token: "staff", expires_in: 1800 })
      : opened("client");
  }
  if (method === "GET") {
    return json({ ...stored, id: path.split("/").at(-1) });
  }
  const type = body!["type"] as Kind | "reverse";
  if (type === "reverse") {
    const one = stored.decisions.find(({ id }) => id === body!["decision_id"]);
    if (!one || one.lifted_at) return empty(404);
    const lifted = { ...one, lifted_at: "2026-12-02" };
    stored = {
      ...stored,
      decisions: stored.decisions.map((other) =>
        other === one ? lifted : other,
      ),
    };
    return json({ id: one.id });
  }
  if (type === "disable" && body!["confirm_profiles"] === undefined) {
    return json({ user_id: "5", profiles });
  }
  const [last, text = ""] = [headers.get("X-Last-Decision"), body!["text"]];
  if (last !== stored.last_decision) {
    const first = stored.decisions.find(
      (one) =>
        Number(one.id) > Number(last) &&
        one.decided_by_self &&
        one.type === type &&
        one.text === text,
    );
    return first ? json({ id: first.id }) : empty(409);
  }
  if (type === "disable" && body!["confirm_profiles"] !== profiles.join()) {
    return empty(404);
  }
  const user_id = (body!["user_id"] as string | undefined) ?? null;
  const more = { decided_by_self: true, text: text as string, user_id };
  return json({ id: decided(type, more).id });
}

const choose = (choice: Choice, note = "") => {
  acting.choice = choice;
  acting.note = note;
};
const sent = () =>
  calls.filter(({ method }) => method === "POST").map(({ body }) => body);

test("a decision names its note and the newest decision on the page", async () => {
  decided("none");
  await acting.load(desk);
  calls.length = 0;
  choose("silence", " spam ");
  expect(await acting.take(desk)).toEqual({ made: 1 });
  const [call] = calls;
  expect(call!.path).toBe("/api/v1/admin/accounts/7/action");
  expect(call!.body).toEqual({ type: "silence", text: "spam" });
  expect(call!.headers.get("X-Last-Decision")).toBe("1");
  expect(call!.headers.has("X-Report-Revision")).toBe(false);
  expect([acting.choice, acting.note]).toEqual(["close", ""]);
  expect(await acting.take(desk)).toEqual({ made: 0 });
});

test("only decisions about the profile are on offer", async () => {
  expect(acting.offers({})).toEqual([
    ...["none", "sensitive", "silence", "suspend", "disable"],
  ]);
  stored = { ...stored, domain: "peer.test", logins: [] };
  await acting.load(desk);
  expect(acting.offers({})).toEqual(["sensitive", "silence", "suspend"]);
  acting.note = "x".repeat(NOTE + 2);
  expect(acting.excess).toBe(2);
});

test("a colleague who was faster is shown first", async () => {
  decided("suspend");
  choose("silence", "spam");
  expect(await acting.take(desk)).toEqual({ made: 0, newer: "changed" });
  expect(acting.about!.decisions).toHaveLength(1);
  // Choice and note stay for the next press.
  expect([acting.choice, acting.note]).toEqual(["silence", "spam"]);
  expect(await acting.take(desk)).toEqual({ made: 1 });
  expect(stored.decisions).toHaveLength(2);
});

test("a decision whose answer got lost counts once", async () => {
  instead = (call) => {
    if (!call.path.endsWith("/action")) return undefined;
    respond(call);
    return lost();
  };
  choose("silence");
  expect(await acting.take(desk)).toMatchObject({
    ...{ made: 0, error: { kind: "unreachable" } },
  });
  instead = () => undefined;
  expect(await acting.take(desk)).toEqual({ made: 1 });
  expect(stored.decisions).toHaveLength(1);
  expect(sent()).toHaveLength(1);
});

test("a decision that never arrived is sent again", async () => {
  instead = ({ path }) => (path.endsWith("/action") ? lost() : undefined);
  choose("silence");
  expect(await acting.take(desk)).toMatchObject({ made: 0 });
  instead = () => undefined;
  expect(await acting.take(desk)).toEqual({ made: 1 });
  expect(stored.decisions).toHaveLength(1);
});

test("only an own and newer decision is the one without an answer", async () => {
  const own = { decided_by_self: true };
  decided("silence", own);
  await acting.load(desk);
  instead = ({ path }) => (path.endsWith("/action") ? lost() : undefined);
  choose("silence");
  await acting.take(desk);
  instead = () => undefined;
  // The same decision from before says nothing about this one.
  expect(await acting.take(desk)).toEqual({ made: 1 });
  expect(stored.decisions).toHaveLength(2);
  await acting.load(desk);
  instead = ({ path }) => (path.endsWith("/action") ? lost() : undefined);
  choose("silence");
  await acting.take(desk);
  instead = () => undefined;
  decided("silence");
  // Neither does the same one by a colleague.
  expect(await acting.take(desk)).toEqual({ made: 0, newer: "changed" });
  expect(stored.decisions).toHaveLength(3);
});

test("nobody takes another decision after a lost answer without seeing the first", async () => {
  instead = (call) => {
    if (!call.path.endsWith("/action")) return undefined;
    respond(call);
    return lost();
  };
  choose("silence");
  await acting.take(desk);
  instead = () => undefined;
  choose("suspend");
  expect(await acting.take(desk)).toEqual({ made: 0, newer: "arrived" });
  expect(acting.about!.decisions.map(({ type }) => type)).toEqual(["silence"]);
  expect(await acting.take(desk)).toEqual({ made: 1 });
});

test("a late request does not count next to another decision", async () => {
  let late!: Call;
  instead = (call) => {
    if (!call.path.endsWith("/action")) return undefined;
    late = call;
    return lost();
  };
  choose("silence");
  await acting.take(desk);
  instead = () => undefined;
  choose("suspend");
  expect(await acting.take(desk)).toEqual({ made: 1 });
  expect(respond(late).status).toBe(409);
});

test("a login that acts for another profile now is shown first", async () => {
  choose("disable");
  await acting.pick(desk, "5");
  expect(acting.reach!.map(({ id }) => id)).toEqual([BOB, "8"]);
  profiles = [BOB, "8", "9"];
  expect(await acting.take(desk)).toEqual({ made: 0, newer: "reach" });
  expect(acting.reach).toHaveLength(3);
  expect(await acting.take(desk)).toEqual({ made: 1 });
  expect(sent().at(-1)).toEqual({
    ...{ type: "disable", user_id: "5", confirm_profiles: "7,8,9" },
  });
});

test("a refused decision keeps its reason", async () => {
  instead = ({ path }) => (path.endsWith("/action") ? empty(404) : undefined);
  choose("silence");
  expect(await acting.take(desk)).toMatchObject({
    ...{ made: 0, error: { kind: "missing" } },
  });
});

test("one of two decisions is lifted and the list learns of it", async () => {
  const first = decided("silence");
  decided("silence");
  await acting.load(desk);
  calls.length = 0;
  expect(await acting.lift(desk, first)).toBe(true);
  expect(calls).toHaveLength(1);
  expect(calls[0]!.path).toBe("/api/v1/admin/accounts/7/action");
  expect(calls[0]!.body).toEqual({ type: "reverse", decision_id: first.id });
  const holding = acting.about!.decisions.filter((one) => !one.lifted_at);
  expect(holding.map(({ id }) => id)).toEqual(["2"]);
  stored = { ...stored, silenced: true };
  await acting.load(desk);
  expect(people.seen).toMatchObject({ id: BOB, silenced: true });
});

test("a look that fails leaves the older state and says so", async () => {
  instead = () => lost();
  await expect(acting.load(desk)).rejects.toMatchObject({
    kind: "unreachable",
  });
  expect(acting.about!.last_decision).toBe("0");
  expect(acting.stale).toBe(true);
  instead = () => undefined;
  await acting.load(desk);
  expect(acting.stale).toBe(false);
});

test("a decision about a post is lifted at the post", async () => {
  const one = decided("delete", { status_id: "33" });
  await acting.load(desk);
  await acting.lift(desk, one);
  expect(calls.at(-1)!.path).toBe("/api/v1/admin/statuses/33/action");
});

test("a decision that a colleague has lifted is no failure", async () => {
  const one = decided("silence");
  await acting.load(desk);
  stored = {
    ...stored,
    decisions: [{ ...one, lifted_at: "2026-12-02" }],
  };
  expect(await acting.lift(desk, one)).toBe(false);
  expect(acting.about!.decisions[0]!.lifted_at).toBe("2026-12-02");
});

test("a decision that nobody may lift still holds", async () => {
  const one = decided("disable");
  await acting.load(desk);
  instead = ({ path }) => (path.endsWith("/action") ? empty(404) : undefined);
  await expect(acting.lift(desk, one)).rejects.toMatchObject({
    kind: "missing",
  });
  expect(acting.about!.decisions[0]!.lifted_at).toBeNull();
});

test("the answer to the last login that was chosen counts", async () => {
  const slow = held();
  instead = ({ body }) => (body?.["user_id"] === "5" ? slow.reply : undefined);
  const first = acting.pick(desk, "5");
  instead = () => undefined;
  acting.login = "6";
  slow.release(json({ user_id: "5", profiles }));
  await first;
  expect(acting.reach).toBeUndefined();
});
