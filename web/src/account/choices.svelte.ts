import type { Connection, Options } from "../api/connection.svelte.ts";
import {
  type Action,
  policy,
  type Policy,
  type Rule,
  setRule,
} from "../api/requests.ts";
import type { Store } from "../api/store.ts";

/** The policy of one profile and what somebody has just chosen for it */
export class Choices {
  #policy = $state.raw<Policy>();
  /** Chosen, but not confirmed yet */
  #chosen = $state.raw<Partial<Record<Rule, Action | undefined>>>({});
  /** One change after the other, so the last choice wins */
  #queue: Promise<unknown> = Promise.resolve();
  readonly #api: Connection;
  /** Another profile brings another store. */
  readonly #store: Store;

  constructor(api: Connection) {
    this.#api = api;
    this.#store = api.store;
  }

  async load(options?: Options): Promise<void> {
    this.#policy = await policy(this.#api, options);
  }

  get loaded(): boolean {
    return this.#policy !== undefined;
  }

  get(rule: Rule): Action | undefined {
    return this.#chosen[rule] ?? this.#policy?.[rule];
  }

  /**
   * Choose what one rule does and tell what it did before. Undefined if somebody
   * acts for another profile by now. The rest of the queue was not meant for it.
   */
  choose(rule: Rule, action: Action): Promise<Action | undefined> {
    this.#chosen = { ...this.#chosen, [rule]: action };
    const done = this.#queue.then(() => this.#save(rule, action));
    this.#queue = done.catch(() => {});
    return done;
  }

  async #save(rule: Rule, action: Action): Promise<Action | undefined> {
    if (this.#api.store !== this.#store) return undefined;
    const before = this.#policy![rule];
    try {
      this.#policy = await setRule(this.#api, rule, action);
      return before;
    } finally {
      // Somebody can have chosen something else meanwhile.
      if (this.#chosen[rule] === action) {
        this.#chosen = { ...this.#chosen, [rule]: undefined };
      }
    }
  }
}
