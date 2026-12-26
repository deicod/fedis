import { afterEach, describe, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import { json, opened, person, serve, status } from "../api/testing.ts";
import { find, target } from "./target.ts";

afterEach(() => vi.unstubAllGlobals());

const here = { origin: "https://fedis.test", host: "fedis.test" };

test.for([
  ["@carol@peer.test", "carol@peer.test"],
  [" Carol@Peer.test ", "carol@peer.test"],
  ["acct:c.a-r_ol@peer.test", "c.a-r_ol@peer.test"],
  ["@carol@bücher.test", "carol@xn--bcher-kva.test"],
  ["@alex@fedis.test", "alex@fedis.test"],
  ["https://fedis.test/@Carol@peer.test", "carol@peer.test"],
])("%s is a handle", ([text, handle]) => {
  expect(target(text!, here)).toEqual({ handle });
});

test.for([
  ["https://fedis.test/@alex", "/@alex"],
  ["https://FEDIS.test/@alex/42?a=1#b", "/@alex/42"],
  ["https://fedis.test/@carol@peer.test/42", "/@carol@peer.test/42"],
  ["https://fedis.test/tags/caf%C3%A9", "/tags/caf%C3%A9"],
  ["https://fedis.test/users/alex/statuses/42", "/users/alex/statuses/42"],
])("%s is a page", ([text, page]) => {
  expect(target(text!, here)).toEqual({ page });
});

test.for([
  ["https://peer.test/@carol/42#top", "https://peer.test/@carol/42"],
  ["https://Peer.test/@carol", "https://peer.test/@carol"],
  ["https://fedis.test:444/@alex", "https://fedis.test:444/@alex"],
  ["https://peer.test/ü", "https://peer.test/%C3%BC"],
])("%s belongs to another server", ([text, address]) => {
  expect(target(text!, here)).toEqual({ address });
});

test.for([
  "",
  "carol",
  "@carol",
  "#garden",
  "two words",
  "carol@peer",
  "carol@peer.test hello",
  "carol@evil.test@peer.test",
  "carol@peer.test/path",
  "carol@peer.test:444",
  "http://peer.test/@carol",
  "https://alex:secret@fedis.test/@alex",
  "https://peer.test/@carol and more",
  "javascript:alert(1)",
  "//evil.test/@alex",
  // Only pages that show something open by themselves.
  "https://fedis.test/",
  "https://fedis.test//evil.test/@alex",
  "https://fedis.test/publish?reply=1",
  "https://fedis.test/share?text=hello",
  "https://fedis.test/authorize_interaction?uri=x",
  "https://fedis.test/@alex/followers",
  "https://fedis.test/users/alex/inbox",
])("%j is only text", (text) => {
  expect(target(text, here)).toBeUndefined();
});

describe("only what was named opens", () => {
  const alex = person("1", {
    ...{ acct: "alex", uri: "https://fedis.test/users/alex" },
  });
  const carol = person("2", {
    acct: "carol@peer.test",
    uri: "https://peer.test/users/carol",
    url: "https://peer.test/@carol",
  });
  /** On the same server, with a link to Carol in the bio */
  const bob = person("3", {
    ...{ acct: "bob@peer.test", uri: "https://peer.test/users/bob" },
  });
  const alike = person("4", {
    acct: "carol@peer.test.evil.test",
    uri: "https://peer.test.evil.test/carol",
  });
  const post = status("7", {
    uri: "https://peer.test/users/carol/statuses/9",
    url: "https://peer.test/@carol/9",
    account: carol,
  });

  /** Search and tell which page opens. The answers depend on `resolve`. */
  async function go(
    text: string,
    member: boolean,
    known: (typeof alex | typeof post)[],
    resolved: typeof known = [],
  ) {
    vi.stubGlobal("location", { ...here });
    serve(({ path }) => {
      if (path === "/browser") return opened("a");
      if (!path.startsWith("/api/v2/search")) return json([]);
      const hits = path.includes("resolve=true") ? resolved : known;
      return json({
        accounts: hits.filter((one) => "acct" in one),
        statuses: hits.filter((one) => "account" in one),
        hashtags: [],
      });
    });
    const api = new Connection();
    if (member) await api.open("1");
    return (await find(api, text, target(text, here), 6, {})).page;
  }

  test.for([true, false])("a handle, member: %s", async (member) => {
    expect(await go("carol", member, [carol])).toBeUndefined();
    const handle = "@carol@peer.test";
    expect(await go(handle, member, [alike, carol])).toBe(`/${handle}`);
    expect(await go(handle, member, [alike], [alike])).toBeUndefined();
    expect(await go("@Alex@fedis.test", member, [alex])).toBe("/@alex");
    expect(await go("@alex@peer.test", member, [alex])).toBeUndefined();
  });

  test("an address of a visitor needs the same address", async () => {
    const [profile, page] = [carol.url, post.url!];
    expect(await go(profile, false, [bob, carol])).toBe("/@carol@peer.test");
    expect(await go(carol.uri, false, [carol])).toBe("/@carol@peer.test");
    expect(await go(profile, false, [bob])).toBeUndefined();
    expect(await go(page, false, [carol])).toBeUndefined();
    expect(await go("https://fedis.test/@alex", false, [])).toBe("/@alex");
  });

  test("Fedis resolves the address of a member", async () => {
    // It can have more names than the two that Fedis knows.
    const other = "https://peer.test/users/carol?a=1";
    expect(await go(other, true, [bob], [carol])).toBe("/@carol@peer.test");
    expect(await go(post.url!, true, [bob], [post])).toBe(
      "/@carol@peer.test/7",
    );
    expect(await go(carol.url, true, [bob, carol])).toBeUndefined();
  });
});

test.for<[string, boolean, string[], string[]]>([
  // Nobody asks another server about words, and visitors never do.
  ["bread", true, [], ["q=bread&limit=6"]],
  ["@carol@peer.test", false, [], ["q=%40carol%40peer.test&limit=6"]],
  [
    "https://peer.test/@carol",
    false,
    [],
    ["q=https%3A%2F%2Fpeer.test%2F%40carol&limit=6"],
  ],
  ["@Carol@peer.test", true, ["2"], ["q=%40carol%40peer.test&limit=6"]],
  [
    "carol@peer.test",
    true,
    [],
    [
      "q=%40carol%40peer.test&limit=6",
      "q=%40carol%40peer.test&limit=6&resolve=true",
    ],
  ],
  [
    "https://peer.test/@carol#top",
    true,
    [],
    ["q=https%3A%2F%2Fpeer.test%2F%40carol&limit=6&resolve=true"],
  ],
])(
  "%s asks another server only if necessary",
  async ([text, member, known, asked]) => {
    vi.stubGlobal("location", { ...here });
    const calls = serve(({ path }) => {
      if (path === "/browser") return opened("a");
      if (!path.startsWith("/api/v2/search")) return json([]);
      const accounts = known.map((id) =>
        person(id, { acct: "carol@peer.test" }),
      );
      return json({ accounts, statuses: [], hashtags: [] });
    });
    const api = new Connection();
    if (member) await api.open("1");
    const { found } = await find(api, text, target(text, here), 6, {});
    expect(found.accounts).toEqual(known);
    const searches = calls.filter(({ path }) =>
      path.startsWith("/api/v2/search"),
    );
    expect(searches.map(({ path }) => path.split("?")[1])).toEqual(asked);
  },
);
