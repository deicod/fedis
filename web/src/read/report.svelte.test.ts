import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import type { Status } from "../api/entities.ts";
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
import { Report, reportOf } from "./report.svelte.ts";

const dave = person("2", { acct: "dave@peer.test" });
const local = person("4", { acct: "erin" });
const rules = [
  { id: "5", text: "Be kind" },
  { id: "6", text: "No advertising" },
];
/** Posts that the server still has */
let there: Map<string, Status>;
/** Answers that replace those of the server below */
let instead: (call: Call) => Response | Promise<Response> | undefined;
let calls: Call[];
let api: Connection;
let leave: AbortController;

const by = (id: string) => status(id, { account: dave });
const sent = () => calls.filter(({ path }) => path === "/api/v1/reports");

/** Answer like `fedis.submit_report`. */
function respond({ path, body }: Call): Response {
  if (path === "/api/v2/instance") return json({ rules });
  if (path.endsWith("/statuses?exclude_reblogs=true")) {
    return json([...there.values()]);
  }
  if (path === "/api/v1/reports") {
    const wanted = body!["status_ids"] as string[];
    if (!wanted.every((id) => there.has(id))) return empty(404);
    return json({ forwarded: body!["forward"] });
  }
  const post = there.get(path.split("/").at(-1)!);
  return post ? json(post) : empty(404);
}

beforeEach(async () => {
  there = new Map(["10", "11", "12"].map((id) => [id, by(id)]));
  instead = () => undefined;
  calls = serve((call) => {
    if (call.path === "/browser") return opened("t1");
    return instead(call) ?? respond(call);
  });
  api = new Connection();
  await api.open("1");
  leave = new AbortController();
});
afterEach(() => {
  leave.abort();
  vi.unstubAllGlobals();
});

/** The report of a post that is on the page */
function begin(who = dave, ...ids: string[]): Report {
  const report = reportOf(api, who, leave.signal);
  for (const id of ids) {
    api.store.keepPost(status(id, { account: who }), api.store.begin());
    report.begin(id);
  }
  return report;
}

test("sends exactly what the page shows", async () => {
  const report = begin(dave, "10");
  await report.readRules();
  await report.morePosts();
  expect(report.posts).toEqual(["10", "11", "12"]);
  report.choose("12");
  report.category = "violation";
  report.rules.add("6");
  report.comment = "  As it is\n";
  await report.send();
  expect(sent()[0]!.body).toEqual({
    account_id: "2",
    category: "violation",
    rule_ids: ["6"],
    status_ids: ["10", "12"],
    comment: "  As it is\n",
    forward: false,
  });
  expect(report.sent).toEqual({ forwarded: undefined });
});

test("forgets rules with their reason and never asks a local server", async () => {
  const report = begin(local);
  report.category = "violation";
  report.rules.add("5");
  report.category = "spam";
  report.forward = true;
  await report.send();
  expect(sent()[0]!.body).toMatchObject({
    category: "spam",
    rule_ids: [],
    status_ids: [],
    forward: false,
  });
});

test("says whether the other server gets it", async () => {
  const report = begin();
  report.category = "legal";
  report.forward = true;
  await report.send();
  expect(sent()[0]!.body).toMatchObject({ forward: true });
  expect(report.sent).toEqual({ forwarded: true });

  instead = ({ path }) =>
    path === "/api/v1/reports" ? json({ forwarded: false }) : undefined;
  const again = begin();
  expect(again).not.toBe(report);
  again.category = "legal";
  again.forward = true;
  await again.send();
  expect(again.sent).toEqual({ forwarded: false });
});

test("waits for a reason, a rule and a comment that fits", async () => {
  const report = begin();
  await report.send();
  expect(report.problem).toBe("reason");
  report.category = "violation";
  expect(report.problem).toBe("rules");
  report.rules.add("5");
  report.comment = "🌧".repeat(1001);
  expect(report.problem).toBe("comment");
  expect(report.excess).toBe(1);
  await report.send();
  expect(sent()).toHaveLength(0);
  report.comment = "🌧".repeat(1000);
  await report.send();
  expect(sent()).toHaveLength(1);
});

test("offers no rule on a server without any", async () => {
  instead = ({ path }) =>
    path === "/api/v2/instance" ? json({ rules: [] }) : undefined;
  const report = begin();
  report.category = "violation";
  await report.readRules();
  expect(report.category).toBeUndefined();
});

test("a deleted post leaves the report at once", async () => {
  const report = begin(dave, "10", "11");
  report.category = "other";
  api.store.removePost("11");
  expect(report.selected).toEqual(["10"]);
  expect(report.gone).toBe(1);
  await report.send();
  expect(sent()[0]!.body).toMatchObject({ status_ids: ["10"] });
});

test("finds out which post is gone and sends nothing without asking", async () => {
  const report = begin(dave, "10", "11");
  report.category = "other";
  report.comment = "Look at this";
  there.delete("10");
  await report.send();
  expect(report.sent).toBeUndefined();
  expect(report.changed).toBe(true);
  expect(report.failures.size).toBe(0);
  expect(report.selected).toEqual(["11"]);
  expect(report.comment).toBe("Look at this");
  expect(sent()).toHaveLength(1);
  await report.send();
  expect(report.changed).toBe(false);
  expect(sent()[1]!.body).toMatchObject({ status_ids: ["11"] });
  expect(report.sent).toBeDefined();
});

test("a missing person is no missing post", async () => {
  const report = begin(dave, "10");
  report.category = "other";
  instead = ({ path }) => (path === "/api/v1/reports" ? empty(404) : undefined);
  await report.send();
  expect(report.changed).toBe(false);
  expect(report.failures.get("report")?.kind).toBe("missing");
  expect(report.selected).toEqual(["10"]);
});

test("a failure keeps everything", async () => {
  const report = begin(dave, "10");
  report.category = "spam";
  report.comment = "Again and again";
  const answers = [
    () => empty(403),
    () => empty(429, { "Retry-After": "40" }),
    lost,
  ];
  instead = ({ path }) =>
    path === "/api/v1/reports" ? answers.shift()?.() : undefined;
  for (const kind of ["denied", "limited", "unreachable"]) {
    await report.send();
    expect(report.failures.get("report")?.kind).toBe(kind);
    expect(report.selected).toEqual(["10"]);
    expect(report.comment).toBe("Again and again");
  }
  await report.send();
  expect(report.failures.size).toBe(0);
  expect(report.sent).toBeDefined();
});

test("sends once, however often somebody presses", async () => {
  const { reply, release } = held();
  instead = ({ path }) => (path === "/api/v1/reports" ? reply : undefined);
  const report = begin();
  report.category = "spam";
  const first = report.send();
  await report.send();
  release(json({ forwarded: false }));
  await first;
  expect(sent()).toHaveLength(1);
});

test("takes 20 posts and no more", async () => {
  const ids = Array.from({ length: 21 }, (_, n) => `${100 + n}`);
  there = new Map(ids.map((id) => [id, by(id)]));
  const report = begin();
  await report.morePosts();
  for (const id of ids) report.choose(id);
  expect(report.full).toBe(true);
  expect(report.selected).toEqual(ids.slice(0, 20));
  report.choose(ids[0]!, false);
  report.choose(ids[20]!);
  expect(report.selected).toEqual(ids.slice(1));
});

test("an empty page with a way on is not the end", async () => {
  const link = (n: number) =>
    `<https://fedis.test/api/v1/accounts/2/statuses?from=${n}>; rel="next"`;
  /** Which pages have a post */
  const full = new Map([[6, "10"]]);
  instead = ({ path }) => {
    if (!path.includes("/statuses?")) return undefined;
    const n = Number(/from=(\d+)/.exec(path)?.[1] ?? 0);
    if (n > 6) return json([]);
    const id = full.get(n);
    return json(id ? [by(id)] : [], 200, { Link: link(n + 1) });
  };
  const pages = () => calls.filter(({ path }) => path.includes("/statuses?"));
  const report = begin();
  // The search can take long, so one press does not wait for all of it.
  await report.morePosts();
  expect(pages()).toHaveLength(3);
  expect(report.end).toBe(false);
  await report.morePosts();
  await report.morePosts();
  expect(report.posts).toEqual(["10"]);
  expect(pages()).toHaveLength(7);
  expect(report.end).toBe(false);
  await report.morePosts();
  expect(report.end).toBe(true);
  await report.morePosts();
  expect(pages()).toHaveLength(8);
});

test("goes on with older posts until there are none", async () => {
  const next = "/api/v1/accounts/2/statuses?max_id=10";
  instead = ({ path }) => {
    if (path === next) return json([]);
    if (!path.includes("/statuses?")) return undefined;
    return json([...there.values()], 200, {
      Link: `<https://fedis.test${next}>; rel="next"`,
    });
  };
  const report = begin();
  await report.morePosts();
  expect(report.end).toBe(false);
  await report.morePosts();
  expect(report.end).toBe(true);
  expect(calls.at(-1)!.path).toBe(next);
});

test("survives its dialog, but neither its arrival nor its profile", async () => {
  const report = begin(dave, "10");
  report.comment = "Not finished";
  expect(begin(dave, "11")).toBe(report);
  expect(report.selected).toEqual(["11", "10"]);
  expect(begin(local)).not.toBe(report);
  expect(begin(dave).comment).toBe("");

  const other = begin(dave);
  other.comment = "Not finished";
  leave.abort();
  leave = new AbortController();
  expect(begin(dave).comment).toBe("");
});
