import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { answer } from "../api/alerts.ts";
import { Connection } from "../api/connection.svelte.ts";
import type { Live } from "../api/live.svelte.ts";
import {
  type Call,
  empty,
  held,
  json,
  person,
  related,
  serve,
  status,
} from "../api/testing.ts";
import { Feed } from "./feed.svelte.ts";
import { Inbox } from "./inbox.svelte.ts";

interface Event {
  id: number;
  key: string;
  post?: number;
}
/** The alerts on the server, latest first */
let events: Event[] = [];
let marker = { id: 0, version: 0 };
let calls: Call[] = [];
/** Answers that replace those of the server below */
let instead: (call: Call) => Response | Promise<Response> | undefined;
const recount = vi.fn();
const LIMIT = 20;

beforeEach(() => {
  events = [];
  marker = { id: 0, version: 0 };
  instead = () => undefined;
  recount.mockClear();
  calls = serve((call) => instead(call) ?? respond(call));
});
afterEach(() => vi.unstubAllGlobals());

const single = (id: number, post?: number): Event => ({
  id,
  key: `ungrouped-${id}`,
  ...(post !== undefined && { post }),
});
const liked = (id: number, post = 7): Event => ({
  id,
  key: `favourite-${post}-1`,
  post,
});

/** Answer like `fedis.grouped_notifications`. */
function respond({ method, path, body }: Call): Response {
  const { pathname, searchParams: query } = new URL(path, "https://fedis.test");
  if (pathname === "/api/v1/markers") {
    if (method === "POST") {
      const next = body!["notifications"] as {
        last_read_id: string;
        version: number;
      };
      if (next.version !== marker.version) return empty(409);
      marker = { id: Number(next.last_read_id), version: marker.version + 1 };
    }
    return json(
      marker.version
        ? {
            notifications: {
              last_read_id: String(marker.id),
              version: marker.version,
            },
          }
        : {},
    );
  }
  const alone = /^\/api\/v1\/notifications\/(\d+)$/.exec(pathname);
  if (alone) {
    const one = events.find(({ id }) => id === Number(alone[1]));
    if (!one) return empty(404);
    return json({
      type: one.key.startsWith("favourite") ? "favourite" : "mention",
      ...(one.post !== undefined && { status: status(String(one.post)) }),
    });
  }
  const dismissed = /^\/api\/v2\/notifications\/(.+)\/dismiss$/.exec(pathname);
  if (dismissed) {
    const rest = events.filter(({ key }) => key !== dismissed[1]);
    if (rest.length === events.length) return empty(404);
    events = rest;
    return json({});
  }
  if (pathname === "/api/v2/notifications/clear") {
    events = [];
    return json({});
  }
  const below = Number(query.get("max_id") ?? Infinity);
  const above = Number(query.get("min_id") ?? 0);
  const eligible = events.filter(({ id }) => id < below);
  const found = eligible.filter(({ id }) => id > above);
  const keys = [...new Set(found.map(({ key }) => key))];
  const page = query.has("min_id") ? keys.slice(-LIMIT) : keys.slice(0, LIMIT);
  const groups = page.map((key) => eligible.filter((one) => one.key === key));
  const lowest = Math.min(...groups.map((group) => group[0]!.id));
  const last =
    page.length === LIMIT
      ? lowest
      : Math.min(
          ...groups
            .flat()
            .filter(({ id }) => id > above)
            .map(({ id }) => id),
        );
  const link = (cursor: string, id: number, rel: string) =>
    `<https://fedis.test/api/v2/notifications?limit=20&${cursor}=${id}>; rel="${rel}"`;
  return json(
    {
      accounts: [person("7"), person("8"), person("9")],
      statuses: [
        ...new Set(groups.flatMap((group) => group[0]!.post ?? [])),
      ].map((id) => status(String(id))),
      notification_groups: groups.map((group) => ({
        group_key: group[0]!.key,
        type:
          group[0]!.key.split("-")[0] === "favourite" ? "favourite" : "mention",
        notifications_count: group.length,
        most_recent_notification_id: String(group[0]!.id),
        latest_page_notification_at: "2026-12-25T12:00:00Z",
        sample_account_ids: ["9", "9", "8", "7"],
        ...(group[0]!.post !== undefined && {
          status_id: String(group[0]!.post),
        }),
      })),
    },
    200,
    groups.length
      ? {
          Link: `${link("max_id", last, "next")}, ${link("min_id", groups[0]![0]!.id, "prev")}`,
        }
      : {},
  );
}

function open(mentions = false) {
  const api = new Connection();
  const leave = new AbortController();
  const refresh: (() => Promise<unknown>)[] = [];
  const live = {
    recount,
    follow: (page: { refresh: () => Promise<unknown> }) =>
      refresh.push(page.refresh),
  } as unknown as Live;
  const inbox = new Inbox(api, live, leave.signal, mentions);
  const feed = new Feed(api, inbox.first, leave.signal, undefined, inbox);
  const look = () => refresh[0]!();
  return { api, inbox, feed, leave, look };
}

const settled = () => new Promise((done) => setTimeout(done));
const paths = (method: string, part: string) =>
  calls.filter((call) => call.method === method && call.path.includes(part));

test("a group that continues on the next page appears once", async () => {
  // Likes of one post surround 30 mentions.
  events = [
    liked(100),
    ...Array.from({ length: 30 }, (_, n) => single(99 - n)),
    liked(60),
    liked(50),
  ];
  const { api, feed, inbox } = open();
  await feed.older();
  expect(feed.ids).toHaveLength(20);
  // It names two people, and nobody twice.
  expect(inbox.get("100")).toMatchObject({ count: 3, people: ["9", "8"] });
  expect(api.store.account("9")).toBeDefined();
  await feed.older();
  await feed.older();
  expect(feed.below.reached).toBe(true);
  expect(feed.ids).toEqual([
    "100",
    ...events.slice(1, 31).map((e) => `${e.id}`),
  ]);
});

test("an entry goes at once with the person it names", async () => {
  events = [single(3, 7), single(2), liked(1, 8)];
  const { api, feed, inbox } = open();
  await feed.older();
  expect(feed.ids).toEqual(["3", "2", "1"]);
  api.store.keepRelationship(related("5", { blocking: true }), 1000);
  expect(feed.ids).toEqual(["3", "2", "1"]);
  // All of these name persons 9 and 8.
  api.store.keepRelationship(related("8", { blocking: true }), 1000);
  expect(feed.ids).toEqual([]);
  expect(inbox.get("2")).toBeUndefined();
});

test("a group that grows waits and then replaces its old entry", async () => {
  events = [single(20), liked(10)];
  const { feed, inbox } = open();
  await feed.older();
  events = [liked(30), ...events];
  await feed.check();
  expect(feed.fresh).toEqual(["30"]);
  expect(feed.ids).toEqual(["20", "10"]);
  expect(inbox.get("10")!.count).toBe(1);
  // More of them still make one entry.
  events = [liked(31), ...events];
  await feed.check();
  expect(feed.fresh).toEqual(["31"]);
  await feed.refresh(() => feed.ids, false);
  expect(feed.ids).toEqual(["20", "10"]);
  await feed.restart();
  expect(feed.ids).toEqual(["31", "20"]);
  expect(inbox.get("31")!.count).toBe(3);
  // Somebody takes a like back.
  events = events.filter(({ id }) => id !== 30);
  await feed.refresh(() => feed.ids, false);
  expect(inbox.get("31")!.count).toBe(2);
});

test("an entry that waits can end before anybody has seen it", async () => {
  events = [single(1)];
  const { feed } = open();
  await feed.older();
  // A follow request, and somebody likes a post twice.
  events = [liked(4), liked(3), single(2), single(1)];
  await feed.check();
  expect(feed.fresh).toEqual(["4", "2"]);
  // The request is withdrawn and one of the likes taken back.
  events = [liked(3), single(1)];
  await feed.refresh(() => feed.ids, false);
  expect(feed.fresh).toEqual(["3"]);
  events = [single(1)];
  await feed.refresh(() => feed.ids, false);
  expect(feed.fresh).toEqual([]);
  expect(feed.ids).toEqual(["1"]);
  // The next event tells as well, before the minute is over.
  events = [single(5), single(1)];
  await feed.check();
  events = [single(6), single(1)];
  await feed.check();
  expect(feed.fresh).toEqual(["6"]);
});

test("an entry goes with its post", async () => {
  events = [single(3, 8), liked(2), single(1)];
  const { api, feed } = open();
  await feed.older();
  expect(feed.ids).toEqual(["3", "2", "1"]);
  api.store.removePost("8");
  expect(feed.ids).toEqual(["2", "1"]);
});

test("everything later than the marker is new until the list begins again", async () => {
  events = [single(30), single(20), single(10)];
  marker = { id: 10, version: 4 };
  const { feed, inbox, look } = open();
  await feed.older();
  expect(feed.ids.map(inbox.fresh)).toEqual([true, true, false]);
  // Nothing was on screen yet.
  inbox.renew();
  expect(feed.ids.map(inbox.fresh)).toEqual([true, true, false]);
  inbox.see(["30", "20"]);
  await vi.waitFor(() => expect(marker).toEqual({ id: 30, version: 5 }));
  await look();
  expect(inbox.fresh("20")).toBe(true);
  inbox.renew();
  expect(inbox.fresh("30")).toBe(false);
  expect(inbox.fresh("31")).toBe(true);
  // Nothing on screen makes read entries new again.
  inbox.renew();
  expect(inbox.fresh("30")).toBe(false);
});

test("a page that waits for the marker keeps its entries", async () => {
  events = [single(1, 8)];
  const { reply, release } = held();
  instead = ({ path }) => (path.includes("markers") ? reply : undefined);
  const { feed, inbox } = open();
  const loaded = feed.older();
  await settled();
  // The store tidies up in the meantime. No list has this page yet.
  expect(inbox.keep([])).toEqual({ posts: ["8"], people: ["9", "8"] });
  release(json({}));
  await loaded;
  expect(feed.ids).toEqual(["1"]);
  expect(inbox.keep([])).toEqual({ posts: [], people: [] });
});

test("the list does not wait for a marker that is out of reach", async () => {
  events = [single(1)];
  instead = ({ path }) => (path.includes("markers") ? empty(403) : undefined);
  const { feed, inbox } = open();
  await feed.older();
  expect(feed.ids).toEqual(["1"]);
  expect(inbox.fresh("1")).toBe(false);
  // Only something later is a reason to try again before the next look.
  inbox.see(["1"]);
  await settled();
  const asked = paths("GET", "markers").length;
  inbox.see(["1"]);
  await settled();
  expect(paths("GET", "markers")).toHaveLength(asked);
});

test("the marker follows the latest entry on screen", async () => {
  events = [single(120), single(99), single(9)];
  const { inbox, feed } = open();
  await feed.older();
  expect(paths("POST", "markers")).toHaveLength(0);
  inbox.see(["9", "120", "99"]);
  inbox.see([]);
  inbox.see(["99"]);
  await vi.waitFor(() => expect(recount).toHaveBeenCalledOnce());
  await settled();
  expect(paths("POST", "markers").map(({ body }) => body)).toEqual([
    { notifications: { last_read_id: "120", version: 0 } },
  ]);
});

test("another tab never moves the marker back", async () => {
  events = [single(50), single(40)];
  const { inbox, feed } = open();
  await feed.older();
  // The other tab has seen more, and this one does not know yet.
  marker = { id: 60, version: 3 };
  inbox.see(["50"]);
  await vi.waitFor(() => expect(paths("GET", "markers")).toHaveLength(2));
  await settled();
  expect(marker).toEqual({ id: 60, version: 3 });
  expect(recount).not.toHaveBeenCalled();
  // It has seen less. This tab goes on from there.
  marker = { id: 60, version: 4 };
  inbox.see(["70"]);
  await vi.waitFor(() => expect(marker).toEqual({ id: 70, version: 5 }));
});

test("what appears during a request follows after it", async () => {
  const { inbox } = open();
  await inbox.save();
  const { reply, release } = held();
  let first = true;
  instead = ({ method, path }) => {
    if (method !== "POST" || !path.includes("markers") || !first) return;
    first = false;
    return reply;
  };
  inbox.see(["5"]);
  await vi.waitFor(() => expect(paths("POST", "markers")).toHaveLength(1));
  inbox.see(["6"]);
  inbox.see(["7"]);
  await settled();
  expect(paths("POST", "markers")).toHaveLength(1);
  marker = { id: 5, version: 1 };
  release(json({ notifications: { last_read_id: "5", version: 1 } }));
  await vi.waitFor(() => expect(marker).toEqual({ id: 7, version: 2 }));
  await settled();
  expect(paths("POST", "markers")).toHaveLength(2);
  expect(recount).toHaveBeenCalledTimes(2);
});

test("a marker that did not arrive is sent with the next look", async () => {
  const { inbox, look } = open();
  await inbox.save();
  instead = ({ method }) => (method === "POST" ? empty(503) : undefined);
  inbox.see(["5"]);
  await vi.waitFor(() => expect(paths("POST", "markers")).toHaveLength(1));
  await settled();
  instead = () => undefined;
  await look();
  expect(marker.id).toBe(5);
  await look();
  expect(paths("POST", "markers")).toHaveLength(2);
});

test("a marker that Fedis refuses does not repeat for ever", async () => {
  const { inbox } = open();
  await inbox.save();
  instead = ({ method }) => (method === "POST" ? empty(422) : undefined);
  inbox.see(["5"]);
  await settled();
  await inbox.save();
  const sent = paths("POST", "markers").length;
  await settled();
  expect(paths("POST", "markers")).toHaveLength(sent);
  expect(sent).toBeLessThan(12);
});

test("nothing is sent once the page is left", async () => {
  const { inbox, leave } = open();
  await inbox.save();
  leave.abort();
  inbox.see(["5"]);
  await settled();
  expect(paths("POST", "markers")).toHaveLength(0);
});

test("a dismissed entry goes at once and with everything older", async () => {
  events = [single(3), liked(2), liked(1)];
  const { feed, inbox } = open();
  await feed.older();
  const { reply, release } = held();
  instead = ({ path }) => (path.includes("dismiss") ? reply : undefined);
  const done = inbox.dismiss(inbox.get("2")!);
  expect(feed.ids).toEqual(["3"]);
  // This answer was under way before Fedis removed the group.
  await feed.refresh(() => feed.ids, false);
  expect(feed.ids).toEqual(["3"]);
  events = [single(3)];
  release(json({}));
  await done;
  expect(paths("POST", "dismiss")[0]!.path).toBe(
    "/api/v2/notifications/favourite-7-1/dismiss",
  );
  expect(recount).toHaveBeenCalledOnce();
  expect(feed.ids).toEqual(["3"]);
  // Another like begins the group again.
  events = [liked(4), single(3)];
  await feed.check();
  expect(feed.fresh).toEqual(["4"]);
});

test("an entry returns if it could not be dismissed", async () => {
  events = [single(2), single(1)];
  const { feed, inbox } = open();
  await feed.older();
  instead = ({ path }) => (path.includes("dismiss") ? empty(500) : undefined);
  await expect(inbox.dismiss(inbox.get("2")!)).rejects.toThrow("unreachable");
  expect(feed.ids).toEqual(["2", "1"]);
  // Another tab was faster.
  instead = ({ path }) => (path.includes("dismiss") ? empty(404) : undefined);
  await inbox.dismiss(inbox.get("2")!);
  expect(feed.ids).toEqual(["1"]);
});

test("clearing empties the inbox, but not what comes later", async () => {
  events = [single(2), single(1)];
  const { feed, inbox } = open();
  await feed.older();
  instead = ({ path }) => (path.endsWith("/clear") ? empty(500) : undefined);
  await expect(inbox.clear()).rejects.toThrow("unreachable");
  expect(feed.ids).toEqual(["2", "1"]);
  instead = () => undefined;
  await inbox.clear();
  expect(feed.ids).toEqual([]);
  events = [single(3)];
  await feed.restart(true);
  expect(feed.ids).toEqual(["3"]);
});

test("the inbox forgets entries that left the list", async () => {
  events = Array.from({ length: 30 }, (_, n) => single(30 - n, 100 + n));
  const { feed, inbox } = open();
  await feed.older();
  const needs = inbox.keep(["30", "29", "404"]);
  expect(needs).toEqual({
    posts: ["100", "101"],
    people: ["9", "8", "9", "8"],
  });
  expect(inbox.get("28")).toBeUndefined();
});

test("mentions are a list of their own", async () => {
  const { feed } = open(true);
  await feed.older();
  expect(calls.map(({ path }) => path)).toContain(
    "/api/v2/notifications?limit=20&types[]=mention",
  );
});

test("an answer belongs to the request on screen", async () => {
  const { api } = open();
  const entry = { id: "12", people: ["2"] };
  let there = true;
  instead = ({ path }) => {
    if (path.startsWith("/api/v1/notifications/")) {
      return there ? json({}) : empty(404);
    }
    if (!path.startsWith("/api/v1/follow_requests/")) return undefined;
    return json({ id: "2", requested_by_id: "3", followed_by: true });
  };
  await answer(api, entry.people[0]!, "authorize", entry);
  expect(calls.map(({ method, path }) => `${method} ${path}`)).toEqual([
    "GET /api/v1/follow_requests/2",
    "GET /api/v1/notifications/12",
    "POST /api/v1/follow_requests/2/authorize?request_id=3",
  ]);
  expect(api.store.relationship("2")?.followed_by).toBe(true);
  // Somebody withdrew the request and has asked again since.
  there = false;
  await expect(answer(api, entry.people[0]!, "reject", entry)).rejects.toThrow(
    "missing",
  );
  expect(paths("POST", "reject")).toHaveLength(0);
});

test("an approval whose answer was lost counts when it is repeated", async () => {
  const { api } = open();
  const entry = { id: "12", people: ["2"] };
  let followed = true;
  let relations = 200;
  let request = 404;
  instead = ({ path }) => {
    if (path.startsWith("/api/v1/follow_requests/")) return empty(request);
    if (!path.startsWith("/api/v1/accounts/relationships")) return undefined;
    return relations === 200
      ? json([{ id: "2", followed_by: followed }])
      : empty(relations);
  };
  await answer(api, entry.people[0]!, "authorize", entry);
  await expect(answer(api, entry.people[0]!, "reject", entry)).rejects.toThrow(
    "missing",
  );
  request = 403;
  await expect(
    answer(api, entry.people[0]!, "authorize", entry),
  ).rejects.toThrow("denied");
  request = 404;
  relations = 403;
  await expect(
    answer(api, entry.people[0]!, "authorize", entry),
  ).rejects.toThrow("missing");
  relations = 200;
  followed = false;
  await expect(
    answer(api, entry.people[0]!, "authorize", entry),
  ).rejects.toThrow("missing");
});

test("an alert finds its entry, even if others have joined the group", async () => {
  events = [liked(9, 8), liked(6), single(5, 3), liked(4), liked(2, 8)];
  const { inbox, feed } = open();
  await feed.older();
  const asked = () =>
    calls.filter(({ path }) => path.startsWith("/api/v1/notifications/"));
  expect(feed.ids).toEqual(["9", "6", "5"]);
  expect(await inbox.find("5")).toBe("5");
  expect(asked()).toHaveLength(0);
  expect(await inbox.find("4")).toBe("6");
  expect(await inbox.find("2")).toBe("9");
  // Withdrawn, dismissed or for another profile
  await expect(inbox.find("3")).rejects.toThrow("missing");
  // Further down, so nobody is led to another entry
  events.push(single(1, 7));
  expect(await inbox.find("1")).toBeUndefined();
});
