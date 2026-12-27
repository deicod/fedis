import { expect, test } from "vitest";
import { searchAddress, type Wanted } from "./people.ts";

const everybody: Wanted = {
  ...{ words: "", from: "everywhere", server: "", restricted: false },
};
const ask = (wanted: Partial<Wanted>) => {
  const address = searchAddress({ ...everybody, ...wanted }, "one.test");
  const { pathname, searchParams } = new URL(address, "https://one.test");
  expect(pathname).toBe("/api/v2/admin/accounts");
  expect(searchParams.get("limit")).toBe("40");
  searchParams.delete("limit");
  return Object.fromEntries(searchParams);
};

test("words are a name, a handle or a handle with its server", () => {
  expect(ask({})).toEqual({});
  expect(ask({ words: "  Ann   Smith " })).toEqual({ q: "Ann Smith" });
  expect(ask({ words: "100% & more" })).toEqual({ q: "100% & more" });
  expect(ask({ words: "@ann" })).toEqual({ username: "ann" });
  for (const words of ["@ann@Peer.test", "ann@peer.test"]) {
    expect(ask({ words })).toEqual({ username: "ann", by_domain: "peer.test" });
  }
  expect(ask({ words: "@ann@one.test" })).toEqual({
    ...{ username: "ann", origin: "local" },
  });
  expect(ask({ words: "@ann@b@c" })).toEqual({ q: "@ann@b@c" });
  expect(ask({ words: "@" })).toEqual({ q: "@" });
});

test("the server of a handle wins over the filter", () => {
  expect(ask({ words: "@ann@peer.test", from: "here" })).toEqual({
    ...{ username: "ann", by_domain: "peer.test" },
  });
});

test("filters name the origin, a server and restrictions", () => {
  expect(ask({ from: "here" })).toEqual({ origin: "local" });
  expect(ask({ from: "elsewhere", restricted: true })).toEqual({
    ...{ origin: "remote", status: "restricted" },
  });
  const from = "server";
  for (const server of ["peer.test", " PEER.test ", "https://peer.test/@ann"]) {
    expect(ask({ from, server })).toEqual({ by_domain: "peer.test" });
  }
  expect(ask({ from, server: "bücher.test" })).toEqual({
    by_domain: "xn--bcher-kva.test",
  });
  expect(ask({ from, server: "one.test" })).toEqual({ origin: "local" });
  // It counts only while it is on the page.
  expect(ask({ from: "elsewhere", server: "peer.test" })).toEqual({
    origin: "remote",
  });
});
