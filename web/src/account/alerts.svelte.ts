import type { Connection, Options } from "../api/connection.svelte.ts";
import type { AlertType } from "../api/entities.ts";
import {
  chooseTypes,
  subscribe,
  type Subscribed,
  subscribed,
  type Types,
  unsubscribe,
} from "../api/pushing.ts";
import { instance } from "../api/reading.ts";
import type { Store } from "../api/store.ts";
import { register } from "../shell/worker.ts";

/** In the order of the page. Likes and boosts can wait until the next visit. */
export const TYPES: Types = {
  mention: true,
  quote: true,
  follow_request: true,
  follow: true,
  status: true,
  reblog: false,
  favourite: false,
};

/** Why alerts are not on after somebody has asked for them */
export type Problem =
  /** The browser refuses and does not ask any more. */
  | "blocked"
  /** Somebody has closed the question of the browser. */
  | "unanswered"
  /** The browser could not register with its push service. */
  | "provider";

/** The alerts of this browser for one profile */
export class Alerts {
  /** What has to change before anybody can switch them on */
  missing = $state<"browser" | "server">();
  loaded = $state(false);
  problem = $state<Problem>();
  #types = $state.raw(TYPES);
  /** Fedis knows this device and the browser shows what it sends. */
  #active = $state(false);
  /** What somebody has just asked for */
  #wanted = $state<boolean>();
  /** One change after the other, so the last choice wins */
  #queue: Promise<unknown> = Promise.resolve();
  #key = "";
  readonly #api: Connection;
  /** Another profile brings another store. */
  readonly #store: Store;

  constructor(api: Connection) {
    this.#api = api;
    this.#store = api.store;
  }

  async load(options?: Options): Promise<void> {
    if (
      !("serviceWorker" in navigator) ||
      !("PushManager" in globalThis) ||
      !("Notification" in globalThis)
    ) {
      this.missing = "browser";
    } else {
      const { configuration } = await instance(this.#api, options);
      this.#key = configuration.vapid?.public_key ?? "";
      if (this.#key) await this.#look(options);
      else this.missing = "server";
    }
    this.loaded = true;
  }

  get on(): boolean {
    return this.#wanted ?? this.#active;
  }

  get types(): Types {
    return this.#types;
  }

  /** Compare what Fedis knows with this browser. */
  async #look(options?: Options): Promise<void> {
    const known = await subscribed(this.#api, options);
    if (known) this.#types = { ...TYPES, ...known.alerts };
    const registration = await navigator.serviceWorker.getRegistration();
    const device = await registration?.pushManager.getSubscription();
    this.#active =
      !!device && known?.endpoint === device.endpoint && this.#fits(device);
    this.review();
  }

  /** The permission can change in the settings of the browser at any time. */
  review = (): void => {
    const { permission } = Notification;
    if (permission !== "granted") this.#active = false;
    if (permission === "denied") this.problem = "blocked";
    else if (this.problem === "blocked") this.problem = undefined;
  };

  /**
   * Call it right after a click, because browsers ask for permission only then.
   * True if alerts are on, or off, as somebody wanted.
   */
  turn(on: boolean): Promise<boolean> {
    this.problem = undefined;
    this.#wanted = on;
    const asked = on ? Notification.requestPermission() : undefined;
    return this.#next(async () => {
      try {
        if (on) await this.#turnOn(await asked!);
        else {
          await unsubscribe(this.#api);
          this.#active = false;
        }
      } catch (error) {
        // Fedis can have done it although the answer was lost.
        await this.#look().catch(() => {});
        throw error;
      } finally {
        // Somebody can have changed their mind meanwhile.
        if (this.#wanted === on) this.#wanted = undefined;
      }
      return this.#active === on;
    });
  }

  async #turnOn(permission: NotificationPermission): Promise<void> {
    if (permission !== "granted") {
      this.problem = permission === "denied" ? "blocked" : "unanswered";
      return;
    }
    let device: PushSubscription;
    try {
      device = await this.#device();
    } catch (error) {
      if (!(error instanceof DOMException)) throw error;
      this.problem = "provider";
      return;
    }
    // The question of the browser can stay open for long.
    if (this.#api.store !== this.#store) return;
    const known: Subscribed = await subscribe(
      this.#api,
      device.toJSON(),
      this.#types,
    );
    this.#active = known.endpoint === device.endpoint;
  }

  /** With another key of the server no alert reaches this address any more. */
  #fits({ options }: PushSubscription): boolean {
    return encode(options.applicationServerKey) === this.#key;
  }

  /** All profiles in this browser share one device. */
  async #device(): Promise<PushSubscription> {
    await register();
    const { pushManager } = await navigator.serviceWorker.ready;
    const old = await pushManager.getSubscription();
    if (old && this.#fits(old)) return old;
    await old?.unsubscribe();
    return pushManager.subscribe({
      userVisibleOnly: true,
      applicationServerKey: this.#key,
    });
  }

  /** Choose whether alerts of one type arrive. */
  choose(type: AlertType, wanted: boolean): Promise<void> {
    const change = (on: boolean) => {
      this.#types = { ...this.#types, [type]: on };
    };
    change(wanted);
    return this.#next(async () => {
      try {
        await chooseTypes(this.#api, this.#types);
      } catch (error) {
        change(!wanted);
        throw error;
      }
    });
  }

  #next<T>(work: () => Promise<T>): Promise<T> {
    const done = this.#queue.then(() => {
      if (this.#api.store === this.#store) return work();
      throw new DOMException("Another profile", "AbortError");
    });
    this.#queue = done.catch(() => {});
    return done;
  }
}

/** As the server writes its key */
const encode = (key: ArrayBuffer | null): string =>
  btoa(String.fromCharCode(...new Uint8Array(key ?? [])))
    .replaceAll("+", "-")
    .replaceAll("/", "_")
    .replaceAll("=", "");
