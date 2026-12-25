<script lang="ts">
  import { tick, untrack } from "svelte";
  import type { Post as Loaded } from "../api/entities.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import { latest } from "../api/latest.ts";
  import { type Context, context, post } from "../api/reading.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { recall, remember, type Seen } from "../shell/memory.ts";
  import { focusMoved, onScreen, scroller } from "../shell/moving.ts";
  import {
    getApi,
    getLive,
    getPlace,
    getSignIn,
  } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { words } from "../words/post.ts";
  import { shell } from "../words/shell.ts";
  import Details from "./Details.svelte";
  import { personAddress, postAddress, web } from "./links.ts";
  import Post from "./Post.svelte";

  /** Replies move to the side up to this level. A narrow screen has no more. */
  const LEVELS = 3;

  const api = getApi();
  const { store } = api;
  const place = getPlace();
  const signIn = getSignIn();
  const { signal } = place;
  const id = place.params["id"]!;

  let around = $state.raw<Context>();
  /** It is there, but the chosen post is not. */
  let early: Context | undefined;
  let failure = $state.raw<unknown>();
  let original: string | undefined;
  /** A boost leads to the conversation of its original, even after an undo. */
  const root = $derived((original = store.post(id)?.reblog ?? original) ?? id);
  const chosen = $derived(store.post(root));
  /** The boost says who has boosted the post. */
  const shown = $derived(store.post(id) ? id : root);
  const there = $derived(chosen !== undefined);
  const source = $derived(web(chosen?.url ?? null));
  const ancestors = $derived(
    around?.ancestors.filter((id) => store.post(id)) ?? [],
  );

  store.hold(
    () => ({
      posts: [
        id,
        root,
        ...[around, early].flatMap((context) => [
          ...(context?.ancestors ?? []),
          ...[...(context?.replies.values() ?? [])].flat().map(({ id }) => id),
        ]),
      ],
    }),
    signal,
  );

  const surround = async (id: string) =>
    (early = await context(api, id, { signal }));

  async function load() {
    failure = undefined;
    const own = post(api, id, { signal });
    let rest = surround(id);
    // One failure is enough. A post from a list needs no fresh copy.
    own.catch(() => {});
    rest.catch(() => {});
    try {
      if (!there) await own;
      if (root !== id) rest = surround(root);
      // The chosen post finds its place before anything surrounds it.
      await tick();
      around = await rest;
      early = undefined;
    } catch (error) {
      failure = error;
    }
  }
  void load();

  /** Read the chosen post again. The original remains without its boost. */
  async function renew() {
    if (root !== id && store.post(id)) {
      try {
        return await post(api, id, { signal });
      } catch (error) {
        if (!isFailure(error, "missing")) throw error;
      }
    }
    return post(api, root, { signal });
  }

  const looking = latest();
  /** Whatever is new appears below or above. The posts on screen stay. */
  async function refresh(gap: boolean) {
    if (gap && failure && !isFailure(failure, "missing")) return load();
    if (failure || !around) return;
    const current = looking();
    try {
      await Promise.all([
        renew(),
        // Show it at once. The store keeps only what a page needs.
        context(api, root, { signal }).then((rest) => {
          if (current()) around = rest;
        }),
      ]);
    } catch (error) {
      if (isFailure(error, "missing") && current()) failure = error;
      throw error;
    }
  }
  getLive()?.follow({ refresh }, signal);

  function retry() {
    void load();
    // The button is gone. Continue from the post.
    place.start?.focus({ preventScroll: true });
  }

  const replies = (parent: string) =>
    around?.replies.get(parent)?.filter(({ id }) => store.post(id)) ?? [];

  /** The server ends a long branch. It counts public replies only. */
  const continues = (parent: string) =>
    store.post(parent)!.replies_count >
    (around?.replies.get(parent) ?? []).filter(
      ({ visibility }) => visibility === "public",
    ).length;

  const author = (id: string) => store.account(store.post(id)!.account)!.acct;

  let frame: HTMLElement;
  /**
   * The posts on screen with their distance from the upper edge. The first one
   * that still exists stays there, whatever changes around it.
   */
  let seen: Seen = recall().seen ?? [];
  let returning = seen.length > 0;
  /** The page as it was when `seen` was true */
  let y = 0;
  let width = 0;
  let height = 0;

  const rows = () => [...frame.querySelectorAll<HTMLElement>("[data-id]")];
  const row = (id: string) => rows().find((one) => one.dataset["id"] === id);
  const top = (node: HTMLElement) => node.getBoundingClientRect().top;

  /** Note what is on screen, unless nobody has scrolled since. */
  function look() {
    const { scrollTop } = scroller(frame);
    if (seen.length && scrollTop === y) return;
    // The page moved because something changed and nobody has seen it yet.
    if (frame.offsetWidth !== width || frame.offsetHeight !== height) {
      return hold();
    }
    y = scrollTop;
    seen = onScreen(rows());
  }

  /** Put the page back after a change, before anybody can see it. */
  function hold() {
    const box = scroller(frame);
    const kept = seen.find(([id]) => row(id));
    if (kept) box.scrollTop += top(row(kept[0])!) - kept[1];
    y = box.scrollTop;
    width = frame.offsetWidth;
    height = frame.offsetHeight;
  }

  /** Begin at a post, unless somebody is already doing something else. */
  function focus(id: string) {
    const node = row(id)?.querySelector<HTMLElement>("article");
    if (!node) return;
    const { activeElement } = document;
    const idle = [document.body, frame.querySelector("h1"), place.start];
    place.start = node;
    if (idle.some((one) => one === activeElement)) {
      node.focus({ preventScroll: true });
    }
  }

  $effect.pre(() => {
    void [around, chosen];
    // Before the first post there is nothing to look at.
    if (frame && !returning) untrack(look);
  });
  $effect(() => {
    // The browser leaves the window where the last page was. Do this before the
    // first look, or the change would pass for somebody who scrolls.
    if (returning) scroller(frame).scrollTop = 0;
  });
  $effect(() => {
    if (there) untrack(() => focus(id));
  });
  $effect(() => {
    void [around, chosen];
    untrack(() => {
      hold();
      if (!around || !returning) return;
      returning = false;
      if (seen[0]) focus(seen[0][0]);
    });
  });
  $effect(() => {
    // Fonts, warnings and another width change posts as well.
    const sizes = new ResizeObserver(hold);
    sizes.observe(frame);
    return () => sizes.disconnect();
  });

  function save() {
    if (!there) return;
    look();
    if (!returning && focusMoved(seen, rows())) {
      // Other posts can have moved as well since the last look.
      hold();
      seen = onScreen(rows());
    }
    remember({ seen });
    // The browser must not move a window that this page moves.
    if (scroller(frame) === document.scrollingElement) {
      history.scrollRestoration = "manual";
    }
  }
  place.keeper = { save };
</script>

<svelte:window onscrollcapture={look} />

{#snippet details(post: Loaded)}<Details {post} />{/snippet}

{#snippet branch(parent: string, level: number)}
  {#if replies(parent).length}
    <ol class={{ aside: level <= LEVELS }}>
      {#each replies(parent) as { id } (id)}
        <li>
          <div class="row" data-id={id}>
            {#if level > LEVELS}
              <p class="hint">
                {words().replyTo}
                <a href={personAddress(author(parent))}>@{author(parent)}</a>
              </p>
            {/if}
            <Post {id} />
          </div>
          {@render branch(id, level + 1)}
          {#if continues(id)}
            <p class="more">
              <a href={postAddress(author(id), id)}>
                {words().moreReplies} <bdi>@{author(id)}</bdi>
              </a>
            </p>
          {/if}
        </li>
      {/each}
    </ol>
  {/if}
{/snippet}

<div class="frame" bind:this={frame}>
  <Title text={words().conversation} />
  {#if chosen}
    {#if ancestors.length}
      {#if store.post(ancestors[0]!)!.in_reply_to_id}
        <p class="more">
          <a href={postAddress(author(ancestors[0]!), ancestors[0]!)}>
            {words().earlier}
          </a>
        </p>
      {/if}
      <ol>
        {#each ancestors as id (id)}
          <li><div class="row" data-id={id}><Post {id} /></div></li>
        {/each}
      </ol>
    {/if}
    <!-- Below a parent the page is long enough to leave the post in place. -->
    <div class={{ room: chosen.in_reply_to_id }}>
      <div class="row chosen" data-id={id}><Post id={shown} {details} /></div>
      <!-- It is there before the replies, so their arrival is announced. -->
      <div class="hint news" aria-live="polite">
        {#if around}
          {replies(root).length
            ? words().replies
            : continues(root)
              ? ""
              : words().noReplies}
        {:else if !failure}
          <Loading />
        {/if}
      </div>
      {#if around}
        {@render branch(root, 1)}
        {#if continues(root)}
          <div class="more">
            <p class="hint">{words().incomplete}</p>
            {#if source && source.host !== location.host}
              <a href={source.href}>{words().original(source.host)}</a>
            {/if}
          </div>
        {/if}
      {:else if failure}
        {@render failed()}
      {/if}
    </div>
  {:else if failure}
    {@render failed()}
  {:else if around}
    <Empty text={explain(new Failure("missing"), preferences.language)} />
  {:else}
    <Loading />
  {/if}
</div>

{#snippet failed()}
  <Empty
    text={explain(
      failure instanceof Failure ? failure : new Failure("unreachable"),
      preferences.language,
    )}
  >
    {#if !isFailure(failure, "missing")}
      <Button main={!chosen} onclick={retry}>{shell().retry}</Button>
    {:else if signIn}
      <Button main onclick={signIn}>{shell().signIn}</Button>
    {/if}
  </Empty>
{/snippet}

<style>
  .frame {
    /* This page keeps its place itself, the same way in every browser. */
    overflow-anchor: none;
  }

  .room {
    min-block-size: 100lvh;
  }

  ol {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .aside {
    padding-inline-start: var(--space-4);
  }

  .row {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-2);
    padding-block: var(--space-4);
    border-block-end: 1px solid var(--rule);
  }

  .chosen {
    border-block-end: 2px solid var(--edge);
  }

  /* The outline of a post with the focus stays in sight. */
  .row > :global(article) {
    scroll-margin-block-start: var(--space-4);
  }

  .hint {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .news {
    padding-block-start: var(--space-4);
  }

  .more {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    justify-items: start;
    padding-block: var(--space-2);
    border-block-end: 1px solid var(--rule);
  }

  .more > * {
    padding-block: var(--space-3);
  }
</style>
