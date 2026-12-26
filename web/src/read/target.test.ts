import { afterEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import { json, opened, person, serve, status } from "../api/testing.ts";
import { Store } from "../api/store.ts";
import { find, leads, target } from "./target.ts";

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

test("only what was named opens", () => {
  const store = new Store();
  store.hold(() => ({ people: ["1", "2", "3"], posts: ["7", "8"] }));
  const add = (id: string, acct: string, uri: string) => {
    const account = person(id, { acct, uri });
    store.keepAccount(account, store.begin());
    return account;
  };
  const alex = add("1", "alex", "https://fedis.test/users/alex");
  const carol = add("2", "carol@peer.test", "https://peer.test/users/carol");
  add("3", "carol@peer.test.evil.test", "https://peer.test.evil.test/carol");
  const write = (id: string, uri: string, account = carol) =>
    store.keepPost(status(id, { uri, account }), store.begin());
  write("7", "https://peer.test/users/carol/statuses/9");
  write("8", "https://fedis.test/users/alex/statuses/8", alex);

  const found = (accounts: string[], statuses: string[] = []) => ({
    ...{ accounts, statuses, hashtags: [] },
  });
  const go = (text: string, answer = found([])) =>
    leads(target(text, here), answer, store, here);

  expect(go("carol", found(["2"]))).toBeUndefined();
  expect(go("@carol@peer.test", found(["3", "2"]))).toBe("/@carol@peer.test");
  expect(go("@carol@peer.test", found(["3"]))).toBeUndefined();
  expect(go("@Alex@fedis.test", found(["1"]))).toBe("/@alex");
  expect(go("@alex@peer.test", found(["1"]))).toBeUndefined();
  expect(go("https://fedis.test/@alex")).toBe("/@alex");
  expect(go("https://peer.test/@carol", found(["2"]))).toBe(
    "/@carol@peer.test",
  );
  const post = "https://peer.test/@carol/9";
  expect(go(post, found([], ["7"]))).toBe("/@carol@peer.test/7");
  // Alex has only written about it.
  expect(go(post, found([], ["8"]))).toBeUndefined();
  expect(go(post)).toBeUndefined();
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
    const found = await find(api, text, target(text, here), 6, {});
    expect(found.accounts).toEqual(known);
    const searches = calls.filter(({ path }) =>
      path.startsWith("/api/v2/search"),
    );
    expect(searches.map(({ path }) => path.split("?")[1])).toEqual(asked);
  },
);
