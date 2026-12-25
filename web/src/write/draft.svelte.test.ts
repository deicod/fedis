import { beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import type { Status } from "../api/entities.ts";
import {
  type Call,
  empty,
  held,
  json,
  lost,
  opened,
  serve,
  status,
} from "../api/testing.ts";
import type { Letter } from "../api/writing.ts";
import { dropDrafts, hasDrafts } from "../shell/drafts.ts";
import { audiences, type Draft, getDraft, likeness } from "./draft.svelte.ts";

let stored: Map<string, string>;

beforeEach(() => {
  stored = new Map();
  dropDrafts();
  vi.stubGlobal("sessionStorage", {
    getItem: (key: string) => stored.get(key) ?? null,
    setItem: (key: string, value: string) => stored.set(key, value),
    removeItem: (key: string) => stored.delete(key),
  });
  vi.stubGlobal("navigator", { language: "fr-CA", languages: ["fr-CA"] });
  return () => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  };
});

const now = () => new Date().toISOString();
/** What Fedis makes from a letter */
const made = (id: string, letter: Letter, more: Partial<Status> = {}) =>
  status(id, {
    created_at: now(),
    content: `<p>${letter.status}</p>`,
    visibility: letter.visibility,
    language: letter.language,
    ...more,
  });
const letterOf = (call: Call) => call.body as unknown as Letter;
const keys = (calls: Call[]) =>
  calls
    .filter(({ path }) => path === "/api/v1/statuses")
    .map(({ headers }) => headers.get("Idempotency-Key"));

/** Let time pass, for example until Fedis has forgotten a key. */
const wait = (minutes: number) =>
  vi.useFakeTimers({ toFake: ["Date"], now: Date.now() + minutes * 60_000 });

/** Answer publications in turn. `posts` are on the profile, two per page. */
type Answer = (letter: Letter) => Response | Promise<Response>;
async function write(answers: Answer[], posts: () => Status[] = () => []) {
  const calls = serve((call) => {
    if (call.path === "/browser") {
      return call.body!["action"] === "forget"
        ? empty(204)
        : opened("b", call.body!["membership"] as string | undefined);
    }
    if (call.path.startsWith("/api/v1/accounts/1/statuses")) {
      const from = Number(call.path.split("from=")[1] ?? 0);
      const link = `<https://fedis.test/api/v1/accounts/1/statuses?from=${from + 2}>; rel="next"`;
      return json(
        posts().slice(from, from + 2),
        200,
        from + 2 < posts().length ? { Link: link } : {},
      );
    }
    return answers.shift()!(letterOf(call));
  });
  const api = new Connection();
  await api.open();
  const draft = getDraft(api);
  draft.text = "Rain by noon.";
  return { api, draft, calls };
}

test("a role and its exceptions decide which audiences are on offer", () => {
  const offered = (role: string, ...permissions: string[]) =>
    audiences({
      session: {
        acting: { membership: "1" },
        profiles: [{ membership: "1", role, permissions }],
      },
    } as unknown as Connection);
  const all = ["publish_public", "publish_unlisted", "read_followers_only"];
  expect(offered("owner", ...all)).toEqual(["private", "unlisted", "public"]);
  // Fedis lets no editor write to followers, even if they may read them.
  expect(offered("editor", ...all)).toEqual(["unlisted", "public"]);
  expect(offered("manager", "publish_public")).toEqual(["public"]);
  expect(offered("owner")).toEqual([]);
});

test("a draft begins with what the member has saved for the profile", async () => {
  const { api } = await write([]);
  const { account } = api.session!.acting!;
  const begin = (source: Partial<typeof account.source>) => {
    Object.assign(account.source, source);
    const draft = getDraft(api);
    draft.clear();
    return draft;
  };
  expect(begin({})).toMatchObject({
    ...{ audience: "public", language: "fr", quotes: "manual" },
    ...{ sensitive: false, empty: true },
  });
  expect(
    begin({
      ...{ privacy: "private", language: "de-CH", quote_policy: "nobody" },
      sensitive: true,
    }),
  ).toMatchObject({
    ...{ audience: "private", language: "de-CH", quotes: "nobody" },
    sensitive: true,
  });
  // A private mention needs people. No wider audience takes its place.
  expect(begin({ privacy: "direct" }).audience).toBeUndefined();
});

test("a warning counts only while it is shown, followers never quote", async () => {
  const { draft } = await write([]);
  draft.quotes = "public";
  draft.warning = "Weather";
  expect(draft.letter("public")).toEqual({
    ...{ status: "Rain by noon.", visibility: "public", spoiler_text: "" },
    ...{ sensitive: false, language: "fr", quote_policy: "public" },
  });
  draft.warned = true;
  expect(draft.letter("private")).toMatchObject({
    ...{ spoiler_text: "Weather", quote_policy: "nobody" },
  });
});

test("a draft survives a reload but no other profile sees it", async () => {
  const { api, draft } = await write([]);
  draft.audience = "unlisted";
  draft.save();
  await api.open("3");
  expect(getDraft(api)).toMatchObject({ text: "", audience: "public" });
  await api.open("1");
  expect(getDraft(api)).not.toBe(draft);
  expect(getDraft(api)).toMatchObject({
    ...{ text: "Rain by noon.", audience: "unlisted" },
  });
  // Without a text there is nothing to keep.
  getDraft(api).text = " \n";
  getDraft(api).save();
  expect(hasDrafts()).toBe(false);
});

test("a browser that stores nothing keeps the texts of this page", async () => {
  const { api, draft } = await write([]);
  const refuse = () => {
    throw new DOMException("Storage is blocked", "SecurityError");
  };
  vi.stubGlobal("sessionStorage", {
    ...{ getItem: refuse, setItem: refuse, removeItem: refuse },
  });
  draft.save();
  expect(hasDrafts()).toBe(true);
  await api.open("3");
  expect(getDraft(api).text).toBe("");
  await api.open("1");
  expect(getDraft(api).text).toBe("Rain by noon.");
  getDraft(api).clear();
  expect(hasDrafts()).toBe(false);
});

test("another profile cancels a publication without losing it", async () => {
  const { reply } = held();
  const { api, draft } = await write([() => reply]);
  const sending = draft.publish("public");
  await api.open("3");
  await expect(sending).rejects.toThrow(DOMException);
  await api.open("1");
  expect(getDraft(api).sent?.letters).toHaveLength(1);
});

test("a published draft makes room for the next one", async () => {
  const { draft, calls } = await write([
    (letter) => json(made("7", letter)),
    (letter) => json(made("8", letter)),
  ]);
  draft.audience = "private";
  const sending = draft.publish("private");
  expect(draft.sending).toBe(true);
  // A reload in this moment would still know the key.
  expect([...stored.values()].join()).toContain('"key"');
  expect(await sending).toEqual({
    ...{ id: "7", audience: "private", earlier: false },
  });
  expect(draft).toMatchObject({
    ...{ text: "", audience: "public", sending: false, sent: undefined },
  });
  expect(hasDrafts()).toBe(false);
  draft.text = "Dry again.";
  await draft.publish("public");
  const [first, second] = keys(calls);
  expect(first).toMatch(/^[\da-f-]{36}$/);
  expect(second).not.toBe(first);
});

test("a lost answer keeps the key, also after a reload", async () => {
  const { api, draft, calls } = await write([
    lost,
    () => empty(503),
    (letter) => json(made("7", letter)),
  ]);
  await expect(draft.publish("public")).rejects.toThrow("unreachable");
  expect(draft).toMatchObject({ text: "Rain by noon.", sending: false });
  await expect(draft.publish("public")).rejects.toThrow("unreachable");
  await api.open("1");
  const again = getDraft(api);
  expect(again).not.toBe(draft);
  expect(await again.publish("public")).toMatchObject({ earlier: false });
  expect(new Set(keys(calls)).size).toBe(1);
});

const searches = (calls: Call[]) =>
  calls.filter(({ path }) => path.includes("/accounts/")).length;

test("the profile is asked once Fedis has forgotten the key", async () => {
  let posts: Status[] = [];
  const { draft, calls } = await write([lost, lost, lost], () => posts);
  await expect(draft.publish("public")).rejects.toThrow("unreachable");
  const letter = draft.letter("public");
  const published = made("7", letter);
  // The same words from last week are another post.
  const old = made("5", letter, { created_at: "2026-01-01T00:00:00.000Z" });
  posts = [old, old, old, old, old];
  // Until then the key alone decides.
  wait(50);
  await expect(draft.publish("public")).rejects.toThrow("unreachable");
  expect(searches(calls)).toBe(0);
  wait(10);
  await expect(draft.publish("public")).rejects.toThrow("unreachable");
  expect(searches(calls)).toBe(1);
  expect(keys(calls)).toHaveLength(3);
  // Whatever has been published since does not hide the post.
  const others = ["12", "11", "10", "9"].map((id) =>
    made(id, letter, { content: "<p>Something else</p>" }),
  );
  posts = [...others, published, ...posts];
  expect(await draft.publish("public")).toMatchObject({
    ...{ id: "7", earlier: false },
  });
  expect(searches(calls)).toBe(4);
  expect(keys(calls)).toHaveLength(3);
  expect(draft.text).toBe("");
});

test("a similar post is no proof that this one is published", async () => {
  let posts: Status[] = [];
  const { draft, calls } = await write(
    [lost, (letter) => json(made("8", letter))],
    () => posts,
  );
  const text = "Read https://news.test/a?id=2";
  draft.text = text;
  await expect(draft.publish("public")).rejects.toThrow("unreachable");
  const other = (id: string, content: string) =>
    made(id, draft.letter("public"), { content: `<p>Read ${content}</p>` });
  posts = [
    other("7", link("https://news.test/a?id=1")),
    other("6", link("https://news.test/b?id=2")),
  ];
  wait(60);
  // Fedis could have removed a parameter, so somebody has to look.
  expect(await draft.publish("public")).toMatchObject({
    ...{ id: "7", earlier: true },
  });
  expect(draft).toMatchObject({ text, sent: undefined });
  expect(await draft.publish("public")).toMatchObject({
    ...{ id: "8", earlier: false },
  });
  // Another address is another post.
  draft.text = text;
  draft.sent = {
    ...{ key: "k", since: Date.now(), letters: [draft.letter("public")] },
  };
  posts = posts.slice(1);
  wait(60);
  await expect(draft.publish("public")).rejects.toThrow();
  expect(keys(calls).at(-1)).toBe("k");
});

test.for([
  ["Fedis answers with", 0],
  ["the profile has", 60],
] as const)("changes stay if %s an earlier version", async ([, minutes]) => {
  const old: Letter[] = [];
  const answers: Answer[] = [
    (letter) => {
      old.push(letter);
      return lost();
    },
    () => json(made("7", old[0]!)),
    (letter) => json(made("8", letter)),
  ];
  const { draft, calls } = await write(
    answers.filter((_, turn) => !minutes || turn !== 1),
    () => old.map((letter) => made("7", letter)),
  );
  await expect(draft.publish("public")).rejects.toThrow("unreachable");
  draft.text = "Rain by one.";
  wait(minutes);
  expect(await draft.publish("public")).toMatchObject({
    ...{ id: "7", earlier: true },
  });
  expect(draft).toMatchObject({ text: "Rain by one.", sent: undefined });
  // Whoever still wants to publish the changes makes a second post.
  expect(await draft.publish("public")).toMatchObject({ id: "8" });
  const used = keys(calls);
  expect(used.at(-1)).not.toBe(used[0]);
});

test.for([200, 422, 503])(
  "a text that takes the place of a sent one stays after %d",
  async (code) => {
    const { reply, release } = held();
    const { draft, calls } = await write([
      lost,
      () => reply,
      (letter) => json(made("8", letter)),
    ]);
    const letter = draft.letter("public");
    await expect(draft.publish("public")).rejects.toThrow("unreachable");
    const sending = draft.publish("public");
    await vi.waitFor(() => expect(keys(calls)).toHaveLength(2));
    // Like the page that takes a shared text
    draft.clear();
    draft.text = "Shared";
    draft.save();
    release(code === 200 ? json(made("7", letter)) : empty(code));
    if (code === 200) {
      expect(await sending).toMatchObject({ id: "7", earlier: false });
    } else await expect(sending).rejects.toThrow();
    expect(draft).toMatchObject({
      ...{ text: "Shared", sending: false, sent: undefined },
    });
    expect([...stored.values()].join()).toContain("Shared");
    await draft.publish("public");
    expect(new Set(keys(calls)).size).toBe(2);
  },
);

test("the changes count as published only if nothing else fits", async () => {
  const { draft } = await write([
    lost,
    (letter) => json(made("7", letter)),
    lost,
    (letter) => json(made("8", letter)),
  ]);
  await expect(draft.publish("public")).rejects.toThrow();
  draft.text = "Rain by one.";
  expect(await draft.publish("public")).toMatchObject({ earlier: false });
  draft.text = "Rain by two.";
  await expect(draft.publish("public")).rejects.toThrow();
  // Nobody can see in a post who may quote it.
  draft.quotes = "nobody";
  expect(await draft.publish("public")).toMatchObject({ earlier: true });
});

test.for([403, 422, 429, 401])(
  "%d means that nothing is published",
  async (code) => {
    const { draft } = await write([() => empty(code), lost, () => empty(code)]);
    await expect(draft.publish("public")).rejects.toThrow();
    expect(draft).toMatchObject({ text: "Rain by noon.", sent: undefined });
    // It says nothing about an earlier attempt.
    await expect(draft.publish("public")).rejects.toThrow("unreachable");
    await expect(draft.publish("public")).rejects.toThrow();
    // A post that was deleted since blocks its key.
    expect(draft.sent?.letters.length).toBe(code === 403 ? undefined : 1);
  },
);

test("a sign-out during the publication leaves no text behind", async () => {
  const { reply } = held();
  const { api, draft } = await write([() => reply]);
  const sending = draft.publish("public");
  expect(hasDrafts()).toBe(true);
  api.end();
  dropDrafts();
  await expect(sending).rejects.toThrow("signed-out");
  draft.save();
  expect(hasDrafts()).toBe(false);
});

const link = (address: string) =>
  `<a href="${address}" target="_blank" rel="nofollow noopener" translate="no"><span class="invisible">https://</span><span class="">${address.slice(8)}</span><span class="invisible"></span></a>`;
const mention = (url: string, name: string) =>
  `<span class="h-card" translate="no"><a href="${url}" class="u-url mention">@<span>${name}</span></a></span>`;
const people = (...accts: string[]) =>
  accts.map((acct, id) => {
    const [username = "", server = "fedis.test"] = acct.split("@");
    const url = `https://${server}/@${username}`;
    return { id: String(id), username, acct, url };
  });
const BOB = "https://fedis.test/@bob";
const AFAR = "https://peer.test/@bob";

test("a post is recognized by what Fedis makes from a text", () => {
  const letter: Letter = {
    status: `<b> "it's" & (@Bob@peer.test) @Eve @eve@fedis.test @carol\r\n$1 https://a.test/x?utm_source=x&b=1#c) ＃News`,
    ...{ visibility: "public", spoiler_text: "Hm", sensitive: true },
    ...{ language: "en", quote_policy: "manual" },
  };
  const eve = mention("https://fedis.test/@eve", "eve");
  const post = (query: string) =>
    made("7", letter, {
      ...{ spoiler_text: "Hm", sensitive: true },
      mentions: people("bob@peer.test", "eve"),
      content: `<p>&lt;b&gt; &quot;it&#39;s&quot; &amp; (${mention(AFAR, "bob")}) ${eve} ${eve} @carol<br>$1 ${link(`https://a.test/x?${query}#c`)}) <a href="https://fedis.test/tags/news" class="mention hashtag" rel="tag">#<span>News</span></a></p>`,
    });
  const same = post("utm_source=x&amp;b=1");
  expect(likeness(same, letter)).toBe(2);
  // Fedis removes tracking, but the other text could be about something else.
  expect(likeness(post("b=1"), letter)).toBe(1);
  for (const change of [
    { status: letter.status.replace("News", "Old") },
    { status: letter.status.replace("News", "news") },
    { status: letter.status.replace("#c", "＃c") },
    { status: letter.status.replace("Bob", "Eve") },
    { status: letter.status.replace("Bob@peer.test", "bob@pear.test") },
    { status: letter.status.replace("Bob@peer.test", "bob") },
    { status: letter.status.replace("a.test/x", "a.test/y") },
    { status: letter.status.replace("#c)", "#d)") },
    { status: letter.status + "!" },
    { visibility: "unlisted" },
    { spoiler_text: "" },
    { sensitive: false },
    { language: "de" },
  ] satisfies Partial<Letter>[]) {
    expect(likeness(same, { ...letter, ...change })).toBe(0);
  }
  // The same words can answer somebody or belong to a poll.
  for (const more of [
    { in_reply_to_id: "3" },
    { in_reply_to_account_id: "2" },
    { quote: { state: "accepted", quoted_status: null } },
    { poll: {} as Status["poll"] },
    { media_attachments: [{} as Status["media_attachments"][0]] },
  ] satisfies Partial<Status>[]) {
    expect(likeness({ ...same, ...more }, letter)).toBe(0);
  }
});

test("names count only where Fedis has found somebody", () => {
  const like = (text: string, accts: string[], content: string) => {
    const letter = { status: text, visibility: "public", language: "en" };
    return likeness(
      status("7", { content: `<p>${content}</p>`, mentions: people(...accts) }),
      { ...letter, spoiler_text: "", sensitive: false } as Letter,
    );
  };
  const local = mention(BOB, "bob");
  // The address of a page is no name.
  const page = `Read ${link("https://a.test/@bob@fedis.test")} ${local}`;
  expect(like("Read https://a.test/@bob @bob", ["bob"], page)).toBe(0);
  expect(like("Read https://a.test/@bob@fedis.test @BOB", ["bob"], page)).toBe(
    2,
  );
  expect(like("@bob@pear.test", ["bob"], local)).toBe(0);
  // Both are called Bob. Fedis lists them in any order.
  const both = `${local} ${mention(AFAR, "bob@peer.test")}`;
  for (const accts of [
    ["bob", "bob@peer.test"],
    ["bob@peer.test", "bob"],
  ]) {
    expect(like("@bob @bob@peer.test", accts, both)).toBe(2);
    expect(like("@bob@peer.test @bob", accts, both)).toBe(0);
    expect(like("@bob @bob", accts, both)).toBe(0);
  }
  // Somebody who is blocked now has left the mentions but not the text.
  expect(like("@bob@peer.test", [], mention(AFAR, "bob"))).toBe(1);
  expect(like("@eve@peer.test", [], mention(AFAR, "bob"))).toBe(0);
});

test("two pages share one draft", async () => {
  const { api, draft } = await write([]);
  const same: Draft = getDraft(api);
  expect(same).toBe(draft);
});
