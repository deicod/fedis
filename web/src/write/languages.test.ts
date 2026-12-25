import { beforeEach, expect, test, vi } from "vitest";
import { languages, spoken } from "./languages.ts";

beforeEach(() => {
  vi.stubGlobal("navigator", {
    ...{ language: "pt-BR", languages: ["pt-BR", "pt", "en-US"] },
  });
  return () => vi.unstubAllGlobals();
});

test("the languages of the reader come first and none appears twice", () => {
  const { yours, others } = languages("de", ["de-CH", "pt"]);
  expect(yours).toEqual([
    { tag: "de-CH", name: "Schweizer Hochdeutsch" },
    { tag: "pt", name: "Portugiesisch" },
    { tag: "en", name: "Englisch" },
  ]);
  const names = [...yours, ...others].map(({ name }) => name);
  expect(names).toContain("Arabisch");
  expect(new Set(names).size).toBe(names.length);
  expect(others.length).toBeGreaterThan(100);
  // Umlauts stand where Germans look for them.
  const near = names.filter((name) => ["Färöisch", "Finnisch"].includes(name));
  expect(near).toEqual(["Färöisch", "Finnisch"]);
});

test("a tag that the browser refuses stays on offer", () => {
  expect(languages("en", ["zh-cmn"]).yours[0]).toEqual({
    ...{ tag: "zh-cmn", name: "zh-cmn" },
  });
});

test("a new draft begins with the language of the browser", () => {
  expect(spoken()).toBe("pt");
  vi.stubGlobal("navigator", { language: "not a tag" });
  expect(spoken()).toBe("en");
});
