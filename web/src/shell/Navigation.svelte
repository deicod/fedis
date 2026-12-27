<script lang="ts">
  import { MediaQuery } from "svelte/reactivity";
  import type { Profile } from "../api/entities.ts";
  import Ask from "../parts/Ask.svelte";
  import Icon from "../parts/Icon.svelte";
  import Menu from "../parts/Menu.svelte";
  import { shell } from "../words/shell.ts";
  import { act, signOut } from "./acting.ts";
  import { hasDrafts } from "./drafts.ts";
  import { entries, orders } from "./entries.ts";
  import { getApi, getLive } from "./places.svelte.ts";
  import { staffPlaces } from "./staff.ts";

  interface Props {
    /** The address on screen, or that of the list behind a detail */
    address: string;
    onshortcuts: () => void;
    /** Only for visitors and only if the page is not the sign-in itself */
    onsignin?: (() => void) | undefined;
  }
  let { address, onshortcuts, onsignin }: Props = $props();
  const api = getApi();
  const live = getLive();

  // The order follows the eye on both, so the markup changes with the layout.
  const wide = new MediaQuery("width >= 48rem");
  const acting = $derived(api.session?.acting);
  const links = $derived(
    acting
      ? orders[wide.current ? "rail" : "bar"].map((name) => ({
          name,
          href: entries[name],
        }))
      : ([
          { name: "home", href: "/" },
          { name: "search", href: entries.search },
        ] as const),
  );
  /** Only for the profile that is appointed as staff */
  const moderation = $derived(staffPlaces(acting?.account)[0]?.href);
  const current = ({ membership }: Profile) =>
    membership === acting?.membership;
  const words = $derived(shell());
  /** The page itself or a part of it */
  const here = (href: string) =>
    href === address || address.startsWith(`${href}/`);
  const id = $props.id();
  /** Signing out would discard a draft. */
  let asking = $state(false);
</script>

<nav aria-label={words.navigation}>
  {#each links as { name, href } (name)}
    <a {href} aria-current={here(href) ? "page" : undefined}>
      <Icon {name} />{words[name]}
      {#if name === "inbox" && live?.badge}
        <span class="count">{live.badge}</span>
      {/if}
    </a>
  {/each}
  {#if moderation && wide.current}
    <a href={moderation} aria-current={here("/admin") ? "page" : undefined}>
      <Icon name="moderation" />{words.moderation}
    </a>
  {/if}
  {#if onsignin}
    <button type="button" onclick={onsignin}>
      <Icon name="key" />{words.signIn}
    </button>
  {/if}
  <div class="you">
    <Menu label={words.you}>
      {#snippet trigger()}
        <span class="trigger">
          <Icon name="you" />
          {#if acting}
            <bdi>@{acting.account.acct}</bdi>
          {:else}
            {words.you}
          {/if}
        </span>
      {/snippet}
      {#if acting}
        <a href="/@{acting.account.acct}">{words.profile}</a>
        <a href="/@{acting.account.acct}/followers">{words.people}</a>
        <a href={entries.saved}>{words.saved}</a>
        <a href={entries.liked}>{words.liked}</a>
        {#if !wide.current}
          <a href={entries.lists}>{words.lists}</a>
          {#if moderation}<a href={moderation}>{words.moderation}</a>{/if}
        {/if}
      {/if}
      <a href="/settings">{words.settings}</a>
      <a href="/about">{words.about}</a>
      <button type="button" onclick={onshortcuts}>{words.shortcuts}</button>
      {#if acting && api.session!.profiles.length > 1}
        <div class="profiles" role="group" aria-labelledby={id}>
          <p {id}>{words.actFor}</p>
          {#each api.session!.profiles as profile (profile.membership)}
            <button
              type="button"
              aria-current={current(profile) ? "true" : undefined}
              onclick={() => current(profile) || act(api, profile)}
            >
              <bdi>@{profile.account.acct}</bdi>
              {#if current(profile)}<Icon name="check" />{/if}
            </button>
          {/each}
        </div>
      {/if}
      {#if api.session}
        <button
          type="button"
          onclick={() => (hasDrafts() ? (asking = true) : signOut(api))}
        >
          {words.signOut}
        </button>
      {/if}
    </Menu>
  </div>
</nav>
{#if asking}
  <Ask
    title={words.leave}
    text={words.leaveText}
    yes={words.leaveAnyway}
    onyes={() => signOut(api)}
    onclose={() => (asking = false)}
  />
{/if}

<style>
  nav > button {
    padding: 0;
    background: none;
    border: 0;
    text-align: start;
  }

  nav > :is(a, button),
  .trigger {
    display: flex;
    color: inherit;
    text-decoration: none;
  }

  /* The window ends right next to the bar. */
  nav :global(:focus-visible) {
    outline-offset: -3px;
  }

  nav > :is(a, button):hover,
  .trigger:hover {
    color: var(--pine);
  }

  .count {
    padding-inline: var(--space-2);
    background: var(--pine);
    border-radius: var(--round-control);
    color: var(--page);
    font-size: var(--text-hint);
    font-weight: 600;
    line-height: 1.4;
  }

  .profiles {
    margin-block: var(--space-2);
    padding-block: var(--space-2);
    border-block: 1px solid var(--rule);

    p {
      padding-inline: var(--space-3);
      color: var(--quiet);
      font-size: var(--text-hint);
    }

    button {
      justify-content: space-between;
      gap: var(--space-3);
      overflow-wrap: anywhere;
    }

    [aria-current] {
      font-weight: 700;
    }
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

    nav > :is(a, button),
    .trigger {
      flex-direction: column;
      align-items: center;
      justify-content: center;
      gap: var(--space-1);
      box-sizing: border-box;
      min-inline-size: 2.75rem;
      block-size: calc(var(--bar) - 1px);
      padding-inline: 2px;
      border-block-start: 0 solid var(--pine);
    }

    nav > :is(a, button) {
      position: relative;
      flex: none;
    }

    /* In the corner of the icon, so the entry keeps its width */
    .count {
      position: absolute;
      inset-block-start: var(--space-1);
      inset-inline-end: 0;
      padding-inline: var(--space-1);
    }

    /* A long handle gives way to the other entries. The menu shows all of it. */
    .you {
      min-inline-size: 0;
    }

    .you > :global(button),
    .trigger,
    .trigger bdi {
      max-inline-size: 100%;
    }

    .trigger bdi {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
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
      scroll-padding-block-end: calc(2.75rem + var(--space-1));
    }

    nav > :is(a, button),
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

    .count {
      margin-inline-start: auto;
    }

    /* It stays in view if the window is too low for all entries. */
    .you {
      position: sticky;
      inset-block-end: 0;
      margin-block-start: auto;
      background: var(--page);
    }
  }
</style>
