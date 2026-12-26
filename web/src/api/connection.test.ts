import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Connection } from "./connection.svelte.ts";
import type { Status } from "./entities.ts";
import { Failure } from "./failure.ts";
import type { Rights } from "./team.ts";
import { history, home, page, post, unread } from "./reading.ts";
import {
  type Call,
  empty,
  held,
  json,
  lost,
  opened,
  person,
  serve,
  status,
} from "./testing.ts";

beforeEach(() => {
  vi.useFakeTimers({ now: new Date("2026-12-23T10:00:00Z") });
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const failure = (kind: string, retryAfter?: number) =>
  expect.objectContaining({ name: "Failure", kind, retryAfter });
const browser = (calls: Call[]) => calls.filter((c) => c.path === "/browser");
const others = (calls: Call[]) => calls.filter((c) => c.path !== "/browser");

/** Serve bearers t1, t2, … and let the test answer everything else. */
async function connect(handle: Parameters<typeof serve>[0]) {
  let bearers = 0;
  const calls = serve((call, index) =>
    call.path === "/browser" ? opened(`t${++bearers}`) : handle(call, index),
  );
  const api = new Connection();
  await api.open("1");
  return { api, calls };
}

/** Settle a request while its pauses and deadlines pass. */
async function settle<T>(request: Promise<T>): Promise<T | Failure> {
  const result = request.catch((error: unknown) => error as Failure);
  await vi.runAllTimersAsync();
  return result;
}

test("opening tells visitors, choices and profiles apart", async () => {
  const profiles = [{ membership: "1", account: person("1") }];
  const answers = [
    empty(204),
    json({ profiles }),
    opened("t1"),
    empty(404),
    empty(403),
  ];
  const calls = serve(() => answers.shift()!);
  const api = new Connection();
  expect(await api.open()).toBeUndefined();
  expect(await api.open()).toEqual({ profiles });
  expect((await api.open("1"))?.acting?.membership).toBe("1");
  // A profile out of reach changes nothing. An ended grant leaves a visitor.
  await expect(api.open("9")).rejects.toEqual(failure("missing"));
  expect(api.session?.acting?.membership).toBe("1");
  expect(api.reason).toBeUndefined();
  expect(await api.open("1")).toBeUndefined();
  expect(api.session).toBeUndefined();
  expect(api.reason).toEqual(failure("signed-out"));
  expect(calls.map(({ body }) => body)).toEqual([
    { action: "open" },
    { action: "open" },
    { action: "open", membership: "1" },
    { action: "open", membership: "9" },
    { action: "open", membership: "1" },
  ]);
});

test("only the sign-in requests carry cookies", async () => {
  const { api, calls } = await connect(() => json([]));
  await home(api);
  expect(calls.map((c) => [c.path, c.bearer, c.credentials])).toEqual([
    ["/browser", undefined, "same-origin"],
    ["/api/v1/timelines/home", "t1", "omit"],
  ]);
});

test("one renewal serves all requests that meet an expired bearer", async () => {
  const late = held();
  const { api, calls } = await connect(({ bearer, path }) => {
    if (bearer !== "t1") return json([status("7")]);
    return path.endsWith("local=true") ? late.reply : empty(401);
  });
  const slow = page(api, "/api/v1/timelines/public?local=true");
  const pages = await Promise.all([home(api), home(api), home(api)]);
  expect(pages.map(({ ids }) => ids)).toEqual([["7"], ["7"], ["7"]]);
  expect(browser(calls)).toHaveLength(2);
  // This request learns about the old bearer after the renewal.
  late.release(empty(401));
  expect((await slow).ids).toEqual(["7"]);
  expect(browser(calls)).toHaveLength(2);
  expect(others(calls).map((c) => c.bearer)).toEqual([
    ...["t1", "t1", "t1", "t1"],
    ...["t2", "t2", "t2", "t2"],
  ]);
  expect(browser(calls)[1]!.body).toEqual({ action: "open", membership: "1" });
});

test("a bearer is renewed before it expires and keeps what was read", async () => {
  const { api, calls } = await connect(() => json([status("7")]));
  await home(api);
  const { store } = api;
  vi.setSystemTime(Date.now() + 3300_000);
  await Promise.all([home(api), home(api)]);
  expect(calls.map((c) => c.bearer)).toEqual(
    // Opened, read, renewed once, read twice
    [undefined, "t1", undefined, "t2", "t2"],
  );
  expect(api.store).toBe(store);
  expect(store.post("7")).toBeDefined();
});

test("a server that rejects every bearer ends the attempts", async () => {
  const { api, calls } = await connect(() => empty(401));
  expect(await settle(home(api))).toEqual(failure("expired"));
  expect(others(calls)).toHaveLength(3);
});

test("a page that was left cancels only its own requests", async () => {
  const renewal = held();
  let bearers = 0;
  const calls = serve(({ path, bearer }) => {
    if (path === "/browser") return bearers++ ? renewal.reply : opened("t1");
    return bearer === "t1" ? empty(401) : json([]);
  });
  const api = new Connection();
  await api.open("1");
  const left = new AbortController();
  const gone = home(api, { signal: left.signal });
  const stays = home(api);
  await vi.advanceTimersByTimeAsync(0);
  left.abort();
  await expect(gone).rejects.toHaveProperty("name", "AbortError");
  renewal.release(opened("t2"));
  expect((await stays).ids).toEqual([]);
  expect(others(calls).map((c) => c.bearer)).toEqual(["t1", "t1", "t2"]);
});

test("a page that was left stops the pause before a repetition", async () => {
  const { api, calls } = await connect(() => empty(503));
  const left = new AbortController();
  const gone = home(api, { signal: left.signal }).catch((e: unknown) => e);
  await vi.advanceTimersByTimeAsync(0);
  left.abort();
  expect(await gone).toHaveProperty("name", "AbortError");
  await vi.runAllTimersAsync();
  expect(others(calls)).toHaveLength(1);
});

test.for([
  ["revoked", () => empty(403)],
  ["missing", () => empty(204)],
] as const)("a %s grant ends the session for all requests", async ([, end]) => {
  let grant = true;
  const waiting = held();
  const calls = serve(({ path, bearer }) => {
    if (path === "/browser") return grant ? opened("t1") : end();
    if (path.endsWith("/history")) return waiting.reply;
    return bearer && !grant ? empty(401) : json([status("7")]);
  });
  const api = new Connection();
  await api.open("1");
  await home(api);
  const { store } = api;
  grant = false;
  const pending = history(api, "7").catch((e: unknown) => e);
  const ended = failure("signed-out");
  expect(await settle(Promise.allSettled([home(api), home(api)]))).toEqual([
    { status: "rejected", reason: ended },
    { status: "rejected", reason: ended },
  ]);
  expect(await pending).toEqual(ended);
  expect(api.session).toBeUndefined();
  expect(store.post("7")).toBeUndefined();
  expect(browser(calls)).toHaveLength(2);
  await home(api);
  expect(calls.at(-1)!.bearer).toBeUndefined();
});

test("losing one profile leaves the choice of the others", async () => {
  let member = true;
  serve(({ path }) => {
    if (path !== "/browser") return empty(401);
    return member ? opened("t1") : empty(404);
  });
  const api = new Connection();
  await api.open("1");
  member = false;
  expect(await settle(home(api))).toEqual(failure("removed"));
  expect(api.session?.acting).toBeUndefined();
  expect(api.session?.profiles.map((p) => p.membership)).toEqual(["3"]);
});

test.for([
  // Whatever was read with a right that is gone goes with it.
  [
    "manager",
    ["read_direct", "edit_profile"],
    "editor",
    ["edit_profile"],
    true,
  ],
  ["editor", ["read_followers_only"], "editor", [], true],
  // Otherwise the page stays, and with it everything somebody has typed.
  ["editor", ["edit_profile"], "editor", [], false],
  ["editor", ["edit_profile"], "editor", ["manage_blocks"], false],
  ["editor", [], "manager", ["read_direct"], false],
  ["owner", ["invite"], "manager", ["invite"], false],
] as const)("%s with %s becomes %s with %s", async ([...change]) => {
  const [role, permissions, next, permitted, begins] = change;
  let rights: Rights = { role, permissions: [...permissions] };
  let current = "";
  const calls = serve(({ path, bearer }) => {
    if (path === "/browser") {
      return opened((current = `t${calls.length}`), "1", 3600, rights);
    }
    return bearer === current ? json([]) : empty(401);
  });
  const api = new Connection();
  const heard = vi.fn();
  api.onrights = heard;
  await api.open("1");
  const { store } = api;
  await settle(home(api));
  expect(heard).not.toHaveBeenCalled();

  rights = { role: next, permissions: [...permitted] };
  current = "";
  const answer = await settle(home(api));
  expect(heard).toHaveBeenCalledOnce();
  expect(heard.mock.calls[0]![0]).toMatchObject({
    profile: "person1",
    before: { role, permissions },
    after: rights,
  });
  expect(api.store !== store).toBe(begins);
  // Nothing of the old page arrives in the new one.
  expect((answer as Error).name === "AbortError").toBe(begins);
  expect(api.mine).toMatchObject({ membership: "1", ...rights });
  await settle(home(api));
  expect(heard).toHaveBeenCalledOnce();
});

test("an update finds a new profile and keeps the page", async () => {
  const calls = serve(() => opened(`t${calls.length}`));
  const api = new Connection();
  await api.open("1");
  const { store } = api;
  await api.update();
  expect(browser(calls).map(({ body }) => body!["membership"])).toEqual([
    "1",
    "1",
  ]);
  expect(api.store).toBe(store);
});

test("an update does not settle for a renewal from before", async () => {
  const early = held();
  const answers = [opened("t1"), early.reply, opened("t3")];
  const calls = serve(({ path }) =>
    path === "/browser" ? answers.shift()! : json([]),
  );
  const api = new Connection();
  await api.open("1");
  vi.advanceTimersByTime(3600 * 1000);
  const reading = home(api);
  await vi.advanceTimersByTimeAsync(0);
  const updating = api.update();
  early.release(opened("t2"));
  await settle(Promise.all([reading, updating]));
  expect(browser(calls)).toHaveLength(3);
});

test("visitors read without a bearer", async () => {
  const calls = serve(({ path }) =>
    path.endsWith("/home") ? empty(401) : json([status("7")]),
  );
  const api = new Connection();
  await page(api, "/api/v1/timelines/public?local=true");
  expect(await settle(home(api))).toEqual(failure("signed-out"));
  expect(calls.map((c) => c.bearer)).toEqual([undefined, undefined]);
});

const broken = () =>
  new Response(
    new ReadableStream({
      start(stream) {
        stream.enqueue(new TextEncoder().encode('[{"id":'));
        stream.error(new TypeError("network error"));
      },
    }),
  );

test.for([
  ["a lost connection", lost],
  ["a connection lost within the body", broken],
  ["a server that is starting", () => empty(503)],
  ["malformed JSON", () => new Response('[{"id":')],
  ["a page of another server", () => new Response("<h1>Welcome</h1>")],
  ["no answer at all", () => held().reply],
] as const)("reads survive %s", async ([, trouble]) => {
  let failing = 2;
  const { api, calls } = await connect(() =>
    failing-- > 0 ? trouble() : json([status("7")]),
  );
  expect(await settle(home(api))).toMatchObject({ ids: ["7"] });
  expect(others(calls)).toHaveLength(3);
  failing = Infinity;
  expect(await settle(home(api))).toEqual(failure("unreachable"));
  expect(others(calls)).toHaveLength(6);
});

test("a read waits for a short limit and reports a long one", async () => {
  let wait: string | undefined = "4";
  const { api, calls } = await connect(() =>
    wait === undefined
      ? json({ count: 2 })
      : empty(429, wait ? { "Retry-After": wait } : {}),
  );
  const count = unread(api);
  await vi.advanceTimersByTimeAsync(3999);
  expect(others(calls)).toHaveLength(1);
  wait = undefined;
  await vi.advanceTimersByTimeAsync(1);
  expect(await count).toBe(2);
  expect(others(calls)).toHaveLength(2);

  const in40 = () => new Date(Date.now() + 40_000).toUTCString();
  for (const [value, seconds] of [
    [() => "40", 40],
    [in40, 40],
    [() => "", undefined],
    [() => "soon", undefined],
  ] as const) {
    wait = value();
    const before = calls.length;
    expect(await settle(unread(api))).toEqual(failure("limited", seconds));
    expect(calls).toHaveLength(before + 1);
  }
});

test.for([401, 429, 500, 503, "lost", "silent"] as const)(
  "a write that meets %s is sent once",
  async (trouble) => {
    const { api, calls } = await connect(() => {
      if (trouble === "lost") return lost();
      if (trouble === "silent") return held().reply;
      return empty(trouble, trouble === 401 ? {} : { "Retry-After": "1" });
    });
    const write = () =>
      api.write(
        "/api/v1/statuses",
        { method: "POST", body: { status: "Rain by noon." } },
        ({ body }) => body,
      );
    expect(await settle(write())).toBeInstanceOf(Failure);
    expect(others(calls)).toHaveLength(1);
    // The person repeats it with a fresh bearer.
    expect(await settle(write())).toBeInstanceOf(Failure);
    expect(others(calls).map((c) => c.bearer)).toEqual(
      trouble === 401 ? ["t1", "t2"] : ["t1", "t1"],
    );
  },
);

test("a write renews an old bearer first and then goes out once", async () => {
  const { api, calls } = await connect(() => json(status("8")));
  vi.setSystemTime(Date.now() + 3600_000);
  await api.write<Status, void>(
    "/api/v1/statuses",
    { method: "POST", body: { status: "Rain by noon." } },
    ({ body, store, asOf }) => void store.keepPost(body, asOf),
  );
  expect(others(calls).map((c) => [c.method, c.bearer])).toEqual([
    ["POST", "t2"],
  ]);
  expect(others(calls)[0]!.headers.get("Content-Type")).toBe(
    "application/json",
  );
  expect(api.store.post("8")).toBeDefined();
});

test("a profile change leaves nothing of the previous profile", async () => {
  const slow = held();
  const text = held();
  const { api, calls } = await connect(({ path }) => {
    if (path.endsWith("/history")) return slow.reply;
    if (path.endsWith("/9")) return text.reply;
    return json([status("7")]);
  });
  await home(api);
  const { store } = api;
  const pending = [history(api, "7"), post(api, "9")].map((request) =>
    request.catch((error: unknown) => error),
  );
  // The headers of post 9 arrive before the change, its body afterwards.
  let finish!: () => void;
  const body = new ReadableStream({
    start(stream) {
      finish = () => {
        stream.enqueue(new TextEncoder().encode(JSON.stringify(status("9"))));
        stream.close();
      };
    },
  });
  text.release(new Response(body));
  await vi.advanceTimersByTimeAsync(0);

  await api.open("3");
  finish();
  slow.release(json([]));
  for (const error of await Promise.all(pending)) {
    expect(error).toHaveProperty("name", "AbortError");
  }
  expect(api.store).not.toBe(store);
  for (const each of [store, api.store]) {
    expect([each.post("7"), each.post("9"), each.account("1")]).toEqual([
      undefined,
      undefined,
      undefined,
    ]);
  }
  await home(api);
  expect(calls.at(-1)!.bearer).toBe("t2");
});

test("a renewal for the previous profile is dropped", async () => {
  const renewal = held();
  const answers = [opened("t1"), renewal.reply, opened("t3", "3")];
  const calls = serve(({ path, bearer }) => {
    if (path === "/browser") return answers.shift()!;
    return bearer === "t1" ? empty(401) : json([]);
  });
  const api = new Connection();
  await api.open("1");
  const pending = home(api).catch((error: unknown) => error);
  await vi.advanceTimersByTimeAsync(0);
  await api.open("3");
  renewal.release(empty(403));
  expect(await pending).toHaveProperty("name", "AbortError");
  expect(api.session?.acting?.membership).toBe("3");
  await home(api);
  expect(calls.at(-1)!.bearer).toBe("t3");
});

test("the last choice of a profile counts", async () => {
  const first = held();
  serve(({ body }) =>
    body!.membership === "1" ? first.reply : opened("t2", "2"),
  );
  const api = new Connection();
  const dropped = api.open("1").catch((error: unknown) => error);
  await api.open("2");
  first.release(opened("t1"));
  expect(await dropped).toHaveProperty("name", "AbortError");
  expect(api.session?.acting?.membership).toBe("2");
});

test("signing out discards everything once the server confirms it", async () => {
  const answers = [opened("t1"), json([status("7")]), lost(), empty(204)];
  const calls = serve(() => answers.shift()!);
  const api = new Connection();
  await api.open("1");
  await home(api);
  const { store } = api;
  await expect(api.forget()).rejects.toEqual(failure("unreachable"));
  expect(store.post("7")).toBeDefined();
  await api.forget();
  expect(calls.at(-1)!.body).toEqual({ action: "forget" });
  expect(api.session).toBeUndefined();
  expect(store.post("7")).toBeUndefined();
});

test("no request leaves the origin", async () => {
  const { api, calls } = await connect(() => json([]));
  for (const path of ["https://peer.test/api", "//peer.test/api", "api"]) {
    await expect(page(api, path)).rejects.toBeInstanceOf(TypeError);
  }
  expect(others(calls)).toHaveLength(0);
});
