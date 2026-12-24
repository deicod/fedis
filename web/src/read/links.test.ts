import { expect, test } from "vitest";
import { Store, tick } from "../api/store.ts";
import { person, status } from "../api/testing.ts";
import { lead, visible } from "./links.ts";

const carol = person("5", {
  username: "carol",
  acct: "carol@peer.test",
  uri: "https://peer.test/users/carol",
  url: "https://peer.test/@carol",
});
const post = {
  mentions: [
    {
      id: "5",
      username: "carol",
      acct: "carol@peer.test",
      url: "https://peer.test/users/carol",
    },
  ],
  tags: [{ name: "caf\u00e9", url: "https://one.test/tags/caf%C3%A9" }],
};

function known(): Store {
  const store = new Store();
  store.keepPost(
    status("42", {
      account: carol,
      uri: "https://peer.test/users/carol/statuses/7",
      url: "https://peer.test/@carol/7",
    }),
    tick(),
  );
  return store;
}

test.for([
  // The names of people come from Fedis.
  ["https://peer.test/users/carol", "@bob", "/@carol@peer.test"],
  ["https://peer.test/@carol", "@carol", "/@carol@peer.test"],
  ["https://peer.test/web/carol", "@Carol", "/@carol@peer.test"],
])("%s with the text %s leads to a person", ([address, text, href]) => {
  const link = lead(address!, text!, post, known());
  expect(link).toEqual({ href, text: "@carol@peer.test" });
});

test.for([
  ["https://peer.test/tags/cafe", "#Caf\u00e9", "#Caf\u00e9"],
  ["https://one.test/tags/caf\u00e9", "win money", "#caf\u00e9"],
])("%s with the text %s leads to a hashtag", ([address, text, shown]) => {
  const link = lead(address!, text!, post, new Store());
  expect(link).toEqual({ href: "/tags/caf%C3%A9", text: shown });
});

test("a post that is already here opens here", () => {
  const store = known();
  const href = "/@carol@peer.test/42";
  const [uri, url] = [
    "https://peer.test/users/carol/statuses/7",
    "https://peer.test/@carol/7",
  ];
  expect(lead(url, url, post, store)).toEqual({
    href,
    text: "peer.test/@carol/7",
  });
  expect(lead(uri, "look", post, store)).toEqual({
    href,
    text: "look",
    host: "peer.test",
  });
});

test("nobody claims an address of another server", () => {
  const store = new Store();
  const url = "https://news.test/story";
  store.keepPost(status("42", { account: carol, url }), tick());
  store.keepAccount({ ...carol, url }, tick());
  expect(lead(url, url, post, store)?.href).toBe(url);
});

test.for([
  ["https://news.test/", "news.test", "news.test", undefined],
  ["https://news.test/a?b#c", "https://news.test/a?b#c", "news.test/a?b#c"],
  [
    "https://news.test/2026/12/24/what-happened-last-night",
    "news.test/2026/12/24/what-happened-last-night",
    "news.test/2026/12/24/what-happened-las\u2026",
  ],
  ["https://news.test/a", " \u200b", "news.test/a"],
  ["https://news.test/a", "read this", "read this", "news.test"],
  ["https://evil.test/", "https://bank.test", "https://bank.test", "evil.test"],
  ["https://bank.test@evil.test/", "bank.test", "bank.test", "evil.test"],
  ["https://evil.test/@alex", "@alex", "@alex", "evil.test"],
  // Cyrillic letters
  ["https://b\u0430nk.test/", "b\u0430nk.test", "xn--bnk-6cd.test"],
  ["http://news.test:8080/", "here", "here", "news.test:8080"],
])("%s with the text %s names its server", ([address, text, shown, host]) => {
  const link = lead(address!, text!, post, new Store());
  expect(link).toEqual({
    href: new URL(address!).href,
    text: shown,
    ...(host && { host }),
  });
});

test.for([
  null,
  "",
  "/settings",
  "//evil.test",
  "javascript:alert(1)",
  " java\nscript:alert(1)",
  "data:text/html,<script>alert(1)</script>",
  "blob:https://one.test/1",
  "https://",
])("%s is no link", (address) => {
  expect(lead(address, "text", post, new Store())).toBeUndefined();
});

test("a name needs something to see", () => {
  for (const name of ["", " ", "\u200b\u202e", "\u3164", "\u0301"]) {
    expect(visible(name)).toBe(false);
  }
  for (const name of ["a", "\u202ea", "\u6f22", "\ud83e\udd8a"]) {
    expect(visible(name)).toBe(true);
  }
});
