import type { Connection, Options } from "../api/connection.svelte.ts";
import { Failure } from "../api/failure.ts";
import { type Page, page } from "../api/reading.ts";
import type { Position } from "../shell/memory.ts";

/** Whole pages leave at the far end of the list beyond this many posts. */
const LIMIT = 400;
/** Count newer posts up to this many pages. */
const COUNTED = 3;
/** Ask this often for a page that the server is still preparing. */
const ATTEMPTS = 4;
/** Go past this many empty pages, while Fedis searches another server. */
const PASSED = 5;

/** Loads the newest page of a list */
export type First = (api: Connection, options: Options) => Promise<Page>;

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
  readonly #api: Connection;
  readonly #first: First;
  /** The first page to show, unless it is the newest */
  #from: string | undefined;
  /** Posts to look for if there is no such address */
  #sought: string[];
  readonly #signal: AbortSignal;

  /** All posts in the list that still exist */
  readonly ids = $derived.by(() => this.#existing(this.pages));
  /** Newer posts that the reader has not asked for */
  readonly fresh = $derived.by(() =>
    this.#existing(this.#waiting).filter((id) => !this.ids.includes(id)),
  );
  /** There may be more newer posts than counted. */
  readonly uncounted = $derived(this.#waiting.length >= COUNTED);

  constructor(
    api: Connection,
    first: First,
    signal: AbortSignal,
    position?: Position,
  ) {
    this.#api = api;
    this.#first = first;
    this.#signal = signal;
    this.#head = position?.head;
    this.#from = position?.from;
    this.#sought = position?.seen.map(([id]) => id) ?? [];
    api.store.hold(
      () => ({
        posts: [...this.pages, ...this.#waiting].flatMap(({ ids }) => ids),
      }),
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

  /** Look for newer posts without showing them. */
  async check(): Promise<void> {
    if (!this.pages.length && !this.below.reached) return;
    while (!this.uncounted) {
      const newest = this.#waiting[0];
      const before = this.#head;
      const next = await this.#ask(newest?.newer ?? before?.newer);
      if (!next.newer) return;
      if (newest !== this.#waiting[0] || before !== this.#head) return;
      this.#waiting = [next, ...this.#waiting];
    }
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
    const page = await this.#ask();
    this.above = new End();
    this.below = new End();
    this.pages = page.older ? [page] : [];
    this.#from = undefined;
    this.#offer(page);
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
        page = await this.#prepared(page.older);
      }
    }
    return undefined;
  }

  /** Without an address the newest page */
  #ask(address?: string): Promise<Page> {
    const options = { signal: this.#signal };
    return address
      ? page(this.#api, address, options)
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
    const at = head ? page.ids.indexOf(head.id) : -1;
    return at < 0
      ? page
      : { ...page, ids: page.ids.slice(at), newer: head!.newer };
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
    const { store } = this.#api;
    return pages.flatMap(({ ids }) => ids).filter((id) => store.post(id));
  }
}

/** Every post of the page can be gone by now. Its address still counts. */
const head = ({ ids: [id = ""], newer }: Page) =>
  newer === undefined ? undefined : { id, newer };

function trim(pages: Page[], far: "shift" | "pop"): Page[] {
  let count = pages.reduce((sum, { ids }) => sum + ids.length, 0);
  while (count > LIMIT) count -= pages[far]()!.ids.length;
  return pages;
}
