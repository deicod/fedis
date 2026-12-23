import { tick } from "svelte";
import { open, Place } from "./places.svelte.ts";

/** Missing in older browsers. There each link loads a page as usual. */
const navigation = (globalThis as { navigation?: Navigation }).navigation;

/**
 * The list a detail was chosen from, as its history entry remembers it. The
 * destination of a navigation does not know later updates in WebKit.
 */
function remembered(
  entry: NavigationHistoryEntry | null | undefined,
): string | undefined {
  return (entry?.getState() as { list?: string } | undefined)?.list;
}

/**
 * The pages on screen. A detail keeps the list it was chosen from. The
 * browser handles links, history and scrolling and leaves the rest to us.
 */
export class Router {
  list = $state.raw<Place>();
  detail = $state.raw<Place>();
  readonly #wide = matchMedia("(width >= 72rem)");
  readonly #moved: () => void;
  #opener: Element | null = null;

  /** `moved` runs before another page begins. */
  constructor(moved: () => void) {
    this.#moved = moved;
    const here = location.pathname + location.search;
    this.#show(
      open(here) ?? new Place(here),
      remembered(navigation?.currentEntry),
    );
    navigation?.addEventListener("navigate", this.#navigate);
  }

  get current(): Place {
    return (this.detail ?? this.list)!;
  }

  stop(): void {
    navigation?.removeEventListener("navigate", this.#navigate);
  }

  readonly #navigate = (event: NavigateEvent): void => {
    const { destination, navigationType: type } = event;
    if (!event.canIntercept || event.hashChange || type === "reload") return;
    const next = open(destination.url);
    if (!next) return;
    this.#moved();

    const list = !next.detail
      ? next.address
      : type === "traverse"
        ? remembered(
            navigation!.entries().find(({ key }) => key === destination.key),
          )
        : this.list?.address;
    const beside = list !== undefined && list === this.list?.address;
    // Only the second pane changes. The list must not move.
    const still = beside && (next.detail || this.detail !== undefined);
    if (still && !this.detail) this.#opener = document.activeElement;
    const back = still && !next.detail ? this.#opener : null;

    event.intercept({
      focusReset: "manual",
      scroll: still && this.#wide.matches ? "manual" : "after-transition",
      handler: async () => {
        if (next.detail && type !== "traverse") {
          navigation!.updateCurrentEntry({ state: { list } });
        }
        this.#show(next, list);
        await this.current.loaded;
        await tick();
        if (event.signal.aborted) return;
        if (back instanceof HTMLElement && back !== document.body) {
          back.focus({ preventScroll: true });
          if (document.activeElement === back) return;
        }
        document
          .querySelector<HTMLElement>(next.detail ? "#detail h1" : "#list h1")
          ?.focus({ preventScroll: true });
      },
    });
  };

  /** Keep what is already there. */
  #show(next: Place, list: string | undefined): void {
    if (next.detail) {
      if (list !== this.list?.address)
        this.list = list ? open(list) : undefined;
      if (next.address !== this.detail?.address) this.detail = next;
    } else {
      if (next.address !== this.list?.address) this.list = next;
      this.detail = undefined;
    }
  }
}
