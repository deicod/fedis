import { beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import type { FileLimits, Post, Status } from "../api/entities.ts";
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
} from "../api/testing.ts";
import { audiences, type Letter } from "../api/writing.ts";
import { dropDrafts, hasDrafts, leftBehind } from "../shell/drafts.ts";
import { type Draft, getDraft, likeness } from "./draft.svelte.ts";
import type { KeptFile } from "./files.svelte.ts";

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
  // Whoever writes a private mention also reads the answers.
  expect(offered("editor", "send_direct")).toEqual([]);
  expect(offered("editor", "read_direct")).toEqual([]);
  expect(offered("editor", "send_direct", "read_direct")).toEqual(["direct"]);
  expect(offered("owner")).toEqual([]);
});

test("other permissions decide which posts a member may change", () => {
  const changeable = (role: string, ...permissions: string[]) =>
    audiences(
      {
        session: {
          acting: { membership: "1" },
          profiles: [{ membership: "1", role, permissions }],
        },
      } as unknown as Connection,
      "edit",
    );
  expect(changeable("owner", "publish_public", "publish_unlisted")).toEqual([]);
  expect(changeable("editor", "edit_public")).toEqual(["public"]);
  expect(changeable("editor", "edit_unlisted", "read_followers_only")).toEqual([
    "unlisted",
  ]);
  expect(changeable("manager", "read_followers_only")).toEqual(["private"]);
  expect(changeable("editor", "send_direct")).toEqual([]);
  expect(changeable("editor", "send_direct", "read_direct")).toEqual([
    "direct",
  ]);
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
  expect(begin({ privacy: "direct" })).toMatchObject({
    ...{ audience: "direct", recipients: [] },
  });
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

test("a draft tells who wrote it and for which profile", async () => {
  const { draft } = await write([]);
  draft.save();
  // The person has lost profile 1 and still acts for 3.
  const left = [{ membership: "1", profile: "person1", text: "Rain by noon." }];
  dropDrafts(["3"]);
  expect(leftBehind(["3"])).toEqual(left);
  dropDrafts(["9"]);
  expect(leftBehind([])).toEqual([]);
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
    { quote: { state: "accepted", quoted_status: null } },
    { poll: {} as Status["poll"] },
    { media_attachments: [file("5")] },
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

/** Begin an answer to a post of person 2, who names others in it. */
async function answer(more: Partial<Status>, followed = true) {
  const { api, draft, calls } = await write([(one) => json(made("7", one))]);
  const { store } = api;
  draft.clear();
  const carol = { account: person("2", { acct: "carol@peer.test" }) };
  const asked = status("5", { ...carol, ...more });
  store.hold(() => ({ posts: ["5"] }));
  store.keepPost(asked, store.begin());
  const post: Post = store.post("5")!;
  draft.answer(post, followed);
  return { api, draft, calls };
}
const EVE = { id: "4", username: "eve", acct: "Eve", url: "" };
const ME = { id: "1", username: "person1", acct: "person1", url: "" };
const CAROL = { ...EVE, id: "2", acct: "carol@peer.test" };

test.for([
  // The saved audience is public.
  ["public", true, "public", "@carol@peer.test @Eve "],
  ["unlisted", true, "unlisted", "@carol@peer.test @Eve "],
  ["private", true, "private", "@carol@peer.test @Eve "],
  ["private", false, "direct", ""],
  ["direct", true, "direct", ""],
] as const)(
  "an answer to a %s post starts no wider (followed: %s)",
  async ([visibility, followed, audience, text]) => {
    // Nobody appears twice and nobody writes to themselves.
    const mentions = [ME, CAROL, EVE];
    const { draft } = await answer({ visibility, mentions }, followed);
    expect(draft).toMatchObject({
      ...{ audience, text, empty: true, warned: false },
      reply: { id: "5", acct: "carol@peer.test", audience },
      recipients: [
        { id: "2", acct: "carol@peer.test" },
        { id: "4", acct: "Eve" },
      ],
    });
  },
);

test("an answer keeps a narrower saved audience and repeats the warning", async () => {
  const { api, draft } = await answer({ spoiler_text: "Food" });
  expect(draft).toMatchObject({ warned: true, warning: "Food", empty: true });
  draft.warning = "Fish";
  expect(draft.empty).toBe(false);
  api.session!.acting!.account.source.privacy = "private";
  draft.answer(api.store.post("5")!, false);
  expect(draft).toMatchObject({ audience: "private", warning: "Food" });
  // The followers of the own profile are the same people.
  const own = { ...api.store.post("5")!, account: "1" };
  api.store.keepAccount(person("1"), api.store.begin(), true);
  draft.answer({ ...own, visibility: "private", mentions: [EVE] }, false);
  expect(draft).toMatchObject({
    ...{ audience: "private", text: "@Eve " },
    recipients: [{ id: "4", acct: "Eve" }],
  });
});

test("only typed words make an answer worth keeping", async () => {
  const { api, draft } = await answer({ mentions: [EVE] });
  draft.save();
  expect(hasDrafts()).toBe(false);
  draft.text += "@bob";
  expect(draft.empty).toBe(false);
  draft.save();
  await api.open("3");
  await api.open("1");
  expect(getDraft(api)).toMatchObject({
    ...{ text: "@carol@peer.test @Eve @bob", audience: "public" },
    reply: { id: "5" },
    recipients: [{ id: "2" }, { id: "4" }],
  });
  getDraft(api).clear();
  expect(getDraft(api)).toMatchObject({ reply: undefined, recipients: [] });
  // A new text has no names to begin with, whoever may read it.
  getDraft(api).recipients = [{ id: "4", acct: "Eve" }];
  getDraft(api).text = "@Eve";
  expect(getDraft(api).empty).toBe(false);
});

test("whoever is only named in the text stays an offer", async () => {
  const { draft } = await answer({ visibility: "direct" });
  const text = "@Eve and @EVE@fedis.test meet @carol@peer.test, @person1 too";
  expect(draft.others(text)).toEqual(["eve"]);
  draft.text = text;
  expect(draft.letter("direct")).toMatchObject({
    ...{ in_reply_to_id: "5", recipient_ids: ["2"], quote_policy: "nobody" },
  });
  // Others read a wider answer anyway, and Fedis refuses recipients there.
  expect(draft.letter("private").recipient_ids).toEqual(["2"]);
  expect(draft.letter("unlisted")).not.toHaveProperty("recipient_ids");
  draft.recipients = [...draft.recipients, { id: "4", acct: "Eve" }];
  expect(draft.others(text)).toEqual([]);
});

test("a wider audience still alerts the recipients", async () => {
  const { draft } = await answer({ visibility: "direct", mentions: [EVE] });
  draft.text = "Ask @eve.";
  draft.address("private");
  expect(draft).toMatchObject({
    ...{ audience: "private", text: "@carol@peer.test Ask @eve." },
  });
  // Whoever removes a name afterwards means it.
  draft.text = "Hello";
  draft.address("public");
  expect(draft.text).toBe("Hello");
  draft.address("direct");
  expect(draft.text).toBe("Hello");
});

test("a text without recipients or a parent sends neither", async () => {
  const { draft } = await write([]);
  const letter = draft.letter("direct");
  expect(letter).not.toHaveProperty("recipient_ids");
  expect(letter).not.toHaveProperty("in_reply_to_id");
});

test("a post is recognized by its parent and its recipients", () => {
  const letter = {
    ...{ status: "Yes", visibility: "direct", spoiler_text: "" },
    ...{ sensitive: false, language: "en", quote_policy: "nobody" },
    ...{ in_reply_to_id: "5", recipient_ids: ["2", "4"] },
  } satisfies Letter;
  const post = (more: Partial<Status> = {}) =>
    made("7", letter, {
      ...{ in_reply_to_id: "5", mentions: [CAROL, EVE], ...more },
    });
  expect(likeness(post(), letter)).toBe(2);
  // Authors can name themselves.
  expect(likeness(post({ mentions: [ME, CAROL, EVE] }), letter)).toBe(2);
  expect(likeness(post(), { ...letter, recipient_ids: ["2"] })).toBe(0);
  expect(likeness(post({ in_reply_to_id: "6" }), letter)).toBe(0);
  // They can be gone by now, or this is another post.
  expect(likeness(post({ in_reply_to_id: null }), letter)).toBe(1);
  expect(likeness(post({ mentions: [CAROL] }), letter)).toBe(1);
  // Nobody sees the silent recipients of a post for followers.
  const wide = { ...letter, visibility: "private" } as const;
  expect(likeness({ ...post(), visibility: "private" }, wide)).toBe(2);
});

test("a lost answer about other recipients leaves the text here", async () => {
  const { api, draft } = await answer({ visibility: "direct" });
  let first: Letter | undefined;
  const calls = serve(({ body }) => {
    const letter = body as unknown as Letter;
    if (!first) {
      first = letter;
      return lost();
    }
    const mentions = [CAROL];
    return json(made("7", first, { in_reply_to_id: "5", mentions }));
  });
  draft.text = "Dinner?";
  await expect(draft.publish("direct")).rejects.toMatchObject({});
  draft.recipients = [...draft.recipients, { id: "4", acct: "Eve" }];
  expect(await draft.publish("direct")).toMatchObject({ earlier: true });
  expect(getDraft(api).text).toBe("Dinner?");
  expect(new Set(keys(calls)).size).toBe(1);
});

const file = (id: string, description: string | null = null) =>
  ({ id, description }) as Status["media_attachments"][0];

test("a post is recognized by its files", () => {
  const letter = (...files: [string, string][]): Letter => ({
    ...{ status: "Rain", visibility: "public", spoiler_text: "" },
    ...{ sensitive: false, language: "fr", quote_policy: "manual" },
    media_ids: files.map(([id]) => id),
    media_attributes: files.map(([id, description]) => ({ id, description })),
  });
  const sent = letter(["5", "Sun"], ["6", ""]);
  const rank = (...media_attachments: Status["media_attachments"]) =>
    likeness(made("1", sent, { media_attachments }), sent);
  expect(rank(file("5", "Sun"), file("6"))).toBe(2);
  expect(rank(file("5", "Sun"), file("6", ""))).toBe(2);
  // Another order, description or number is another version.
  expect(rank(file("6"), file("5", "Sun"))).toBe(0);
  expect(rank(file("5", "Moon"), file("6"))).toBe(0);
  expect(rank(file("7", "Sun"), file("6"))).toBe(0);
  expect(rank(file("5", "Sun"))).toBe(0);
  expect(rank(file("5", "Sun"), file("6"), file("7"))).toBe(0);
  expect(rank()).toBe(0);
});

test("files stay with the draft until a post has them", async () => {
  const requests: string[] = [];
  const answers: Answer[] = [];
  serve((call) => {
    const { path, method } = call;
    if (path === "/browser") return opened("b");
    requests.push(`${method} ${path}`);
    if (path === "/api/v1/statuses") return answers.shift()!(letterOf(call));
    if (method === "DELETE") return json({});
    return json({ id: path.split("/").pop(), preview_url: null });
  });
  const api = new Connection();
  await api.open();
  const kept: KeptFile[] = [
    { name: "a.jpg", kind: "image", description: "Sun", id: "5" },
  ];
  const begin = () => {
    const draft = getDraft(api);
    draft.files.restore(kept, false);
    return draft;
  };
  const draft = begin();
  // A file alone is worth keeping, also through a reload.
  expect(draft.empty).toBe(false);
  draft.text = "Rain";
  draft.save();
  await vi.waitFor(() => expect(draft.files.list[0]!.step).toBe("ready"));
  await api.open();
  expect(getDraft(api)).not.toBe(draft);
  expect(getDraft(api).files.kept).toEqual(kept);

  // The published post keeps the file.
  const media_attachments = [file("5", "Sun")];
  answers.push((letter) => {
    expect(letter.media_ids).toEqual(["5"]);
    return json(made("9", letter, { media_attachments }));
  });
  let next = getDraft(api);
  expect((await next.publish("public")).earlier).toBe(false);
  expect(next.files.list).toEqual([]);
  expect(next.empty).toBe(true);
  expect(requests.filter((one) => one.startsWith("DELETE"))).toEqual([]);

  // An earlier version keeps it as well, and nobody has a copy after a reload.
  next = begin();
  next.text = "Rain";
  answers.push(lost, (letter) =>
    json(made("9", { ...letter, status: "Rain" }, { media_attachments })),
  );
  await expect(next.publish("public")).rejects.toThrow();
  next.text = "Snow";
  expect((await next.publish("public")).earlier).toBe(true);
  expect(next.files.list[0]!.reason).toBe("gone");

  // Whoever gives up the draft gives up the file.
  begin().clear();
  await vi.waitFor(() => expect(requests).toContain("DELETE /api/v1/media/5"));

  // A shared text can replace a draft that is on its way with its file.
  next = begin();
  next.text = "Rain";
  requests.length = 0;
  answers.push((letter) => json(made("9", letter, { media_attachments })));
  const published = next.publish("public");
  next.clear();
  await published;
  expect(requests).toEqual(["POST /api/v1/statuses"]);
});

test("after a lost answer a file can belong to the post already", async () => {
  serve(({ path }) =>
    path === "/browser"
      ? opened("b")
      : path === "/api/v1/statuses"
        ? lost()
        : empty(404),
  );
  const api = new Connection();
  await api.open();
  const draft = getDraft(api);
  draft.text = "Rain";
  draft.files.restore(
    [{ name: "a.jpg", kind: "image", description: "", id: "5" }],
    true,
  );
  await expect(draft.publish("public")).rejects.toThrow();
  await api.open();
  const [one] = getDraft(api).files.list;
  await vi.waitFor(() => expect(one!.step).toBe("ready"));
});

test("a refused post asks for its files", async () => {
  for (const [status, times] of [
    [422, 1],
    [403, 1],
    [429, 0],
  ] as const) {
    const { draft } = await write([() => empty(status)]);
    const check = vi.spyOn(draft.files, "check").mockResolvedValue();
    await expect(draft.publish("public")).rejects.toThrow();
    expect(check).toHaveBeenCalledTimes(times);
  }
});

test("two pages share one draft", async () => {
  const { api, draft } = await write([]);
  const same: Draft = getDraft(api);
  expect(same).toBe(draft);
});

/** A draft that quotes post 5 of Carol or of this profile */
async function quote(
  acct: string,
  more: Partial<Status>,
  current_user: Status["quote_approval"]["current_user"],
) {
  const { api, draft } = await write([]);
  const [me] = api.session!.profiles;
  const permissions = [
    ...["publish_public", "publish_unlisted"],
    ...["read_followers_only", "send_direct", "read_direct"],
  ];
  Object.assign(me!, { role: "owner", permissions });
  const account = person(acct === "person1" ? "1" : "2", { acct });
  const quote_approval = { automatic: [], manual: [], current_user };
  const { store } = api;
  const asOf = store.begin();
  store.keepPost(status("5", { account, quote_approval, ...more }), asOf);
  store.end(asOf);
  draft.quote(store.post("5")!);
  return { api, draft };
}

test.for([
  // Everybody may quote her here, so the audience does not matter.
  ["carol", "automatic", "public", 4],
  // She decides and has to read the quote first, or her server has to.
  ["carol", "manual", "public", 2],
  ["carol", "unknown", "public", 2],
  ["carol@peer.test", "automatic", "public", 2],
  ["person1", "automatic", "private", 4],
  ["person1", "automatic", "unlisted", 4],
] as const)(
  "a quote of @%s (%s, %s) offers what works",
  async ([acct, rule, visibility, count]) => {
    const { api, draft } = await quote(acct, { visibility }, rule);
    expect(draft).toMatchObject({
      ...{ audience: visibility, text: "", empty: true, recipients: [] },
      quoted: { id: "5", acct, decides: rule !== "automatic" },
      reply: undefined,
    });
    const all = ["direct", "private", "unlisted", "public"];
    expect(draft.offered).toEqual(all.slice(-count));
    draft.text = "Look";
    expect(draft.letter("public")).toMatchObject({ quoted_status_id: "5" });
    expect(draft.letter("public")).not.toHaveProperty("in_reply_to_id");
    draft.save();
    await api.open("3");
    await api.open("1");
    expect(getDraft(api)).toMatchObject({ text: "Look", quoted: { id: "5" } });
    getDraft(api).clear();
    expect(getDraft(api).quoted).toBeUndefined();
    expect(getDraft(api).letter("public")).not.toHaveProperty(
      "quoted_status_id",
    );
  },
);

test("a post is recognized by what it quotes", () => {
  const letter = {
    ...{ status: "Look", visibility: "public", spoiler_text: "" },
    ...{ sensitive: false, language: "en", quote_policy: "manual" },
    quoted_status_id: "5",
  } satisfies Letter;
  const like = (quote: Status["quote"], change: Partial<Letter> = {}) =>
    likeness(made("7", letter, quote && { quote }), { ...letter, ...change });
  const accepted = { state: "accepted", quoted_status: status("5") } as const;
  expect(like(accepted)).toBe(2);
  expect(like(accepted, { quoted_status_id: "6" })).toBe(0);
  expect(like(accepted, { status: "Listen" })).toBe(0);
  expect(like(undefined)).toBe(0);
  // Before an approval Fedis does not say what it quotes.
  const pending = { state: "pending", quoted_status: null } as const;
  expect(like(pending)).toBe(1);
  // The store names the quoted post by its ID.
  const kept = { ...made("7", letter), account: "1", reblog: null } as Post;
  const known = { state: "accepted", quoted_status: "5" } as const;
  expect(likeness({ ...kept, quote: known }, letter)).toBe(2);
  expect(
    likeness({ ...kept, quote: known }, { ...letter, quoted_status_id: "6" }),
  ).toBe(0);
});

/** What Fedis makes from the poll of a letter */
const polled = ({ poll }: Letter, expired = false): Partial<Status> => ({
  poll: {
    ...{ id: "5", multiple: poll!.multiple, expired },
    ...{ votes_count: 0, voters_count: null },
    expires_at: new Date(Date.now() + poll!.expires_in * 1000).toISOString(),
    options: poll!.options.map((title) => ({
      ...{ title, votes_count: poll!.hide_totals && !expired ? null : 0 },
    })),
  },
});

test("a poll belongs to the draft while it is shown", async () => {
  const { api } = await write([
    (letter) => json(made("9", letter, polled(letter))),
  ]);
  const draft = getDraft(api);
  draft.text = "Tea or coffee?";
  expect(draft.letter("public")).not.toHaveProperty("poll");
  draft.ask();
  draft.question.choices = ["Tea", "Coffee ", ""];
  draft.question.hidden = true;
  const poll = { options: ["Tea", "Coffee"], hide_totals: true };
  expect(draft.letter("public").poll).toMatchObject(poll);
  // It comes back with its answers.
  draft.ask();
  expect(draft.letter("public")).not.toHaveProperty("poll");
  draft.ask();
  draft.save();
  await api.open();
  const next = getDraft(api);
  expect(next).not.toBe(draft);
  expect(next.letter("public").poll).toMatchObject(poll);
  expect((await next.publish("public")).earlier).toBe(false);
  expect(next.asked).toBe(false);
  expect(next.question.choices).toEqual([]);
  expect(next.empty).toBe(true);
});

test("a poll alone is worth keeping once it has an answer", async () => {
  const { api } = await write([]);
  const draft = getDraft(api);
  draft.text = "";
  draft.ask();
  expect(draft.empty).toBe(true);
  draft.question.choices = ["", "Tea"];
  expect(draft.empty).toBe(false);
  draft.ask();
  expect(draft.empty).toBe(true);
  draft.ask();
  draft.clear();
  expect(draft.asked).toBe(false);
  expect(draft.question.choices).toEqual([]);
});

test("files and a poll exclude each other", async () => {
  const { api } = await write([]);
  const draft = getDraft(api);
  draft.files.restore(
    [{ name: "a.jpg", kind: "image", description: "" }],
    false,
  );
  draft.ask();
  expect(draft.asked).toBe(false);
  draft.files.clear(false);
  draft.ask();
  expect(draft.asked).toBe(true);
  const accepted = Promise.resolve({ limits: {} as FileLimits, most: 4 });
  const late = await draft.files.add([new File([], "b.jpg")], accepted);
  expect(late).toEqual([["poll", ["b.jpg"]]]);
});

test("a post is recognized by its poll", async () => {
  const { api } = await write([]);
  const draft = getDraft(api);
  draft.text = "Tea or coffee?";
  draft.ask();
  draft.question.choices = ["Tea", "Coffee"];
  const letter = draft.letter("public");
  const { poll, ...plain } = letter;
  expect(likeness(made("9", letter, polled(letter)), letter)).toBe(2);
  expect(likeness(made("9", letter), letter)).toBe(0);
  expect(likeness(made("9", letter, polled(letter)), plain)).toBe(0);
  const other = { ...letter, poll: { ...poll!, options: ["Tea", "Juice"] } };
  expect(likeness(made("9", letter, polled(other)), letter)).toBe(0);
  // Nobody can tell any more whether its votes were hidden.
  expect(likeness(made("9", letter, polled(letter, true)), letter)).toBe(1);
});

test("a poll changed after a lost answer stays here", async () => {
  let first: Letter;
  const { api } = await write([
    (letter) => {
      first = letter;
      return lost();
    },
    () => json(made("9", first, polled(first))),
  ]);
  const draft = getDraft(api);
  draft.text = "Tea or coffee?";
  draft.ask();
  draft.question.choices = ["Tea", "Coffee"];
  await expect(draft.publish("public")).rejects.toThrow();
  draft.question.duration = 604_800;
  expect(await draft.publish("public")).toMatchObject({ earlier: true });
  expect(draft.letter("public").poll).toMatchObject({ expires_in: 604_800 });
});

test("only an empty draft follows a new habit", async () => {
  const { api, draft } = await write([]);
  draft.clear();
  const { account } = api.session!.acting!;
  const choose = (source: Partial<typeof account.source>) =>
    api.adopt({ ...account, source: { ...account.source, ...source } });
  expect(draft.outdated).toBe(false);
  // What somebody chooses for one post is no habit.
  draft.address("private");
  expect(draft.outdated).toBe(false);
  for (const change of [
    { privacy: "unlisted" },
    { language: "de" },
    { quote_policy: "nobody" },
  ] as const) {
    choose(change);
    expect(draft.outdated).toBe(true);
    draft.text = "Not yet";
    expect(draft.outdated).toBe(false);
    draft.text = "";
    draft.clear();
    expect(draft.outdated).toBe(false);
  }
  expect(draft).toMatchObject({ audience: "public", quotes: "nobody" });
});
