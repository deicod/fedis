import { SvelteMap } from "svelte/reactivity";
import {
  type Alert,
  alerts,
  event,
  clear,
  dismiss,
  later,
  mark,
  type Marker,
  marker,
} from "../api/alerts.ts";
import type { Connection, Options } from "../api/connection.svelte.ts";
import type { Live } from "../api/live.svelte.ts";
import type { Page } from "../api/reading.ts";
import { type Needs, type Store, tick } from "../api/store.ts";
import type { Kind } from "./feed.svelte.ts";

/** As many as a list of posts asks for */
const FIRST = "/api/v2/notifications?limit=20";
/** Give up on the marker after this many tries until the next look. */
const TRIES = 5;

/**
 * The entries of an open inbox. Each stands for a group of alerts as it was
 * when Fedis sent it. If more join the group, a new entry waits above the list
 * like any other and replaces this one as soon as somebody asks for it.
 */
export class Inbox implements Kind {
  /** Somebody can withdraw a request or take a like back. */
  readonly fleeting = true;
  /** What had been read before. Later entries are new. */
  #since = $state<string>();
  readonly #api: Connection;
  readonly #store: Store;
  readonly #live: Live | undefined;
  readonly #signal: AbortSignal;
  readonly #path: string;
  readonly #alerts = new SvelteMap<string, Alert>();
  #arrived: string[] = [];
  /** The first page, for whoever looks for an entry */
  #arrive!: (ids: string[]) => void;
  readonly #newest = new Promise<string[]>((done) => (this.#arrive = done));
  /** Groups that somebody has dismissed or answered, and until when */
  readonly #settled = new SvelteMap<string, number>();
  /** The whole inbox was emptied then. */
  #cleared = $state(0);
  /** The latest entry that was on screen */
  #seen = "0";
  /** What Fedis knows about that */
  #known: Marker | undefined;
  #saving: Promise<void> | undefined;

  constructor(
    api: Connection,
    live: Live | undefined,
    signal: AbortSignal,
    mentions = false,
  ) {
    this.#api = api;
    this.#store = api.store;
    this.#live = live;
    this.#signal = signal;
    this.#path = mentions ? `${FIRST}&types[]=mention` : FIRST;
    live?.follow({ refresh: () => this.save() }, signal);
  }

  /** The newest page. It waits for the marker, which tells what is new. */
  readonly first = async (api: Connection, options: Options): Promise<Page> => {
    const known = this.#since === undefined && this.save().catch(() => {});
    const page = await this.page(api, this.#path, options);
    // Until then no list has this page.
    this.#arrived = page.ids;
    await known;
    this.#arrived = [];
    this.#arrive(page.ids);
    return page;
  };

  /**
   * The entry that a device was told about. Others can have joined its group
   * since. Undefined if it is further down. Fails as `missing` if it is gone.
   */
  async find(id: string): Promise<string | undefined> {
    const page = await this.#newest;
    if (page.includes(id)) return id;
    const one = await event(this.#api, id, { signal: this.#signal });
    return page.findLast((entry) => {
      const found = this.get(entry);
      return (
        found?.type === one.type && found.post === one.post && later(entry, id)
      );
    });
  }

  readonly page = (
    api: Connection,
    path: string,
    options?: Options,
  ): Promise<Page> =>
    alerts(
      api,
      path,
      (found) => {
        for (const alert of found) this.#alerts.set(alert.id, alert);
      },
      options,
    );

  /** Undefined if it is gone, for example together with its post */
  get(id: string): Alert | undefined {
    const alert = this.#alerts.get(id);
    if (!alert) return undefined;
    const { asOf, key, people, post } = alert;
    const settled = Math.max(this.#cleared, this.#settled.get(key) ?? 0);
    return asOf > settled &&
      (post === undefined || this.#store.post(post)) &&
      // Without the blocked person a group comes with the next answer.
      !people.some((person) => this.#store.blocked(person))
      ? alert
      : undefined;
  }

  /** A group can return on an older page. The latest entry has all of it. */
  existing(_: Connection, ids: string[]): string[] {
    const groups: Record<string, string> = {};
    return ids.filter((id) => {
      const alert = this.get(id);
      return alert && (groups[alert.key] ??= id) === id;
    });
  }

  /** Forget all entries but these and tell what they refer to. */
  keep(ids: string[]): Needs {
    const kept = [...ids, ...this.#arrived];
    for (const id of [...this.#alerts.keys()]) {
      if (!kept.includes(id)) this.#alerts.delete(id);
    }
    const rest = [...this.#alerts.values()];
    return {
      posts: rest.flatMap(({ post }) => post ?? []),
      people: rest.flatMap(({ people }) => people),
    };
  }

  /** Whether nobody had read it when this list was opened */
  fresh = (id: string): boolean =>
    this.#since !== undefined && later(id, this.#since);

  /** The list begins again. What was on screen so far is not new any more. */
  renew = (): void => {
    if (later(this.#seen, this.#since ?? "0")) this.#since = this.#seen;
  };

  /** These are on screen. Move the marker to the latest, never back. */
  see(ids: string[]): void {
    const before = this.#seen;
    for (const id of ids) if (later(id, this.#seen)) this.#seen = id;
    // Nobody asked for this. If it fails, the next look makes up for it.
    if (this.#seen !== before) this.save().catch(() => {});
  }

  /** Tell Fedis what was on screen. One request at a time. */
  save(): Promise<void> {
    return (this.#saving ??= this.#save().finally(() => {
      this.#saving = undefined;
    }));
  }

  async #save(): Promise<void> {
    const known = async () => {
      this.#known ??= await marker(this.#api, { signal: this.#signal });
      return this.#known;
    };
    this.#since ??= (await known()).id;
    for (let n = 0; n < TRIES; n++) {
      if (!later(this.#seen, (await known()).id)) break;
      this.#signal.throwIfAborted();
      // Undefined if somebody else was faster. Only a new look tells how far.
      this.#known = await mark(this.#api, this.#seen, await known());
      if (this.#known) this.#live?.recount();
    }
  }

  /** Take an entry away at once. It returns if that fails. */
  async dismiss({ key }: Alert): Promise<void> {
    this.#settled.set(key, Infinity);
    try {
      await dismiss(this.#api, key);
    } catch (error) {
      this.#settled.delete(key);
      throw error;
    }
    this.settle(key);
  }

  /** Fedis has removed this entry. Only a later request can bring it back. */
  settle(key: string): void {
    this.#settled.set(key, tick());
    this.#live?.recount();
  }

  async clear(): Promise<void> {
    await clear(this.#api);
    this.#cleared = tick();
    this.#live?.recount();
  }
}
