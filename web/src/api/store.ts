import { SvelteMap } from "svelte/reactivity";
import type { Account, Post, Relationship, Status } from "./entities.ts";

let ticks = 0;
/** Orders requests and events. Take one before sending or on arrival. */
export const tick = () => ++ticks;

interface Kept<T> {
  value: T;
  asOf: number;
}

/**
 * Holds each entity of one acting profile once by ID. Lists hold IDs and read
 * the entity here. `asOf` keeps a slow answer from undoing a later change.
 */
export class Store {
  #posts = new SvelteMap<string, Kept<Post>>();
  #accounts = new SvelteMap<string, Kept<Account>>();
  #relationships = new SvelteMap<string, Kept<Relationship>>();
  #removed = new Map<string, number>();

  post(id: string): Post | undefined {
    return this.#posts.get(id)?.value;
  }

  account(id: string): Account | undefined {
    return this.#accounts.get(id)?.value;
  }

  relationship(id: string): Relationship | undefined {
    return this.#relationships.get(id)?.value;
  }

  /** Keep a post with its people. False if it was removed in the meantime. */
  keepPost(status: Status, asOf: number, quoted = false): boolean {
    if ((this.#removed.get(status.id) ?? 0) > asOf) return false;
    const { account, reblog, quote, ...core } = status;
    if (reblog && !this.keepPost(reblog, asOf)) return false;
    if (quote?.quoted_status) this.keepPost(quote.quoted_status, asOf, true);
    this.keepAccount(account, asOf);

    const kept = this.#posts.get(status.id);
    const old = kept?.value;
    const newer = old ? edited(status) - edited(old) : 1;
    if (newer < 0 || (newer === 0 && asOf < kept!.asOf)) return true;
    // Fedis leaves the quote and card out of a post that is itself quoted.
    const known = quoted && newer === 0 ? old : undefined;
    this.#posts.set(status.id, {
      asOf,
      value: {
        ...core,
        account: account.id,
        reblog: reblog?.id ?? null,
        quote: quote
          ? {
              state: quote.state,
              quoted_status: quote.quoted_status?.id ?? null,
            }
          : quote === undefined
            ? (known?.quote ?? null)
            : null,
        // Null means that Fedis withholds the card.
        card: core.card === undefined ? (known?.card ?? null) : core.card,
      },
    });
    return true;
  }

  /**
   * Forget a post and its boosts. Only a later request can bring it back.
   * A missing post counts from its request, an event from its arrival.
   */
  removePost(id: string, asOf = tick()): void {
    const kept = this.#posts.get(id);
    if (kept && asOf < kept.asOf) return;
    this.#removed.set(id, Math.max(asOf, this.#removed.get(id) ?? 0));
    this.#posts.delete(id);
    const boosts = [...this.#posts].filter(([, { value }]) => {
      return value.reblog === id;
    });
    for (const [boost] of boosts) this.removePost(boost, asOf);
  }

  /**
   * A post can lack the texts of a remote profile. `whole` replaces it.
   * Images count as sent, because Fedis withholds them for some people.
   */
  keepAccount(account: Account, asOf: number, whole = false): void {
    const kept = this.#accounts.get(account.id);
    if (kept && asOf < kept.asOf) return;
    const old = kept?.value;
    const value =
      old && !whole && account.acct.includes("@")
        ? {
            ...old,
            ...account,
            note: account.note || old.note,
            fields: account.fields.length ? account.fields : old.fields,
          }
        : account;
    this.#accounts.set(account.id, { asOf, value });
  }

  keepRelationship(relationship: Relationship, asOf: number): void {
    const kept = this.#relationships.get(relationship.id);
    if (kept && asOf < kept.asOf) return;
    this.#relationships.set(relationship.id, { asOf, value: relationship });
  }

  clear(): void {
    this.#posts.clear();
    this.#accounts.clear();
    this.#relationships.clear();
    this.#removed.clear();
  }
}

const edited = ({ edited_at }: { edited_at: string | null }) =>
  edited_at ? Date.parse(edited_at) : 0;
