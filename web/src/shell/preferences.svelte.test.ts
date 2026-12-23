import { beforeEach, expect, test, vi } from "vitest";
import { Preferences } from "./preferences.svelte.ts";

let stored: Map<string, string>;

beforeEach(() => {
  stored = new Map();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => stored.get(key) ?? null,
    setItem: (key: string, value: string) => stored.set(key, value),
  });
  return () => vi.unstubAllGlobals();
});

test("the browser decides until the person does", () => {
  const speak = (...languages: string[]) => {
    vi.stubGlobal("navigator", { languages });
    return new Preferences().language;
  };
  expect(speak("fr-FR", "de-AT", "en")).toBe("de");
  expect(speak("en-GB", "de")).toBe("en");
  expect(speak("fr")).toBe("en");
  expect(speak()).toBe("en");
  expect(new Preferences()).toMatchObject({ scheme: "system", keys: true });
  expect(stored).toHaveLength(0);

  new Preferences().choose("language", "de");
  expect(speak("en")).toBe("de");
});

test("a choice survives a reload and leaves the others alone", () => {
  const first = new Preferences();
  const second = new Preferences();
  first.choose("scheme", "dark");
  second.choose("keys", "off");
  expect(first).toMatchObject({ scheme: "dark", keys: true });
  expect(new Preferences()).toMatchObject({ scheme: "dark", keys: false });
});

test("unknown values and a browser without storage do no harm", () => {
  stored.set("fedis-scheme", "constructor");
  expect(new Preferences().scheme).toBe("system");

  const blocked = () => {
    throw new DOMException("Blocked", "SecurityError");
  };
  vi.stubGlobal("localStorage", { getItem: blocked, setItem: blocked });
  const preferences = new Preferences();
  preferences.choose("scheme", "light");
  expect(preferences.scheme).toBe("light");
});
