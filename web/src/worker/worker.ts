import tokens from "../parts/tokens.css?inline";
import { words } from "./words.ts";

/**
 * Shows alerts and tells when there is no connection. It stores neither files
 * nor answers, so nobody reads an old page or somebody else's data from here.
 */
declare const self: ServiceWorkerGlobalScope;

/** Firefox lets a click open windows for no longer than a second. */
const PATIENCE = 300;

// Without any files of its own a new version can take over at once.
self.addEventListener("install", (event) => {
  event.waitUntil(self.skipWaiting());
});
self.addEventListener("activate", (event) => {
  event.waitUntil(self.clients.claim());
});

self.addEventListener("fetch", (event) => {
  const { request } = event;
  // The browser handles everything but the way to a page.
  if (request.mode !== "navigate" || request.method !== "GET") return;
  event.respondWith(fetch(request).catch(offline));
});

function offline(): Response {
  const { lang, offline, explain, retry } = words(self.navigator.languages);
  const nonce = self.crypto.randomUUID();
  const page = `<!doctype html>
<html lang="${lang}">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${offline} · Fedis</title>
<style nonce="${nonce}">${tokens}
body { max-inline-size: 38rem; margin: 0; padding: var(--space-6) var(--space-4); background: var(--page); color: var(--ink); font: var(--text-body) / var(--line) var(--typeface); }
h1 { font-size: var(--text-title); }
a { display: inline-block; padding: var(--space-3) 0; color: var(--pine); }
</style>
<main>
<h1>${offline}</h1>
<p>${explain}</p>
<a href="">${retry}</a>
</main>
</html>`;
  return new Response(page, {
    status: 503,
    headers: {
      "Cache-Control": "no-store",
      "Content-Security-Policy": `default-src 'none'; style-src 'nonce-${nonce}'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`,
      "Content-Type": "text/html; charset=utf-8",
      "Referrer-Policy": "no-referrer",
    },
  });
}

/** What an alert leads to. The profile is one membership of the person. */
interface Target {
  alert?: string | undefined;
  profile?: string | undefined;
}

self.addEventListener("push", (event) => {
  event.waitUntil(announce(read(event.data)));
});

/** Browsers want an alert for every push, even for one that makes no sense. */
function read(data: PushMessageData | null): Target {
  const number = (value: unknown) =>
    /^\d{1,19}$/.test(String(value)) ? String(value) : undefined;
  try {
    const { notification_id, membership } = data!.json();
    return { alert: number(notification_id), profile: number(membership) };
  } catch {
    return {};
  }
}

/** All alerts read the same, so the latest takes the place of the last one. */
async function announce({ alert, profile }: Target): Promise<void> {
  const tag = `fedis-${profile ?? ""}`;
  const [shown] = await self.registration.getNotifications({ tag });
  const before = (shown?.data as Target | undefined)?.alert;
  // Fedis repeats a push after a lost answer, and an old one can come late.
  const known = !!alert && !!before && BigInt(before) >= BigInt(alert);
  const { lang, alert: title, look } = words(self.navigator.languages);
  const options: NotificationOptions & { renotify: boolean } = {
    body: look,
    lang,
    tag,
    renotify: !known,
    icon: "/icon-192.png",
    badge: "/badge.png",
    data: { alert: known ? before : alert, profile } satisfies Target,
  };
  await self.registration.showNotification(title, options);
}

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil(open((event.notification.data ?? {}) as Target));
});

/** Use a window that acts for the profile, or open one. */
async function open({ alert, profile }: Target): Promise<void> {
  const query = new URLSearchParams({
    ...(alert && { alert }),
    ...(profile && { profile }),
  });
  const address = `/notifications${query.size ? `?${query}` : ""}`;
  const windows = await self.clients.matchAll({
    type: "window",
    includeUncontrolled: true,
  });
  try {
    const one = await Promise.any(windows.map((one) => ask(one, profile)));
    await one.focus();
    one.postMessage({ open: address });
  } catch {
    await self.clients.openWindow(address);
  }
}

/** Fails unless the page answers in time. Those of the server never do. */
function ask(one: WindowClient, profile: string | undefined) {
  return new Promise<WindowClient>((resolve, reject) => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = () => resolve(one);
    setTimeout(reject, PATIENCE);
    one.postMessage({ profile }, [port2]);
  });
}
