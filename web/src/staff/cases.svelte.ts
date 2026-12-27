import { SvelteMap } from "svelte/reactivity";
import * as api from "../api/cases.ts";
import type { Case, Correction, Kind, Step } from "../api/cases.ts";
import type { Options } from "../api/connection.svelte.ts";
import { isFailure } from "../api/failure.ts";
import type { Desk } from "../api/staff.ts";
import type { Store } from "../api/store.ts";

export type View = "waiting" | "closed";

/** A list on screen is at most this old, in milliseconds. */
const REST = 60_000;

/** How many profiles are read at once */
const TOGETHER = 5;

/** A decision as Fedis expects it, without its case */
export interface Decided {
  path: string;
  body: { type: Kind; text?: string } & Record<string, string>;
}

/** IDs in the order of the page, with cases that have changed since */
interface List {
  ids: string[];
  more: boolean;
}

/** Only a `quiet` one does without another login and then gives up. */
type Asking = Options & { quiet?: boolean };

/** Identities start at 1 and grow by one. */
const order = (a: string, b: string) => Number(a) - Number(b);

/** What a step leads to */
const reached: Record<Step, (now: Case) => boolean> = {
  assign_to_self: (now) => now.assigned && now.assigned_to_self,
  unassign: (now) => !now.assigned,
  resolve: (now) =>
    now.action_taken && now.action_taken_by_account?.id !== api.HERE,
  reopen: (now) => !now.action_taken,
};

/** The queue and the case next to it. Both show the same state of a case. */
export class Cases {
  readonly #known = new SvelteMap<string, Case>();
  #lists = $state.raw<Partial<Record<View, List>>>({});
  /** The case that is open */
  chosen = $state<string>();
  /** The login has ended, and the queue waits for another one. */
  locked = $state(false);
  /** Cases that somebody here has read or changed since a list was asked for */
  #fresh: string[] = [];
  /** When to read each list again */
  #due: Partial<Record<View, number>> = {};
  /** A list is on its way. */
  busy = $state(false);
  /** Ends with that list, whatever becomes of it */
  #running: Promise<void> = Promise.resolve();
  /** The page that has asked for it */
  #asker: AbortSignal | undefined;

  get(id: string): Case | undefined {
    return this.#known.get(id);
  }

  /** The cases on the page, or nothing before they have arrived */
  rows(view: View): Case[] | undefined {
    return this.#lists[view]?.ids
      .map((id) => this.#known.get(id))
      .filter((one) => one !== undefined)
      .filter((one) => one.action_taken === (view === "closed"));
  }

  more(view: View): boolean {
    return this.#lists[view]?.more ?? false;
  }

  /** Whether somebody who looks at the list needs a newer one */
  due(view: View): boolean {
    return !this.locked && Date.now() >= (this.#due[view] ?? 0);
  }

  /** How many cases wait. Nobody counts those behind the last page. */
  get count(): string | undefined {
    const rows = this.rows("waiting");
    return rows && `${rows.length}${this.more("waiting") ? "+" : ""}`;
  }

  /** Find the next available case, without keeping pages that nobody sees. */
  async next(
    desk: Desk,
    id: string,
    options: Asking = {},
  ): Promise<string | undefined> {
    await this.#running;
    if (!this.#lists.waiting) await this.load(desk, "waiting", options);
    const available = (one: Case) =>
      one.id !== id && (!one.assigned || one.assigned_to_self);
    const others = (this.rows("waiting") ?? []).filter(available);
    const later = others.find((one) => order(one.id, id) > 0);
    const list = this.#lists.waiting;
    if (later || !list?.more) return (later ?? others[0])?.id;

    return this.#run(
      desk,
      async (bearer) => {
        let earlier = others[0]?.id;
        const { signal } = options;
        for (let at = list.ids.at(-1); at;) {
          const page = await api.openCases(bearer, at, { signal });
          for (const one of page.cases) {
            if (!available(one)) continue;
            if (order(one.id, id) > 0) return one.id;
            earlier ??= one.id;
          }
          const last = page.cases.at(-1)?.id;
          if (!page.more || !last || order(last, at) <= 0) break;
          at = last;
        }
        return earlier;
      },
      options,
    );
  }

  /**
   * Read the list again as far as it is on the page, or one page further.
   * False if this page has already asked. Another page waits for its turn,
   * because the one before can be gone. Fedis records every page.
   */
  async load(
    desk: Desk,
    view: View,
    { further = false, ...options }: Asking & { further?: boolean } = {},
  ): Promise<boolean> {
    while (this.busy) {
      if (this.#asker === options.signal) return false;
      await this.#running;
    }
    options.signal?.throwIfAborted();
    this.busy = true;
    this.#asker = options.signal;
    let finish!: () => void;
    this.#running = new Promise((resolve) => (finish = resolve));
    this.#due[view] = Infinity;
    this.#fresh = [];
    let next = Date.now() + REST;
    try {
      const { signal } = options;
      await this.#run(
        desk,
        async (bearer) => {
          const before = this.#lists[view]?.ids ?? [];
          const last = before.at(-1);
          const list: List = { ids: further ? [...before] : [], more: true };
          const passed = (id: string) =>
            !last || order(id, last) * (view === "waiting" ? 1 : -1) >= 0;
          for (let at = further ? last : undefined; ;) {
            const page =
              view === "waiting"
                ? await api.openCases(bearer, at, { signal })
                : await api.closedCases(bearer, at, { signal });
            for (const one of page.cases)
              this.#known.set(one.id, this.#latest(one));
            list.ids.push(...page.cases.map(({ id }) => id));
            list.more = page.more;
            at = page.cases.at(-1)?.id;
            if (!page.more || !at || further || passed(at)) break;
          }
          const open = this.#known.get(this.chosen ?? "");
          this.#lists = { ...this.#lists, [view]: list };
          // This page was on its way before these came back.
          for (const id of this.#fresh) this.#place(id);
          this.#tidy();
          if (!open || !before.includes(open.id) || list.ids.includes(open.id))
            return;
          if (open.action_taken !== (view === "closed")) return;
          // A colleague has changed the state of the case on screen.
          await this.#reread(bearer, open.id, { signal }).catch((error) => {
            if (!isFailure(error, "missing")) throw error;
          });
        },
        options,
      );
    } catch (error) {
      if (error instanceof DOMException && !options.signal?.aborted) {
        this.locked = true;
        next = 0;
      }
      // Whoever has lost the right keeps nothing of the list.
      if (isFailure(error, "denied")) this.leave(view);
      throw error;
    } finally {
      // Nobody has seen the answer to a page that was left.
      this.#due[view] = options.signal?.aborted ? 0 : next;
      this.busy = false;
      finish();
    }
    return true;
  }

  /** Nobody looks at this list any more. */
  leave(view: View): void {
    this.#lists = { ...this.#lists, [view]: undefined };
    this.#tidy();
  }

  /** Look at a case in its current state. Fedis records that. */
  async read(desk: Desk, id: string, options: Asking = {}): Promise<void> {
    await this.#run(
      desk,
      (bearer) => this.#reread(bearer, id, options),
      options,
    );
  }

  async #reread(bearer: string, id: string, options?: Options): Promise<Case> {
    try {
      return this.#keep(await api.oneCase(bearer, id, options));
    } catch (error) {
      if (isFailure(error, "missing")) this.#known.delete(id);
      throw error;
    }
  }

  /** A request about something else than a case, with the same login */
  work = <T>(
    desk: Desk,
    work: (bearer: string) => Promise<T>,
    options?: Asking,
  ): Promise<T> => this.#run(desk, work, options);

  /** Every answer tells that the login counts again. */
  async #run<T>(
    desk: Desk,
    work: (bearer: string) => Promise<T>,
    options?: Asking,
  ): Promise<T> {
    const result = await desk.run(work, options);
    this.locked = false;
    return result;
  }

  /** Look at what Fedis has kept of one post. It stays nowhere but on the page. */
  look(desk: Desk, id: string, post: string, options: Options = {}) {
    return this.#run(desk, (bearer) => api.evidence(bearer, id, post, options));
  }

  /** The reported profile with earlier decisions. Fedis records that too. */
  judged(desk: Desk, profile: string, options: Asking = {}) {
    return this.#run(
      desk,
      (bearer) => api.judged(bearer, profile, options),
      options,
    );
  }

  /** Every profile that somebody acts for, with this one */
  reach(desk: Desk, profile: string, login: string, options: Asking = {}) {
    return this.#run(
      desk,
      async (bearer) => {
        const ids = await api.reach(bearer, profile, login, options);
        const found: api.Subject[] = [];
        for (let at = 0; at < ids.length; at += TOGETHER) {
          const some = ids.slice(at, at + TOGETHER);
          found.push(
            ...(await Promise.all(
              some.map((id) => api.judged(bearer, id, options)),
            )),
          );
        }
        return found;
      },
      options,
    );
  }

  /**
   * Take one decision because of this case, which becomes a newer revision.
   * Fedis takes it only for the revision that somebody has read, and once.
   */
  decide(desk: Desk, id: string, decision: Decided, revision: number) {
    const { path, body } = decision;
    return this.#run(desk, async (bearer) => {
      const sent = { ...body, report_id: id };
      const answer = await api.decide(bearer, path, sent, revision);
      const known = this.#known.get(id);
      if (known) this.#keep({ ...known, revision: answer.revision });
      return answer;
    });
  }

  /**
   * Take, release, close or reopen a case as it is on the page, or as it was in
   * the revision `from`. False if a colleague was faster. The case then shows its
   * current state.
   */
  async step(
    desk: Desk,
    id: string,
    step: Step,
    { from, ...options }: Asking & { from?: number | undefined } = {},
  ): Promise<boolean> {
    // Whoever takes back a step can have left the case long ago.
    if (!this.#known.has(id)) await this.read(desk, id, options);
    const revision = from ?? this.#known.get(id)!.revision;
    return this.#change(desk, id, revision, options, {
      send: (bearer, revision) => api.take(bearer, id, step, revision),
      done: reached[step],
    });
  }

  /**
   * Correct what the case is about. `seen` is the case that somebody has read
   * before. Other changes of a colleague do not matter for that.
   */
  correct(desk: Desk, seen: Case, correction: Correction): Promise<boolean> {
    const { id, revision } = seen;
    return this.#change(
      desk,
      id,
      revision,
      {},
      {
        send: (bearer, revision) =>
          api.correct(bearer, id, correction, revision),
        done: (now) => says(now, correction),
        again: (now) => says(now, contents(seen)),
      },
    );
  }

  #change(
    desk: Desk,
    id: string,
    revision: number,
    options: Asking,
    {
      send,
      done,
      again = () => false,
    }: {
      send: (bearer: string, revision: number) => ReturnType<typeof api.take>;
      /** Whether the case is already as it should be. The answer got lost. */
      done: (now: Case) => boolean;
      /** Whether the newer case says nothing else about this */
      again?: (now: Case) => boolean;
    },
  ): Promise<boolean> {
    return this.#run(
      desk,
      async (bearer) => {
        for (let attempt = 1; ; attempt++) {
          try {
            const answer = await send(bearer, revision);
            this.#keep({ ...this.#known.get(id), ...answer } as Case);
            return true;
          } catch (error) {
            if (!isFailure(error, "refused")) throw error;
            const now = await this.#reread(bearer, id);
            if (done(now)) return true;
            // Otherwise Fedis has refused the values.
            if (now.revision === revision) throw error;
            if (!again(now) || attempt === 3) return false;
            revision = now.revision;
          }
        }
      },
      options,
    );
  }

  /** A slow answer must not bring an older state back. */
  #latest(one: Case): Case {
    const known = this.#known.get(one.id);
    return known && known.revision > one.revision ? known : one;
  }

  #keep(one: Case): Case {
    const now = this.#latest(one);
    this.#known.set(one.id, now);
    this.#fresh.push(one.id);
    this.#place(one.id);
    return now;
  }

  /** An open case belongs into the queue, also if it was closed before. */
  #place(id: string): void {
    const list = this.#lists.waiting;
    const one = this.#known.get(id);
    if (!list || !one || one.action_taken || list.ids.includes(id)) return;
    // Its page is not here yet.
    if (list.more && order(id, list.ids.at(-1) ?? "0") > 0) return;
    const ids = [...list.ids, id].sort(order);
    this.#lists = { ...this.#lists, waiting: { ...list, ids } };
  }

  /** Comments and posts leave the memory with the lists that had them. */
  #tidy(): void {
    const used = Object.fromEntries(
      Object.values(this.#lists)
        .flatMap((list) => list?.ids ?? [])
        .map((id) => [id, true]),
    );
    for (const id of [...this.#known.keys()]) {
      if (!used[id] && id !== this.chosen) this.#known.delete(id);
    }
  }
}

/** What a correction would have to say to leave the case as it is */
export const contents = ({ category, rules }: Case): Correction => ({
  category,
  rule_ids: rules.map(({ id }) => id),
});

function says(now: Case, { category, rule_ids }: Correction): boolean {
  const ids = (list: string[]) => [...list].sort(order).join(" ");
  const current = contents(now);
  return (
    current.category === category && ids(current.rule_ids) === ids(rule_ids)
  );
}

/** Another profile, a sign-in and a sign-out bring another store. */
const all = new WeakMap<Store, Cases>();

export function casesOf(store: Store): Cases {
  let cases = all.get(store);
  if (!cases) all.set(store, (cases = new Cases()));
  return cases;
}
