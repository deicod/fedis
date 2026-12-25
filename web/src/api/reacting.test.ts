import { afterEach, expect, test, vi } from "vitest";
import { Connection } from "./connection.svelte.ts";
import type { Post, Status } from "./entities.ts";
import { react } from "./reacting.ts";
import { post } from "./reading.ts";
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

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const PATH = "/api/v1/statuses/7";
const flags = (one: Post | undefined) =>
  one && [
    one.reblogged,
    one.reblogs_count,
    one.favourited,
    one.favourites_count,
    one.bookmarked,
  ];
const plain = {
  reblogged: false,
  reblogs_count: 2,
  favourited: false,
  favourites_count: 3,
  bookmarked: false,
};
const liked = { favourited: true, favourites_count: 4 };

/** Act for person 1, with post 7 of somebody else on screen. */
async function acting(handle: (call: Call, index: number) => unknown) {
  const calls = serve((call, index) =>
    call.path === "/browser"
      ? opened("t1")
      : (handle(call, index - 1) as Response),
  );
  const api = new Connection();
  await api.open("1");
  const { store } = api;
  store.hold(() => ({ posts: ["7"] }));
  const keep = (more: Partial<Status> = {}) => {
    const asOf = store.begin();
    store.keepPost(
      status("7", { ...plain, account: person("2"), ...more }),
      asOf,
    );
    store.end(asOf);
  };
  keep();
  const now = () => flags(store.post("7"));
  const paths = () => calls.slice(1).map(({ method, path }) => [method, path]);
  return { api, store, keep, now, paths };
}

test("a reaction shows before the server has answered", async () => {
  const answer = held();
  const { api, now, paths } = await acting(() => answer.reply);
  const done = react(api, "7", "favourited", true);
  expect(now()).toEqual([false, 2, true, 4, false]);
  answer.release(json(status("7", { ...plain, ...liked })));
  expect(await done).toBe(true);
  expect(now()).toEqual([false, 2, true, 4, false]);
  expect(paths()).toEqual([["POST", `${PATH}/favourite`]]);
});

test("each reaction has a way there and back", async () => {
  let flags: Partial<Status> = {};
  const { api, now, paths } = await acting(() =>
    json(status("7", { ...plain, ...flags })),
  );
  for (const [reaction, on, expected] of [
    ["favourited", true, [false, 2, true, 4, false]],
    ["favourited", false, [false, 2, false, 3, false]],
    ["bookmarked", true, [false, 2, false, 3, true]],
    ["bookmarked", false, [false, 2, false, 3, false]],
    ["reblogged", true, [true, 3, false, 3, false]],
    ["reblogged", false, [false, 2, false, 3, false]],
  ] as const) {
    flags = { [reaction]: on };
    if (reaction === "favourited") flags.favourites_count = on ? 4 : 3;
    if (reaction === "reblogged") flags.reblogs_count = on ? 3 : 2;
    expect(await react(api, "7", reaction, on)).toBe(on);
    expect(now()).toEqual(expected);
  }
  expect(paths().map(([, path]) => path!.slice(PATH.length + 1))).toEqual([
    "favourite",
    "unfavourite",
    "bookmark",
    "unbookmark",
    "reblog",
    "unreblog",
  ]);
});

test("quick taps wait for each other and only the last one counts", async () => {
  const answers = [held(), held()];
  const { api, now, paths } = await acting((_, index) => answers[index]!.reply);
  const first = react(api, "7", "favourited", true);
  const rest = [false, true, false].map((on) =>
    react(api, "7", "favourited", on),
  );
  expect(await Promise.all(rest)).toEqual([undefined, undefined, undefined]);
  expect(now()).toEqual([false, 2, false, 3, false]);
  await vi.waitFor(() => expect(paths()).toHaveLength(1));
  answers[0]!.release(json(status("7", { ...plain, ...liked })));
  await vi.waitFor(() => expect(paths()).toHaveLength(2));
  // The first answer does not show through.
  expect(now()).toEqual([false, 2, false, 3, false]);
  answers[1]!.release(json(status("7", plain)));
  expect(await first).toBe(false);
  expect(now()).toEqual([false, 2, false, 3, false]);
  expect(paths()).toEqual([
    ["POST", `${PATH}/favourite`],
    ["POST", `${PATH}/unfavourite`],
  ]);
});

test("taps that end where they began need one request", async () => {
  const answer = held();
  const { api, paths } = await acting(() => answer.reply);
  const done = react(api, "7", "bookmarked", true);
  void react(api, "7", "bookmarked", false);
  void react(api, "7", "bookmarked", true);
  answer.release(json(status("7", { ...plain, bookmarked: true })));
  expect(await done).toBe(true);
  expect(paths()).toHaveLength(1);
});

test("two reactions do not wait for each other", async () => {
  const { api, now, paths } = await acting(() => held().reply);
  void react(api, "7", "favourited", true);
  void react(api, "7", "bookmarked", true);
  await vi.waitFor(() => expect(paths()).toHaveLength(2));
  expect(now()).toEqual([false, 2, true, 4, true]);
});

test("the end of one reaction leaves another alone", async () => {
  const like = held();
  const { api, now } = await acting(({ path }) =>
    path.endsWith("/favourite") ? like.reply : held().reply,
  );
  const done = react(api, "7", "favourited", true);
  void react(api, "7", "bookmarked", true);
  // This answer was on its way before the server knew of the other one.
  like.release(json(status("7", { ...plain, ...liked })));
  await done;
  expect(now()).toEqual([false, 2, true, 4, true]);
});

test("a refused reaction is taken back", async () => {
  const { api, now, paths } = await acting(({ method }) =>
    method === "POST" ? empty(403) : json(status("7", plain)),
  );
  const done = react(api, "7", "reblogged", true);
  expect(now()).toEqual([true, 3, false, 3, false]);
  await expect(done).rejects.toMatchObject({ kind: "denied" });
  expect(now()).toEqual([false, 2, false, 3, false]);
  expect(paths()).toEqual([
    ["POST", `${PATH}/reblog`],
    ["GET", PATH],
  ]);
});

test("after a lost answer the post tells what counts", async () => {
  let arrived = true;
  const { api, now } = await acting(({ method }) =>
    method === "POST"
      ? lost()
      : json(status("7", { ...plain, ...(arrived && liked) })),
  );
  expect(await react(api, "7", "favourited", true)).toBe(true);
  expect(now()).toEqual([false, 2, true, 4, false]);
  arrived = false;
  // The server never heard of it, so the like is still there.
  await post(api, "7");
  await expect(react(api, "7", "favourited", true)).rejects.toMatchObject({
    kind: "unreachable",
  });
  expect(now()).toEqual([false, 2, false, 3, false]);
});

test("a tap before a lost answer counts as well", async () => {
  const { api, now, paths } = await acting(({ method }) =>
    method === "POST" ? lost() : json(status("7", plain)),
  );
  const done = react(api, "7", "favourited", true);
  void react(api, "7", "favourited", false);
  // Fedis never heard of the like, so there is nothing left to undo.
  expect(await done).toBe(false);
  expect(now()).toEqual([false, 2, false, 3, false]);
  expect(paths().filter(([method]) => method === "POST")).toHaveLength(1);
});

test("a tap after a request whose answer got lost is still sent", async () => {
  let boosted = false;
  const { api, now, paths } = await acting(({ method, path }) => {
    if (method === "GET" || !boosted) {
      boosted ||= path.endsWith("/reblog");
      const count = boosted ? 3 : 2;
      const answer = { ...plain, reblogged: boosted, reblogs_count: count };
      return method === "GET" ? json(status("7", answer)) : lost();
    }
    boosted = false;
    return json(status("7", plain));
  });
  const done = react(api, "7", "reblogged", true);
  void react(api, "7", "reblogged", false);
  expect(await done).toBe(false);
  expect(now()).toEqual([false, 2, false, 3, false]);
  expect(paths()).toEqual([
    ["POST", `${PATH}/reblog`],
    ["GET", PATH],
    ["POST", `${PATH}/unreblog`],
  ]);
});

test("nobody claims to know what counts without an answer", async () => {
  const { api, store, now } = await acting(({ method }) =>
    method === "POST" ? lost() : empty(403),
  );
  const done = react(api, "7", "favourited", true);
  void react(api, "7", "favourited", false);
  await expect(done).rejects.toMatchObject({ kind: "unreachable" });
  expect(now()).toEqual([false, 2, false, 3, false]);
  expect(store.waits("7", "favourited")).toBe(false);
});

test("without any answer it is taken back after a while", async () => {
  vi.useFakeTimers();
  const timeout = vi.spyOn(AbortSignal, "timeout").mockImplementation((ms) => {
    const end = new AbortController();
    setTimeout(() => end.abort(new DOMException("", "TimeoutError")), ms);
    return end.signal;
  });
  const { api, now } = await acting(({ method }) =>
    method === "POST" ? lost() : held().reply,
  );
  const done = react(api, "7", "favourited", true);
  const failed = expect(done).rejects.toMatchObject({ kind: "unreachable" });
  await vi.advanceTimersByTimeAsync(4900);
  expect(now()).toEqual([false, 2, true, 4, false]);
  await vi.advanceTimersByTimeAsync(200);
  await failed;
  expect(now()).toEqual([false, 2, false, 3, false]);
  timeout.mockRestore();
});

test("a post deleted meanwhile leaves", async () => {
  const { api, store } = await acting(() => empty(404));
  await expect(react(api, "7", "favourited", true)).rejects.toMatchObject({
    kind: "missing",
  });
  expect(store.post("7")).toBeUndefined();
});

test("a lost answer about a post that is gone says that it is gone", async () => {
  const { api } = await acting(({ method }) =>
    method === "POST" ? lost() : empty(404),
  );
  await expect(react(api, "7", "favourited", true)).rejects.toMatchObject({
    kind: "missing",
  });
});

test("another profile hears nothing of a reaction that failed", async () => {
  const { api, paths } = await acting(() => held().reply);
  const done = react(api, "7", "favourited", true);
  await vi.waitFor(() => expect(paths()).toHaveLength(1));
  await api.open("1");
  await expect(done).rejects.toBeInstanceOf(DOMException);
  expect(paths().filter(([method]) => method === "GET")).toEqual([]);
});

test("the undo of a boost removes only the own boosts of this post", async () => {
  const own = { account: person("1") };
  const original = status("7", { ...plain, account: person("2") });
  let answer = status("20", {
    ...own,
    reblog: { ...original, reblogged: true },
  });
  const { api, store } = await acting(() => json(answer));
  store.hold(() => ({ posts: ["20", "21", "22", "23"] }));
  const asOf = store.begin();
  store.keepPost(
    status("21", { account: person("3"), reblog: original }),
    asOf,
  );
  store.keepPost(status("22", { ...own, reblog: status("8") }), asOf);
  store.keepPost(status("23", own), asOf);
  store.end(asOf);
  await react(api, "7", "reblogged", true);
  const there = () =>
    ["7", "20", "21", "22", "23"].filter((id) => store.post(id));
  expect(there()).toEqual(["7", "20", "21", "22", "23"]);
  answer = original;
  await react(api, "7", "reblogged", false);
  expect(there()).toEqual(["7", "21", "22", "23"]);
});

test("a lost answer that has arrived counts like any other", async () => {
  const original = status("7", { ...plain, account: person("2") });
  const { api, store, now } = await acting(({ method }) =>
    method === "POST" ? lost() : json(original),
  );
  store.hold(() => ({ posts: ["20"] }));
  const early = store.begin();
  const reblog = { ...original, reblogged: true, reblogs_count: 3 };
  store.keepPost(status("20", { account: person("1"), reblog }), early);
  expect(await react(api, "7", "reblogged", false)).toBe(false);
  expect(store.post("20")).toBeUndefined();
  // An older answer with an edit does not bring the boost back.
  store.keepPost({ ...reblog, edited_at: "2026-12-24T10:00:00.000Z" }, early);
  expect(now()).toEqual([false, 2, false, 3, false]);
});
