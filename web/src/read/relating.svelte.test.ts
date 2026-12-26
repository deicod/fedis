import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import type { Relationship } from "../api/entities.ts";
import type { Live } from "../api/live.svelte.ts";
import { peoplePage, relationships } from "../api/reading.ts";
import { relate } from "../api/relating.ts";
import {
  type Call,
  empty,
  held,
  json,
  lost,
  opened,
  person,
  related as relation,
  serve,
} from "../api/testing.ts";
import { notices } from "../shell/notices.svelte.ts";
import { Feed } from "./feed.svelte.ts";
import { type Person, Relating } from "./relating.ts";

/** What the server knows about person 2 */
let known: Relationship;
let permissions: string[];
/** Answers that replace those of the server below */
let instead: (call: Call) => Response | Promise<Response> | undefined;
let calls: Call[];
const NOW = Date.parse("2026-12-26T12:00:00Z");
const open: Person = { id: "2", acct: "dave", locked: false };
const shy: Person = { ...open, locked: true };

/** Answer like `fedis.local_relationship` and `fedis.mute_person`. */
function respond({ path, body }: Call): Response {
  const name = path.split("/").at(-1)!;
  if (path.includes("/relationships?")) return json([known]);
  const ended = { following: false, requested: false, notifying: false };
  const changes: Record<string, () => Partial<Relationship>> = {
    follow: () => ({
      ...(!known.following && !known.requested && { following: true }),
      notifying: (body!["notify"] as boolean | undefined) ?? known.notifying,
    }),
    unfollow: () => ended,
    mute: () => {
      const seconds = body!["duration"] as number;
      return {
        muting: true,
        muting_notifications: body!["notifications"] as boolean,
        muting_expires_at: seconds
          ? new Date(Date.now() + seconds * 1000).toISOString()
          : null,
      };
    },
    unmute: () => ({
      ...{ muting: false, muting_notifications: false },
      muting_expires_at: null,
    }),
    block: () => ({
      ...ended,
      ...{ blocking: true, followed_by: false, requested_by: false },
    }),
    unblock: () => ({ blocking: false }),
    remove_from_followers: () => ({ followed_by: false }),
  };
  known = { ...known, ...changes[name]!() };
  return json(known);
}

beforeEach(() => {
  vi.useFakeTimers({ now: NOW });
  known = relation("2");
  permissions = ["manage_follows", "manage_blocks"];
  instead = () => undefined;
  calls = serve((call) => {
    if (call.path === "/browser") return session();
    return instead(call) ?? respond(call);
  });
});
afterEach(() => {
  notices.close();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const session = async () => {
  const body = await opened("t1").json();
  for (const profile of body.profiles) profile.permissions = permissions;
  return json(body);
};

async function start(more: Partial<Relationship> = {}) {
  known = relation("2", more);
  const api = new Connection();
  await api.open("1");
  const related = vi.fn();
  const relating = new Relating(api, { related } as unknown as Live);
  api.store.hold(() => ({ people: ["2"] }));
  await relationships(api, ["2"]);
  calls.length = 0;
  const now = () => api.store.relationship("2")!;
  const sent = () =>
    calls.map(({ path, body }) => [path.split("/").at(-1), body]);
  return { api, relating, related, now, sent };
}

const settle = () => vi.advanceTimersByTimeAsync(0);
async function undo() {
  notices.undo();
  await settle();
}
const said = () => notices.current?.text;

test("each command shows at once, says what it did and refreshes all pages", async () => {
  const answer = held();
  const { relating, related, now } = await start();
  instead = () => answer.reply;
  const done = relating.follow(open);
  expect(now().following).toBe(true);
  expect(said()).toBeUndefined();
  expect(related).not.toHaveBeenCalled();
  answer.release(json(relation("2", { following: true })));
  await done;
  expect(said()).toBe("You follow @dave now. New posts appear in Home.");
  expect(related).toHaveBeenCalledOnce();
});

test("an undo restores exactly what was there", async () => {
  const cases: [
    Partial<Relationship>,
    (relating: Relating) => Promise<void>,
    string,
  ][] = [
    [{}, (r) => r.follow(open), "You follow @dave now."],
    [{ followed_by: true }, (r) => r.follow(open), "You follow @dave now."],
    [
      { following: true, notifying: true },
      (r) => r.unfollow(open),
      "You no longer follow @dave.",
    ],
    [
      { following: true },
      (r) => r.unfollow(open),
      "You no longer follow @dave.",
    ],
    [
      { following: true },
      (r) => r.alert(open, true),
      "You get an alert when @dave posts.",
    ],
    [
      { following: true, notifying: true },
      (r) => r.alert(open, false),
      "No more alerts when @dave posts.",
    ],
    [{ following: true }, (r) => r.mute(open, 0), "@dave is muted until you"],
    [{}, (r) => r.mute(open, 3600), "@dave is muted until December 26, 2026"],
    [
      { muting: true, muting_notifications: false },
      (r) => r.unmute(open),
      "@dave is no longer muted.",
    ],
    [
      {
        ...{ muting: true, muting_notifications: true },
        muting_expires_at: "2026-12-26T13:00:00.000Z",
      },
      (r) => r.unmute(open),
      "@dave is no longer muted.",
    ],
    [{}, (r) => r.block(open), "@dave is blocked."],
    [{ blocking: true }, (r) => r.unblock(open), "@dave is no longer blocked."],
  ];
  for (const [before, step, text] of cases) {
    const { relating, now } = await start(before);
    const first = known;
    await step(relating);
    expect(said()).toContain(text);
    expect(known).not.toEqual(first);
    expect(now()).toEqual(known);
    await undo();
    expect(known, text).toEqual(first);
    expect(now()).toEqual(first);
  }
});

test("a block says that its undo does not bring follows back", async () => {
  const { relating, now } = await start({ following: true, followed_by: true });
  await relating.block(open);
  expect(now()).toEqual(relation("2", { blocking: true }));
  expect(said()).toBe(
    "@dave is blocked. Undo ends the block, but follows don't return.",
  );
  await undo();
  expect(now()).toEqual(relation("2"));
  expect(said()).toBe(
    "@dave is no longer blocked. Earlier follows don't return.",
  );
});

test("no undo is offered where somebody else would have to agree", async () => {
  const { relating } = await start({ following: true, followed_by: true });
  await relating.unfollow(shy);
  expect(said()).toContain("You no longer follow @dave.");
  expect(notices.current?.undo).toBeUndefined();
  await relating.remove(open);
  expect(said()).toBe("@dave no longer follows you.");
  expect(notices.current?.undo).toBeUndefined();
});

test("a withdrawn request can be sent again", async () => {
  const { relating, sent } = await start({ requested: true, notifying: true });
  await relating.unfollow(shy);
  expect(said()).toBe("Request to @dave withdrawn.");
  instead = ({ path }) =>
    path.endsWith("/follow")
      ? json(relation("2", { requested: true, notifying: true }))
      : undefined;
  await undo();
  expect(said()).toBe(
    "Request sent. You follow @dave as soon as it is approved.",
  );
  expect(sent()).toEqual([
    ["unfollow", {}],
    ["follow", { notify: true }],
  ]);
});

test("a mute that has ended by now does not return for good", async () => {
  const { relating, sent } = await start({
    ...{ muting: true, muting_notifications: true },
    muting_expires_at: "2026-12-26T12:01:00Z",
  });
  await relating.unmute(open);
  await vi.advanceTimersByTimeAsync(5 * 60_000);
  await undo();
  expect(sent().at(-1)).toEqual(["mute", { duration: 1, notifications: true }]);
});

test("an accepted request appears without waiting for the next look", async () => {
  const { relating, related, now, sent } = await start();
  const waits = json(relation("2", { requested: true }));
  instead = ({ path }) => (path.endsWith("/follow") ? waits : undefined);
  await relating.follow({ ...open, acct: "dave@peer.test" });
  expect(now().requested).toBe(true);
  known = relation("2", { requested: true });
  await vi.advanceTimersByTimeAsync(2000);
  expect(related).toHaveBeenCalledTimes(1);
  known = relation("2", { following: true });
  await vi.advanceTimersByTimeAsync(8000);
  expect(now().following).toBe(true);
  expect(related).toHaveBeenCalledTimes(2);
  const before = sent().length;
  await vi.advanceTimersByTimeAsync(60_000);
  expect(sent()).toHaveLength(before);
});

test("nobody asks again and again about somebody who approves followers", async () => {
  const { relating, sent } = await start();
  instead = () => json(relation("2", { requested: true }));
  await relating.follow(shy);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(sent()).toHaveLength(1);
});

test("a failure takes the change back and says why", async () => {
  for (const [code, text] of [
    [403, "Your role on @person1 doesn't allow this. Ask an owner."],
    [404, "This profile is gone or not visible to you."],
    [429, "That was a lot in one minute. Try again in 40 seconds."],
  ] as const) {
    const { relating, related, now } = await start();
    instead = ({ method }) =>
      method === "POST" ? empty(code, { "Retry-After": "40" }) : undefined;
    await relating.follow(open);
    expect(said()).toBe(text);
    expect(notices.current?.undo).toBeUndefined();
    expect(now()).toEqual(relation("2"));
    expect(related).not.toHaveBeenCalled();
    instead = () => undefined;
  }
});

test("whoever is refused learns of a block by the other side", async () => {
  const { api, relating } = await start();
  known = relation("2", { blocked_by: true });
  instead = ({ method }) => (method === "POST" ? empty(404) : undefined);
  await relating.follow(open);
  expect(api.store.blocked("2")).toBe(true);
});

test("after a lost answer the relationship itself tells what counts", async () => {
  const { relating, now } = await start({ following: true });
  // The command has arrived, only its answer has not.
  instead = (call) => {
    if (call.method !== "POST") return undefined;
    respond(call);
    return lost();
  };
  await relating.block(open);
  expect(said()).toContain("@dave is blocked.");
  expect(now()).toEqual(relation("2", { blocking: true }));
  // This one was lost on its way.
  instead = ({ method }) => (method === "POST" ? lost() : undefined);
  await relating.unblock(open);
  expect(said()).toBe("Fedis isn't answering.");
  expect(now().blocking).toBe(true);
});

test("a lost mute counts only with the chosen end", async () => {
  const later = "2026-12-26T13:00:00Z";
  const mute = { muting: true, muting_notifications: true };
  for (const [end, seconds, counts] of [
    [later, 3600, true],
    [later, 0, false],
    [later, 86_400, false],
    [null, 0, true],
    [null, 3600, false],
  ] as const) {
    const { api } = await start({ ...mute, muting_expires_at: end });
    instead = ({ method }) => (method === "POST" ? lost() : undefined);
    const command = { name: "mute", duration: seconds, notifications: true };
    const done = relate(api, open, command as never);
    if (counts) expect(await done).toMatchObject(mute);
    else await expect(done).rejects.toThrow("unreachable");
    instead = () => undefined;
  }
});

test("a block ends both follows on screen before the answer", async () => {
  const answer = held();
  const both = { following: true, notifying: true, followed_by: true };
  const { relating, now } = await start({ ...both, requested_by: true });
  instead = () => answer.reply;
  const done = relating.block(open);
  expect(now()).toEqual(relation("2", { blocking: true }));
  answer.release(json(relation("2", { blocking: true })));
  await done;
});

test("a request that was withdrawn ends the looks for an answer", async () => {
  const { relating, sent } = await start();
  known = relation("2", { requested: true });
  await relating.follow(open);
  await relating.unfollow(open);
  const before = sent().length;
  await vi.advanceTimersByTimeAsync(60_000);
  expect(sent()).toHaveLength(before);
});

test("only one command for a person is on its way", async () => {
  const answer = held();
  const { relating, sent, now } = await start();
  instead = () => answer.reply;
  const first = relating.follow(open);
  await relating.block(open);
  expect(now()).toMatchObject({ following: true, blocking: false });
  answer.release(json(relation("2", { following: true })));
  await first;
  expect(sent()).toEqual([["follow", {}]]);
});

test("a missing permission has its reason ready", async () => {
  permissions = ["manage_follows"];
  const { relating } = await start();
  expect(relating.refusal("manage_follows")).toBeUndefined();
  expect(relating.refusal("manage_blocks")).toBe(
    "Your role on @person1 doesn't allow this. Ask an owner.",
  );
});

test("a request without an entry is the one that is open now", async () => {
  const { relating, sent, now } = await start({ requested_by: true });
  instead = ({ path }) =>
    path.endsWith("/follow_requests/2")
      ? json({ requested_by_id: "3" })
      : path.includes("/authorize")
        ? json(relation("2", { followed_by: true }))
        : undefined;
  await relating.answer(open, "authorize");
  expect(sent().map(([path]) => path)).toEqual(["2", "authorize?request_id=3"]);
  expect(now().followed_by).toBe(true);
  expect(said()).toContain("@dave follows you now");
  // It was withdrawn in the meantime.
  known = relation("2");
  instead = ({ path }) =>
    path.includes("/follow_requests/") ? empty(404) : undefined;
  await relating.answer(open, "reject");
  expect(said()).toBe("This request from @dave is no longer open.");
  expect(now()).toEqual(relation("2"));
});

test("a list of people keeps them while their relationships arrive", async () => {
  const slow = held();
  instead = ({ path }) =>
    path.includes("/relationships?")
      ? slow.reply
      : json([person("2"), person("3")], 200, {
          Link: `<https://fedis.test/api/v1/blocks?max_id=1>; rel="next"`,
        });
  const api = new Connection();
  const leave = new AbortController();
  const review = vi.fn(() => Promise.resolve());
  const feed = new Feed(
    api,
    (api, options) => peoplePage(api, "/api/v1/blocks", options),
    leave.signal,
    undefined,
    {
      page: peoplePage,
      existing: ({ store }, ids) => ids.filter((id) => store.account(id)),
      keep: (people) => ({ people }),
      review,
    },
  );
  const loading = feed.older();
  await vi.advanceTimersByTimeAsync(5000);
  expect(feed.ids).toEqual([]);
  slow.release(json([relation("2", { blocking: true }), relation("3")]));
  await loading;
  await vi.advanceTimersByTimeAsync(5000);
  expect(feed.ids).toEqual(["2", "3"]);
  expect(api.store.relationship("2")?.blocking).toBe(true);
  leave.abort();
  await vi.advanceTimersByTimeAsync(5000);
  expect(api.store.account("2")).toBeUndefined();
});
