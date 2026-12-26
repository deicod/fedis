<script lang="ts">
  import type { Kind } from "../api/finding.ts";
  import { getApi } from "../shell/places.svelte.ts";
  import { hashtagAddress } from "./links.ts";
  import Person from "./Person.svelte";
  import Post from "./Post.svelte";

  /** Somebody, a hashtag or a post that a search has found */
  let { kind, id }: { kind: Kind; id: string } = $props();
  const { store } = getApi();
  const account = $derived(kind === "accounts" ? store.account(id) : undefined);
</script>

{#if kind === "statuses"}
  <Post {id} />
{:else if kind === "hashtags"}
  <article tabindex="-1">
    <a data-open href={hashtagAddress(id)}>#{id}</a>
  </article>
{:else if account}
  <Person {account} />
{/if}

<style>
  article > a {
    display: grid;
    align-items: center;
    min-block-size: 2.75rem;
    overflow-wrap: anywhere;
  }
</style>
