import { SvelteMap } from "svelte/reactivity";
import * as api from "../api/appeals.ts";
import type { Appeal } from "../api/appeals.ts";
import { isFailure } from "../api/failure.ts";
import type { Desk } from "../api/staff.ts";
import type { Store } from "../api/store.ts";
import { type Cases, casesOf, type View } from "./cases.svelte.ts";
import type { Asking } from "./choosing.svelte.ts";

/** A list on screen is at most this old, in milliseconds. */
const REST = 60_000;

interface List {
  ids: string[];
  more: boolean;
}

const answered = ({ approved }: Appeal) => approved !== null;

/** Appeals in the queue and the one next to it. Both show the same state. */
export class Appeals {
  /** The login and its end are the same for the whole queue. */
  readonly #cases: Cases;
  readonly #known = new SvelteMap<string, Appeal>();
  #lists = $state.raw<Partial<Record<View, List>>>({});
  /** The appeal that is open */
  chosen = $state<string>();
  /** When to read each list again */
  #due: Partial<Record<View, number>> = {};

  constructor(cases: Cases) {
    this.#cases = cases;
  }

  get(id: string): Appeal | undefined {
    return this.#known.get(id);
  }

  /** The appeals on the page, or nothing before they have arrived */
  rows(view: View): Appeal[] | undefined {
    return this.#lists[view]?.ids
      .map((id) => this.#known.get(id))
      .filter((one) => one !== undefined)
      .filter((one) => answered(one) === (view === "closed"));
  }

  more(view: View): boolean {
    return this.#lists[view]?.more ?? false;
  }

  /** Whether somebody who looks at the list needs a newer one */
  due(view: View): boolean {
    return !this.#cases.locked && Date.now() >= (this.#due[view] ?? 0);
  }

  /**
   * Read the list again as far as it is on the page, or one page further. The
   * page asks for one after the other. Fedis records each.
   */
  async load(
    desk: Desk,
    view: View,
    { further = false, ...options }: Asking & { further?: boolean } = {},
  ): Promise<void> {
    const { signal } = options;
    this.#due[view] = Date.now() + REST;
    try {
      await this.#cases.work(
        desk,
        async (bearer) => {
          const before = this.#lists[view]?.ids ?? [];
          const read = view === "waiting" ? api.openAppeals : api.closedAppeals;
          const ids = further ? [...before] : [];
          let more = true;
          do {
            const page = await read(bearer, ids.at(-1), { signal });
            for (const one of page.appeals) this.#keep(one);
            ids.push(...page.appeals.map(({ id }) => id));
            more = page.more;
          } while (more && !further && ids.length < before.length);
          const open = this.#known.get(this.chosen ?? "");
          this.#lists = { ...this.#lists, [view]: { ids, more } };
          this.#tidy();
          if (!open || answered(open) || view !== "waiting") return;
          if (!before.includes(open.id) || ids.includes(open.id)) return;
          // A colleague has answered the appeal on screen.
          await this.#reread(bearer, open.id, options).catch((error) => {
            if (!isFailure(error, "missing")) throw error;
          });
        },
        options,
      );
    } catch (error) {
      // Nobody has seen the answer to a page that was left.
      if (signal?.aborted) this.#due[view] = 0;
      else if (error instanceof DOMException) {
        this.#due[view] = 0;
        this.#cases.locked = true;
      }
      // Whoever has lost the right keeps nothing of the list.
      if (isFailure(error, "denied")) this.leave(view);
      throw error;
    }
  }

  /** Nobody looks at this list any more. */
  leave(view: View): void {
    this.#lists = { ...this.#lists, [view]: undefined };
    this.#tidy();
  }

  /** Look at an appeal in its current state. Fedis records that. */
  async read(desk: Desk, id: string, options: Asking = {}): Promise<void> {
    await this.#cases.work(
      desk,
      (bearer) => this.#reread(bearer, id, options),
      options,
    );
  }

  /**
   * Answer an appeal. False if somebody has said something else before. The
   * appeal then shows its current state.
   */
  answer(desk: Desk, id: string, approve: boolean): Promise<boolean> {
    return this.#cases.work(desk, async (bearer) => {
      try {
        this.#keep(await api.answer(bearer, id, approve));
        return true;
      } catch (error) {
        if (!isFailure(error, "missing")) throw error;
        const now = await this.#reread(bearer, id);
        if (!answered(now)) throw error;
        // Otherwise only the answer of Fedis got lost.
        return !!now.reviewed_by_self && now.approved === approve;
      }
    });
  }

  async #reread(bearer: string, id: string, options?: Asking): Promise<Appeal> {
    try {
      return this.#keep(await api.oneAppeal(bearer, id, options));
    } catch (error) {
      if (isFailure(error, "missing")) this.#known.delete(id);
      throw error;
    }
  }

  /** A slow answer must not open an appeal again. */
  #keep(one: Appeal): Appeal {
    const known = this.#known.get(one.id);
    const now = known && answered(known) && !answered(one) ? known : one;
    this.#known.set(one.id, now);
    return now;
  }

  /** Messages leave the memory with the lists that had them. */
  #tidy(): void {
    const used = Object.values(this.#lists).flatMap((list) => list?.ids ?? []);
    for (const id of [...this.#known.keys()]) {
      if (id !== this.chosen && !used.includes(id)) this.#known.delete(id);
    }
  }
}

/** Another profile, a sign-in and a sign-out bring another store. */
const all = new WeakMap<Store, Appeals>();

export function appealsOf(store: Store): Appeals {
  let appeals = all.get(store);
  if (!appeals) all.set(store, (appeals = new Appeals(casesOf(store))));
  return appeals;
}

/** How many cases and appeals wait. Nobody counts those behind the last page. */
export function waiting(cases: Cases, appeals: Appeals): string | undefined {
  const rows = [cases.rows("waiting"), appeals.rows("waiting")];
  if (rows.every((list) => !list)) return undefined;
  const count = rows.reduce((sum, list) => sum + (list?.length ?? 0), 0);
  const more = cases.more("waiting") || appeals.more("waiting");
  return `${count}${more ? "+" : ""}`;
}
