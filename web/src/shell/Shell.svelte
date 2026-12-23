<script lang="ts">
  import { onDestroy } from "svelte";
  import { Connection } from "../api/connection.svelte.ts";
  import Loading from "../parts/Loading.svelte";
  import { shell } from "../words/shell.ts";
  import { entries } from "./entries.ts";
  import Failed from "./Failed.svelte";
  import Navigation from "./Navigation.svelte";
  import Notice from "./Notice.svelte";
  import { notices } from "./notices.svelte.ts";
  import Page from "./Page.svelte";
  import { setApi } from "./places.svelte.ts";
  import { preferences } from "./preferences.svelte.ts";
  import { Router } from "./router.svelte.ts";
  import Shortcuts from "./Shortcuts.svelte";
  import { listen, type Shortcut } from "./shortcuts.ts";

  const api = setApi(new Connection());
  // Pages wait for the answer. A read before it would be a visitor's.
  const started = api.open();
  const router = new Router(notices.close);
  onDestroy(() => router.stop());

  const title = $derived(router.current.title);

  let help = $state(false);
  const go = (name: "home" | "search" | "inbox" | "write") => ({
    name,
    run: () => location.assign(entries[name]),
  });
  const shortcuts: Shortcut[] = [
    { ...go("home"), keys: ["g h"] },
    { ...go("search"), keys: ["s", "/"] },
    { ...go("inbox"), keys: ["g n"] },
    { ...go("write"), keys: ["n"] },
    { name: "undo", keys: ["u"], run: notices.undo },
    { name: "shortcuts", keys: ["?"], run: () => (help = true) },
  ];

  $effect(() => {
    const { documentElement: page } = document;
    page.lang = preferences.language;
    page.style.colorScheme =
      preferences.scheme === "system" ? "" : preferences.scheme;
  });
</script>

<svelte:window onkeydown={listen(shortcuts)} />
<svelte:head>
  <title>{title && title !== "Fedis" ? `${title} · Fedis` : "Fedis"}</title>
</svelte:head>

{#await started}
  <main><Loading /></main>
{:then}
  <a class="skip" href="#content">{shell().skip}</a>
  <Navigation
    address={(router.list ?? router.current).address}
    onshortcuts={() => (help = true)}
  />
  <main id="content" tabindex="-1">
    {#if router.list}
      {#key router.list}
        <section
          id="list"
          class={{ behind: router.detail }}
          aria-label={router.list.title || undefined}
        >
          <Page place={router.list} />
        </section>
      {/key}
    {/if}
    {#if router.detail}
      {#key router.detail}
        <section
          id="detail"
          class={{ beside: router.list }}
          aria-label={router.detail.title || undefined}
        >
          <Page place={router.detail} />
        </section>
      {/key}
    {/if}
  </main>
  <Notice />
{:catch error}
  <main><Failed {error} /></main>
{/await}

{#if help}
  <Shortcuts {shortcuts} onclose={() => (help = false)} />
{/if}

<style>
  main {
    display: grid;
    align-items: start;
    padding-block-end: var(--bar);
  }

  main:focus {
    outline: none;
  }

  section {
    min-inline-size: 0;
    max-inline-size: 38rem;
    padding: var(--space-6) var(--space-4);
  }

  .skip {
    position: fixed;
    inset: var(--space-2) auto auto var(--space-2);
    z-index: 2;
    padding: var(--space-3) var(--space-4);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-control);
  }

  .skip:not(:focus) {
    clip-path: inset(50%);
  }

  @media (width < 72rem) {
    .behind {
      display: none;
    }
  }

  @media (width >= 48rem) {
    main {
      margin-inline-start: var(--rail);
      padding-block-end: 0;
    }
  }

  /* The second column is always reserved, so the list never moves. */
  @media (width >= 72rem) {
    main {
      grid-template-columns: repeat(2, minmax(0, 38rem));
    }

    .beside {
      position: sticky;
      inset-block-start: 0;
      block-size: 100dvh;
      overflow-y: auto;
      overscroll-behavior: contain;
      border-inline-start: 1px solid var(--rule);
    }
  }

  @media (width >= 72rem) and (prefers-reduced-motion: no-preference) {
    .beside {
      animation: arrive 160ms ease-out;
    }

    @keyframes arrive {
      from {
        opacity: 0;
        translate: 1rem;
      }
    }
  }
</style>
