import { afterEach, expect, test, vi } from "vitest";
import { Connection } from "./connection.svelte.ts";
import {
  deleteList,
  followedPeople,
  isOnList,
  list,
  listPosts,
  lists,
  membersPath,
  putOnList,
  type Settings,
  saveList,
} from "./lists.ts";
import { type Call, empty, json, opened, person, serve } from "./testing.ts";

afterEach(() => vi.unstubAllGlobals());

const settings: Settings = {
  title: "Friends",
  replies_policy: "followed",
  exclusive: true,
};
const named = (id: string, title = `List ${id}`) => ({
  id,
  ...settings,
  title,
});

async function connect(answer: (call: Call) => Response) {
  const all = serve((call) =>
    call.path === "/browser" ? opened("bearer") : answer(call),
  );
  const api = new Connection();
  await api.open("1");
  all.length = 0;
  return { api, calls: all };
}

test("all pages of lists are read and sorted by title", async () => {
  const next = (path: string) => ({
    Link: `<https://fedis.test${path}>; rel="next"`,
  });
  const { api, calls } = await connect(({ path }) => {
    if (path.endsWith("max_id=1")) return json([]);
    return path.endsWith("max_id=5")
      ? json([named("1", "äpfel")], 200, next("/api/v1/lists?max_id=1"))
      : json(
          [named("6", "Zebra"), named("5", "Birnen")],
          200,
          next("/api/v1/lists?max_id=5"),
        );
  });
  const found = await lists(api);
  expect(found.map(({ title }) => title)).toEqual(["äpfel", "Birnen", "Zebra"]);
  expect(calls.map(({ path }) => path)).toEqual([
    "/api/v1/lists?limit=40",
    "/api/v1/lists?max_id=5",
    "/api/v1/lists?max_id=1",
  ]);
  await lists(api, "42");
  expect(calls[3]!.path).toBe("/api/v1/accounts/42/lists?limit=40");
});

test("each command names exactly one list", async () => {
  const { api, calls } = await connect(({ method, path }) =>
    method === "DELETE" || path.endsWith("/accounts")
      ? json({})
      : json(named("7")),
  );
  await list(api, "7");
  await saveList(api, settings);
  await saveList(api, settings, "7");
  await putOnList(api, "7", "42", true);
  await putOnList(api, "7", "42", false);
  await deleteList(api, "7");
  expect(calls.map(({ method, path, body }) => [method, path, body])).toEqual([
    ["GET", "/api/v1/lists/7", undefined],
    ["POST", "/api/v1/lists", settings],
    ["PUT", "/api/v1/lists/7", settings],
    ["POST", "/api/v1/lists/7/accounts", { account_ids: ["42"] }],
    ["DELETE", "/api/v1/lists/7/accounts", { account_ids: ["42"] }],
    ["DELETE", "/api/v1/lists/7", undefined],
  ]);
  // An ID from an address cannot name anything else.
  expect(membersPath("7/../8")).toBe(
    "/api/v1/lists/7%2F..%2F8/accounts?limit=40",
  );
});

test("only followed people are offered, and a list has pages of its own", async () => {
  const { api, calls } = await connect(({ path }) =>
    json(path.includes("search") ? [person("42")] : []),
  );
  expect(await followedPeople(api, "a&b")).toMatchObject([{ id: "42" }]);
  await listPosts("7")(api);
  expect(calls.map(({ path }) => path)).toEqual([
    "/api/v1/accounts/search?q=a%26b&following=true&limit=5",
    "/api/v1/timelines/list/7",
  ]);
});

test("one request tells whether somebody is on a list", async () => {
  // Fedis answers with the newest list below the ID that contains the person.
  const theirs = ["9", "9007199254740993", "5"];
  const { api, calls } = await connect(({ path }) => {
    const below = BigInt(
      new URL(path, "https://a.test").searchParams.get("max_id")!,
    );
    const [first] = theirs
      .map(BigInt)
      .filter((id) => id < below)
      .sort((a, b) => (a < b ? 1 : -1));
    return json(first === undefined ? [] : [named(String(first))]);
  });
  const answers: boolean[] = [];
  for (const id of [
    "9",
    "7",
    "5",
    "4",
    "9007199254740993",
    "9007199254740992",
  ]) {
    answers.push(await isOnList(api, id, "42"));
  }
  expect(answers).toEqual([true, false, true, false, true, false]);
  expect(calls[0]!.path).toBe("/api/v1/accounts/42/lists?limit=1&max_id=10");
});

test("a list that is gone is missing", async () => {
  const { api } = await connect(() => empty(404));
  await expect(list(api, "7")).rejects.toMatchObject({ kind: "missing" });
});
