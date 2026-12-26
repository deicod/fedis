import { afterEach, expect, test, vi } from "vitest";
import * as signIn from "./signing-in.ts";
import { empty, json, serve } from "./testing.ts";

afterEach(() => vi.unstubAllGlobals());

const form = (token: string, label = "Signed out") =>
  new Response(
    `<p>${label}</p><form><input type="hidden" name="csrf" value="${token}">`,
  );

test("each step carries the current form token", async () => {
  const publicKey = { challenge: "abc" };
  const answers = [
    ...[form("f1"), empty(202)],
    ...[form("f1"), empty(204)],
    ...[form("f2"), empty(204)],
    ...[form("f3"), json({ publicKey })],
    ...[form("f3"), json({ publicKey })],
    ...[form("f3"), empty(204)],
  ];
  const calls = serve(() => answers.shift()!);
  await signIn.password("jo@fedis.test", "synthetic");
  await signIn.code("123456");
  await signIn.remember();
  expect(await signIn.passkey()).toEqual({ publicKey });
  expect(await signIn.securityKey()).toEqual({ publicKey });
  await signIn.finish({ id: "key" } as never);
  expect(
    calls
      .filter((c) => c.method === "POST")
      .map((c) => [c.path, c.headers.get("X-CSRF-Token"), c.body]),
  ).toEqual([
    [
      "/password",
      "f1",
      { action: "verify", email: "jo@fedis.test", password: "synthetic" },
    ],
    ["/totp", "f1", { action: "complete", code: "123456" }],
    ["/browser", "f2", { action: "remember" }],
    ["/passkeys", "f3", { action: "login" }],
    ["/passkeys", "f3", { action: "use_key" }],
    ["/passkeys", "f3", { action: "finish", credential: { id: "key" } }],
  ]);
  expect(calls.every((c) => c.credentials === "same-origin")).toBe(true);
});

test("an expired session is replaced once and a wrong code is sent once", async () => {
  const answers = [empty(403), form("f1"), empty(403)];
  const calls = serve(() => answers.shift()!);
  await expect(signIn.code("000000")).rejects.toHaveProperty("kind", "denied");
  expect(calls.map((c) => c.path)).toEqual(["/session", "/session", "/totp"]);
  serve(() => empty(429));
  await expect(signIn.code("000000")).rejects.toHaveProperty("kind", "limited");
});

test("only a complete login has to end before the next one", async () => {
  let answers = [form("f1")];
  let calls = serve(() => answers.shift()!);
  await signIn.begin();
  expect(calls.map((c) => c.path)).toEqual(["/session"]);

  answers = [form("f1", "Signed in"), form("f1", "Signed in"), empty(204)];
  calls = serve(() => answers.shift()!);
  await signIn.begin();
  expect(calls[2]).toMatchObject({
    path: "/browser",
    body: { action: "forget" },
  });
  expect(calls).toHaveLength(3);
});

test("a completed login is recognized by its new token", async () => {
  serve(() => form("f2", "Signed in"));
  expect(await signIn.renewed("f1")).toBe(true);
  // A login that is only repeated is complete before and after.
  expect(await signIn.renewed("f2")).toBe(false);
  serve(() => form("f2"));
  expect(await signIn.renewed("f1")).toBe(false);
});

test("a chosen session is not replaced by the current one", async () => {
  const calls = serve(() => empty(202));
  const options = { token: "f1" };
  await signIn.password("jo@fedis.test", "synthetic", options);
  expect(calls).toHaveLength(1);
  expect(calls[0]!.headers.get("X-CSRF-Token")).toBe("f1");
});
