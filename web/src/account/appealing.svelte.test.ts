import { beforeEach, expect, test, vi } from "vitest";
import { type Notice, PAGE } from "../api/appealing.ts";
import { type Call, empty, held, json, lost, serve } from "../api/testing.ts";
import { Appealing } from "./appealing.svelte.ts";

const PROOF = "ab12cd34";
let calls: Call[];
/** What Fedis knows, the newest first */
let known: Notice[];
let submit: (id: string, message: string) => Response | Promise<Response>;
/** The code that works */
let valid: string;
let appealing: Appealing;

const missing = () => json({ error: "Not found" }, 404);
const notice = (id: number, more: Partial<Notice> = {}): Notice => ({
  id: `${id}`,
  username: "sam",
  action: "silence",
  reason: "moderation",
  rules: [],
  created_at: "2026-12-27T10:00:00.000Z",
  lifted_at: null,
  deadline: "2027-01-16T10:00:00Z",
  can_appeal: true,
  submitted_at: null,
  message: null,
  approved: null,
  ...more,
});
const change = (id: string, more: Partial<Notice>) =>
  (known = known.map((one) => (one.id === id ? { ...one, ...more } : one)));
const ids = () => appealing.notices.map(({ id }) => id);

beforeEach(async () => {
  valid = PROOF;
  known = [notice(12), notice(11)];
  submit = (id, message) => {
    change(id, { submitted_at: "now", message, can_appeal: false });
    return empty(204);
  };
  calls = serve(({ body }) => {
    const { action, proof, before, id, message } = body as Record<
      string,
      string
    >;
    if (action === "link") return empty(204);
    if (proof !== valid) return missing();
    if (action === "submit") return submit(id!, message!);
    return json(
      known
        .filter((one) => !before || Number(one.id) < Number(before))
        .slice(0, PAGE),
    );
  });
  appealing = new Appealing();
  return () => vi.unstubAllGlobals();
});

test("a code opens the decisions without a session", async () => {
  await appealing.ask("sam@one.test");
  expect(appealing.step).toBe("prove");
  await expect(appealing.prove("wrong")).rejects.toThrow("missing");
  expect(appealing).toMatchObject({ step: "prove", expired: false });
  await appealing.prove(" AB12 cd34\n");
  expect(appealing.step).toBe("read");
  expect(ids()).toEqual(["12", "11"]);
  for (const { path, credentials, bearer } of calls) {
    expect([path, credentials, bearer]).toEqual([
      "/appeals",
      "omit",
      undefined,
    ]);
  }
});

test("pages follow each other and a refresh keeps all of them", async () => {
  known = Array.from({ length: 25 }, (_, n) => notice(40 - n));
  await appealing.prove(PROOF);
  expect(appealing.more).toBe(true);
  await appealing.older();
  await appealing.older();
  expect(ids()).toEqual(known.map(({ id }) => id));
  expect(appealing.more).toBe(false);
  change("16", { approved: true });
  known = [notice(41), ...known];
  await appealing.refresh();
  expect(ids()).toEqual(known.map(({ id }) => id));
  expect(appealing.get("16")!.approved).toBe(true);
});

test("new decisions can move a draft to the next page", async () => {
  known = Array.from({ length: 10 }, (_, n) => notice(40 - n));
  await appealing.prove(PROOF);
  appealing.drafts.set("31", "still writing");
  known = [notice(41), ...known];
  await appealing.refresh();
  expect(appealing.get("31")).toBeUndefined();
  await appealing.older();
  expect(appealing.get("31")).toBeDefined();
  expect(appealing.drafts.get("31")).toBe("still writing");
});

test("an appeal counts at once, also against an older answer", async () => {
  await appealing.prove(PROOF);
  appealing.drafts.set("12", "please");
  const { reply, release } = held();
  const before = json(known);
  vi.stubGlobal("fetch", () => reply);
  const looking = appealing.refresh();
  serve(({ body }) => submit(body!["id"] as string, "please"));
  expect(await appealing.appeal("12", "please")).toBe("sent");
  release(before);
  await looking;
  expect(appealing.get("12")).toMatchObject({
    can_appeal: false,
    message: "please",
  });
  expect(appealing.drafts.size).toBe(0);
});

test("a lost answer is settled by the next attempt", async () => {
  await appealing.prove(PROOF);
  appealing.drafts.set("12", "please");
  const arrive = submit;
  submit = (id, message) => {
    void arrive(id, message);
    return lost();
  };
  expect(await appealing.appeal("12", "please")).toBe("unconfirmed");
  expect(appealing.drafts.get("12")).toBe("please");
  submit = missing;
  expect(await appealing.appeal("12", "please")).toBe("sent");
  expect(appealing.get("12")!.message).toBe("please");
  expect(appealing.drafts.size).toBe(0);
});

test.for([
  ["taken", { submitted_at: "now", can_appeal: false }],
  ["late", { can_appeal: false }],
] as const)("a refusal says why: %s", async ([outcome, more]) => {
  await appealing.prove(PROOF);
  submit = (id) => {
    change(id, more);
    return missing();
  };
  expect(await appealing.appeal("11", "please")).toBe(outcome);
  expect(appealing.get("11")).toMatchObject(more);
  expect(appealing.get("12")).toMatchObject({ can_appeal: true });
});

test("a former owner loses the decision", async () => {
  await appealing.prove(PROOF);
  submit = (id) => {
    known = known.filter((one) => one.id !== id);
    return missing();
  };
  expect(await appealing.appeal("12", "please")).toBe("gone");
  expect(ids()).toEqual(["11"]);
});

test("an expired code keeps the page and the text", async () => {
  await appealing.prove(PROOF);
  appealing.drafts.set("12", "please");
  valid = "ef56";
  await expect(appealing.refresh()).rejects.toThrow("missing");
  expect(appealing).toMatchObject({ step: "read", expired: true });
  expect(await appealing.appeal("12", "please")).toBe("expired");
  expect(ids()).toEqual(["12", "11"]);
  expect(appealing.drafts.get("12")).toBe("please");
  appealing.start("ask");
  await appealing.prove("ef56");
  expect(appealing.expired).toBe(false);
  expect(appealing.drafts.size).toBe(0);
  expect(await appealing.appeal("12", "please")).toBe("sent");
});

test("another code for a shared profile cannot show the earlier owner's draft", async () => {
  await appealing.prove(PROOF);
  appealing.drafts.set("12", "private draft");
  const { reply, release } = held();
  const before = json([notice(12, { message: "private appeal" })]);
  vi.stubGlobal("fetch", () => reply);
  const looking = appealing.refresh();
  appealing.start("prove");
  serve(() => json(known));
  await appealing.prove("ef56");
  release(before);
  await looking;
  expect(appealing.get("12")?.message).toBeNull();
  expect(appealing.drafts.size).toBe(0);
});
