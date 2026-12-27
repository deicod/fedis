import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type {
  Case,
  Decision,
  Evidence,
  Judged,
  Kind,
  Login,
} from "../api/cases.ts";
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
  status,
} from "../api/testing.ts";
import { Cases } from "./cases.svelte.ts";
import { type Choice, NOTE } from "./choosing.svelte.ts";
import { Deciding } from "./deciding.svelte.ts";

const BOB = "7";
/** What Fedis has */
let stored: Case;
let decisions: Decision[];
let logins: Login[];
/** Every profile of the one login */
let profiles: string[];
/** Profiles that the staff rights do not cover */
let barred: string[];
let calls: Call[];
let instead: (call: Call) => Response | Promise<Response> | undefined;
let desk: Desk;
let cases: Cases;
let deciding: Deciding;

const post = (id: string, files = 0) =>
  status(id, {
    media_attachments: Array.from({ length: files }) as never,
  });

beforeEach(async () => {
  stored = {
    ...{ id: "3", revision: 1, action_taken: false, action_taken_at: null },
    ...{ assigned: false, assigned_to_self: false, created_at: "2026-12-01" },
    ...{ category: "other", comment: "", rules: [], priority_signals: [] },
    ...{ status_ids: ["1", "2", "3"], statuses: [post("1"), post("2", 1)] },
    account: { id: "-99" } as Case["account"],
    target_account: { id: BOB, domain: null } as Case["account"],
  };
  decisions = [];
  logins = [{ user_id: "5", role: "owner", state: "active", frozen: false }];
  [profiles, barred] = [[BOB, "8"], []];
  instead = () => undefined;
  calls = serve((call) => instead(call) ?? respond(call));
  const api = new Connection();
  await api.open("1");
  desk = new Desk(api, () => Promise.resolve(false));
  cases = new Cases();
  cases.chosen = "3";
  await cases.read(desk, "3");
  deciding = new Deciding(cases, "3");
  await deciding.load(desk);
  calls.length = 0;
});
afterEach(() => vi.unstubAllGlobals());

/** Do what Fedis does. */
function respond({ method, path, body, headers }: Call): Response {
  if (path === "/session") return new Response('name="csrf" value="token"');
  if (path === "/browser") {
    return body!["action"] === "elevate"
      ? json({ access_token: "staff", expires_in: 1800 })
      : opened("client");
  }
  const parts = path.slice("/api/v1/admin/".length).split("/");
  const [kind, id, step] = parts;
  if (kind === "reports") {
    if (method === "GET") return json(stored);
    if (headers.get("X-Report-Revision") !== `${stored.revision}`) {
      return empty(409);
    }
    stored = { ...stored, action_taken: step === "resolve" };
    stored.revision++;
    return json(stored);
  }
  if (kind === "accounts" && barred.includes(id!)) return empty(404);
  if (method === "GET") {
    const account = { id, acct: `name${id}` };
    return json({ id, account, decisions, logins } as unknown as Judged);
  }
  const { type, user_id, confirm_profiles, report_id, text } = body as Record<
    string,
    string
  >;
  if (type === "disable") {
    if (barred.length || logins[0]!.state === "disabled") return empty(404);
    if (!confirm_profiles) return json({ user_id, profiles });
    if (confirm_profiles !== profiles.join()) return empty(404);
  }
  const revision = Number(headers.get("X-Report-Revision"));
  if (revision !== stored.revision) {
    // Word for word the same as before
    const made = decisions.find(
      (one) =>
        ["type", "text", "report_id"].every(
          (key) =>
            (one as never)[key] === ({ text: "", ...body } as never)[key],
        ) && Number(one.id) === revision * 10,
    );
    return made ? json({ id: made.id, revision: revision + 1 }) : empty(409);
  }
  decide(type as Kind, {
    ...{ text: text ?? "", report_id: report_id!, decided_by_self: true },
    ...{ status_id: kind === "statuses" ? id! : null },
    ...{ user_id: user_id ?? null },
  });
  if (type === "disable") logins = [{ ...logins[0]!, state: "disabled" }];
  return json({ id: decisions[0]!.id, revision: stored.revision });
}

/** A decision of anybody because of this case */
function decide(type: Kind, more: Partial<Decision> = {}) {
  decisions = [
    {
      ...{ id: `${stored.revision * 10}`, type, status_id: null },
      ...{ user_id: null, report_id: "3", text: "", lifted_at: null },
      ...{ created_at: "2026-12-02", decided_by_self: false, ...more },
    },
    ...decisions,
  ];
  stored = { ...stored, revision: stored.revision + 1 };
}
const paths = () =>
  calls.map(({ method, path }) => `${method} ${path.split("/admin/")[1]}`);
const sent = () => calls.filter(({ path }) => path.endsWith("/action"));
const revisions = () =>
  sent().map(({ headers }) => headers.get("X-Report-Revision"));
const kinds = () => decisions.map(({ type }) => type);

test("a decision names its case, the revision and the note", async () => {
  deciding.choice = "silence";
  deciding.note = "  as before ";
  expect(await deciding.take(desk, {})).toMatchObject({ made: 1 });
  expect(paths()).toEqual([`POST accounts/${BOB}/action`]);
  expect(calls[0]!.body).toEqual({
    ...{ type: "silence", text: "as before", report_id: "3" },
  });
  expect(revisions()).toEqual(["1"]);
  // What has been decided is on the page, and the next press only closes.
  expect(deciding.about!.decisions).toMatchObject([
    { type: "silence", text: "as before", decided_by_self: true },
  ]);
  expect([deciding.choice, deciding.note]).toEqual(["close", ""]);
  expect(cases.get("3")!.revision).toBe(2);
  expect(await cases.step(desk, "3", "resolve")).toBe(true);
});

test("remote profiles get neither a warning nor a frozen login", () => {
  const all: Choice[] = [
    ...(["close", "none", "mark_as_sensitive", "delete"] as const),
    ...(["sensitive", "silence", "suspend", "disable"] as const),
  ];
  expect(deciding.offers({})).toEqual(all);
  stored.target_account = { id: BOB, domain: "peer.test" } as never;
  const remote = new Deciding({ get: () => stored } as unknown as Cases, "3");
  remote.about = deciding.about;
  expect(remote.offers({})).toEqual(
    all.filter((one) => one !== "none" && one !== "disable"),
  );
});

test("whoever can only judge posts gets no other choice", async () => {
  barred = [BOB];
  await deciding.load(desk);
  expect(deciding.barred).toBe(true);
  expect(deciding.offers({})).toEqual(["close", "mark_as_sensitive", "delete"]);
  deciding.choice = "delete";
  deciding.posts.add("1");
  expect(await deciding.take(desk, {})).toMatchObject({ made: 1 });
  // Nobody tells them, but this page remembers it.
  expect(deciding.eligible("delete", {})).toEqual(["2", "3"]);
});

test("only posts that can be judged are on offer", async () => {
  expect(deciding.eligible("delete", {})).toEqual(["1", "2", "3"]);
  // The first one has no file. Nobody knows about the last one yet.
  expect(deciding.eligible("mark_as_sensitive", {})).toEqual(["2", "3"]);
  const seen = (more: object, media: object[] = []) =>
    ({ "3": { evidence: { ...more }, media } }) as unknown as Record<
      string,
      Evidence
    >;
  const none = seen({ documents: null, boost_of_id: null });
  expect(deciding.eligible("mark_as_sensitive", none)).toEqual(["2"]);
  const files = seen({ documents: [{}], boost_of_id: null });
  expect(deciding.eligible("mark_as_sensitive", files)).toEqual(["2", "3"]);
  // The original of a boost belongs to somebody else.
  const boost = seen({ documents: null, boost_of_id: "9" });
  expect(deciding.eligible("delete", boost)).toEqual(["1", "2"]);

  decide("mark_as_sensitive", { status_id: "2" });
  decide("delete", { status_id: "3" });
  await deciding.load(desk);
  expect(deciding.eligible("mark_as_sensitive", {})).toEqual([]);
  expect(deciding.eligible("delete", {})).toEqual(["1", "2"]);
  expect(["1", "3"].map(deciding.removed)).toEqual([false, true]);
  decisions = decisions.map((one) => ({ ...one, lifted_at: "2026-12-03" }));
  await deciding.load(desk);
  expect(deciding.eligible("delete", {})).toEqual(["1", "2", "3"]);
});

test("several posts are several decisions, each after the other", async () => {
  deciding.choice = "delete";
  for (const id of ["3", "1"]) deciding.posts.add(id);
  let count = 0;
  instead = ({ path }) =>
    path.endsWith("/action") && ++count === 2 ? empty(404) : undefined;
  const outcome = await deciding.take(desk, {});
  expect(outcome).toMatchObject({ made: 1, error: { kind: "missing" } });
  expect(revisions()).toEqual(["1", "2"]);
  // The rest stays chosen.
  expect([deciding.choice, ...deciding.posts]).toEqual(["delete", "3"]);
  instead = () => undefined;
  expect(await deciding.take(desk, {})).toMatchObject({ made: 1 });
  expect(decisions.map(({ status_id }) => status_id)).toEqual(["3", "1"]);
});

test("whoever leaves the page still gets every decision", async () => {
  deciding.choice = "delete";
  for (const id of ["1", "2"]) deciding.posts.add(id);
  const slow = held();
  const first = (call: Call) =>
    call.path.includes("/statuses/1/") ? slow.reply : undefined;
  instead = first;
  const taking = deciding.take(desk, {});
  await vi.waitFor(() => expect(calls.length).toBe(1));
  // Another page asks for a list, and this case is not on it.
  cases.chosen = undefined;
  instead = (call) => (call.path.includes("min_id") ? json([]) : first(call));
  await cases.load(desk, "waiting");
  expect(cases.get("3")).toBeUndefined();
  slow.release(respond(calls[0]!));
  expect(await taking).toMatchObject({ made: 2 });
  expect(revisions()).toEqual(["1", "2"]);
});

test("a decision whose answer got lost counts once", async () => {
  deciding.choice = "suspend";
  deciding.note = "again and again";
  instead = (call) =>
    call.path.endsWith("/action") ? (respond(call), lost()) : undefined;
  const outcome = await deciding.take(desk, {});
  expect(outcome).toMatchObject({ made: 0, error: { kind: "unreachable" } });
  instead = () => undefined;
  // The queue brings the new revision before anybody tries again.
  await cases.read(desk, "3");
  expect(cases.get("3")!.revision).toBe(2);
  expect(await deciding.take(desk, {})).toMatchObject({ made: 1 });
  expect(revisions()).toEqual(["1", "1"]);
  expect(kinds()).toEqual(["suspend"]);
  expect(deciding.about!.decisions).toHaveLength(1);
});

test("nobody takes another decision after a lost answer without seeing the first", async () => {
  deciding.choice = "suspend";
  instead = (call) =>
    call.path.endsWith("/action") ? (respond(call), lost()) : undefined;
  await deciding.take(desk, {});
  instead = () => undefined;
  deciding.choice = "silence";
  deciding.note = "milder";
  expect(await deciding.take(desk, {})).toEqual({ made: 0, newer: "arrived" });
  expect(kinds()).toEqual(["suspend"]);
  expect(deciding.about!.decisions).toMatchObject([{ type: "suspend" }]);
  expect([deciding.choice, deciding.note]).toEqual(["silence", "milder"]);
  // Whoever still wants it after that gets it.
  expect(await deciding.take(desk, {})).toMatchObject({ made: 1 });
  expect(kinds()).toEqual(["silence", "suspend"]);
});

test("closing the case does not hide a decision without an answer", async () => {
  deciding.choice = "suspend";
  instead = (call) =>
    call.path.endsWith("/action") ? (respond(call), lost()) : undefined;
  await deciding.take(desk, {});
  instead = () => undefined;
  deciding.choice = "close";
  expect(await deciding.take(desk, {})).toEqual({ made: 0, newer: "arrived" });
  expect(deciding.about!.decisions).toMatchObject([{ type: "suspend" }]);
  // Whoever has seen it can go on, and nobody else is asked.
  calls.length = 0;
  expect(await deciding.take(desk, {})).toMatchObject({
    made: 0,
    revision: cases.get("3")!.revision,
  });
  expect(calls).toEqual([]);
});

test("whoever can read no decision still learns that one has arrived", async () => {
  barred = [BOB];
  await deciding.load(desk);
  deciding.choice = "delete";
  deciding.posts.add("1");
  instead = (call) =>
    call.path.endsWith("/action") ? (respond(call), lost()) : undefined;
  await deciding.take(desk, {});
  instead = () => undefined;
  deciding.choice = "close";
  expect(await deciding.take(desk, {})).toEqual({ made: 0, newer: "arrived" });
  expect([kinds(), deciding.removed("1")]).toEqual([["delete"], true]);
  expect(await deciding.take(desk, {})).toMatchObject({
    made: 0,
    revision: cases.get("3")!.revision,
  });
});

test("whoever can read no decision repeats it only once", async () => {
  barred = [BOB];
  await deciding.load(desk);
  deciding.choice = "mark_as_sensitive";
  deciding.posts.add("2");
  instead = (call) =>
    call.path.endsWith("/action") ? (respond(call), lost()) : undefined;
  await deciding.take(desk, {});
  instead = () => undefined;
  await cases.read(desk, "3");
  expect(await deciding.take(desk, {})).toMatchObject({ made: 1 });
  expect(revisions()).toEqual(["1", "1"]);
  expect(kinds()).toEqual(["mark_as_sensitive"]);
});

test("a look at an unanswered decision never takes it", async () => {
  // Fedis has never got it. Choosing something else must not send it again.
  deciding.choice = "suspend";
  instead = ({ path }) => (path.endsWith("/action") ? lost() : undefined);
  await deciding.take(desk, {});
  instead = () => undefined;
  calls.length = 0;
  deciding.choice = "close";
  expect(await deciding.take(desk, {})).toMatchObject({
    made: 0,
    revision: cases.get("3")!.revision,
  });
  expect(sent()).toEqual([]);

  // The same with a colleague's decision in between
  deciding.choice = "suspend";
  instead = ({ path }) => (path.endsWith("/action") ? lost() : undefined);
  await deciding.take(desk, {});
  instead = () => undefined;
  decide("silence");
  deciding.choice = "close";
  expect(await deciding.take(desk, {})).toEqual({ made: 0, newer: "changed" });
  expect(kinds()).toEqual(["silence"]);
});

test("closing shows what a colleague has decided meanwhile", async () => {
  decide("suspend");
  await cases.read(desk, "3");
  expect(await deciding.take(desk, {})).toEqual({ made: 0, newer: "changed" });
  expect(deciding.about!.decisions).toHaveLength(1);
  // An own step such as taking the case changes nothing about the profile.
  stored = { ...stored, revision: stored.revision + 1, assigned: true };
  await cases.read(desk, "3");
  expect(await deciding.take(desk, {})).toMatchObject({
    made: 0,
    revision: cases.get("3")!.revision,
  });
});

test("a slow look at the profile does not hide what came after it", async () => {
  for (const choice of ["silence", "close"] as const) {
    // A colleague takes the case, so the page looks at the profile again.
    stored = { ...stored, revision: stored.revision + 1 };
    await cases.read(desk, "3");
    const slow = held();
    instead = ({ path, method }) =>
      method === "GET" && path.includes("/accounts/") ? slow.reply : undefined;
    deciding.choice = choice;
    calls.length = 0;
    const taking = deciding.take(desk, {});
    await vi.waitFor(() => expect(calls.length).toBe(1));
    const old = respond(calls[0]!);
    // That colleague suspends the profile, and the queue knows it first.
    decide("suspend");
    instead = () => undefined;
    await cases.read(desk, "3");
    slow.release(old);
    const { made, newer, revision: from } = await taking;
    expect(made).toBe(0);
    if (choice === "close") {
      expect(await cases.step(desk, "3", "resolve", { from })).toBe(false);
    } else {
      expect(newer).toBe("changed");
      expect(deciding.about!.decisions).toMatchObject([{ type: "suspend" }]);
    }
  }
  expect([kinds(), stored.action_taken]).toEqual([
    ["suspend", "suspend"],
    false,
  ]);
});

test("closing goes on from the own decision", async () => {
  deciding.choice = "silence";
  const slow = held();
  instead = ({ path }) => (path.endsWith("/action") ? slow.reply : undefined);
  const taking = deciding.take(desk, {});
  await vi.waitFor(() => expect(calls.length).toBe(1));
  const answer = respond(calls[0]!);
  // A colleague decides as well, and the queue knows before the answer is here.
  decide("suspend");
  instead = (call) => (call.path.endsWith("/action") ? slow.reply : undefined);
  await cases.read(desk, "3");
  slow.release(answer);
  const { revision: from } = await taking;
  expect([from, cases.get("3")!.revision]).toEqual([2, 3]);
  expect(await cases.step(desk, "3", "resolve", { from })).toBe(false);
  expect(stored.action_taken).toBe(false);
});

test("a request that never arrived is sent again", async () => {
  deciding.choice = "silence";
  instead = ({ path }) => (path.endsWith("/action") ? lost() : undefined);
  await deciding.take(desk, {});
  instead = () => undefined;
  expect(await deciding.take(desk, {})).toMatchObject({ made: 1 });
  expect(kinds()).toEqual(["silence"]);
});

test("a faster colleague stops the decision, and the note stays", async () => {
  deciding.choice = "silence";
  deciding.note = "mine";
  decide("silence");
  expect(await deciding.take(desk, {})).toEqual({ made: 0, newer: "changed" });
  expect(kinds()).toEqual(["silence"]);
  expect(deciding.about!.decisions).toMatchObject([{ decided_by_self: false }]);
  expect([deciding.choice, deciding.note]).toEqual(["silence", "mine"]);
  expect([cases.get("3")!.revision, deciding.repeated]).toEqual([2, true]);
});

test("a revision that came with the queue does not hide a decision", async () => {
  deciding.choice = "silence";
  decide("suspend");
  await cases.read(desk, "3");
  calls.length = 0;
  expect(await deciding.take(desk, {})).toEqual({ made: 0, newer: "changed" });
  expect(sent()).toEqual([]);
  // A colleague who has only taken the case changes nothing about the profile.
  stored = { ...stored, revision: 3, assigned: true };
  await cases.read(desk, "3");
  expect(await deciding.take(desk, {})).toMatchObject({ made: 1 });
  expect(revisions()).toEqual(["3"]);
});

test("a login shows all its profiles before it can be frozen", async () => {
  deciding.choice = "disable";
  await deciding.pick(desk, "5");
  expect(deciding.reach!.map(({ id }) => id)).toEqual([BOB, "8"]);
  // The first request only asks.
  expect(decisions).toEqual([]);
  calls.length = 0;
  // Meanwhile this person joins another team.
  profiles = [BOB, "8", "9"];
  expect(await deciding.take(desk, {})).toEqual({ made: 0, newer: "reach" });
  expect(deciding.reach!.map(({ id }) => id)).toEqual(profiles);
  expect(decisions).toEqual([]);
  expect(await deciding.take(desk, {})).toMatchObject({ made: 1 });
  expect(sent().at(-1)!.body).toEqual({
    ...{ type: "disable", user_id: "5", report_id: "3" },
    confirm_profiles: "7,8,9",
  });
  expect(deciding.logins).toMatchObject([{ state: "disabled", frozen: true }]);
  expect(deciding.offers({})).not.toContain("disable");
});

test("a profile out of reach keeps its login free", async () => {
  barred = ["8"];
  await expect(deciding.pick(desk, "5")).rejects.toThrow("missing");
  expect(deciding.reach).toBeUndefined();
  // The same after somebody has seen the list
  barred = [];
  deciding.choice = "disable";
  await deciding.pick(desk, "5");
  barred = ["8"];
  const outcome = await deciding.take(desk, {});
  expect(outcome).toMatchObject({ made: 0, error: { kind: "missing" } });
  expect(decisions).toEqual([]);
});

test("the list belongs to the login that was chosen last", async () => {
  const slow = held();
  instead = ({ body }) => (body?.["user_id"] === "5" ? slow.reply : undefined);
  profiles = [BOB, "8"];
  await deciding.pick(desk, "6");
  expect(deciding.reach).toHaveLength(2);
  calls.length = 0;
  const first = deciding.pick(desk, "5");
  // Nobody can confirm the list of another login.
  expect(deciding.reach).toBeUndefined();
  await vi.waitFor(() => expect(calls.length).toBe(1));
  profiles = [BOB];
  await deciding.pick(desk, "6");
  slow.release(json({ user_id: "5", profiles: [BOB, "8"] }));
  await first;
  expect(deciding.reach!.map(({ id }) => id)).toEqual([BOB]);
});

test("nothing is decided about posts that left meanwhile", async () => {
  deciding.choice = "delete";
  deciding.posts.add("1");
  decide("delete", { status_id: "1" });
  await deciding.load(desk);
  expect(await deciding.take(desk, {})).toEqual({ made: 0, newer: "changed" });
  expect(sent()).toEqual([]);
});

test("a note has as many characters as Fedis counts", () => {
  deciding.note = "🌱".repeat(NOTE + 2);
  expect(deciding.excess).toBe(2);
});
