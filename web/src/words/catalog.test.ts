import { beforeEach, expect, test } from "vitest";
import { preferences } from "../shell/preferences.svelte.ts";
import { catalog } from "./catalog.ts";

beforeEach(() => () => preferences.choose("language", "en"));

test("texts follow the chosen language", () => {
  const words = catalog({
    en: { hello: "Hello", posts: (count: number) => `${count} posts` },
    de: { hello: "Hallo", posts: (count) => `${count} Beiträge` },
  });
  preferences.choose("language", "en");
  expect(words().hello).toBe("Hello");
  preferences.choose("language", "de");
  expect(words().posts(2)).toBe("2 Beiträge");
});

test("the check refuses a missing or an unknown text", () => {
  // npm run check fails if one of these is no error any more.
  // @ts-expect-error German lacks a text.
  catalog({ en: { a: "A", b: "B" }, de: { a: "A" } });
  // @ts-expect-error English lacks a text.
  catalog({ en: { a: "A" }, de: { a: "A", b: "B" } });
  // @ts-expect-error German forgets the number.
  catalog({ en: { a: (n: number) => `${n}` }, de: { a: "A" } });
});
