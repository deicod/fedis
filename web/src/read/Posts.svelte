<script lang="ts">
  import { type Snippet, tick, untrack } from "svelte";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { Failure, isFailure } from "../api/failure.ts";
  import { type Position, recall, remember } from "../shell/memory.ts";
  import { focusMoved, onScreen, scroller } from "../shell/moving.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getLive, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { posts } from "../words/posts.ts";
  import { shell } from "../words/shell.ts";
  import { type End, Feed, type First, type Kind } from "./feed.svelte.ts";
  import Post from "./Post.svelte";

  interface Props {
    first: First;
    /** What stands in the list instead of posts, and how to show it */
    kind?: Kind;
    row?: Snippet<[string]>;
    /** The event that announces something new for this list */
    live?: "published" | "notified" | undefined;
    /** The list on the server whose posts these are, unless it is home */
    of?: string | undefined;
    /** How to offer what is new */
    news?: (count: number, more: boolean) => string;
    /** Somebody has asked for what is new. */
    onrestart?: () => void;
    /**
     * Whatever leaves this list stays in its place until the page is left or
     * the live connection was interrupted.
     */
    fixed?: boolean;
    /** Above the posts */
    children?: Snippet;
    /** What to say without any post */
    empty: Snippet;
    /** Below the oldest post */
    end?: Snippet;
    /** What to say if the server hides the whole list */
    missing?: Snippet;
  }
  let {
    first,
    kind,
    row: other,
    live,
    of,
    news = (count, more) => posts().fresh(count, more),
    onrestart,
    fixed = false,
    children,
    empty,
    end: last,
    missing,
  }: Props = $props();
  const api = getApi();
  const place = getPlace();
  const reader = api.session?.acting?.account.id;

  /** A profile can stand next to a list. One entry remembers both. */
  const key = place.detail ? "detail" : "position";
  const { [key]: position } = recall();
  const mine = position?.reader === reader ? position : undefined;
  if (position && !mine) remember({ [key]: undefined });
  const feed = new Feed(
    api,
    untrack(() => first),
    place.signal,
    mine,
    untrack(() => kind),
  );

  let frame: HTMLElement;
  let list: HTMLElement;
  /**
   * The posts on screen with their distance from the upper edge. The first one
   * that still exists stays there, whatever changes around it.
   */
  let seen: Position["seen"] = mine?.seen ?? [];
  let returning = mine !== undefined;
  /** The page as it was when `seen` was true */
  let y = 0;
  let width = 0;
  let height = 0;

  const rows = () => [...list.children] as HTMLElement[];
  const row = (id: string) =>
    list.querySelector<HTMLElement>(`[data-id="${CSS.escape(id)}"]`);

  /** Note what is on screen after somebody has scrolled. */
  function look() {
    const { scrollTop } = scroller(frame);
    // Somebody can scroll before the first posts are there.
    const known = seen.length > 0 || y === 0;
    if (
      (known && scrollTop === y) ||
      !list.firstElementChild ||
      !frame.checkVisibility()
    ) {
      return;
    }
    // The page moved because something changed and nobody has seen it yet.
    if (frame.offsetWidth !== width || frame.offsetHeight !== height) {
      return hold();
    }
    y = scrollTop;
    // The beginning of the list alone is no place to return to.
    seen = y > 0 || !feed.complete ? onScreen(rows()) : [];
  }

  /** Put the page back after a change, before anybody can see it. */
  function hold() {
    if (!frame.checkVisibility()) {
      height = 0;
      return;
    }
    const box = scroller(frame);
    // A post that covered the list has left its own position behind.
    if (!height && !seen.length) box.scrollTop = 0;
    const kept = seen.find(([id]) => row(id));
    if (kept) {
      const shift = row(kept[0])!.getBoundingClientRect().top - kept[1];
      if (Math.abs(shift) >= 0.5) box.scrollTop += shift;
    }
    y = box.scrollTop;
    width = frame.offsetWidth;
    height = frame.offsetHeight;
  }

  /**
   * Stay two screens ahead in both directions. The second page also knows how
   * to find the first one again after newer posts have arrived.
   */
  function fill() {
    if (!frame.checkVisibility()) return;
    const { top, bottom } = list.getBoundingClientRect();
    if (bottom < 3 * innerHeight || feed.pages.length < 2) void feed.older();
    if (top > -2 * innerHeight) void feed.newer();
  }

  /** The first page after a return is there. */
  function arrive(newest: string) {
    returning = false;
    if (!feed.complete && !seen.some(([id]) => row(id))) {
      seen = [[newest, 64]];
    }
    hold();
    // The keyboard continues here as well, unless somebody was faster.
    const node = seen[0] && row(seen[0][0])?.querySelector("article");
    const idle = [document.body, frame.querySelector("h1")];
    if (idle.some((one) => one === document.activeElement)) {
      node?.focus({ preventScroll: true });
    }
    check();
  }

  $effect.pre(() => {
    void feed.ids;
    // Before the first page there is nothing to look at.
    if (list) untrack(look);
  });
  $effect(() => {
    void feed.pages;
    // An end that was busy can have more to load.
    void [feed.above.waits, feed.below.waits];
    const [newest] = feed.ids;
    untrack(() => {
      if (returning && newest !== undefined) arrive(newest);
      hold();
      fill();
    });
  });
  $effect(() => {
    // Fonts, edits and another width change posts without a new page.
    const sizes = new ResizeObserver(() => {
      hold();
      fill();
    });
    sizes.observe(frame);
    return () => sizes.disconnect();
  });

  function save() {
    // Until then the entry knows more than this page.
    if (!feed.pages.length) return;
    look();
    // A post with the focus is a place to return to, even in the beginning.
    if (focusMoved(seen, rows())) {
      // Other posts can have moved as well since the last look.
      hold();
      seen = onScreen(rows());
    }
    const found = seen[0] && feed.find(seen[0][0]);
    remember({ [key]: found && { reader, seen, ...found } });
    // The browser must not move a window that this page moves.
    if (found && scroller(frame) === document.scrollingElement) {
      history.scrollRestoration = "manual";
    }
  }

  async function restart(reload: boolean) {
    onrestart?.();
    try {
      await feed.restart(reload);
    } catch (error) {
      if (!missing || !isFailure(error, "missing")) notices.fail(error);
      return;
    }
    await tick();
    // The control is gone. Continue from the title.
    frame.querySelector("h1")?.focus({ preventScroll: true });
    // Forget the old place at once. Another change could come before the event.
    seen = [];
    y = scroller(frame).scrollTop = 0;
  }

  function restore() {
    height = 0;
    hold();
  }

  place.keeper = {
    save,
    restore,
    restart: () => restart(true),
    reload: () => feed.restart(true),
  };

  function check() {
    // Nobody asked for this, so nobody has to know if it fails.
    feed.check().catch(() => {});
  }

  /** The posts on screen, or those that were there before a post covered them */
  function shown() {
    const now = frame.checkVisibility() ? onScreen(rows()) : seen;
    return now.map(([id]) => id);
  }
  getLive()?.follow(
    {
      refresh: (gap) =>
        fixed && !gap ? feed.review(shown()) : feed.refresh(shown, gap),
      ...untrack(() => ({
        steady: fixed,
        list: of,
        ...(live && { [live]: check }),
      })),
    },
    place.signal,
  );
</script>

<svelte:window
  onscrollcapture={() => {
    look();
    fill();
  }}
/>

{#snippet wait(end: End)}
  {#if missing && isFailure(end.error, "missing")}
    {@render missing()}
  {:else if end.error}
    <Empty
      text={explain(
        end.error instanceof Failure ? end.error : new Failure("unreachable"),
        preferences.language,
      )}
    >
      <Button onclick={() => feed.retry(end)}>{shell().retry}</Button>
    </Empty>
  {:else}
    <Loading />
  {/if}
{/snippet}

<div class="frame" bind:this={frame}>
  <div class="fresh" role="status">
    {#if feed.fresh.length}
      <button type="button" onclick={() => restart(false)}>
        {news(feed.fresh.length, feed.uncounted)}
      </button>
    {/if}
  </div>
  {@render children?.()}
  {#if !feed.complete}
    {#key feed.pages[0]}
      <div class="room above">{@render wait(feed.above)}</div>
    {/key}
  {/if}
  <ol bind:this={list}>
    {#each feed.ids as id (id)}
      <li data-id={id}>
        {#if other}{@render other(id)}{:else}<Post {id} />{/if}
      </li>
    {/each}
  </ol>
  {#if !feed.below.reached}
    <!-- A new page takes this space. It does not push it out of sight. -->
    {#key feed.pages.at(-1)}
      <div class="room">{@render wait(feed.below)}</div>
    {/key}
  {:else if feed.ids.length}
    {#if last}{@render last()}{:else}<p>{posts().end}</p>{/if}
  {:else}
    {@render empty()}
  {/if}
</div>

<style>
  .frame {
    /* This page keeps its place itself, the same way in every browser. */
    overflow-anchor: none;
  }

  /* Floats above the list, so it takes no space. */
  .fresh {
    position: sticky;
    inset-block-start: var(--space-4);
    z-index: 1;
    display: flex;
    justify-content: end;
    block-size: 0;
  }

  .fresh button {
    flex: none;
    block-size: 2.75rem;
    margin-block-start: calc(-1 * var(--space-2));
    padding: 0 var(--space-4);
    background: var(--pine);
    /* The only edge that forced colors leave */
    border: 1px solid var(--pine);
    border-radius: var(--round-control);
    box-shadow: 0 0.25rem 1rem rgb(0 0 0 / 25%);
    color: var(--page);
    font-weight: 600;
  }

  /* With this much space the page never ends before a post has its place. */
  .room {
    min-block-size: 100lvh;
  }

  .above {
    display: grid;
    align-items: end;
  }

  ol {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    padding-block: var(--space-4);
    border-block-end: 1px solid var(--rule);
  }

  /* Whatever gets the focus stays clear of the control above. */
  li :global(:is(a, button, article)) {
    scroll-margin-block-start: 4rem;
  }

  p {
    padding-block: var(--space-4);
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>
