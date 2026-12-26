<script lang="ts">
  import { onMount } from "svelte";
  import { Live } from "../api/live.svelte.ts";
  import Dialog from "../parts/Dialog.svelte";
  import { shell } from "../words/shell.ts";
  import Navigation from "./Navigation.svelte";
  import { notices } from "./notices.svelte.ts";
  import Page from "./Page.svelte";
  import {
    getApi,
    openSignIn,
    type Place,
    setLive,
    setSignIn,
  } from "./places.svelte.ts";
  import { Router } from "./router.svelte.ts";

  interface Props {
    /** The person signed in or out or acts for another profile. */
    changed: boolean;
    onshortcuts: () => void;
  }
  let { changed, onshortcuts }: Props = $props();
  const api = getApi();
  const { session } = api;
  const end = new AbortController();
  const live = setLive(session?.acting ? new Live(api, end.signal) : undefined);
  /** The sign-in above the page. Whoever signs in finds that page below it. */
  let door = $state.raw<Place>();
  const signIn = setSignIn(session ? undefined : () => (door = openSignIn()));
  const router = new Router(
    () => {
      notices.close();
      door = undefined;
    },
    session ? (session.acting ? "member" : "undecided") : "visitor",
  );
  /** Tabs of a member tell how much of the inbox is unread. */
  const title = $derived.by(() => {
    const { title } = router.current;
    const name = title && title !== "Fedis" ? `${title} · Fedis` : "Fedis";
    return live?.badge ? `(${live.badge}) ${name}` : name;
  });

  /** Visitors get no worker. One that is left from a sign-in gives up its alerts. */
  async function watch() {
    const { serviceWorker } = navigator;
    if (!serviceWorker || !(session || serviceWorker.controller)) return;
    try {
      const { retire, start } = await import("./worker.ts");
      await (session ? start(api, end.signal) : retire());
    } catch {
      // The next page tries again.
    }
  }

  onMount(() => {
    if (changed) {
      notices.close();
      scrollTo(0, 0);
      void router.focus();
    }
    // The first page comes first. Nobody waits for alerts.
    const patience = setTimeout(() => void watch(), 2000);
    return () => {
      clearTimeout(patience);
      router.stop();
      end.abort();
    };
  });
  $effect(() => {
    if (!live?.down) return;
    const notice = notices.show(shell().offline);
    return () => notices.withdraw(notice);
  });
</script>

<svelte:head>
  <title>{title}</title>
</svelte:head>

<a class="skip" href="#content">{shell().skip}</a>
<Navigation
  address={(router.list ?? router.current).address}
  {onshortcuts}
  onsignin={router.current.door ? undefined : signIn}
/>
<main id="content" tabindex="-1">
  {#if router.list}
    {#key router.list}
      <section
        id="list"
        class={{
          behind: router.detail,
          wide: router.list.wide && !router.detail,
        }}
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
        class={{ beside: router.list, slides: router.slides }}
        aria-label={router.detail.title || undefined}
      >
        <Page place={router.detail} />
      </section>
    {/key}
  {/if}
</main>
{#if door}
  <Dialog title={shell().signIn} onclose={() => (door = undefined)}>
    <Page place={door} />
  </Dialog>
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

    .wide {
      grid-column: 1 / -1;
      max-inline-size: none;
    }

    .beside {
      position: sticky;
      inset-block-start: 0;
      block-size: 100dvh;
      overflow-y: auto;
      scroll-padding-block-end: var(--space-2);
      overscroll-behavior: contain;
      border-inline-start: 1px solid var(--rule);
    }
  }

  @media (width >= 72rem) and (prefers-reduced-motion: no-preference) {
    .beside.slides {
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
