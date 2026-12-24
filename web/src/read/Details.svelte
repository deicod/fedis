<script lang="ts">
  import type { Post } from "../api/entities.ts";
  import Button from "../parts/Button.svelte";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { words } from "../words/post.ts";
  import { exact } from "../words/time.ts";
  import Versions from "./Versions.svelte";

  /** What only the opened post says about itself */
  let { post }: { post: Post } = $props();
  let open = $state(false);

  const counts = $derived(
    (
      [
        ["replies", post.replies_count],
        ["boosts", post.reblogs_count],
        ["quotes", post.quotes_count],
        ["likes", post.favourites_count],
      ] as const
    ).filter(([, count]) => count > 0),
  );
</script>

{#if counts.length}
  <ul>
    {#each counts as [name, count] (name)}
      <li>{words().counts[name](count)}</li>
    {/each}
  </ul>
{/if}
{#if post.edited_at}
  <p>{words().edited(exact(post.edited_at, preferences.language))}</p>
  <Button onclick={() => (open = true)}>{words().showVersions}</Button>
{/if}
{#if open}
  <Versions {post} onclose={() => (open = false)} />
{/if}

<style>
  ul {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-4);
    margin: 0;
    padding: 0;
    list-style: none;
  }

  ul,
  p {
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>
