import { expect, test } from "vitest";
import { begunAt, namesIn } from "./names.ts";

test("names stand where Fedis finds them", () => {
  const names = (text: string) => namesIn(text, "one.test");
  expect(names("@Alex, (@bob@peer.test) and @alex@ONE.test!")).toEqual([
    "alex",
    "bob@peer.test",
  ]);
  expect(names("Ask @kim.lee... or @kim-lee")).toEqual(["kim.lee", "kim-lee"]);
  expect(names('"@a"\n@b\t@c;@d')).toEqual(["a", "b", "c", "d"]);
  // Neither addresses nor halves of words name anybody.
  for (const text of [
    "https://one.test/@alex",
    "alex@one.test",
    "@alex/42",
    "@",
    "@@alex",
    "@alex\u00a0",
    "@älex",
    "@bob@peer.test/",
  ]) {
    expect(names(text)).toEqual([]);
  }
  const start = performance.now();
  names(`@${"a.".repeat(50_000)}`);
  names("@a".repeat(50_000));
  expect(performance.now() - start).toBeLessThan(1000);
});

test("suggestions belong to the word at the caret", () => {
  const begun = (text: string, rest = "") => begunAt(text + rest, text.length);
  expect(begun("Hello @ca")).toEqual({
    ...{ kind: "person", start: 6, query: "ca" },
  });
  expect(begun("(@carol@pe", ")")).toMatchObject({ query: "carol@pe" });
  expect(begun("@carol@")).toMatchObject({ start: 0, query: "carol@" });
  expect(begun("Rain #Übe")).toEqual({
    ...{ kind: "hashtag", start: 5, query: "Übe" },
  });
  expect(begun("＃雨の日")).toMatchObject({ kind: "hashtag", start: 0 });
  // Long texts count from their beginning.
  expect(begun(`${"word ".repeat(200)}@bob`)).toMatchObject({ start: 1000 });
  for (const text of ["@c", "#", "@", "a@carol", "https://a.test/#part", ""]) {
    expect(begun(text)).toBeUndefined();
  }
  // Somebody corrects the middle of a name.
  expect(begun("@car", "ol")).toBeUndefined();
  expect(begun("@carol ")).toBeUndefined();
});
