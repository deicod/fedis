import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Connection } from "./connection.svelte.ts";
import { Live } from "./live.svelte.ts";
import {
  type Call,
  empty,
  held,
  json,
  opened,
  serve,
  status,
} from "./testing.ts";

const MINUTE = 60_000;
/** The longest random pause */
const LAST = 0.999_999;

class Socket {
  onopen?: () => void;
  onclose?: () => void;
  onmessage?: (event: { data: string }) => void;
  close = vi.fn();
  /** What the client has said, such as `subscribe 7` */
  said: string[] = [];
  send(text: string): void {
    const { type, stream, list } = JSON.parse(text) as Record<string, string>;
    expect(stream).toBe("list");
    this.said.push(`${type} ${list}`);
  }
  readonly url: string;
  readonly bearer: string;
  constructor(url: string, bearer: string) {
    this.url = url;
    this.bearer = bearer;
    sockets.push(this);
  }
  say(event: string, payload: unknown, stream = ["user"]): void {
    const text =
      typeof payload === "string" ? payload : JSON.stringify(payload);
    this.onmessage!({
      data: JSON.stringify({ stream, event, payload: text }),
    });
  }
}

/** Reaches the other tabs at once */
class Channel {
  onmessage?: (event: { data: unknown }) => void;
  readonly name: string;
  constructor(name: string) {
    this.name = name;
    channels.push(this);
  }
  postMessage(data: unknown): void {
    for (const one of channels) {
      if (one !== this && one.name === this.name) one.onmessage?.({ data });
    }
  }
  close(): void {
    channels = channels.filter((one) => one !== this);
  }
}

let channels: Channel[] = [];
let sockets: Socket[] = [];
let calls: Call[] = [];
let unread = 0;
let signedIn = true;
let refused: string[] = [];
/** What Fedis says instead of the count */
let instead: (() => Response | Promise<Response>) | undefined;
let page: EventTarget & { hidden: boolean };
let end: AbortController;

beforeEach(() => {
  vi.useFakeTimers();
  sockets = [];
  unread = 0;
  signedIn = true;
  refused = [];
  instead = undefined;
  end = new AbortController();
  page = Object.assign(new EventTarget(), { hidden: false });
  const frame = new EventTarget();
  vi.stubGlobal("document", page);
  vi.stubGlobal("addEventListener", frame.addEventListener.bind(frame));
  vi.stubGlobal("dispatchEvent", frame.dispatchEvent.bind(frame));
  vi.stubGlobal("location", { origin: "https://fedis.test" });
  vi.stubGlobal("WebSocket", Socket);
  vi.stubGlobal("BroadcastChannel", Channel);
  let bearers = 0;
  calls = serve(({ path, bearer }) => {
    if (path === "/browser") {
      return signedIn ? opened(`bearer${++bearers}`) : empty(403);
    }
    if (refused.includes(bearer!)) return empty(401);
    return instead?.() ?? json({ count: unread });
  });
});
afterEach(() => {
  end.abort();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const settle = () => vi.advanceTimersByTimeAsync(0);
const pass = (time: number) => vi.advanceTimersByTimeAsync(time);
const newest = () => sockets.at(-1)!;

async function start() {
  const api = new Connection();
  await api.open("1");
  const live = new Live(api, end.signal);
  const refresh = vi.fn<(gap: boolean) => Promise<void>>(() =>
    Promise.resolve(),
  );
  const published = vi.fn();
  const notified = vi.fn();
  live.follow({ refresh, published, notified }, end.signal);
  await settle();
  return { api, live, refresh, published, notified };
}

async function show(hidden: boolean) {
  page.hidden = hidden;
  page.dispatchEvent(new Event("visibilitychange"));
  await settle();
}

test("the bearer goes into the subprotocol and never into the address", async () => {
  unread = 3;
  const { live, refresh } = await start();
  expect(newest()).toMatchObject({
    url: "wss://fedis.test/api/v1/streaming?stream=user",
    bearer: "bearer1",
  });
  newest().onopen!();
  await settle();
  expect(live.unread).toBe(3);
  // The page has just been loaded.
  expect(refresh).not.toHaveBeenCalled();
});

test("posts from before the first connection are not missed", async () => {
  const { published, notified, refresh } = await start();
  await pass(5000);
  expect(published).not.toHaveBeenCalled();
  newest().onopen!();
  await pass(1250);
  expect(published).toHaveBeenCalledTimes(1);
  expect(notified).toHaveBeenCalledTimes(1);
  expect(refresh).not.toHaveBeenCalled();
});

test("events apply at once or cause one request", async () => {
  const { api, live, published, notified } = await start();
  newest().onopen!();
  await pass(1250);
  published.mockClear();
  notified.mockClear();
  api.store.keepPost(status("5"), api.store.begin());
  api.store.hold(() => ({ posts: ["5"] }), end.signal);
  newest().say("status.update", status("5", { content: "<p>Edited</p>" }));
  expect(api.store.post("5")?.content).toBe("<p>Edited</p>");
  // An event from before a like can arrive after it.
  api.store.wish("5", "favourited", true);
  api.store.grant("5", "favourited");
  newest().say("status.update", status("5", { favourited: false }));
  expect(api.store.post("5")?.favourited).toBe(true);
  newest().say("delete", "5");
  expect(api.store.post("5")).toBeUndefined();

  await settle();
  const before = calls.length;
  unread = 2;
  for (const id of ["6", "7", "8"]) {
    newest().say("update", status(id));
    newest().say("notification", {});
  }
  await pass(1250);
  expect(published).toHaveBeenCalledTimes(1);
  expect(notified).toHaveBeenCalledTimes(1);
  expect(calls).toHaveLength(before + 1);
  expect(live.unread).toBe(2);
});

test("all tabs of one member count again when one of them has read", async () => {
  // Fedis counts up to 100.
  unread = 100;
  const { live } = await start();
  newest().onopen!();
  const { live: other } = await start();
  newest().onopen!();
  await pass(1250);
  expect([live.badge, other.badge]).toEqual(["99+", "99+"]);
  unread = 99;
  live.recount();
  await settle();
  expect([live.badge, other.badge]).toEqual(["99", "99"]);
  unread = 0;
  other.recount();
  await settle();
  expect([live.badge, other.badge]).toEqual(["", ""]);
  // This also works while there is no connection.
  newest().onclose!();
  unread = 1;
  other.recount();
  await settle();
  expect([live.badge, other.badge]).toEqual(["1", "1"]);
  // Somebody who acts for another profile has an inbox of their own.
  expect(new Set(channels.map(({ name }) => name))).toEqual(
    new Set(["fedis-inbox-1"]),
  );
  end.abort();
  expect(channels).toEqual([]);
});

test("a follow, mute or block is like a gap in all tabs of a member", async () => {
  const { live, refresh } = await start();
  newest().onopen!();
  const other = await start();
  newest().onopen!();
  // This page has everything as it should be and only looks at it again.
  const steady = vi.fn(() => Promise.resolve());
  live.follow({ refresh: steady, steady: true }, end.signal);
  await pass(1250);
  const pages = [refresh, other.refresh, steady];
  pages.forEach((page) => page.mockClear());
  const before = calls.length;
  live.related();
  await settle();
  expect(pages.map((page) => page.mock.calls)).toEqual([
    [[true]],
    [[true]],
    [[false]],
  ]);
  // Each tab counts what is left in the inbox.
  expect(calls.length).toBe(before + 2);
  // It is made up for now.
  await pass(70_000);
  expect(refresh.mock.calls).toEqual([[true], [false]]);
  expect(steady.mock.calls).toEqual([[false], [false]]);
});

test("entries of an accepted person can return anywhere", async () => {
  const { refresh, notified } = await start();
  newest().onopen!();
  await pass(1250);
  refresh.mockClear();
  notified.mockClear();
  const before = calls.length;
  newest().say("notifications_merged", "1");
  newest().say("notifications_merged", "1");
  await pass(1250);
  // A look for newer entries alone would miss them.
  expect(refresh.mock.calls).toEqual([[true]]);
  expect(notified).not.toHaveBeenCalled();
  expect(calls.length).toBe(before + 1);
});

test("a page that failed after a block tries again", async () => {
  const { live, refresh } = await start();
  newest().onopen!();
  await pass(1250);
  refresh.mockClear();
  refresh.mockRejectedValueOnce(new Error("lost"));
  live.related();
  await pass(70_000);
  expect(refresh.mock.calls).toEqual([[true], [true]]);
});

test("a gap before a block still counts on a steady page", async () => {
  const { live } = await start();
  newest().onopen!();
  const steady = vi.fn(() => Promise.reject(new Error("lost")));
  live.follow({ refresh: steady, steady: true }, end.signal);
  await pass(1250);
  newest().onclose!();
  await pass(1000);
  newest().onopen!();
  await settle();
  live.related();
  await settle();
  expect(steady.mock.calls.at(-1)).toEqual([true]);
});

test("each failure doubles the pause up to a minute", async () => {
  vi.spyOn(Math, "random").mockReturnValue(LAST);
  const { live, refresh } = await start();
  newest().onopen!();
  for (const pause of [1, 2, 4, 8, 16, 32, 60, 60]) {
    const count = sockets.length;
    newest().onclose!();
    await pass(pause * 1000 - 10);
    expect(sockets).toHaveLength(count);
    await pass(10);
    expect(sockets).toHaveLength(count + 1);
  }
  expect(live.down).toBe(true);
  refresh.mockClear();
  newest().onopen!();
  expect(live.down).toBe(false);
  expect(refresh).toHaveBeenLastCalledWith(true);
  // A connection that holds starts over.
  await pass(10_000);
  const count = sockets.length;
  newest().onclose!();
  await pass(1000);
  expect(sockets).toHaveLength(count + 1);
});

test("a short interruption stays unmentioned", async () => {
  const { live } = await start();
  newest().onopen!();
  newest().onclose!();
  await pass(5000);
  newest().onopen!();
  await pass(MINUTE);
  expect(live.down).toBe(false);
});

test("a handshake without an answer is given up", async () => {
  await start();
  const [first] = sockets;
  await pass(21_000);
  expect(first!.close).toHaveBeenCalled();
  expect(sockets).toHaveLength(2);
});

test("a bearer that ended early is renewed before the next attempt", async () => {
  await start();
  newest().onopen!();
  refused = ["bearer1"];
  newest().onclose!();
  await pass(1000);
  expect(newest().bearer).toBe("bearer2");
});

test("a revoked grant signs out instead of trying again", async () => {
  const { api } = await start();
  newest().onopen!();
  refused = ["bearer1"];
  signedIn = false;
  newest().onclose!();
  await pass(1000);
  expect(api.session).toBeUndefined();
  expect(api.reason?.kind).toBe("signed-out");
  // The interface now rebuilds its pages.
  end.abort();
  const count = calls.length;
  await pass(10 * MINUTE);
  expect(sockets).toHaveLength(1);
  expect(calls).toHaveLength(count);
});

test("a count that always fails does not keep the connection away", async () => {
  vi.spyOn(Math, "random").mockReturnValue(LAST);
  const { live, refresh, published } = await start();
  newest().onopen!();
  await pass(1250);
  instead = () => empty(503);
  newest().onclose!();
  // A pause of one second and three attempts to count
  await pass(4000);
  expect(sockets).toHaveLength(2);
  newest().onopen!();
  expect(refresh).toHaveBeenLastCalledWith(true);
  published.mockClear();
  newest().say("update", status("6"));
  await pass(1250);
  expect(published).toHaveBeenCalledTimes(1);

  // Not even one without an answer
  await pass(MINUTE);
  instead = () => held().reply;
  newest().onclose!();
  await pass(5990);
  expect(sockets).toHaveLength(2);
  await pass(10);
  expect(sockets).toHaveLength(3);
  newest().onopen!();
  expect(live.down).toBe(false);
});

test("a hidden tab closes its connection after five minutes", async () => {
  const { refresh } = await start();
  newest().onopen!();
  await show(true);
  await pass(4 * MINUTE);
  expect(newest().close).not.toHaveBeenCalled();
  await show(false);
  await show(true);
  await pass(4 * MINUTE);
  expect(newest().close).not.toHaveBeenCalled();
  await pass(MINUTE);
  expect(newest().close).toHaveBeenCalled();
  const count = calls.length;
  refresh.mockClear();
  await pass(30 * MINUTE);
  expect(calls).toHaveLength(count);
  expect(sockets).toHaveLength(1);
  await show(false);
  expect(sockets).toHaveLength(2);
  newest().onopen!();
  expect(refresh).toHaveBeenCalledWith(true);
});

test("a tab that opens in the background waits", async () => {
  page.hidden = true;
  await start();
  expect(sockets).toHaveLength(0);
  await show(false);
  expect(sockets).toHaveLength(1);
});

test("a computer that slept does not trust the old connection", async () => {
  const { refresh } = await start();
  newest().onopen!();
  vi.setSystemTime(Date.now() + 10 * MINUTE);
  await pass(10_000);
  expect(sockets).toHaveLength(2);
  expect(sockets[0]!.close).toHaveBeenCalled();
  newest().onopen!();
  expect(refresh).toHaveBeenCalledWith(true);
});

test("pages look for themselves every minute, also without a connection", async () => {
  const { refresh } = await start();
  newest().onopen!();
  await pass(MINUTE);
  expect(refresh.mock.calls).toEqual([[false]]);
  // Until it succeeds, a page still has to make up for the gap.
  refresh.mockRejectedValueOnce(new Error());
  newest().onclose!();
  await pass(1000);
  newest().onopen!();
  await pass(2 * MINUTE + 20_000);
  expect(refresh.mock.calls).toEqual([[false], [true], [true], [false]]);
});

test("the network and the back button bring the connection back at once", async () => {
  vi.spyOn(Math, "random").mockReturnValue(LAST);
  await start();
  newest().onclose!();
  dispatchEvent(new Event("online"));
  await settle();
  expect(sockets).toHaveLength(2);
  newest().onopen!();
  dispatchEvent(new Event("pagehide"));
  expect(newest().close).toHaveBeenCalled();
  dispatchEvent(new Event("pageshow"));
  await settle();
  expect(sockets).toHaveLength(3);
});

test("a slow count does not replace a later one", async () => {
  const { live } = await start();
  const slow = held();
  const answers = [slow.reply, json({ count: 1 })];
  calls = serve(() => answers.shift()!);
  newest().onopen!();
  await settle();
  newest().say("notification", {});
  await pass(1250);
  expect(live.unread).toBe(1);
  slow.release(json({ count: 0 }));
  await settle();
  expect(live.unread).toBe(1);
});

test("only a connection that held for ten seconds starts over", async () => {
  vi.spyOn(Math, "random").mockReturnValue(LAST);
  await start();
  newest().onopen!();
  await pass(8000);
  newest().onclose!();
  await pass(1000);
  newest().onopen!();
  // The timer passes ten seconds, this connection does not.
  await pass(1500);
  newest().onclose!();
  await pass(1500);
  expect(sockets).toHaveLength(2);
  await pass(500);
  expect(sockets).toHaveLength(3);
  newest().onopen!();
  await pass(11_000);
  newest().onclose!();
  await pass(1000);
  expect(sockets).toHaveLength(4);
});

test("a long pause after a short connection is mentioned in time", async () => {
  vi.spyOn(Math, "random").mockReturnValue(LAST);
  const { live } = await start();
  for (const pause of [1, 2, 4, 8, 16, 32]) {
    newest().onclose!();
    await pass(pause * 1000);
  }
  newest().onopen!();
  expect(live.down).toBe(false);
  newest().onclose!();
  await pass(15_000);
  expect(live.down).toBe(true);
});

test("the page of a list hears only of its own posts", async () => {
  const { live, published } = await start();
  const mine = vi.fn();
  const leave = new AbortController();
  const { signal } = leave;
  const refresh = () => Promise.resolve();
  live.follow({ refresh, published: mine, list: "7" }, signal);
  // The list was read before the connection was there.
  live.hear("7", signal);
  expect(newest().said).toEqual([]);
  newest().onopen!();
  expect(newest().said).toEqual(["subscribe 7"]);
  live.hear("7", signal);
  expect(newest().said).toEqual(["subscribe 7"]);
  // Posts can have arrived before Fedis knew of it.
  await pass(1250);
  expect(mine).toHaveBeenCalledTimes(1);
  published.mockClear();
  for (const id of ["1", "2"])
    newest().say("update", status(id), ["list", "7"]);
  await pass(1250);
  expect(mine).toHaveBeenCalledTimes(2);
  expect(published).not.toHaveBeenCalled();
  newest().say("update", status("3"));
  newest().say("update", status("4"), ["list", "8"]);
  await pass(1250);
  expect(mine).toHaveBeenCalledTimes(2);
  expect(published).toHaveBeenCalledTimes(1);

  leave.abort();
  expect(newest().said).toEqual(["subscribe 7", "unsubscribe 7"]);
  // Whoever has left this page before the answer hears nothing.
  live.hear("8", signal);
  expect(newest().said).toHaveLength(2);
});

test("a list is subscribed again only after it was read again", async () => {
  const { live } = await start();
  let exists = true;
  const { signal } = end;
  const refresh = vi.fn(() => {
    if (exists) live.hear("7", signal);
    return Promise.resolve();
  });
  live.follow({ refresh, list: "7" }, signal);
  live.hear("7", signal);
  newest().onopen!();
  await pass(10_000);
  newest().onclose!();
  await pass(1000);
  expect(sockets).toHaveLength(2);
  expect(newest().said).toEqual([]);
  newest().onopen!();
  await settle();
  expect(refresh).toHaveBeenLastCalledWith(true);
  expect(newest().said).toEqual(["subscribe 7"]);
  // Fedis would end each new connection because of a list that is gone.
  exists = false;
  await pass(10_000);
  newest().onclose!();
  await pass(1000);
  newest().onopen!();
  await pass(1250);
  expect(sockets).toHaveLength(3);
  expect(newest().said).toEqual([]);
});
