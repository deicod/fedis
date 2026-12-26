import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { empty, held, json, lost, serve } from "../api/testing.ts";
import { Access } from "./access.svelte.ts";

/** One browser with a session, as Fedis would answer it */
let token: string;
let complete: boolean;
let left: { passkey: boolean; seconds: number } | null;
let owner: string;
let keys: { id: string; name: string | null; created_at: null }[];
let answers: Record<string, () => Response | Promise<Response>>;
let calls: ReturnType<typeof serve>;
const ask = vi.fn<(passkey: boolean) => Promise<boolean>>();
let access: Access;

/** Somebody completes a login. */
function login(passkey = true) {
  token += "+";
  complete = true;
  left = { passkey, seconds: 299 };
}

const actions = () =>
  calls.filter((c) => c.body).map((c) => c.body!["action"] as string);

beforeEach(() => {
  vi.useFakeTimers();
  [token, complete, left, owner, keys, answers] = [
    "t",
    true,
    null,
    "alex",
    [],
    {},
  ];
  calls = serve(({ path, headers, body }) => {
    if (path === "/session") {
      const label = complete ? "Signed in" : "Signed out";
      return new Response(
        `<p>${label}</p><input name="csrf" value="${token}">`,
      );
    }
    if (headers.get("X-CSRF-Token") !== token) return empty(403);
    const action = body!["action"] as string;
    if (answers[action]) return answers[action]();
    if (action === "list") {
      if (owner !== "alex") {
        complete = false;
        return empty(403);
      }
      const nothing = { browsers: [], security_keys: [], apps: [] };
      const email = "alex@fedis.test";
      return json({ ...nothing, email, confirmed: left, passkeys: keys });
    }
    if (!left) return empty(403);
    return action === "codes" ? json({ codes: ["one"] }) : empty(204);
  });
  ask.mockReset().mockImplementation(async () => {
    login();
    return access.read();
  });
  access = new Access(ask);
  return () => vi.useRealTimers();
});
afterEach(() => vi.unstubAllGlobals());

test("a fresh login needs no question, and an old one only one", async () => {
  login();
  expect(await access.read()).toBe(true);
  // Both answers belong to one session.
  expect(calls.map((c) => c.path)).toEqual(["/session", "/access"]);
  await access.change({ action: "end_browsers" });
  expect(ask).not.toHaveBeenCalled();

  // Fedis stops permitting changes a moment before this page does.
  left = null;
  expect(await access.codes()).toEqual(["one"]);
  expect(ask).toHaveBeenCalledOnce();
  expect(actions().filter((action) => action === "codes")).toHaveLength(2);
});

test("whoever closes the question changes nothing", async () => {
  login();
  await access.read();
  left = null;
  await access.read();
  ask.mockResolvedValue(false);
  await expect(access.codes()).rejects.toHaveProperty("name", "AbortError");
  expect(actions()).not.toContain("codes");
});

test("the time that is left counts from the last answer", async () => {
  login();
  await access.read();
  vi.advanceTimersByTime(150_000);
  left!.seconds = 149;
  await access.change({ action: "remove_password" });
  expect(ask).not.toHaveBeenCalled();
  // Taking up an app needs three minutes.
  await access.stage("a synthetic password");
  expect(ask).toHaveBeenCalledExactlyOnceWith(true);
});

test("only a passkey permits a password", async () => {
  login(false);
  await access.read();
  await access.codes();
  expect(ask).not.toHaveBeenCalled();
  await access.stage("a synthetic password");
  expect(ask).toHaveBeenCalledExactlyOnceWith(true);
});

test("a login in another tab replaces the question", async () => {
  await access.read();
  login();
  await access.change({ action: "end_browsers" });
  expect(ask).not.toHaveBeenCalled();
});

test("a login of somebody else beside this page never gets the change", async () => {
  login();
  await access.read();
  login();
  owner = "jo";
  ask.mockResolvedValue(false);
  await expect(access.codes()).rejects.toHaveProperty("name", "AbortError");
  // The old token did not fit the session of Jo, and `list` ended it.
  const sent = calls.filter((c) => c.body?.["action"] === "codes");
  expect(sent.map((c) => c.headers.get("X-CSRF-Token"))).toEqual(["t+"]);
  expect(ask).toHaveBeenCalledOnce();
  expect(access.listed?.email).toBe("alex@fedis.test");
});

test("a refusal, a limit and a lost answer are not repeated", async () => {
  login();
  await access.read();
  for (const [answer, kind] of [
    [() => empty(409), "refused"],
    [() => empty(404), "missing"],
    [() => empty(429), "limited"],
    [lost, "unreachable"],
  ] as const) {
    answers = { remove_key: answer };
    const change = access.change({ action: "remove_key", key: "1" });
    await expect(change).rejects.toHaveProperty("kind", kind);
  }
  expect(actions().filter((action) => action === "remove_key")).toHaveLength(4);
  expect(ask).not.toHaveBeenCalled();
});

test("a slow list never replaces a later one", async () => {
  login();
  const slow = held();
  const list = (recovery_codes: number) =>
    json({ recovery_codes, confirmed: left });
  answers["list"] = () => slow.reply;
  const first = access.read();
  await vi.advanceTimersByTimeAsync(0);
  answers["list"] = () => list(10);
  await access.read();
  slow.release(list(0));
  expect(await first).toBe(true);
  expect(access.listed?.recovery_codes).toBe(10);
});

test("a visitor's session is never asked for the list", async () => {
  complete = false;
  expect(await access.read()).toBe(false);
  expect(actions()).toEqual([]);
  expect(access.listed).toBeUndefined();
});

test("a new passkey gets its name, and exists without one", async () => {
  const publicKey = { challenge: "abc" };
  answers = {
    register: () => json({ publicKey }),
    finish: () => {
      keys = [
        ...keys,
        { id: String(keys.length + 7), name: null, created_at: null },
      ];
      return empty(204);
    },
  };
  vi.stubGlobal("PublicKeyCredential", {
    parseCreationOptionsFromJSON: (options: object) => options,
  });
  const create = vi.fn(async () => ({ toJSON: () => ({ id: "key" }) }));
  vi.stubGlobal("navigator", { credentials: { create } });
  login();
  keys = [{ id: "3", name: null, created_at: null }];
  await access.read();
  await access.addPasskey("Phone");
  expect(calls.find((c) => c.body?.["action"] === "register")!.body).toEqual({
    action: "register",
    email: "alex@fedis.test",
  });
  const named = () => calls.filter((c) => c.body?.["action"] === "name_key");
  expect(named().map((c) => c.body)).toEqual([
    { action: "name_key", key: "8", name: "Phone" },
  ]);

  await access.addPasskey("  ");
  expect(named()).toHaveLength(1);
  answers["name_key"] = lost;
  await access.addPasskey("Laptop");
  expect(access.listed?.passkeys).toHaveLength(4);

  // The device is asked only once, even if Fedis refuses its answer.
  const asked = create.mock.calls.length;
  answers["finish"] = () => empty(403);
  await expect(access.addPasskey("Tablet")).rejects.toHaveProperty(
    "kind",
    "denied",
  );
  expect(create.mock.calls.length).toBe(asked + 1);
  expect(ask).not.toHaveBeenCalled();

  // A cancelled one never reaches Fedis.
  const finished = actions().filter((action) => action === "finish").length;
  create.mockRejectedValue(new DOMException("", "NotAllowedError"));
  await expect(access.addPasskey("Tablet")).rejects.toHaveProperty(
    "name",
    "NotAllowedError",
  );
  expect(actions().filter((action) => action === "finish")).toHaveLength(
    finished,
  );
});

test("ways to sign in and room for keys", async () => {
  expect([access.ways, access.full]).toEqual([0, false]);
  keys = Array.from({ length: 10 }, (_, id) => ({
    ...{ id: String(id), name: null, created_at: null },
  }));
  await access.read();
  expect([access.ways, access.full]).toEqual([10, true]);
  // Two second steps still belong to one password.
  keys = [];
  answers["list"] = () =>
    json({ passkeys: [], security_keys: [1, 2], password: true });
  await access.read();
  expect([access.ways, access.full]).toEqual([1, false]);
});
