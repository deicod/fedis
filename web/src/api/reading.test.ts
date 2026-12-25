import { afterEach, expect, test, vi } from "vitest";
import { Connection } from "./connection.svelte.ts";
import * as reading from "./reading.ts";
import { empty, held, json, person, serve, status } from "./testing.ts";

afterEach(() => vi.unstubAllGlobals());

test("pages lead in both directions", async () => {
  const base = "https://fedis.test/api/v1/timelines/home";
  const link = (next: string, prev: string) => ({
    Link: `<${base}?limit=20&max_id=${next}>; rel="next", <${base}?limit=20&min_id=${prev}>; rel="prev"`,
  });
  const calls = serve(({ path }) => {
    const query = new URL(path, base).searchParams;
    if (query.get("max_id") === "20") {
      return json([status("10")], 206, link("10", "10"));
    }
    if (query.has("min_id")) return json([]);
    return json([status("30"), status("20")], 200, link("20", "30"));
  });
  const api = new Connection();
  const first = await reading.home(api);
  expect(first).toEqual({
    ids: ["30", "20"],
    partial: false,
    older: "/api/v1/timelines/home?limit=20&max_id=20",
    newer: "/api/v1/timelines/home?limit=20&min_id=30",
  });
  const older = await reading.page(api, first.older!);
  expect(older).toMatchObject({ ids: ["10"], partial: true });
  const newer = await reading.page(api, first.newer!);
  expect(newer).toEqual({ ids: [], partial: false });
  expect(calls.map((c) => c.path)).toEqual([
    "/api/v1/timelines/home",
    first.older,
    first.newer,
  ]);
});

test("a link keeps its path and drops everything else", async () => {
  const targets = [
    ["https://peer.test/api/v1/timelines/home?max_id=2", "/api/v1/"],
    ["https://fedis.test//peer.test/api/", undefined],
    ["https://fedis.test/oauth/authorize", undefined],
    ["javascript:alert(1)", undefined],
    ["nonsense", undefined],
  ] as const;
  for (const [target, path] of targets) {
    serve(() => json([], 200, { Link: `<${target}>; rel="next"` }));
    const { older } = await reading.home(new Connection());
    if (path) expect(older).toBe(`${path}timelines/home?max_id=2`);
    else expect(older).toBeUndefined();
  }
});

test("a post is edited, then deleted, and older answers change nothing", async () => {
  const list = held();
  const thread = held();
  const edited = {
    content: "<p>Edited</p>",
    edited_at: "2026-12-23T11:00:00.000Z",
  };
  const answers = [
    json([status("9", { reblog: status("7") }), status("7")]),
    list.reply,
    thread.reply,
    json(status("7", edited)),
    empty(404),
  ];
  serve(() => answers.shift()!);
  const api = new Connection();
  const content = () => api.store.post("7")?.content;
  expect((await reading.home(api)).ids).toEqual(["9", "7"]);
  // Both answers show the state before the edit but arrive after it.
  const slowList = reading.home(api);
  const slowThread = reading.context(api, "6");
  await reading.post(api, "7");
  expect(content()).toBe("<p>Edited</p>");
  list.release(json([status("7"), status("6")]));
  expect((await slowList).ids).toEqual(["7", "6"]);
  expect(content()).toBe("<p>Edited</p>");

  await expect(reading.post(api, "7")).rejects.toHaveProperty(
    "kind",
    "missing",
  );
  thread.release(json({ ancestors: [status("7")], descendants: [] }));
  expect(await slowThread).toEqual({ ancestors: [], replies: new Map() });
  expect(content()).toBeUndefined();
  // The boost goes with its original.
  expect(api.store.post("9")).toBeUndefined();
});

test("a post leaves with its conversation, but not for lack of an answer", async () => {
  const answers = [json([status("7")]), empty(400), empty(404)];
  serve(() => answers.shift()!);
  const api = new Connection();
  await reading.home(api);
  const context = () => reading.context(api, "7");
  await expect(context()).rejects.toHaveProperty("kind", "refused");
  expect(api.store.post("7")).toBeDefined();
  await expect(context()).rejects.toHaveProperty("kind", "missing");
  expect(api.store.post("7")).toBeUndefined();
});

test("a late 404 does not remove what a later request loaded", async () => {
  const [gone, between] = [held(), held()];
  const boost = status("9", { reblog: status("7") });
  const answers = [gone.reply, between.reply, json([boost])];
  serve(() => answers.shift()!);
  const api = new Connection();
  const missing = reading.post(api, "7").catch((error: unknown) => error);
  const slow = reading.home(api);
  // Access returned before the second request.
  await reading.home(api);
  gone.release(empty(404));
  expect(await missing).toHaveProperty("kind", "missing");
  expect(api.store.post("7")).toBeDefined();
  expect(api.store.post("9")).toBeDefined();
  between.release(json([status("7")]));
  expect((await slow).ids).toEqual(["7"]);
});

test("a 404 leaves requests alone that were sent after it", async () => {
  const [gone, later] = [held(), held()];
  const answers = [json([status("7")]), gone.reply, later.reply];
  serve(() => answers.shift()!);
  const api = new Connection();
  await reading.home(api);
  const missing = reading.post(api, "7").catch((error: unknown) => error);
  const slow = reading.home(api);
  gone.release(empty(404));
  await missing;
  expect(api.store.post("7")).toBeUndefined();
  later.release(json([status("7")]));
  expect((await slow).ids).toEqual(["7"]);
  expect(api.store.post("7")).toBeDefined();
});

test("each route has its address", async () => {
  const calls = serve(({ path }) => {
    if (path.includes("/relationships")) {
      return json([{ id: "2", following: true }]);
    }
    if (path.endsWith("/context")) {
      const descendants = [
        status("8", { in_reply_to_id: "7" }),
        status("9", { in_reply_to_id: "8", visibility: "private" }),
        status("10", { in_reply_to_id: "7" }),
      ];
      return json({ ancestors: [status("5")], descendants });
    }
    if (path.endsWith("/unread_count")) return json({ count: 3 });
    if (path.startsWith("/media/")) return new Response("image");
    if (/lookup|accounts\/\d+$/.test(path)) return json(person("2"));
    return json([]);
  });
  const api = new Connection();
  await reading.localPosts(api);
  await reading.profilePosts(api, "2", "posts");
  await reading.profilePosts(api, "2", "replies");
  await reading.profilePosts(api, "2", "media");
  expect(await reading.context(api, "7")).toEqual({
    ancestors: ["5"],
    replies: new Map([
      [
        "7",
        [
          { id: "8", visibility: "public" },
          { id: "10", visibility: "public" },
        ],
      ],
      ["8", [{ id: "9", visibility: "private" }]],
    ]),
  });
  expect(await reading.history(api, "7")).toEqual([]);
  expect(await reading.profile(api, "2")).toBe("2");
  expect(await reading.lookup(api, "carol@peer.test")).toBe("2");
  await reading.relationships(api, ["2", "3"]);
  expect(api.store.relationship("2")?.following).toBe(true);
  await reading.instance(api);
  expect(await reading.unread(api)).toBe(3);
  const blob = await reading.file(api, "https://fedis.test/media/4/1/full");
  expect(await blob.text()).toBe("image");
  expect(calls.map((c) => c.path)).toEqual([
    "/api/v1/timelines/public?local=true",
    "/api/v1/accounts/2/statuses?exclude_replies=true",
    "/api/v1/accounts/2/statuses",
    "/api/v1/accounts/2/statuses?only_media=true",
    "/api/v1/statuses/7/context",
    "/api/v1/statuses/7/history",
    "/api/v1/accounts/2",
    "/api/v1/accounts/lookup?acct=carol%40peer.test",
    "/api/v1/accounts/relationships?id%5B%5D=2&id%5B%5D=3",
    "/api/v2/instance",
    "/api/v1/notifications/unread_count",
    "/media/4/1/full",
  ]);
});

test("somebody is found by the whole handle alone", async () => {
  const calls = serve(() =>
    json([person("2", { acct: "kimberly" }), person("3", { acct: "Kim" })]),
  );
  const api = new Connection();
  expect(await reading.person(api, "kim")).toMatchObject({ id: "3" });
  expect(await reading.person(api, "ki")).toBeUndefined();
  expect(calls[0]!.path).toBe(
    "/api/v1/accounts/search?q=%40kim&limit=5&resolve=true",
  );
});

test("a lookup leaves the rest of a known profile alone", async () => {
  const local = person("2", { acct: "Kim", note: "Bio", followers_count: 3 });
  const row = person("2", { acct: "Kim", display_name: "Kim K." });
  const answers: Record<string, unknown> = {
    "/api/v1/accounts/2": { ...local, limited: true },
    "/api/v1/accounts/lookup?acct=kim": row,
  };
  serve(({ path }) => json(answers[path]));
  const api = new Connection();
  const { store } = api;
  store.hold(() => ({ people: ["2"] }));
  expect(store.person("kim")).toBeUndefined();
  await reading.lookup(api, "kim");
  expect(store.person("kim")).toBe("2");
  await reading.profile(api, "2");
  await reading.lookup(api, "kim");
  expect(store.account("2")).toMatchObject({
    display_name: "Kim K.",
    note: "Bio",
    followers_count: 3,
    limited: true,
  });
  answers["/api/v1/accounts/2"] = local;
  await reading.profile(api, "2");
  expect(store.account("2")!.limited).toBeUndefined();
});
