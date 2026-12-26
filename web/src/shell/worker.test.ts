import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Connection } from "../api/connection.svelte.ts";

type Rules = { createScriptURL(address: string): string };
let rules: Rules;
let hear: (event: unknown) => void;
const [assign, register, unsubscribe, close] = [
  vi.fn(),
  vi.fn(async (address: unknown) => void address),
  vi.fn(),
  vi.fn(),
];
const api = {
  session: { acting: { membership: "2" } },
} as unknown as Connection;

beforeEach(() => {
  vi.resetModules();
  vi.clearAllMocks();
  vi.stubGlobal("location", { assign });
  vi.stubGlobal("trustedTypes", {
    createPolicy(name: string, given: Rules) {
      expect(name).toBe("fedis-worker");
      rules = given;
      return {
        createScriptURL: (one: string) =>
          `trusted ${rules.createScriptURL(one)}`,
      };
    },
  });
  const device = { unsubscribe };
  vi.stubGlobal("navigator", {
    serviceWorker: {
      register,
      startMessages() {},
      addEventListener: (_: string, listener: typeof hear) => (hear = listener),
      getRegistration: async () => ({
        getNotifications: async () => [{ close }],
        pushManager: { getSubscription: async () => device },
      }),
    },
  });
});
afterEach(() => vi.unstubAllGlobals());

test("only one address can become a worker", async () => {
  const { start } = await import("./worker.ts");
  await start(api, new AbortController().signal);
  expect(register).toHaveBeenCalledExactlyOnceWith("trusted /worker.js");
  for (const address of [
    "/worker.js?a",
    "//evil.test/worker.js",
    "/assets/a.js",
  ]) {
    expect(() => rules.createScriptURL(address)).toThrow(TypeError);
  }
});

test("a page answers for its own profile and opens an alert", async () => {
  const { start } = await import("./worker.ts");
  await start(api, new AbortController().signal);
  const port = { postMessage: vi.fn() };
  hear({ data: { profile: "1" }, ports: [port] });
  hear({ data: {}, ports: [port] });
  expect(port.postMessage).not.toHaveBeenCalled();
  hear({ data: { profile: "2" }, ports: [port] });
  expect(port.postMessage).toHaveBeenCalledOnce();
  hear({ data: { open: "/notifications?alert=7" }, ports: [] });
  expect(assign).toHaveBeenCalledExactlyOnceWith("/notifications?alert=7");
});

test("after a sign-out the device forgets its alerts", async () => {
  const { retire } = await import("./worker.ts");
  await retire();
  expect(unsubscribe).toHaveBeenCalledOnce();
  expect(close).toHaveBeenCalledOnce();
});
