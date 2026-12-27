import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import type { Failure } from "../api/failure.ts";
import { Desk, type Page, type Rule } from "../api/staff.ts";
import {
  type Call,
  empty,
  held,
  json,
  lost,
  opened,
  person,
  serve,
} from "../api/testing.ts";
import { excess, flaws, handle, Instance } from "./instance.svelte.ts";

const PAGE = "/api/v1/admin/instance";
const RULES = "/api/v1/admin/rules";

/** What Fedis has */
let page: Page;
let rules: Rule[];
let next: number;
/** Whether the last login is fresh enough */
let fresh: boolean;
/** The staff bearers that still count */
let bearers: string[];
let calls: Call[] = [];
let instead: (call: Call) => Response | Promise<Response> | undefined;

let api: Connection;
let asked: number;
/** What the person does when asked for a login */
let answer: () => Promise<boolean>;
let desk: Desk;
let instance: Instance;

beforeEach(async () => {
  page = {
    ...{ title: "Ours", description: "", extended_description: "" },
    ...{ privacy_policy: "", contact_email: "", contact_account: "" },
    ...{ languages: ["de"], registrations: false, revision: 1 },
    ...{ updated_at: null, updated_by: null, mail_delivery: true },
  };
  rules = [
    { id: "1", text: "Be kind", revision: 1 },
    { id: "2", text: "No ads", revision: 4 },
  ];
  [next, fresh, bearers, asked] = [3, true, [], 0];
  instead = () => undefined;
  vi.stubGlobal("location", { host: "fedis.test" });
  calls = serve((call) => instead(call) ?? respond(call));
  api = new Connection();
  await api.open("1");
  answer = async () => {
    fresh = true;
    return desk.enter();
  };
  desk = new Desk(api, () => {
    asked++;
    return answer();
  });
  instance = new Instance(desk);
  await instance.load({ quiet: true });
  calls.length = 0;
});
afterEach(() => vi.unstubAllGlobals());

/** Do what Fedis does. */
function respond({ method, path, body, bearer, headers }: Call): Response {
  if (path === "/session") return new Response('name="csrf" value="token"');
  if (path === "/browser") {
    if (body!["action"] !== "elevate") return opened("client");
    if (!fresh) return empty(403);
    bearers.push(`staff${bearers.length}`);
    return json({ access_token: bearers.at(-1), expires_in: 1800 });
  }
  if (!bearers.includes(bearer!)) return empty(401);
  if (path === PAGE) {
    if (method === "GET") return json(page);
    const expected = headers.get("X-Instance-Revision");
    if (expected !== String(page.revision)) return empty(409);
    if (body!["contact_account"] === "nobody") return empty(422);
    page = { ...page, ...body, revision: page.revision + 1 };
    return json(page);
  }
  if (path === RULES) {
    if (method === "GET") return json(rules);
    if (rules.length >= 50) return empty(422);
    const rule = { id: `${next++}`, text: body!["text"] as string };
    rules = [...rules, { ...rule, revision: 1 }];
    return json(rules.at(-1));
  }
  const rule = rules.find(({ id }) => path === `${RULES}/${id}`);
  if (!rule) return empty(409);
  if (headers.get("X-Rule-Revision") !== String(rule.revision)) {
    return empty(409);
  }
  const text = method === "DELETE" ? rule.text : (body!["text"] as string);
  const after = { ...rule, text, revision: rule.revision + 1 };
  rules =
    method === "DELETE"
      ? rules.filter((one) => one !== rule)
      : rules.map((one) => (one === rule ? after : one));
  return json(after);
}

const sent = (method: string) =>
  calls.filter((call) => call.method === method && call.path !== "/browser");
const colleague = (change: Partial<Page>) =>
  (page = { ...page, ...change, revision: page.revision + 1 });

test("a page that opens uses a fresh login and asks for no other", async () => {
  expect(instance.page).toEqual(page);
  expect(instance.rows).toEqual(rules);
  // Another page of this tab does without another login.
  const other = new Instance(new Desk(api, () => Promise.resolve(false)));
  fresh = false;
  await other.load({ quiet: true });
  expect(other.page).toEqual(page);

  bearers = [];
  await expect(instance.load({ quiet: true })).rejects.toMatchObject({
    name: "AbortError",
  });
  expect(asked).toBe(0);
  await instance.load({});
  expect(asked).toBe(1);
});

test("another profile and a sign-out leave no staff bearer", async () => {
  fresh = false;
  await api.open("1");
  await expect(
    new Instance(new Desk(api, () => Promise.resolve(false))).load({}),
  ).rejects.toMatchObject({ name: "AbortError" });
  expect(calls.some(({ path }) => path === PAGE)).toBe(false);
});

test("only the staff bearer reaches the staff API", async () => {
  instance.set("title", "New");
  await instance.save();
  for (const call of calls.filter(({ path }) => path.includes("admin"))) {
    expect(call.bearer).toBe("staff0");
    expect(call.credentials).toBe("omit");
  }
});

test("a bearer that ends while typing costs a login, but no text", async () => {
  instance.set("title", "New");
  bearers = [];
  fresh = false;
  // Somebody closes the question first.
  answer = () => Promise.resolve(false);
  await expect(instance.save()).rejects.toMatchObject({ name: "AbortError" });
  expect(instance.get("title")).toBe("New");
  expect(instance.changed).toEqual(["title"]);
  expect(instance.busy).toBe(false);
  expect(page.title).toBe("Ours");

  answer = async () => {
    fresh = true;
    return desk.enter();
  };
  expect(await instance.save()).toBe(true);
  expect(asked).toBe(2);
  expect(page.title).toBe("New");
});

test("a bearer that ends right before the change repeats it once", async () => {
  instance.set("title", "New");
  let ended = false;
  instead = ({ method }) => {
    if (method !== "PATCH" || ended) return undefined;
    ended = true;
    bearers = [];
    return empty(401);
  };
  expect(await instance.save()).toBe(true);
  expect(asked).toBe(0);
  expect(sent("PATCH")).toHaveLength(2);
  expect(page).toMatchObject({ title: "New", revision: 2 });
});

test("a bearer that Fedis never accepts does not repeat forever", async () => {
  instance.set("title", "New");
  instead = ({ path }) => (path === PAGE ? empty(401) : undefined);
  await expect(instance.save()).rejects.toMatchObject({ kind: "expired" });
  expect(calls.filter(({ path }) => path === PAGE)).toHaveLength(2);
  expect(instance.get("title")).toBe("New");
});

test("staff whose rights have changed read why and keep the text", async () => {
  instance.set("title", "New");
  instead = ({ path }) => (path === PAGE ? empty(403) : undefined);
  await expect(instance.save()).rejects.toMatchObject({ kind: "denied" });
  expect(instance.get("title")).toBe("New");
});

test("a change contains nothing else and names the revision", async () => {
  expect(instance.changed).toEqual([]);
  instance.set("title", "New");
  instance.set("description", "Short");
  instance.set("description", "");
  instance.set("languages", ["de", "en"]);
  expect(instance.changed).toEqual(["title", "languages"]);
  colleague({ privacy_policy: "Theirs" });
  expect(await instance.save()).toBe(true);
  const [change] = sent("PATCH");
  expect(change!.body).toEqual({ title: "New", languages: ["de", "en"] });
  expect(change!.headers.get("X-Instance-Revision")).toBe("2");
  expect(instance.changed).toEqual([]);
  // What a colleague has changed meanwhile is on screen as well.
  expect(instance.get("privacy_policy")).toBe("Theirs");
});

test("two people who change the same setting notice each other", async () => {
  instance.set("title", "Mine");
  instance.set("description", "Mine as well");
  colleague({ title: "Theirs" });
  expect(await instance.save()).toBe(false);
  expect(instance.newer).toEqual(["title"]);
  expect(sent("PATCH")).toHaveLength(0);
  expect(instance.get("title")).toBe("Mine");

  // They can take over the other version and return to their own.
  const mine = instance.drop(["title"]);
  expect(instance.get("title")).toBe("Theirs");
  expect(instance.newer).toEqual([]);
  instance.restore(mine);
  expect(await instance.save()).toBe(true);
  expect(page).toMatchObject({ title: "Mine", description: "Mine as well" });

  // One more change in between asks again.
  instance.set("title", "Mine again");
  colleague({ title: "Second" });
  expect(await instance.save()).toBe(false);
  colleague({ title: "Third" });
  expect(await instance.save()).toBe(false);
  expect(await instance.save()).toBe(true);
  expect(page.title).toBe("Mine again");
});

test("a change between reading and saving is compared as well", async () => {
  let late: Partial<Page> | undefined = { description: "Theirs" };
  instead = ({ method }) => {
    if (method !== "PATCH" || !late) return undefined;
    colleague(late);
    late = undefined;
    return undefined;
  };
  instance.set("title", "Mine");
  expect(await instance.save()).toBe(true);
  expect(page).toMatchObject({ title: "Mine", description: "Theirs" });

  late = { title: "Theirs" };
  instance.set("title", "Mine again");
  expect(await instance.save()).toBe(false);
  expect(instance.newer).toEqual(["title"]);
  expect(page.title).toBe("Theirs");
});

test("a lost answer does not look like a colleague", async () => {
  instance.set("title", " New ");
  instance.set("contact_account", "@Alex@FEDIS.test");
  instead = (call) => {
    if (call.method !== "PATCH") return undefined;
    // Fedis stores it without spaces and in lower case.
    colleague({ title: "New", contact_account: "alex" });
    return lost();
  };
  await expect(instance.save()).rejects.toMatchObject({ kind: "unreachable" });
  expect(instance.changed).toHaveLength(2);
  instead = () => undefined;
  expect(await instance.save()).toBe(true);
  expect(sent("PATCH")).toHaveLength(1);
  expect(instance.newer).toEqual([]);
  expect(instance.get("contact_account")).toBe("alex");
});

test("whoever goes on after a lost answer meets no colleague", async () => {
  const arrives = (call: Call) =>
    call.method === "PATCH" ? (respond(call), lost()) : undefined;
  instead = arrives;
  const [kind] = instance.rows;
  instance.set("title", "One");
  instance.write(kind!, "One");
  await expect(instance.save()).rejects.toThrow();
  await expect(instance.saveRule(kind!)).rejects.toThrow();
  instead = () => undefined;
  instance.set("title", "Two");
  instance.write(kind!, "Two");
  expect(await instance.save()).toBe(true);
  expect(await instance.saveRule(kind!)).toBe(true);
  expect([page.title, rules[0]!.text]).toEqual(["Two", "Two"]);

  // A colleague after that is still one.
  instead = arrives;
  instance.set("title", "Three");
  instance.write(kind!, "Three");
  await expect(instance.save()).rejects.toThrow();
  await expect(instance.saveRule(kind!)).rejects.toThrow();
  instead = () => undefined;
  colleague({ title: "Theirs" });
  rules = [{ id: "1", text: "Theirs", revision: 9 }, rules[1]!];
  instance.set("title", "Four");
  instance.write(kind!, "Four");
  expect(await instance.save()).toBe(false);
  expect(await instance.saveRule(kind!)).toBe(false);
  expect([page.title, rules[0]!.text]).toEqual(["Theirs", "Theirs"]);
});

test("refused values stay in their fields", async () => {
  instance.set("contact_account", "nobody");
  await expect(instance.save()).rejects.toMatchObject({ kind: "refused" });
  expect(sent("PATCH")).toHaveLength(1);
  expect(instance.changed).toEqual(["contact_account"]);
});

test("whoever goes on typing keeps that text", async () => {
  const { reply, release } = held();
  instead = ({ method }) => (method === "PATCH" ? reply : undefined);
  instance.set("title", "New");
  const saving = instance.save();
  await vi.waitFor(() => expect(sent("PATCH")).toHaveLength(1));
  expect(instance.busy).toBe(true);
  instance.set("title", "Newer");
  release(json(colleague({ title: "New" })));
  expect(await saving).toBe(true);
  expect(instance.get("title")).toBe("Newer");
  expect(instance.changed).toEqual(["title"]);
  instead = () => undefined;
  // The own change is no reason to ask.
  expect(await instance.save()).toBe(true);
  expect(page.title).toBe("Newer");
});

test("sign-up opens whatever else has changed", async () => {
  colleague({ title: "Theirs", updated_by: person("2") });
  await instance.open(true);
  expect(sent("PATCH")[0]!.body).toEqual({ registrations: true });
  expect(page).toMatchObject({ title: "Theirs", registrations: true });
  // It is open already.
  await instance.open(true);
  expect(sent("PATCH")).toHaveLength(1);
  // The answer can get lost here as well.
  instead = (call) =>
    call.method === "PATCH" ? (respond(call), lost()) : undefined;
  await expect(instance.open(false)).rejects.toThrow();
  instead = () => undefined;
  await instance.open(false);
  expect(sent("PATCH")).toHaveLength(2);
  expect(page.registrations).toBe(false);
});

test("a rule changes with its revision", async () => {
  const [, ads] = instance.rows;
  instance.write(ads!, "No advertising");
  expect(instance.rows[1]).toMatchObject({ draft: { text: "No advertising" } });
  expect(await instance.saveRule(ads!)).toBe(true);
  const [change] = sent("PATCH");
  expect(change!.path).toBe(`${RULES}/2`);
  expect(change!.headers.get("X-Rule-Revision")).toBe("4");
  expect(instance.rows).toEqual(rules);
  instance.write(ads!, "Something");
  instance.write(ads!);
  expect(instance.rows).toEqual(rules);
});

test("a rule that a colleague has changed shows both versions", async () => {
  const [kind] = instance.rows;
  instance.write(kind!, "Be nice");
  rules = [{ id: "1", text: "Be polite", revision: 2 }, rules[1]!];
  expect(await instance.saveRule(kind!)).toBe(false);
  expect(instance.rows[0]).toEqual({
    ...rules[0],
    draft: { text: "Be nice", revision: 2, newer: true },
  });
  expect(rules[0]!.text).toBe("Be polite");
  expect(await instance.saveRule(kind!)).toBe(true);
  expect(rules[0]!.text).toBe("Be nice");
});

test("a rule that Fedis refuses is nobody else's work", async () => {
  const [kind] = instance.rows;
  instance.write(kind!, "Be\u0007nice");
  instead = ({ method }) => (method === "PATCH" ? empty(422) : undefined);
  await expect(instance.saveRule(kind!)).rejects.toMatchObject({
    kind: "refused",
  });
  expect(instance.rows[0]!.draft).toEqual({
    text: "Be\u0007nice",
    revision: 1,
  });
});

test("whoever goes on writing a rule keeps that text", async () => {
  const [kind] = instance.rows;
  const { reply, release } = held();
  instead = ({ method }) => (method === "PATCH" ? reply : undefined);
  instance.write(kind!, "Be nice");
  const saving = instance.saveRule(kind!);
  await vi.waitFor(() => expect(sent("PATCH")).toHaveLength(1));
  instance.write(kind!, "Be nice to all");
  release(json({ id: "1", text: "Be nice", revision: 2 }));
  expect(await saving).toBe(true);
  expect(instance.rows[0]).toMatchObject({
    text: "Be nice",
    draft: { text: "Be nice to all", revision: 2, newer: false },
  });
});

test("a retired rule keeps the text of whoever was editing it", async () => {
  const [kind] = instance.rows;
  instance.write(kind!, "Be nice");
  rules = [rules[1]!];
  expect(await instance.saveRule(kind!)).toBe(false);
  const row = instance.rows.find(({ gone }) => gone)!;
  expect(row).toMatchObject({ id: "1", draft: { text: "Be nice" } });
  expect(instance.rules).toEqual(rules);
  await instance.addAgain(row);
  expect(rules.map(({ text }) => text)).toEqual(["No ads", "Be nice"]);
  expect(instance.rows).toEqual(rules);
});

test("whoever goes on writing a retired rule keeps that text", async () => {
  const [kind] = instance.rows;
  instance.write(kind!, "Be nice");
  rules = [rules[1]!];
  expect(await instance.saveRule(kind!)).toBe(false);
  const { reply, release } = held();
  instead = ({ method }) => (method === "POST" ? reply : undefined);
  const adding = instance.addAgain(instance.rows.at(-1)!);
  await vi.waitFor(() => expect(sent("POST")).toHaveLength(1));
  instance.write(kind!, "Be nice to all");
  const added = { id: "3", text: "Be nice", revision: 1 };
  release(json(added));
  await adding;
  // The rest of the text belongs to the rule that exists now.
  expect(instance.rows).toEqual([
    rules[0],
    { ...added, draft: { text: "Be nice to all", revision: 1 } },
  ]);
  instead = () => undefined;
  rules = [...rules, added];
  expect(await instance.saveRule(instance.rows[1]!)).toBe(true);
  expect(rules.map(({ text }) => text)).toEqual(["No ads", "Be nice to all"]);
});

test("a lost answer about a rule never leads to a second one", async () => {
  const arrives = (call: Call) =>
    call.method === "GET" || !call.path.includes("admin")
      ? undefined
      : (respond(call), lost());
  instead = arrives;
  await expect(instance.addRule("One ")).rejects.toMatchObject({
    kind: "unreachable",
  });
  instead = () => undefined;
  await instance.addRule("One");
  expect(rules.map(({ text }) => text)).toEqual(["Be kind", "No ads", "One"]);
  expect(instance.rules).toEqual(rules);
  // The same words on purpose are another rule.
  await instance.addRule("One");
  expect(rules).toHaveLength(4);

  // One that has not arrived is sent again, even next to the same words.
  for (const count of [1, 2]) {
    instead = ({ method }) => (method === "POST" ? lost() : undefined);
    await expect(instance.addRule("Two")).rejects.toThrow();
    instead = () => undefined;
    await instance.addRule("Two");
    expect(rules.filter(({ text }) => text === "Two")).toHaveLength(count);
  }

  const [kind, ads] = instance.rows;
  instance.write(kind!, "Be nice ");
  instead = arrives;
  await expect(instance.saveRule(kind!)).rejects.toThrow();
  await expect(instance.retire(ads!)).rejects.toThrow();
  instead = () => undefined;
  expect(await instance.saveRule(kind!)).toBe(true);
  expect(await instance.retire(ads!)).toBe(true);
  expect(instance.rows).toEqual(rules);
});

test("a lost answer waits for its own form", async () => {
  const arrives = (call: Call) =>
    ["POST", "PATCH"].includes(call.method) && call.path.includes("admin")
      ? (respond(call), lost())
      : undefined;
  const [kind] = instance.rows;
  instance.write(kind!, "Be nice");
  rules = [rules[1]!];
  expect(await instance.saveRule(kind!)).toBe(false);
  instead = arrives;
  await expect(instance.addRule("One")).rejects.toThrow();
  instead = () => undefined;
  // The other form goes first.
  await instance.addAgain(instance.rows.at(-1)!);
  await instance.addRule("One");
  expect(rules.map(({ text }) => text)).toEqual(["No ads", "One", "Be nice"]);
  // Several can be lost at once, whatever their text is.
  instead = arrives;
  await expect(instance.addRule("constructor")).rejects.toThrow();
  await expect(instance.addRule("Two")).rejects.toThrow();
  instead = () => undefined;
  await instance.addRule("constructor");
  await instance.addRule("Two");
  expect(rules).toHaveLength(5);

  // The switch for sign-up does not make a colleague of the own name either.
  instance.set("title", "One");
  instead = arrives;
  await expect(instance.save()).rejects.toThrow();
  instead = () => undefined;
  await instance.open(true);
  instance.set("title", "Two");
  expect(await instance.save()).toBe(true);
  expect(page).toMatchObject({ title: "Two", registrations: true });

  // What has never arrived is forgotten with the next change.
  instance.set("title", "Lost");
  instead = ({ method }) => (method === "PATCH" ? lost() : undefined);
  await expect(instance.save()).rejects.toThrow();
  instead = () => undefined;
  instance.set("title", "Three");
  expect(await instance.save()).toBe(true);
  instance.set("title", "Four");
  colleague({ title: "Lost" });
  expect(await instance.save()).toBe(false);
});

test("nobody retires a rule that has just changed", async () => {
  const [kind, ads] = instance.rows;
  rules = [{ ...rules[0]!, text: "Be polite", revision: 2 }, rules[1]!];
  expect(await instance.retire(kind!)).toBe(false);
  expect(instance.rows[0]!.text).toBe("Be polite");
  expect(rules).toHaveLength(2);
  expect(await instance.retire(ads!)).toBe(true);
  expect(instance.rows).toEqual(rules);
});

test("the last free rule can go to a colleague", async () => {
  expect(instance.full).toBe(false);
  rules = Array.from({ length: 50 }, (_, n) => ({
    ...{ id: `${n + 1}`, text: `Rule ${n}`, revision: 1 },
  }));
  const failed = await instance.addRule("One").catch((error: Failure) => error);
  expect(failed).toMatchObject({ kind: "refused" });
  expect(instance.full).toBe(true);
});

test("the limits are those of Fedis", () => {
  const texts = {
    ...{ title: "", description: "", extended_description: "" },
    ...{ privacy_policy: "", contact_email: "" },
  };
  expect(flaws(texts)).toEqual({});
  expect(flaws({ ...texts, title: ` ${"🙂".repeat(100)} ` })).toEqual({});
  expect(flaws({ ...texts, title: "a".repeat(103) })).toEqual({ title: 3 });
  for (const good of ["help@one.test", " a.b+c@xn--bcher-kva.example "]) {
    expect(flaws({ ...texts, contact_email: good }), good).toEqual({});
  }
  for (const bad of [
    ...["help", "help@localhost", "a b@one.test", "a@b@one.test"],
    ...["a@127.0.0.1", "a@one.test?cc=b.test", "a,b@one.test", "ä@one.test"],
  ]) {
    const found = flaws({ ...texts, contact_email: bad });
    expect(found, bad).toEqual({ contact_email: "address" });
  }
  expect(excess(` ${"a".repeat(1000)}\n`)).toBe(0);
  expect(excess("a".repeat(1001))).toBe(1);
});

test("a handle can name this server and no other", () => {
  expect(handle(" @Alex ")).toBe("alex");
  expect(handle("alex@Fedis.test")).toBe("alex");
  expect(handle("@alex@peer.test")).toBe("alex@peer.test");
  expect(handle("a@fedis.test@fedis.test")).toBe("a@fedis.test@fedis.test");
});
