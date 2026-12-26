import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import type { Rule } from "../api/requests.ts";
import {
  type Call,
  empty,
  held,
  json,
  lost,
  opened,
  serve,
} from "../api/testing.ts";
import { Choices } from "./choices.svelte.ts";

let policy: Partial<Record<Rule, string>> = {};
let calls: Call[] = [];
let instead: (call: Call) => Response | Promise<Response> | undefined;

beforeEach(() => {
  policy = { for_bots: "accept", for_new_accounts: "accept" };
  instead = () => undefined;
  let bearers = 0;
  calls = serve((call) => {
    if (call.path === "/browser") {
      const { membership } = call.body as { membership: string };
      return opened(`bearer${++bearers}`, membership);
    }
    if (call.method !== "PATCH") return json(policy);
    return instead(call) ?? respond(call);
  });
});
afterEach(() => vi.unstubAllGlobals());

function respond({ body }: Call): Response {
  policy = { ...policy, ...body };
  return json(policy);
}
const changes = () =>
  calls
    .filter(({ method }) => method === "PATCH")
    .map(({ body, bearer }) => ({ ...body, bearer }));

async function start() {
  const api = new Connection();
  await api.open("1");
  const choices = new Choices(api);
  await choices.load();
  return { api, choices };
}

test("a choice counts at once and tells what it replaced", async () => {
  const { choices } = await start();
  const saved = choices.choose("for_bots", "drop");
  expect(choices.get("for_bots")).toBe("drop");
  expect(await saved).toBe("accept");
  expect(choices.get("for_bots")).toBe("drop");
  expect(changes()).toEqual([{ for_bots: "drop", bearer: "bearer1" }]);
});

test("a choice that fails is taken back and the next one still counts", async () => {
  const { choices } = await start();
  instead = ({ body }) => (body!["for_bots"] ? lost() : undefined);
  const failed = choices.choose("for_bots", "drop");
  const saved = choices.choose("for_new_accounts", "filter");
  await expect(failed).rejects.toMatchObject({ kind: "unreachable" });
  expect(await saved).toBe("accept");
  expect(choices.get("for_bots")).toBe("accept");
  expect(choices.get("for_new_accounts")).toBe("filter");
});

test("choices are sent one after the other and the last one wins", async () => {
  const { choices } = await start();
  const { reply, release } = held();
  instead = () => (changes().length === 1 ? reply : undefined);
  const first = choices.choose("for_bots", "drop");
  const second = choices.choose("for_bots", "filter");
  await vi.waitFor(() => expect(changes()).toHaveLength(1));
  release(respond(calls.at(-1)!));
  await first;
  // The page must not show the older choice in between.
  expect(choices.get("for_bots")).toBe("filter");
  expect(await second).toBe("drop");
  expect(policy.for_bots).toBe("filter");
});

test("what waits never reaches another profile", async () => {
  const { api, choices } = await start();
  const { reply, release } = held();
  instead = () => (changes().length === 1 ? reply : undefined);
  const first = choices.choose("for_bots", "drop");
  const second = choices.choose("for_new_accounts", "drop");
  await vi.waitFor(() => expect(changes()).toHaveLength(1));
  await api.open("3");
  release(empty(503));
  await expect(first).rejects.toMatchObject({ name: "AbortError" });
  expect(await second).toBeUndefined();
  // An undo that is still on screen is not meant for that profile either.
  expect(await choices.choose("for_bots", "accept")).toBeUndefined();
  expect(changes()).toEqual([{ for_bots: "drop", bearer: "bearer1" }]);
});
