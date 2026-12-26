import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import { policy, setRule } from "../api/requests.ts";
import {
  type Call,
  empty,
  json,
  lost,
  person,
  related,
  serve,
  status,
} from "../api/testing.ts";
import { Feed } from "./feed.svelte.ts";
import { Requests } from "./requests.svelte.ts";

/** Who waits on the server, latest first, with the post of the same number */
let waiting: number[] = [];
let calls: Call[] = [];
let instead: (call: Call) => Response | Promise<Response> | undefined;
let end: AbortController;

beforeEach(() => {
  waiting = [];
  end = new AbortController();
  instead = () => undefined;
  calls = serve((call) => instead(call) ?? respond(call));
});
afterEach(() => {
  end.abort();
  vi.unstubAllGlobals();
});

const PATH = "/api/v1/notifications/requests";

function respond({ method, path }: Call): Response {
  const url = new URL(path, "https://fedis.test");
  if (method === "POST") {
    const [, id] = /requests\/(\d+)\/(accept|dismiss)$/.exec(url.pathname)!;
    if (!waiting.includes(Number(id))) return empty(404);
    waiting = waiting.filter((one) => one !== Number(id));
    return json({});
  }
  const limit = Number(url.searchParams.get("limit"));
  const below = Number(url.searchParams.get("max_id") ?? Infinity);
  const above = Number(url.searchParams.get("min_id") ?? 0);
  const found = waiting.filter((id) => id < below && id > above);
  const page = above ? found.slice(-limit) : found.slice(0, limit);
  const link = (cursor: string, id: number, rel: string) =>
    `<https://fedis.test${PATH}?limit=${limit}&${cursor}=${id}>; rel="${rel}"`;
  return json(
    page.map((id) => ({
      id: String(id),
      created_at: "2026-12-26T10:00:00Z",
      updated_at: "2026-12-26T10:00:00Z",
      notifications_count: "2",
      account: person(String(1000 + id)),
      last_status: id % 10 ? status(String(id)) : null,
    })),
    200,
    page.length
      ? {
          Link: `${link("max_id", page.at(-1)!, "next")}, ${link("min_id", page[0]!, "prev")}`,
        }
      : {},
  );
}

function open(limit?: number) {
  const api = new Connection();
  const requests = new Requests(api, limit);
  const feed = new Feed(api, requests.first, end.signal, undefined, requests);
  return { api, requests, feed };
}

test("a request brings the person and the latest post along", async () => {
  waiting = [42, 40];
  const { api, requests, feed } = open();
  await feed.older();
  expect(feed.ids).toEqual(["42", "40"]);
  expect(requests.get("42")).toEqual({
    id: "42",
    person: "1042",
    count: 2,
    post: "42",
  });
  // That post is gone, but others can still wait.
  expect(requests.get("40")!.post).toBeUndefined();
  expect(api.store.account("1040")).toBeDefined();
  expect(api.store.post("42")).toBeDefined();
});

test("a long list reads on", async () => {
  waiting = Array.from({ length: 90 }, (_, n) => 90 - n);
  const { feed } = open();
  await feed.older();
  expect(feed.ids).toHaveLength(40);
  await feed.older();
  await feed.older();
  await feed.older();
  expect(feed.ids.map(Number)).toEqual(waiting);
  expect(feed.below.reached).toBe(true);
});

test("a decision takes the request away once Fedis has confirmed it", async () => {
  waiting = [3, 2, 1];
  const { requests, feed } = open();
  await feed.older();
  instead = ({ method }) => (method === "POST" ? lost() : undefined);
  await expect(
    requests.decide(requests.get("2")!, "accept"),
  ).rejects.toMatchObject({ kind: "unreachable" });
  instead = ({ method }) => (method === "POST" ? empty(403) : undefined);
  await expect(
    requests.decide(requests.get("2")!, "dismiss"),
  ).rejects.toMatchObject({ kind: "denied" });
  expect(feed.ids).toEqual(["3", "2", "1"]);

  instead = () => undefined;
  expect(await requests.decide(requests.get("2")!, "accept")).toBe(true);
  expect(calls.at(-1)).toMatchObject({
    method: "POST",
    path: `${PATH}/2/accept`,
  });
  expect(feed.ids).toEqual(["3", "1"]);
  // A colleague was faster, or the answer to the first try got lost.
  waiting = [3];
  expect(await requests.decide(requests.get("1")!, "dismiss")).toBe(false);
  expect(feed.ids).toEqual(["3"]);
});

test("a decided request does not return with a late answer", async () => {
  waiting = [2, 1];
  const { requests, feed } = open();
  await feed.older();
  await requests.decide(requests.get("2")!, "dismiss");
  waiting = [2, 1];
  await feed.refresh(() => feed.ids, true);
  expect(feed.ids).toEqual(["1"]);
  // The next one of the same person is another request.
  waiting = [5, 1];
  await feed.refresh(() => feed.ids, true);
  expect(feed.fresh.concat(feed.ids)).toEqual(["5", "1"]);
});

test("what a colleague has decided leaves with the next look", async () => {
  waiting = [3, 2, 1];
  const { feed } = open();
  await feed.older();
  waiting = [4, 3, 1];
  await feed.refresh(() => feed.ids, false);
  expect(feed.ids).toEqual(["3", "1"]);
  expect(feed.fresh).toEqual(["4"]);
  // It was withdrawn before somebody looked at it.
  waiting = [3, 1];
  await feed.check();
  expect(feed.fresh).toEqual([]);
});

test("a blocked person waits no longer", async () => {
  waiting = [2, 1];
  const { api, feed } = open();
  await feed.older();
  api.store.settle(related("1002", { blocking: true }));
  expect(feed.ids).toEqual(["1"]);
});

test("the list keeps only what it shows", async () => {
  waiting = [2, 1];
  const { requests } = open(4);
  const { ids } = await requests.first(new Connection(), {});
  expect(calls[0]!.path).toBe(`${PATH}?limit=4`);
  // A list that does not know this page yet must not lose it.
  expect(requests.keep([])).toEqual({
    posts: ["2", "1"],
    people: ["1002", "1001"],
  });
  waiting = [3];
  await requests.first(new Connection(), {});
  expect(requests.keep(ids.slice(1)).people!.sort()).toEqual(["1001", "1003"]);
  expect(requests.get("2")).toBeUndefined();
});

test("one rule changes at a time", async () => {
  instead = ({ method }) =>
    json({ for_bots: method === "PATCH" ? "drop" : "accept" });
  const api = new Connection();
  expect(await policy(api)).toEqual({ for_bots: "accept" });
  expect(await setRule(api, "for_bots", "drop")).toEqual({ for_bots: "drop" });
  expect(calls.at(-1)).toMatchObject({
    method: "PATCH",
    path: "/api/v2/notifications/policy",
    body: { for_bots: "drop" },
  });
});
