import { afterEach, beforeEach, expect, test, vi } from "vitest";

type Listener = (event: Record<string, unknown>) => void;
interface Shown {
  title: string;
  tag: string;
  lang: string;
  renotify: boolean;
  data: { alert?: string; profile?: string };
}

let listeners: Record<string, Listener>;
let shown: Shown[];
let opened: string[];
let windows: { postMessage: ReturnType<typeof vi.fn>; focus: () => unknown }[];
let languages: string[];

beforeEach(async () => {
  [listeners, shown, opened, windows] = [{}, [], [], []];
  languages = ["fr-FR", "de-AT", "en"];
  vi.useFakeTimers();
  vi.stubGlobal("self", {
    addEventListener: (type: string, listener: Listener) => {
      listeners[type] = listener;
    },
    navigator: {
      get languages() {
        return languages;
      },
    },
    crypto,
    registration: {
      getNotifications: async ({ tag }: { tag: string }) =>
        shown.filter((one) => one.tag === tag).slice(-1),
      showNotification: async (title: string, options: Omit<Shown, "title">) =>
        void shown.push({ title, ...options }),
    },
    clients: {
      matchAll: async () => windows,
      openWindow: async (address: string) => void opened.push(address),
    },
  });
  vi.resetModules();
  await import("./worker.ts");
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

/** Send an event and wait for whatever the worker does with it. */
async function send(type: string, event: Record<string, unknown>) {
  let work: unknown;
  listeners[type]!({ ...event, waitUntil: (one: unknown) => (work = one) });
  await vi.runAllTimersAsync();
  await work;
}
const push = (message: unknown) =>
  send("push", { data: { json: () => message } });
const click = (data: unknown) =>
  send("notificationclick", { notification: { data, close() {} } });

function visit(request: Partial<Request>, answer: Promise<unknown>) {
  let given: Promise<unknown> | undefined;
  vi.stubGlobal("fetch", () => answer);
  listeners["fetch"]!({
    request: { mode: "navigate", method: "GET", ...request },
    respondWith: (one: Promise<unknown>) => (given = one),
  });
  return given;
}

test("only the way to a page passes the worker, and nothing is replaced", async () => {
  const page = new Response("page");
  expect(await visit({}, Promise.resolve(page))).toBe(page);
  expect(visit({ mode: "cors" }, Promise.resolve(page))).toBeUndefined();
  expect(visit({ method: "POST" }, Promise.resolve(page))).toBeUndefined();
});

test("without a connection a page says so and allows no scripts", async () => {
  const lost = () =>
    visit({}, Promise.reject(new TypeError())) as Promise<Response>;
  const page = await lost();
  expect(page.status).toBe(503);
  const text = await page.text();
  expect(text).toContain('<html lang="de">');
  expect(text).toContain("Keine Verbindung");
  expect(text).not.toMatch(/<script|\son\w+=|https?:/);
  const policy = page.headers.get("Content-Security-Policy")!;
  expect(policy).toMatch(/^default-src 'none'; style-src 'nonce-[\w-]+';/);
  expect(text).toContain(`nonce="${/nonce-([\w-]+)/.exec(policy)![1]}"`);

  languages = ["fr"];
  expect(await (await lost()).text()).toContain("No connection");
});

test("an alert is generic and the latest of a profile replaces the others", async () => {
  await push({
    notification_id: 7,
    membership: "2",
    title: "Carol",
    body: "a secret",
  });
  expect(shown[0]).toMatchObject({
    title: "Neue Benachrichtigung",
    body: "Öffne Fedis, um sie zu sehen.",
    tag: "fedis-2",
    renotify: true,
    data: { alert: "7", profile: "2" },
  });
  expect(JSON.stringify(shown)).not.toMatch(/Carol|secret/);
  await push({ notification_id: 9, membership: "2" });
  expect(shown[1]).toMatchObject({ renotify: true, data: { alert: "9" } });
  // Repeated and late ones ring no more and change nothing.
  for (const notification_id of [9, 8]) {
    await push({ notification_id, membership: "2" });
    expect(shown.at(-1)).toMatchObject({
      renotify: false,
      data: { alert: "9", profile: "2" },
    });
  }
  await push({ notification_id: 3, membership: "4" });
  expect(shown.at(-1)).toMatchObject({ tag: "fedis-4", renotify: true });
});

test("a push that makes no sense still shows an alert", async () => {
  await send("push", { data: null });
  await push(null);
  await push({ notification_id: "../admin", membership: { a: 1 } });
  expect(shown.map(({ data }) => data)).toEqual([{}, {}, {}]);
  await click(shown[2]!.data);
  expect(opened).toEqual(["/notifications"]);
});

test("a tap uses the window of that profile or opens another one", async () => {
  await click({ alert: "7", profile: "2" });
  expect(opened).toEqual(["/notifications?alert=7&profile=2"]);

  const messages: unknown[] = [];
  const page = (profile: string, focus: () => unknown = () => {}) => ({
    focus,
    postMessage: vi.fn((data: { profile?: string }, ports?: MessagePort[]) => {
      if (!ports) messages.push([profile, data]);
      else if (data.profile === profile) ports[0]!.postMessage(null);
    }),
  });
  vi.useRealTimers();
  const tap = async () => {
    let work: Promise<unknown>;
    listeners["notificationclick"]!({
      notification: { data: { alert: "7", profile: "2" }, close() {} },
      waitUntil: (one: Promise<unknown>) => (work = one),
    });
    await work!;
  };
  windows = [page("1"), page("2")];
  await tap();
  expect(opened).toHaveLength(1);
  expect(messages).toEqual([
    ["2", { open: "/notifications?alert=7&profile=2" }],
  ]);
  // Neither page acts for it, or the browser refuses to show the window.
  windows = [page("1")];
  await tap();
  windows = [page("2", () => Promise.reject(new DOMException()))];
  await tap();
  expect(opened).toHaveLength(3);
  expect(messages).toHaveLength(1);
});
