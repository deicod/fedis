import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Case, Step } from "../api/cases.ts";
import { Connection } from "../api/connection.svelte.ts";
import type { Failure } from "../api/failure.ts";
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
import { Cases, casesOf, contents } from "./cases.svelte.ts";

const LIST = "/api/v1/admin/reports";
const ME = { id: "7" } as Case["account"];
const COLLEAGUE = { id: "-99" } as Case["account"];

/** What Fedis has, by ID */
let stored: Case[];
/** How many cases fit on a page */
let size: number;
let fresh: boolean;
let bearers: string[];
let calls: Call[];
let instead: (call: Call) => Response | Promise<Response> | undefined;
let api: Connection;
let desk: Desk;
let cases: Cases;

const one = (id: number, values: Partial<Case> = {}): Case => ({
  ...{ id: `${id}`, revision: 1, action_taken: false, action_taken_at: null },
  ...{ assigned: false, assigned_to_self: false, created_at: "2026-12-01" },
  ...{ category: "other", comment: `case ${id}`, rules: [], status_ids: [] },
  ...{ statuses: [], priority_signals: [], account: COLLEAGUE },
  ...{ target_account: ME, action_taken_by_account: null },
  ...values,
});

beforeEach(async () => {
  stored = [1, 2, 3, 4, 5].map((id) => one(id));
  [size, fresh, bearers] = [100, true, []];
  instead = () => undefined;
  calls = serve((call) => instead(call) ?? respond(call));
  api = new Connection();
  await api.open("1");
  desk = new Desk(api, () => {
    fresh = true;
    return desk.enter();
  });
  cases = new Cases();
  calls.length = 0;
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

/** Do what Fedis does. */
function respond({ method, path, body, bearer, headers }: Call): Response {
  if (path === "/session") return new Response('name="csrf" value="token"');
  if (path === "/browser") {
    if (body!["action"] !== "elevate") return opened("client");
    if (!fresh) return empty(403);
    bearers.push(`staff${bearers.length}`);
    return json({ access_token: bearers.at(-1), expires_in: 1800 });
  }
  if (!bearers.includes(bearer!)) return empty(401);
  const { pathname, searchParams: query } = new URL(path, "https://fedis.test");
  if (pathname === LIST) {
    const [after, before] = [query.get("min_id"), query.get("max_id")];
    const found = stored.filter(
      ({ id, action_taken }) =>
        action_taken === (query.get("resolved") === "true") &&
        (!after || Number(id) > Number(after)) &&
        (!before || Number(id) < Number(before)),
    );
    const page = after ? found.slice(0, size) : found.slice(-size);
    const link = `<https://fedis.test${LIST}?max_id=1>; rel="next"`;
    return json(
      page.reverse(),
      200,
      page.length === size ? { Link: link } : {},
    );
  }
  const [id, step] = pathname.slice(LIST.length + 1).split("/");
  const now = stored.find((one) => one.id === id);
  if (!now) return empty(404);
  if (step === "evidence") return json({ status_id: "9", media: [] });
  if (method === "GET") return json(now);
  if (headers.get("X-Report-Revision") !== `${now.revision}`) return empty(409);
  if (method === "PUT") {
    if (body!["category"] === "refused") return empty(422);
    const { category, rule_ids } = body as unknown as ReturnType<
      typeof contents
    >;
    const rules = rule_ids.map((id) => ({ id, text: `rule ${id}` }));
    return json(change(id!, { category, rules }));
  }
  return json(move(id!, step as Step, true));
}

function change(id: string, values: Partial<Case>): Case {
  stored = stored.map((one) =>
    one.id === id ? { ...one, revision: one.revision + 1, ...values } : one,
  );
  return stored.find((one) => one.id === id)!;
}

/** What somebody does with a case. Without `own` that is a colleague. */
function move(id: string, step: Step, own = false): Case {
  const by = own ? ME : COLLEAGUE;
  return change(
    id,
    {
      assign_to_self: { assigned: true, assigned_to_self: own },
      unassign: { assigned: false, assigned_to_self: false },
      resolve: {
        ...{ action_taken: true, action_taken_at: "2026-12-02" },
        ...{ action_taken_by_account: by },
      },
      reopen: { action_taken: false, action_taken_at: null },
    }[step],
  );
}

const waiting = () => cases.rows("waiting")?.map(({ id }) => id);
const paths = () =>
  calls
    .filter(({ path }) => path.startsWith(LIST))
    .map(({ method, path }) => `${method} ${path.slice(LIST.length)}`);
const read = async (id = "3") => {
  cases.chosen = id;
  await cases.read(desk, id);
  calls.length = 0;
};

test("the queue begins with the oldest case and tells how many wait", async () => {
  expect([cases.rows("waiting"), cases.count]).toEqual([undefined, undefined]);
  await cases.load(desk, "waiting", { quiet: true });
  expect([waiting(), cases.count]).toEqual([["1", "2", "3", "4", "5"], "5"]);
  expect(paths()).toEqual(["GET ?min_id=0"]);

  size = 2;
  cases = new Cases();
  await cases.load(desk, "waiting");
  expect([waiting(), cases.count]).toEqual([["1", "2"], "2+"]);
  await cases.load(desk, "waiting", { further: true });
  expect([waiting(), cases.count]).toEqual([["1", "2", "3", "4"], "4+"]);
  // A newer list is as long as the one on the page.
  calls.length = 0;
  move("1", "resolve");
  await cases.load(desk, "waiting");
  expect(paths()).toEqual(["GET ?min_id=0", "GET ?min_id=3"]);
  expect([waiting(), cases.count]).toEqual([["2", "3", "4", "5"], "4+"]);
  await cases.load(desk, "waiting", { further: true });
  expect([waiting(), cases.count]).toEqual([["2", "3", "4", "5"], "4"]);
});

test("closed cases begin with the last one", async () => {
  for (const id of ["1", "2", "4"]) move(id, "resolve");
  size = 2;
  await cases.load(desk, "closed");
  expect(cases.rows("closed")!.map(({ id }) => id)).toEqual(["4", "2"]);
  await cases.load(desk, "closed", { further: true });
  expect(cases.rows("closed")!.map(({ id }) => id)).toEqual(["4", "2", "1"]);
  expect(paths()).toEqual([
    "GET ?resolved=true",
    "GET ?resolved=true&max_id=2",
  ]);
  // A reopened one leaves this list and nothing of the others stays behind.
  await cases.step(desk, "2", "reopen");
  expect(cases.rows("closed")!.map(({ id }) => id)).toEqual(["4", "1"]);
  cases.leave("closed");
  expect([cases.rows("closed"), cases.get("4")]).toEqual([
    undefined,
    undefined,
  ]);
});

test("a list is read again after a minute and never twice at once", async () => {
  vi.useFakeTimers();
  expect(cases.due("waiting")).toBe(true);
  const [first, second] = [
    cases.load(desk, "waiting"),
    cases.load(desk, "waiting"),
  ];
  expect(cases.due("waiting")).toBe(false);
  expect([await first, await second]).toEqual([true, false]);
  vi.advanceTimersByTime(59_000);
  expect(cases.due("waiting")).toBe(false);
  vi.advanceTimersByTime(1000);
  expect(cases.due("waiting")).toBe(true);
  // An outage does not lead to more requests either.
  instead = ({ path }) => (path.startsWith(LIST) ? empty(503) : undefined);
  await expect(cases.load(desk, "waiting")).rejects.toThrow("unreachable");
  expect([cases.due("waiting"), cases.busy]).toEqual([false, false]);
  expect(cases.count).toBe("5");
});

test("each step sends the revision on the page and shows the answer", async () => {
  await cases.load(desk, "waiting");
  await read();
  for (const step of ["assign_to_self", "unassign", "resolve"] as const) {
    expect(await cases.step(desk, "3", step)).toBe(true);
  }
  expect(paths()).toEqual([
    "POST /3/assign_to_self",
    "POST /3/unassign",
    "POST /3/resolve",
  ]);
  expect(calls.map(({ headers }) => headers.get("X-Report-Revision"))).toEqual([
    "1",
    "2",
    "3",
  ]);
  // The closed one leaves the queue at once and returns to its place.
  expect([waiting(), cases.count]).toEqual([["1", "2", "4", "5"], "4"]);
  expect(await cases.step(desk, "3", "reopen")).toBe(true);
  expect(waiting()).toEqual(["1", "2", "3", "4", "5"]);
});

test("a colleague who was faster changes the page and not the case", async () => {
  await cases.load(desk, "waiting");
  await read();
  move("3", "assign_to_self");
  expect(await cases.step(desk, "3", "assign_to_self")).toBe(false);
  expect(cases.get("3")).toMatchObject({ assigned: true, revision: 2 });
  expect(cases.get("3")!.assigned_to_self).toBe(false);
  move("3", "resolve");
  expect(await cases.step(desk, "3", "resolve")).toBe(false);
  expect(cases.get("3")).toMatchObject({ action_taken: true, revision: 3 });
  expect(waiting()).toEqual(["1", "2", "4", "5"]);
  // Nobody sends the same step again by itself.
  expect(paths()).toEqual([
    ...["POST /3/assign_to_self", "GET /3", "POST /3/resolve", "GET /3"],
  ]);
});

test("a step whose answer got lost counts once", async () => {
  await cases.load(desk, "waiting");
  await read();
  for (const step of ["assign_to_self", "resolve"] as const) {
    instead = (call) => {
      if (call.method !== "POST" || !call.path.startsWith(LIST)) return;
      instead = () => undefined;
      respond(call);
      return lost();
    };
    await expect(cases.step(desk, "3", step)).rejects.toThrow("unreachable");
    expect(await cases.step(desk, "3", step)).toBe(true);
  }
  expect(stored[2]).toMatchObject({ revision: 3, action_taken: true });
});

test("a list from before a step brings no older state back", async () => {
  await cases.load(desk, "waiting");
  await cases.step(desk, "2", "resolve");
  const gate = held();
  const before = respond({
    ...calls.find(({ path }) => path.startsWith(LIST))!,
    bearer: bearers[0],
  });
  instead = ({ path }) => (path.includes("min_id") ? gate.reply : undefined);
  const loading = cases.load(desk, "waiting");
  await vi.waitFor(() => expect(calls.at(-1)!.path).toContain("min_id"));
  // One case returns and another one leaves while the list is on its way.
  await cases.step(desk, "2", "reopen");
  await cases.step(desk, "4", "resolve");
  gate.release(before);
  await loading;
  expect(waiting()).toEqual(["1", "2", "3", "5"]);
});

test("the open case follows when a colleague closes it", async () => {
  await cases.load(desk, "waiting");
  await read();
  move("3", "resolve");
  move("4", "resolve");
  await cases.load(desk, "waiting");
  // Only the case on the page is worth another recorded look.
  expect(paths()).toEqual(["GET ?min_id=0", "GET /3"]);
  expect(cases.get("3")!.action_taken).toBe(true);
  expect(cases.get("4")).toBeUndefined();
  // Without the right to read it nothing of it stays.
  await cases.step(desk, "3", "reopen");
  stored = stored.filter(({ id }) => id !== "3");
  await cases.load(desk, "waiting");
  expect([cases.get("3"), waiting()]).toEqual([undefined, ["1", "2", "5"]]);
});

test("the selected case follows when a colleague reopens it", async () => {
  move("3", "resolve");
  await cases.load(desk, "closed");
  await read();
  const revision = cases.get("3")!.revision;
  move("3", "reopen");
  await cases.load(desk, "closed");
  expect(paths()).toEqual(["GET ?resolved=true", "GET /3"]);
  expect(cases.rows("closed")).toEqual([]);
  expect(cases.get("3")).toMatchObject({
    revision: revision + 1,
    action_taken: false,
  });
});

test("the next case is an older one last and never that of a colleague", async () => {
  expect(cases.count).toBeUndefined();
  move("4", "assign_to_self");
  move("5", "assign_to_self", true);
  expect(await cases.next(desk, "3")).toBe("5");
  expect(await cases.next(desk, "5")).toBe("1");
  for (const id of ["1", "2", "3", "5"]) await cases.step(desk, id, "resolve");
  expect(await cases.next(desk, "5")).toBeUndefined();
  expect(waiting()).toEqual(["4"]);
});

test("the next case can be beyond pages of colleagues' assignments", async () => {
  size = 2;
  move("3", "assign_to_self");
  move("4", "assign_to_self");
  await cases.load(desk, "waiting");
  calls.length = 0;
  expect(await cases.next(desk, "2")).toBe("5");
  expect(paths()).toEqual(["GET ?min_id=2", "GET ?min_id=4"]);
  expect(waiting()).toEqual(["1", "2"]);

  move("5", "assign_to_self");
  expect(await cases.next(desk, "2")).toBe("1");
  move("2", "assign_to_self");
  await cases.load(desk, "waiting");
  expect(await cases.next(desk, "1")).toBeUndefined();
});

test("a correction survives other changes and asks about the same one", async () => {
  await read();
  const seen = cases.get("3")!;
  const spam = { category: "spam", rule_ids: [] } as const;
  move("3", "assign_to_self");
  expect(await cases.correct(desk, seen, { ...spam, rule_ids: [] })).toBe(true);
  expect(paths()).toEqual(["PUT /3", "GET /3", "PUT /3"]);
  expect(cases.get("3")).toMatchObject({ category: "spam", assigned: true });

  const rules = { category: "violation", rule_ids: ["2", "1"] } as const;
  const old = cases.get("3")!;
  change("3", { category: "legal" });
  const wanted = { ...rules, rule_ids: ["2", "1"] };
  expect(await cases.correct(desk, old, wanted)).toBe(false);
  const now = cases.get("3")!;
  expect(now.category).toBe("legal");
  expect(await cases.correct(desk, now, wanted)).toBe(true);
  expect(contents(cases.get("3")!)).toEqual(wanted);
  // The order of the rules is no difference.
  change("3", { rules: [...cases.get("3")!.rules].reverse() });
  expect(await cases.correct(desk, now, wanted)).toBe(true);

  const refused = { category: "refused" as "spam", rule_ids: [] };
  const last = cases.get("3")!;
  await expect(cases.correct(desk, last, refused)).rejects.toThrow("refused");
});

test("the queue stays as it was until somebody repeats the login", async () => {
  await cases.load(desk, "waiting", { quiet: true });
  await read();
  [bearers, fresh] = [[], false];
  await expect(
    cases.load(desk, "waiting", { quiet: true }),
  ).rejects.toMatchObject({ name: "AbortError" });
  expect([cases.locked, cases.due("waiting"), cases.count]).toEqual([
    ...[true, false, "5"],
  ]);
  // The case next to it asks for the login and goes on with the same step.
  calls.length = 0;
  expect(await cases.step(desk, "3", "assign_to_self")).toBe(true);
  expect(paths()).toEqual(["POST /3/assign_to_self"]);
  expect([cases.locked, cases.due("waiting")]).toEqual([false, true]);
  expect(stored[2]!.revision).toBe(2);
});

test("a look at evidence is one request and leaves nothing behind", async () => {
  await read();
  const found = await cases.look(desk, "3", "9");
  expect(found.status_id).toBe("9");
  expect(paths()).toEqual(["GET /3/evidence/9"]);
  expect(JSON.stringify(cases.get("3"))).not.toContain('status_id"');
});

test("a case without the right to read it disappears", async () => {
  await cases.load(desk, "waiting");
  stored = stored.filter(({ id }) => id !== "3");
  const failure = (await cases
    .read(desk, "3")
    .catch((error: unknown) => error)) as Failure;
  expect(failure.kind).toBe("missing");
  expect(waiting()).toEqual(["1", "2", "4", "5"]);
});

test("another profile has a queue of its own", () => {
  const { store } = api;
  expect(casesOf(store)).toBe(casesOf(store));
  expect(casesOf(new Connection().store)).not.toBe(casesOf(store));
});

test("whoever loses the right to read reports keeps none of them", async () => {
  await cases.load(desk, "waiting");
  instead = ({ path }) => (path.startsWith(LIST) ? empty(403) : undefined);
  await expect(cases.load(desk, "waiting")).rejects.toThrow("denied");
  expect([cases.count, cases.get("1")]).toEqual([undefined, undefined]);
});

test("a page that opens while another one still loads gets its own list", async () => {
  move("5", "resolve");
  const [first, second] = [new AbortController(), new AbortController()];
  const never = held();
  instead = ({ path }) => (path.includes("min_id") ? never.reply : undefined);
  const { signal } = first;
  const left = cases.load(desk, "waiting", { signal }).catch(() => "left");
  await vi.waitFor(() => expect(calls.at(-1)!.path).toContain("min_id"));
  const closed = cases.load(desk, "closed", { signal: second.signal });
  const again = cases.load(desk, "waiting", { signal: second.signal });
  instead = () => undefined;
  first.abort();
  expect([await left, await closed]).toEqual(["left", true]);
  expect(cases.rows("closed")!.map(({ id }) => id)).toEqual(["5"]);
  // The second request of the same page came while its first one was running.
  expect([await again, cases.due("waiting")]).toEqual([false, true]);
  await cases.load(desk, "waiting", { signal: second.signal });
  expect(waiting()).toEqual(["1", "2", "3", "4"]);
  // Whoever has gone on in the meantime asks for nothing any more.
  calls.length = 0;
  await expect(cases.load(desk, "waiting", { signal })).rejects.toThrow();
  expect(calls).toEqual([]);
});
