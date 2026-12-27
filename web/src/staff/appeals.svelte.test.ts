import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Appeal } from "../api/appeals.ts";
import type { Case } from "../api/cases.ts";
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
import { Appeals, waiting } from "./appeals.svelte.ts";
import { Cases } from "./cases.svelte.ts";

/** What Fedis has, the oldest decision first */
let stored: Appeal[];
/** How many appeals fit on a page */
let size: number;
let calls: Call[];
let instead: (call: Call) => Response | Promise<Response> | undefined;
/** Whether somebody repeats the login when the page asks */
let willing: boolean;
/** Whether the last login is fresh enough */
let fresh: boolean;
let desk: Desk;
let cases: Cases;
let appeals: Appeals;

const appeal = (id: string): Appeal => ({
  ...{ id, account_id: "7", message: `message ${id}`, submitted_at: "x" },
  ...{ approved: null, reviewed_at: null, reviewed_by_self: null },
  ...{ reason: "spam", rules: [], other_decisions: 0, profiles: [] },
  decision: {} as Appeal["decision"],
  target_account: {} as Appeal["target_account"],
});

/** Somebody answers, a colleague unless it is told otherwise. */
function answered(id: string, approved: boolean, reviewed_by_self = false) {
  const more = { approved, reviewed_by_self, reviewed_at: "2026-12-27" };
  stored = stored.map((one) => (one.id === id ? { ...one, ...more } : one));
}

beforeEach(async () => {
  stored = ["1", "2", "3", "4", "5"].map(appeal);
  [size, willing, fresh] = [100, true, true];
  instead = () => undefined;
  calls = serve((call) => instead(call) ?? respond(call));
  const api = new Connection();
  await api.open("1");
  desk = new Desk(api, async () => {
    fresh ||= willing;
    return willing && desk.enter();
  });
  cases = new Cases();
  appeals = new Appeals(cases);
  calls.length = 0;
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

/** Do what Fedis does. */
function respond({ method, path, body }: Call): Response {
  const { pathname, searchParams } = new URL(path, "https://one.test");
  if (pathname === "/session") return new Response('name="csrf" value="token"');
  if (pathname === "/browser") {
    if (body!["action"] !== "elevate") return opened("client");
    if (!fresh) return empty(403);
    return json({ access_token: "staff", expires_in: 1800 });
  }
  const id = pathname.split("/")[5];
  if (method === "GET" && !id) {
    const closed = searchParams.get("status") === "closed";
    const [above, below] = ["min_id", "max_id"].map((name) =>
      Number(searchParams.get(name) ?? (name === "max_id" ? Infinity : 0)),
    );
    const list = stored
      .filter((one) => (one.approved !== null) === closed)
      .filter((one) => Number(one.id) > above! && Number(one.id) < below!);
    const page = closed ? list.slice(-size) : list.slice(0, size);
    const link = `<https://one.test${pathname}?max_id=1>; rel="next"`;
    const headers = page.length === size ? { Link: link } : undefined;
    return Response.json(page.toReversed(), { headers: headers ?? {} });
  }
  const one = stored.find((one) => one.id === id);
  if (!one) return empty(404);
  if (body!["action"] === "read_appeal") return json(one);
  if (one.approved !== null) return empty(404);
  answered(one.id, body!["action"] === "approve", true);
  return json(stored.find(({ id }) => id === one.id));
}

const rows = (view: "waiting" | "closed" = "waiting") =>
  appeals.rows(view)?.map(({ id }) => id);
const paths = () =>
  calls
    .filter(({ path }) => path.startsWith("/api/"))
    .map(({ method, path, body }) =>
      [method, path.slice(21), body?.["action"]].filter(Boolean).join(" "),
    );

test("the queue begins with the oldest decision and goes on page by page", async () => {
  size = 2;
  expect(rows()).toBeUndefined();
  await appeals.load(desk, "waiting");
  expect([rows(), appeals.more("waiting")]).toEqual([["1", "2"], true]);
  await appeals.load(desk, "waiting", { further: true });
  expect(rows()).toEqual(["1", "2", "3", "4"]);
  answered("1", false);
  await appeals.load(desk, "waiting");
  // Whoever has read two pages keeps as many.
  expect(rows()).toEqual(["2", "3", "4", "5"]);
  await appeals.load(desk, "waiting", { further: true });
  expect([rows(), appeals.more("waiting")]).toEqual([
    ["2", "3", "4", "5"],
    false,
  ]);
  expect(paths()).toEqual(
    [
      ...[
        "GET /?min_id=0",
        "GET /?min_id=2",
        "GET /?min_id=0",
        "GET /?min_id=3",
      ],
      "GET /?min_id=5",
    ].map((path) => path.replace("/?", "?")),
  );
});

test("answered appeals begin with the last one", async () => {
  size = 1;
  for (const id of ["2", "4"]) answered(id, true);
  await appeals.load(desk, "closed");
  expect(rows("closed")).toEqual(["4"]);
  await appeals.load(desk, "closed", { further: true });
  expect(rows("closed")).toEqual(["4", "2"]);
  expect(paths()).toEqual([
    "GET ?status=closed&limit=20",
    "GET ?status=closed&limit=20&max_id=4",
  ]);
  appeals.leave("closed");
  expect([rows("closed"), appeals.get("4")]).toEqual([undefined, undefined]);
});

test("an answered appeal leaves the queue and stays on its page", async () => {
  await appeals.load(desk, "waiting");
  appeals.chosen = "2";
  await appeals.read(desk, "2");
  expect(await appeals.answer(desk, "2", true)).toBe(true);
  expect(rows()).toEqual(["1", "3", "4", "5"]);
  expect(appeals.get("2")).toMatchObject({
    ...{ approved: true, reviewed_by_self: true },
  });
  expect(await appeals.answer(desk, "3", false)).toBe(true);
  expect(stored.map(({ approved }) => approved)).toEqual([
    ...[null, true, false, null, null],
  ]);
  expect(paths().slice(1)).toEqual([
    ...["POST /2 read_appeal", "POST /2 approve", "POST /3 reject"],
  ]);
});

test("a faster colleague wins, and the page shows the outcome", async () => {
  await appeals.load(desk, "waiting");
  answered("2", false);
  expect(await appeals.answer(desk, "2", true)).toBe(false);
  expect(appeals.get("2")).toMatchObject({ approved: false });
  // The same outcome of a colleague is not the own one either.
  answered("3", true);
  expect(await appeals.answer(desk, "3", true)).toBe(false);
  expect(rows()).toEqual(["1", "4", "5"]);
});

test("a lost answer counts once, also if somebody then says the opposite", async () => {
  await appeals.load(desk, "waiting");
  instead = (call) => {
    if (call.body?.["action"] !== "approve") return undefined;
    instead = () => undefined;
    respond(call);
    return lost();
  };
  await expect(appeals.answer(desk, "2", true)).rejects.toMatchObject({
    kind: "unreachable",
  });
  expect(appeals.get("2")!.approved).toBeNull();
  expect(await appeals.answer(desk, "2", true)).toBe(true);
  expect(await appeals.answer(desk, "2", false)).toBe(false);
  expect(appeals.get("2")!.approved).toBe(true);
});

test("an appeal without a right is gone and nothing else is known of it", async () => {
  await appeals.load(desk, "waiting");
  stored = stored.filter(({ id }) => id !== "2");
  await expect(appeals.answer(desk, "2", true)).rejects.toMatchObject({
    kind: "missing",
  });
  expect(appeals.get("2")).toBeUndefined();
  expect(rows()).toEqual(["1", "3", "4", "5"]);
});

test("a slow list does not open an appeal again", async () => {
  await appeals.load(desk, "waiting");
  const old = json(stored.toReversed());
  const wait = held();
  instead = ({ method }) => (method === "GET" ? wait.reply : undefined);
  const slow = appeals.load(desk, "waiting");
  await appeals.answer(desk, "2", false);
  wait.release(old);
  await slow;
  expect(rows()).toEqual(["1", "3", "4", "5"]);
});

test("the open appeal follows a colleague who answers it", async () => {
  await appeals.load(desk, "waiting");
  appeals.chosen = "4";
  answered("4", true);
  answered("5", true);
  calls.length = 0;
  await appeals.load(desk, "waiting");
  expect(paths()).toEqual(["GET ?min_id=0", "POST /4 read_appeal"]);
  expect(appeals.get("4")).toMatchObject({ approved: true });
  // Nobody looks at the other one, so its message leaves the memory.
  expect(appeals.get("5")).toBeUndefined();
});

test("an answered appeal stays as long as somebody looks at it", async () => {
  answered("2", true);
  appeals.chosen = "2";
  await appeals.read(desk, "2");
  await appeals.load(desk, "waiting");
  expect(rows()).toEqual(["1", "3", "4", "5"]);
  expect(appeals.get("2")).toMatchObject({ approved: true });
  appeals.chosen = undefined;
  await appeals.load(desk, "waiting");
  expect(appeals.get("2")).toBeUndefined();
});

test("a list grows old after a minute, but not without a login", async () => {
  vi.useFakeTimers({ toFake: ["Date"] });
  expect(appeals.due("waiting")).toBe(true);
  await appeals.load(desk, "waiting");
  expect(appeals.due("waiting")).toBe(false);
  vi.advanceTimersByTime(60_000);
  expect(appeals.due("waiting")).toBe(true);
  instead = ({ path }) => (path.startsWith("/api/") ? empty(401) : undefined);
  [willing, fresh] = [false, false];
  await expect(
    appeals.load(desk, "waiting", { quiet: true }),
  ).rejects.toBeInstanceOf(DOMException);
  // The list stays as it was, and the whole queue waits for the login.
  expect([cases.locked, appeals.due("waiting")]).toEqual([true, false]);
  expect(rows()).toHaveLength(5);
  [willing, instead] = [true, () => undefined];
  await appeals.read(desk, "1");
  expect([cases.locked, appeals.due("waiting")]).toEqual([false, true]);
});

test("whoever loses the right keeps nothing of the list", async () => {
  await appeals.load(desk, "waiting");
  instead = ({ path }) => (path.startsWith("/api/") ? empty(403) : undefined);
  await expect(appeals.load(desk, "waiting")).rejects.toMatchObject({
    kind: "denied",
  });
  expect([rows(), appeals.get("1")]).toEqual([undefined, undefined]);
});

test("one number counts cases and appeals", async () => {
  expect(waiting(cases, appeals)).toBeUndefined();
  await appeals.load(desk, "waiting");
  expect(waiting(cases, appeals)).toBe("5");
  const some = [{ id: "9", action_taken: false } as Case];
  vi.spyOn(cases, "rows").mockReturnValue(some);
  expect(waiting(cases, appeals)).toBe("6");
  vi.spyOn(cases, "more").mockReturnValue(true);
  expect(waiting(cases, appeals)).toBe("6+");
});
