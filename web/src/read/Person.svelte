<script lang="ts">
  import type { Snippet } from "svelte";
  import type { Account } from "../api/entities.ts";
  import Avatar from "../parts/Avatar.svelte";
  import { getApi } from "../shell/places.svelte.ts";
  import { nameOf, personAddress } from "./links.ts";
  import Relation from "./Relation.svelte";

  /** Somebody in a list, with what the acting profile can do about them */
  interface Props {
    account: Account;
    /** Something else to do about them. It gets the ID of the heading. */
    children?: Snippet<[string]>;
  }
  let { account, children }: Props = $props();
  const me = getApi().session?.acting?.account.id;
  const id = $props.id();
</script>

<article aria-labelledby={id} tabindex="-1">
  <h2 {id}>
    <a data-open href={personAddress(account.acct)}>
      <Avatar src={account.avatar_static} />
      <span>
        <bdi>{nameOf(account)}</bdi>
        <span class="handle">@{account.acct}</span>
      </span>
    </a>
  </h2>
  {#if children}
    {@render children(id)}
  {:else if me && me !== account.id}
    <Relation {account} describedby={id} />
  {/if}
</article>

<style>
  article {
    display: grid;
    /* A long word must not widen the page. */
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-2);
  }

  h2 {
    margin: 0;
    font-size: inherit;
    font-weight: inherit;
  }

  a {
    display: grid;
    grid-template-columns: 2.75rem minmax(0, 1fr);
    gap: var(--space-3);
    align-items: center;
    min-block-size: 2.75rem;
    color: inherit;
    text-decoration: none;
  }

  a:hover {
    text-decoration: underline;
  }

  bdi {
    display: block;
    overflow: hidden;
    font-weight: 600;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* Never shorten a handle. Its end names the server. */
  .handle {
    color: var(--quiet);
    font-size: var(--text-hint);
    overflow-wrap: anywhere;
    unicode-bidi: isolate;
  }

  article > :global(.relation) {
    margin-inline-start: calc(2.75rem + var(--space-3));
  }
</style>
