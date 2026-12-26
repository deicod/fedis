import type { Connection, Options } from "../api/connection.svelte.ts";
import { Failure, isFailure } from "../api/failure.ts";
import { type Page, page, post } from "../api/reading.ts";
import type { Needs } from "../api/store.ts";
import type { Position } from "../shell/memory.ts";

/** Whole pages leave at the far end of the list beyond this many posts. */
const LIMIT = 400;
/** Count newer posts up to this many. */
const COUNTED = 60;
/** A look for newer posts takes at most this many requests. */
const LOOKS = 4;
/** Join pages of newer posts up to this many. */
const FULL = 20;
/** Ask this often for a page that the server is still preparing. */
const ATTEMPTS = 4;
/** Go past this many empty pages, while Fedis searches another server. */
const PASSED = 5;

/** Loads the newest page of a list */
export type First = (api: Connection, options: Options) => Promise<Page>;

/** What a list consists of. Its IDs name posts unless the page says otherwise. */
export interface Kind {
  /** Load the page at an address. */
  page: typeof page;
  /** Leave out what is gone. */
  existing(api: Connection, ids: string[]): string[];
  /** What these need from the store. The list forgets all others. */
  keep(ids: string[]): Needs;
  /** What waits can end without an event, so each look reads all of it again. */
  fleeting?: boolean;
  /** Read single ones of these again, whether or not they still belong here. */
  review?(api: Connection, ids: string[], options: Options): Promise<unknown>;
  /** Whether it is news to the reader */
  news?(api: Connection, id: string): boolean;
}

export const POSTS: Kind = {
  page,
  existing: ({ store }, ids) => ids.filter((id) => store.post(id)),
  keep: (posts) => ({ posts }),
  review: (api, ids, options) =>
    Promise.allSettled(ids.map((id) => post(api, id, options))),
  /** An own boost is no news. */
  news({ store, session }, id) {
    const { reblog, account } = store.post(id)!;
    return !reblog || account !== session?.acting?.account.id;
  },
};

/** Look this many pages down for a post without the address of its page. */
const SEARCHED = 10;

/** One end of the list and the request for whatever follows there */
export class End {
  loading = $state(false);
  error = $state.raw<unknown>();
  /** Nothing follows. */
  reached = $state(false);

  get waits(): boolean {
    return !this.loading && !this.error && !this.reached;
  }
}

/**
 * A part of a long list of posts without gaps, newest first. The server's
 * links alone decide the order. Posts that nobody asked for stay outside.
 */
export class Feed {
  /** Adjacent pages. Each knows the addresses of its neighbors. */
  pages = $state.raw<Page[]>([]);
  above = $state.raw(new End());
  below = $state.raw(new End());
  #head = $state.raw<Position["head"]>();
  #waiting = $state.raw<Page[]>([]);
  /** Pages of requests that need more than one answer */
  #arriving: Page[][] = [];
  readonly #api: Connection;
  readonly #first: First;
  readonly #kind: Kind;
  /** The first page to show, unless it is the newest */
  #from: string | undefined;
  /** Posts to look for if there is no such address */
  #sought: string[];
  readonly #signal: AbortSignal;

  /** All posts in the list that still exist */
  readonly ids = $derived.by(() => this.#existing(this.pages));
  /** Newer posts that the reader has not asked for */
  readonly fresh = $derived.by(() =>
    this.#existing(this.#waiting).filter(
      (id) =>
        !this.ids.includes(id) && (this.#kind.news?.(this.#api, id) ?? true),
    ),
  );
  /** There may be more newer posts than counted. */
  uncounted = $state(false);

  constructor(
    api: Connection,
    first: First,
    signal: AbortSignal,
    position?: Position,
    kind = POSTS,
  ) {
    this.#api = api;
    this.#first = first;
    this.#kind = kind;
    this.#signal = signal;
    this.#head = position?.head;
    this.#from = position?.from;
    this.#sought = position?.seen.map(([id]) => id) ?? [];
    api.store.hold(
      () =>
        kind.keep(
          [...this.pages, ...this.#waiting, ...this.#arriving.flat()].flatMap(
            ({ ids }) => ids,
          ),
        ),
      signal,
    );
  }

  /** Whether the list begins with the newest post on offer */
  get complete(): boolean {
    const [top] = this.pages;
    return !top || top.newer === this.#head?.newer;
  }

  /** Load the first page or the one below the last. */
  older = (): Promise<void> =>
    this.#extend(this.below, async () => {
      const last = this.pages.at(-1);
      const kept = last ? undefined : await this.#remembered();
      const next = kept ?? (await this.#prepared(last?.older));
      if (last !== this.pages.at(-1)) return;
      if (!last && !kept) this.#from = this.#head = undefined;
      if (!next.older || (!next.ids.length && this.#passed() >= PASSED)) {
        this.below.reached = true;
        return;
      }
      this.#head ??= head(next);
      this.pages = trim([...this.pages, this.#unknown(next)], "shift");
    });

  /** Load the page above the first until the newest post on offer. */
  newer = async (): Promise<void> => {
    if (this.complete) return;
    await this.#extend(this.above, async () => {
      const top = this.pages[0]!;
      const next = this.#cut(await this.#ask(top.newer));
      if (top !== this.pages[0]) return;
      if (next.newer) this.#prepend([next]);
      // The newest post on offer is gone. Now it is this one.
      else this.#offer(top);
    });
  };

  /** Look for newer posts without showing them. `anew` counts from the start. */
  async check(anew = false): Promise<void> {
    if (!this.pages.length && !this.below.reached) return;
    const [before, known] = [this.#head, this.#waiting];
    const counted = anew || this.#kind.fleeting ? [] : known;
    const done = await this.#collect(async (found) => {
      let more = true;
      while (found.length < LOOKS && size([...found, ...counted]) < COUNTED) {
        const newest = found[0] ?? counted[0];
        const next = await this.#ask(newest?.newer ?? before?.newer);
        if (before !== this.#head || known !== this.#waiting) return false;
        if (!next.newer) {
          more = false;
          break;
        }
        found.unshift(next);
      }
      const waiting = join([...found, ...counted]);
      if (!same(waiting, known)) this.#waiting = waiting;
      this.uncounted = more;
      return true;
    });
    // Another look was faster. It can have missed what this one was about.
    if (!done) await this.check(anew);
  }

  /** Show the newer posts. Without `reload` those that were counted suffice. */
  async restart(reload = false): Promise<void> {
    const [newest] = this.#waiting;
    if (newest && !reload && this.complete && !this.uncounted) {
      const waiting = this.#waiting;
      if (!this.pages.length) this.below = new End();
      this.#offer(newest);
      this.#prepend(waiting);
      return;
    }
    const page = await this.#ask().catch((error) => this.#hide(error));
    this.above = new End();
    this.below = new End();
    this.pages = page.older ? [page] : [];
    this.#from = undefined;
    this.#offer(page);
  }

  /**
   * Read the pages on screen again, with an ID of each post there. A post that
   * is missing then has left the list, whether it is deleted or hidden. After a
   * gap all other pages go. They return through their neighbors.
   */
  async refresh(shown: () => string[], gap: boolean): Promise<void> {
    if (gap) {
      for (const end of [this.above, this.below]) {
        if (end.error) this.retry(end);
      }
    }
    try {
      for (let done = false; !done;) {
        await this.check(gap);
        done =
          !this.pages.length ||
          (await this.#collect((pages) => this.#reread(pages, shown(), gap)));
      }
    } catch (error) {
      this.#hide(error);
    }
  }

  /** Show nothing more of a list that the server hides as a whole. */
  #hide(error: unknown): never {
    if (isFailure(error, "missing")) {
      this.pages = this.#waiting = [];
      this.above = new End();
      this.below = new End();
      this.below.error = error;
    }
    throw error;
  }

  /**
   * Read these posts again without asking whether they still belong here.
   * Those that are gone leave, all others keep their place.
   */
  async review(ids: string[]): Promise<void> {
    await this.check();
    if (!ids.length) return;
    await this.#kind.review?.(this.#api, ids, { signal: this.#signal });
  }

  /** False if the list has changed in the meantime */
  async #reread(
    pages: Page[],
    shown: string[],
    gap: boolean,
  ): Promise<boolean> {
    const before = this.pages;
    const seen = before.map(({ ids }) => ids.some((id) => shown.includes(id)));
    const first = Math.max(0, seen.indexOf(true));
    const last = Math.max(first, seen.lastIndexOf(true));
    const above = before.slice(0, first);
    const below = before.slice(last + 1);
    const top = !first && this.complete;
    const start = top
      ? this.#waiting.at(-1)?.older
      : (above.at(-1)?.older ?? before[first + 1]?.newer ?? this.#from);
    // From one of these posts on nothing is missing up to the pages below.
    const next = [
      ...before[last]!.ids.slice(-1),
      ...below.flatMap(({ ids }) => ids),
    ];
    const known = before.flatMap(({ ids }) => ids);

    let address = start;
    let joined = false;
    let ends = false;
    while (!joined && !ends && pages.length < last - first + 2) {
      const page = await this.#prepared(address);
      if (before !== this.pages) return false;
      ends = !page.older;
      if (!ends) pages.push(page);
      joined =
        pages.length > last - first && page.ids.some((id) => next.includes(id));
      address = page.older;
    }
    if (top && !start && pages[0]) {
      // Posts can have arrived since the last look. They have to wait.
      const [page] = pages;
      const at = page.ids.findIndex((id) => known.includes(id));
      const { newer } = before[0]!;
      if (at > 0) {
        pages[0] = { ...page, ids: page.ids.slice(at), newer };
      } else if (at < 0) {
        // All of them are new, or all others have left. Count the new ones.
        const newest = await this.#ask(newer);
        if (newest.newer || before !== this.pages) return false;
      }
    } else if (!first && pages[0]) {
      pages[0] = this.#cut(pages[0]);
    }

    const result = distinct([
      ...(gap ? [] : above),
      ...pages,
      ...(joined && !gap ? below : []),
    ]);
    if (gap || !joined) this.below = new End();
    if (gap) this.above = new End();
    if (ends) this.below.reached = true;
    if (top) this.#head = pages[0] && head(pages[0]);
    if (gap || !first) this.#from = start;
    // Posts that arrived late can make the list too long.
    let over = gap ? 0 : first;
    let under = result.length - over - pages.length;
    while (over + under && size(result) > LIMIT) {
      if (over > under) {
        this.#from = result.shift()!.older;
        this.above = new End();
        over--;
      } else {
        result.pop();
        this.below = new End();
        under--;
      }
    }
    if (!same(result, before)) this.pages = result;
    return true;
  }

  /** Repeat a request that failed. */
  retry(end: End): void {
    end.error = undefined;
    void (end === this.above ? this.newer() : this.older());
  }

  /** How to find a post again after the page was left */
  find(id: string): Pick<Position, "from" | "head"> | undefined {
    const at = this.pages.findIndex(({ ids }) => ids.includes(id));
    if (at < 0 || !this.#head) return undefined;
    // The newest page has no address of its own. Its neighbor knows one.
    const from =
      this.pages[at - 1]?.older ?? this.pages[at + 1]?.newer ?? this.#from;
    return { from, head: this.#head };
  }

  /** Keep the posts of these pages while others are still on their way. */
  async #collect<T>(work: (pages: Page[]) => Promise<T>): Promise<T> {
    const pages: Page[] = [];
    this.#arriving = [...this.#arriving, pages];
    try {
      return await work(pages);
    } finally {
      this.#arriving = this.#arriving.filter((one) => one !== pages);
    }
  }

  async #extend(end: End, work: () => Promise<void>): Promise<void> {
    if (!end.waits) return;
    end.loading = true;
    try {
      await work();
    } catch (error) {
      if (!this.#signal.aborted) end.error = error;
    } finally {
      end.loading = false;
    }
  }

  /** The page that was left, unless it is gone with all of its posts */
  async #remembered(): Promise<Page | undefined> {
    if (this.#from) {
      const page = await this.#prepared(this.#from);
      if (page.older) return this.#cut(page);
    } else if (this.#sought.length) {
      let page = await this.#prepared();
      for (let n = 1; page.older; n++) {
        if (page.ids.some((id) => this.#sought.includes(id))) {
          return this.#cut(page);
        }
        if (n === SEARCHED) break;
        this.#from = page.older;
        page = await this.#prepared(page.older);
      }
    }
    return undefined;
  }

  /** Without an address the newest page */
  #ask(address?: string): Promise<Page> {
    const options = { signal: this.#signal };
    return address
      ? this.#kind.page(this.#api, address, options)
      : this.#first(this.#api, options);
  }

  /**
   * A page without links ends the list. While Fedis is preparing it,
   * posts can still follow. Each request also prepares some more of them.
   */
  async #prepared(address?: string): Promise<Page> {
    for (let attempt = 1; ; attempt++) {
      const next = await this.#ask(address);
      if (next.older || !next.partial) return next;
      if (attempt === ATTEMPTS) throw new Failure("preparing");
      await new Promise((done) => setTimeout(done, 500 * 2 ** attempt));
    }
  }

  /** How many pages without any post follow the last post */
  #passed(): number {
    const last = this.pages.findLastIndex(({ ids }) => ids.length);
    return this.pages.length - 1 - last;
  }

  /** Leave out posts above the newest one on offer. They have to wait. */
  #cut(page: Page): Page {
    const head = this.#head;
    if (!head) return page;
    let at = page.ids.indexOf(head.id);
    if (at < 0) {
      // It is gone. The others above it are still known.
      const waiting = this.#waiting.flatMap(({ ids }) => ids);
      at = page.ids.findLastIndex((id) => waiting.includes(id)) + 1;
      if (!at) return page;
    }
    return { ...page, ids: page.ids.slice(at), newer: head.newer };
  }

  #prepend(pages: Page[]): void {
    const added = pages.map((page) => this.#unknown(page));
    const all = trim([...added, ...this.pages], "pop");
    if (all.at(-1) !== this.pages.at(-1)) this.below = new End();
    this.pages = all;
  }

  #offer(page: Page): void {
    this.#head = head(page);
    this.#waiting = [];
  }

  /** Neighbors can overlap once the post between them is gone. */
  #unknown(page: Page): Page {
    const known = this.pages.flatMap(({ ids }) => ids);
    return { ...page, ids: page.ids.filter((id) => !known.includes(id)) };
  }

  #existing(pages: Page[]): string[] {
    const ids = pages.flatMap(({ ids }) => ids);
    return this.#kind.existing(this.#api, ids);
  }
}

/** Leave out posts that a page above already has. */
function distinct(pages: Page[]): Page[] {
  const all = pages.flatMap(({ ids }) => ids);
  let at = 0;
  return pages.map((page) => ({
    ...page,
    ids: page.ids.filter((id) => all.indexOf(id) === at++),
  }));
}

/**
 * Posts often arrive one by one. Without this each would stay a page of its own
 * and cost a request whenever the list is read again.
 */
function join(pages: Page[]): Page[] {
  const joined: Page[] = [];
  for (const page of pages) {
    const above = joined.at(-1);
    if (above && size([above, page]) <= FULL) {
      const ids = [...above.ids, ...page.ids];
      joined[joined.length - 1] = { ...page, ids, newer: above.newer };
    } else {
      joined.push(page);
    }
  }
  return joined;
}

/** Every post of the page can be gone by now. Its address still counts. */
const head = ({ ids: [id = ""], newer }: Page) =>
  newer === undefined ? undefined : { id, newer };

function trim(pages: Page[], far: "shift" | "pop"): Page[] {
  while (size(pages) > LIMIT) pages[far]();
  return pages;
}

const same = (a: Page[], b: Page[]) => JSON.stringify(a) === JSON.stringify(b);

const size = (pages: Page[]) =>
  pages.reduce((sum, { ids }) => sum + ids.length, 0);
