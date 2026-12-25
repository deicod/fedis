import { beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import type { Poll, Status } from "../api/entities.ts";
import { Failure } from "../api/failure.ts";
import { post, source } from "../api/reading.ts";
import {
  type Call,
  empty,
  json,
  lost,
  opened,
  person,
  serve,
  status,
} from "../api/testing.ts";
import { type Changes, erase } from "../api/writing.ts";
import { dropDrafts, hasDrafts } from "../shell/drafts.ts";
import { type Draft, getDraft } from "./draft.svelte.ts";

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

const HOUR = 3600;
const later = (seconds: number) =>
  new Date(Date.now() + seconds * 1000).toISOString();

const picture = (id: string, description: string | null = null) => ({
  ...{ id, type: "image" as const, url: `https://fedis.test/m/${id}` },
  ...{ preview_url: `https://fedis.test/s/${id}`, description, meta: {} },
});

const poll = (more: Partial<Poll> = {}): Poll => ({
  ...{ id: "7", multiple: false, expires_at: later(HOUR), expired: false },
  ...{ votes_count: 2, voters_count: 2 },
  options: [
    { title: "Tea", votes_count: 2 },
    { title: "Coffee", votes_count: 0 },
  ],
  ...more,
});

/** One post on a server that applies edits like Fedis */
class Server {
  text = "Rain by noon.";
  post: Status;
  version = 0;
  /** Decide about the next edits instead. `true` changes the post first. */
  answers: (Response | "lost" | "late")[] = [];

  constructor(more: Partial<Status> = {}) {
    this.post = status("42", { language: "en", ...more });
  }

  change(body: Changes) {
    const { status, media_ids, media_attributes, poll, ...rest } = body;
    const text = (status ?? this.text).replace("?utm_source=a", "");
    // A text that stays the same is no change.
    if (Object.keys(body).join() === "status" && text === this.text) return;
    this.text = text;
    this.post = {
      ...this.post,
      ...rest,
      edited_at: new Date(Date.UTC(2026, 0, ++this.version)).toISOString(),
      ...(media_ids && {
        media_attachments: media_attributes!.map(({ id, description }) =>
          picture(id, description),
        ),
      }),
    };
    if (poll === null) this.post.poll = null;
    else if (poll) {
      // The poll begins with its edit.
      const from = Date.parse(this.post.edited_at!) + poll.expires_in * 1000;
      this.post.poll = {
        ...{ id: "8", multiple: poll.multiple, expired: false },
        ...{ votes_count: 0, voters_count: 0 },
        expires_at: new Date(from).toISOString(),
        options: poll.options.map((title) => ({
          ...{ title, votes_count: poll.hide_totals ? null : 0 },
        })),
      };
    }
  }

  answer = ({ method, path, body }: Call): Response | Promise<Response> => {
    if (path === "/browser") return opened("b");
    if (path.startsWith("/api/v1/media/")) return empty(404);
    if (path === "/api/v1/statuses/42/source") {
      const { text, post } = this;
      return json({ id: "42", text, spoiler_text: post.spoiler_text });
    }
    if (method === "PUT") {
      const next = this.answers.shift();
      if (next instanceof Response) return next;
      if (next !== "lost") this.change(body as Changes);
      if (next) return lost();
    }
    return json(this.post);
  };
}

async function edit(server: Server) {
  const calls = serve((call) => server.answer(call));
  const api = new Connection();
  await api.open();
  await post(api, "42");
  const draft = getDraft(api);
  draft.edit(api.store.post("42")!, await source(api, "42"));
  return { api, draft, calls };
}

const sent = (calls: Call[]) =>
  calls.filter(({ method }) => method === "PUT").map(({ body }) => body);
/** The version that a page shows next to the composer */
const shown = ({ store }: Connection) => store.post("42")?.edited_at;

test("an edit begins with the post and sends only what changes", async () => {
  const server = new Server({
    ...{ visibility: "private", spoiler_text: "Weather", sensitive: true },
    mentions: [
      { id: "1", username: "alex", acct: "alex", url: "" },
      { id: "2", username: "sam", acct: "sam", url: "" },
    ],
    media_attachments: [picture("5", "Clouds"), picture("6")],
  });
  server.text = "Rain\r\nby noon.";
  const { api, draft, calls } = await edit(server);
  expect(draft).toMatchObject({
    ...{ text: "Rain\nby noon.", warned: true, warning: "Weather" },
    ...{ sensitive: true, language: "en", audience: "private", asked: false },
    ...{ offered: ["private"], recipients: [{ id: "2", acct: "sam" }] },
    empty: true,
  });
  expect(
    draft.files.list.map(({ description, step, preview }) => ({
      ...{ description, step, preview },
    })),
  ).toEqual([
    { description: "Clouds", step: "ready", preview: "https://fedis.test/s/5" },
    { description: "", step: "ready", preview: "https://fedis.test/s/6" },
  ]);
  draft.save();
  expect(hasDrafts()).toBe(false);

  draft.warned = false;
  draft.save();
  expect(hasDrafts()).toBe(true);
  expect(await draft.revise(shown(api))).toBe(true);
  expect(sent(calls)).toEqual([{ spoiler_text: "" }]);
  expect(api.store.post("42")!.spoiler_text).toBe("");
  // The next post begins as usual.
  expect(draft).toMatchObject({ text: "", edits: undefined, empty: true });
  expect(hasDrafts()).toBe(false);
  // Nobody retires a file that belongs to a post.
  expect(calls.some(({ method }) => method === "DELETE")).toBe(false);
});

test("text, language and files change each on their own", async () => {
  const { api, draft, calls } = await edit(
    new Server({ media_attachments: [picture("5"), picture("6", "Sun")] }),
  );
  draft.text = "Snow by noon.";
  draft.language = "de";
  draft.sensitive = true;
  const [first, second] = draft.files.list;
  draft.files.move(second!, -1);
  first!.description = "Clouds";
  await draft.revise(shown(api));
  expect(sent(calls)).toEqual([
    {
      ...{ status: "Snow by noon.", language: "de", sensitive: true },
      media_ids: ["6", "5"],
      media_attributes: [
        { id: "6", description: "Sun" },
        { id: "5", description: "Clouds" },
      ],
    },
  ]);
});

test("the last file can go and stays with Fedis", async () => {
  const { api, draft, calls } = await edit(
    new Server({ media_attachments: [picture("5")] }),
  );
  draft.files.remove(draft.files.list[0]!);
  expect(draft.empty).toBe(false);
  await draft.revise(shown(api));
  expect(sent(calls)).toEqual([{ media_ids: [], media_attributes: [] }]);
  expect(calls.some(({ method }) => method === "DELETE")).toBe(false);
});

test("a poll stays with its votes and its end until it changes", async () => {
  const server = new Server({ poll: poll() });
  const { api, draft, calls } = await edit(server);
  draft.text = "Tea or coffee?";
  expect(draft).toMatchObject({ asked: true, asksAnew: false });
  await draft.revise(shown(api));
  expect(sent(calls)).toEqual([{ status: "Tea or coffee?" }]);

  draft.edit(api.store.post("42")!, { text: server.text, spoiler_text: "" });
  draft.question.hidden = true;
  expect(draft).toMatchObject({ asksAnew: true, losesVotes: false });
  draft.question.choices[1] = " Coffee ";
  expect(draft.losesVotes).toBe(false);
  draft.question.choices[1] = "Milk";
  expect(draft.losesVotes).toBe(true);
  draft.question.choices[1] = "Coffee";
  draft.question.multiple = true;
  expect(draft.losesVotes).toBe(true);
  await draft.revise(shown(api));
  const { poll: asked } = sent(calls)[1] as Changes;
  expect(asked).toMatchObject({
    ...{ options: ["Tea", "Coffee"], multiple: true, hide_totals: true },
  });
  // The end stays.
  expect(asked!.expires_in).toBeGreaterThan(HOUR - 10);
  expect(asked!.expires_in).toBeLessThanOrEqual(HOUR);
});

test("a poll can go and make room for files", async () => {
  const { api, draft, calls } = await edit(new Server({ poll: poll() }));
  draft.ask();
  expect(draft).toMatchObject({ asksAnew: true, losesVotes: true });
  await draft.revise(shown(api));
  expect(sent(calls)).toEqual([{ poll: null }]);
});

test("another version stops the edit once", async () => {
  const server = new Server();
  const { api, draft, calls } = await edit(server);
  draft.text = "Snow by noon.";
  server.change({ spoiler_text: "Weather" });
  expect(await draft.revise(shown(api))).toBe(false);
  expect(sent(calls)).toEqual([]);
  expect(draft).toMatchObject({ text: "Snow by noon.", sending: false });
  // Now the page has shown the other version.
  expect(await draft.revise(shown(api))).toBe(true);
  expect(sent(calls)).toEqual([{ status: "Snow by noon." }]);
  expect(server.post.spoiler_text).toBe("Weather");
});

test("whoever has agreed to replace a version is not asked again", async () => {
  const server = new Server();
  const { api, draft, calls } = await edit(server);
  draft.text = "Snow by noon.";
  server.change({ status: "Sun" });
  await draft.revise(shown(api));
  server.answers = ["lost"];
  await expect(draft.revise(shown(api))).rejects.toThrow(Failure);
  expect(await draft.revise(shown(api))).toBe(true);
  expect(sent(calls)).toHaveLength(2);
  expect(server.text).toBe("Snow by noon.");
});

test("yet another version stops it again", async () => {
  const server = new Server();
  const { api, draft, calls } = await edit(server);
  draft.text = "Snow by noon.";
  server.change({ status: "Sun" });
  await draft.revise(shown(api));
  server.change({ status: "Wind" });
  expect(await draft.revise(shown(api))).toBe(false);
  expect(sent(calls)).toEqual([]);
});

test("an edit that arrived without an answer is not sent again", async () => {
  const server = new Server({ poll: poll() });
  const { api, draft, calls } = await edit(server);
  server.answers = ["late"];
  draft.text = "Tea or milk?";
  draft.question.choices = ["Tea", "Milk"];
  draft.question.duration = HOUR;
  await expect(draft.revise(shown(api))).rejects.toThrow(Failure);
  expect(draft.edits!.sent).toBeDefined();
  expect(draft.empty).toBe(false);
  // It was no one else, so nothing stops the next attempt.
  expect(await draft.revise(shown(api))).toBe(true);
  expect(sent(calls)).toHaveLength(1);
  expect(draft.edits).toBeUndefined();
});

test("only a text that Fedis has filtered is sent once more", async () => {
  const server = new Server({ poll: poll() });
  const { api, draft, calls } = await edit(server);
  server.answers = ["late"];
  draft.text = "Tea? https://a.test/b?utm_source=a";
  draft.question.choices = ["Tea", "Milk"];
  draft.question.duration = HOUR;
  await expect(draft.revise(shown(api))).rejects.toThrow(Failure);
  expect(await draft.revise(shown(api))).toBe(true);
  // The poll stays out, because it would begin again.
  expect(sent(calls)[1]).toEqual({
    status: "Tea? https://a.test/b?utm_source=a",
  });
  expect(server).toMatchObject({ version: 1, text: "Tea? https://a.test/b" });
});

test("a lost change of a parameter does not get lost for good", async () => {
  const server = new Server();
  server.text = "Rain https://a.test/?id=1";
  const { api, draft } = await edit(server);
  server.answers = ["lost"];
  draft.text = "Rain https://a.test/?id=2";
  await expect(draft.revise(shown(api))).rejects.toThrow(Failure);
  server.change({ spoiler_text: "Weather" });
  expect(await draft.revise(shown(api))).toBe(false);
  expect(draft.text).toBe("Rain https://a.test/?id=2");
  expect(await draft.revise(shown(api))).toBe(true);
  expect(server.text).toBe("Rain https://a.test/?id=2");
});

test("an edit that did not arrive is sent again", async () => {
  const server = new Server();
  const { api, draft, calls } = await edit(server);
  server.answers = ["lost"];
  draft.text = "Snow by noon.";
  await expect(draft.revise(shown(api))).rejects.toThrow(Failure);
  expect(await draft.revise(shown(api))).toBe(true);
  expect(sent(calls)).toEqual([
    { status: "Snow by noon." },
    { status: "Snow by noon." },
  ]);
});

test("whoever takes a lost change back does so in the post", async () => {
  const server = new Server();
  const { api, draft, calls } = await edit(server);
  server.answers = ["late"];
  draft.text = "Snow by noon.";
  await expect(draft.revise(shown(api))).rejects.toThrow(Failure);
  draft.text = "Rain by noon.";
  // It looks unchanged, but nobody knows what the post says now.
  expect(draft.empty).toBe(false);
  expect(await draft.revise(shown(api))).toBe(true);
  expect(sent(calls)[1]).toEqual({ status: "Rain by noon." });
  expect(server.text).toBe("Rain by noon.");
});

test("a lost edit is no excuse to replace the version of others", async () => {
  const server = new Server();
  const { api, draft, calls } = await edit(server);
  server.answers = ["lost"];
  draft.text = "Snow by noon.";
  await expect(draft.revise(shown(api))).rejects.toThrow(Failure);
  server.change({ status: "Sun by noon." });
  // The page has kept silent about it, because it could be the lost edit.
  await post(api, "42");
  expect(await draft.revise(shown(api))).toBe(false);
  expect(draft.edits!.sent).toBeUndefined();
  expect(sent(calls)).toHaveLength(1);
  expect(await draft.revise(shown(api))).toBe(true);
  expect(server.text).toBe("Snow by noon.");
});

test("a reload keeps an edit and what is open about it", async () => {
  const server = new Server({ media_attachments: [picture("5", "Clouds")] });
  const { api, draft, calls } = await edit(server);
  server.answers = ["late"];
  draft.text = "Snow by noon.";
  const added = { name: "a.png", kind: "image" as const, description: "" };
  draft.files.restore([...draft.files.kept, { ...added, id: "6" }], true);
  await expect(draft.revise(shown(api))).rejects.toThrow(Failure);

  const reloaded = new Connection();
  await reloaded.open();
  const next = getDraft(reloaded);
  expect(next).toMatchObject({ text: "Snow by noon.", audience: "public" });
  expect(next.files.list[0]).toMatchObject({
    ...{ step: "ready", preview: "https://fedis.test/s/5" },
  });
  // Nobody can look at the other one alone any more. The post contains it.
  await vi.waitFor(() => expect(next.files.list[1]!.step).toBe("ready"));
  expect(await next.revise(shown(reloaded))).toBe(true);
  expect(sent(calls)).toHaveLength(1);
});

test.each([
  ["refused", 422],
  ["denied", 403],
  ["limited", 429],
  ["missing", 404],
] as const)("an edit that is %s leaves nothing open", async (kind, code) => {
  const server = new Server();
  const { api, draft } = await edit(server);
  server.answers = [empty(code)];
  draft.text = "Snow by noon.";
  await expect(draft.revise(shown(api))).rejects.toMatchObject({ kind });
  expect(draft).toMatchObject({ text: "Snow by noon.", sending: false });
  expect(draft.edits!.sent).toBeUndefined();
});

test("another draft survives the end of an edit", async () => {
  const server = new Server();
  const { api, draft } = await edit(server);
  draft.text = "Snow by noon.";
  const saving = draft.revise(shown(api));
  draft.clear();
  draft.text = "A shared text";
  expect(await saving).toBe(true);
  expect(draft).toMatchObject({ text: "A shared text", edits: undefined });
});

test("the text of a post that is gone becomes a new one", async () => {
  const { draft } = await edit(
    new Server({ language: null, media_attachments: [picture("5", "Sun")] }),
  );
  expect(draft.language).toBe("");
  draft.detach();
  expect(draft).toMatchObject({
    ...{ text: "Rain by noon.", edits: undefined, language: "fr" },
    offered: [],
  });
  expect(draft.files.list[0]).toMatchObject({
    ...{ id: undefined, step: "failed", reason: "gone", published: false },
  });
  expect(hasDrafts()).toBe(true);
});

test("the poll of a post that is gone gets a new duration", async () => {
  const { draft } = await edit(new Server({ poll: poll() }));
  draft.detach();
  expect(draft.question).toMatchObject({ duration: 24 * HOUR });
  expect(draft.question.ends).toBeUndefined();
});

test("a post is gone after its deletion, also if it was gone before", async () => {
  const answers = [empty(503), empty(404), json({ id: "42" })];
  const boost = status("43", { reblog: status("42"), account: person("2") });
  serve(({ method, path }) =>
    method === "DELETE"
      ? answers.shift()!
      : path === "/browser"
        ? opened("b")
        : json(boost),
  );
  const api = new Connection();
  await api.open();
  const load = () => post(api, "43");
  await load();
  await expect(erase(api, "42")).rejects.toMatchObject({ kind: "unreachable" });
  expect(api.store.post("42")).toBeDefined();
  await erase(api, "42");
  expect(api.store.post("42")).toBeUndefined();
  expect(api.store.post("43")).toBeUndefined();
  await load();
  await erase(api, "42");
  expect(api.store.post("42")).toBeUndefined();
});

test("a draft that only opens a post gives way to anything", async () => {
  const { draft } = await edit(new Server({ poll: poll() }));
  const unchanged = (one: Draft) => one.empty;
  expect(unchanged(draft)).toBe(true);
  draft.question.duration = HOUR;
  expect(unchanged(draft)).toBe(false);
  draft.question.duration = 0;
  expect(unchanged(draft)).toBe(true);
});

test("a new file of a lost edit belongs to the post from then on", async () => {
  const server = new Server({ media_attachments: [picture("5", "Clouds")] });
  const { api, draft, calls } = await edit(server);
  draft.files.restore(
    [
      ...draft.files.kept,
      { name: "new.png", kind: "image", description: "Station", id: "6" },
    ],
    true,
  );
  server.answers = ["late", empty(422)];
  await expect(draft.revise(shown(api))).rejects.toThrow(Failure);
  draft.text = "Snow by noon.";
  await expect(draft.revise(shown(api))).rejects.toMatchObject({
    kind: "refused",
  });
  expect(sent(calls)[1]).toEqual({ status: "Snow by noon." });
  // Fedis has refused something else. No file is gone and none is looked up.
  expect(draft.files.list.map(({ published }) => published)).toEqual([
    true,
    true,
  ]);
  const looks = calls.filter(({ path }) => path === "/api/v1/media/5");
  expect(looks).toEqual([]);
  draft.clear();
  expect(calls.some(({ method }) => method === "DELETE")).toBe(false);
});
