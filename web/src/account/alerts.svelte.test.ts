import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import {
  type Call,
  empty,
  held,
  json,
  lost,
  opened,
  serve,
} from "../api/testing.ts";
import { Alerts, TYPES } from "./alerts.svelte.ts";

const KEY = "BA-_";
interface Device {
  endpoint: string;
  options: { applicationServerKey: ArrayBuffer };
  toJSON(): PushSubscriptionJSON;
  unsubscribe(): Promise<boolean>;
}

/** The subscription on the server of each membership */
let known: Record<string, { endpoint: string; alerts: unknown }>;
let calls: Call[];
let instead: (call: Call) => Response | Promise<Response> | undefined;
let vapid: { public_key: string } | undefined;
/** The device of this browser, and how often it had to register */
let device: Device | undefined;
let devices: number;
let refused: boolean;
let permission: NotificationPermission;
let ask: () => Promise<NotificationPermission>;

beforeEach(() => {
  [known, device, devices, refused] = [{}, undefined, 0, false];
  vapid = { public_key: KEY };
  permission = "default";
  ask = async () => (permission = "granted");
  instead = () => undefined;
  calls = serve((call) => instead(call) ?? respond(call));
  vi.stubGlobal("Notification", {
    get permission() {
      return permission;
    },
    requestPermission: vi.fn(() => ask()),
  });
  vi.stubGlobal("PushManager", {});
  const registration = {
    pushManager: {
      getSubscription: async () => device ?? null,
      async subscribe(options: PushSubscriptionOptionsInit) {
        if (refused) throw new DOMException("no service", "AbortError");
        if (device) throw new DOMException("other key", "InvalidStateError");
        expect(options.userVisibleOnly).toBe(true);
        return (device = register(options.applicationServerKey as string));
      },
    },
  };
  vi.stubGlobal("navigator", {
    languages: ["en"],
    serviceWorker: {
      register: vi.fn(async () => registration),
      ready: Promise.resolve(registration),
      getRegistration: async () => registration,
    },
  });
});
afterEach(() => vi.unstubAllGlobals());

function register(key: string): Device {
  const endpoint = `https://push.test/${++devices}`;
  const base64 = key.replaceAll("-", "+").replaceAll("_", "/");
  return {
    endpoint,
    options: {
      applicationServerKey: Uint8Array.from(atob(base64), (one) =>
        one.charCodeAt(0),
      ).buffer,
    },
    toJSON: () => ({ endpoint, keys: { auth: "a", p256dh: "p" } }),
    unsubscribe: async () => {
      device = undefined;
      return true;
    },
  };
}

/** Answer like Fedis. The bearer of a synthetic profile is its membership. */
function respond({ method, path, body, bearer }: Call): Response {
  if (path === "/browser") {
    const { membership } = body as { membership: string };
    return opened(membership, membership);
  }
  if (path === "/api/v2/instance") {
    return json({ configuration: { ...(vapid && { vapid }) } });
  }
  const { subscription, data } = (body ?? {}) as {
    subscription?: { endpoint: string };
    data?: { alerts: unknown };
  };
  if (method === "DELETE") {
    delete known[bearer!];
    return json({});
  }
  const endpoint = subscription?.endpoint ?? known[bearer!]?.endpoint;
  if (!endpoint) return empty(404);
  if (data) known[bearer!] = { endpoint, alerts: data.alerts };
  return json(known[bearer!]);
}
const changes = () =>
  calls.filter(
    ({ method, path }) => method !== "GET" && path.includes("subscription"),
  );

async function start(membership = "1") {
  const api = new Connection();
  await api.open(membership);
  const alerts = new Alerts(api);
  await alerts.load();
  return { api, alerts };
}

test("nobody is asked before somebody switches alerts on", async () => {
  const { alerts } = await start();
  expect(alerts.on).toBe(false);
  expect(Notification.requestPermission).not.toHaveBeenCalled();
  expect(navigator.serviceWorker.register).not.toHaveBeenCalled();

  const turned = alerts.turn(true);
  // Browsers ignore the question once the click is over.
  expect(Notification.requestPermission).toHaveBeenCalledOnce();
  expect(alerts.on).toBe(true);
  expect(await turned).toBe(true);
  expect(alerts.on).toBe(true);
  expect(changes().map(({ method, body }) => ({ method, body }))).toEqual([
    {
      method: "POST",
      body: {
        subscription: {
          endpoint: "https://push.test/1",
          keys: { auth: "a", p256dh: "p" },
          standard: true,
        },
        data: { policy: "all", alerts: TYPES },
      },
    },
  ]);
  // A later visit finds them on.
  expect((await start()).alerts.on).toBe(true);
});

test("a refusal says how to go on and a later permission is enough", async () => {
  const { alerts } = await start();
  ask = async () => permission;
  expect(await alerts.turn(true)).toBe(false);
  expect([alerts.on, alerts.problem]).toEqual([false, "unanswered"]);
  permission = "denied";
  expect(await alerts.turn(true)).toBe(false);
  expect([alerts.on, alerts.problem]).toEqual([false, "blocked"]);
  expect(changes()).toHaveLength(0);
  expect((await start()).alerts.problem).toBe("blocked");

  // Somebody changes the settings of the browser and comes back.
  permission = "granted";
  alerts.review();
  expect(alerts.problem).toBeUndefined();
  refused = true;
  expect(await alerts.turn(true)).toBe(false);
  expect([alerts.on, alerts.problem]).toEqual([false, "provider"]);
  refused = false;
  expect(await alerts.turn(true)).toBe(true);
  expect(alerts.problem).toBeUndefined();

  // Without the permission nothing would be shown, whatever Fedis knows.
  permission = "denied";
  alerts.review();
  expect([alerts.on, alerts.problem]).toEqual([false, "blocked"]);
  expect((await start()).alerts.on).toBe(false);
});

test("without a way to send or show alerts the page says so", async () => {
  vapid = undefined;
  expect((await start()).alerts.missing).toBe("server");
  vi.stubGlobal("navigator", { languages: ["en"] });
  expect((await start()).alerts.missing).toBe("browser");
});

test("profiles share the device and each has its own choice", async () => {
  const one = await start("1");
  await one.alerts.turn(true);
  const two = await start("2");
  expect(two.alerts.on).toBe(false);
  await two.alerts.turn(true);
  expect(devices).toBe(1);
  await two.alerts.choose("mention", false);
  await one.alerts.turn(false);
  expect(one.alerts.on).toBe(false);
  // The other profile still needs the device.
  expect(device).toBeDefined();
  expect(known).toEqual({
    2: {
      endpoint: "https://push.test/1",
      alerts: { ...TYPES, mention: false },
    },
  });
  expect((await start("2")).alerts.types.mention).toBe(false);
});

test("a device that Fedis does not know counts as off until it registers", async () => {
  await (await start()).alerts.turn(true);
  // The browser got another address, for example after its data was cleared.
  device = register(KEY);
  const { alerts } = await start();
  expect(alerts.on).toBe(false);
  await alerts.turn(true);
  expect(known["1"]!.endpoint).toBe("https://push.test/2");

  // The server has another key, and the old address works only with the old one.
  vapid = { public_key: "BBBB" };
  const next = (await start()).alerts;
  expect(known["1"]!.endpoint).toBe(device!.endpoint);
  expect(next.on).toBe(false);
  expect(await next.turn(true)).toBe(true);
  expect(known["1"]!.endpoint).toBe("https://push.test/3");
});

test("a lost answer shows what Fedis has done", async () => {
  const { alerts } = await start();
  let once = true;
  instead = (call) => {
    if (call.method !== "POST" || call.path === "/browser" || !once) return;
    once = false;
    respond(call);
    return lost();
  };
  await expect(alerts.turn(true)).rejects.toThrow("unreachable");
  expect(alerts.on).toBe(true);

  instead = ({ method }) => (method === "DELETE" ? empty(503) : undefined);
  await expect(alerts.turn(false)).rejects.toThrow("unreachable");
  expect(alerts.on).toBe(true);
});

test("types change one after the other and a failure is taken back", async () => {
  const { alerts } = await start();
  await alerts.turn(true);
  const { reply, release } = held();
  instead = ({ method }) => (method === "PUT" ? reply : undefined);
  const first = alerts.choose("follow", false);
  const second = alerts.choose("reblog", true);
  expect(alerts.types).toEqual({ ...TYPES, follow: false, reblog: true });
  await vi.waitFor(() => expect(changes()).toHaveLength(2));
  instead = () => undefined;
  release(empty(503));
  await expect(first).rejects.toThrow("unreachable");
  await second;
  expect(alerts.types).toEqual({ ...TYPES, reblog: true });
  expect(known["1"]!.alerts).toEqual({ ...TYPES, reblog: true });
});

test("an older failure takes back no newer choice", async () => {
  const { alerts } = await start();
  await alerts.turn(true);
  let requests = 0;
  const { reply, release } = held();
  instead = ({ method }) =>
    method === "PUT" && ++requests === 1 ? reply : undefined;
  const [first, ...others] = [false, true, false].map((on) =>
    alerts.choose("mention", on),
  );
  await vi.waitFor(() => expect(requests).toBe(1));
  release(empty(503));
  await expect(first).rejects.toThrow("unreachable");
  expect(alerts.types.mention).toBe(false);
  await Promise.all(others);
  expect(alerts.types.mention).toBe(false);
  expect(known["1"]!.alerts).toEqual({ ...TYPES, mention: false });
  expect((await start()).alerts.types.mention).toBe(false);
});

test("the last press of the switch counts, whatever happens to the first", async () => {
  const { alerts } = await start();
  await alerts.turn(true);
  const { reply, release } = held();
  let requests = 0;
  instead = ({ method }) =>
    method === "DELETE" && ++requests === 1 ? reply : undefined;
  const first = alerts.turn(false);
  const others = [alerts.turn(true), alerts.turn(false)];
  await vi.waitFor(() => expect(requests).toBe(1));
  release(empty(503));
  await expect(first).rejects.toThrow("unreachable");
  expect(alerts.on).toBe(false);
  await Promise.all(others);
  expect(alerts.on).toBe(false);
  expect(known).toEqual({});
});

test("a permission that comes late counts for no other profile", async () => {
  const { api, alerts } = await start();
  let allow!: () => void;
  ask = () =>
    new Promise((done) => {
      allow = () => done((permission = "granted"));
    });
  const turned = alerts.turn(true);
  await vi.waitFor(() => expect(allow).toBeDefined());
  await api.open("2");
  allow();
  await turned.catch(() => {});
  expect(changes()).toHaveLength(0);
  expect(known).toEqual({});
});
