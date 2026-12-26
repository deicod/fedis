import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import { home } from "../api/reading.ts";
import {
  type Call,
  empty,
  held,
  json,
  opened,
  person,
  serve,
  status,
} from "../api/testing.ts";
import type { Position } from "../shell/memory.ts";
import { Feed } from "./feed.svelte.ts";

const HOME = "/api/v1/timelines/home";
/** The server's posts, newest first */
let posts: number[] = [];
let edits: Record<number, string> = {};
let calls: Call[] = [];

beforeEach(() => {
  posts = numbers(1000, 1);
  edits = {};
  calls = serve((call) => answer(call));
  return () => vi.useRealTimers();
});
afterEach(() => vi.unstubAllGlobals());

/** All numbers from the first down to the last */
const numbers = (from: number, to: number) =>
  Array.from({ length: from - to + 1 }, (_, n) => from - n);
const ids = (from: number, to: number) => numbers(from, to).map(String);

/** Answer like `page` in src/pagination.rs. */
function answer({ path }: { path: string }, code = 200): Response {
  const query = new URL(path, "https://fedis.test").searchParams;
  const below = Number(query.get("max_id") ?? Infinity);
  const above = Number(query.get("min_id") ?? 0);
  const found = posts.filter((id) => id < below && id > above);
  const page = query.has("min_id") ? found.slice(-20) : found.slice(0, 20);
  const link = (key: string, id: number, rel: string) =>
    `<https://fedis.test${HOME}?limit=20&${key}=${id}>; rel="${rel}"`;
  return json(
    page.map((id) => {
      const content = edits[id];
      return status(String(id), content ? { content } : {});
    }),
    code,
    page.length
      ? {
          Link: `${link("max_id", page.at(-1)!, "next")}, ${link("min_id", page[0]!, "prev")}`,
        }
      : {},
  );
}

function open(position?: Position) {
  const api = new Connection();
  const leave = new AbortController();
  const feed = new Feed(api, home, leave.signal, position);
  return { api, feed, leave };
}

async function down(feed: Feed, pages: number) {
  for (let n = 0; n < pages; n++) await feed.older();
}

const settled = () => new Promise((done) => setTimeout(done));

/** What the history remembers about a post on screen */
const left = (feed: Feed, id: string): Position => ({
  reader: undefined,
  seen: [[id, 100]],
  ...feed.find(id)!,
});

test.each([
  ["the first", true],
  ["the second", false],
])(
  "two looks for newer posts lose nothing if %s ends before",
  async (_, inOrder) => {
    const { feed } = open();
    await feed.older();
    posts = numbers(1001, 1);
    const [one, two] = [held(), held()];
    let slow = true;
    serve((call) => {
      if (slow && call.path.includes("min_id=1001")) return one.reply;
      if (slow && call.path.includes("min_id=1002")) return two.reply;
      return answer(call);
    });
    const first = feed.check();
    await settled();
    // The first look has its last answer. It has not arrived when a post does.
    posts = numbers(1002, 1);
    const second = feed.check();
    await settled();
    slow = false;
    for (const { release } of inOrder ? [one, two] : [two, one]) {
      release(json([]));
      await settled();
    }
    await Promise.all([first, second]);
    expect(feed.fresh).toEqual(["1002", "1001"]);
  },
);

test("after a gap the posts that wait are read again", async () => {
  const { feed } = open();
  await feed.older();
  posts = numbers(1002, 1);
  await feed.check();
  expect(feed.fresh).toEqual(["1002", "1001"]);
  // One of them is hidden by now.
  posts = [1002, ...numbers(1000, 1)];
  await feed.refresh(() => ids(1000, 995), true);
  expect(feed.fresh).toEqual(["1002"]);
});

test("pages follow each other until an empty one", async () => {
  posts = numbers(45, 1);
  const { feed } = open();
  await Promise.all([feed.older(), feed.older()]);
  expect(feed.ids).toEqual(ids(45, 26));
  await down(feed, 2);
  expect(feed.ids).toEqual(ids(45, 1));
  // A short page does not have to be the last one.
  expect(feed.below.reached).toBe(false);
  await down(feed, 3);
  expect(feed.below.reached).toBe(true);
  expect(calls).toHaveLength(4);
  await feed.newer();
  expect(calls).toHaveLength(4);
});

test("empty pages with links lead on to older posts", async () => {
  /** Each search passes 60 replies. Only then it links to the next. */
  const replies = (last: number) => {
    calls = serve(({ path }) => {
      const below = Number(
        new URL(path, "https://fedis.test").searchParams.get("max_id") ?? 1000,
      );
      if (below <= last) return answer({ path });
      const link = `<https://fedis.test${HOME}?`;
      return json([], 200, {
        Link: `${link}max_id=${below - 60}>; rel="next", ${link}min_id=${below - 60}>; rel="prev"`,
      });
    });
  };
  posts = numbers(25, 1);
  replies(1000 - 4 * 60);
  const { feed } = open();
  await down(feed, 4);
  expect(feed.ids).toEqual([]);
  expect(feed.complete).toBe(true);
  expect(feed.below.waits).toBe(true);
  await down(feed, 1);
  expect(feed.ids).toEqual(ids(25, 6));
  expect(feed.complete).toBe(true);
  await feed.newer();
  expect(calls).toHaveLength(5);
  await down(feed, 2);
  expect(feed.ids).toEqual(ids(25, 1));
  expect(feed.below.reached).toBe(true);

  // Nobody waits for the whole history of somebody who only replies.
  replies(0);
  const endless = open().feed;
  await down(endless, 10);
  expect(endless.below.reached).toBe(true);
  expect(calls).toHaveLength(6);
});

test("the far end leaves the list and comes back", async () => {
  const { feed } = open();
  await down(feed, 22);
  expect(feed.ids).toEqual(ids(960, 561));
  expect(feed.complete).toBe(false);
  await feed.newer();
  expect(feed.ids).toEqual(ids(980, 581));
  await feed.newer();
  expect(feed.ids).toEqual(ids(1000, 601));
  expect(feed.complete).toBe(true);
  await feed.older();
  expect(feed.ids).toEqual(ids(980, 581));
});

test("5,000 posts pass through without piling up", async () => {
  vi.useFakeTimers();
  posts = numbers(5000, 1);
  const { api, feed, leave } = open();
  const all = ids(5000, 1);
  const held = () => all.filter((id) => api.store.post(id));
  let most = 0;
  const pass = async (load: () => Promise<void>) => {
    await load();
    vi.runAllTimers();
    most = Math.max(most, held().length);
  };
  while (!feed.below.reached) await pass(feed.older);
  expect(held()).toEqual(ids(400, 1));
  // Both are gone from the store by now.
  posts = posts.filter((id) => id !== 4990);
  edits[4991] = "Edited";
  while (!feed.complete) await pass(feed.newer);
  expect(most).toBe(400);
  expect(calls).toHaveLength(251 + 230);

  const { api: other, feed: anew } = open();
  await down(anew, 15);
  expect(feed.ids.slice(0, 300)).toEqual(anew.ids);
  for (const id of anew.ids) {
    expect(api.store.post(id)).toEqual(other.store.post(id));
  }
  expect(api.store.post("4991")?.content).toBe("Edited");

  const position = left(feed, "4991");
  leave.abort();
  vi.runAllTimers();
  expect(held()).toEqual([]);
  expect(api.store.account("1")).toBeUndefined();
  const { signal } = new AbortController();
  const next = new Feed(api, home, signal, position);
  await pass(next.older);
  // The deleted post was on this page.
  expect(next.ids).toEqual(anew.ids.slice(0, 19));
  expect(api.store.post("4991")?.content).toBe("Edited");
});

test("newer posts stay while they wait", async () => {
  vi.useFakeTimers();
  const { feed } = open();
  await feed.older();
  posts = numbers(1003, 1);
  await feed.check();
  vi.runAllTimers();
  expect(feed.fresh).toEqual(["1003", "1002", "1001"]);
  await feed.older();
  vi.runAllTimers();
  await feed.restart();
  expect(feed.ids).toEqual(ids(1003, 961));
});

test("newer posts wait until somebody asks", async () => {
  const { api, feed } = open();
  await feed.older();
  posts = numbers(1025, 1);
  await feed.check();
  expect(feed.ids).toEqual(ids(1000, 981));
  expect(feed.fresh).toEqual(ids(1025, 1001));
  expect(feed.uncounted).toBe(false);
  api.store.removePost("1010");
  expect(feed.fresh).toHaveLength(24);

  const before = calls.length;
  await feed.restart();
  expect(calls).toHaveLength(before);
  expect(feed.fresh).toEqual([]);
  expect(feed.ids).toEqual(ids(1025, 981).filter((id) => id !== "1010"));
  expect(feed.complete).toBe(true);
  await feed.older();
  expect(feed.ids.at(-1)).toBe("961");
});

test("many newer posts are not counted and start a new list", async () => {
  const { feed } = open();
  await down(feed, 2);
  posts = numbers(1100, 1);
  await feed.check();
  await feed.check();
  expect(feed.fresh).toHaveLength(60);
  expect(feed.uncounted).toBe(true);
  expect(calls).toHaveLength(5);
  await feed.restart();
  expect(feed.ids).toEqual(ids(1100, 1081));
  await feed.older();
  expect(feed.ids).toEqual(ids(1100, 1061));
});

test("posts that arrive one by one are counted", async () => {
  const { feed } = open();
  await down(feed, 2);
  for (let newest = 1001; newest <= 1007; newest++) {
    posts = numbers(newest, 1);
    await feed.check();
    expect(feed.fresh).toHaveLength(newest - 1000);
    expect(feed.uncounted).toBe(false);
  }
  await feed.restart();
  expect(feed.ids).toEqual(ids(1007, 961));
  expect(feed.complete).toBe(true);
  // One request looks for newer posts and another reads all seven again.
  const before = calls.length;
  await feed.refresh(() => ids(1007, 1001), false);
  expect(calls.length - before).toBe(2);
  await feed.restart(true);
  expect(feed.ids).toEqual(ids(1007, 988));
});

test("newer posts between empty pages are counted later", async () => {
  /** Fedis passes ten hidden posts at a time. */
  const { feed } = open();
  await feed.older();
  posts = numbers(1100, 1);
  calls = serve(({ path }) => {
    const above = Number(
      new URL(path, "https://fedis.test").searchParams.get("min_id"),
    );
    const link = `<https://fedis.test${HOME}?`;
    const next = above + 10;
    return json(next % 40 ? [] : [status(String(next))], 200, {
      Link: `${link}max_id=${next}>; rel="next", ${link}min_id=${next}>; rel="prev"`,
    });
  });
  await feed.check();
  expect(calls).toHaveLength(4);
  expect(feed.fresh).toEqual(["1040"]);
  expect(feed.uncounted).toBe(true);
  await feed.check();
  expect(feed.fresh).toEqual(["1080", "1040"]);
});

test("a list without its beginning starts again", async () => {
  const { feed } = open();
  await down(feed, 21);
  posts = numbers(1002, 1);
  await feed.check();
  expect(feed.fresh).toEqual(["1002", "1001"]);
  await feed.restart();
  expect(feed.ids).toEqual(ids(1002, 983));
  expect(feed.complete).toBe(true);
});

test.for(["1000", "981", "980", "941"])(
  "a page with post %s returns after a reload",
  async (id) => {
    const { feed } = open();
    await down(feed, 3);
    const position = structuredClone(left(feed, id));
    posts = numbers(1003, 1);
    const { feed: once } = open(position);
    await once.older();
    // Again, before any other page has arrived
    const { feed: next } = open(left(once, id));
    await next.older();
    expect(next.ids).toContain(id);
    // Whatever is new since then stays behind the control.
    await next.newer();
    await next.newer();
    expect(next.ids[0]).toBe("1000");
    expect(next.complete).toBe(true);
    await next.check();
    expect(next.fresh).toEqual(["1003", "1002", "1001"]);
  },
);

test.for([
  { all: 1000, id: "990" },
  { all: 15, id: "3" },
])("post $id returns although its page has no address", async ({ all, id }) => {
  posts = numbers(all, 1);
  const { feed } = open();
  await feed.older();
  const position = left(feed, id);
  expect(position.from).toBeUndefined();
  posts = numbers(all + 45, 1);
  const { feed: next } = open(position);
  await next.older();
  expect(next.ids).toContain(id);
  while (!next.complete) await next.newer();
  expect(next.ids[0]).toBe(String(all));
  await next.check();
  expect(next.fresh).toEqual(ids(all + 45, all + 1));
});

test("the search for a post ends", async () => {
  const { feed } = open();
  await feed.older();
  const position = left(feed, "990");
  posts = numbers(2000, 1);
  const { feed: next } = open(position);
  await next.older();
  expect(next.ids).toEqual(ids(2000, 1981));
  expect(next.complete).toBe(true);
  expect(calls).toHaveLength(12);
});

test("the newest post on offer disappears while the page is away", async () => {
  const { feed } = open();
  await down(feed, 3);
  const position = left(feed, "970");
  posts = numbers(1002, 1).filter((id) => id !== 1000);
  const { feed: next } = open(position);
  await next.older();
  await next.check();
  expect(next.fresh).toEqual(["1002", "1001"]);
  for (let n = 0; n < 3; n++) await next.newer();
  expect(next.complete).toBe(true);
  expect(next.ids[0]).toBe("999");
  expect(next.fresh).toEqual(["1002", "1001"]);
  expect(new Set(next.ids).size).toBe(next.ids.length);
});

test("a remembered page without posts gives way to the first", async () => {
  const { feed } = open();
  await down(feed, 2);
  const position = left(feed, "975");
  posts = numbers(1005, 990);
  const { feed: next } = open(position);
  await next.older();
  expect(next.ids).toEqual(ids(1005, 990));
  expect(next.complete).toBe(true);
});

test("a page in preparation is asked for again", async () => {
  vi.useFakeTimers();
  let code = 206;
  posts = [];
  calls = serve((call) => answer(call, code));
  const { feed } = open();
  const first = feed.older();
  await vi.advanceTimersByTimeAsync(900);
  expect(calls).toHaveLength(1);
  posts = numbers(3, 1);
  await vi.advanceTimersByTimeAsync(200);
  await first;
  // A partial page with posts is complete as far as it goes.
  expect(feed.ids).toEqual(["3", "2", "1"]);

  const last = feed.older();
  await vi.runAllTimersAsync();
  await last;
  expect(calls).toHaveLength(6);
  expect(feed.below.error).toMatchObject({ kind: "preparing" });
  expect(feed.below.reached).toBe(false);
  code = 200;
  feed.retry(feed.below);
  await vi.runAllTimersAsync();
  expect(feed.below).toMatchObject({ error: undefined, reached: true });
});

test("an empty list offers the first posts", async () => {
  posts = [];
  const { feed } = open();
  await feed.check();
  expect(calls).toEqual([]);
  await feed.older();
  expect(feed.below.reached).toBe(true);
  posts = [2, 1];
  await feed.check();
  expect(feed.ids).toEqual([]);
  expect(feed.fresh).toEqual(["2", "1"]);
  await feed.restart();
  expect(feed.ids).toEqual(["2", "1"]);
  await feed.older();
  expect(feed.below.reached).toBe(true);
});

test("a failure keeps the list and waits for the reader", async () => {
  const { feed } = open();
  await feed.older();
  calls = serve(() => empty(403));
  await down(feed, 2);
  expect(calls).toHaveLength(1);
  expect(feed.below.error).toMatchObject({ kind: "denied" });
  await expect(feed.restart(true)).rejects.toMatchObject({ kind: "denied" });
  expect(feed.ids).toEqual(ids(1000, 981));
  calls = serve((call) => answer(call));
  feed.retry(feed.below);
  await vi.waitFor(() => expect(feed.ids).toEqual(ids(1000, 961)));
});

test("leaving the page is no failure", async () => {
  const { feed, leave } = open();
  const loading = feed.older();
  leave.abort();
  await loading;
  expect(feed.below.error).toBeUndefined();
});

test("an answer that is no longer needed changes nothing", async () => {
  const { feed } = open();
  await feed.older();
  const late = feed.older();
  posts = numbers(1010, 1);
  await feed.restart(true);
  await late;
  expect(feed.ids).toEqual(ids(1010, 991));
  await feed.older();
  expect(feed.ids).toEqual(ids(1010, 971));
});

/** Look again while the first and the last of these are on screen. */
const look = (feed: Feed, from: number, to: number, gap = false) =>
  feed.refresh(() => ids(from, to), gap);

test("a look replaces only the pages on screen", async () => {
  const { api, feed } = open();
  await down(feed, 5);
  const { pages } = feed;
  calls.length = 0;
  await look(feed, 955, 945);
  // One for newer posts and one for the page with these posts
  expect(calls).toHaveLength(2);
  expect(feed.pages).toBe(pages);

  // Neither an event nor a link told of these.
  posts = posts.filter((id) => ![950, 941].includes(id));
  edits = { 948: "<p>Edited</p>" };
  await look(feed, 955, 945);
  expect(feed.ids).toEqual(ids(1000, 901).filter((id) => !/950|941/.test(id)));
  expect(api.store.post("948")?.content).toBe("<p>Edited</p>");
  await down(feed, 1);
  expect(feed.ids.at(-1)).toBe("881");
});

test("after a gap the other pages return through their neighbors", async () => {
  const { feed } = open();
  await down(feed, 6);
  posts = [...numbers(1005, 1001), ...posts].filter(
    (id) => ![1000, 990, 950, 930].includes(id),
  );
  await look(feed, 955, 945, true);
  expect(feed.ids).not.toContain("950");
  expect(feed.ids[0]).toBe("960");
  expect(feed.fresh).toEqual(ids(1005, 1001));
  while (!feed.complete) await feed.newer();
  await down(feed, 3);
  const all = posts.filter((id) => id <= 1000).map(String);
  expect(feed.ids).toEqual(all.slice(0, feed.ids.length));
  expect(feed.ids.length).toBeGreaterThan(80);
  expect(feed.fresh).toEqual(ids(1005, 1001));
});

test("newer posts keep waiting if the newest one is gone", async () => {
  const { feed } = open();
  await down(feed, 2);
  posts = [1002, 1001, ...numbers(998, 1)];
  await look(feed, 998, 990);
  expect(feed.ids[0]).toBe("998");
  expect(feed.complete).toBe(true);
  expect(feed.fresh).toEqual(["1002", "1001"]);
  posts = [1003, ...posts];
  await feed.check();
  expect(feed.fresh).toEqual(["1003", "1002", "1001"]);
  await feed.restart();
  expect(feed.ids.slice(0, 5)).toEqual(["1003", "1002", "1001", "998", "997"]);
});

test("a post that arrives late leaves no hole", async () => {
  posts = posts.filter((id) => ![975, 974, 973].includes(id));
  const { feed } = open();
  await down(feed, 4);
  posts = numbers(1000, 1);
  await look(feed, 978, 965);
  expect(feed.ids).toEqual(ids(1000, Number(feed.ids.at(-1))));
});

test("a look can empty a list and fill it again", async () => {
  posts = [3, 2, 1];
  const { feed } = open();
  await down(feed, 2);
  expect(feed.below.reached).toBe(true);
  posts = [];
  await look(feed, 3, 1);
  expect(feed.ids).toEqual([]);
  expect(feed.below.reached).toBe(true);
  posts = [4];
  await look(feed, 0, 1);
  expect(feed.fresh).toEqual(["4"]);
  await feed.restart();
  expect(feed.ids).toEqual(["4"]);
});

test("a list that is out of reach goes at once", async () => {
  const { feed } = open();
  await down(feed, 2);
  calls = serve(() => empty(404));
  await expect(look(feed, 1000, 990)).rejects.toMatchObject({
    kind: "missing",
  });
  expect(feed.ids).toEqual([]);
  expect(feed.below.error).toMatchObject({ kind: "missing" });
});

test("beginning again shows that a list is out of reach", async () => {
  const { feed } = open();
  await down(feed, 2);
  calls = serve(() => empty(503, { "Retry-After": "60" }));
  await expect(feed.restart(true)).rejects.toMatchObject({
    kind: "unreachable",
  });
  expect(feed.ids).not.toEqual([]);
  calls = serve(() => empty(404));
  await expect(feed.restart(true)).rejects.toMatchObject({ kind: "missing" });
  expect(feed.ids).toEqual([]);
  expect(feed.below.error).toMatchObject({ kind: "missing" });
});

test("a list that failed tries again after a gap", async () => {
  vi.useFakeTimers();
  calls = serve(() => empty(503, { "Retry-After": "60" }));
  const { feed } = open();
  await down(feed, 1);
  expect(feed.below.error).toBeDefined();
  calls = serve((call) => answer(call));
  await look(feed, 0, 1, true);
  await vi.advanceTimersByTimeAsync(0);
  expect(feed.ids[0]).toBe("1000");
});

test("a page of posts that arrives during a look has to wait", async () => {
  const { feed } = open();
  await down(feed, 2);
  calls = serve((call, index) => {
    const reply = answer(call);
    if (index === 0) posts = numbers(1020, 1);
    return reply;
  });
  await look(feed, 1000, 990);
  expect(feed.ids).toEqual(ids(1000, 961));
  expect(feed.fresh).toEqual(ids(1020, 1001));
});

test("a look accepts a list that has changed completely", async () => {
  const { feed } = open();
  await down(feed, 1);
  posts = numbers(900, 1);
  await look(feed, 1000, 990);
  expect(feed.ids).toEqual(ids(900, 861));
  expect(feed.complete).toBe(true);
  expect(feed.fresh).toEqual([]);
});

test.each([
  ["bottom", 950, 930],
  ["top", 660, 640],
])("late posts push out the %s", async (far, from, to) => {
  const late = numbers(from - 1, to + 1);
  posts = posts.filter((id) => !late.includes(id));
  const { feed } = open();
  await down(feed, 20);
  expect(feed.ids).toHaveLength(400);
  posts = numbers(1000, 1);
  await look(feed, from, to);
  expect(feed.ids.length).toBeLessThanOrEqual(400);
  const [first, last] = [feed.ids[0], feed.ids.at(-1)].map(Number);
  expect(feed.ids).toEqual(ids(first!, last!));
  expect(first === 1000).toBe(far === "bottom");
  await (far === "bottom" ? feed.older() : feed.newer());
  expect(feed.ids).toContain(String(far === "bottom" ? last! - 1 : first! + 1));
});

test("posts stay while the request after them is slow", async () => {
  // The clock comes first, because the store sets a timer after each answer.
  vi.useFakeTimers();
  const { feed } = open();
  await down(feed, 2);
  const slow = (last: number) =>
    serve(async (call, index) => {
      const reply = answer(call);
      if (index === last) await new Promise((done) => setTimeout(done, 5000));
      return reply;
    });
  posts = numbers(1001, 1);
  slow(1);
  const counted = feed.check();
  await vi.advanceTimersByTimeAsync(6000);
  await counted;
  expect(feed.fresh).toEqual(["1001"]);

  // Another post has taken the place of one that nobody has loaded before.
  posts = [...numbers(1001, 991), 990.5, ...numbers(990, 1)];
  slow(2);
  const looked = look(feed, 1000, 961);
  await vi.advanceTimersByTimeAsync(6000);
  await looked;
  expect(feed.ids).toContain("990.5");
});

test("a review reads single posts and keeps the list as it is", async () => {
  const { api, feed } = open();
  await down(feed, 2);
  expect(feed.ids).toEqual(ids(1000, 961));
  // The first two are off the list by now, and one of them is gone.
  posts = posts.filter((id) => id < 999);
  posts.unshift(1001);
  edits[998] = "Edited";
  calls = serve((call) => {
    const id = call.path.match(/\/statuses\/(\d+)$/)?.[1];
    if (!id) return answer(call);
    if (id === "999") return empty(404);
    const content = edits[Number(id)];
    return json(status(id, content ? { content } : {}));
  });
  await feed.review(["1000", "999", "998"]);
  expect(feed.ids).toEqual(["1000", ...ids(998, 961)]);
  expect(feed.fresh).toEqual(["1001"]);
  expect(api.store.post("998")!.content).toBe("Edited");
  const single = calls.filter(({ path }) => path.includes("/statuses/"));
  expect(single).toHaveLength(3);
});

test("an own boost is no news, but it arrives with the others", async () => {
  const { api, feed } = open();
  serve(({ path }) => (path === "/browser" ? opened("t1") : answer({ path })));
  await api.open("1");
  await down(feed, 2);
  const boost = (id: string, by: string) => {
    const reblog = status("500", { account: person("2") });
    return status(id, { account: person(by), reblog });
  };
  const extra: Record<string, ReturnType<typeof status>> = {
    "1001": boost("1001", "1"),
    "1002": boost("1002", "2"),
    "1003": status("1003"),
  };
  serve(async (call) => {
    const body = (await answer(call).json()) as { id: string }[];
    const { headers } = answer(call);
    return json(
      body.map((one) => extra[one.id] ?? one),
      200,
      { Link: headers.get("Link") ?? "" },
    );
  });
  posts.unshift(1001);
  await feed.check();
  expect(feed.fresh).toEqual([]);
  posts.unshift(1003, 1002);
  await feed.check();
  expect(feed.fresh).toEqual(["1003", "1002"]);
  await feed.restart();
  expect(feed.ids.slice(0, 4)).toEqual(["1003", "1002", "1001", "1000"]);
});
