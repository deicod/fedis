import { readFileSync } from "node:fs";
import { beforeEach, expect, test, vi } from "vitest";
import { open, openSignIn, type Reader, routes } from "./places.svelte.ts";

vi.mock("../read/FrontDoor.svelte", () => ({ default: "door" }));
vi.mock("../account/Choice.svelte", () => ({ default: "choice" }));
vi.mock("../account/SignIn.svelte", () => ({ default: "sign-in" }));
vi.mock("../account/Appealing.svelte", () => ({ default: "appeal" }));
vi.mock("../read/Home.svelte", () => ({ default: "home" }));
vi.mock("../read/Profile.svelte", () => ({ default: "profile" }));
vi.mock("../read/Server.svelte", () => ({ default: "server" }));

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
  ["/@alex/media", { name: "alex" }, true],
  ["/@alex/followers", { name: "alex" }, false],
  ["/@alex/following", { name: "alex" }, false],
  ["/tags/caf%C3%A9", { tag: "café" }, false],
  ["/lists/a%2Fb", { id: "a/b" }, false],
  ["/settings/a/b", { page: "a/b" }, false],
  ["/share?text=a%2Fb", {}, false],
])("%s opens a page", ([address, params, detail]) => {
  const place = open(address, "visitor")!;
  expect(place).toMatchObject({ address, params, detail });
  expect(place.signal.aborted).toBe(false);
  place.leave();
  expect(place.signal.aborted).toBe(true);
});

test("only pages with a preview take the space beside them", () => {
  const wide = Object.keys(routes).filter((address) => routes[address]!.wide);
  expect(wide).toEqual(["/settings/profile", "/admin/instance"]);
  expect(open("/settings/profile", "member")!.wide).toBe(true);
  expect(open("/settings/profile", "visitor")!.wide).toBe(false);
});

test("a fragment is not part of the page", () => {
  const place = open("https://fedis.test/home?a=1#content", "member")!;
  expect(place.address).toBe("/home?a=1");
});

test.for(["/signup", "/home/", "/@", "/@alex/42/more", "/@%FF", "/users/alex"])(
  "%s belongs to the server",
  (address) => {
    expect(open(address, "member")).toBeUndefined();
  },
);

test("who asks decides what an address shows", async () => {
  const shown = async (address: string, reader: Reader) => {
    const place = open(address, reader)!;
    await place.loaded;
    return [place.address, place.detail, place.area];
  };
  // The address stays, so the page appears there after the sign-in.
  for (const address of ["/", "/?from=elsewhere", "/home", "/share?text=a"]) {
    expect(await shown(address, "visitor")).toEqual([address, false, "door"]);
  }
  for (const reader of ["visitor", "member"] as const) {
    expect(await shown("/@alex", reader)).toEqual(["/@alex", true, "profile"]);
    expect(await shown("/about", reader)).toEqual(["/about", false, "server"]);
  }
  // Somebody whose only profile is suspended has none to choose.
  for (const reader of ["visitor", "undecided", "member"] as const) {
    expect(await shown("/appeal", reader)).toEqual([
      "/appeal",
      false,
      "appeal",
    ]);
  }
  for (const address of ["/", "/about", "/@alex/42"]) {
    const expected = [address, false, "choice"];
    expect(await shown(address, "undecided")).toEqual(expected);
  }
  expect(await shown("/", "member")).toEqual(["/home", false, "home"]);
  expect(open("/signup", "undecided")).toBeUndefined();
});

test("a page without the sign-in offers it above itself", async () => {
  const has = (address: string, reader: Reader) => open(address, reader)!.door;
  for (const address of ["/", "/home", "/lists/1"]) {
    expect(has(address, "visitor")).toBe(true);
    expect(has(address, "member")).toBe(false);
    expect(has(address, "undecided")).toBe(false);
  }
  for (const address of ["/@alex", "/@alex/42", "/about", "/settings/a"]) {
    expect(has(address, "visitor")).toBe(false);
  }
  const above = openSignIn();
  await above.loaded;
  expect([above.area, above.door]).toEqual(["sign-in", false]);
});

test("only the parts of one profile share a page", () => {
  const share = (one: string, other: string) =>
    open(one, "member")!.shares(open(other, "member")!);
  expect(share("/@alex", "/@alex/media")).toBe(true);
  expect(share("/@alex/media", "/@alex/with_replies")).toBe(true);
  expect(share("/@alex", "/@alex")).toBe(false);
  expect(share("/@alex", "/@carol/media")).toBe(false);
  expect(share("/@alex", "/@alex/42")).toBe(false);
  expect(share("/@alex/41", "/@alex/42")).toBe(false);
});
