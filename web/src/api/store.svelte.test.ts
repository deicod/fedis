import { flushSync } from "svelte";
import { afterEach, expect, test, vi } from "vitest";
import { Connection } from "./connection.svelte.ts";
import { Store, tick } from "./store.ts";
import { home } from "./reading.ts";
import { json, opened, person, serve, status } from "./testing.ts";

afterEach(() => vi.unstubAllGlobals());

const at = (hour: number) => `2026-12-23T${hour}:00:00.000Z`;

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

test("the latest relationship stays", () => {
  const store = new Store();
  const [early, late] = [tick(), tick()];
  store.keepRelationship({ id: "2", following: true } as never, late);
  store.keepRelationship({ id: "2", following: false } as never, early);
  expect(store.relationship("2")?.following).toBe(true);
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
