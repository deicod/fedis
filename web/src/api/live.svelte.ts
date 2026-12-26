import type { Connection } from "./connection.svelte.ts";
import type { Status } from "./entities.ts";
import { latest } from "./latest.ts";
import { unread } from "./reading.ts";

const SECOND = 1000;
const MINUTE = 60 * SECOND;
/** The longest pause before another attempt */
const PAUSE = MINUTE;
/** A hidden tab keeps its connection this long. */
const HIDDEN = 5 * MINUTE;
/** Say so if there has been no connection for this long. */
const OUTAGE = 15 * SECOND;
/** Give up on a handshake without an answer. */
const HANDSHAKE = 20 * SECOND;
/** Connect without the unread count if it takes longer than this. */
const ENOUGH = 5 * SECOND;
/** After a connection that lasted this long the pauses start over. */
const HELD = 10 * SECOND;
const BEAT = 10 * SECOND;
/** The computer slept if the last beat was this long ago. */
const LATE = 3 * BEAT;
/** Tells other tabs to read again. Anything else only makes them count. */
const RELATED = "related";

/** A page that is kept up to date */
export interface Follower {
  /**
   * Read again whatever is on screen. After a gap nothing else on the page is
   * certain either.
   */
  refresh: (gap: boolean) => Promise<unknown>;
  /** Somebody has published a post for home. */
  published?: (() => void) | undefined;
  /** Something has arrived in the inbox. */
  notified?: (() => void) | undefined;
  /** Nothing leaves this page or joins it because of a follow, mute or block. */
  steady?: boolean;
}

interface Followed extends Follower {
  /** The last gap that this page has made up for */
  gap: number;
  busy?: boolean;
}

/**
 * Follows the acting profile while its tab is visible. Fedis replays nothing,
 * so an event only says that there is something to read. Edits and deletions
 * apply at once. Fedis does not announce every one of them and never says that
 * access has ended. Pages therefore look for themselves every minute.
 */
export class Live {
  /** Notifications that nobody has read yet */
  unread = $state(0);
  /** There has been no connection for a while. */
  down = $state(false);
  readonly #api: Connection;
  #followed: Followed[] = [];
  /** The current attempt or connection */
  #attempt: AbortController | undefined;
  #retry: ReturnType<typeof setTimeout> | undefined;
  #outage: ReturnType<typeof setTimeout> | undefined;
  #hidden: ReturnType<typeof setTimeout> | undefined;
  /** Requests that wait for further events */
  #waiting: { work: () => void; timer: ReturnType<typeof setTimeout> }[] = [];
  /** Attempts and short connections since the last one that held */
  #failures = 0;
  /** Connections so far. Between two of them is a gap. */
  #gaps = 0;
  #open = false;
  /** When the connection was opened */
  #since = 0;
  readonly #counting = latest();
  /** The other tabs of the same member in this browser */
  readonly #tabs: BroadcastChannel;
  #beat = 0;
  #looked = 0;

  /** Ends with the signal. */
  constructor(api: Connection, signal: AbortSignal) {
    this.#api = api;
    const options = { signal };
    document.addEventListener("visibilitychange", this.#turn, options);
    // A page with an open connection cannot wait for the back button.
    addEventListener("pagehide", this.#rest, options);
    addEventListener("pageshow", this.#turn, options);
    addEventListener("online", this.#turn, options);
    const { membership = "" } = api.session?.acting ?? {};
    this.#tabs = new BroadcastChannel(`fedis-inbox-${membership}`);
    this.#tabs.onmessage = ({ data }) =>
      data === RELATED ? this.#relate() : this.#recount();
    this.#beat = this.#looked = Date.now();
    const beat = setInterval(this.#check, BEAT);
    signal.addEventListener("abort", () => {
      clearInterval(beat);
      this.#tabs.close();
      this.#rest();
    });
    this.#turn();
  }

  /** The count as the interface shows it, or nothing */
  get badge(): string {
    return this.unread > 99 ? "99+" : this.unread ? String(this.unread) : "";
  }

  /** Somebody has read, dismissed or answered something in this tab. */
  recount(): void {
    this.#recount();
    this.#tabs.postMessage(null);
  }

  /**
   * The acting profile follows, mutes or blocks somebody, or no more. Posts and
   * alerts leave or return for it, and no event says which. This is like a gap,
   * in all tabs of this member.
   */
  related(): void {
    this.#relate();
    this.#tabs.postMessage(RELATED);
  }

  readonly #relate = (): void => {
    this.#gaps++;
    for (const page of this.#followed) {
      if (page.steady && page.gap === this.#gaps - 1) page.gap = this.#gaps;
    }
    this.#look();
    this.#recount();
  };

  /** Keep a page up to date until it is left. */
  follow(page: Follower, signal: AbortSignal): void {
    const followed = { ...page, gap: this.#gaps };
    this.#followed.push(followed);
    signal.addEventListener("abort", () => {
      this.#followed = this.#followed.filter((one) => one !== followed);
    });
  }

  /** The tab was shown or hidden, or the network is back. */
  readonly #turn = (): void => {
    clearTimeout(this.#hidden);
    if (document.hidden) {
      this.#hidden = setTimeout(this.#rest, HIDDEN);
    } else if (this.#attempt && !this.#attempt.signal.aborted) {
      this.#check();
    } else {
      // Somebody is looking. Do not wait for the end of a pause.
      void this.#connect();
    }
  };

  /** Stay without a connection until the tab is visible again. */
  readonly #rest = (): void => {
    this.#drop();
    for (const timer of [this.#hidden, this.#retry, this.#outage]) {
      clearTimeout(timer);
    }
    this.#waiting.forEach(({ timer }) => clearTimeout(timer));
    this.#waiting = [];
    this.#outage = undefined;
    this.down = false;
    this.#failures = 0;
  };

  #drop(): void {
    this.#attempt?.abort();
    this.#attempt = undefined;
    this.#open = false;
  }

  readonly #connect = async (): Promise<void> => {
    this.#drop();
    clearTimeout(this.#retry);
    const { signal } = (this.#attempt = new AbortController());
    this.#outage ??= setTimeout(() => (this.down = true), OUTAGE);
    const again = () => {
      if (signal.aborted) return;
      this.#attempt!.abort();
      const held = this.#open && Date.now() - this.#since >= HELD;
      if (held) this.#failures = 0;
      this.#open = false;
      const pause = Math.min(PAUSE, SECOND * 2 ** this.#failures++);
      // The pause can last longer than an outage may go unmentioned.
      this.#outage ??= setTimeout(() => (this.down = true), OUTAGE);
      this.#retry = setTimeout(this.#connect, Math.random() * pause);
    };
    try {
      if (this.#failures && !(await this.#ask(signal))) return again();
      const socket = await this.#api.stream(signal);
      const patience = setTimeout(again, HANDSHAKE);
      signal.addEventListener("abort", () => {
        clearTimeout(patience);
        socket.close();
      });
      socket.onopen = () => {
        if (signal.aborted) return;
        clearTimeout(patience);
        this.#opened();
      };
      socket.onmessage = ({ data }) => {
        if (!signal.aborted) this.#receive(data as string);
      };
      socket.onclose = again;
    } catch {
      again();
    }
  };

  /**
   * A socket does not say why it was refused. The count renews a bearer that
   * has ended and notices if the whole sign-in has. Nothing else about it
   * matters for the connection, so it may fail or stay without an answer.
   */
  async #ask(signal: AbortSignal): Promise<boolean> {
    const { store } = this.#api;
    await Promise.race([
      this.#count(signal).catch(() => {}),
      new Promise((done) => setTimeout(done, ENOUGH)),
    ]);
    return !signal.aborted && this.#api.store === store;
  }

  /** Fedis has subscribed this connection before it accepts it. */
  #opened(): void {
    this.#open = true;
    this.#since = Date.now();
    clearTimeout(this.#outage);
    this.#outage = undefined;
    this.down = false;
    const first = !this.#gaps++ && !this.#failures;
    if (first) {
      // Pages have just been loaded, but posts can have arrived since then.
      this.#followed.forEach((page) => (page.gap = this.#gaps));
      this.#soon(this.#publish);
      this.#soon(this.#notify);
    } else {
      this.#look();
    }
    this.#recount();
  }

  #receive(data: string): void {
    const { event, payload } = JSON.parse(data) as Record<string, string>;
    const { store } = this.#api;
    switch (event) {
      case "update":
        return this.#soon(this.#publish);
      case "status.update": {
        const asOf = store.begin();
        store.keepPost(JSON.parse(payload!) as Status, asOf, { event: true });
        return store.end(asOf);
      }
      case "delete":
        return store.removePost(payload!);
      case "notification":
        this.#soon(this.#recount);
        return this.#soon(this.#notify);
      case "notifications_merged":
        // Somebody was accepted. Their entries return anywhere in the inbox.
        return this.#soon(this.#relate);
    }
  }

  readonly #publish = (): void =>
    this.#followed.forEach(({ published }) => published?.());

  readonly #notify = (): void =>
    this.#followed.forEach(({ notified }) => notified?.());

  readonly #recount = (): void => {
    const signal = this.#attempt?.signal;
    // During a pause between two attempts the last one has ended.
    this.#count(signal?.aborted ? undefined : signal).catch(() => {});
  };

  async #count(signal?: AbortSignal): Promise<void> {
    const current = this.#counting();
    const count = await unread(this.#api, { signal });
    if (current()) this.unread = count;
  }

  /**
   * Ask once for all that arrives within a short time, and not at the same
   * moment as everybody else who follows the same person.
   */
  #soon(work: () => void): void {
    if (this.#waiting.some((one) => one.work === work)) return;
    const run = () => {
      this.#waiting = this.#waiting.filter((one) => one.work !== work);
      work();
    };
    const timer = setTimeout(run, (0.25 + Math.random()) * SECOND);
    this.#waiting.push({ work, timer });
  }

  readonly #check = (): void => {
    const now = Date.now();
    const slept = now - this.#beat > LATE;
    this.#beat = now;
    if (!this.#attempt) return;
    if (slept) {
      // The other side may have left long ago without a word.
      this.#failures = 0;
      void this.#connect();
    }
    if (document.hidden || now - this.#looked < MINUTE) return;
    this.#look();
    this.#recount();
  };

  #look(): void {
    this.#looked = Date.now();
    for (const page of this.#followed) {
      const gap = this.#gaps;
      if (page.busy && page.gap === gap) continue;
      page.busy = true;
      page
        .refresh(page.gap !== gap)
        // Nobody asked for this. If it fails, the next look makes up for it.
        .then(
          () => (page.gap = Math.max(page.gap, gap)),
          () => {},
        )
        .finally(() => (page.busy = false));
    }
  }
}
