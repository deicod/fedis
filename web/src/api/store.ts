import { SvelteMap } from "svelte/reactivity";
import type { Account, Post, Relationship, Status } from "./entities.ts";

let ticks = 0;
/** Orders requests and events. Take one before sending or on arrival. */
export const tick = () => ++ticks;

interface Dated<T> {
  value: T;
  asOf: number;
}

/**
 * The last complete entity and the last copy inside another one. A copy can
 * lack parts. `value` combines both and `asOf` is the latest of them.
 */
interface Kept<T> extends Dated<T> {
  whole?: Dated<T> | undefined;
  copy?: Dated<T> | undefined;
}

/** The ID of a person or of a post with its author */
interface Known {
  account: string;
  post?: string;
}

/**
 * Holds each entity of one acting profile once by ID. Lists hold IDs and read
 * the entity here. `asOf` keeps a slow answer from undoing a later change.
 */
export class Store {
  #posts = new SvelteMap<string, Kept<Post>>();
  #accounts = new SvelteMap<string, Kept<Account>>();
  #relationships = new SvelteMap<string, Dated<Relationship>>();
  #removed = new Map<string, number>();
  #addresses = new Map<string, Known>();

  post(id: string): Post | undefined {
    return this.#posts.get(id)?.value;
  }

  account(id: string): Account | undefined {
    return this.#accounts.get(id)?.value;
  }

  relationship(id: string): Relationship | undefined {
    return this.#relationships.get(id)?.value;
  }

  /** Whom or what an address elsewhere names, if this store has seen it */
  find(address: string): Known | undefined {
    return this.#addresses.get(address);
  }

  /** Keep a post with its people. False if it was removed in the meantime. */
  keepPost(status: Status, asOf: number, quoted = false): boolean {
    if ((this.#removed.get(status.id) ?? 0) > asOf) return false;
    const { account, reblog, quote, ...core } = status;
    if (reblog && !this.keepPost(reblog, asOf)) return false;
    if (quote?.quoted_status) this.keepPost(quote.quoted_status, asOf, true);
    this.keepAccount(account, asOf);

    this.#remember(status, { account: account.id, post: status.id });

    const value: Post = {
      ...core,
      account: account.id,
      reblog: reblog?.id ?? null,
      ...(quote && {
        quote: {
          state: quote.state,
          quoted_status: quote.quoted_status?.id ?? null,
        },
      }),
    };
    this.#posts.set(
      status.id,
      combine(this.#posts.get(status.id), { value, asOf }, !quoted, {
        later: (a, b) => edited(a.value) - edited(b.value) || a.asOf - b.asOf,
        // Fedis leaves the quote and mostly the card out of a quoted post. A
        // null card is withheld and counts as sent.
        fill: (whole, copy) =>
          edited(whole) === edited(copy) ? { ...whole, ...copy } : copy,
      }),
    );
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
   * Fedis always sends local profiles in full. A post can lack the bio and
   * fields of a remote one. Images count as sent, because Fedis withholds
   * them for some people.
   */
  keepAccount(
    account: Account,
    asOf: number,
    whole = !account.acct.includes("@"),
  ): void {
    this.#remember(account, { account: account.id });
    this.#accounts.set(
      account.id,
      combine(this.#accounts.get(account.id), { value: account, asOf }, whole, {
        later: (a, b) => a.asOf - b.asOf,
        fill: (whole, copy) => ({
          ...whole,
          ...copy,
          note: copy.note || whole.note,
          fields: copy.fields.length ? copy.fields : whole.fields,
        }),
      }),
    );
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
    this.#addresses.clear();
  }

  /**
   * Fedis has verified the server in `uri`. The author chose `url`, which must
   * not claim an address of another server.
   */
  #remember(
    { uri, url }: { uri: string; url: string | null },
    known: Known,
  ): void {
    const id = URL.parse(uri);
    const page = URL.parse(url ?? "");
    if (id) this.#addresses.set(id.href, known);
    if (page && page.origin === id?.origin) {
      this.#addresses.set(page.href, known);
    }
  }
}

function combine<T>(
  kept: Kept<T> | undefined,
  next: Dated<T>,
  whole: boolean,
  {
    later,
    fill,
  }: {
    /** Positive if the first is later */
    later: (a: Dated<T>, b: Dated<T>) => number;
    /** Complete a copy that is later than the whole. */
    fill: (whole: T, copy: T) => T;
  },
): Kept<T> {
  const latest = (old: Dated<T> | undefined) =>
    old && later(old, next) > 0 ? old : next;
  const both = whole
    ? { whole: latest(kept?.whole), copy: kept?.copy }
    : { whole: kept?.whole, copy: latest(kept?.copy) };
  const value =
    both.whole && both.copy
      ? later(both.whole, both.copy) >= 0
        ? both.whole.value
        : fill(both.whole.value, both.copy.value)
      : (both.whole ?? both.copy ?? next).value;
  return { ...both, value, asOf: Math.max(kept?.asOf ?? 0, next.asOf) };
}

const edited = ({ edited_at }: { edited_at: string | null }) =>
  edited_at ? Date.parse(edited_at) : 0;
