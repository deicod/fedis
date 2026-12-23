import { readFileSync } from "node:fs";
import { beforeEach, expect, test, vi } from "vitest";
import { open, routes } from "./places.svelte.ts";

beforeEach(() => {
  vi.stubGlobal("location", { origin: "https://fedis.test" });
  return () => vi.unstubAllGlobals();
});

test("the client knows exactly the addresses that Fedis serves", () => {
  const server = readFileSync(
    `${import.meta.dirname}/../../../src/web.rs`,
    "utf8",
  );
  const pages = /const PAGES: &\[&str\] = &\[(.*?)\];/s.exec(server)![1]!;
  expect(Object.keys(routes)).toEqual(
    [...pages.matchAll(/"(.+?)"/g)].map(([, address]) => address),
  );
});

test.for<[string, Record<string, string>, boolean]>([
  ["/", {}, false],
  ["/@alex", { name: "alex" }, true],
  ["/@carol@peer.test/42", { name: "carol@peer.test", id: "42" }, true],
  ["/tags/caf%C3%A9", { tag: "café" }, false],
  ["/lists/a%2Fb", { id: "a/b" }, false],
  ["/settings/a/b", { page: "a/b" }, false],
  ["/share?text=a%2Fb", {}, false],
])("%s opens a page", ([address, params, detail]) => {
  const place = open(address)!;
  expect(place).toMatchObject({ address, params, detail });
  expect(place.signal.aborted).toBe(false);
  place.leave();
  expect(place.signal.aborted).toBe(true);
});

test("a fragment is not part of the page", () => {
  expect(open("https://fedis.test/home?a=1#content")!.address).toBe(
    "/home?a=1",
  );
});

test.for(["/signup", "/home/", "/@", "/@alex/42/more", "/@%FF", "/users/alex"])(
  "%s belongs to the server",
  (address) => {
    expect(open(address)).toBeUndefined();
  },
);
