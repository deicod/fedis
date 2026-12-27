import { tick } from "svelte";
import { navigation, recall, remember } from "./memory.ts";
import { bookmark } from "./moving.ts";
import { open, Place, type Reader } from "./places.svelte.ts";

/** A place is saved once the reader has paused this long, in milliseconds. */
const PAUSE = 100;

/**
 * The pages on screen. A detail keeps the list it was chosen from. The
 * browser handles links, history and scrolling and leaves the rest to us.
 */
export class Router {
  list = $state.raw<Place>();
  detail = $state.raw<Place>();
  /** The second pane was empty before. */
  slides = false;
  readonly #wide = matchMedia("(width >= 72rem)");
  readonly #moved: () => void;
  readonly #reader: Reader;
  readonly #stop = new AbortController();
  #pause: ReturnType<typeof setTimeout> | undefined;
  /** Finds whatever opened the detail. */
  #opener = bookmark(null);

  /** `moved` runs before another page begins. */
  constructor(moved: () => void, reader: Reader) {
    this.#moved = moved;
    this.#reader = reader;
    const here = location.pathname + location.search;
    this.#show(
      open(here, reader) ?? new Place(here),
      navigation && recall().list,
    );
    const { signal } = this.#stop;
    navigation?.addEventListener("navigate", this.#navigate, { signal });
    // Without the Navigation API a link leaves the page right after this.
    addEventListener("click", this.#save, { signal });
    // The second pane scrolls by itself. Older browsers lack `scrollend`.
    addEventListener("scroll", this.#rest, { capture: true, signal });
    addEventListener("focusin", this.#rest, { signal });
  }

  get current(): Place {
    return (this.detail ?? this.list)!;
  }

  /** Close the second pane and return to the list, even from a nested detail. */
  closeDetail(): boolean {
    if (!navigation || !this.#wide.matches || !this.list || !this.detail)
      return false;
    const { address } = this.list;
    const index = navigation.currentEntry?.index ?? 0;
    const entry = navigation
      .entries()
      .findLast(({ index: at, sameDocument, url }) => {
        if (at >= index || !sameDocument || !url) return false;
        const { pathname, search } = new URL(url);
        return pathname + search === address;
      });
    const { finished } = entry
      ? navigation.traverseTo(entry.key)
      : navigation.navigate(address, { history: "replace" });
    // Another navigation may begin before this one has finished.
    void finished?.catch(() => {});
    return true;
  }

  stop(): void {
    this.#stop.abort();
    clearTimeout(this.#pause);
  }

  /**
   * WebKit allows 100 changes of an entry in ten seconds. A key that is held
   * takes more steps. `pagehide` is too late. Firefox forgets what it learns then
   * if the page reloads, and WebKit changes the entry that comes next.
   */
  readonly #rest = (): void => {
    clearTimeout(this.#pause);
    this.#pause = setTimeout(this.#save, PAUSE);
  };

  readonly #save = (): void => {
    clearTimeout(this.#pause);
    this.list?.keeper?.save();
    this.detail?.keeper?.save();
  };

  readonly #navigate = (event: NavigateEvent): void => {
    const { destination, navigationType: type } = event;
    if (!event.canIntercept || event.hashChange || type === "reload") return;
    const next = open(destination.url, this.#reader);
    if (!next) return;
    this.#moved();
    this.#save();
    const { position } = recall();
    // An entry that Firefox has lost opens like a new page.
    const entry =
      type === "traverse" &&
      navigation!.entries().find(({ key }) => key === destination.key);
    const past = entry ? recall(entry) : undefined;

    const list = !next.detail
      ? next.address
      : past
        ? past.list
        : this.list?.address;
    const beside = list !== undefined && list === this.list?.address;
    // Only the second pane changes. The list must not move.
    const still = beside && (next.detail || this.detail !== undefined);
    const { activeElement } = document;
    if (still && (!this.detail || activeElement?.closest("#list"))) {
      this.#opener = bookmark(activeElement);
    }
    const back = still && !next.detail ? this.#opener() : null;
    const wide = this.#wide.matches;
    const keeper = beside ? this.list?.keeper : undefined;
    // Firefox moves the window on return to this entry, unless it knows better.
    if (still && wide && keeper) history.scrollRestoration = "manual";
    // Somebody who asks for the list on screen wants to see its beginning.
    const same = next.detail && next.address === this.detail?.address;
    const again = past
      ? undefined
      : same
        ? this.detail?.keeper
        : still
          ? undefined
          : keeper;
    const part = !past && next.detail && this.detail?.shares(next);
    // Posts find their place by themselves, as soon as they are visible. The
    // window belongs to the list, unless a detail covers it or stands alone.
    const finds =
      next.detail && !(wide && list)
        ? part || past?.seen || past?.detail
        : still
          ? wide || keeper
          : (again ?? past?.position);

    event.intercept({
      focusReset: "manual",
      scroll: finds ? "manual" : "after-transition",
      handler: async () => {
        if (!past) {
          const kept = { list, position: beside ? position : undefined };
          remember(next.detail ? kept : {});
        }
        if (part) {
          next.turned = this.detail?.parts?.getBoundingClientRect().top;
        }
        // Two entries can lead to one list. Each has its own position.
        this.#show(next, list, past && !still);
        await this.focus(back, event.signal);
        if (event.signal.aborted) return;
        if (again) void again.restart?.();
        else if (still && !next.detail && !wide) keeper?.restore?.();
      },
    });
  };

  /**
   * Return to where the person was, or begin with the title of the page or
   * whatever the page has put in its place.
   */
  async focus(back?: Element | null, signal?: AbortSignal): Promise<void> {
    const { current } = this;
    await current.loaded;
    await tick();
    if (signal?.aborted) return;
    if (back instanceof HTMLElement && back !== document.body) {
      back.focus({ preventScroll: true });
      if (document.activeElement === back) return;
    }
    const title = current.detail ? "#detail h1" : "#list h1";
    const start = current.start ?? document.querySelector<HTMLElement>(title);
    start?.focus({ preventScroll: true });
  }

  /** Keep what is already there. */
  #show(next: Place, list: string | undefined, anew = false): void {
    if (next.detail) {
      if (list !== this.list?.address)
        this.list = list ? open(list, this.#reader) : undefined;
      if (next.address !== this.detail?.address) {
        this.slides = !this.detail;
        this.detail = next;
      }
    } else {
      if (anew || next.address !== this.list?.address) this.list = next;
      this.detail = undefined;
    }
  }
}
