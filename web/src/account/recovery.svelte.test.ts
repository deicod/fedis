import { beforeEach, expect, test, vi } from "vitest";
import { type Call, empty, json, lost, serve } from "../api/testing.ts";
import { Recovery } from "./recovery.svelte.ts";

const KEY = "fedis-recovery";
const MINUTE = 60_000;
let browser: Map<string, string>;
let calls: Call[];
/** The session of this browser as Fedis sees it */
let token: string;
let answers: Record<string, () => Response | Promise<Response>>;
const device = { create: vi.fn(), get: vi.fn() };
let recovery: Recovery;

const actions = () =>
  calls.flatMap(({ body }) => (body ? [body["action"]] : []));
const publicKey = { challenge: "abc" };
const credential = { toJSON: () => ({ id: "new" }) };
const cancelled = () =>
  Promise.reject(new DOMException("Cancelled", "NotAllowedError"));

beforeEach(() => {
  vi.useFakeTimers();
  browser = new Map();
  token = "f1";
  answers = {
    link: () => empty(204),
    redeem: () => {
      token = "f2";
      return empty(204);
    },
    replace: () => json({ publicKey }),
    finish: () => json({ publicKey }),
    forget: () => empty(204),
  };
  calls = serve(({ path, body }) =>
    path === "/session"
      ? new Response(`<p>Signed out</p><input name="csrf" value="${token}">`)
      : answers[body!["action"] as string]!(),
  );
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => browser.get(key) ?? null,
    setItem: (key: string, value: string) => browser.set(key, value),
    removeItem: (key: string) => browser.delete(key),
  });
  vi.stubGlobal("PublicKeyCredential", {
    parseCreationOptionsFromJSON: (options: unknown) => options,
    parseRequestOptionsFromJSON: (options: unknown) => options,
  });
  device.create.mockReset().mockResolvedValue(credential);
  device.get.mockReset().mockResolvedValue(credential);
  vi.stubGlobal("navigator", { credentials: device });
  recovery = new Recovery();
  return () => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  };
});

const redeem = () =>
  recovery.prove("jo@fedis.test", " AB12 cd34\n", "EF56\n7890 ");

/** Go on until the new passkey only has to be used. */
async function prepare() {
  await redeem();
  await recovery.create();
  answers["finish"] = () => empty(204);
}

test("each step leads to the next and nothing secret is kept", async () => {
  expect(recovery.step).toBe("ask");
  await recovery.ask("jo@fedis.test");
  expect(recovery.step).toBe("prove");
  await redeem();
  expect(calls.at(-1)!.body).toEqual({
    action: "redeem",
    email: "jo@fedis.test",
    link: "ab12cd34",
    code: "ef567890",
  });
  expect(recovery.step).toBe("create");
  expect([...browser]).toEqual([[KEY, `${Date.now() + 5 * MINUTE}`]]);
  await recovery.create();
  expect(recovery.step).toBe("use");
  expect(device.get).not.toHaveBeenCalled();
  answers["finish"] = () => empty(204);
  await recovery.use();
  expect(recovery.step).toBe("done");
  expect(browser.size).toBe(0);
  expect(actions()).toEqual(["link", "redeem", "replace", "finish", "finish"]);
});

test("a closed tab goes on until its time is over", async () => {
  await redeem();
  expect(new Recovery().step).toBe("create");
  vi.advanceTimersByTime(5 * MINUTE - 1);
  expect(new Recovery().step).toBe("create");
  vi.advanceTimersByTime(1);
  expect(new Recovery().step).toBe("ask");
  // The clock was wrong when this was kept.
  for (const kept of [`${Date.now() + 6 * MINUTE}`, "soon", ""]) {
    browser.set(KEY, kept);
    expect(new Recovery().step).toBe("ask");
  }
});

test("a tab may close while both codes are on their way", async () => {
  const leave = new AbortController();
  answers["redeem"] = () => new Promise(() => {});
  const { signal } = leave;
  const request = recovery.prove("jo@fedis.test", "a", "b", { signal });
  await vi.waitFor(() => expect(actions()).toEqual(["redeem"]));
  leave.abort();
  await expect(request).rejects.toHaveProperty("name", "AbortError");
  expect(new Recovery().step).toBe("create");
});

test("wrong codes and limits leave the person where they are", async () => {
  for (const [status, kind] of [
    [403, "denied"],
    [429, "limited"],
  ] as const) {
    recovery.step = "prove";
    answers["redeem"] = () => empty(status);
    await expect(redeem()).rejects.toHaveProperty("kind", kind);
    expect(recovery.step).toBe("prove");
    expect(browser.size).toBe(0);
  }
  expect(actions()).toEqual(["redeem", "redeem"]);
});

test("a lost answer never burns a second code", async () => {
  // It did not reach Fedis, so the same codes still work.
  const accept = answers["redeem"]!;
  answers["redeem"] = lost;
  await expect(redeem()).rejects.toHaveProperty("kind", "unreachable");
  answers["redeem"] = accept;
  await redeem();
  expect(recovery.step).toBe("create");
  expect(actions()).toEqual(["redeem", "redeem"]);

  // It did, and only the answer got lost.
  recovery = new Recovery();
  recovery.step = "prove";
  answers["redeem"] = () => {
    token = "f3";
    return lost();
  };
  await expect(redeem()).rejects.toHaveProperty("kind", "unreachable");
  await redeem();
  expect(recovery.step).toBe("create");
  expect(actions()).toEqual(["redeem", "redeem", "redeem"]);
});

test("another email ends what codes with a lost answer have begun", async () => {
  const accept = answers["redeem"]!;
  answers["redeem"] = () => {
    token = "f3";
    return lost();
  };
  await expect(redeem()).rejects.toHaveProperty("kind", "unreachable");
  await recovery.ask("jo@fedis.test");
  expect(new Recovery().step).toBe("ask");
  answers["redeem"] = accept;
  await redeem();
  expect(actions()).toEqual(["redeem", "link", "redeem"]);
});

test("a late passkey begins again only once the recovery is over", async () => {
  await redeem();
  const offer = answers["replace"]!;
  for (const reply of [lost, () => empty(429)]) {
    answers["replace"] = reply;
    await expect(recovery.create()).rejects.toThrow();
    // The recovery code is used up, so nothing may end this early.
    expect([recovery.step, browser.size]).toEqual(["create", 1]);
  }
  answers["replace"] = offer;
  answers["finish"] = () => empty(403);
  await expect(recovery.create()).rejects.toHaveProperty("kind", "denied");
  expect(recovery.step).toBe("create");
  expect(browser.size).toBe(1);
  answers["replace"] = () => empty(403);
  await expect(recovery.create()).rejects.toHaveProperty("kind", "denied");
  expect(recovery.step).toBe("ask");
  expect(browser.size).toBe(0);
  expect(device.create).toHaveBeenCalledTimes(1);
});

test("somebody who cancels on the device can try again", async () => {
  await redeem();
  device.create.mockImplementationOnce(cancelled);
  await expect(recovery.create()).rejects.toBeInstanceOf(DOMException);
  expect(recovery.step).toBe("create");
  await recovery.create();
  answers["finish"] = () => empty(204);
  device.get.mockImplementationOnce(cancelled);
  await expect(recovery.use()).rejects.toBeInstanceOf(DOMException);
  expect(recovery.step).toBe("use");
  await recovery.use();
  expect(recovery.step).toBe("done");
});

test("a refused signature needs another passkey", async () => {
  await prepare();
  answers["finish"] = () => empty(403);
  await expect(recovery.use()).rejects.toHaveProperty("kind", "denied");
  expect([recovery.step, recovery.unsure]).toEqual(["create", false]);
  expect(browser.size).toBe(1);
});

test("without an answer everything else may have ended", async () => {
  await prepare();
  answers["finish"] = lost;
  await expect(recovery.use()).rejects.toHaveProperty("kind", "unreachable");
  expect([recovery.step, recovery.unsure]).toEqual(["use", true]);
  answers["finish"] = () => empty(403);
  await expect(recovery.use()).rejects.toHaveProperty("kind", "denied");
  answers["replace"] = () => empty(403);
  await expect(recovery.create()).rejects.toHaveProperty("kind", "denied");
  expect([recovery.step, recovery.unsure]).toEqual(["ask", true]);
});

test("giving up ends the session as well", async () => {
  await prepare();
  answers["forget"] = lost;
  await expect(recovery.cancel()).rejects.toHaveProperty("kind", "unreachable");
  expect([recovery.step, browser.size]).toEqual(["use", 1]);
  answers["forget"] = () => empty(204);
  await recovery.cancel();
  expect([recovery.step, browser.size]).toEqual(["ask", 0]);
});

test("a browser that stores nothing finishes in one tab", async () => {
  const refuse = () => {
    throw new DOMException("Denied", "SecurityError");
  };
  vi.stubGlobal("localStorage", {
    getItem: refuse,
    setItem: refuse,
    removeItem: refuse,
  });
  recovery = new Recovery();
  await prepare();
  await recovery.use();
  expect(recovery.step).toBe("done");
});
