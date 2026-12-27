<script lang="ts">
  import { type ComponentProps, onMount } from "svelte";
  import type { Account } from "../api/entities.ts";
  import { Failure } from "../api/failure.ts";
  import { Live } from "../api/live.svelte.ts";
  import Close from "../parts/Close.svelte";
  import Dialog from "../parts/Dialog.svelte";
  import type Report from "../read/Report.svelte";
  import { shell } from "../words/shell.ts";
  import Navigation from "./Navigation.svelte";
  import { notices } from "./notices.svelte.ts";
  import Page from "./Page.svelte";
  import {
    getApi,
    openSignIn,
    type Place,
    setLive,
    setReport,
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
  /** The report above the page. The post it is about can disappear meanwhile. */
  let report = $state.raw<
    Pick<ComponentProps<typeof Report>, "account" | "post"> & {
      Form: typeof Report;
    }
  >();
  setReport(session?.acting ? openReport : undefined);
  const router = new Router(
    () => {
      notices.close();
      door = undefined;
      report = undefined;
    },
    session ? (session.acting ? "member" : "undecided") : "visitor",
  );
  /** Tabs of a member tell how much of the inbox is unread. */
  const title = $derived.by(() => {
    const { title } = router.current;
    const name = title && title !== "Fedis" ? `${title} · Fedis` : "Fedis";
    return live?.badge ? `(${live.badge}) ${name}` : name;
  });

  function onkeydown(event: KeyboardEvent) {
    if (
      event.key !== "Escape" ||
      event.defaultPrevented ||
      event.isComposing ||
      event.repeat ||
      event.altKey ||
      event.ctrlKey ||
      event.metaKey ||
      event.shiftKey ||
      (event.target instanceof Element &&
        event.target.closest("input, select, textarea, [contenteditable]")) ||
      document.querySelector(":modal, :popover-open")
    )
      return;
    if (router.closeDetail()) event.preventDefault();
  }

  async function openReport(account: Account, post?: string) {
    const { href } = location;
    // WebKit 27.2 stops for good if the click itself asks for code that needs
    // more than one file. Right after it, everything is fine.
    await Promise.resolve();
    try {
      const { default: Form } = await import("../read/Report.svelte");
      // Whoever has gone on in the meantime is not interrupted.
      if (href === location.href) report = { Form, account, post };
    } catch {
      notices.fail(new Failure("unreachable"));
    }
  }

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
<svelte:window {onkeydown} />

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
          page: true,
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
      <div class={{ beside: router.list, slides: router.slides }}>
        {#if router.list}
          <div class="dismiss">
            <Close
              label={shell().closeDetail}
              onclick={() => router.closeDetail()}
            />
          </div>
        {/if}
        <section
          class="page"
          id="detail"
          aria-label={router.detail.title || undefined}
        >
          <Page place={router.detail} />
        </section>
      </div>
    {/key}
  {/if}
</main>
{#if door}
  <Dialog title={shell().signIn} onclose={() => (door = undefined)}>
    <Page place={door} />
  </Dialog>
{/if}
{#if report}
  <!-- Somebody can ask for another one before the first one is on screen. -->
  {#key report}
    <report.Form
      account={report.account}
      post={report.post}
      leave={end.signal}
      onclose={() => (report = undefined)}
    />
  {/key}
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

  .page {
    min-inline-size: 0;
    max-inline-size: 38rem;
    padding: var(--space-6) var(--space-4);
  }

  .dismiss {
    display: none;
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
      display: grid;
      grid-template-rows: auto minmax(0, 1fr);
      block-size: 100dvh;
      border-inline-start: 1px solid var(--rule);
    }

    .dismiss {
      display: flex;
      justify-content: flex-end;
      padding: var(--space-2) var(--space-4) 0;
    }

    .beside #detail {
      overflow-y: auto;
      scroll-padding-block-end: var(--space-2);
      overscroll-behavior: contain;
      padding-block-start: var(--space-2);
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
