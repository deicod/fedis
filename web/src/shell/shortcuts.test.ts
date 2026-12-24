import { beforeEach, expect, test, vi } from "vitest";
import { preferences } from "./preferences.svelte.ts";
import { listen } from "./shortcuts.ts";

const home = vi.fn();
const inbox = vi.fn();
const write = vi.fn();
const next = vi.fn();
interface Event extends KeyboardEventInit {
  after?: number;
  field?: boolean;
  defaultPrevented?: boolean;
}
let press: (key: string, more?: Event) => boolean;
let modal: object | null;

beforeEach(() => {
  vi.resetAllMocks();
  modal = null;
  vi.stubGlobal("document", { querySelector: () => modal });
  const handle = listen([
    { name: "home", keys: ["g h"], run: home },
    { name: "inbox", keys: ["g n"], run: inbox },
    { name: "write", keys: ["n"], run: write },
    { name: "next", keys: ["j"], held: true, run: next },
  ]);
  let now = 5000;
  /** Whether the key was taken */
  press = (key, { after = 100, field = false, ...more } = {}) => {
    const preventDefault = vi.fn();
    handle({
      key,
      timeStamp: (now += after),
      target: { closest: () => (field ? {} : null) },
      preventDefault,
      ...more,
    } as unknown as KeyboardEvent);
    return preventDefault.mock.calls.length > 0;
  };
  return () => {
    preferences.choose("keys", "on");
    vi.unstubAllGlobals();
  };
});

test("a sequence wins over the single key at its end", () => {
  expect([press("g"), press("n")]).toEqual([false, true]);
  expect(inbox).toHaveBeenCalledOnce();
  expect(write).not.toHaveBeenCalled();
  expect(press("n")).toBe(true);
  expect(write).toHaveBeenCalledOnce();
});

test("a sequence ends after a second or with another key", () => {
  press("g");
  expect(press("h", { after: 1000 })).toBe(false);
  press("g");
  press("x");
  expect(press("h")).toBe(false);
  press("g");
  press("g");
  expect(press("h")).toBe(true);
  expect(home).toHaveBeenCalledOnce();
});

test.for([
  { ctrlKey: true },
  { metaKey: true },
  { altKey: true },
  { repeat: true },
  { isComposing: true },
  { defaultPrevented: true },
  { field: true },
])("a key does nothing with %o", (more) => {
  expect(press("n", more)).toBe(false);
  expect(write).not.toHaveBeenCalled();
});

test("a key that is held repeats only what allows it", () => {
  expect([press("j"), press("j", { repeat: true })]).toEqual([true, true]);
  expect(next).toHaveBeenCalledTimes(2);
  press("n", { repeat: true });
  expect(write).not.toHaveBeenCalled();
});

test("a key stays with the browser if there is nothing to do", () => {
  next.mockReturnValue(false);
  expect(press("j")).toBe(false);
  expect(next).toHaveBeenCalledOnce();
});

test("a dialog and the switch silence all keys", () => {
  modal = {};
  expect([press("n"), press("j", { repeat: true })]).toEqual([false, false]);
  modal = null;
  preferences.choose("keys", "off");
  expect([press("n"), press("j", { repeat: true })]).toEqual([false, false]);
  preferences.choose("keys", "on");
  expect(press("n")).toBe(true);
});
