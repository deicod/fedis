import { afterEach, expect, test, vi } from "vitest";
import { Connection } from "./connection.svelte.ts";
import { isFailure } from "./failure.ts";
import { results, search } from "./finding.ts";
import {
  empty,
  json,
  opened,
  person,
  related,
  type Call,
  serve,
  status,
} from "./testing.ts";

afterEach(() => vi.unstubAllGlobals());

const found = (more: object = {}) =>
  json({ accounts: [], hashtags: [], statuses: [], ...more });
const asked = (calls: Call[], path = "/api/v2/search") =>
  calls
    .filter((call) => call.path.startsWith(`${path}?`))
    .map((call) => call.path.split("?")[1]);

async function member() {
  const api = new Connection();
  await api.open();
  return api;
}

/** 95 hashtags, 40 on each page */
const tags = ({ path }: Call) => {
  const query = new URL(path, "https://fedis.test").searchParams;
  const offset = Number(query.get("offset") ?? 0);
  return found({
    hashtags: Array.from(
      { length: Math.min(40, Math.max(0, 95 - offset)) },
      (_, n) => ({ name: `tag${offset + n}` }),
    ),
  });
};

test("a member pages through all results and back", async () => {
  const calls = serve((call) =>
    call.path === "/browser" ? opened("a") : tags(call),
  );
  const api = await member();
  const { first, page } = results("hashtags", "ta g");
  const seen: string[] = [];
  let next = await first(api, {});
  const newest = next;
  for (let n = 0; next.older && n < 9; n++) {
    seen.push(...next.ids);
    next = await page(api, next.older);
  }
  expect(seen).toHaveLength(95);
  expect(new Set(seen).size).toBe(95);
  // Neither end costs another request.
  expect(asked(calls)).toEqual([
    "q=ta+g&type=hashtags&limit=40",
    "q=ta+g&type=hashtags&limit=40&offset=40",
    "q=ta+g&type=hashtags&limit=40&offset=80",
  ]);
  expect(await page(api, newest.newer!)).toMatchObject({ ids: [] });
  expect(asked(calls)).toHaveLength(3);
  const second = await page(api, newest.older!);
  expect(await page(api, second.newer!)).toEqual(newest);
});

test("a visitor gets one page and never sends an offset", async () => {
  const calls = serve(tags);
  const api = new Connection();
  const { first, page } = results("hashtags", "tag");
  const { ids, older } = await first(api, {});
  expect(ids).toHaveLength(40);
  expect(await page(api, older!)).toEqual({ ids: [], partial: false });
  expect(asked(calls)).toEqual(["q=tag&type=hashtags&limit=40"]);
});

test("nothing goes beyond the last offset that Fedis accepts", async () => {
  const full = Array.from({ length: 40 }, (_, n) => ({ name: `t${n}` }));
  const calls = serve(({ path }) =>
    path === "/browser" ? opened("a") : found({ hashtags: full }),
  );
  const api = await member();
  const { first, page } = results("hashtags", "t");
  let next = await first(api, {});
  while (next.older) next = await page(api, next.older);
  const last = new URLSearchParams(asked(calls).at(-1));
  expect(last.get("offset")).toBe("1000");
});

test("people come with their relationships, except for oneself", async () => {
  const calls = serve(({ path }) => {
    if (path === "/browser") return opened("a");
    if (path.startsWith("/api/v1/accounts/relationships")) {
      return json([related("8", { following: true })]);
    }
    return found({
      accounts: [person("8"), person(me)],
      statuses: [status("5")],
    });
  });
  const api = await member();
  const me = api.session!.acting!.account.id;
  const answer = await search(api, { q: "x", limit: 6, resolve: true });
  expect(answer).toEqual({
    accounts: ["8", me],
    hashtags: [],
    statuses: ["5"],
  });
  expect(api.store.relationship("8")?.following).toBe(true);
  expect(asked(calls)).toEqual(["q=x&limit=6&resolve=true"]);
  expect(asked(calls, "/api/v1/accounts/relationships")).toEqual([
    "id%5B%5D=8",
  ]);
});

test("results do not depend on the relationships", async () => {
  serve(({ path }) => {
    if (path === "/browser") return opened("a");
    if (path.startsWith("/api/v2/")) return found({ accounts: [person("8")] });
    return empty(403);
  });
  const api = await member();
  const { accounts } = await search(api, { q: "x", limit: 6 });
  expect(accounts).toEqual(["8"]);
});

test("a search that Fedis cannot read is refused at once", async () => {
  const calls = serve(() => empty(400));
  const failure = await search(new Connection(), { q: '"', limit: 6 }).catch(
    (error: unknown) => error,
  );
  expect(isFailure(failure, "refused")).toBe(true);
  expect(calls).toHaveLength(1);
});
