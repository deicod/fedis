import { SvelteMap } from "svelte/reactivity";
import type { Account, Poll, Post, Relationship, Status } from "./entities.ts";

/** Wait this many milliseconds, so the next page can take over from the last. */
const REST = 1000;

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
  /** The last tick on arrival. Requests up to it can still bring older news. */
  arrived: number;
}

/** The ID of a person or of a post with its author */
interface Known {
  account: string;
  post?: string;
}

/** What a page shows. Whatever that refers to stays as well. */
export interface Needs {
  posts?: string[];
  people?: string[];
}

/**
 * Holds each entity of one acting profile once by ID. Lists hold IDs and read
 * the entity here. `asOf` keeps a slow answer from undoing a later change.
 * What no page needs any more leaves.
 */
export class Store {
  #posts = new SvelteMap<string, Kept<Post>>();
  #accounts = new SvelteMap<string, Kept<Account>>();
  #relationships = new SvelteMap<string, Kept<Relationship>>();
  #removed = new Map<string, number>();
  #addresses = new Map<string, Known>();
  readonly #pages = new Set<() => Needs>();
  /** Requests without an answer, oldest first */
  readonly #open = new Set<number>();
  #sweeping: ReturnType<typeof setTimeout> | undefined;

  post(id: string): Post | undefined {
    return this.#posts.get(id)?.value;
  }

  account(id: string): Account | undefined {
    return this.#accounts.get(id)?.value;
  }

  /** Who had this handle last. It can belong to somebody else by now. */
  person(acct: string): string | undefined {
    const handle = acct.toLowerCase();
    return [...this.#accounts].findLast(
      ([, { value }]) => value.acct.toLowerCase() === handle,
    )?.[0];
  }

  relationship(id: string): Relationship | undefined {
    return this.#relationships.get(id)?.value;
  }

  /** Whom or what an address elsewhere names, if this store has seen it */
  find(address: string): Known | undefined {
    return this.#addresses.get(address);
  }

  /**
   * Keep what a page needs until it is left. A page has to need the IDs of an
   * answer at once. Otherwise they can be gone after its next request.
   */
  hold(needs: () => Needs, signal?: AbortSignal): void {
    if (signal?.aborted) return;
    this.#pages.add(needs);
    const release = () => {
      this.#pages.delete(needs);
      this.#tidy();
    };
    signal?.addEventListener("abort", release, { once: true });
  }

  /** Number a request before it is sent. `end` must follow in any case. */
  begin(): number {
    const asOf = tick();
    this.#open.add(asOf);
    return asOf;
  }

  end(asOf: number): void {
    this.#open.delete(asOf);
    this.#tidy();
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
      poll: withVote(core.poll, this.post(status.id)?.poll),
      account: account.id,
      reblog: reblog?.id ?? null,
      ...(quote && {
        quote: { ...quote, quoted_status: quote.quoted_status?.id ?? null },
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
   * Keep the poll with an own vote. This counts from its arrival, because no
   * request sent before knows the vote.
   */
  keepPoll(id: string, poll: Poll): void {
    const kept = this.#posts.get(id);
    if (kept?.value.poll?.id !== poll.id) return;
    const asOf = tick();
    const next = ({ value }: Dated<Post>) => ({
      ...{ value: { ...value, poll }, asOf },
    });
    const { whole, copy } = kept;
    this.#posts.set(id, {
      ...next(kept),
      whole: whole && next(whole),
      copy: copy && next(copy),
      arrived: asOf,
    });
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
   * A post has local people in full. It can lack the bio and fields of a remote
   * one. Images count as sent, because Fedis withholds them for some people.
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
    this.#relationships.set(relationship.id, {
      asOf,
      arrived: ticks,
      value: relationship,
    });
  }

  clear(): void {
    this.#posts.clear();
    this.#accounts.clear();
    this.#relationships.clear();
    this.#removed.clear();
    this.#addresses.clear();
  }

  #tidy(): void {
    this.#sweeping ??= setTimeout(() => {
      this.#sweeping = undefined;
      this.#sweep();
    }, REST);
  }

  /**
   * Drop whatever no page needs. Something newer than the oldest open request
   * has to wait, because that answer could bring back what it replaced.
   */
  #sweep(): void {
    const [oldest = Infinity] = this.#open;
    const drop = (
      kept: Map<string, { arrived: number }>,
      needed: Set<string>,
    ) => {
      for (const [id, { arrived }] of kept) {
        if (arrived < oldest && !needed.has(id)) kept.delete(id);
      }
    };

    const shown = new Set<string>();
    const quoted = new Set<string>();
    const people = new Set<string>();
    const show = (id: string) => {
      const post = this.post(id);
      if (!post || shown.has(id)) return;
      shown.add(id);
      if (post.reblog) show(post.reblog);
      if (post.quote?.quoted_status) quoted.add(post.quote.quoted_status);
    };
    for (const needs of this.#pages) {
      const page = needs();
      page.posts?.forEach(show);
      page.people?.forEach((id) => people.add(id));
    }
    drop(this.#posts, new Set([...shown, ...quoted]));
    // A quote inside a quoted post is not on screen. Without its target the
    // post becomes what Fedis sends there, one that does not mention a quote.
    for (const id of quoted) {
      const kept = this.#posts.get(id);
      const target = kept?.value.quote?.quoted_status;
      if (!kept || !target || shown.has(id) || this.#posts.has(target)) {
        continue;
      }
      const { value, whole } = kept;
      this.#posts.set(id, {
        ...kept,
        value: withoutQuote(value),
        whole: whole && { ...whole, value: withoutQuote(whole.value) },
      });
    }

    for (const { value } of this.#posts.values()) people.add(value.account);
    drop(this.#accounts, people);
    drop(this.#relationships, people);
    for (const [address, { account, post }] of this.#addresses) {
      if (post ? !this.#posts.has(post) : !this.#accounts.has(account)) {
        this.#addresses.delete(address);
      }
    }
    for (const [id, asOf] of this.#removed) {
      if (asOf < oldest) this.#removed.delete(id);
    }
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
  const asOf = Math.max(kept?.asOf ?? 0, next.asOf);
  return { ...both, value, asOf, arrived: ticks };
}

/** A vote is final. Only an answer from before it says anything else. */
const withVote = (next: Poll | null, known?: Poll | null): Poll | null =>
  next && known?.voted && next.id === known.id && !next.voted
    ? { ...next, voted: true, own_votes: known.own_votes ?? [] }
    : next;

function withoutQuote(post: Post): Post {
  const rest = { ...post };
  delete rest.quote;
  return rest;
}

const edited = ({ edited_at }: { edited_at: string | null }) =>
  edited_at ? Date.parse(edited_at) : 0;
