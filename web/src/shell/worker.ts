import type { Connection } from "../api/connection.svelte.ts";

const ADDRESS = "/worker.js";

interface Policy {
  createScriptURL(address: string): string;
}
/** Nothing but this address can become a worker. */
const rules: Policy = {
  createScriptURL(address) {
    if (address !== ADDRESS) throw new TypeError("Not the worker of Fedis");
    return address;
  },
};
const { trustedTypes } = globalThis as {
  trustedTypes?: { createPolicy(name: string, rules: Policy): Policy };
};
const policy = trustedTypes?.createPolicy("fedis-worker", rules) ?? rules;

/** Register the worker or look for a newer version of it. */
export const register = (): Promise<ServiceWorkerRegistration> =>
  navigator.serviceWorker.register(policy.createScriptURL(ADDRESS));

/** The worker asks who acts for a profile and then opens an alert there. */
type Message = { profile?: string } | { open: string };

/** Keep the worker of somebody who is signed in and open what an alert is about. */
export async function start(
  api: Connection,
  signal: AbortSignal,
): Promise<void> {
  const { serviceWorker } = navigator;
  serviceWorker.addEventListener(
    "message",
    ({ data, ports: [port] }: MessageEvent<Message>) => {
      if ("open" in data) location.assign(data.open);
      else if (data.profile === api.session?.acting?.membership) {
        port?.postMessage(null);
      }
    },
    { signal },
  );
  serviceWorker.startMessages();
  // Without it only alerts and the page for a lost connection are missing.
  await register().catch(() => {});
}

/**
 * Nobody is signed in here any more. Fedis has already forgotten this device.
 * Tell its provider as well and take away what is still on the screen.
 */
export async function retire(): Promise<void> {
  const registration = await navigator.serviceWorker.getRegistration();
  const alerts = (await registration?.getNotifications()) ?? [];
  for (const alert of alerts) alert.close();
  const device = await registration?.pushManager?.getSubscription();
  await device?.unsubscribe();
}
