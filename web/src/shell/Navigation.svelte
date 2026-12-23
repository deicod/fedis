<script lang="ts">
  import { MediaQuery } from "svelte/reactivity";
  import Icon from "../parts/Icon.svelte";
  import Menu from "../parts/Menu.svelte";
  import { shell } from "../words/shell.ts";
  import { entries, orders } from "./entries.ts";
  import { getApi } from "./places.svelte.ts";

  interface Props {
    /** The address on screen, or that of the list behind a detail */
    address: string;
    onshortcuts: () => void;
  }
  let { address, onshortcuts }: Props = $props();
  const api = getApi();

  // The order follows the eye on both, so the markup changes with the layout.
  const wide = new MediaQuery("width >= 48rem");
  const links = $derived(
    api.session
      ? orders[wide.current ? "rail" : "bar"].map((name) => ({
          name,
          href: entries[name],
        }))
      : [{ name: "home", href: "/" } as const],
  );
  const acting = $derived(api.session?.acting?.account.acct);
  const words = $derived(shell());
</script>

<nav aria-label={words.navigation}>
  {#each links as { name, href } (name)}
    <a {href} aria-current={href === address ? "page" : undefined}>
      <Icon {name} />{words[name]}
    </a>
  {/each}
  <div class="you">
    <Menu label={words.you}>
      {#snippet trigger()}
        <span class="trigger">
          <Icon name="you" />
          {#if wide.current && acting}
            <bdi>@{acting}</bdi>
          {:else}
            {words.you}
          {/if}
        </span>
      {/snippet}
      {#if acting}<a href="/@{acting}">{words.profile}</a>{/if}
      {#if api.session && !wide.current}
        <a href={entries.lists}>{words.lists}</a>
      {/if}
      <a href="/settings">{words.settings}</a>
      <button type="button" onclick={onshortcuts}>{words.shortcuts}</button>
    </Menu>
  </div>
</nav>

<style>
  nav > a,
  .trigger {
    display: flex;
    color: inherit;
    text-decoration: none;
  }

  /* The window ends right next to the bar. */
  nav :global(:focus-visible) {
    outline-offset: -3px;
  }

  nav > a:hover,
  .trigger:hover {
    color: var(--pine);
  }

  @media (width < 48rem) {
    nav {
      position: fixed;
      inset: auto 0 0;
      z-index: 1;
      display: flex;
      justify-content: space-around;
      block-size: var(--bar);
      background: var(--page);
      border-block-start: 1px solid var(--rule);
      font-size: var(--text-hint);
      line-height: 1.2;
    }

    nav > a,
    .trigger {
      flex-direction: column;
      align-items: center;
      justify-content: center;
      gap: var(--space-1);
      box-sizing: border-box;
      min-inline-size: 2.75rem;
      block-size: calc(var(--bar) - 1px);
      border-block-start: 0 solid var(--pine);
    }

    nav > [aria-current] {
      border-block-start-width: 3px;
      padding-block-end: 3px;
      font-weight: 700;
    }
  }

  @media (width >= 48rem) {
    nav {
      position: fixed;
      inset-block: 0;
      inset-inline-start: 0;
      display: flex;
      flex-direction: column;
      gap: var(--space-1);
      inline-size: var(--rail);
      padding: var(--space-6) var(--space-2);
      overflow-y: auto;
    }

    nav > a,
    .trigger {
      align-items: center;
      gap: var(--space-3);
      min-block-size: 2.75rem;
      padding: var(--space-2) var(--space-3);
      border-inline-start: 0 solid var(--pine);
      overflow-wrap: anywhere;
    }

    nav > [aria-current] {
      border-inline-start-width: 3px;
      padding-inline-start: calc(var(--space-3) - 3px);
      font-weight: 700;
    }

    .you {
      margin-block-start: auto;
    }
  }
</style>
