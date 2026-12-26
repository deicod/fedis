import { beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import {
  type Call,
  empty,
  held,
  json,
  lost,
  opened,
  serve,
} from "../api/testing.ts";
import { act, comeBack, enter, follow, goOn, signOut } from "./acting.ts";
import { draftOf, hasDrafts, keepDraft, leftBehind } from "./drafts.ts";
import { notices } from "./notices.svelte.ts";

const KEY = "fedis-profile";
let browser: Map<string, string>;
/** What the browser tells the other tabs. It skips a value that stays. */
let events: StorageEvent[];
let assign: ReturnType<typeof vi.fn>;
let reload: ReturnType<typeof vi.fn>;

const changed = (newValue: string | null, key = KEY) =>
  ({ key, newValue }) as StorageEvent;
const storage = (stored: Map<string, string>, told: StorageEvent[] = []) => ({
  getItem: (key: string) => stored.get(key) ?? null,
  setItem: (key: string, value: string) => {
    if (stored.get(key) !== value) told.push(changed(value, key));
    stored.set(key, value);
  },
  removeItem: (key: string) => {
    if (stored.delete(key)) told.push(changed(null, key));
  },
});

/** Continue in another tab. All share what the browser stores. */
function useTab(stored = new Map<string, string>()): Map<string, string> {
  vi.stubGlobal("sessionStorage", storage(stored));
  return stored;
}

beforeEach(() => {
  browser = new Map();
  events = [];
  assign = vi.fn();
  reload = vi.fn();
  vi.stubGlobal("localStorage", storage(browser, events));
  vi.stubGlobal("location", { assign, reload });
  useTab();
  notices.close();
  return () => vi.unstubAllGlobals();
});

const choice = async () => {
  const { profiles } = await opened("unused").json();
  return json({ profiles });
};
const asked = (calls: Call[]) => calls.map(({ body }) => body?.["membership"]);
/** Answer like a person with the profiles 1 and 3. */
const twoProfiles = () =>
  serve(({ body }) => {
    if (body!["action"] === "forget") return empty(204);
    const membership = body!["membership"] as string | undefined;
    if (!membership) return choice();
    return ["1", "3"].includes(membership)
      ? opened("bearer", membership)
      : empty(404);
  });
const shown = (persisted: boolean) => ({ persisted }) as PageTransitionEvent;

test("the choice of a profile lasts and each tab keeps its own", async () => {
  const calls = twoProfiles();
  const first = useTab();
  const api = new Connection();
  await enter(api);
  expect(api.session).toMatchObject({ profiles: [{}, {}] });
  expect(api.session!.acting).toBeUndefined();
  const [one, three] = api.session!.profiles;
  await act(api, one!);
  expect(notices.current?.text).toBe("You now act for @person1.");

  // A new tab starts with the last choice and can make another.
  const second = useTab();
  const other = new Connection();
  await enter(other);
  await act(other, three!);
  expect(browser).toEqual(new Map([[KEY, "3"]]));
  expect(asked(calls)).toEqual([undefined, "1", "1", "3"]);

  for (const [tab, membership] of [
    [first, "1"],
    [second, "3"],
  ] as const) {
    useTab(tab);
    const reloaded = new Connection();
    await enter(reloaded);
    expect(reloaded.session!.acting!.membership).toBe(membership);
  }
});

test("a profile out of reach leads back to the choice", async () => {
  browser.set(KEY, "9");
  const calls = twoProfiles();
  const api = new Connection();
  await enter(api);
  expect(api.session!.acting).toBeUndefined();
  expect(asked(calls)).toEqual(["9", undefined]);
  expect(browser.get(KEY)).toBe("undecided");
  await enter(api);
  expect(asked(calls)).toEqual(["9", undefined, undefined]);

  const [profile] = api.session!.profiles;
  await act(api, { ...profile!, membership: "9" });
  expect(notices.current?.text).toMatch("no longer use this profile");
  expect(api.session!.acting).toBeUndefined();
});

test("signing out reaches every tab and every page of the past", async () => {
  const calls = twoProfiles();
  browser.set(KEY, "1");
  const mine = useTab();
  const [api, other] = [new Connection(), new Connection()];
  await enter(api);
  await enter(other);
  await signOut(api);
  expect(api.session).toBeUndefined();
  expect(mine).toHaveLength(0);
  expect(browser).toEqual(new Map([[KEY, ""]]));
  expect(assign).toHaveBeenCalledWith("/");
  expect(notices.current?.text).toBe("You signed out of this browser.");

  const { store } = other;
  useTab(new Map([[KEY, "1"]]));
  follow(other, changed("", "fedis-scheme"));
  expect(other.session).toBeDefined();
  follow(other, changed(""));
  expect(other.session).toBeUndefined();
  expect(other.reason?.kind).toBe("signed-out");
  expect(other.store).not.toBe(store);
  expect(calls).toHaveLength(3);

  // The browser kept this page while another one signed out.
  browser.set(KEY, "1");
  const past = new Connection();
  await enter(past);
  comeBack(past, shown(true));
  expect(reload).not.toHaveBeenCalled();
  browser.set(KEY, "");
  comeBack(past, shown(false));
  expect(past.session).toBeDefined();
  comeBack(past, shown(true));
  expect(past.session).toBeUndefined();
  expect(reload).toHaveBeenCalledOnce();
});

test("a failed sign-out changes nothing", async () => {
  browser.set(KEY, "1");
  let online = true;
  serve(() => (online ? opened("bearer") : lost()));
  const api = new Connection();
  await enter(api);
  online = false;
  await signOut(api);
  expect(api.session!.acting!.membership).toBe("1");
  expect(browser.get(KEY)).toBe("1");
  expect(assign).not.toHaveBeenCalled();
  expect(notices.current?.text).toBe("Fedis isn't answering.");
});

test("a visitor's tab joins a sign-in but no tab follows a profile", async () => {
  const visitor = new Connection();
  let calls = serve(() => empty(204));
  await enter(visitor);
  expect(browser).toHaveLength(0);
  // Signing in again after the grant has ended returns to the same profile.
  browser.set(KEY, "1");
  await enter(visitor);
  expect(browser).toEqual(new Map([[KEY, "1"]]));

  calls = twoProfiles();
  browser.set(KEY, "3");
  follow(visitor, changed("3"));
  await vi.waitFor(() => expect(visitor.session).toBeDefined());
  expect(visitor.session!.acting!.membership).toBe("3");
  follow(visitor, changed("1"));
  follow(visitor, changed(null));
  expect(visitor.session!.acting!.membership).toBe("3");
  expect(calls).toHaveLength(1);
});

test("every sign-in reaches the tabs of visitors", async () => {
  for (const [stored, membership] of [
    ["", undefined],
    ["undecided", undefined],
    ["1", "1"],
  ] as const) {
    browser.set(KEY, stored);
    useTab();
    const visitor = new Connection();
    serve(() => empty(204));
    await enter(visitor);
    twoProfiles();
    events.length = 0;
    await enter(new Connection(), true);
    expect(events.length).toBeGreaterThan(0);

    useTab();
    const told = events.splice(0);
    told.forEach((event) => follow(visitor, event));
    await vi.waitFor(() => expect(visitor.session).toBeDefined());
    expect(visitor.session!.acting?.membership).toBe(membership);
    // They do not answer each other.
    expect(events).toHaveLength(0);
    // The page of a past visit still matches.
    comeBack(visitor, shown(true));
    expect(reload).not.toHaveBeenCalled();
  }
});

test("news from another tab waits for no answer and spoils none", async () => {
  const api = new Connection();
  let answer = held();
  serve(() => answer.reply);
  const started = enter(api);
  // The answer on its way already knows the sign-in.
  follow(api, changed("1"));
  answer.release(opened("bearer"));
  await started;
  expect(api.session!.acting!.membership).toBe("1");
  expect(api.changing).toBe(false);

  api.end();
  answer = held();
  serve(() => answer.reply);
  const late = enter(api).catch((error: Error) => error.name);
  follow(api, changed(""));
  answer.release(opened("bearer"));
  expect(await late).toBe("AbortError");
  expect(api.session).toBeUndefined();
  expect(api.changing).toBe(false);
});

test("the back button brings no other profile back", async () => {
  twoProfiles();
  const before = new Connection();
  await enter(before);
  const [one, three] = before.session!.profiles;
  await act(before, one!);
  comeBack(before, shown(true));
  // Another tab may act for whom it likes.
  browser.set(KEY, "3");
  comeBack(before, shown(true));
  expect(reload).not.toHaveBeenCalled();

  // Without the Navigation API the next page has its own connection.
  const after = new Connection();
  await enter(after);
  await act(after, three!);
  comeBack(before, shown(true));
  expect(before.session).toBeUndefined();
  expect(reload).toHaveBeenCalledOnce();
});

test("a browser without storage asks in each tab", async () => {
  const blocked = () => {
    throw new DOMException("Blocked", "SecurityError");
  };
  const none = { getItem: blocked, setItem: blocked, removeItem: blocked };
  vi.stubGlobal("localStorage", none);
  vi.stubGlobal("sessionStorage", none);
  twoProfiles();
  const api = new Connection();
  await enter(api);
  await act(api, api.session!.profiles[1]!);
  expect(api.session!.acting!.membership).toBe("3");
  // Nobody can tell whether it is still signed in, so ask the server.
  comeBack(api, shown(true));
  expect(reload).toHaveBeenCalledOnce();
});

test("signing out anywhere in this browser removes unsent texts", async () => {
  const api = new Connection();
  serve(({ body }) =>
    body!["action"] === "forget" ? empty(204) : opened("one"),
  );
  await enter(api);
  keepDraft("1", { text: "Rain" });
  await signOut(api);
  expect(hasDrafts()).toBe(false);

  await enter(api);
  keepDraft("1", { text: "Rain" });
  follow(api, changed(""));
  expect(hasDrafts()).toBe(false);

  // The sign-in of this tab had already ended by itself.
  keepDraft("1", { text: "Rain" });
  follow(api, changed(""));
  expect(hasDrafts()).toBe(false);

  // This tab was closed in the meantime and has come back.
  keepDraft("1", { text: "Rain" });
  browser.set(KEY, "");
  serve(() => empty(204));
  await enter(new Connection());
  expect(hasDrafts()).toBe(false);
});

test("a text waits for the next sign-in, but not for another person", async () => {
  keepDraft("1", { text: "Rain" });
  keepDraft("8", { text: "Sun" });
  browser.set(KEY, "1");
  serve(() => empty(204));
  await enter(new Connection());
  expect(draftOf("8")).toEqual({ text: "Sun" });
  serve(() => opened("one"));
  await enter(new Connection());
  expect(draftOf("1")).toEqual({ text: "Rain" });
  expect(draftOf("8")).toBeUndefined();
});

test("a text for a lost profile stays with the person who wrote it", async () => {
  const writer = { profile: "team", memberships: ["8", "3"] };
  const draft = { text: "Rain", warned: true, warning: "Wet", writer };
  const left = [{ membership: "8", profile: "team", text: "Wet\n\nRain" }];
  keepDraft("8", draft);
  expect(leftBehind(["8", "3"])).toEqual([]);
  serve(() => opened("one"));
  await enter(new Connection());
  expect(leftBehind(["1", "3"])).toEqual(left);

  // Somebody else has signed in after this sign-in had ended by itself.
  keepDraft("8", { ...draft, writer: { ...writer, memberships: ["8", "9"] } });
  await enter(new Connection());
  expect(hasDrafts()).toBe(false);
});

test("a draft lists whatever somebody has typed", () => {
  const writer = { profile: "team", memberships: ["8"] };
  const question = { choices: ["Tea", " ", "Milk"] };
  keepDraft("8", { ...{ writer, question, text: "", warning: "Old" } });
  expect(leftBehind([])[0]!.text).toBe("");
  keepDraft("8", { ...{ writer, question, text: "Drink?", asked: true } });
  expect(leftBehind([])[0]!.text).toBe("Drink?\n\nTea\n\nMilk");
});

test("whoever leaves a team goes on with what is left", async () => {
  const api = new Connection();
  const calls = twoProfiles();
  browser.set(KEY, "1");
  await enter(api);
  expect(api.session?.acting?.membership).toBe("1");
  await goOn(api, "You have left.");
  expect(asked(calls)).toEqual(["1", undefined]);
  expect(browser.get(KEY)).toBe("undecided");
  expect(notices.current?.text).toBe("You have left.");
});
