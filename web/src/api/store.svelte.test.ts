import { flushSync } from "svelte";
import { afterEach, expect, test, vi } from "vitest";
import { Connection } from "./connection.svelte.ts";
import { Store, tick } from "./store.ts";
import { home } from "./reading.ts";
import type { Poll, Status } from "./entities.ts";
import { json, opened, person, related, serve, status } from "./testing.ts";
import { vote } from "./writing.ts";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const at = (hour: number) => `2026-12-23T${hour}:00:00.000Z`;

/** A store with a page whose needs the test can change */
function reading(...posts: string[]) {
  vi.useFakeTimers();
  const store = new Store();
  const page = { posts, people: [] as string[] };
  store.hold(() => page);
  /** Answer a request and give the store time to tidy up. */
  const load = (...statuses: Status[]) => {
    const asOf = store.begin();
    const kept = statuses.map((one) => store.keepPost(one, asOf));
    store.end(asOf);
    vi.runAllTimers();
    return kept;
  };
  const held = (...ids: string[]) => ids.filter((id) => store.post(id));
  return { store, page, load, held };
}

const quoting = (id: string, quoted_status: Status) =>
  status(id, { quote: { state: "accepted", quoted_status } });
const by = (id: string) => ({ account: person(id) });

test("an edit, a deletion and a profile change appear everywhere", async () => {
  serve(() => opened("t1"));
  const api = new Connection();
  api.store.keepPost(status("7"), tick());
  const seen: unknown[] = [];
  const stop = $effect.root(() => {
    $effect(() => {
      seen.push([
        api.session?.acting?.membership,
        api.store.post("7")?.content,
      ]);
    });
  });
  flushSync();
  api.store.keepPost(status("7", { content: "Edited" }), tick());
  flushSync();
  api.store.keepPost(status("8"), tick());
  flushSync();
  api.store.removePost("7");
  flushSync();
  await api.open("1");
  flushSync();
  stop();
  expect(seen).toEqual([
    [undefined, "<p>Post 7</p>"],
    [undefined, "Edited"],
    [undefined, undefined],
    ["1", undefined],
  ]);
});

test("a slow answer never undoes a later change", () => {
  const store = new Store();
  const [early, late] = [tick(), tick()];
  store.keepPost(status("7", { edited_at: at(12), content: "New" }), early);
  // The later request met a server state before the edit.
  store.keepPost(status("7", { edited_at: at(11), content: "Old" }), late);
  expect(store.post("7")?.content).toBe("New");
  store.keepPost(status("8", { favourites_count: 2 }), late);
  store.keepPost(status("8", { favourites_count: 1 }), early);
  expect(store.post("8")?.favourites_count).toBe(2);
  store.keepPost(status("8", { edited_at: at(12) }), early);
  expect(store.post("8")?.edited_at).toBe(at(12));

  store.removePost("7");
  expect(store.keepPost(status("7"), late)).toBe(false);
  const boost = status("9", { reblog: status("7") });
  expect(store.keepPost(boost, late)).toBe(false);
  expect(store.post("9")).toBeUndefined();
  // Access can return. A request sent after the removal knows better.
  expect(store.keepPost(boost, tick())).toBe(true);
  expect(store.post("9")?.reblog).toBe("7");
  expect(store.post("7")?.account).toBe("1");
});

test("a request keeps what its reader can decide", () => {
  const store = new Store();
  const quote = {
    ...{ state: "pending", quoted_status: status("5") },
    decisions: ["approve", "deny"],
  } satisfies Status["quote"];
  store.keepPost(status("6", { quote }), tick());
  expect(store.post("6")?.quote).toEqual({ ...quote, quoted_status: "5" });
  expect(store.post("5")?.content).toBe("<p>Post 5</p>");
  store.keepPost(
    status("6", { quote: { state: "rejected", quoted_status: null } }),
    tick(),
  );
  expect(store.post("6")?.quote).toEqual({
    ...{ state: "rejected", quoted_status: null },
  });
});

test("a quoted copy keeps the quote and card of the post", () => {
  const store = new Store();
  const card = { url: "https://peer.test/" } as never;
  const quote = { state: "accepted", quoted_status: status("5") } as const;
  store.keepPost(status("6", { quote, card }), tick());
  const quoting = (quoted: typeof quote.quoted_status) =>
    status("7", { quote: { state: "accepted", quoted_status: quoted } });
  store.keepPost(quoting(status("6")), tick());
  expect(store.post("7")?.quote).toEqual({
    state: "accepted",
    quoted_status: "6",
  });
  expect(store.post("6")).toMatchObject({
    quote: { state: "accepted", quoted_status: "5" },
    card,
  });
  // Fedis withholds the card of a restricted author without an edit.
  store.keepPost(quoting(status("6", { card: null })), tick());
  expect(store.post("6")).toMatchObject({
    quote: { quoted_status: "5" },
    card: null,
  });
  // After an edit the old card may be wrong. A direct read removes both.
  store.keepPost(quoting(status("6", { edited_at: at(12) })), tick());
  expect(store.post("6")?.edited_at).toBe(at(12));
  expect(store.post("6")?.quote).toBeUndefined();
  expect(store.post("6")?.card).toBeUndefined();
});

test("a slow full answer completes a copy that came first", () => {
  const store = new Store();
  const [oldest, early, late] = [tick(), tick(), tick()];
  const card = { url: "https://peer.test/" } as never;
  const quote = { state: "accepted", quoted_status: status("5") } as const;
  const copy = status("6", { favourites_count: 2 });
  store.keepPost(
    status("7", { quote: { state: "accepted", quoted_status: copy } }),
    late,
  );
  store.keepPost(status("6", { quote, card }), early);
  store.keepPost(status("6", { card: null }), oldest);
  expect(store.post("6")).toMatchObject({
    quote: { quoted_status: "5" },
    card,
    favourites_count: 2,
  });

  const carol = (more: object) =>
    person("2", { acct: "carol@peer.test", ...more });
  const fields = [{ name: "Web", value: "carol.test", verified_at: null }];
  const part = carol({ display_name: "Carol", locked: true });
  store.keepPost(status("8", { account: part }), late);
  store.keepAccount(carol({ note: "Hello", fields }), early, true);
  store.keepAccount(carol({ note: "Outdated" }), oldest, true);
  expect(store.account("2")).toEqual({ ...part, note: "Hello", fields });
  // The next full answer replaces both, even with an empty bio.
  store.keepAccount(carol({}), tick(), true);
  expect(store.account("2")).toEqual(carol({}));
});

test("a post never erases what the profile page knows", () => {
  const store = new Store();
  const fields = [{ name: "Web", value: "carol.test", verified_at: null }];
  const full = person("2", {
    acct: "carol@peer.test",
    note: "Hello",
    header: "/header",
    fields,
    followers_count: 5,
  });
  store.keepAccount(full, tick(), true);
  const part = person("2", { acct: "carol@peer.test", display_name: "Carol" });
  store.keepPost(status("7", { account: part }), tick());
  // An empty image can mean that Fedis withholds it.
  expect(store.account("2")).toEqual({
    ...full,
    display_name: "Carol",
    header: "",
  });
  store.keepAccount(part, tick(), true);
  expect(store.account("2")).toEqual(part);
  // Fedis always sends local profiles in full.
  store.keepAccount(person("1", { note: "Hello" }), tick());
  store.keepPost(status("8"), tick());
  expect(store.account("1")?.note).toBe("");
});

test("a post stays as long as a page needs it", () => {
  const { store, page, load, held } = reading("1", "2");
  const leave = new AbortController();
  store.hold(() => ({ posts: ["1"] }), leave.signal);
  load(status("1", by("4")), status("2", by("5")), status("3", by("6")));
  expect(held("1", "2", "3")).toEqual(["1", "2"]);
  expect(store.account("6")).toBeUndefined();

  page.posts = [];
  load();
  expect(held("1", "2")).toEqual(["1"]);
  expect(store.account("4")).toBeDefined();
  leave.abort();
  // Whatever opens next can still take it over.
  vi.advanceTimersByTime(500);
  expect(held("1")).toEqual(["1"]);
  vi.runAllTimers();
  expect(held("1")).toEqual([]);
  expect(store.account("4")).toBeUndefined();
  store.hold(() => ({ posts: ["7"] }), leave.signal);
  load(status("7"));
  expect(held("7")).toEqual([]);
});

test("a boost and its original leave independently", () => {
  const { store, page, load, held } = reading("7", "9");
  const original = status("7", by("4"));
  const boost = status("9", { ...by("5"), reblog: original });
  load(original, boost);
  page.posts = ["9"];
  load();
  expect(held("7", "9")).toEqual(["7", "9"]);
  page.posts = ["7"];
  load();
  expect(held("7", "9")).toEqual(["7"]);
  expect(store.account("5")).toBeUndefined();
  load(boost);
  page.posts = ["9"];
  load(boost);
  expect(store.post("9")?.reblog).toBe("7");
  expect(store.account("4")).toBeDefined();
});

test("a quoted post stays without what it quotes itself", () => {
  const { store, page, load, held } = reading("5", "6", "7");
  const card = { url: "https://peer.test/" } as never;
  const inner = { ...quoting("6", status("5", by("4"))), card };
  load(quoting("7", status("6")), inner);
  expect(held("5", "6", "7")).toEqual(["5", "6", "7"]);
  page.posts = ["6", "7"];
  load();
  expect(store.post("6")?.quote?.quoted_status).toBe("5");
  expect(held("5")).toEqual(["5"]);

  page.posts = ["7"];
  load();
  expect(held("5", "6", "7")).toEqual(["6", "7"]);
  // To name it would claim that it is unavailable.
  expect(store.post("6")).not.toHaveProperty("quote");
  expect(store.post("6")?.card).toEqual(card);
  load(quoting("7", status("6")));
  expect(store.post("6")).not.toHaveProperty("quote");
  page.posts = ["6"];
  load(inner);
  expect(store.post("6")?.quote?.quoted_status).toBe("5");
  expect(held("5", "7")).toEqual(["5"]);
});

test("people leave with their addresses but not the one who reads", async () => {
  vi.useFakeTimers();
  serve(({ path }) => (path === "/browser" ? opened("t1") : json([])));
  const api = new Connection();
  await api.open("1");
  const { store } = api;
  const carol = person("5", {
    uri: "https://peer.test/users/carol",
    url: "https://peer.test/@carol",
  });
  const post = status("8", {
    account: carol,
    uri: "https://peer.test/posts/8",
    url: "https://peer.test/@carol/8",
  });
  let people = ["5"];
  let posts = ["8"];
  store.hold(() => ({ posts, people }));
  const load = async () => {
    await home(api);
    vi.runAllTimers();
  };
  for (const one of [person("1"), carol]) {
    store.keepAccount(one, tick());
    store.keepRelationship({ id: one.id } as never, tick());
  }
  store.keepPost(post, tick());
  await load();
  expect(store.find(post.url!)).toEqual({ account: "5", post: "8" });

  posts = [];
  await load();
  expect(store.find(post.uri)).toBeUndefined();
  expect(store.find(post.url!)).toBeUndefined();
  expect(store.find(carol.url)).toEqual({ account: "5" });
  expect(store.relationship("5")).toBeDefined();
  people = [];
  await load();
  expect(store.find(carol.uri)).toBeUndefined();
  expect(store.find(carol.url)).toBeUndefined();
  expect(store.account("5")).toBeUndefined();
  expect(store.relationship("5")).toBeUndefined();
  expect(store.account("1")).toBeDefined();
  expect(store.relationship("1")).toBeDefined();
});

test("a slow answer meets the post it was overtaken by", () => {
  const { store, load, held } = reading();
  const slow = store.begin();
  const edited = { ...by("4"), edited_at: at(12), content: "New" };
  load(status("7", edited));
  store.keepRelationship({ id: "4", following: true } as never, tick());
  load();
  // Requests that began later do not matter.
  const next = store.begin();
  expect(held("7")).toEqual(["7"]);
  store.keepPost(status("7", by("4")), slow);
  store.keepRelationship({ id: "4", following: false } as never, slow);
  expect(store.post("7")?.content).toBe("New");
  expect(store.relationship("4")?.following).toBe(true);
  store.end(slow);
  vi.runAllTimers();
  // The slow answer has just arrived, so the next one can still be older.
  expect(held("7")).toEqual(["7"]);
  store.end(next);
  vi.runAllTimers();
  expect(held("7")).toEqual([]);
  expect(store.relationship("4")).toBeUndefined();
  expect(load(status("7", edited))).toEqual([true]);
});

test("a steady stream of requests does not keep everything", () => {
  const { store, held } = reading();
  let open = store.begin();
  for (let id = 1; id <= 50; id++) {
    store.keepPost(status(String(id)), open);
    store.end(open);
    open = store.begin();
    vi.runAllTimers();
    expect(held(String(id))).toEqual([]);
  }
});

test("a post deleted after it was dropped does not return", () => {
  const { store, page, load, held } = reading("7");
  load(status("7"));
  page.posts = [];
  load();
  const slow = store.begin();
  store.removePost("7");
  load();
  page.posts = ["7", "9"];
  expect(store.keepPost(status("7"), slow)).toBe(false);
  expect(store.keepPost(status("9", { reblog: status("7") }), slow)).toBe(
    false,
  );
  store.end(slow);
  vi.runAllTimers();
  expect(held("7", "9")).toEqual([]);
  // The record is gone. No request that comes now can be older.
  expect(store.keepPost(status("7"), slow)).toBe(true);
});

test("a late 404 does not remove what was dropped and loaded again", () => {
  const { store, page, load, held } = reading("7");
  load(status("7"));
  page.posts = [];
  load();
  const slow = store.begin();
  load(status("7"));
  page.posts = ["7"];
  store.end(slow);
  store.removePost("7", slow);
  vi.runAllTimers();
  expect(held("7")).toEqual(["7"]);
});

test("the latest relationship stays", () => {
  const store = new Store();
  const [early, late] = [tick(), tick()];
  store.keepRelationship({ id: "2", following: true } as never, late);
  store.keepRelationship({ id: "2", following: false } as never, early);
  expect(store.relationship("2")?.following).toBe(true);
});

test("what a command changes stands above every answer until its own", () => {
  const { store } = reading();
  store.expect("2", { following: true });
  expect(store.relationship("2")).toBeUndefined();
  store.keepRelationship(related("2"), tick());
  expect(store.changing("2")).toBe(false);
  store.expect("2", { following: true });
  expect(store.changing("2")).toBe(true);
  store.keepRelationship(related("2", { followed_by: true }), tick());
  expect(store.relationship("2")).toMatchObject({
    following: true,
    followed_by: true,
  });
  const early = store.begin();
  store.settle(related("2", { requested: true }));
  expect(store.changing("2")).toBe(false);
  expect(store.relationship("2")).toEqual(related("2", { requested: true }));
  // Fedis can have read this before the command.
  store.keepRelationship(related("2"), early);
  expect(store.relationship("2")?.requested).toBe(true);
  store.expect("2", { requested: false });
  store.expect("2");
  expect(store.relationship("2")?.requested).toBe(true);
});

test("a block hides all posts of somebody at once and brings them back", () => {
  const { store, page, load, held } = reading("7", "8", "9", "10");
  const theirs = status("7", by("2"));
  load(
    theirs,
    status("8", { ...by("3"), reblog: theirs }),
    status("9", { ...by("2"), reblog: status("6", by("3")) }),
    quoting("10", theirs),
  );
  page.people = ["2", "3"];
  store.keepRelationship(related("2"), tick());
  const seen: string[][] = [];
  const stop = $effect.root(() => {
    $effect(() => void seen.push(held("7", "8", "9", "10")));
  });
  flushSync();
  store.expect("2", { blocking: true });
  flushSync();
  expect([store.blocked("2"), store.blocked("3")]).toEqual([true, false]);
  // The quote knows that its target is out of sight.
  expect(store.post(store.post("10")!.quote!.quoted_status!)).toBeUndefined();
  // Other answers let the store tidy up meanwhile. Somebody can come back.
  load(status("11", by("3")));
  store.expect("2");
  flushSync();
  stop();
  const all = ["7", "8", "9", "10"];
  expect(seen).toEqual([all, ["10"], all]);
});

test("a block by the other side hides as much", () => {
  const { store, load, held } = reading("7");
  load(status("7", by("2")));
  store.keepRelationship(related("2", { blocked_by: true }), tick());
  expect(held("7")).toEqual([]);
});

test("only a later answer shows that a block has ended", () => {
  const { store, page, load, held } = reading("7");
  page.people = ["2"];
  store.keepRelationship(related("2"), tick());
  const before = store.begin();
  store.settle(related("2", { blocking: true }));
  // These are from before the block, whenever they arrive.
  store.keepPost(status("7", by("2")), before);
  store.keepPost(status("7", by("2")), tick(), { event: true });
  expect(held("7")).toEqual([]);
  store.end(before);
  // Somebody has ended it on another device.
  load(status("7", by("2")));
  expect(held("7")).toEqual(["7"]);
  expect(store.relationship("2")).toBeUndefined();
});

test("a page that is left keeps what is under way", () => {
  const { store, page, load } = reading();
  page.people = ["2"];
  store.keepRelationship(related("2"), tick());
  store.expect("2", { blocking: true });
  page.people = [];
  load();
  expect([store.changing("2"), store.blocked("2")]).toEqual([true, true]);
  store.expect("2");
  load();
  expect(store.relationship("2")).toBeUndefined();
});

test("a block that is under way survives a tidy store and an old answer", () => {
  const { store, load, held } = reading("7");
  store.keepRelationship(related("2"), tick());
  store.expect("2", { blocking: true });
  load(status("7", by("2")));
  expect(store.changing("2")).toBe(true);
  expect(held("7")).toEqual([]);
  store.settle(related("2", { blocking: true }));
  store.removePost("7");
  load();
  // Nothing on any page is by this person any more.
  expect([store.relationship("2"), store.blocked("2")]).toEqual([
    undefined,
    false,
  ]);
});

test("a renewal does not repeat the effects that load a page", async () => {
  vi.useFakeTimers();
  let bearers = 0;
  serve(({ path }) =>
    path === "/browser" ? opened(`t${++bearers}`) : json([]),
  );
  const api = new Connection();
  await api.open("1");
  let loads = 0;
  const stop = $effect.root(() => {
    $effect(() => {
      loads++;
      void home(api);
    });
  });
  flushSync();
  vi.setSystemTime(Date.now() + 3600_000);
  await home(api);
  flushSync();
  expect([bearers, loads]).toEqual([2, 1]);
  await api.open("3");
  flushSync();
  expect(loads).toBe(2);
  stop();
  vi.useRealTimers();
});

const poll = (more: Partial<Poll> = {}): Poll => ({
  id: "5",
  multiple: false,
  expires_at: at(23),
  expired: false,
  votes_count: 0,
  voters_count: null,
  options: ["Tea", "Coffee"].map((title) => ({ title, votes_count: 0 })),
  voted: false,
  own_votes: [],
  ...more,
});
const voted = { voted: true, own_votes: [1], votes_count: 1 };

test("a vote appears wherever the post does", async () => {
  const calls = serve(({ path }) =>
    path === "/browser" ? opened("t1") : json(poll(voted)),
  );
  const api = new Connection();
  await api.open();
  const { store } = api;
  const asOf = tick();
  store.hold(() => ({ posts: ["1", "2"] }));
  store.keepPost(status("1", { poll: poll() }), asOf);
  store.keepPost(quoting("2", status("1", { poll: poll() })), asOf);
  store.keepPost(status("1", { poll: poll() }), tick());
  expect(store.post("1")!.poll).toEqual(poll());
  await vote(api, "1", "5", [1]);
  expect(calls.at(-1)).toMatchObject({
    ...{ method: "POST", path: "/api/v1/polls/5/votes" },
    body: { choices: [1] },
  });
  expect(store.post("1")!.poll).toMatchObject(voted);
  // A later copy inside another post counts as usual.
  const later = poll({ ...voted, votes_count: 9 });
  store.keepPost(quoting("2", status("1", { poll: later })), tick());
  expect(store.post("1")!.poll!.votes_count).toBe(9);
});

test("an answer from before the vote does not take it back", () => {
  const { store } = reading("1");
  store.keepPost(status("1", { poll: poll() }), tick());
  // The post is read again while the vote is on its way.
  const slow = store.begin();
  store.keepPoll("1", poll(voted));
  store.keepPost(status("1", { poll: poll() }), slow);
  store.keepPost(quoting("2", status("1", { poll: poll() })), slow);
  expect(store.post("1")!.poll).toMatchObject(voted);
  // An edit from that time still counts.
  const edited = { edited_at: at(12), poll: poll({ id: "6" }) };
  store.keepPost(status("1", edited), slow);
  expect(store.post("1")!.poll).toEqual(edited.poll);
});

test("an edit from before the vote brings its text but not the vote back", () => {
  const { store } = reading("1");
  store.keepPost(status("1", { poll: poll() }), tick());
  const slow = store.begin();
  store.keepPoll("1", poll(voted));
  const edit = {
    edited_at: at(12),
    content: "<p>Better</p>",
    poll: poll({ expires_at: at(22) }),
  };
  store.keepPost(status("1", edit), slow);
  expect(store.post("1")).toMatchObject({
    content: "<p>Better</p>",
    poll: { expires_at: at(22), voted: true, own_votes: [1] },
  });
  // The next answer knows the vote and counts as it is.
  const later = poll({ ...voted, votes_count: 4 });
  store.keepPost(status("1", { ...edit, poll: later }), tick());
  expect(store.post("1")!.poll).toEqual(later);
});

test("a vote counts even before the whole post has arrived", () => {
  const { store } = reading("2");
  store.keepPost(quoting("2", status("1", { poll: poll() })), tick());
  const slow = store.begin();
  store.keepPoll("1", poll(voted));
  store.keepPost(status("1", { poll: poll() }), slow);
  expect(store.post("1")!.poll).toMatchObject(voted);
});

test("a vote in a replaced poll changes nothing", () => {
  const { store } = reading("1");
  store.keepPoll("1", poll(voted));
  expect(store.post("1")).toBeUndefined();
  store.keepPost(status("1", { poll: poll({ id: "6" }) }), tick());
  store.keepPoll("1", poll(voted));
  expect(store.post("1")!.poll).toMatchObject({ id: "6", voted: false });
  store.keepPost(status("1"), tick());
  store.keepPoll("1", poll(voted));
  expect(store.post("1")!.poll).toBeNull();
});

/** Post 7 with one like, as the server reports it */
const likes = (count: number, favourited = false) =>
  status("7", { favourites_count: count, favourited });
const like = (store: Store) => {
  const { favourited, favourites_count } = store.post("7")!;
  return [favourited, favourites_count];
};

test("a wish stands above every answer until the server knows it", () => {
  const { store, load } = reading("7");
  const early = store.begin();
  load(likes(1));
  store.wish("7", "favourited", true);
  expect(store.waits("7", "favourited")).toBe(true);
  expect(store.waits("7", "bookmarked")).toBe(false);
  expect(like(store)).toEqual([true, 2]);
  // Others go on. Each answer has its own count, with or without the wish.
  load(likes(5));
  expect(like(store)).toEqual([true, 6]);
  load(likes(6, true));
  expect(like(store)).toEqual([true, 6]);
  const during = store.begin();
  store.grant("7", "favourited");
  expect(store.waits("7", "favourited")).toBe(false);
  store.keepPost(likes(5), during);
  expect(like(store)).toEqual([true, 6]);
  // Not even an edit takes it back, if the request is older.
  store.keepPost({ ...likes(5), edited_at: at(12), content: "New" }, early);
  expect(like(store)).toEqual([true, 6]);
  expect(store.post("7")).toMatchObject({ content: "New" });
  // Another tab has undone it. Only a later request can tell.
  load({ ...likes(4), edited_at: at(12) });
  expect(like(store)).toEqual([false, 4]);
});

test("an event can be older than its arrival", () => {
  const { store, load } = reading("7");
  load(likes(1));
  store.wish("7", "favourited", true);
  store.grant("7", "favourited");
  const edit = { ...likes(1), edited_at: at(12) };
  store.keepPost(edit, tick(), { event: true });
  store.keepPost(quoting("9", likes(1)), tick(), { event: true });
  expect(like(store)).toEqual([true, 2]);
  expect(store.post("7")).toMatchObject({ edited_at: at(12) });
  load(edit);
  expect(like(store)).toEqual([false, 1]);
});

test("a copy without reactions takes none back", () => {
  const { store, load } = reading("7", "9");
  load(likes(1));
  store.wish("7", "favourited", true);
  store.grant("7", "favourited");
  const copy = likes(1);
  delete copy.favourited;
  load(quoting("9", copy));
  expect(like(store)).toEqual([true, 2]);
  load(quoting("9", likes(3)));
  expect(like(store)).toEqual([false, 3]);
});

test("without the wish the last answer counts again", () => {
  const { store, load } = reading("7");
  load(likes(1));
  store.wish("7", "favourited", true);
  store.wish("7", "bookmarked", true);
  store.wish("7", "favourited");
  expect(like(store)).toEqual([false, 1]);
  expect(store.post("7")!.bookmarked).toBe(true);
  // Nobody can wish for a post that is not there.
  store.wish("8", "favourited", true);
  store.grant("8", "favourited");
  store.grant("7", "favourited");
  expect(store.post("8")).toBeUndefined();
  expect(like(store)).toEqual([false, 1]);
});

test("a wish keeps its post until no older answer can come", () => {
  const { store, page, load, held } = reading("7");
  load(likes(1));
  const early = store.begin();
  store.wish("7", "favourited", true);
  page.posts = [];
  load();
  expect(held("7")).toEqual(["7"]);
  store.grant("7", "favourited");
  load();
  expect(held("7")).toEqual(["7"]);
  store.keepPost(likes(1), early);
  expect(like(store)).toEqual([true, 2]);
  store.end(early);
  vi.runAllTimers();
  expect(held("7")).toEqual([]);
});

test("a wish without an open request keeps its post as well", () => {
  const { store, page, load, held } = reading("7");
  load(likes(1));
  store.wish("7", "favourited", true);
  page.posts = [];
  load();
  expect(held("7")).toEqual(["7"]);
});

test("a vote leaves a wish alone", () => {
  const { store, load } = reading("7");
  const poll: Poll = {
    id: "7",
    multiple: false,
    expires_at: at(20),
    expired: false,
    votes_count: 0,
    voters_count: null,
    options: [{ title: "Tea", votes_count: 0 }],
    voted: false,
    own_votes: [],
  };
  load({ ...likes(1), poll });
  store.wish("7", "favourited", true);
  store.keepPoll("7", { ...poll, voted: true, own_votes: [0] });
  expect(like(store)).toEqual([true, 2]);
  expect(store.waits("7", "favourited")).toBe(true);
  expect(store.post("7")!.poll!.voted).toBe(true);
});

test("a removed post takes its wishes along", () => {
  const { store, load } = reading("7");
  load(likes(1));
  store.wish("7", "favourited", true);
  store.removePost("7");
  expect(store.waits("7", "favourited")).toBe(false);
  load(likes(1));
  expect(like(store)).toEqual([false, 1]);
});

test("the boosts of a post by one person", () => {
  const { store, load } = reading("20", "21", "22");
  load(
    status("20", { ...by("2"), reblog: status("7") }),
    status("21", { ...by("3"), reblog: status("7") }),
    status("22", { ...by("2"), reblog: status("8") }),
  );
  expect(store.boosts("7", "2")).toEqual(["20"]);
});
